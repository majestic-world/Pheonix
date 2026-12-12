//! ACP v1 over JSON-RPC/stdio. Both agents own their filesystem and terminal;
//! never advertise host execution, filesystem access, or non-interactive consent.
mod content;
mod edits;
mod options;
#[cfg(test)]
mod tests;
mod work;

use super::{Action, Agent, ChatCommand, Choice, Event, Kind, PlanItem, Protocol, Wire, WorkState, WorkerUpdate, usage};
use content::{Tool, block, raw};
use options::{Control, Route};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    fmt::Write,
    path::{Path, PathBuf},
};

const VERSION: u64 = 1;

enum Request {
    Initialize,
    Open,
    Prompt,
    Set {
        route: Route,
        key: String,
        value: String,
    },
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PromptState { Idle, AwaitingActivity, Accepted }

// ACP has session-scoped message and tool IDs, not a turn ID on each update.
// Do not let a continuation of a known older operation acknowledge a new prompt.
fn origin<T: Copy>(origins: &mut HashMap<String, T>, id: &str, first: T) -> T {
    if let Some(&origin) = origins.get(id) { return origin; }
    origins.insert(id.to_owned(), first);
    first
}

fn child_id(v: &Value) -> Option<&str> {
    v["_meta"]["opencode/child-session"]["id"].as_str().filter(|s| !s.is_empty())
}

struct Permission {
    rpc_id: Value,
    choices: Vec<String>,
}

pub(super) struct Driver {
    agent: Agent,
    cwd: PathBuf,
    next: u64,
    pending: HashMap<u64, Request>,
    session: Option<String>,
    image_support: bool,
    // Some agents send bootstrap notifications before confirming the session.
    opening_updates: Vec<Value>,
    commands: Value,
    controls: Vec<Control>,
    changing: bool,
    // Recheck every selection made since the last send against the latest snapshot.
    required: HashMap<String, Option<(Route, String)>>,
    queued: VecDeque<Action>,
    turn: u64,
    prompt: PromptState,
    message_origins: HashMap<String, u64>,
    // A child may request permission independently of the parent's new prompt.
    tool_origins: HashMap<String, Option<u64>>,
    cancelling: bool,
    chunk_kind: Option<Kind>,
    chunk_id: Option<String>,
    chunk_group: u64,
    answer_key: Option<String>,
    tools: HashMap<String, Tool>,
    work: work::Tracker,
    permissions: HashMap<String, Permission>,
}

fn confirms(controls: &[Control], key: &str, route: Route, value: &str) -> bool {
    let mut found = controls.iter().filter(|c| c.setting.key == key);
    found.next().is_some_and(|c| c.route == route && c.setting.value == value) && found.next().is_none()
}

fn context_usage(update: &Value) -> (Option<u64>, Option<u64>) {
    (update["used"].as_u64(), update["size"].as_u64())
}

impl Driver {
    pub(super) fn new(agent: Agent, cwd: &Path) -> Self {
        Self {
            agent,
            cwd: cwd.into(),
            next: 0,
            pending: HashMap::new(),
            session: None,
            image_support: false,
            opening_updates: Vec::new(),
            commands: Value::Null,
            controls: Vec::new(),
            changing: false,
            required: HashMap::new(),
            queued: VecDeque::new(),
            turn: 0,
            prompt: PromptState::Idle,
            message_origins: HashMap::new(),
            tool_origins: HashMap::new(),
            cancelling: false,
            chunk_kind: None,
            chunk_id: None,
            chunk_group: 0,
            answer_key: None,
            tools: HashMap::new(),
            work: work::Tracker::default(),
            permissions: HashMap::new(),
        }
    }

    fn serial(&mut self) -> u64 {
        self.next += 1;
        self.next
    }

    fn request(&mut self, method: &str, params: Value, req: Request, io: &mut Wire) -> u64 {
        let id = self.serial();
        self.pending.insert(id, req);
        let mut frame = json!({"jsonrpc":"2.0", "id":id, "method":method});
        frame["params"] = params;
        io.send(frame);
        id
    }

    fn note(&mut self, kind: Kind, text: impl Into<String>, io: &mut Wire) {
        io.emit(Event::Text {
            kind,
            key: format!("acp:note:{}", self.serial()),
            text: text.into(),
            append: false,
        });
    }

    fn closed(&mut self, reason: String, io: &mut Wire) {
        self.opening_updates.clear();
        io.emit(Event::Busy(false));
        io.emit(Event::Closed(reason));
    }

    fn publish_options(&self, io: &mut Wire) {
        io.emit(Event::Options(
            self.controls.iter().map(|c| c.setting.clone()).collect(),
        ));
    }

    fn legacy_value(&mut self, route: Route, value: &str, io: &mut Wire) {
        if let Some(c) = self.controls.iter_mut().find(|c| c.route == route)
            && c.setting.value != value
        {
            c.setting.value = value.to_owned();
            self.publish_options(io);
        }
    }

    fn config_snapshot(&mut self, v: &Value, io: &mut Wire) -> bool {
        let Some(options) = v["configOptions"].as_array() else {
            return false;
        };
        self.controls = options::configs(options);
        self.publish_options(io);
        true
    }

    fn cancel_permission(id: Value, io: &mut Wire) {
        io.send(json!({"jsonrpc":"2.0", "id":id, "result":{"outcome":{"outcome":"cancelled"}}}));
    }

    fn cancel_permissions(&mut self, io: &mut Wire) {
        for (handle, ask) in self.permissions.drain() {
            Self::cancel_permission(ask.rpc_id, io);
            io.emit(Event::DismissAsk(handle));
        }
    }

    fn withdraw(&mut self, id: &Value, io: &mut Wire) -> bool {
        let key = self
            .permissions
            .iter()
            .find(|(_, ask)| &ask.rpc_id == id)
            .map(|(k, _)| k.clone());
        if let Some(key) = key {
            let ask = self.permissions.remove(&key).unwrap();
            Self::cancel_permission(ask.rpc_id, io);
            io.emit(Event::DismissAsk(key));
            return true;
        }
        false
    }

    fn permission(&mut self, rpc_id: Value, params: &mut Value, io: &mut Wire) {
        // A JSON-RPC ID is only unique while pending. Use a fresh UI handle so a
        // late click cannot answer a later request with the same number or string.
        if self.withdraw(&rpc_id, io) {
            return;
        }
        if self.prompt == PromptState::Idle
            || self.cancelling
            || params["sessionId"].as_str() != self.session.as_deref()
        {
            Self::cancel_permission(rpc_id, io);
            return;
        }
        // Responses carry only optionId, not kind. Ambiguous IDs could turn a
        // one-time choice into a remembered one (even for an unknown kind).
        let mut ids = std::collections::HashSet::new();
        if params["options"].as_array().is_some_and(|options| options.iter().any(|opt| {
            opt["optionId"].as_str().is_some_and(|id| !ids.insert(id))
        })) {
            Self::cancel_permission(rpc_id, io);
            self.note(Kind::Error, "Permissão cancelada: opções com o mesmo identificador.", io);
            return;
        }
        let mut remembered = false;
        let choices: Vec<_> = params["options"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|opt| {
                let name = opt["name"].as_str()?;
                let kind = opt["kind"].as_str()?;
                let scope = match kind {
                    "allow_once" => "Permitir uma vez",
                    "allow_always" => "Permitir e memorizar",
                    "reject_once" => "Negar uma vez",
                    "reject_always" => "Negar e memorizar",
                    _ => return None,
                };
                let id = opt["optionId"].as_str()?;
                remembered |= matches!(kind, "allow_always" | "reject_always");
                let label = if name.eq_ignore_ascii_case(scope) {
                    name.into()
                } else {
                    format!("{scope}: {name}")
                };
                Some(Choice {
                    id: id.to_owned(),
                    label,
                })
            })
            .collect();
        let Some(tool_id) = params["toolCall"]["toolCallId"]
            .as_str()
            .filter(|id| !id.is_empty() && !choices.is_empty())
            .map(str::to_owned)
        else {
            Self::cancel_permission(rpc_id, io);
            self.note(
                Kind::Error,
                "Permissão cancelada: o agente não informou a ferramenta ou as opções de resposta.",
                io,
            );
            return;
        };
        let child = self.agent == Agent::OpenCode && (child_id(params).is_some() || child_id(&params["toolCall"]).is_some());
        let owner = origin(&mut self.tool_origins, &tool_id, (!child).then_some(self.turn));
        if owner.is_some_and(|turn| turn != self.turn) {
            Self::cancel_permission(rpc_id, io);
            return;
        }
        let tool = self.tools.entry(tool_id.clone()).or_default();
        tool.patch(&mut params["toolCall"]);
        if !tool.describes_operation() {
            Self::cancel_permission(rpc_id, io);
            self.note(
                Kind::Error,
                "Permissão cancelada: o agente não descreveu a operação.",
                io,
            );
            return;
        }
        let mut title = format!("Permissão solicitada: {}", tool.render(&tool_id));
        if remembered {
            title.push_str("\nO ACP não garante que uma opção memorizada expire no fim desta sessão.");
        }
        if !child && owner.is_some() { self.confirm_prompt(io); }
        let handle = format!("acp:ask:{}", self.serial());
        self.permissions.insert(
            handle.clone(),
            Permission {
                rpc_id,
                choices: choices.iter().map(|c| c.id.clone()).collect(),
            },
        );
        self.end_chunk(io);
        self.answer_key = None;
        io.emit(Event::Ask {
            id: handle,
            title,
            choices,
        });
    }

    fn discard_waiting_prompt(&mut self, reason: &str, io: &mut Wire) {
        let len = self.queued.len();
        self.queued.retain(|a| !matches!(a, Action::Send(_)));
        if len != self.queued.len() {
            self.note(Kind::Info, reason, io);
            self.required.clear();
            io.emit(Event::SendRejected);
            if self.prompt == PromptState::Idle {
                io.emit(Event::Busy(false));
            }
        }
    }

    // ACP has no end-of-thought notification. A new message or tool start
    // delimits reasoning; plans and updates to parallel tools do not.
    fn end_chunk(&mut self, io: &mut Wire) {
        if self.chunk_kind.take() == Some(Kind::Thought) {
            io.emit(Event::EndThought(format!("acp:{}:stream:{}", self.turn, self.chunk_group)));
        }
        self.chunk_id = None;
    }

    fn confirm_prompt(&mut self, io: &mut Wire) {
        if self.prompt == PromptState::AwaitingActivity {
            self.prompt = PromptState::Accepted;
            io.emit(Event::SendAccepted);
            io.emit(Event::Busy(true));
        }
    }

    fn finish_turn(&mut self, unresolved: WorkState, io: &mut Wire) {
        self.cancel_permissions(io);
        if self.prompt == PromptState::AwaitingActivity {
            io.emit(if unresolved == WorkState::Cancelled { Event::SendCancelled } else { Event::SendRejected });
        }
        self.prompt = PromptState::Idle;
        self.cancelling = false;
        self.end_chunk(io);
        for (id, tool) in &mut self.tools {
            tool.close_code(self.turn, id, io);
        }
        self.tools.clear();
        self.work.end_turn(unresolved, io);
        self.answer_key = None;
        io.emit(Event::Busy(false));
    }

    fn response(&mut self, req: Request, mut v: Value, io: &mut Wire) {
        let failure = if let Some(err) = v.get_mut("error") {
            let mut message = err["message"]
                .as_str()
                .unwrap_or("Falha na solicitação ACP")
                .to_owned();
            if let Some(code) = err["code"].as_i64() {
                let _ = write!(message, " ({code})");
                if code == -32000 {
                    let login = if self.agent == Agent::Omp {
                        "omp login"
                    } else {
                        "opencode2 acp --login"
                    };
                    let _ = write!(
                        message,
                        ". Entre com `{login}` no terminal e reabra o chat."
                    );
                }
            }
            if let Some(data) = err.get_mut("data").filter(|d| !d.is_null()) {
                let _ = write!(message, "\n{}", raw(data));
            }
            Some(message)
        } else if !v["result"].is_object() {
            Some("Resposta ACP inválida: resultado ausente ou inválido.".into())
        } else {
            None
        };
        let result = &v["result"];
        match req {
            Request::Initialize => {
                if let Some(error) = failure {
                    self.closed(error, io);
                    return;
                }
                if result["protocolVersion"].as_u64() != Some(VERSION) {
                    self.closed(
                        format!(
                            "Versão ACP incompatível: {} (esperada: {VERSION}).",
                            result["protocolVersion"]
                        ),
                        io,
                    );
                    return;
                }
                let capabilities = &result["agentCapabilities"];
                self.image_support = capabilities["promptCapabilities"]["image"] == true;
                let Some(cwd) = self.cwd.to_str() else {
                    self.closed(
                        "O caminho da pasta não pode ser representado no protocolo ACP.".into(),
                        io,
                    );
                    return;
                };
                let mut params = json!({"cwd":cwd, "mcpServers":[]});
                let method = if let Some(id) = io.session_id() {
                    params["sessionId"] = json!(id);
                    // Prefer native resume without replaying a potentially large history.
                    if capabilities["sessionCapabilities"]["resume"].is_object() {
                        "session/resume"
                    } else if capabilities["loadSession"] == true {
                        "session/load"
                    } else {
                        self.closed("Este agente ACP não oferece retomada de conversas salvas.".into(), io);
                        return;
                    }
                } else {
                    "session/new"
                };
                self.request(method, params, Request::Open, io);
            }
            Request::Open => {
                if let Some(error) = failure {
                    self.closed(error, io);
                    return;
                }
                // Unlike session/new, load and resume normally return no sessionId.
                if let Some(id) = result.get("sessionId")
                    && !io.bind_session(id.as_str().unwrap_or_default())
                {
                    return;
                }
                let Some(id) = io.session_id() else {
                    self.closed("O agente ACP não retornou o ID da sessão.".into(), io);
                    return;
                };
                self.session = Some(id.to_owned());
                self.controls = options::initial(result);
                self.publish_options(io);
                for update in std::mem::take(&mut self.opening_updates) {
                    self.session_update(update, io);
                }
                io.emit(Event::ImageSupport(self.image_support));
                io.emit(Event::Ready);
            }
            Request::Prompt => {
                let unresolved = if self.cancelling || result["stopReason"] == "cancelled" {
                    WorkState::Cancelled
                } else if failure.is_some() {
                    WorkState::Failed
                } else {
                    WorkState::Unknown
                };
                if let Some(error) = failure {
                    self.note(Kind::Error, error, io);
                    if !self.cancelling && self.prompt == PromptState::Accepted {
                        io.emit(Event::TurnFailed);
                    }
                } else {
                    if matches!(result["stopReason"].as_str(), Some("end_turn" | "max_tokens" | "max_turn_requests")) {
                        self.confirm_prompt(io);
                    }
                    match result["stopReason"].as_str() {
                        Some("end_turn") => {
                            if !self.cancelling {
                                io.emit(Event::TurnFinished);
                            }
                            if !self.cancelling && let Some(key) = self.answer_key.take() {
                                io.emit(Event::FinalAnswer(key));
                            }
                        }
                        Some("cancelled") => self.note(Kind::Info, "Geração interrompida.", io),
                        Some(reason) => {
                            self.note(Kind::Info, format!("Motivo da interrupção: {reason}"), io)
                        }
                        None => self.note(
                            Kind::Error,
                            "O agente ACP encerrou a resposta sem informar o motivo.",
                            io,
                        ),
                    }
                    if !self.cancelling && self.prompt == PromptState::Accepted
                        && !matches!(result["stopReason"].as_str(), Some("end_turn" | "cancelled"))
                    {
                        io.emit(Event::TurnFailed);
                    }
                }
                self.finish_turn(unresolved, io);
            }
            Request::Set { route, key, value } => {
                self.changing = false;
                let failure = failure.or_else(|| match route {
                    Route::Select | Route::Boolean => {
                        if !self.config_snapshot(result, io) {
                            Some("O agente não retornou as opções atualizadas.".into())
                        } else if !confirms(&self.controls, &key, route, &value) {
                            Some("O agente não confirmou o valor solicitado.".into())
                        } else {
                            None
                        }
                    }
                    Route::LegacyMode | Route::LegacyModel => {
                        self.legacy_value(route, &value, io);
                        None
                    }
                });
                if let Some(error) = failure {
                    self.note(
                        Kind::Error,
                        format!("Não foi possível alterar {key}: {error}"),
                        io,
                    );
                    self.required.insert(key, None);
                    self.discard_waiting_prompt(
                        "Mensagem não enviada: as opções solicitadas não foram aplicadas.",
                        io,
                    );
                } else {
                    self.required.insert(key, Some((route, value)));
                }
                while !self.changing {
                    let Some(next) = self.queued.pop_front() else {
                        break;
                    };
                    self.action(next, io);
                }
            }
        }
    }

    // A child has its own conversation and plan. Retain its actual tool activity
    // (OpenCode namespaces these call IDs), but never splice its reasoning, answer,
    // or plan into the parent's stream.
    fn child_content(&mut self, update: &mut Value, io: &mut Wire) {
        if matches!(update["sessionUpdate"].as_str(), Some("tool_call" | "tool_call_update"))
            && let Some(id) = update["toolCallId"].as_str().map(str::to_owned)
        {
            let _ = origin(&mut self.tool_origins, &id, None);
            let tool = self.tools.entry(id.clone()).or_default();
            tool.patch(update);
            tool.publish(self.turn, &id, io);
        }
    }

    fn child_notification(&mut self, params: &mut Value, io: &mut Wire) {
        if self.agent != Agent::OpenCode || self.session.is_none()
            || params["rootSessionId"].as_str() != self.session.as_deref()
        {
            return;
        }
        let Some(child) = params["childSessionId"].as_str().filter(|s| !s.is_empty()) else { return };
        match params["type"].as_str() {
            Some("status") => self.work.child_status(child, params, io),
            Some("update") => {
                self.work.observed_child(child, params["title"].as_str(), io);
                self.child_content(&mut params["update"], io);
            }
            _ => {}
        }
    }

    fn session_update(&mut self, mut params: Value, io: &mut Wire) {
        if self.session.is_none() {
            let tag = &params["update"]["sessionUpdate"];
            if matches!(
                tag.as_str(),
                Some("config_option_update" | "current_mode_update" | "usage_update" | "available_commands_update")
            ) && (tag != "available_commands_update" || params["update"]["availableCommands"].is_array())
                && self.pending.values().any(|p| matches!(p, Request::Open))
            {
                // Keep the latest bootstrap state for each candidate session. A
                // cost-only update changes the transcript, not the context snapshot.
                let cost_only = tag == "usage_update"
                    && context_usage(&params["update"]) == (None, None);
                self.opening_updates.retain(|p| {
                    p["sessionId"] != params["sessionId"]
                        || &p["update"]["sessionUpdate"] != tag
                        || (cost_only && context_usage(&p["update"]) != (None, None))
                });
                self.opening_updates.push(params);
            }
            return;
        }
        if params["sessionId"].as_str() != self.session.as_deref() {
            return;
        }
        let Some(v) = params.get_mut("update") else {
            return;
        };
        if self.agent == Agent::OpenCode
            && let Some(child) = child_id(v)
        {
            self.work.observed_child(child, v["_meta"]["opencode/child-session"]["title"].as_str(), io);
            self.child_content(v, io);
            return;
        }
        match v["sessionUpdate"].as_str() {
            Some(name @ ("agent_message_chunk" | "agent_thought_chunk")) => {
                let kind = if name == "agent_message_chunk" {
                    Kind::Assistant
                } else {
                    Kind::Thought
                };
                let Some(text) = v
                    .get_mut("content")
                    .and_then(block)
                    .filter(|s| !s.is_empty())
                else {
                    return;
                };
                let message = v["messageId"].as_str();
                if message.is_some_and(|id| origin(&mut self.message_origins, id, self.turn) != self.turn) {
                    return;
                }
                self.confirm_prompt(io);
                let new_chunk = self.chunk_kind != Some(kind) || self.chunk_id.as_deref() != message;
                if new_chunk {
                    self.end_chunk(io);
                    self.chunk_group += 1;
                    self.chunk_kind = Some(kind);
                    self.chunk_id = message.map(str::to_owned);
                }
                let key = if let (Kind::Assistant, Some(message)) = (kind, message) {
                    format!("acp:{}:{kind:?}:id:{message}", self.turn)
                } else {
                    format!("acp:{}:stream:{}", self.turn, self.chunk_group)
                };
                if new_chunk {
                    self.answer_key = (kind == Kind::Assistant).then(|| key.clone());
                }
                io.emit(Event::Text {
                    kind,
                    key,
                    text,
                    append: true,
                });
            }
            Some(tag @ ("tool_call" | "tool_call_update")) => {
                let Some(id) = v["toolCallId"].as_str().filter(|id| !id.is_empty()).map(str::to_owned) else {
                    return;
                };
                let owner = origin(&mut self.tool_origins, &id, Some(self.turn));
                if tag == "tool_call" {
                    if owner != Some(self.turn) { return; }
                    self.confirm_prompt(io);
                    self.answer_key = None;
                }
                if tag == "tool_call" || self.chunk_kind != Some(Kind::Thought) {
                    self.end_chunk(io);
                }
                self.work.tool(self.agent, self.turn, &id, v, io);
                let tool = self.tools.entry(id.clone()).or_default();
                tool.patch(v);
                tool.publish(self.turn, &id, io);
            }
            Some("plan") => {
                let Some(entries) = v["entries"].as_array() else {
                    return;
                };
                self.answer_key = None;
                if self.chunk_kind != Some(Kind::Thought) {
                    self.end_chunk(io);
                }
                self.work.plan(entries, io);
            }
            Some("usage_update") => {
                let (used, total) = context_usage(v);
                let mut text = usage::context(used, total);
                usage::cost(
                    &mut text,
                    v["cost"]["amount"].as_f64(),
                    v["cost"]["currency"].as_str(),
                );
                if !text.is_empty() {
                    io.emit(Event::Text {
                        kind: Kind::Usage,
                        key: format!("acp:{}:usage", self.turn),
                        text,
                        append: false,
                    });
                }
                if used.is_some() || total.is_some() {
                    io.emit(Event::ContextUsage { used, total });
                }
            }
            Some("notice") => {
                if let Some(title) = v["title"].as_str() {
                    let text = if let Some(body) = v["description"].as_str() {
                        format!("{title}\n{body}")
                    } else {
                        title.into()
                    };
                    self.note(
                        if v["severity"] == "error" {
                            Kind::Error
                        } else {
                            Kind::Info
                        },
                        text,
                        io,
                    );
                }
            }
            Some("current_mode_update") => {
                if let Some(value) = v["currentModeId"].as_str() {
                    self.legacy_value(Route::LegacyMode, value, io);
                }
            }
            Some("available_commands_update") => {
                if let Some(list) = v.get_mut("availableCommands").filter(|v| v.is_array())
                    && *list != self.commands
                {
                    self.commands = list.take();
                    let mut seen = HashSet::new();
                    let commands = self.commands.as_array().unwrap().iter().filter_map(|row| {
                        let name = row["name"].as_str()?;
                        let description = row["description"].as_str()
                            .filter(|text| !text.is_empty())
                            .or_else(|| row["input"]["hint"].as_str()).unwrap_or_default();
                        if !seen.insert(name.strip_prefix('/').unwrap_or(name)) { return None; }
                        ChatCommand::slash(name, description)
                    }).collect();
                    io.emit(Event::Commands(commands));
                }
            }
            Some("config_option_update") => {
                self.config_snapshot(v, io);
            }
            // The UI echoes dispatch locally. A provider's user_message_chunk is not
            // a second user message. Unadvertised optional extensions are ignored.
            _ => {}
        }
    }
}

impl Protocol for Driver {
    fn start(&mut self, io: &mut Wire) {
        if !self.cwd.is_absolute() {
            match std::path::absolute(&self.cwd) {
                Ok(path) => self.cwd = path,
                Err(e) => {
                    self.closed(
                        format!("Não foi possível resolver o caminho da pasta: {e}"),
                        io,
                    );
                    return;
                }
            }
        }
        let mut capabilities = json!({"session":{"configOptions":{"boolean":{}},"notices":{}}});
        if self.agent == Agent::OpenCode {
            capabilities["_meta"] = json!({"opencode/child-session-updates":true});
        }
        self.request(
            "initialize",
            json!({"protocolVersion":VERSION,
                "clientInfo":{"name":"phoenix", "version":env!("CARGO_PKG_VERSION")},
                "clientCapabilities":capabilities
            }),
            Request::Initialize,
            io,
        );
    }

    fn action(&mut self, a: Action, io: &mut Wire) {
        if self.changing && matches!(a, Action::Set { .. } | Action::Send(_)) {
            self.queued.push_back(a);
            return;
        }
        let Some(session) = self.session.as_deref() else {
            self.note(Kind::Error, "A sessão ACP ainda não está pronta.", io);
            if matches!(a, Action::Send(_)) { io.emit(Event::SendRejected); }
            io.emit(Event::Busy(false));
            return;
        };
        match a {
            Action::Send(prompt) => {
                if self.prompt != PromptState::Idle {
                    self.note(Kind::Error, "Já existe uma resposta em andamento.", io);
                    io.emit(Event::SendRejected);
                    return;
                }
                if !self.required.drain().all(|(key, change)| {
                    change.is_some_and(|(route, value)| confirms(&self.controls, &key, route, &value))
                }) {
                    self.note(Kind::Error, "Mensagem não enviada: confira as opções efetivas antes de tentar novamente.", io);
                    io.emit(Event::SendRejected);
                    io.emit(Event::Busy(false));
                    return;
                }
                if !self.image_support && prompt.has_images() {
                    self.note(Kind::Error, "O agente ACP não aceita imagens.", io);
                    io.emit(Event::SendRejected);
                    io.emit(Event::Busy(false));
                    return;
                }
                let mut params = json!({"sessionId":session});
                params["prompt"] = prompt.into_content(self.agent);
                self.end_chunk(io);
                self.turn = self.request("session/prompt", params, Request::Prompt, io);
                if io.failure.is_some() || io.closed {
                    self.pending.remove(&self.turn);
                    io.emit(Event::SendRejected);
                    io.emit(Event::Busy(false));
                    return;
                }
                self.answer_key = None;
                self.prompt = PromptState::AwaitingActivity;
            }
            Action::Set { key, value } => {
                let Some((route, method, params)) = self
                    .controls
                    .iter()
                    .find(|c| c.setting.key == key)
                    .and_then(|c| {
                        c.change(session, &value)
                            .map(|(method, params)| (c.route, method, params))
                    })
                else {
                    self.note(Kind::Error, format!("Opção indisponível: {key}."), io);
                    self.required.insert(key, None);
                    self.discard_waiting_prompt(
                        "Mensagem não enviada: as opções solicitadas não foram aplicadas.",
                        io,
                    );
                    return;
                };
                self.changing = true;
                self.request(method, params, Request::Set { route, key, value }, io);
            }
            Action::Cancel => {
                if self.prompt != PromptState::Idle && !self.cancelling {
                    self.cancelling = true;
                    io.send(json!({"jsonrpc":"2.0", "method":"session/cancel", "params":{"sessionId":session}}));
                    self.cancel_permissions(io);
                    self.end_chunk(io);
                    for (id, tool) in &mut self.tools {
                        if tool.cancel() {
                            tool.publish(self.turn, id, io);
                        }
                    }
                }
                self.discard_waiting_prompt("Mensagem cancelada antes do envio.", io);
            }
            Action::Reply { id, choice } => {
                let Some(ask) = self.permissions.remove(&id) else {
                    return;
                };
                if ask.choices.contains(&choice) {
                    io.send(json!({"jsonrpc":"2.0", "id":ask.rpc_id, "result":{"outcome":{"outcome":"selected", "optionId":choice}}}));
                } else {
                    Self::cancel_permission(ask.rpc_id, io);
                    self.note(
                        Kind::Error,
                        "Permissão cancelada: opção de resposta desconhecida.",
                        io,
                    );
                }
                io.emit(Event::DismissAsk(id));
            }
        }
    }

    fn frame(&mut self, mut v: Value, io: &mut Wire) {
        if v.get("method").is_some() {
            let id = v.get_mut("id").map(Value::take);
            match (v["method"].as_str(), id) {
                (Some("session/update"), None) => self.session_update(v["params"].take(), io),
                (Some("opencode/session/child_update"), None) => self.child_notification(&mut v["params"], io),
                (Some("$/cancel_request"), None) => { self.withdraw(&v["params"]["requestId"], io); }
                (Some("session/request_permission"), Some(id)) => self.permission(id, &mut v["params"], io),
                (_, Some(id)) => io.send(json!({"jsonrpc":"2.0", "id":id, "error":{"code":-32601, "message":"Unsupported client method"}})),
                _ => {}
            }
        } else if let Some(id) = v["id"].as_u64()
            && let Some(req) = self.pending.remove(&id)
        {
            self.response(req, v, io);
        }
    }
}
