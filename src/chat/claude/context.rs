use serde_json::Value;

use super::{Event, Wire, string};

#[derive(Default)]
pub(super) struct Context {
    model: String,
    used: Option<u64>,
    total: Option<u64>,
    streaming: bool,
}

impl Context {
    pub(super) fn configured(&mut self, model: &str) {
        self.streaming = false;
        self.select(model);
    }

    fn select(&mut self, model: &str) {
        if self.model != model {
            model.clone_into(&mut self.model);
            self.used = None;
            self.total = None;
        }
    }

    pub(super) fn observe(&mut self, frame: &Value, io: &mut Wire) {
        if !frame["parent_tool_use_id"].is_null() || !frame["agent_id"].is_null() {
            return;
        }
        let before = (self.used, self.total);
        match string(frame, "type") {
            "system" => match string(frame, "subtype") {
                "init" => self.configured(string(frame, "model")),
                "compact_boundary" => {
                    // pre_tokens describes the discarded window; post_tokens is approximate.
                    self.streaming = false;
                    self.used = None;
                }
                _ => return,
            },
            "assistant" if frame["error"].is_null() => self.message(&frame["message"]),
            "stream_event" => {
                let event = &frame["event"];
                match string(event, "type") {
                    "message_start" => {
                        self.message(&event["message"]);
                        self.streaming = event["message"]["model"] != "<synthetic>";
                    }
                    "message_delta" if self.streaming => {
                        self.usage(&event["usage"], None, true);
                    }
                    "message_stop" => self.streaming = false,
                    _ => return,
                }
            }
            "result" => {
                self.streaming = false;
                // modelUsage also includes internal calls and subagents. Only the window
                // metadata for the observed main model is relevant, never its token totals.
                if !self.model.is_empty()
                    && let Some(total) = frame["modelUsage"][self.model.as_str()]["contextWindow"]
                        .as_u64()
                        .filter(|&n| n > 0)
                {
                    self.total = Some(total);
                }
            }
            _ => return,
        }
        if before != (self.used, self.total) && (self.used.is_some() || self.total.is_some()) {
            io.emit(Event::ContextUsage {
                used: self.used,
                total: self.total,
            });
        }
    }

    fn message(&mut self, message: &Value) {
        // Local commands and API errors can carry synthetic zero-token messages.
        let model = string(message, "model");
        if model == "<synthetic>" {
            return;
        }
        self.usage(&message["usage"], Some(model), false);
    }

    fn usage(&mut self, usage: &Value, model: Option<&str>, delta: bool) {
        // In a server-side tool loop even the message-level usage can be an aggregate.
        let iteration = usage["iterations"].as_array().filter(|a| !a.is_empty());
        let usage = match iteration {
            Some(rows) => rows.iter().rev().find(|row| {
                matches!(string(row, "type"), "message" | "fallback_message")
            }),
            None => Some(usage),
        };
        if let Some(model) = usage.and_then(|row| row["model"].as_str()).or(model) {
            self.select(model);
        }
        let Some(usage) = usage else { return };
        // Claude's status-line context numerator is fresh input + cache reads + writes.
        // Output, including thinking, is not part of this request's input footprint.
        let cache = |key: &str| match &usage[key] {
            Value::Null if !delta => Some(0), // Optional when caching isn't used.
            value => value.as_u64(),
        };
        if let Some(used) = usage["input_tokens"].as_u64().and_then(|input| {
            input
                .checked_add(cache("cache_read_input_tokens")?)?
                .checked_add(cache("cache_creation_input_tokens")?)
        }) {
            self.used = Some(used);
        }
    }
}
