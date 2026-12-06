//! Claude Code's bidirectional `--input-format stream-json` protocol, not one `-p` per prompt.
mod commands;
mod context;
mod options;
mod output;
mod prompts;
#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};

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
    options: Options,
    commands: Commands,
    prompts: Prompts,
    output: Output,
    context: Context,
    ready: bool,
    busy: bool,
    cancelling: bool,
    results: HashSet<String>,
    readback: bool,
}

enum Request {
    Init,
    Settings { check_fast: bool },
    Interrupt,
    Change { key: String, value: String },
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
                Request::Settings { .. } => {
                    self.readback = false;
                    self.options.publish(io);
                }
                Request::Change { key, .. } => {
                    if error.contains("Unsupported control request subtype") {
                        self.options.unsupported(&key);
                    }
                    note(
                        io,
                        Kind::Error,
                        format!("claude:{id}"),
                        format!("Claude não alterou {key}: {error}"),
                    );
                    self.options.publish(io);
                }
                Request::Interrupt => note(
                    io,
                    Kind::Error,
                    format!("claude:{id}"),
                    format!("Falha ao interromper: {error}"),
                ),
            }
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
                    Request::Settings { check_fast: false },
                    json!({"subtype":"get_settings"}),
                    io,
                );
                io.emit(Event::ImageSupport(true));
                io.emit(Event::Ready);
            }
            Request::Settings { check_fast } => {
                self.options.readback(&data, check_fast);
                self.options.publish(io);
            }
            Request::Change { key, value } => {
                if key == "model" {
                    self.context.configured(data["model"].as_str().unwrap_or(&value));
                }
                self.options.confirm(&key, value, &data);
                if self.readback && matches!(key.as_str(), "model" | "effort" | "style" | "fastMode")
                {
                    // A managed policy or model downgrade can change the applied setting.
                    self.request(
                        Request::Settings { check_fast: key == "fastMode" },
                        json!({"subtype":"get_settings"}),
                        io,
                    );
                } else {
                    self.options.publish(io);
                }
            }
            // This acknowledges the interrupt, not the end of a running turn.
            Request::Interrupt => {}
        }
    }
}

impl Protocol for Driver {
    fn start(&mut self, io: &mut Wire) {
        self.request(
            Request::Init,
            json!({"subtype":"initialize", "forwardSubagentText":true}),
            io,
        );
    }

    fn action(&mut self, action: Action, io: &mut Wire) {
        match action {
            Action::Send(prompt) if self.ready && !self.busy => {
                self.busy = true;
                self.output.reset();
                let mut frame = json!({"type":"user", "session_id":"default", "parent_tool_use_id":null, "message":{"role":"user"}});
                frame["message"]["content"] = prompt.into_content(Agent::Claude);
                io.send(frame);
                io.emit(Event::Busy(true));
            }
            Action::Send(_) => {
                note(
                    io,
                    Kind::Error,
                    "claude:send",
                    "Claude ainda não pode receber outra mensagem.",
                );
                io.emit(Event::Busy(self.busy));
            }
            Action::Cancel if self.busy => {
                self.cancelling = true;
                self.request(Request::Interrupt, json!({"subtype":"interrupt"}), io);
                self.prompts.deny_pending(io);
            }
            Action::Cancel => {}
            Action::Set { key, value } => match self.options.change(&key, &value) {
                Some(request) => self.request(Request::Change { key, value }, request, io),
                None => note(
                    io,
                    Kind::Error,
                    "claude:setting",
                    format!("Valor indisponível para {key}: {value}"),
                ),
            },
            Action::Reply { id, choice } => self.prompts.reply(&id, &choice, io),
        }
    }

    fn frame(&mut self, mut frame: Value, io: &mut Wire) {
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
                if frame["parent_tool_use_id"].is_null() && self.options.observe(&frame) {
                    self.options.publish(io);
                }
                self.output.system(&frame, io);
            }
            "stream_event" | "assistant" | "user" => {
                // Claude can launch a follow-up turn when a background task finishes.
                if self.ready
                    && !self.busy
                    && frame["parent_tool_use_id"].is_null()
                    && (frame["type"] == "assistant" || frame["event"]["type"] == "message_start")
                {
                    self.busy = true;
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
            "result" if frame["parent_tool_use_id"].is_null() && (self.busy || !self.ready) => {
                if let Some(uuid) = frame["uuid"].as_str()
                    && !self.results.insert(uuid.to_owned())
                {
                    return;
                }
                if self.options.observe_fast(&frame) {
                    self.options.publish(io);
                }
                if let Some(key) = self.output.result(&mut frame, io)
                    && self.busy && !self.cancelling
                {
                    io.emit(Event::FinalAnswer(key));
                }
                self.context.observe(&frame, io);
                self.output.usage(&frame, io);
                self.busy = false;
                self.cancelling = false;
                self.output.reset();
                io.emit(Event::Busy(false));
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
