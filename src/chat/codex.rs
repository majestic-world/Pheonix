use super::{Action, Choice, Event, Kind, Setting, Wire, usage};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::Path;

mod output;
mod progress;
mod requests;
mod skills;
mod speed;
use requests::Prompt;
#[cfg(test)]
mod tests;

pub(super) struct Driver {
    cwd: String,
    full_access: bool,
    seq: u64,
    pending: HashMap<u64, &'static str>,
    thread: String,
    turn: Option<String>,
    last_turn: Option<String>,
    progress: progress::Progress,
    starting: bool,
    cancel: bool,
    answer: Option<Answer>,
    started_phase: Option<(String, bool)>,
    models: Vec<Value>,
    modes: Vec<Value>,
    skills: Vec<(String, String)>,
    skills_dirty: bool,
    model: String,
    effort: String,
    summary: String,
    tier: String,
    turn_tiers_supported: bool,
    fast_enabled: bool,
    output_schema: Option<Value>,
    mode: String,
    approval: String,
    sandbox: String,
    defaults: Value,
    restore_sandbox: bool,
    changes: HashMap<String, String>,
    output: output::Output,
    prompts: HashMap<String, Prompt>,
}

enum Answer {
    Final(String),
    Unphased(String),
}

fn s<'a>(v: &'a Value, field: &str) -> &'a str {
    v[field].as_str().unwrap_or_default()
}
fn rows(v: &Value) -> &[Value] {
    v.as_array().map(Vec::as_slice).unwrap_or_default()
}
fn choice(id: &str, label: &str) -> Choice {
    Choice {
        id: id.into(),
        label: label.into(),
    }
}
fn setting(key: &str, label: &str, value: &str, choices: Vec<Choice>) -> Setting {
    Setting {
        key: key.into(),
        label: label.into(),
        value: value.into(),
        choices,
    }
}
fn text(io: &mut Wire, kind: Kind, key: String, text: String, append: bool) {
    if !text.is_empty() {
        io.emit(Event::Text {
            kind,
            key,
            text,
            append,
        });
    }
}

impl Driver {
    pub(super) fn new(full_access: bool, cwd: &Path) -> Self {
        Self {
            cwd: cwd.to_string_lossy().into_owned(),
            full_access,
            seq: 0,
            pending: HashMap::new(),
            thread: String::new(),
            turn: None,
            last_turn: None,
            progress: progress::Progress::default(),
            starting: false,
            cancel: false,
            answer: None,
            started_phase: None,
            models: vec![],
            modes: vec![],
            skills: Vec::new(),
            skills_dirty: false,
            model: String::new(),
            effort: String::new(),
            summary: String::new(),
            tier: String::new(),
            turn_tiers_supported: false,
            fast_enabled: false,
            output_schema: None,
            mode: String::new(),
            approval: String::new(),
            sandbox: String::new(),
            defaults: Value::Null,
            restore_sandbox: false,
            changes: HashMap::new(),
            output: output::Output::default(),
            prompts: HashMap::new(),
        }
    }
    fn rpc(&mut self, method: &'static str, params: Value, io: &mut Wire) {
        self.seq += 1;
        self.pending.insert(self.seq, method);
        let mut frame = json!({"method":method,"id":self.seq});
        frame["params"] = params;
        io.send(frame);
    }
    fn image_support(&self) -> bool {
        self.selected_model().is_some_and(|model| {
            // Older catalogs omit inputModalities; its schema default includes images.
            model.get("inputModalities").is_none_or(|modalities| {
                rows(modalities).iter().any(|modality| modality == "image")
            })
        })
    }
    fn settings(&self) -> Vec<Setting> {
        let selected = self.selected_model();
        let mut models: Vec<_> = self
            .models
            .iter()
            .map(|m| choice(s(m, "model"), s(m, "displayName")))
            .collect();
        if selected.is_none() && !self.model.is_empty() {
            models.push(choice(&self.model, &self.model));
        }
        let efforts = selected
            .into_iter()
            .flat_map(|m| rows(&m["supportedReasoningEfforts"]))
            .map(|r| {
                let e = s(r, "reasoningEffort");
                choice(
                    e,
                    match e {
                        "none" => "Nenhum",
                        "minimal" => "Mínimo",
                        "low" => "Baixo",
                        "medium" => "Médio",
                        "high" => "Alto",
                        "xhigh" => "Muito alto",
                        other => other,
                    },
                )
            })
            .collect::<Vec<_>>();
        let mut opts = vec![setting("model", "Modelo", &self.model, models)];
        if !efforts.is_empty() {
            opts.push(setting(
                "effort",
                "Esforço de raciocínio",
                &self.effort,
                efforts,
            ));
        }
        let mut summaries = vec![
            choice("auto", "Automático"),
            choice("concise", "Conciso"),
            choice("detailed", "Detalhado"),
            choice("none", "Nenhum"),
        ];
        if self.summary.is_empty() {
            summaries.insert(0, choice("", "Conforme a configuração"));
        }
        opts.push(setting(
            "summary",
            "Resumo do raciocínio",
            &self.summary,
            summaries,
        ));
        if let Some(model) = selected {
            self.speed_settings(model, &mut opts);
        }
        if !self.modes.is_empty() {
            opts.push(setting(
                "mode",
                "Colaboração",
                &self.mode,
                self.modes
                    .iter()
                    .map(|m| {
                        choice(
                            s(m, "mode"),
                            match s(m, "mode") {
                                "default" => "Padrão",
                                "plan" => "Planejamento",
                                _ => s(m, "name"),
                            },
                        )
                    })
                    .collect(),
            ));
        }
        opts.push(setting(
            "schema",
            "Esquema JSON da resposta (opcional)",
            &self
                .output_schema
                .as_ref()
                .map(Value::to_string)
                .unwrap_or_default(),
            vec![],
        ));
        if self.full_access {
            // This thread explicitly selected its launch policy, not the user's config.
            return opts;
        }
        opts.push(setting(
            "approval",
            "Política de aprovação",
            &self.approval,
            vec![
                choice("", "Conforme a configuração"),
                choice("untrusted", "Perguntar sobre comandos não confiáveis"),
                choice("on-request", "Quando solicitado"),
            ],
        ));
        opts.push(setting(
            "sandbox",
            "Isolamento",
            &self.sandbox,
            vec![
                choice("", "Conforme a configuração"),
                choice("readOnly", "Somente leitura"),
                choice("workspaceWrite", "Gravação na área de trabalho"),
            ],
        ));
        opts
    }
    fn interrupt(&mut self, io: &mut Wire) {
        if let Some(id) = self.turn.as_ref() {
            self.rpc(
                "turn/interrupt",
                json!({"threadId":self.thread,"turnId":id}),
                io,
            );
        }
    }

    fn observe_turn(&mut self, turn: &Value, io: &mut Wire) {
        if self.turn.is_none() && let Some(id) = turn["id"].as_str()
            && !id.trim().is_empty() && Some(id) != self.last_turn.as_deref()
        {
            self.turn = Some(id.into());
            if std::mem::take(&mut self.starting) {
                io.emit(Event::SendAccepted);
            }
            io.emit(Event::Busy(true));
            self.progress.start_turn(io);
            if self.cancel {
                self.interrupt(io);
            }
        }
    }

    fn observe_item(&mut self, item: &Value, starting: bool) {
        // Older servers omit phase. Infer an answer only from their last agent
        // message, not a preamble followed by a tool, plan or reasoning item.
        if matches!(self.answer, Some(Answer::Unphased(_))) {
            self.answer = None;
        }
        if item["type"] != "agentMessage" {
            return;
        }
        let id = s(item, "id");
        if id.is_empty() {
            return;
        }
        // A start may already identify the phase even when the snapshot omits it.
        let explicit = item["phase"].as_str().map(|phase| phase == "final_answer");
        if starting {
            self.started_phase = explicit.map(|is_final| (id.into(), is_final));
        } else if !s(item, "text").is_empty() {
            let started = self.started_phase.take_if(|(key, _)| key.as_str() == id);
            match explicit.or_else(|| started.map(|(_, is_final)| is_final)) {
                Some(true) => self.answer = Some(Answer::Final(id.into())),
                None if !matches!(self.answer, Some(Answer::Final(_))) => {
                    self.answer = Some(Answer::Unphased(id.into()));
                }
                _ => {}
            }
        }
    }
}

impl super::Protocol for Driver {
    fn start(&mut self, io: &mut Wire) {
        self.rpc("initialize", json!({"clientInfo":{"name":"phoenix_ide","version":env!("CARGO_PKG_VERSION")},"capabilities":{"experimentalApi":true,"requiredHumanApproval":true,"requestAttestation":false}}), io);
    }
    fn action(&mut self, a: Action, io: &mut Wire) {
        match a {
            Action::Send(input)
                if !self.thread.is_empty() && !self.starting && self.turn.is_none() =>
            {
                if input.has_images() && !self.image_support() {
                    text(io, Kind::Error, "send-error".into(),
                        "O modelo do Codex não confirmou suporte a imagens. Remova os anexos ou escolha outro modelo.".into(), false);
                    io.emit(Event::SendRejected);
                    io.emit(Event::Busy(false));
                    return;
                }
                let mut p = json!({"threadId":self.thread,"approvalsReviewer":"user"});
                p["input"] = self.turn_input(input);
                if !self.model.is_empty() {
                    p["model"] = json!(self.model);
                }
                if !self.effort.is_empty() {
                    p["effort"] = json!(self.effort);
                }
                if !self.summary.is_empty() {
                    p["summary"] = json!(self.summary);
                }
                if !self.tier.is_empty() {
                    p["serviceTierForTurn"] = json!(self.tier);
                }
                if let Some(schema) = &self.output_schema {
                    p["outputSchema"] = schema.clone();
                }
                if !self.mode.is_empty() {
                    p["collaborationMode"] = json!({"mode":self.mode,"settings":{"model":self.model,"reasoning_effort":p["effort"],"developer_instructions":null}});
                }
                if !self.approval.is_empty() {
                    p["approvalPolicy"] = json!(self.approval);
                } else if !self.defaults["approval"].is_null() {
                    p["approvalPolicy"] = self.defaults["approval"].clone();
                }
                if self.sandbox.is_empty() && self.restore_sandbox {
                    if !self.defaults["profile"].is_null() {
                        p["permissions"] = self.defaults["profile"].clone();
                    } else if !self.defaults["sandbox"].is_null() {
                        p["sandboxPolicy"] = self.defaults["sandbox"].clone();
                    }
                }
                if self.sandbox == "readOnly" {
                    p["sandboxPolicy"] = json!({"type":"readOnly","networkAccess":false});
                }
                if self.sandbox == "workspaceWrite" {
                    p["sandboxPolicy"] = json!({"type":"workspaceWrite","writableRoots":[],"networkAccess":false,"excludeTmpdirEnvVar":true,"excludeSlashTmp":true});
                }
                self.rpc("turn/start", p, io);
                if io.failure.is_some() || io.closed {
                    self.pending.remove(&self.seq);
                    io.emit(Event::SendRejected);
                    io.emit(Event::Busy(false));
                } else {
                    self.starting = true;
                }
            }
            Action::Send(_) => {
                text(
                    io,
                    Kind::Error,
                    "send-error".into(),
                    "O Codex não está pronto para uma nova mensagem.".into(),
                    false,
                );
                io.emit(Event::SendRejected);
                io.emit(Event::Busy(self.turn.is_some()));
            }
            Action::Cancel => {
                if !self.cancel && (self.starting || self.turn.is_some()) {
                    self.cancel = true;
                    self.interrupt(io);
                }
            }
            Action::Reply { id, choice } => self.reply(&id, &choice, io),
            Action::Set { key, value } => {
                if !self.settings().iter().any(|s| {
                    s.key == key
                        && (s.choices.is_empty() || s.choices.iter().any(|c| c.id == value))
                }) {
                    return;
                }
                match key.as_str() {
                    "model" if self.model == value => return,
                    "model" => {
                        self.model = value;
                        self.tier.clear();
                        self.effort = self.selected_model()
                            .map(|m| s(m, "defaultReasoningEffort"))
                            .unwrap_or_default()
                            .into();
                        io.emit(Event::ImageSupport(self.image_support()));
                    }
                    "tier" => self.tier = value,
                    "fastMode" => self.set_fast_mode(value == "on"),
                    "summary" => self.summary = value,
                    "schema" if value.trim().is_empty() => self.output_schema = None,
                    "schema" => {
                        match serde_json::from_str::<Value>(&value) {
                            Ok(schema) if schema.is_object() => self.output_schema = Some(schema),
                            _ => {
                                text(io,Kind::Error,"schema-error".into(),"Informe um objeto de esquema JSON válido ou deixe o campo vazio.".into(),false);
                                return;
                            }
                        }
                    }
                    "mode" => self.mode = value,
                    "effort" => self.effort = value,
                    "approval" => self.approval = value,
                    "sandbox" => {
                        self.restore_sandbox = value.is_empty();
                        self.sandbox = value;
                    }
                    _ => return,
                }
                io.emit(Event::Options(self.settings()));
            }
        }
    }
    fn frame(&mut self, mut v: Value, io: &mut Wire) {
        if v["method"].is_string() {
            let mut p = v["params"].take();
            let method = s(&v, "method");
            if !v["id"].is_null() {
                self.request(method, &v["id"], &p, io);
            } else if method == "thread/started" {
                self.progress.child_started(&p["thread"], &self.thread, self.turn.as_deref().or(self.last_turn.as_deref()), io);
            } else if method == "thread/status/changed" {
                self.progress.child_status(s(&p, "threadId"), &p["status"], self.turn.as_deref(), io);
            } else if p["threadId"].as_str().is_none_or(|id| id == self.thread) {
                self.notice(method, &mut p, io);
            }
            return;
        }
        let Some((id, method)) = v["id"]
            .as_u64()
            .and_then(|id| self.pending.remove(&id).map(|m| (id, m)))
        else {
            return;
        };
        if method == "skills/list" {
            // Optional on older app-servers. A missing/error result leaves the catalog empty.
            self.received_skills(&v["result"], io);
            return;
        }
        if method == "experimentalFeature/list" {
            // Optional discovery: absent or rejected means no Fast control.
            self.received_features(&v["result"], io);
            return;
        }
        if let Some(error) = v.get("error") {
            let message = format!("{method}: {}", s(error, "message"));
            if matches!(method, "initialize" | "thread/start" | "thread/resume") {
                io.emit(Event::Closed(message));
            } else {
                text(io, Kind::Error, format!("rpc-{id}"), message, false);
            }
            if method == "turn/start" && self.starting {
                self.starting = false;
                self.cancel = false;
                io.emit(Event::SendRejected);
                io.emit(Event::Busy(false));
            } else if method == "turn/interrupt" {
                self.cancel = false;
                io.emit(Event::InterruptRejected);
            }
            return;
        }
        let r = &v["result"];
        match method {
            "initialize" => {
                self.turn_tiers_supported = speed::supports_turn_tier(s(r, "userAgent"));
                io.send(json!({"method":"initialized"}));
                let mut params = json!({"cwd":self.cwd,"approvalsReviewer":"user"});
                if self.full_access {
                    params["approvalPolicy"] = json!("never");
                    params["sandbox"] = json!("danger-full-access");
                }
                if let Some(id) = io.session_id() {
                    params["threadId"] = json!(id);
                    // Keep the full conversation in Codex, not in one unbounded RPC frame.
                    params["excludeTurns"] = json!(true);
                    self.rpc("thread/resume", params, io);
                } else {
                    self.rpc("thread/start", params, io);
                }
            }
            "thread/start" | "thread/resume" => {
                if self.full_access && (r["approvalPolicy"] != "never" || r["sandbox"]["type"] != "dangerFullAccess") {
                    io.emit(Event::Closed("O Codex não confirmou a política de acesso total solicitada.".into()));
                    return;
                }
                let id = s(&r["thread"], "id");
                if !io.bind_session(id) { return; }
                self.thread = id.into();
                self.model = s(r, "model").into();
                self.effort = s(r, "reasoningEffort").into();
                self.defaults = json!({"approval":r["approvalPolicy"],"sandbox":r["sandbox"],"profile":r["activePermissionProfile"]["id"],"provider":r["modelProvider"],"tier":r["serviceTier"]});
                let mut params = json!({});
                if let Some(provider) = r["modelProvider"].as_str() {
                    params["modelProvider"] = json!(provider);
                }
                self.rpc("model/list", params, io);
                if self.turn_tiers_supported {
                    self.rpc("experimentalFeature/list", json!({"threadId":self.thread}), io);
                }
                self.rpc("collaborationMode/list", json!({}), io);
                self.list_skills(false, io);
                io.emit(Event::Options(self.settings()));
                io.emit(Event::ImageSupport(self.image_support()));
                io.emit(Event::Ready);
            }
            "model/list" => {
                self.models.extend(
                    rows(&r["data"])
                        .iter()
                        .filter(|m| m["hidden"] != true && !s(m, "model").is_empty())
                        .cloned(),
                );
                if self.effort.is_empty() {
                    if let Some(m) = self.models.iter().find(|m| s(m, "model") == self.model) {
                        self.effort = s(m, "defaultReasoningEffort").into();
                    }
                }
                io.emit(Event::ImageSupport(self.image_support()));
                io.emit(Event::Options(self.settings()));
                if let Some(cursor) = r["nextCursor"].as_str() {
                    self.rpc(
                        "model/list",
                        json!({"cursor":cursor,"modelProvider":self.defaults["provider"]}),
                        io,
                    );
                }
            }
            "collaborationMode/list" => {
                self.modes = rows(&r["data"])
                    .iter()
                    .filter(|m| m["mode"].is_string())
                    .cloned()
                    .collect();
                if self.modes.iter().any(|m| s(m, "mode") == "default") {
                    self.mode = "default".into();
                }
                io.emit(Event::Options(self.settings()));
            }
            "turn/start" if self.starting => {
                self.observe_turn(&r["turn"], io);
                if self.turn.is_none() {
                    self.starting = false;
                    self.cancel = false;
                    text(
                        io,
                        Kind::Error,
                        "turn-error".into(),
                        "O Codex não retornou o identificador do turno.".into(),
                        false,
                    );
                    io.emit(Event::SendRejected);
                    io.emit(Event::Busy(false));
                }
            }
            _ => {}
        }
    }
}

impl Driver {
    fn notice(&mut self, method: &str, p: &mut Value, io: &mut Wire) {
        let is_current = !self.thread.is_empty()
            && p["threadId"].as_str() == Some(self.thread.as_str())
            && self.turn.as_deref().is_some_and(|turn| p["turnId"] == turn);
        if matches!(method, "item/started" | "item/completed") && p["item"]["type"] == "subAgentActivity" {
            // Children can finish asynchronously after the parent turn stops. Do
            // not feed their activity into answer detection or reopen the turn.
            if p["threadId"] == self.thread.as_str() && let Some(turn) = p["turnId"].as_str() {
                let just_finished = self.turn.is_none()
                    && self.last_turn.as_deref().is_some_and(|turn| p["turnId"] == turn);
                self.progress.activity(&p["item"], &self.thread, turn, progress::item_time(p), is_current || just_finished, io);
            }
            return;
        }
        if method.starts_with("item/")
            && p["turnId"].as_str().is_some_and(|id| Some(id) != self.turn.as_deref())
        {
            return;
        }
        let id = s(p, "itemId");
        match method {
            "skills/changed" if !self.thread.is_empty() => self.invalidate_skills(io),
            // Other metered buckets (`limitId`) are not the plan's own limits.
            "account/rateLimits/updated"
                if p["rateLimits"]["limitId"].as_str().is_none_or(|id| id == "codex") =>
            {
                let reading = crate::quota::codex::reading(&p["rateLimits"]);
                if !reading.windows.is_empty() || reading.plan.is_some() || reading.credits.is_some() {
                    io.emit(Event::RateLimits(reading));
                }
            }
            "thread/tokenUsage/updated"
                if !self.thread.is_empty() && p["threadId"].as_str() == Some(self.thread.as_str()) =>
            {
                let tokens = &p["tokenUsage"];
                let last = &tokens["last"];
                let used = last["totalTokens"].as_u64();
                let total = tokens["modelContextWindow"].as_u64();
                let mut summary = String::new();
                for (key, label) in [
                    ("inputTokens", "entrada"),
                    ("cachedInputTokens", "entrada em cache"),
                    ("outputTokens", "saída"),
                    ("reasoningOutputTokens", "raciocínio"),
                    ("totalTokens", "total da última chamada"),
                ] {
                    usage::metric(&mut summary, label, last[key].as_u64());
                }
                usage::metric(
                    &mut summary,
                    "total da conversa",
                    tokens["total"]["totalTokens"].as_u64(),
                );
                usage::metric(&mut summary, "janela de contexto", total);
                if !summary.is_empty() {
                    text(
                        io,
                        Kind::Usage,
                        format!("{}:tokens", s(p, "turnId")),
                        summary,
                        false,
                    );
                }
                if used.is_some() || total.is_some() {
                    io.emit(Event::ContextUsage { used, total });
                }
            }
            "model/rerouted" => text(
                io,
                Kind::Info,
                format!("{}:model", s(p, "turnId")),
                format!(
                    "Modelo redirecionado: {} → {} ({})",
                    s(p, "fromModel"),
                    s(p, "toModel"),
                    s(p, "reason")
                ),
                false,
            ),
            "warning" | "guardianWarning" => {
                text(io, Kind::Info, method.into(), s(p, "message").into(), false)
            }
            "configWarning" => text(
                io,
                Kind::Info,
                "config-warning".into(),
                [s(p, "summary"), s(p, "details")]
                    .into_iter()
                    .filter(|v| !v.is_empty())
                    .collect::<Vec<_>>()
                    .join("\n"),
                false,
            ),
            "turn/started" if p["threadId"] == self.thread.as_str()
                && !self.thread.is_empty()
                && p["turn"]["status"].as_str().is_none_or(|status| status == "inProgress") => {
                self.observe_turn(&p["turn"], io);
            }
            "turn/completed" => {
                if let Some(e) = p["turn"]["error"]["message"].as_str() {
                    text(
                        io,
                        Kind::Error,
                        format!("turn-error-{}", s(&p["turn"], "id")),
                        e.into(),
                        false,
                    );
                }
                if self
                    .turn
                    .as_deref()
                    .is_some_and(|turn| turn == s(&p["turn"], "id"))
                {
                    if !self.cancel && p["turn"]["status"] != "interrupted" {
                        if !p["turn"]["error"].is_null() || p["turn"]["status"] == "failed" {
                            io.emit(Event::TurnFailed);
                        } else if p["turn"]["status"] == "completed" {
                            io.emit(Event::TurnFinished);
                        }
                    }
                    if !self.cancel && p["turn"]["status"] == "completed" && p["turn"]["error"].is_null()
                        && let Some(Answer::Final(key) | Answer::Unphased(key)) = self.answer.take()
                    {
                        io.emit(Event::FinalAnswer(key));
                    }
                    self.finish(io);
                }
            }
            "error" => {
                text(
                    io,
                    Kind::Error,
                    format!("turn-error-{}", s(p, "turnId")),
                    s(&p["error"], "message").into(),
                    false,
                );
                if p["willRetry"] == false && self.turn.as_deref().is_some_and(|id| p["turnId"] == id) {
                    if !self.cancel { io.emit(Event::TurnFailed); }
                    self.finish(io);
                }
            }
            "serverRequest/resolved" => self.resolve_request(&p["requestId"], io),
            "item/agentMessage/delta" | "item/plan/delta" => {
                text(io, Kind::Assistant, id.into(), s(p, "delta").into(), true)
            }
            "item/reasoning/summaryTextDelta" | "item/reasoning/textDelta" => {
                let (part, index) = if method.contains("summary") {
                    ("summary", p["summaryIndex"].as_u64())
                } else {
                    ("content", p["contentIndex"].as_u64())
                };
                self.output.thought(id, part, index.unwrap_or(0), s(p, "delta"), io);
            }
            "item/reasoning/summaryPartAdded" => {
                self.output.section(id, p["summaryIndex"].as_u64().unwrap_or(0), io);
            }
            "item/fileChange/patchUpdated" => {
                self.output.changes(id, &p["changes"], false, io);
            }
            "item/fileChange/outputDelta" | "item/commandExecution/outputDelta" => text(
                io,
                Kind::Tool,
                format!("{id}:output"),
                s(p, "delta").into(),
                true,
            ),
            "item/mcpToolCall/progress" => text(
                io,
                Kind::Tool,
                format!("{id}:progress"),
                s(p, "message").into(),
                false,
            ),
            "turn/diff/updated" => {
                if let Some(diff) = p["diff"].as_str() {
                    io.emit(Event::Code {
                        key: format!("{}:diff", s(p, "turnId")),
                        path: Some("Alterações aplicadas no turno".into()),
                        text: diff.into(), append: false, done: true,
                    });
                }
            }
            "turn/plan/updated" if is_current => self.progress.plan(&p["plan"], io),
            "item/started" | "item/completed" => {
                let item = &p["item"];
                if self.turn.is_some() {
                    if is_current && item["type"] == "collabAgentToolCall" {
                        self.progress.collab(item, &self.thread, s(p, "turnId"), progress::item_time(p), io);
                    }
                    self.observe_item(item, method == "item/started");
                }
                if s(item, "type") == "fileChange" {
                    let key = s(item, "id");
                    if method == "item/completed" {
                        self.changes.remove(key);
                    } else {
                        let paths = rows(&item["changes"])
                            .iter()
                            .map(|c| s(c, "path"))
                            .collect::<Vec<_>>()
                            .join("\n");
                        if !paths.is_empty() {
                            self.changes.insert(key.into(), paths);
                        }
                    }
                    self.output.changes(key, &item["changes"], method == "item/completed", io);
                } else if s(item, "type") == "reasoning" {
                    self.output.reasoning_item(item, method == "item/completed", io);
                    return;
                }
                if let Some(item) = p.get_mut("item") {
                    render_item(item, io);
                }
            }
            _ => {}
        }
    }
    fn finish(&mut self, io: &mut Wire) {
        self.last_turn = self.turn.take();
        self.starting = false;
        self.cancel = false;
        self.answer = None;
        self.started_phase = None;
        // Replies to either request can arrive after completion, even during the next turn.
        self.pending.retain(|_, method| !matches!(*method, "turn/start" | "turn/interrupt"));
        for (id, _) in self.prompts.drain() {
            io.emit(Event::DismissAsk(id));
        }
        self.changes.clear();
        self.output.finish(io);
        io.emit(Event::Busy(false));
    }
}

fn render_item(item: &mut Value, io: &mut Wire) {
    if matches!(s(item, "type"), "mcpToolCall" | "dynamicToolCall") {
        output::omit_media(item);
    }
    let id = s(item, "id");
    let ty = s(item, "type");
    match ty {
        "agentMessage" | "plan" => text(
            io,
            Kind::Assistant,
            id.into(),
            s(item, "text").into(),
            false,
        ),
        "commandExecution" => {
            let code = item["exitCode"]
                .as_i64()
                .map(|v| format!(" (código {v})"))
                .unwrap_or_default();
            text(
                io,
                Kind::Tool,
                id.into(),
                format!("{}{}: {}", s(item, "status"), code, s(item, "command")),
                false,
            );
            text(
                io,
                Kind::Tool,
                format!("{id}:output"),
                s(item, "aggregatedOutput").into(),
                false,
            );
        }
        "fileChange" => {
            let changes = rows(&item["changes"])
                .iter()
                .map(|c| {
                    let mut label = format!("{} {}", s(&c["kind"], "type"), s(c, "path"));
                    if let Some(to) = c["kind"]["move_path"].as_str() {
                        label.push_str(" → ");
                        label.push_str(to);
                    }
                    label
                })
                .collect::<Vec<_>>()
                .join("\n");
            text(
                io,
                Kind::Tool,
                id.into(),
                format!("{}: {changes}", s(item, "status")),
                false,
            );
        }
        "mcpToolCall" | "dynamicToolCall" | "collabAgentToolCall" => {
            let mut label = format!(
                "{} {} · {}",
                s(item, "server"),
                s(item, "tool"),
                s(item, "status")
            );
            for key in [
                "arguments",
                "result",
                "error",
                "contentItems",
                "agentsStates",
            ] {
                if !item[key].is_null() {
                    let _ = write!(label, "\n{}", item[key]);
                }
            }
            text(io, Kind::Tool, id.into(), label, false);
        }
        "webSearch" => text(
            io,
            Kind::Tool,
            id.into(),
            format!("Pesquisa: {}", s(item, "query")),
            false,
        ),
        "contextCompaction" => text(
            io,
            Kind::Info,
            id.into(),
            "Compactação do contexto".into(),
            false,
        ),
        _ => {}
    }
}
