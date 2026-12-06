use serde_json::Value;
use std::fmt::Write;

fn take_string(value: &mut Value) -> Option<String> {
    match value.take() {
        Value::String(text) => Some(text),
        _ => None,
    }
}

fn field<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key)?.as_str()
}

pub(super) fn block(v: &mut Value) -> Option<String> {
    match v["type"].as_str()? {
        "text" => take_string(v.get_mut("text")?),
        "image" | "audio" => Some(format!(
            "[{}: {}]",
            v["type"].as_str()?,
            field(v, "mimeType").unwrap_or("anexo")
        )),
        "resource_link" => {
            let uri = field(v, "uri")?;
            Some(match field(v, "title").or_else(|| field(v, "name")) {
                Some(label) if label != uri => format!("{label}: {uri}"),
                _ => uri.to_owned(),
            })
        }
        "resource" => {
            let resource = &v["resource"];
            let uri = field(resource, "uri")?;
            Some(match field(resource, "text") {
                Some(text) => format!("{uri}\n{text}"),
                None => format!(
                    "[{uri}: {}]",
                    field(resource, "mimeType").unwrap_or("anexo")
                ),
            })
        }
        _ => None,
    }
}

// Raw tool results sometimes contain the same media as the structured content. Never
// put base64 image/audio/blob payloads into a text transcript or permission dialog.
fn omit_binary(value: &mut Value) {
    match value {
        Value::Array(items) => items.iter_mut().for_each(omit_binary),
        Value::Object(obj) => {
            let media = matches!(
                obj.get("type").and_then(Value::as_str),
                Some("image" | "audio")
            );
            let resource = obj.get("uri").is_some_and(Value::is_string);
            for (key, v) in obj {
                if ((media && key == "data") || (resource && key == "blob")) && v.is_string() {
                    *v = Value::String("[anexo binário]".into());
                } else {
                    omit_binary(v);
                }
            }
        }
        _ => {}
    }
}

pub(super) fn raw(v: &mut Value) -> String {
    if v.is_string() {
        return take_string(v).unwrap_or_default();
    }
    omit_binary(v);
    v.to_string()
}

fn tool_content(parts: &mut [Value]) -> String {
    let mut text = String::new();
    for part in parts {
        let start = text.len();
        if start > 0 {
            text.push('\n');
        }
        match part["type"].as_str() {
            Some("content") => {
                if let Some(s) = part.get_mut("content").and_then(block) {
                    text.push_str(&s);
                }
            }
            Some("diff") => {
                let path = field(part, "path").unwrap_or("arquivo");
                let _ = write!(
                    text,
                    "--- {}\n+++ {path}",
                    if part["oldText"].is_null() {
                        "/dev/null"
                    } else {
                        path
                    }
                );
                for (field_name, prefix) in [("oldText", '-'), ("newText", '+')] {
                    if let Some(content) = field(part, field_name) {
                        for line in content.lines() {
                            let _ = write!(text, "\n{prefix}{line}");
                        }
                    }
                }
            }
            Some("terminal") => {
                let _ = write!(
                    text,
                    "Terminal: {}",
                    field(part, "terminalId").unwrap_or("?")
                );
            }
            Some("session") => {
                let _ = write!(text, "Sessão: {}", field(part, "sessionId").unwrap_or("?"));
            }
            _ => {}
        }
        if text.len() == start + usize::from(start > 0) {
            text.truncate(start);
        }
    }
    text
}

#[derive(Default)]
pub(super) struct Tool {
    title: String,
    kind: String,
    status: String,
    locations: String,
    input: String,
    output: String,
    content: String,
}

// OMP reports MCP content blocks both in rawOutput.content and in ACP's structured
// content. Keep the raw result readable (including any additional result details)
// instead of rendering an entire command transcript again as an escaped JSON string.
fn result_text(v: &mut Value) -> String {
    if !v["content"]
        .as_array()
        .is_some_and(|parts| !parts.is_empty() && parts.iter().all(|p| p["type"].is_string()))
    {
        return raw(v);
    }
    let Value::Array(mut parts) = v.as_object_mut().unwrap().remove("content").unwrap() else {
        unreachable!()
    };
    let mut blocks = parts
        .iter_mut()
        .map(|part| block(part).unwrap_or_else(|| raw(part)));
    let mut text = blocks.next().unwrap_or_default();
    for part in blocks {
        text.push('\n');
        text.push_str(&part);
    }
    if !v.as_object().unwrap().is_empty() {
        let _ = write!(text, "\n{}", raw(v));
    }
    text
}

impl Tool {
    /// ACP updates are patches: an omitted field is unchanged, but `content: []`
    /// replaces the earlier output. Keep only display data for the active turn.
    pub(super) fn patch(&mut self, v: &mut Value) {
        for (field, dest) in [
            ("title", &mut self.title),
            ("kind", &mut self.kind),
            ("status", &mut self.status),
        ] {
            if let Some(s) = v.get_mut(field).and_then(take_string) {
                *dest = s;
            }
        }
        if let Some(locations) = v["locations"].as_array() {
            self.locations.clear();
            for loc in locations {
                if let Some(path) = field(loc, "path") {
                    if !self.locations.is_empty() {
                        self.locations.push('\n');
                    }
                    self.locations.push_str(path);
                    if let Some(line) = loc["line"].as_u64() {
                        let _ = write!(self.locations, ":{line}");
                    }
                }
            }
        }
        if let Some(input) = v.get_mut("rawInput").filter(|v| !v.is_null()) {
            self.input = raw(input);
        }
        if let Some(output) = v.get_mut("rawOutput").filter(|v| !v.is_null()) {
            self.output = result_text(output);
        }
        if let Some(parts) = v.get_mut("content").and_then(Value::as_array_mut) {
            self.content = tool_content(parts);
        }
    }

    pub(super) fn describes_operation(&self) -> bool {
        !self.title.is_empty()
            || !self.input.is_empty()
            || !self.locations.is_empty()
            || !self.content.is_empty()
    }

    pub(super) fn render(&self, id: &str) -> String {
        let title = if self.title.is_empty() {
            id
        } else {
            &self.title
        };
        let mut text = title.to_owned();
        if !self.kind.is_empty() {
            let _ = write!(text, " [{}]", self.kind);
        }
        if !self.status.is_empty() {
            let _ = write!(text, " · {}", self.status);
        }
        if !self.locations.is_empty() {
            let _ = write!(text, "\n{}", self.locations);
        }
        if !self.input.is_empty() {
            let _ = write!(text, "\nEntrada: {}", self.input);
        }
        if !self.content.is_empty() && !self.output.starts_with(&self.content) {
            let _ = write!(text, "\n{}", self.content);
        }
        if !self.output.is_empty() {
            let _ = write!(text, "\nSaída: {}", self.output);
        }
        text
    }

    pub(super) fn cancel(&mut self) -> bool {
        if matches!(self.status.as_str(), "completed" | "failed" | "cancelled") {
            return false;
        }
        self.status = "cancelled".into();
        true
    }
}
