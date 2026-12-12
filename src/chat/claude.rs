//! Claude Code's bidirectional `--input-format stream-json` protocol, not one `-p` per prompt.
mod commands;
mod context;
mod options;
mod output;
mod prompts;
#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet, VecDeque};

use serde_json::{Value, json};

use super::{Action, Agent, ChatCommand, Choice, Event, Kind, Protocol, Setting, Wire};
use commands::Commands;
use context::Context;
use options::Options;
use output::Output;
use prompts::Prompts;

#[derive(Default)]
pub(super) struct Driver {
    full_access: bool,
    next: u64,
    requests: HashMap<String, Request>,
    queued: VecDeque<Action>,
    // Latest requested values for the next send; None denotes a refused change.
    // Recheck them together because a later setting or policy can override an earlier one.
    required: HashMap<String, Option<String>>,
    options: Options,
    commands: Commands,
    prompts: Prompts,
    output: Output,
    context: Context,
    ready: bool,
    pending_resume: bool,
    busy: bool,
    cancelling: bool,
    results: HashSet<String>,
    readback: bool,
}

enum Request {
    Init,
    Settings(Option<Change>),
    Interrupt,
    Change { change: Change, observed: bool },
}

struct Change {
    key: String,
    value: String,
}

const UNCONFIRMED: &str = "Mensagem não enviada: o Claude não confirmou as configurações solicitadas. Confira as opções antes de enviar novamente.";

// --resume also accepts a name or no argument. Only pass an exact native UUID,
// never a search term, path or another CLI option read from saved state.
pub(super) fn valid_session_id(id: &str) -> bool {
    id.len() == 36 && id.bytes().enumerate().all(|(i, b)| match i {
        8 | 13 | 18 | 23 => b == b'-',
        _ => b.is_ascii_hexdigit(),
    })
}

impl Driver {
    pub(super) fn new(full_access: bool) -> Self {
        Self { full_access, ..Self::default() }
    }

    fn request(&mut self, pending: Request, request: Value, io: &mut Wire) {
        self.next += 1;
        let id = format!("phoenix-{}", self.next);
        let mut frame = json!({"type":"control_request", "request_id":id});
        frame["request"] = request;
        self.requests.insert(id, pending);
        io.send(frame);
    }

    fn settings_pending(&self, include_bootstrap: bool) -> bool {
        self.requests.values().any(|r| match r {
            Request::Settings(change) => include_bootstrap || change.is_some(),
            Request::Change { .. } => true,
            _ => false,
        })
    }

    fn reject_send(reason: &str, io: &mut Wire) {
        note(io, Kind::Error, "claude:send", reason);
        io.emit(Event::SendRejected);
    }

    fn discard_sends(&mut self, reason: &str, io: &mut Wire) {
        let before = self.queued.len();
        self.queued.retain(|action| {
            if matches!(action, Action::Send(_)) {
                Self::reject_send(reason, io);
                false
            } else {
                true
            }
        });
        if self.queued.len() != before {
            self.required.clear();
        }
    }

    fn resume(&mut self, io: &mut Wire) {
        while !self.settings_pending(true) && io.failure.is_none() && !io.closed {
            let Some(action) = self.queued.pop_front() else { break };
            self.action(action, io);
        }
        if io.failure.is_some() || io.closed {
            self.discard_sends("Mensagem não enviada: a conexão com o Claude foi encerrada.", io);
        }
    }

    fn changed(&mut self, change: Change, error: Option<&str>, io: &mut Wire) {
        if let Some(error) = error {
            note(io, Kind::Error, format!("claude:setting:{}", change.key),
                format!("Claude não confirmou {} = {}: {error}", change.key, change.value));
            self.required.insert(change.key, None);
            self.discard_sends(UNCONFIRMED, io);
        } else {
            self.required.insert(change.key, Some(change.value));
        }
        self.options.publish(io);
    }

    fn response(&mut self, mut response: Value, io: &mut Wire) {
        let id = string(&response, "request_id");
        let Some(pending) = self.requests.remove(id) else {
            return;
        };
        if string(&response, "subtype") != "success" {
            let error = response["error"]
                .as_str()
                .unwrap_or("Resposta de controle inválida");
            match pending {
                Request::Init => {
                    io.emit(Event::Busy(false));
                    io.emit(Event::Closed(format!("Claude não inicializou: {error}")));
                }
                Request::Settings(None) => {
                    self.readback = !error.contains("Unsupported control request subtype");
                    self.options.publish(io);
                }
                Request::Settings(Some(change)) => self.changed(change, Some(error), io),
                Request::Change { change, .. } => {
                    if error.contains("Unsupported control request subtype") {
                        self.options.unsupported(&change.key);
                    }
                    self.changed(change, Some(error), io);
                }
                Request::Interrupt => {
                    self.cancelling = false;
                    note(io, Kind::Error, format!("claude:{id}"), format!("Falha ao interromper: {error}"));
                    io.emit(Event::InterruptRejected);
                }
            }
            self.resume(io);
            return;
        }
        let data = response["response"].take();
        match pending {
            Request::Init => {
                if !data.is_object() {
                    io.emit(Event::Busy(false));
                    io.emit(Event::Closed(
                        "Resposta de inicialização inválida do Claude Code.".into(),
                    ));
                    return;
                }
                if self.full_access && data["current_permission_mode"].as_str().is_some_and(|mode| mode != "bypassPermissions") {
                    io.emit(Event::Closed("O Claude não aceitou o modo de acesso total solicitado.".into()));
                    return;
                }
                self.commands.detailed(&data, io);
                self.options.initialize(data);
                self.ready = true;
                self.readback = true;
                self.request(
                    Request::Settings(None),
                    json!({"subtype":"get_settings"}),
                    io,
                );
                io.emit(Event::ImageSupport(true));
                io.emit(Event::Ready);
            }
            Request::Settings(change) => {
                let applied = self.options.readback(&data, change.as_ref(), self.required.contains_key("fastMode"));
                if let Some(change) = change {
                    if change.key == "model" && let Some(model) = Options::reported_model(&data) {
                        self.context.configured(model);
                    }
                    self.changed(change, (!applied).then_some("valor efetivo diferente ou ausente"), io);
                } else {
                    self.options.publish(io);
                }
            }
            Request::Change { change, observed } => {
                let readback = self.readback && matches!(change.key.as_str(), "model" | "effort" | "style" | "fastMode");
                // A success envelope can still report a policy override. An empty
                // acknowledgement must not overwrite a native permission/model update.
                if change.key == "model" {
                    if let Some(model) = data["model"].as_str().filter(|id| !id.is_empty()) {
                        self.context.configured(model);
                    } else if !readback && !observed && data.get("model").is_none() {
                        self.context.configured(&change.value);
                    }
                }
                let has_model = change.key == "model" && (data.get("model").is_some() || observed);
                if (!readback || has_model) && !self.options.confirm(&change, &data, observed) {
                    self.changed(change, Some("valor aplicado diferente do solicitado"), io);
                } else if readback {
                    self.request(Request::Settings(Some(change)), json!({"subtype":"get_settings"}), io);
                } else {
                    self.changed(change, None, io);
                }
            }
            // This acknowledges the interrupt, not the end of a running turn.
            Request::Interrupt => {}
        }
        self.resume(io);
    }
}

impl Protocol for Driver {
    fn start(&mut self, io: &mut Wire) {
        self.pending_resume = io.session_id().is_some();
        self.request(
            Request::Init,
            json!({"subtype":"initialize", "forwardSubagentText":true}),
            io,
        );
    }

    fn action(&mut self, action: Action, io: &mut Wire) {
        if matches!(action, Action::Send(_)) && (!self.ready || self.busy) {
            Self::reject_send("Claude ainda não pode receber outra mensagem.", io);
            return;
        }
        // The initial read is informational for a plain prompt, but it must finish
        // before a write (or a send queued behind that write) to avoid stale readback.
        let wait_for_settings = match action {
            Action::Send(_) => self.settings_pending(!self.queued.is_empty()),
            Action::Set { .. } => self.settings_pending(true),
            _ => false,
        };
        if wait_for_settings {
            self.queued.push_back(action);
            return;
        }
        match action {
            Action::Send(prompt) => {
                let applied = self.required.drain().all(|(key, value)| {
                    value.is_some_and(|value| self.options.matches(&key, &value))
                });
                if !applied {
                    Self::reject_send(UNCONFIRMED, io);
                    return;
                }
                let session = io.session_id().unwrap_or("default");
                let mut frame = json!({"type":"user", "session_id":session, "parent_tool_use_id":null, "message":{"role":"user"}});
                frame["message"]["content"] = prompt.into_content(Agent::Claude);
                io.send(frame);
                if io.failure.is_some() || io.closed {
                    Self::reject_send("Não foi possível enviar a mensagem ao Claude.", io);
                    return;
                }
                self.busy = true;
                self.output.reset();
                io.emit(Event::SendAccepted);
                io.emit(Event::Busy(true));
            }
            Action::Cancel => {
                self.discard_sends("Mensagem cancelada antes do envio.", io);
                if self.busy && !self.cancelling {
                    self.cancelling = true;
                    self.request(Request::Interrupt, json!({"subtype":"interrupt"}), io);
                    self.prompts.deny_pending(io);
                }
            }
            Action::Set { key, value } => {
                let change = Change { key, value };
                if self.busy {
                    self.changed(change, Some("há um turno em andamento"), io);
                } else if let Some(request) = self.options.change(&change.key, &change.value) {
                    self.request(Request::Change { change, observed: false }, request, io);
                } else {
                    self.changed(change, Some("valor indisponível"), io);
                }
            }
            Action::Reply { id, choice } => self.prompts.reply(&id, &choice, io),
        }
    }

    fn frame(&mut self, mut frame: Value, io: &mut Wire) {
        let root = frame["parent_tool_use_id"].is_null() && frame["agent_id"].is_null();
        if root && (frame["type"] == "result" || (frame["type"] == "system" && frame["subtype"] == "init")) {
            // The control handshake can finish before Claude reports a failed --resume.
            if self.pending_resume && !self.busy && frame["type"] == "result"
                && (frame["is_error"] == true || frame["subtype"] != "success")
            {
                self.output.result(&mut frame, false, io);
                io.emit(Event::Closed("O Claude não conseguiu retomar a conversa salva.".into()));
                return;
            }
            if let Some(id) = frame["session_id"].as_str() {
                if !io.bind_session(id) { return; }
                self.pending_resume = false;
            }
        }
        match string(&frame, "type") {
            "control_request" => self.prompts.request(frame, io),
            "control_cancel_request" => self.prompts.withdraw(string(&frame, "request_id"), io),
            "control_response" => self.response(frame["response"].take(), io),
            "system" => {
                if frame["parent_tool_use_id"].is_null() {
                    match string(&frame, "subtype") {
                        "init" => self.commands.init(&mut frame, io),
                        "commands_changed" => self.commands.detailed(&frame, io),
                        _ => {}
                    }
                }
                self.context.observe(&frame, io);
                if frame["parent_tool_use_id"].is_null() {
                    let subtype = string(&frame, "subtype");
                    for request in self.requests.values_mut() {
                        if let Request::Change { change, observed } = request {
                            *observed |= match change.key.as_str() {
                                "permission" => matches!(subtype, "init" | "status") && frame.get("permissionMode").is_some(),
                                "model" => subtype == "init" && frame.get("model").is_some(),
                                _ => false,
                            };
                        }
                    }
                    if self.options.observe(&frame) {
                        self.options.publish(io);
                    }
                }
                self.output.system(&frame, io);
            }
            "stream_event" | "assistant" | "user" => {
                // Claude can launch a follow-up turn when a background task finishes.
                if self.ready
                    && !self.busy
                    && frame["parent_tool_use_id"].is_null()
                    && frame["agent_id"].is_null()
                    && (frame["type"] == "assistant" || frame["event"]["type"] == "message_start")
                {
                    self.busy = true;
                    self.discard_sends("Mensagem não enviada: o Claude iniciou outro turno.", io);
                    io.emit(Event::Busy(true));
                }
                self.context.observe(&frame, io);
                self.output.message(frame, io);
            }
            "tool_progress" => {
                if let (Some(id), Some(elapsed)) = (
                    frame["tool_use_id"].as_str(),
                    frame["elapsed_time_seconds"].as_f64(),
                ) {
                    let text = frame["description"]
                        .as_str()
                        .unwrap_or_else(|| string(&frame, "tool_name"));
                    note(
                        io,
                        Kind::Tool,
                        format!("claude:progress:{id}"),
                        format!("{text} · {elapsed:.0} s"),
                    );
                }
            }
            "result" if root && (self.busy || !self.ready) => {
                if let Some(uuid) = frame["uuid"].as_str()
                    && !self.results.insert(uuid.to_owned())
                {
                    return;
                }
                if self.options.observe_fast(&frame) {
                    self.options.publish(io);
                }
                if let Some(key) = self.output.result(&mut frame, self.busy && !self.cancelling, io)
                    && self.busy && !self.cancelling
                {
                    io.emit(Event::FinalAnswer(key));
                }
                self.context.observe(&frame, io);
                self.output.usage(&frame, io);
                self.busy = false;
                self.cancelling = false;
                // Replies can arrive after result, even during the next turn's cancel.
                self.requests.retain(|_, r| !matches!(r, Request::Interrupt));
                self.output.reset();
                io.emit(Event::Busy(false));
            }
            "rate_limit_event" => {
                if let Some(reading) = crate::quota::claude::live(&frame["rate_limit_info"]) {
                    io.emit(Event::RateLimits(reading));
                }
            }
            _ => {}
        }
    }
}

fn string<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or_default()
}
fn choice(id: &str, label: &str) -> Choice {
    Choice {
        id: id.into(),
        label: label.into(),
    }
}
fn note(io: &mut Wire, kind: Kind, key: impl Into<String>, text: impl Into<String>) {
    io.emit(Event::Text {
        kind,
        key: key.into(),
        text: text.into(),
        append: false,
    });
}
