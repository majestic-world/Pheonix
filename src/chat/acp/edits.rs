use super::super::diff::versions;
use serde_json::Value;

#[derive(PartialEq)]
pub(super) struct Part {
    pub path: Option<String>,
    pub body: String,
}

fn path(v: &Value) -> Option<String> {
    ["path", "filePath", "file_path", "file"].iter()
        .find_map(|key| v.get(key)?.as_str()).map(str::to_owned)
}

pub(super) fn diff(v: &Value) -> Option<Part> {
    let old = v["oldText"].as_str().unwrap_or_default();
    Some(Part { path: path(v), body: versions(old, v["newText"].as_str()?) })
}

// Preserve operation headers separately from their literal bytes. A deletion,
// hashline CUT, or register paste alone supplies no old/new file contents.
fn patch_parts(patch: &str) -> Option<(Vec<Part>, Value)> {
    let mut parts = Vec::new();
    let mut current: Option<Part> = None;
    let mut operations = String::new();
    let mut hashline = false;
    for line in patch.lines() {
        let hash_path = line.strip_prefix('[').and_then(|s| s.strip_suffix(']'))
            .and_then(|s| s.rsplit_once('#'))
            .filter(|(_, tag)| tag.len() == 4 && tag.bytes().all(|c| c.is_ascii_hexdigit()))
            .map(|(path, _)| path);
        let file = hash_path.or_else(|| ["*** Add File: ", "*** Update File: ", "*** Delete File: "]
            .into_iter().find_map(|prefix| line.strip_prefix(prefix)));
        if let Some(path) = file {
            if let Some(prev) = current.take().filter(|p| !p.body.is_empty()) { parts.push(prev); }
            current = Some(Part { path: Some(path.to_owned()), body: String::new() });
            hashline = hash_path.is_some();
        } else if line.starts_with('+') || (!hashline && (line.starts_with(['-', ' ']) || line.starts_with("@@"))) {
            let body = &mut current.as_mut()?.body;
            if !body.is_empty() { body.push('\n'); }
            body.push_str(line);
            continue;
        } else if !(matches!(line, "*** Begin Patch" | "*** End Patch" | "*** End of File")
            || line.starts_with("*** Move to: ")
            || (hashline && (line.starts_with("PUT ") || line.starts_with("CUT ") || line.starts_with("MV ") || line == "REM"))) {
            return None;
        }
        if !operations.is_empty() { operations.push('\n'); }
        operations.push_str(line);
    }
    if let Some(last) = current.filter(|p| !p.body.is_empty()) { parts.push(last); }
    (!parts.is_empty()).then_some((parts, Value::String(operations)))
}

fn metadata(v: &Value, omit: &[&str]) -> Value {
    Value::Object(v.as_object().unwrap().iter()
        .filter(|(key, _)| !omit.contains(&key.as_str()))
        .map(|(key, value)| (key.clone(), value.clone())).collect())
}

fn replacement(v: &Value) -> Option<(String, Value)> {
    for (old, new) in [("oldString", "newString"), ("oldText", "newText"), ("old_string", "new_string")] {
        if let Some(replacement) = v[new].as_str() {
            let body = versions(v[old].as_str().unwrap_or_default(), replacement);
            return Some((body, metadata(v, &[old, new])));
        }
    }
    Some((v["diff"].as_str()?.into(), metadata(v, &["diff"])))
}

/// Keep the original input intact for permission prompts. Only non-code
/// options need copying into the transcript's reduced metadata object.
pub(super) fn input(v: &Value) -> Option<(Vec<Part>, Value)> {
    if let Some(patch) = v.as_str() { return patch_parts(patch); }
    let file = path(v);
    if file.as_deref().is_some_and(|p| p.starts_with("agent://") || p.starts_with("proc://")) {
        // OMP also uses write for peer messages and process stdin.
        return None;
    }
    for key in ["patchText", "input"] {
        if let Some((parts, ops)) = v[key].as_str().and_then(patch_parts) {
            let mut rest = metadata(v, &[key]);
            rest[key] = ops;
            return Some((parts, rest));
        }
    }
    if let Some((body, rest)) = replacement(v) {
        return Some((vec![Part { path: file, body }], rest));
    }
    if let Some(content) = v["content"].as_str() {
        return Some((vec![Part { path: file, body: versions("", content) }], metadata(v, &["content"])));
    }
    let entries = v["edits"].as_array()?;
    let mut body = String::new();
    let mut details = Vec::new();
    for edit in entries {
        if let Some((diff, rest)) = replacement(edit) {
            if !body.is_empty() && !body.ends_with('\n') { body.push('\n'); }
            body.push_str(&diff);
            details.push(rest);
        } else {
            details.push(edit.clone());
        }
    }
    if body.is_empty() { return None; }
    let mut rest = metadata(v, &["edits"]);
    rest["edits"] = details.into();
    Some((vec![Part { path: file, body }], rest))
}

/// OpenCode reports patches in rawOutput.metadata.files. OMP mirrors its
/// structured diff in rawOutput.details; keep result text, paths, counts and
/// diagnostics, without re-serializing literal file versions into the tool row.
pub(super) fn output(v: &mut Value) -> Vec<Part> {
    let mut parts = Vec::new();
    if let Some(files) = v.get_mut("metadata").and_then(|m| m.get_mut("files")).and_then(Value::as_array_mut) {
        for file in files {
            if file["patch"].is_string() {
                let path = path(file);
                let Some(Value::String(body)) = file.as_object_mut().unwrap().remove("patch") else { unreachable!() };
                parts.push(Part { path, body });
            }
        }
    }
    if let Some(details) = v.get_mut("details") {
        // OMP's multi-file result repeats its per-file diffs joined with LF.
        // Strip that aggregate only when it is exactly the redundant copy.
        if let (Some(entries), Some(joined)) = (details["perFileResults"].as_array(), details["diff"].as_str()) {
            let mut tail = Some(joined);
            let mut first = true;
            for diff in entries.iter().filter_map(|e| e["diff"].as_str()).filter(|s| !s.is_empty()) {
                if !first { tail = tail.and_then(|s| s.strip_prefix('\n')); }
                tail = tail.and_then(|s| s.strip_prefix(diff));
                first = false;
            }
            if tail == Some("") { details.as_object_mut().unwrap().remove("diff"); }
        }
        let entries = if details["perFileResults"].is_array() {
            details.get_mut("perFileResults").unwrap().as_array_mut().unwrap().as_mut_slice()
        } else { std::slice::from_mut(details) };
        for entry in entries {
            if entry["isError"] == true { continue; }
            let part = diff(entry).or_else(|| {
                let old = entry["oldText"].as_str()?;
                (entry["op"] == "delete").then(|| Part { path: path(entry), body: versions(old, "") })
            });
            if let Some(part) = part {
                let obj = entry.as_object_mut().unwrap();
                obj.remove("oldText");
                obj.remove("newText");
                obj.remove("diff"); // OMP visualization of the very same before/after versions.
                parts.push(part);
            } else if entry["diff"].as_str().is_some_and(|diff| !diff.is_empty()) {
                let path = path(entry);
                let Some(Value::String(body)) = entry.as_object_mut().unwrap().remove("diff") else { unreachable!() };
                parts.push(Part { path, body });
            }
        }
    }
    parts
}
