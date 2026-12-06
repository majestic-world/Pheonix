use super::{Event, Kind, Wire, edits};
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

fn tool_content(parts: &mut [Value], diffs: &mut Vec<edits::Part>) -> String {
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
                if let Some(diff) = edits::diff(part) {
                    diffs.push(diff);
                } else {
                    text.push_str(&raw(part));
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
    single_path_len: Option<usize>,
    input: String,
    output: String,
    content: String,
    // Publish the difference from the last delivered snapshot; permission
    // requests can patch the call between two transcript updates.
    pending_code: Option<Vec<edits::Part>>,
    published_code: Vec<edits::Part>,
    permission_input: Value,
    has_content_diff: bool,
    has_result_code: bool,
    location_changed: bool,
    code_live: bool,
    name: String,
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
            ("name", &mut self.name),
            ("kind", &mut self.kind),
            ("status", &mut self.status),
        ] {
            if let Some(s) = v.get_mut(field).and_then(take_string) {
                *dest = s;
            }
        }
        if let Some(locations) = v["locations"].as_array() {
            let path = match locations.as_slice() {
                [loc] => field(loc, "path"),
                _ => None,
            };
            self.location_changed |= path != self.single_path_len.map(|len| &self.locations[..len]);
            self.single_path_len = path.map(str::len);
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
            let is_edit = self.kind == "edit" || (self.kind.is_empty()
                && (matches!(self.name.as_str(), "write" | "edit" | "apply_patch" | "patch")
                    || ["path", "filePath", "file_path"].iter().any(|key| input.get(key).is_some())));
            if let Some((parts, mut rest)) = is_edit.then(|| edits::input(input)).flatten() {
                if !self.has_result_code { self.pending_code = Some(parts); }
                self.input = if rest.as_object().is_some_and(|o| o.is_empty()) { String::new() } else { raw(&mut rest) };
                omit_binary(input);
                self.permission_input = input.take();
            } else {
                if !self.has_result_code { self.pending_code = Some(Vec::new()); }
                self.permission_input = Value::Null;
                self.input = raw(input);
            }
        }
        let mut diffs = Vec::new();
        let mut content = v.get_mut("content").and_then(|c| c.as_array_mut()).map(std::mem::take);
        if let Some(parts) = &content {
            self.has_content_diff = parts.iter().any(|p| p["type"] == "diff" && p["newText"].is_string());
        }
        let edit_result = self.kind == "edit" || !self.permission_input.is_null() || self.has_result_code
            || content.as_ref().is_some_and(|parts| parts.iter().any(|p| p["type"] == "diff"));
        if let Some(output) = v.get_mut("rawOutput").filter(|v| !v.is_null()) {
            if edit_result {
                let omp_success = self.name == "edit" && self.status == "completed" && output["isError"] != true;
                diffs = edits::output(output, content.as_deref_mut().unwrap_or_default(), omp_success);
            }
            self.output = result_text(output);
        }
        if let Some(parts) = content.as_mut() {
            let mut structured = Vec::new();
            self.content = tool_content(parts, &mut structured);
            if !structured.is_empty() {
                // Dedupe mirrored blocks, not entire paths: two genuinely
                // different reported edits of the same file must both survive.
                if !diffs.is_empty() {
                    let seen: std::collections::HashSet<_> = structured.iter()
                        .map(|part| (&part.path, &part.body)).collect();
                    diffs.retain(|part| !seen.contains(&(&part.path, &part.body)));
                }
                structured.extend(diffs);
                diffs = structured;
            }
        }
        if !diffs.is_empty() {
            if let [part] = diffs.as_mut_slice() && part.path.is_none() && self.single_path_len.is_none()
                && let [previous] = self.pending_code.as_deref().unwrap_or(&self.published_code) {
                part.path.clone_from(&previous.path);
            }
            self.has_result_code = true;
            self.pending_code = Some(diffs);
        }
    }

    pub(super) fn describes_operation(&self) -> bool {
        !self.title.is_empty()
            || !self.input.is_empty()
            || !self.locations.is_empty()
            || !self.content.is_empty()
            || !self.permission_input.is_null()
            || self.has_content_diff
    }

    pub(super) fn render(&self, id: &str) -> String {
        let mut text = self.status_text(id, true);
        if !self.has_result_code { return text; }
        for part in self.pending_code.as_deref().unwrap_or(&self.published_code) {
            if let Some(path) = &part.path { let _ = write!(text, "\n{path}"); }
            let _ = write!(text, "\n{}", part.body);
        }
        text
    }

    fn status_text(&self, id: &str, permission: bool) -> String {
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
        if permission && !self.permission_input.is_null() {
            match &self.permission_input {
                Value::String(s) => { let _ = write!(text, "\nEntrada: {s}"); }
                input => { let _ = write!(text, "\nEntrada: {input}"); }
            }
        } else if !self.input.is_empty() {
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

    pub(super) fn publish(&mut self, turn: u64, id: &str, io: &mut Wire) {
        let key = format!("acp:{turn}:tool:{id}");
        io.emit(Event::Text {
            kind: Kind::Tool, key: key.clone(), text: self.status_text(id, false), append: false,
        });
        let done = matches!(self.status.as_str(), "completed" | "failed" | "cancelled");
        let parts = self.pending_code.as_deref().unwrap_or(&self.published_code);
        if self.pending_code.is_some() || self.location_changed || (done && self.code_live) {
            for (i, part) in parts.iter().enumerate() {
                let previous = self.published_code.get(i);
                let path_changed = previous.is_none_or(|p| p.path != part.path)
                    || (part.path.is_none() && self.location_changed);
                let (text, append) = if self.pending_code.is_none() {
                    ("", true)
                } else {
                    previous.and_then(|p| part.body.strip_prefix(p.body.as_str()))
                        .map_or((part.body.as_str(), false), |tail| (tail, true))
                };
                if text.is_empty() && append && !path_changed && !(done && self.code_live) { continue; }
                io.emit(Event::Code {
                    key: format!("{key}:code:{i}"),
                    path: if path_changed {
                        part.path.clone().or_else(|| self.single_path_len.map(|n| self.locations[..n].into()))
                    } else { None },
                    text: text.to_owned(), append, done,
                });
            }
            for i in parts.len()..self.published_code.len() {
                io.emit(Event::Code {
                    key: format!("{key}:code:{i}"), path: None,
                    text: String::new(), append: false, done: true,
                });
            }
            self.code_live = !parts.is_empty() && !done;
            if let Some(parts) = self.pending_code.take() { self.published_code = parts; }
        }
        self.location_changed = false;
    }

    pub(super) fn close_code(&mut self, turn: u64, id: &str, io: &mut Wire) {
        if std::mem::take(&mut self.code_live) {
            for i in 0..self.published_code.len() {
                io.emit(Event::Code {
                    key: format!("acp:{turn}:tool:{id}:code:{i}"), path: None,
                    text: String::new(), append: true, done: true,
                });
            }
        }
    }

    pub(super) fn cancel(&mut self) -> bool {
        if matches!(self.status.as_str(), "completed" | "failed" | "cancelled") {
            return false;
        }
        self.status = "cancelled".into();
        true
    }
}
