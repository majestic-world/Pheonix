use super::{Choice, Driver, Event, Kind, Wire, choice, rows, s, text};
use serde_json::{Map, Value, json};
use std::collections::VecDeque;

pub(super) struct Prompt {
    rpc_id: Value,
    pages: VecDeque<Page>,
    answers: Map<String, Value>,
}

struct Page {
    title: String,
    input: Input,
}

enum Input {
    Buttons(Vec<(Choice, Value)>),
    Permissions(Map<String, Value>),
    Question { key: String, options: Vec<Choice> },
    Form,
}

fn button(id: &str, label: &str, result: Value) -> (Choice, Value) {
    (choice(id, label), result)
}
fn buttons(title: String, values: Vec<(Choice, Value)>) -> Page {
    Page {
        title,
        input: Input::Buttons(values),
    }
}
fn elicitation(action: &str, content: Value) -> Value {
    json!({"action":action,"content":content,"_meta":null})
}

impl Prompt {
    fn show(&self, key: &str, io: &mut Wire) {
        let Some(page) = self.pages.front() else {
            return;
        };
        let choices = match &page.input {
            Input::Permissions(profile) => {
                let mut choices = vec![choice("deny", "Negar")];
                if !profile.is_empty() {
                    choices.push(choice("grant", "Conceder neste turno"));
                    choices.push(choice("session", "Permitir nesta sessão"));
                }
                choices
            }
            Input::Buttons(choices) => choices.iter().map(|(c, _)| c.clone()).collect(),
            Input::Question { options, .. } => options.clone(),
            Input::Form => vec![],
        };
        io.emit(Event::Ask {
            id: key.into(),
            title: page.title.clone(),
            choices,
        });
    }
}

impl Driver {
    pub(super) fn resolve_request(&mut self, rpc_id: &Value, io: &mut Wire) {
        self.prompts.retain(|handle, prompt| {
            if &prompt.rpc_id == rpc_id {
                io.emit(Event::DismissAsk(handle.clone()));
                return false;
            }
            true
        });
    }

    pub(super) fn request(&mut self, method: &str, id: &Value, p: &Value, io: &mut Wire) {
        let unsupported = |io: &mut Wire, reason: &str| {
            io.send(json!({"id":id,"error":{"code":-32601,"message":reason}}));
            text(
                io,
                Kind::Error,
                format!("request:{id}"),
                reason.into(),
                false,
            );
        };
        if p["threadId"]
            .as_str()
            .is_some_and(|thread| thread != self.thread)
        {
            unsupported(io, "A solicitação pertence a outra conversa.");
            return;
        }
        // A wire ID can be reused. Only the current UI handle can answer it.
        self.resolve_request(id, io);
        let mut pages = VecDeque::new();
        match method {
            "item/commandExecution/requestApproval" | "item/fileChange/requestApproval" => {
                let command = method == "item/commandExecution/requestApproval";
                let scope = if command {
                    s(p, "command")
                } else {
                    self.changes
                        .get(s(p, "itemId"))
                        .map(String::as_str)
                        .unwrap_or_default()
                };
                let network = &p["networkApprovalContext"];
                let host_known = !s(network, "host").trim().is_empty()
                    && !s(network, "protocol").trim().is_empty();
                let root_known = !s(p, "grantRoot").trim().is_empty();
                let identified = !scope.trim().is_empty()
                    || (command && host_known)
                    || (!command && root_known);
                let session_scope = if command && !network.is_null() {
                    host_known.then_some("o host de rede informado")
                } else if command && !p["additionalPermissions"].is_null() {
                    p["additionalPermissions"].as_object()
                        .filter(|o| !o.is_empty())
                        .map(|_| "as permissões adicionais informadas")
                } else if command {
                    Some("este comando")
                } else if !p["grantRoot"].is_null() {
                    root_known.then_some("gravações na pasta autorizada")
                } else {
                    Some("alterações nos arquivos informados")
                };
                let mut title = format!(
                    "Permitir {}?\n{scope}",
                    if command {
                        "este comando"
                    } else {
                        "esta alteração de arquivo"
                    }
                );
                for (field, label) in [
                    ("cwd", "Diretório"),
                    ("environmentId", "Ambiente"),
                    ("reason", "Motivo"),
                    ("grantRoot", "Pasta autorizada"),
                    ("networkApprovalContext", "Acesso à rede"),
                    ("additionalPermissions", "Permissões adicionais"),
                    ("commandActions", "Ações do comando"),
                ] {
                    if !p[field].is_null() {
                        title.push_str(&format!(
                            "\n{label}: {}",
                            p[field]
                                .as_str()
                                .map(str::to_owned)
                                .unwrap_or_else(|| p[field].to_string())
                        ));
                    }
                }
                let choices = [
                    ("decline", "Negar"),
                    ("cancel", "Cancelar turno"),
                    ("accept", "Permitir uma vez"),
                    ("acceptForSession", "Permitir nesta sessão"),
                ]
                .into_iter()
                .filter(|(key, _)| {
                    if matches!(*key, "accept" | "acceptForSession") && !identified {
                        return false;
                    }
                    if *key == "acceptForSession" && session_scope.is_none() {
                        return false;
                    }
                    match &p["availableDecisions"] {
                        Value::Array(a) => a.iter().any(|v| v.as_str() == Some(*key)),
                        // The native file-change decision includes session access.
                        // Legacy command defaults offer it for network hosts only.
                        Value::Null => *key != "acceptForSession" || !command || host_known,
                        _ => false,
                    }
                })
                .map(|(key, label)| button(key, label, json!({"decision":key})))
                .collect::<Vec<_>>();
                if choices.is_empty() {
                    unsupported(io, "Nenhuma decisão de aprovação compatível disponível.");
                    return;
                }
                if choices.iter().any(|(c, _)| c.id == "acceptForSession") {
                    title.push_str("\nEscopo de “Permitir nesta sessão”: ");
                    title.push_str(session_scope.expect("offered session scope"));
                    title.push('.');
                }
                pages.push_back(buttons(title, choices));
            }
            "item/permissions/requestApproval" => {
                let mut grant = Map::new();
                if let Some(fields) = p["permissions"].as_object()
                    && fields.iter().all(|(k, v)| matches!(k.as_str(), "fileSystem" | "network")
                        && (v.is_null() || v.as_object().is_some_and(|v| !v.is_empty())))
                {
                    for (key, value) in fields.iter().filter(|(_, value)| !value.is_null()) {
                        grant.insert(key.clone(), value.clone());
                    }
                }
                let title = format!(
                    "Conceder estas permissões?\n{}\nDiretório: {}\n{}",
                    s(p, "reason"),
                    s(p, "cwd"),
                    p["permissions"]
                );
                pages.push_back(Page { title, input: Input::Permissions(grant) });
            }
            "item/tool/requestUserInput" => {
                for q in rows(&p["questions"]) {
                    if q["isSecret"] == true {
                        unsupported(
                            io,
                            "Dados secretos exigem uma interface segura e não podem ser inseridos no chat.",
                        );
                        return;
                    }
                    let mut title = format!("{}\n{}", s(q, "header"), s(q, "question"));
                    let mut options = Vec::new();
                    for o in rows(&q["options"]) {
                        let label = s(o, "label");
                        title.push_str(&format!("\n{label}: {}", s(o, "description")));
                        options.push(choice(label, label));
                    }
                    if q["isOther"] == true {
                        options.clear();
                    }
                    pages.push_back(Page {
                        title,
                        input: Input::Question {
                            key: s(q, "id").into(),
                            options,
                        },
                    });
                }
            }
            "mcpServer/elicitation/request" => {
                let mut title = format!("{} solicita: {}", s(p, "serverName"), s(p, "message"));
                let mut options = vec![
                    button("decline", "Recusar", elicitation("decline", Value::Null)),
                    button("cancel", "Cancelar", elicitation("cancel", Value::Null)),
                ];
                match s(p, "mode") {
                    "url" => {
                        title.push_str(&format!("\n{}\nConfirme somente depois de concluir a solicitação nesse endereço.",s(p,"url")));
                        options.push(button(
                            "accept",
                            "Concluí a solicitação",
                            elicitation("accept", Value::Null),
                        ));
                        pages.push_back(buttons(title, options));
                    }
                    "form" => {
                        title.push_str(&format!(
                            "\nFormulário solicitado: {}",
                            p["requestedSchema"]
                        ));
                        options.push(button("fill", "Preencher formulário", Value::Null));
                        pages.push_back(buttons(title, options));
                        pages.push_back(Page{title:"Informe os campos solicitados como um objeto JSON. Não insira dados secretos.".into(),input:Input::Form});
                    }
                    _ => {
                        unsupported(
                            io,
                            "Esta solicitação exige uma interface dedicada de verificação.",
                        );
                        return;
                    }
                }
            }
            _ => {
                unsupported(io, &format!("Solicitação do Codex não suportada: {method}"));
                return;
            }
        }
        if pages.is_empty() {
            unsupported(io, "O Codex não enviou nenhuma pergunta.");
            return;
        }
        self.seq += 1;
        let key = format!("codex:ask:{}", self.seq);
        let prompt = Prompt {
            rpc_id: id.clone(),
            pages,
            answers: Map::new(),
        };
        prompt.show(&key, io);
        self.prompts.insert(key, prompt);
    }

    pub(super) fn reply(&mut self, key: &str, value: &str, io: &mut Wire) {
        let Some(prompt) = self.prompts.get_mut(key) else {
            return;
        };
        let Some(page) = prompt.pages.front_mut() else {
            return;
        };
        let result = match &mut page.input {
            Input::Permissions(profile) => match value {
                "deny" => Some(json!({"permissions":{}, "scope":"turn"})),
                "grant" | "session" if !profile.is_empty() => Some(json!({
                    "permissions": std::mem::take(profile),
                    "scope": if value == "session" { "session" } else { "turn" }
                })),
                _ => {
                    prompt.show(key, io);
                    return;
                }
            },
            Input::Buttons(options) => {
                let Some((_, result)) = options.iter().find(|(c, _)| c.id == value) else {
                    prompt.show(key, io);
                    return;
                };
                if result.is_null() {
                    None
                } else {
                    Some(result.clone())
                }
            }
            Input::Question {
                key: question,
                options,
            } => {
                if value.is_empty()
                    || (!options.is_empty() && !options.iter().any(|c| c.id == value))
                {
                    prompt.show(key, io);
                    return;
                }
                prompt
                    .answers
                    .insert(question.clone(), json!({"answers":[value]}));
                if prompt.pages.len() == 1 {
                    Some(json!({"answers":std::mem::take(&mut prompt.answers)}))
                } else {
                    None
                }
            }
            Input::Form => {
                let Ok(Value::Object(fields)) = serde_json::from_str(value) else {
                    text(
                        io,
                        Kind::Error,
                        format!("form-error:{key}"),
                        "Informe um objeto JSON válido.".into(),
                        false,
                    );
                    prompt.show(key, io);
                    return;
                };
                Some(elicitation("accept", Value::Object(fields)))
            }
        };
        if let Some(result) = result {
            io.send(json!({"id":prompt.rpc_id,"result":result}));
            self.prompts.remove(key);
        } else {
            prompt.pages.pop_front();
            prompt.show(key, io);
        }
    }
}
