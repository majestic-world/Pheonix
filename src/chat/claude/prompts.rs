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
    },
    Questions {
        input: Value,
        index: usize,
        custom: bool,
    },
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
            let mut title = format!("Permitir {} uma vez?", string(request, "tool_name"));
            for field in ["title", "description", "blocked_path", "decision_reason"] {
                if let Some(text) = request[field].as_str().filter(|s| !s.is_empty()) {
                    let _ = write!(title, "\n{text}");
                }
            }
            let _ = write!(title, "\n{input}");
            Ok(Prompt::Permission { input, title })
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
            Prompt::Permission { title, .. } => (
                std::mem::take(title),
                vec![choice("deny", "Negar"), choice("allow", "Permitir uma vez")],
            ),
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
            Prompt::Permission { input, .. } => (answer == "allow").then_some(input),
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
                    Some(input)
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
        if let Some(input) = grant {
            response["updatedInput"] = input;
        }
        frame["response"]["response"] = response;
        io.send(frame);
    }
}
