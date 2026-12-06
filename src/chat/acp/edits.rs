use super::super::diff::versions;
use serde_json::Value;
use std::collections::HashSet;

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
    let diff = v["diff"].as_str()?;
    // OMP patch-mode create carries the literal file, not a unified hunk.
    let body = if v["op"] == "create" { versions("", diff) } else { diff.into() };
    Some((body, metadata(v, &["diff"])))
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

fn entries(details: &Value) -> &[Value] {
    details["perFileResults"].as_array().map_or(std::slice::from_ref(details), Vec::as_slice)
}

// The ACP mapper copies exactly these versions to structured diff blocks. Drop
// only those mirrors *before* expanding full files, not every edit at this path.
fn omit_mirrors(details: &Value, structured: &mut [Value]) {
    if !structured.iter().any(|p| p["type"] == "diff") { return; }
    let snapshots: HashSet<_> = entries(details).iter().filter_map(|e| {
        let old = e["oldText"].as_str();
        let new = e["newText"].as_str();
        if e["isError"] == true || (old.is_none() && new.is_none()) { return None; }
        Some((e["path"].as_str()?, old, new.unwrap_or("")))
    }).collect();
    for block in structured {
        if block["type"] == "diff" && block["path"].as_str().zip(block["newText"].as_str())
            .is_some_and(|(path, new)| snapshots.contains(&(path, block["oldText"].as_str(), new))) {
            *block = Value::Null;
        }
    }
}

// OMP's model-facing success text repeats the landed source as `N:line`
// below each file header. Keep headers, moves, warnings and extra text blocks;
// omit only rows whose literal bytes also occur in the numbered diff.
fn compact_preview(v: &mut Value, structured: &mut [Value]) {
    let Some(summary) = v["content"][0]["text"].as_str() else { return };
    if !summary.starts_with('[') || !summary.contains('\n') { return; }
    let landed: HashSet<_> = entries(&v["details"]).iter()
        .filter_map(|e| e["diff"].as_str()).flat_map(str::lines)
        .filter_map(|row| numbered(row.strip_prefix(['+', ' '])?, '|')).collect();
    if landed.is_empty() { return; }
    let mut kept = String::new();
    let mut in_file = false;
    let mut removed = false;
    for line in summary.split_inclusive('\n') {
        let text = line.trim_end_matches(['\r', '\n']);
        if text.starts_with('[') && text.ends_with(']') { in_file = true; }
        if text.is_empty() || text == "Warnings:" { in_file = false; }
        if in_file && numbered(text, ':').is_some_and(|s| landed.contains(s)) {
            removed = true;
        } else {
            kept.push_str(line);
        }
    }
    if removed {
        kept.truncate(kept.trim_end_matches('\n').len());
        // The mapper caps the mirrored ACP text at 4,000 UTF-16 units.
        if let Some(block) = structured.iter_mut().find(|p| p["type"] == "content"
            && p["content"]["text"].as_str().is_some_and(|s| s == summary ||
                s.strip_suffix('…').is_some_and(|prefix| prefix.encode_utf16().count() == 3999 && summary.starts_with(prefix)))) {
            block["content"]["text"] = Value::String(kept.clone());
        }
        v["content"][0]["text"] = Value::String(kept);
    }
}

fn numbered(row: &str, separator: char) -> Option<&str> {
    let (number, text) = row.split_once(separator)?;
    (!number.is_empty() && number.bytes().all(|b| b.is_ascii_digit())).then_some(text)
}

/// OpenCode reports patches in rawOutput.metadata.files. OMP mirrors its
/// structured diff in rawOutput.details; keep result text, paths, counts and
/// diagnostics, without re-serializing literal file versions into the tool row.
pub(super) fn output(v: &mut Value, structured: &mut [Value], omp_success: bool) -> Vec<Part> {
    if omp_success { compact_preview(v, structured); }
    omit_mirrors(&v["details"], structured);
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
            // The provider's diff selects the actual hunks. Reconstructing one
            // from whole-file versions can put thousands of context rows first.
            let part = if entry["diff"].as_str().is_some_and(|s| !s.is_empty()) {
                let path = path(entry);
                let Some(Value::String(body)) = entry.as_object_mut().unwrap().remove("diff") else { unreachable!() };
                Some(Part { path, body })
            } else {
                diff(entry).or_else(|| {
                    Some(Part { path: path(entry), body: versions(entry["oldText"].as_str()?, "") })
                })
            };
            if let Some(part) = part {
                let obj = entry.as_object_mut().unwrap();
                obj.remove("oldText");
                obj.remove("newText");
                obj.remove("diff");
                parts.push(part);
            }
        }
    }
    parts
}

#[cfg(test)]
mod tests {
    use super::super::{Event, Wire, content::Tool};
    use serde_json::json;

    #[test]
    fn numbered_result_replaces_proposal_without_repeating_full_files_or_result_preview() {
        let (mut io, events) = Wire::test();
        let mut tool = Tool::default();
        let input = "*** Begin Patch\n[a#AB12]\nPUT 2.=2:\n+proposed\n*** End Patch";
        tool.patch(&mut json!({"name":"edit","kind":"edit","rawInput":{"input":input}}));
        assert!(tool.render("e").contains("proposed"));
        tool.publish(1, "e", &mut io);
        let summary = "[a#1234]\n1:header\n2:landed\n\nWarnings:\n2:keep this diagnostic";
        let before = "header\nbefore\nunrelated";
        let after = "header\nlanded\nunrelated";
        let actual = " 1|header\n-2|before\n+2|landed";
        tool.patch(&mut json!({"status":"completed",
            "content":[{"type":"diff","path":"/repo/a","oldText":before,"newText":after},
                {"type":"content","content":{"type":"text","text":summary}}],
            "rawOutput":{"content":[{"type":"text","text":summary}],
                "details":{"path":"/repo/a","diff":actual,"op":"update","oldText":before,"newText":after}}}));
        tool.publish(1, "e", &mut io);
        let events: Vec<_> = std::iter::from_fn(|| events.try_recv().ok()).collect();
        let [Event::Text { .. }, Event::Code { key: k, text: proposal, path: Some(a), .. },
            Event::Text { text: meta, .. }, Event::Code { key: final_key, text, path: Some(b), done: true, append: false }]
            = events.as_slice() else { panic!("{events:?}") };
        assert_eq!((k, proposal.as_str(), a.as_str()), (final_key, "+proposed", "a"));
        assert_eq!((b.as_str(), text.as_str()), ("/repo/a", actual));
        assert!(meta.contains("2:keep this diagnostic") && meta.contains("[a#1234]"));
        assert!(!meta.contains("2:landed") && !meta.contains("unrelated"));
    }

    #[test]
    fn growing_snapshots_append_only_the_suffix_and_revisions_replace() {
        let (mut io, events) = Wire::test();
        let mut tool = Tool::default();
        for snapshot in ["+1|α", "+1|α\n+2|β", "-1|other"] {
            tool.patch(&mut json!({"kind":"edit","rawOutput":{"details":{"path":"x","diff":snapshot}}}));
            tool.publish(3, "x", &mut io);
        }
        let code: Vec<_> = std::iter::from_fn(|| events.try_recv().ok()).filter_map(|e| {
            if let Event::Code { text, append, .. } = e { Some((text, append)) } else { None }
        }).collect();
        assert_eq!(code, vec![("+1|α".to_owned(), false), ("\n+2|β".to_owned(), true), ("-1|other".to_owned(), false)]);
    }
}
