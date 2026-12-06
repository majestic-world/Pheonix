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
                let identified = !scope.is_empty()
                    || (command && p["networkApprovalContext"].is_object())
                    || (!command && p["grantRoot"].is_string());
                let mut title = format!(
                    "Permitir {} uma vez?\n{scope}",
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
                ]
                .into_iter()
                .filter(|(key, _)| {
                    (*key != "accept" || identified)
                        && p["availableDecisions"]
                            .as_array()
                            .is_none_or(|a| a.iter().any(|v| v.as_str() == Some(*key)))
                })
                .map(|(key, label)| button(key, label, json!({"decision":key})))
                .collect::<Vec<_>>();
                if choices.is_empty() {
                    unsupported(io, "Nenhuma decisão de aprovação pontual disponível.");
                    return;
                }
                pages.push_back(buttons(title, choices));
            }
            "item/permissions/requestApproval" => {
                let mut grant = Map::new();
                for k in ["network", "fileSystem"] {
                    if !p["permissions"][k].is_null() {
                        grant.insert(k.into(), p["permissions"][k].clone());
                    }
                }
                let title = format!(
                    "Conceder estas permissões durante este turno?\n{}\nDiretório: {}\n{}",
                    s(p, "reason"),
                    s(p, "cwd"),
                    p["permissions"]
                );
                pages.push_back(buttons(
                    title,
                    vec![
                        button("deny", "Negar", json!({"permissions":{},"scope":"turn"})),
                        button(
                            "grant",
                            "Conceder neste turno",
                            json!({"permissions":grant,"scope":"turn"}),
                        ),
                    ],
                ));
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
        let key = id.to_string();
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
        let Some(page) = prompt.pages.front() else {
            return;
        };
        let result = match &page.input {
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
