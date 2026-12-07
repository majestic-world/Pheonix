mod code;
mod plan;
mod workers;
#[cfg(test)]
mod tests;

use std::{collections::HashMap, fmt::Write};

use serde_json::Value;

use self::code::{CodeInput, CodeTool};
use self::plan::{Plans, is_todo_write};
use self::workers::Workers;
use super::super::usage;
use super::{Event, Kind, Wire, note, string};

#[derive(Default)]
pub(super) struct Output {
    // Main thread and subagents may stream concurrently. Deltas carry the parent
    // tool ID and block index, but the API message ID appears only on message_start.
    streams: HashMap<String, Stream>,
    next_block: HashMap<String, usize>,
    serial: u64,
    plans: Plans,
    workers: Workers,
    // Compare the SDK result with the last top-level text, never a nested agent's.
    answer: Option<(String, String)>,
}

struct Stream {
    message: String,
    blocks: HashMap<u64, Block>,
}

struct Block {
    key: String,
    thought: bool,
    code: Option<CodeInput>,
    quiet_input: bool,
}

impl Output {
    pub(super) fn reset(&mut self) {
        self.streams.clear();
        self.next_block.clear();
        self.plans.reset_calls();
        self.answer = None;
    }

    fn id(&mut self, frame: &Value) -> String {
        if let Some(s) = frame["uuid"].as_str() {
            return s.to_owned();
        }
        self.serial += 1;
        format!("local:{}", self.serial)
    }

    pub(super) fn message(&mut self, mut frame: Value, io: &mut Wire) {
        let top_level = frame["parent_tool_use_id"].is_null() && frame["agent_id"].is_null();
        if string(&frame, "type") == "stream_event" {
            let event = frame["event"].take();
            return self.partial(string(&frame, "parent_tool_use_id"), top_level, event, io);
        }
        let assistant = string(&frame, "type") == "assistant";
        let error = frame["error"].is_string();
        if assistant && !error {
            self.workers.assistant(&frame, io);
        }
        let content = frame["message"].get_mut("content").map(Value::take);
        let Some(Value::Array(blocks)) = content else {
            return;
        };
        let id = frame["message"]["id"]
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| self.id(&frame));
        // In stream-json each finalized block usually arrives as a *separate*
        // assistant message with the same message.id and content of length one.
        let offset = if assistant {
            let next = self.next_block.entry(id.clone()).or_default();
            let start = if blocks.len() > 1 { 0 } else { *next };
            *next = start + blocks.len();
            start
        } else {
            0
        };
        // The SDK attaches structured output to the user envelope, not its block.
        // Never attribute one payload to several parallel tool results.
        let payload = &frame["tool_use_result"];
        let output = (payload.is_null() || blocks.iter().filter(|b| b["type"] == "tool_result").count() == 1)
            .then_some(payload);
        for (i, mut block) in blocks.into_iter().enumerate() {
            if !assistant && !is_result(string(&block, "type")) {
                continue;
            } // User echo belongs to the composer.
            let index = (offset + i) as u64;
            if top_level && (!assistant || error || block["type"] != "text") {
                self.answer = None;
            }
            if assistant && block["type"] == "tool_use" && !error {
                self.workers.call(&block);
                if top_level && self.plans.call(&block).is_some() && is_todo_write(&block) {
                    note(io, Kind::Tool, block_key(&id, index), format!("{} ({})", string(&block, "name"), string(&block, "id")));
                    continue;
                }
            } else if !assistant && block["type"] == "tool_result" {
                self.workers.result(&block, output.unwrap_or(&Value::Null), io);
                if top_level && self.plans.result(&block, output, io) == Some(true) { continue; }
            }
            if let Some(tool) = CodeTool::from_block(&block) {
                let key = code::key(&block, &id, index);
                tool.snapshot(key, block["input"].take(), true, io);
                continue;
            }
            let Some((mut kind, text)) = render(block, true) else {
                continue;
            };
            if error && kind == Kind::Assistant {
                kind = Kind::Error;
            }
            let key = block_key(&id, index);
            if top_level && kind == Kind::Assistant {
                Self::remember(&mut self.answer, &key, &text, false);
            }
            if kind == Kind::Thought {
                note(io, kind, key.clone(), text);
                io.emit(Event::EndThought(key));
            } else {
                note(io, kind, key, text);
            }
        }
    }

    fn remember(answer: &mut Option<(String, String)>, key: &str, text: &str, append: bool) {
        if let Some((current, body)) = answer && current.as_str() == key {
            if append {
                body.push_str(text);
            } else if body.as_str() != text {
                text.clone_into(body);
            }
        } else {
            *answer = Some((key.into(), text.into()));
        }
    }

    fn partial(&mut self, parent: &str, top_level: bool, mut event: Value, io: &mut Wire) {
        match string(&event, "type") {
            "message_start" => {
                if top_level {
                    self.answer = None;
                }
                if let Some(message) = event["message"]["id"].as_str() {
                    self.streams.insert(
                        parent.to_owned(),
                        Stream {
                            message: message.to_owned(),
                            blocks: HashMap::new(),
                        },
                    );
                }
            }
            "message_stop" => {
                self.streams.remove(parent);
            }
            "content_block_start" => {
                let (Some(s), Some(i)) = (self.streams.get_mut(parent), event["index"].as_u64())
                else {
                    return;
                };
                let mut content = event["content_block"].take();
                if top_level {
                    self.answer = None;
                }
                let thought = matches!(string(&content, "type"), "thinking" | "redacted_thinking");
                let tool = CodeTool::from_block(&content);
                let key = if tool.is_some() {
                    code::key(&content, &s.message, i)
                } else {
                    block_key(&s.message, i)
                };
                let code = tool.map(|tool| {
                    let had_text = tool.snapshot(key.clone(), content["input"].take(), false, io);
                    CodeInput::new(tool, had_text)
                });
                let quiet_input = top_level && is_todo_write(&content);
                if !quiet_input && code.is_none()
                    && let Some((kind, text)) = render(content, false)
                {
                    if top_level && kind == Kind::Assistant {
                        Self::remember(&mut self.answer, &key, &text, false);
                    }
                    io.emit(Event::Text {
                        kind,
                        key: key.clone(),
                        text,
                        append: thought,
                    });
                }
                s.blocks.insert(i, Block { key, thought, code, quiet_input });
            }
            "content_block_delta" => {
                let Some(block) = event["index"]
                    .as_u64()
                    .and_then(|i| self.streams.get_mut(parent)?.blocks.get_mut(&i))
                else {
                    return;
                };
                if block.quiet_input { return; }
                let delta = &mut event["delta"];
                if let Some(code) = &mut block.code {
                    if string(delta, "type") == "input_json_delta"
                        && let Some(fragment) = delta["partial_json"].as_str()
                    {
                        code.fragment(&block.key, fragment, io);
                    }
                    return;
                }
                let (kind, field) = match string(delta, "type") {
                    "text_delta" => (Kind::Assistant, "text"),
                    "thinking_delta" => (Kind::Thought, "thinking"),
                    "input_json_delta" => (Kind::Tool, "partial_json"),
                    _ => return, // signatures, citations and accounting aren't display text
                };
                if let Value::String(text) = delta[field].take()
                    && !text.is_empty()
                {
                    if top_level && kind == Kind::Assistant {
                        Self::remember(&mut self.answer, &block.key, &text, true);
                    }
                    io.emit(Event::Text {
                        kind,
                        key: block.key.clone(),
                        text,
                        append: true,
                    });
                }
            }
            "content_block_stop" => {
                let Some(block) = event["index"]
                    .as_u64()
                    .and_then(|i| self.streams.get_mut(parent)?.blocks.remove(&i))
                else {
                    return;
                };
                if block.code.is_some() {
                    io.emit(Event::Code {
                        key: block.key,
                        path: None,
                        text: String::new(),
                        append: true,
                        done: true,
                    });
                } else if block.thought {
                    io.emit(Event::EndThought(block.key));
                }
            }
            _ => {}
        }
    }

    pub(super) fn system(&mut self, frame: &Value, io: &mut Wire) {
        if self.workers.system(frame, io) { return; }
        let (kind, field) = match string(frame, "subtype") {
            "local_command_output" => (Kind::Info, "content"),
            "task_started" | "task_progress" => (Kind::Info, "description"),
            "task_notification" => (Kind::Info, "summary"),
            "status" if frame["compact_result"] == "failed" => (Kind::Error, "compact_error"),
            "status" => (Kind::Info, "status"),
            "api_retry" => (Kind::Info, "error"),
            _ => return,
        };
        if let Some(text) = frame[field].as_str().filter(|s| !s.is_empty()) {
            let id = frame["task_id"]
                .as_str()
                .map(|s| format!("task:{s}"))
                .unwrap_or_else(|| self.id(frame));
            note(io, kind, format!("claude:system:{id}"), text);
        }
    }

    pub(super) fn result(&mut self, frame: &mut Value, active: bool, io: &mut Wire) -> Option<String> {
        let terminal = string(frame, "terminal_reason");
        let aborted = terminal.starts_with("aborted") || matches!(terminal, "interrupted" | "cancelled");
        if aborted {
            note(
                io,
                Kind::Info,
                format!("claude:stop:{}", self.id(frame)),
                "Resposta interrompida.",
            );
        }
        let error = frame["is_error"] == true || string(frame, "subtype") != "success";
        let complete = !aborted
            && !error
            && terminal != "failed"
            && matches!(frame["stop_reason"].as_str(), None | Some("end_turn" | "stop_sequence"));
        if active && !aborted {
            io.emit(if complete { Event::TurnFinished } else { Event::TurnFailed });
        }
        if !error && let Some((key, body)) = self.answer.take() {
            match frame["result"].as_str() {
                Some(result) if result == body => return complete.then_some(key),
                None => return complete.then_some(key),
                _ => {}
            }
        }
        let text = if error && frame["errors"].as_array().is_some_and(|a| !a.is_empty()) {
            let mut details = String::new();
            append_content(&mut details, &frame["errors"]);
            details
        } else if let Value::String(s) = frame["result"].take() {
            s
        } else {
            String::new()
        };
        let text = if text.is_empty() && error {
            match (string(frame, "subtype"), frame["api_error_status"].as_u64()) {
                (_, Some(status)) => format!("Erro da API do Claude (HTTP {status})."),
                ("" | "success", _) => "Erro do Claude Code sem detalhes.".into(),
                (reason, _) => format!("O Claude Code não concluiu a resposta ({reason})."),
            }
        } else {
            text
        };
        if !text.is_empty() {
            let key = format!("claude:result:{}", self.id(frame));
            note(
                io,
                if error { Kind::Error } else { Kind::Assistant },
                key.clone(),
                text,
            );
            return complete.then_some(key);
        }
        None
    }

    pub(super) fn usage(&mut self, frame: &Value, io: &mut Wire) {
        let mut text = String::new();
        let tokens = &frame["usage"];
        for (key, label) in [
            ("input_tokens", "entrada"),
            ("cache_read_input_tokens", "leitura de cache"),
            ("cache_creation_input_tokens", "gravação de cache"),
            ("output_tokens", "saída"),
        ] {
            usage::metric(&mut text, label, tokens[key].as_u64());
        }
        usage::cost(&mut text, frame["total_cost_usd"].as_f64(), Some("USD"));
        if !text.is_empty() {
            note(
                io,
                Kind::Usage,
                format!("claude:usage:{}", self.id(frame)),
                text,
            );
        }
    }
}

fn field<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value[key].as_str().filter(|s| !s.trim().is_empty())
}

fn block_key(message: &str, index: u64) -> String {
    format!("claude:block:{message}:{index}")
}
fn is_result(t: &str) -> bool {
    t == "tool_result" || t.ends_with("_tool_result")
}

fn render(mut block: Value, complete: bool) -> Option<(Kind, String)> {
    let (kind, text) = match string(&block, "type") {
        "text" => (Kind::Assistant, block["text"].take()),
        "thinking" => (Kind::Thought, block["thinking"].take()),
        "redacted_thinking" => {
            return Some((Kind::Thought, "Raciocínio omitido pelo modelo.".into()));
        }
        "tool_use" | "server_tool_use" | "mcp_tool_use" => {
            let mut text = format!("{} ({})\n", string(&block, "name"), string(&block, "id"));
            if complete || block["input"].as_object().is_some_and(|o| !o.is_empty()) {
                let _ = write!(text, "{}", block["input"]);
            }
            return Some((Kind::Tool, text));
        }
        t if is_result(t) => {
            let mut text = format!("Resultado ({})", string(&block, "tool_use_id"));
            if !block["content"].is_null() {
                text.push('\n');
                append_content(&mut text, &block["content"]);
            }
            return Some((
                if block["is_error"] == true {
                    Kind::Error
                } else {
                    Kind::Tool
                },
                text,
            ));
        }
        _ => return None,
    };
    match text {
        Value::String(s) if !s.is_empty() => Some((kind, s)),
        _ => None,
    }
}

fn append_content(out: &mut String, value: &Value) {
    match value {
        Value::String(s) => out.push_str(s),
        Value::Array(parts) => {
            for (i, part) in parts.iter().enumerate() {
                if i > 0 {
                    out.push('\n');
                }
                append_content(out, part);
            }
        }
        Value::Object(_) => match string(value, "type") {
            "text" => out.push_str(string(value, "text")),
            "image" | "document" => {
                // Don't lay out a base64 image/PDF as megabytes of transcript text.
                let _ = write!(
                    out,
                    "[{}: {}]",
                    string(value, "type"),
                    value["source"]["media_type"].as_str().unwrap_or("anexo")
                );
            }
            _ => {
                let _ = write!(out, "{value}");
            }
        },
        _ => {
            let _ = write!(out, "{value}");
        }
    }
}
