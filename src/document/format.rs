use similar::{Algorithm, capture_diff_slices};
use std::sync::Arc;

#[derive(Clone)]
pub(super) struct Format(pub(super) Arc<String>);

/// Split without losing whether each original line ended in LF, CRLF, CR or EOF.
fn lines(mut text: &str) -> impl Iterator<Item = (&str, &str)> {
    std::iter::from_fn(move || {
        if text.is_empty() { return None; }
        let end = text.find(['\r', '\n']).unwrap_or(text.len());
        let (line, tail) = text.split_at(end);
        let len = if tail.starts_with("\r\n") { 2 } else { usize::from(!tail.is_empty()) };
        let (ending, rest) = tail.split_at(len);
        text = rest;
        Some((line, ending))
    })
}

impl Format {
    fn source(&self) -> &str { self.0.strip_prefix('\u{feff}').unwrap_or(&self.0) }

    pub(super) fn editor_text(&self) -> String {
        let raw = self.source();
        if !raw.contains('\r') { return raw.to_owned(); }
        let mut text = String::with_capacity(raw.len());
        for (line, ending) in lines(raw) {
            text.push_str(line);
            if !ending.is_empty() { text.push('\n'); }
        }
        text
    }

    pub(super) fn encode(&self, edit: &str) -> String {
        let raw = self.source();
        let mut out = String::with_capacity(edit.len());
        if self.0.starts_with('\u{feff}') { out.push('\u{feff}'); }
        // New lines inherit the first line ending; files without one default to LF.
        let mut ends = lines(raw).map(|(_, end)| end).filter(|end| !end.is_empty());
        let preferred = ends.next().unwrap_or("\n");
        if ends.all(|end| end == preferred) {
            if preferred == "\n" && !edit.contains('\r') {
                out.push_str(edit);
            } else {
                for (line, end) in lines(edit) {
                    out.push_str(line);
                    if !end.is_empty() { out.push_str(preferred); }
                }
            }
            return out;
        }
        let (before, old_ends): (Vec<_>, Vec<_>) = lines(raw).unzip();
        let (after, new_ends): (Vec<_>, Vec<_>) = lines(edit).unzip();
        // Equal lines retain their own endings after insertions/deletions. Within each
        // replaced hunk, pair edited lines in order; only surplus new lines use the default.
        for op in capture_diff_slices(Algorithm::Patience, &before, &after) {
            let old = op.old_range();
            for (offset, index) in op.new_range().enumerate() {
                out.push_str(after[index]);
                if !new_ends[index].is_empty() {
                    let ending = old_ends.get(old.start + offset)
                        .filter(|end| offset < old.len() && !end.is_empty()).copied().unwrap_or(preferred);
                    out.push_str(ending);
                }
            }
        }
        out
    }
}
