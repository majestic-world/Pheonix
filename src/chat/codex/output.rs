use super::{Event, Kind, Wire, rows, s, text};
use serde_json::Value;
use std::collections::HashMap;

#[derive(Default)]
pub(super) struct Output {
    // patchUpdated carries cumulative snapshots, not text deltas. Remember
    // only live file revisions so grow-only updates send just new bytes.
    patches: HashMap<String, HashMap<String, Revision>>,
    thought: Option<(String, &'static str, u64)>,
}

#[derive(Default)]
struct Revision {
    kind: String,
    raw: String,
}

fn file_key(id: &str, path: &str) -> String { format!("codex:file:{}:{id}:{path}", id.len()) }
fn thought_key(id: &str, part: &str, index: u64) -> String { format!("{id}:{part}:{index}") }

// MCP content can repeat in structuredContent. Redact before formatting any
// tool fields so neither the transcript nor a temporary JSON string contains the attachment.
pub(super) fn omit_media(value: &mut Value) {
    match value {
        Value::Array(items) => items.iter_mut().for_each(omit_media),
        Value::Object(fields) => {
            let media = matches!(fields.get("type").and_then(Value::as_str), Some("image" | "audio"));
            let resource = fields.contains_key("uri");
            for (key, value) in fields {
                if (media && key == "data" || resource && key == "blob") && value.is_string() {
                    *value = Value::String("[anexo binário]".into());
                } else if matches!(key.as_str(), "url" | "imageUrl" | "uri")
                    && let Some(data) = value.as_str().and_then(|s| s.strip_prefix("data:"))
                {
                    let mime = data.split([',', ';']).next().filter(|s| !s.is_empty() && s.len() <= 127).unwrap_or("anexo");
                    *value = Value::String(format!("[anexo: {mime}]"));
                } else {
                    omit_media(value);
                }
            }
        }
        _ => {}
    }
}

// For add/delete, Codex's `diff` field is the literal new/old file content.
// Update already carries a unified diff. Never infer line type from source
// characters (a deleted line may itself start with '+' or '@@').
fn body(kind: &str, raw: &str, mut line_start: bool) -> String {
    let mark = match kind { "add" => '+', "delete" => '-', _ => return raw.to_owned() };
    let mut result = String::with_capacity(raw.len());
    for line in raw.split_inclusive('\n') {
        if line_start { result.push(mark); }
        result.push_str(line);
        line_start = true;
    }
    result
}

impl Output {
    pub(super) fn changes(&mut self, id: &str, changes: &Value, done: bool, io: &mut Wire) {
        if id.is_empty() { return; }
        for change in rows(changes) {
            let (Some(path), Some(mut raw)) = (change["path"].as_str(), change["diff"].as_str()) else { continue; };
            let kind = s(&change["kind"], "type");
            if let Some(to) = change["kind"]["move_path"].as_str()
                && let Some(diff) = raw.strip_suffix(to).and_then(|s| s.strip_suffix("\n\nMoved to: ")) {
                raw = diff; // The move target is displayed with the tool status.
            }
            let files = self.patches.entry(id.to_owned()).or_default();
            let prev = files.get(path);
            let tail = prev.filter(|r| r.kind == kind).and_then(|r| raw.strip_prefix(&r.raw));
            if tail != Some("") || done {
                let line_start = tail.is_none() || prev.is_none_or(|r| r.raw.is_empty() || r.raw.ends_with('\n'));
                io.emit(Event::Code {
                    key: file_key(id, path), path: Some(path.into()), text: body(kind, tail.unwrap_or(raw), line_start),
                    append: tail.is_some(), done,
                });
            }
            if done {
                files.remove(path);
            } else if let Some(tail) = tail {
                if !tail.is_empty() { files.get_mut(path).unwrap().raw.push_str(tail); }
            } else {
                files.insert(path.into(), Revision { kind: kind.into(), raw: raw.into() });
            }
        }
        if done && let Some(files) = self.patches.remove(id) {
            for path in files.keys() { Self::close_file(id, path, io); }
        }
    }

    fn close_file(id: &str, path: &str, io: &mut Wire) {
        io.emit(Event::Code { key: file_key(id, path), path: None, text: String::new(), append: true, done: true });
    }

    fn end_thought(&mut self, io: &mut Wire) {
        if let Some((id, part, index)) = self.thought.take() {
            io.emit(Event::EndThought(thought_key(&id, part, index)));
        }
    }

    pub(super) fn section(&mut self, id: &str, index: u64, io: &mut Wire) {
        if self.thought.as_ref().is_some_and(|(active, part, i)| id == active && (*part != "summary" || index != *i)) {
            self.end_thought(io);
        }
    }

    pub(super) fn thought(&mut self, id: &str, part: &'static str, index: u64, bytes: &str, io: &mut Wire) {
        if bytes.is_empty() || id.is_empty() { return; }
        if !self.thought.as_ref().is_some_and(|(active, p, i)| id == active && part == *p && index == *i) {
            self.end_thought(io);
            self.thought = Some((id.to_owned(), part, index));
        }
        text(io, Kind::Thought, thought_key(id, part, index), bytes.into(), true);
    }

    pub(super) fn reasoning_item(&mut self, item: &Value, done: bool, io: &mut Wire) {
        let id = s(item, "id");
        if id.is_empty() { return; }
        for part in ["summary", "content"] {
            for (index, value) in rows(&item[part]).iter().enumerate() {
                if let Some(bytes) = value.as_str() {
                    if done {
                        let key = thought_key(id, part, index as u64);
                        text(io, Kind::Thought, key.clone(), bytes.into(), false);
                        io.emit(Event::EndThought(key));
                        if self.thought.as_ref().is_some_and(|(active, p, i)| active == id && *p == part && *i == index as u64) {
                            self.thought = None;
                        }
                    } else {
                        self.thought(id, part, index as u64, bytes, io);
                    }
                }
            }
        }
        if done && self.thought.as_ref().is_some_and(|(active, _, _)| id == active) {
            self.end_thought(io);
        }
    }

    pub(super) fn finish(&mut self, io: &mut Wire) {
        self.end_thought(io);
        for (id, files) in self.patches.drain() {
            for path in files.keys() { Self::close_file(&id, path, io); }
        }
    }
}
