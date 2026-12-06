use std::{collections::HashMap, fmt::Write};

use serde_json::{Value, json};

use super::{Choice, Event, Kind, Wire, choice, note, string};

#[derive(Default)]
pub(super) struct Prompts {
    serial: u64,
    // Wire request IDs are distinct from UI IDs: a delayed click cannot answer a
    // withdrawn request, or the next question on a multi-question card.
    pending: HashMap<String, (String, Prompt)>,
}

enum Prompt {
    Permission {
        input: Value,
        title: String,
        session_updates: Option<Value>,
    },
    Questions {
        input: Value,
        index: usize,
        custom: bool,
    },
}

// Keep the pinned line small; the details always contain the complete value.
fn summary_text(out: &mut String, text: &str, keep_end: bool) {
    let line = text.lines().next().unwrap_or_default();
    let tail = keep_end.then(|| line.char_indices().nth_back(80)).flatten();
    if let Some((start, ch)) = tail {
        out.push('…');
        out.push_str(&line[start + ch.len_utf8()..]);
    } else if let Some((end, _)) = line.char_indices().nth(80) {
        out.push_str(&line[..end]);
        out.push('…');
        return;
    } else {
        out.push_str(line);
    }
    if line.len() < text.len() {
        out.push('…');
    }
}

fn detail(out: &mut String, key: &str, value: &Value) {
    let label = match key {
        "file_path" => "Arquivo",
        "content" => "Conteúdo",
        "old_string" => "Texto original",
        "new_string" => "Novo texto",
        "command" => "Comando",
        "description" => "Descrição",
        "title" => "Título",
        "blocked_path" => "Caminho bloqueado",
        "decision_reason" => "Motivo",
        other => other,
    };
    let _ = write!(out, "\n{label}:");
    if let Some(text) = value.as_str() {
        out.push(
            if matches!(key, "content" | "old_string" | "new_string" | "command")
                || text.contains('\n')
            {
                '\n'
            } else {
                ' '
            },
        );
        out.push_str(text);
    } else {
        let _ = write!(out, " {value:#}");
    }
}

// Permission updates are a batch: dropping an unknown/restrictive member
// could change the meaning. Never rewrite a destination or synthesize a rule.
fn session_updates(request: &mut Value) -> Option<Value> {
    let tool = string(request, "tool_name");
    let updates = request["permission_suggestions"].as_array()?;
    let valid = !tool.contains('*') && !updates.is_empty() && updates.iter().all(|update| {
        update.as_object().is_some_and(|o| o.len() == 4)
            && update["type"] == "addRules"
            && update["destination"] == "session"
            && update["behavior"] == "allow"
            && update["rules"].as_array().is_some_and(|rules| {
                !rules.is_empty() && rules.iter().all(|rule| {
                    rule["toolName"] == tool
                        && rule.as_object().is_some_and(|o| match o.get("ruleContent") {
                            Some(content) => o.len() == 2
                                && content.as_str().is_some_and(|s| !s.trim().is_empty()),
                            None => o.len() == 1,
                        })
                })
            })
    });
    valid.then(|| request["permission_suggestions"].take())
}

fn permission_title(request: &Value, input: &Value, updates: Option<&Value>) -> String {
    let tool = string(request, "tool_name");
    let (action, primary) = match tool {
        "Write" => ("Gravar", "file_path"),
        "Edit" => ("Editar", "file_path"),
        "Read" => ("Ler", "file_path"),
        "Bash" => ("Executar", "command"),
        "Glob" | "Grep" => ("Buscar", "pattern"),
        "WebFetch" => ("Acessar", "url"),
        "WebSearch" => ("Pesquisar", "query"),
        "NotebookEdit" => ("Editar", "notebook_path"),
        _ => ("", "file_path"),
    };
    let mut title = String::new();
    if action.is_empty() {
        title.push_str("Permitir ");
        summary_text(&mut title, tool, false);
    } else {
        title.push_str(action);
    }
    if let Some(target) = input[primary].as_str().filter(|s| !s.is_empty()) {
        title.push(' ');
        summary_text(
            &mut title,
            target,
            matches!(primary, "file_path" | "notebook_path"),
        );
    }
    title.push('?');
    detail(&mut title, "Ferramenta", &request["tool_name"]);
    if let Some(updates) = updates {
        title.push_str("\nEscopo de “Permitir nesta sessão”:");
        for update in updates.as_array().expect("validated updates") {
            for rule in update["rules"].as_array().expect("validated rules") {
                let _ = write!(title, "\n• {}: ", rule["toolName"]);
                if let Some(content) = rule.get("ruleContent") {
                    let _ = write!(title, "regra {content}");
                } else {
                    title.push_str("todas as chamadas da ferramenta");
                }
            }
        }
    }
    if let Some(value) = input.get(primary) {
        detail(&mut title, primary, value);
    }
    for (key, value) in input.as_object().expect("validated object") {
        if key != primary {
            detail(&mut title, key, value);
        }
    }
    for key in ["title", "description", "blocked_path", "decision_reason"] {
        if let Some(value) = request
            .get(key)
            .filter(|v| !v.is_null() && v.as_str() != Some(""))
        {
            detail(&mut title, key, value);
        }
    }
    title
}

impl Prompts {
    pub(super) fn request(&mut self, mut frame: Value, io: &mut Wire) {
        let request = &mut frame["request"];
        let mut input = request
            .get_mut("input")
            .map(Value::take)
            .unwrap_or_default();
        let subtype = string(request, "subtype");
        if subtype == "request_user_dialog" {
            return;
        } // No dialog kinds were negotiated.
        let outcome = if subtype != "can_use_tool" {
            Err(format!("Controle não suportado: {subtype}"))
        } else if !input.is_object() || string(request, "tool_name").is_empty() {
            Err("Solicitação de permissão inválida.".into())
        } else if string(request, "tool_name") == "AskUserQuestion" {
            if input["questions"].as_array().is_some_and(|qs| {
                !qs.is_empty() && qs.iter().all(|q| !string(q, "question").is_empty())
            }) {
                let fields = input.as_object_mut().expect("validated object");
                fields.remove("response");
                fields.remove("annotations");
                fields.insert("answers".into(), json!({}));
                Ok(Prompt::Questions {
                    input,
                    index: 0,
                    custom: false,
                })
            } else {
                Err("Claude enviou uma pergunta inválida.".into())
            }
        } else if request["requires_user_interaction"] == true {
            Err(format!(
                "{} exige um diálogo específico do Claude Code. Use a sessão de terminal.",
                string(request, "tool_name")
            ))
        } else {
            let session_updates = session_updates(request);
            let title = permission_title(request, &input, session_updates.as_ref());
            Ok(Prompt::Permission { input, title, session_updates })
        };
        let Some(id) = frame["request_id"].as_str().filter(|s| !s.is_empty()) else {
            return;
        };
        if self.pending.contains_key(id) {
            return;
        }
        match outcome {
            Ok(prompt) => self.show(id.to_owned(), prompt, io),
            Err(reason) => {
                note(io, Kind::Error, format!("claude:ask-error:{id}"), &reason);
                io.send(json!({"type":"control_response","response":{"request_id":id,"subtype":"error","error":reason}}));
            }
        }
    }

    fn show(&mut self, id: String, mut prompt: Prompt, io: &mut Wire) {
        let (title, choices) = match &mut prompt {
            Prompt::Permission { title, session_updates, .. } => {
                let mut choices = vec![choice("deny", "Negar"), choice("allow", "Permitir uma vez")];
                if session_updates.is_some() {
                    choices.push(choice("session", "Permitir nesta sessão"));
                }
                (std::mem::take(title), choices)
            }
            Prompt::Questions {
                input,
                index,
                custom,
            } => {
                let q = &input["questions"][*index];
                let mut title = string(q, "question").to_owned();
                let mut choices = Vec::<Choice>::new();
                let multiple = q["multiSelect"] == true;
                if *custom {
                    title.push_str("\nDigite sua resposta.");
                } else if let Some(rows) = q["options"].as_array() {
                    for (i, row) in rows.iter().enumerate() {
                        let Some(label) = row["label"].as_str().filter(|s| !s.is_empty()) else {
                            continue;
                        };
                        let mut display = label.to_owned();
                        if let Some(d) = row["description"].as_str().filter(|s| !s.is_empty()) {
                            let _ = write!(display, " — {d}");
                        }
                        if multiple {
                            let _ = write!(title, "\n• {display}");
                        } else {
                            choices.push(Choice {
                                id: format!("item:{i}"),
                                label: display,
                            });
                        }
                    }
                    if multiple {
                        title.push_str(
                            "\nDigite as opções separadas por vírgulas ou escreva outra resposta.",
                        );
                    } else if !choices.is_empty() {
                        choices.push(choice("custom", "Outra resposta…"));
                        choices.push(choice("deny", "Não responder"));
                    }
                }
                (title, choices)
            }
        };
        self.serial += 1;
        let ui_id = format!("claude-ask:{}", self.serial);
        self.pending.insert(id, (ui_id.clone(), prompt));
        io.emit(Event::Ask {
            id: ui_id,
            title,
            choices,
        });
    }

    pub(super) fn deny_pending(&mut self, io: &mut Wire) {
        for (id, (ui_id, _)) in self.pending.drain() {
            io.emit(Event::DismissAsk(ui_id));
            io.send(json!({"type":"control_response","response":{"request_id":id,"subtype":"success",
                "response":{"behavior":"deny","message":"O usuário interrompeu esta solicitação."}}}));
        }
    }

    pub(super) fn withdraw(&mut self, wire_id: &str, io: &mut Wire) {
        if let Some((ui_id, _)) = self.pending.remove(wire_id) {
            io.emit(Event::DismissAsk(ui_id));
        }
    }

    pub(super) fn reply(&mut self, ui_id: &str, answer: &str, io: &mut Wire) {
        let Some(id) = self
            .pending
            .iter()
            .find(|(_, (shown, _))| shown == ui_id)
            .map(|(id, _)| id.clone())
        else {
            return;
        };
        let (_, prompt) = self.pending.remove(&id).expect("selected pending request");
        let grant = match prompt {
            Prompt::Permission { input, session_updates, .. } => match answer {
                "allow" => Some((input, None)),
                "session" => session_updates.map(|updates| (input, Some(updates))),
                _ => None,
            },
            Prompt::Questions {
                mut input,
                index,
                custom,
            } => {
                let row = &input["questions"][index];
                let picking = !custom
                    && row["multiSelect"] != true
                    && row["options"]
                        .as_array()
                        .is_some_and(|a| a.iter().any(|o| !string(o, "label").is_empty()));
                if picking && answer == "custom" {
                    return self.show(
                        id,
                        Prompt::Questions {
                            input,
                            index,
                            custom: true,
                        },
                        io,
                    );
                }
                let response = if picking {
                    answer
                        .strip_prefix("item:")
                        .and_then(|v| v.parse::<usize>().ok())
                        .and_then(|i| row["options"].get(i))
                        .and_then(|o| o["label"].as_str())
                } else {
                    Some(answer)
                };
                if let Some(text) = response.filter(|s| !s.trim().is_empty()) {
                    let question = string(row, "question").to_owned();
                    let text = Value::String(text.to_owned());
                    input["answers"][question] = text;
                    if index + 1
                        < input["questions"]
                            .as_array()
                            .expect("validated questions")
                            .len()
                    {
                        return self.show(
                            id,
                            Prompt::Questions {
                                input,
                                index: index + 1,
                                custom: false,
                            },
                            io,
                        );
                    }
                    Some((input, None))
                } else {
                    None
                }
            }
        };
        let mut frame =
            json!({"type":"control_response", "response":{"subtype":"success","request_id":id}});
        let mut response = if grant.is_some() {
            json!({"behavior":"allow"})
        } else {
            json!({"behavior":"deny","message":"O usuário não autorizou esta solicitação."})
        };
        if let Some((input, updates)) = grant {
            if let Some(updates) = updates {
                response["updatedPermissions"] = updates;
            }
            response["updatedInput"] = input;
        }
        frame["response"]["response"] = response;
        io.send(frame);
    }
}
