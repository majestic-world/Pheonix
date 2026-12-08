use crate::chat::Kind;
use gpui::{FollowMode, Image, ListAlignment, ListState, SharedString, px};
use std::{collections::HashMap, mem, ops::Range, sync::Arc};

// Each list item is bounded in both dimensions, even for a minified JSON tool result or
// thousands of short lines. Sealed text never changes; streaming only reshapes the tail.
const BLOCK_BYTES: usize = 4096;
const BLOCK_LINES: usize = 24;
// One tool result or diagnostic stream must not own the transcript for the rest of the
// session. The timeline keeps the head of the output and says where it stopped.
const OUTPUT_BYTES: usize = 256 * 1024;
const CLIPPED: &str = "… Saída cortada: o chat mostra até 256 KiB por item.";

// A harness can stream dots between tool calls. Keep the raw prefix for a later
// delta (e.g. ".gitignore"), without rendering an assistant header for it.
fn only_dots_or_space(text: &str) -> bool {
    text.chars()
        .all(|c| matches!(c, '.' | '…') || c.is_whitespace())
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Face {
    Prose,
    Heading,
    Code,
    Language,
}

pub(super) struct Passage {
    pub face: Face,
    pub text: SharedString,
    pub spans: Box<[(Range<usize>, Inline)]>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Inline {
    Strong,
    Code,
}

impl Passage {
    fn new(face: Face, raw: &SharedString, range: Range<usize>) -> Self {
        let source = &raw[range.clone()];
        let mut spans = Vec::new();
        let mut display = String::new();
        let mut copied = 0;
        if matches!(face, Face::Heading | Face::Prose) {
            let mut cursor = 0;
            while let Some(delta) = source[cursor..].find(['*', '`']) {
                let start = cursor + delta;
                let tail = &source[start..];
                let marker = tail.as_bytes()[0];
                let len = tail.bytes().take_while(|&c| c == marker).count();
                cursor = start + len;
                if (marker == b'*' && len != 2) || source[..start].ends_with('\\') {
                    continue;
                }
                let after = &source[cursor..];
                let line = after.split_once('\n').map_or(after, |(line, _)| line);
                let Some(end) = line.find(&tail[..len]) else {
                    continue;
                };
                let content = &line[..end];
                if content.is_empty()
                    || (marker == b'*'
                        && (content.starts_with(char::is_whitespace)
                            || content.ends_with(char::is_whitespace)))
                {
                    continue;
                }
                display.push_str(&source[copied..start]);
                let left = display.len();
                display.push_str(content);
                spans.push((
                    left..display.len(),
                    if marker == b'*' {
                        Inline::Strong
                    } else {
                        Inline::Code
                    },
                ));
                cursor += end + len;
                copied = cursor;
            }
        }
        let text = if !spans.is_empty() {
            display.push_str(&source[copied..]);
            display.into()
        } else if range == (0..raw.len()) {
            raw.clone()
        } else {
            source.into()
        };
        Self {
            face,
            text,
            spans: spans.into_boxed_slice(),
        }
    }
}

// Only the lexical state crosses a virtual row. A jump straight to the tail never has to
// format the preceding answer, and a byte cut through a line cannot invent a new fence.
#[derive(Default, Clone, Copy)]
struct Markdown {
    fence: Option<(u8, usize)>,
    continued: bool,
}

impl Markdown {
    fn scan(
        mut self,
        text: &str,
        end_is_line: bool,
        mut emit: impl FnMut(Face, Range<usize>),
    ) -> Self {
        let mut offset = 0;
        for piece in text.split_inclusive('\n') {
            let newline = piece.ends_with('\n');
            let line = piece.trim_end_matches(['\r', '\n']);
            let complete = !self.continued && (newline || end_is_line);
            let start = offset;
            offset += piece.len();
            self.continued = !newline;
            let trimmed = line.trim_start_matches(' ');
            let indent = line.len() - trimmed.len();
            if complete && indent <= 3 {
                let bytes = trimmed.as_bytes();
                if let Some(&mark @ (b'`' | b'~')) = bytes.first() {
                    let count = bytes.iter().take_while(|&&b| b == mark).count();
                    if count >= 3 {
                        let info = trimmed[count..].trim();
                        match self.fence {
                            Some((m, n)) if mark == m && count >= n && info.is_empty() => {
                                self.fence = None;
                                continue;
                            }
                            None if mark != b'`' || !info.contains('`') => {
                                self.fence = Some((mark, count));
                                if !info.is_empty() {
                                    let end = start + line.trim_end().len();
                                    emit(Face::Language, end - info.len()..end);
                                }
                                continue;
                            }
                            _ => {}
                        }
                    }
                }
                if self.fence.is_none() {
                    let hashes = bytes.iter().take_while(|&&b| b == b'#').count();
                    if (1..=6).contains(&hashes) && bytes.get(hashes) == Some(&b' ') {
                        emit(
                            Face::Heading,
                            start + indent + hashes + 1..start + line.len(),
                        );
                        continue;
                    }
                    if let Some(title) = trimmed
                        .strip_prefix("**")
                        .and_then(|s| s.strip_suffix("**"))
                        && !title.is_empty()
                        && !title.contains("**")
                    {
                        emit(Face::Heading, start + indent + 2..start + line.len() - 2);
                        continue;
                    }
                }
            }
            let face = if self.fence.is_some() {
                Face::Code
            } else {
                Face::Prose
            };
            emit(face, start..start + line.len());
        }
        self
    }
}

struct Block {
    visible: SharedString,
    newline: bool,
    // If a byte cut (rather than a newline) ends this diff block, the next block
    // continues a logical line of this kind. No look-back through earlier rows.
    next_sign: Option<char>,
    start: Markdown,
    passages: Option<Box<[Passage]>>,
}

impl Block {
    fn passages(&mut self, complete: bool) -> &[Passage] {
        self.passages.get_or_insert_with(|| {
            let raw = &self.visible;
            let mut passages = Vec::new();
            let mut pending: Option<(Face, Range<usize>)> = None;
            let mut finish = |(face, range): (Face, Range<usize>)| {
                passages.push(Passage::new(face, raw, range));
            };
            self.start.scan(raw, complete, |face, range| {
                if let Some((previous, extent)) = &mut pending
                    && *previous == face
                    && matches!(face, Face::Code | Face::Prose)
                    && matches!(&raw[extent.end..range.start], "\n" | "\r\n")
                {
                    extent.end = range.end;
                    return;
                }
                if let Some(previous) = pending.replace((face, range)) {
                    finish(previous);
                }
            });
            if let Some((face, mut extent)) = pending {
                // The list boundary accounts for one separator removed at seal time.
                // Another trailing newline represents an actual blank line in the answer.
                if matches!(face, Face::Prose | Face::Code)
                    && matches!(&raw[extent.end..], "\n" | "\r\n")
                {
                    extent.end = raw.len();
                }
                finish((face, extent));
            }
            passages.into_boxed_slice()
        })
    }
}

#[derive(Default)]
struct Body {
    blocks: Vec<Block>,
    tail: String,
    lines: usize,
    snapshot: Option<Block>,
    // Tool output stays literal; answers and reasoning carry Markdown state across blocks.
    markdown: Option<Markdown>,
    diff: bool,
    // Only tool output, diffs and diagnostics are bounded; answers and prompts stay whole.
    capped: bool,
    bytes: usize,
    clipped: bool,
}

impl Body {
    fn new(kind: Kind) -> Self {
        Self {
            markdown: matches!(kind, Kind::Assistant | Kind::Thought).then(Markdown::default),
            diff: kind == Kind::Code,
            capped: matches!(kind, Kind::Tool | Kind::Code | Kind::Info | Kind::Error),
            ..Self::default()
        }
    }

    fn push(&mut self, text: &str) {
        if self.clipped {
            return;
        }
        let room = if self.capped { OUTPUT_BYTES - self.bytes } else { usize::MAX };
        if text.len() <= room {
            self.bytes += text.len();
            return self.write(text);
        }
        let head = &text[..text.floor_char_boundary(room)];
        self.write(head);
        let open_line = if self.tail.is_empty() {
            self.blocks.last().is_some_and(|b| !b.newline)
        } else {
            !self.tail.ends_with('\n')
        };
        if open_line {
            self.write("\n");
        }
        self.write(CLIPPED);
        self.clipped = true;
    }

    fn write(&mut self, text: &str) {
        self.snapshot = None;
        for mut line in text.split_inclusive('\n') {
            while !line.is_empty() {
                let room = BLOCK_BYTES - self.tail.len();
                let end = line.floor_char_boundary(room.min(line.len()));
                if end == 0
                    || self.lines == BLOCK_LINES
                    || (self.tail.len() >= BLOCK_BYTES / 2 && self.tail.ends_with('\n'))
                {
                    let mut tail = mem::take(&mut self.tail);
                    let newline = tail.ends_with('\n');
                    let start = self.markdown.unwrap_or_default();
                    if let Some(state) = &mut self.markdown {
                        *state = start.scan(&tail, false, |_, _| {});
                    }
                    let next_sign = if self.diff && !newline {
                        let sign = |line: &str| match line.as_bytes().first() {
                            Some(b'+') => '+',
                            Some(b'-') => '-',
                            _ => ' ',
                        };
                        Some(match tail.rsplit_once('\n') {
                            Some((_, last)) => sign(last),
                            None => self
                                .blocks
                                .last()
                                .and_then(|b| b.next_sign)
                                .unwrap_or_else(|| sign(&tail)),
                        })
                    } else {
                        None
                    };
                    if newline {
                        tail.pop();
                    }
                    self.blocks.push(Block {
                        visible: tail.into(),
                        newline,
                        next_sign,
                        start,
                        passages: None,
                    });
                    self.lines = 0;
                    continue;
                }
                self.tail.push_str(&line[..end]);
                self.lines += usize::from(line[..end].ends_with('\n'));
                line = &line[end..];
            }
        }
    }

    fn block(&mut self, n: usize) -> &mut Block {
        if let Some(block) = self.blocks.get_mut(n) {
            return block;
        }
        self.snapshot.get_or_insert_with(|| Block {
            visible: SharedString::from(self.tail.as_str()),
            newline: false,
            next_sign: None,
            start: self.markdown.unwrap_or_default(),
            passages: None,
        })
    }

    fn copy(&self) -> String {
        let size = self
            .blocks
            .iter()
            .map(|b| b.visible.len() + usize::from(b.newline))
            .sum::<usize>();
        let mut text = String::with_capacity(size + self.tail.len());
        for b in &self.blocks {
            text.push_str(&b.visible);
            if b.newline {
                text.push('\n');
            }
        }
        text.push_str(&self.tail);
        text
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Disclosure {
    Settled,
    LiveAuto,
    LiveManual,
}

pub(super) struct Message {
    pub kind: Kind,
    first: usize,
    body: Body,
    pub expanded: bool,
    disclosure: Disclosure,
    final_answer: bool,
    pub(super) code_path: Option<SharedString>,
    hidden: bool,
    pub has_activity: bool,
    pub images: Box<[(usize, Arc<Image>)]>,
}

impl Message {
    pub fn can_copy(&self) -> bool {
        self.kind == Kind::User || self.final_answer
    }

    pub fn foldable(&self) -> bool {
        matches!(self.kind, Kind::Tool | Kind::Thought | Kind::Code)
    }

    pub fn is_live(&self) -> bool {
        self.disclosure != Disclosure::Settled
    }

    pub fn code_continuation(&self, part: usize) -> Option<char> {
        part.checked_sub(1)
            .and_then(|n| self.body.blocks[n].next_sign)
    }

    fn rows(&self) -> usize {
        if self.hidden {
            0
        } else if self.foldable() && !self.expanded {
            1
        } else {
            self.body.blocks.len() + 1
        }
    }

    pub fn part(&mut self, n: usize) -> SharedString {
        self.body.block(n).visible.clone()
    }

    pub fn passages(&mut self, n: usize) -> &[Passage] {
        let tail = self.last_part(n);
        let block = self.body.block(n);
        block.passages(tail || block.newline)
    }

    pub fn last_part(&self, n: usize) -> bool {
        n == self.body.blocks.len()
    }

    pub fn preview(&self) -> String {
        if self.kind == Kind::Thought {
            let last = self.body.tail.trim_end();
            let last = if last.is_empty() {
                self.body
                    .blocks
                    .iter()
                    .rev()
                    .map(|b| b.visible.trim_end())
                    .find(|s| !s.is_empty())
                    .unwrap_or("")
            } else {
                last
            };
            let line = last
                .rsplit('\n')
                .next()
                .unwrap_or("")
                .trim()
                .trim_start_matches('#')
                .trim_start();
            let clipped = line
                .char_indices()
                .rev()
                .nth(107)
                .filter(|(start, _)| *start != 0);
            let (prefix, line) = clipped.map_or(("", line), |(start, _)| ("…", &line[start..]));
            let mut preview = String::with_capacity(prefix.len() + line.len());
            preview.push_str(prefix);
            for segment in line.split("**") {
                for text in segment.split('`') {
                    preview.push_str(text);
                }
            }
            return preview;
        }
        let first = self
            .body
            .blocks
            .first()
            .map_or(self.body.tail.as_str(), |b| b.visible.as_str());
        first.lines().next().unwrap_or_default().trim().to_owned()
    }
}

pub(super) struct Timeline {
    pub list: ListState,
    messages: Vec<Message>,
    // A provider may reuse keys across turns or use the same key for a thought and its answer.
    keys: HashMap<Kind, HashMap<String, usize>>,
    work: Option<usize>,
    thought: Option<usize>,
    writing: Vec<usize>,
    turn_finished: bool,
}

impl Timeline {
    pub fn new() -> Self {
        let list = ListState::new(0, ListAlignment::Top, px(80.));
        list.set_follow_mode(FollowMode::Tail);
        Self {
            list,
            messages: Vec::new(),
            keys: HashMap::new(),
            work: None,
            thought: None,
            writing: Vec::new(),
            turn_finished: false,
        }
    }

    pub fn new_turn(&mut self) {
        self.finish_activity();
        self.turn_finished = false;
        self.keys.clear();
        self.work = None;
        self.list.set_follow_mode(FollowMode::Tail);
    }
    pub fn is_empty(&self) -> bool {
        self.list.item_count() == 0
    }

    pub fn row(&mut self, row: usize) -> (usize, usize, &mut Message) {
        let i = self.messages.partition_point(|m| m.first <= row) - 1;
        let msg = &mut self.messages[i];
        (i, row - msg.first, msg)
    }

    #[cfg(test)]
    pub fn copy(&self, i: usize) -> String {
        self.messages[i].body.copy()
    }

    pub fn copy_message(&self, id: usize) -> Option<String> {
        let message = self.messages.get(id)?;
        message.can_copy().then(|| message.body.copy())
    }

    pub fn mark_final_answer(&mut self, key: &str) {
        if let Some(i) = self.keyed(Kind::Assistant, key) {
            let answer = &mut self.messages[i];
            let old = answer.rows();
            answer.final_answer = true;
            answer.hidden = false;
            self.resize(i, old, 0);
        }
    }

    pub fn start_work(&mut self) {
        let i = self.messages.len();
        self.text(Kind::Work, String::new(), "Trabalhando há 0s", false);
        self.work = Some(i);
    }

    pub fn update_work(&mut self, seconds: u64, finished: bool) {
        if finished {
            self.finish_activity();
        }
        let Some(i) = self.work else { return };
        let label = if finished {
            "Trabalhou por"
        } else {
            "Trabalhando há"
        };
        let text = if seconds >= 3600 {
            format!(
                "{label} {}h {:02}m {:02}s",
                seconds / 3600,
                seconds / 60 % 60,
                seconds % 60
            )
        } else if seconds >= 60 {
            format!("{label} {}m {:02}s", seconds / 60, seconds % 60)
        } else {
            format!("{label} {seconds}s")
        };
        let msg = &mut self.messages[i];
        msg.body.tail.clear();
        msg.body.push(&text);
        if finished
            && msg.expanded
            && msg.has_activity
            && !self.messages[i + 1..]
                .iter()
                .any(|m| m.foldable() && m.expanded)
        {
            self.toggle(i);
        } else {
            let first = self.messages[i].first;
            self.list.remeasure_items(first..first + 1);
        }
    }

    pub fn toggle(&mut self, i: usize) {
        if self.messages[i].kind == Kind::Work {
            let expanded = !self.messages[i].expanded;
            self.messages[i].expanded = expanded;
            let header = self.messages[i].first;
            self.list.remeasure_items(header..header + 1);
            let mut row = header + 1;
            let tail = &mut self.messages[i + 1..];
            let boundary = tail
                .iter()
                .position(|m| matches!(m.kind, Kind::User | Kind::Work))
                .unwrap_or(tail.len());
            let (children, later) = tail.split_at_mut(boundary);

            // Splice only runs of activity. GPUI shifts the anchor and retains the
            // measurements of surviving rows, including interleaved answer parts.
            for run in children.chunk_by_mut(|a, b| a.foldable() == b.foldable()) {
                let foldable = run[0].foldable();
                let start = row;
                let mut old_rows = 0;
                for child in run {
                    child.first = row;
                    if foldable {
                        old_rows += child.rows();
                        child.hidden = !expanded;
                    }
                    row += child.rows();
                }
                if foldable {
                    self.list.splice(start..start + old_rows, row - start);
                }
            }
            if let Some(old_end) = later.first().map(|m| m.first)
                && row != old_end
            {
                for msg in later {
                    msg.first = msg.first - old_end + row;
                }
            }
            return;
        }
        let msg = &mut self.messages[i];
        let old = msg.rows();
        msg.expanded = !msg.expanded;
        if msg.is_live() {
            msg.disclosure = Disclosure::LiveManual;
        }
        self.resize(i, old, 0);
    }

    fn resize(&mut self, i: usize, old: usize, dirty_from: usize) {
        let msg = &self.messages[i];
        let (first, new) = (msg.first, msg.rows());
        let same = old.min(new);
        if dirty_from < same {
            self.list.remeasure_items(first + dirty_from..first + same);
        }
        if new != old {
            self.list.splice(first + same..first + old, new - same);
            for next in &mut self.messages[i + 1..] {
                next.first = next.first - old + new;
            }
        }
    }

    pub fn user_images(&mut self, previews: Vec<(usize, Arc<Image>)>) {
        if previews.is_empty() {
            return;
        }
        let msg = self.messages.last_mut().expect("user message was appended");
        debug_assert_eq!(msg.kind, Kind::User);
        msg.images = previews.into_boxed_slice();
        self.list.remeasure_items(msg.first..msg.first + 1);
    }

    pub fn images(&self) -> impl Iterator<Item = &Arc<Image>> {
        self.messages.iter().flat_map(|m| m.images.iter().map(|(_, image)| image))
    }

    fn keyed(&self, kind: Kind, key: &str) -> Option<usize> {
        self.keys.get(&kind)?.get(key).copied()
    }

    pub fn end_thought(&mut self, key: &str) {
        if self.thought.is_some() && self.thought == self.keyed(Kind::Thought, key) {
            self.finish_thought();
        }
    }

    pub fn finish_thought(&mut self) {
        if let Some(i) = self.thought.take() {
            self.settle(i);
        }
    }

    // A cancel or turn boundary ends disclosure, not the ability to receive a
    // final snapshot. Late data remains inspectable without restarting the UI.
    pub fn finish_activity(&mut self) {
        self.turn_finished = true;
        self.finish_thought();
        while let Some(i) = self.writing.pop() {
            self.settle(i);
        }
    }

    fn settle(&mut self, i: usize) {
        let msg = &mut self.messages[i];
        let old = msg.rows();
        if msg.disclosure == Disclosure::LiveAuto {
            msg.expanded = false;
        }
        msg.disclosure = Disclosure::Settled;
        if old != msg.rows() {
            self.resize(i, old, 0);
        } else if !msg.hidden {
            self.list.remeasure_items(msg.first..msg.first + 1);
        }
    }

    pub fn code(
        &mut self,
        key: String,
        path: Option<String>,
        text: &str,
        append: bool,
        done: bool,
    ) {
        if let Some(i) = self.keyed(Kind::Code, &key) {
            if done && self.messages[i].is_live() {
                self.writing.retain(|&w| w != i);
                self.settle(i);
            }
            if let Some(path) = path {
                let msg = &mut self.messages[i];
                if msg.code_path.as_ref().map(|s| s.as_str()) != Some(path.as_str()) {
                    msg.code_path = Some(path.into());
                    if !msg.hidden {
                        self.list.remeasure_items(msg.first..msg.first + 1);
                    }
                }
            }
            self.update_body(i, text, append);
        } else {
            let live = !done && !self.turn_finished;
            if live {
                self.finish_thought();
            }
            let i = self.insert(Kind::Code, key, text, path, live);
            if live {
                self.writing.push(i);
            }
        }
    }

    pub fn text(&mut self, kind: Kind, key: String, text: &str, append: bool) {
        let found = self.keyed(kind, &key);
        // Only a new stream is a new thought. Final/replayed snapshots and late
        // deltas for older keys update their original rows without taking focus.
        let live = kind == Kind::Thought && found.is_none() && append && !self.turn_finished;
        if live
            || (matches!(kind, Kind::User | Kind::Assistant) && (found.is_none() || append))
            || (kind == Kind::Tool && found.is_none())
        {
            self.finish_thought();
        }
        if let Some(i) = found {
            self.update_body(i, text, append);
        } else {
            let i = self.insert(kind, key, text, None, live);
            if live {
                self.thought = Some(i);
            }
        }
    }

    fn update_body(&mut self, i: usize, text: &str, append: bool) {
        if append && (text.is_empty() || self.messages[i].body.clipped) {
            return;
        }
        let msg = &mut self.messages[i];
        let old = msg.rows();
        if msg.kind == Kind::Assistant && !msg.final_answer && (msg.hidden || !append) {
            msg.hidden = only_dots_or_space(text);
        }
        // A folded code row previews its first block. Once sealed, appending
        // later bytes cannot change that preview, but a replacement still can.
        let visible_change = !msg.hidden
            && (msg.kind != Kind::Code || msg.expanded || !append || msg.body.blocks.is_empty());
        let dirty = if append {
            old.saturating_sub(1)
        } else {
            msg.body = Body::new(msg.kind);
            0
        };
        msg.body.push(text);
        if visible_change || (old != 0 && msg.hidden) {
            self.resize(i, old, dirty);
        }
    }

    fn insert(
        &mut self,
        kind: Kind,
        key: String,
        text: &str,
        path: Option<String>,
        live: bool,
    ) -> usize {
        let i = self.messages.len();
        if !key.is_empty() || kind == Kind::Code {
            self.keys.entry(kind).or_default().insert(key, i);
        }
        let mut body = Body::new(kind);
        body.push(text);
        let mut msg = Message {
            kind,
            first: self.list.item_count(),
            body,
            final_answer: false,
            expanded: live || kind == Kind::Work,
            disclosure: if live {
                Disclosure::LiveAuto
            } else {
                Disclosure::Settled
            },
            code_path: path.map(Into::into),
            has_activity: false,
            hidden: kind == Kind::Assistant && only_dots_or_space(text),
            images: Box::default(),
        };
        if msg.foldable()
            && let Some(header) = self.work
        {
            let work = &mut self.messages[header];
            msg.hidden = !work.expanded;
            if !work.has_activity {
                work.has_activity = true;
                self.list.remeasure_items(work.first..work.first + 1);
            }
        }
        if !msg.hidden {
            self.list.splice(msg.first..msg.first, msg.rows());
        }
        self.messages.push(msg);
        i
    }
}

#[cfg(test)]
mod work_tests {
    use super::*;

    #[test]
    fn provisional_dots_do_not_create_answer_rows_or_lose_real_punctuation() {
        let mut t = Timeline::new();
        for (key, text) in [("noise", "."), ("path", "\n."), ("another", "… ...")] {
            t.text(Kind::Assistant, key.into(), text, true);
        }
        assert!(t.is_empty());
        t.text(Kind::Tool, "tool".into(), "Lendo", false);
        t.text(Kind::Assistant, "path".into(), "gitignore", true);
        t.text(Kind::Assistant, "path".into(), ".", true);
        assert_eq!(t.list.item_count(), 2);
        assert_eq!(t.row(0).2.part(0).as_str(), "\n.gitignore.");
        assert_eq!(t.row(1).2.kind, Kind::Tool);
        t.text(Kind::Assistant, "path".into(), "...", false);
        assert_eq!(t.list.item_count(), 1);
        assert_eq!(t.row(0).2.kind, Kind::Tool);
        t.mark_final_answer("noise");
        assert_eq!(t.list.item_count(), 2);
        let id = t.row(0).0;
        assert_eq!(t.copy_message(id).as_deref(), Some("."));
    }

    #[test]
    fn copy_keeps_only_the_selected_turn_message_across_virtual_blocks() {
        let mut t = Timeline::new();
        let answer = "```rust\nlet custo = \"€\";\n```\n".repeat(180);
        t.text(Kind::User, String::new(), "Meu prompt", false);
        t.start_work();
        t.text(Kind::Assistant, "comment".into(), "Vou verificar.", true);
        t.text(Kind::Thought, "final".into(), "Atividade interna", true);
        t.text(Kind::Assistant, "final".into(), &answer, true);
        t.text(Kind::Usage, String::new(), "42 tokens", false);
        assert_eq!(t.copy_message(0).as_deref(), Some("Meu prompt"));
        assert!((1..=5).all(|i| t.copy_message(i).is_none()));
        t.mark_final_answer("final");
        assert_eq!(t.copy_message(4).as_deref(), Some(answer.as_str()));
        assert!(
            [1, 2, 3, 5]
                .into_iter()
                .all(|i| t.copy_message(i).is_none())
        );
        t.new_turn();
        t.start_work();
        t.text(Kind::Assistant, "comment".into(), "Outra etapa", false);
        t.mark_final_answer("final");
        assert!(t.copy_message(7).is_none());
        assert_eq!(t.copy_message(4).as_deref(), Some(answer.as_str()));
    }

    fn state(t: &mut Timeline, row: usize) -> (bool, bool) {
        let message = t.row(row).2;
        (message.expanded, message.is_live())
    }

    #[test]
    fn four_reasoning_phases_disclose_only_current_work_and_respect_history_inspection() {
        let mut t = Timeline::new();
        t.text(Kind::Thought, "one".into(), "First", true);
        assert_eq!(state(&mut t, 0), (true, true));
        t.text(Kind::Thought, "two".into(), "Second", true);
        assert_eq!(state(&mut t, 0), (false, false));
        assert_eq!(state(&mut t, 1), (true, true));

        // Inspect an older thought as its final snapshot arrives out of order.
        t.toggle(0);
        t.text(Kind::Thought, "one".into(), "Final first", false);
        t.end_thought("one");
        t.text(Kind::Thought, "one".into(), "!", true);
        assert_eq!(t.row(0).2.part(0).as_str(), "Final first!");
        assert_eq!(state(&mut t, 0), (true, false));
        assert_eq!(state(&mut t, 1), (true, true));

        t.text(Kind::Tool, "tool".into(), "Reading", false);
        assert_eq!(state(&mut t, 1), (false, false));
        t.text(Kind::Thought, "three".into(), "Third", true);
        assert_eq!(state(&mut t, 3), (true, true));
        t.text(Kind::Assistant, "answer".into(), "Found it", true);
        assert_eq!(state(&mut t, 3), (false, false));
        t.text(Kind::Thought, "four".into(), "Fourth", true);

        // A final-only snapshot is inspectable but never a fifth live phase.
        t.text(Kind::Thought, "historical".into(), "Earlier", false);
        t.end_thought("historical");
        assert_eq!(state(&mut t, 5), (true, true));
        assert_eq!(state(&mut t, 6), (false, false));
        t.end_thought("four");
        assert_eq!(state(&mut t, 5), (false, false));
        assert_eq!(state(&mut t, 0), (true, false));
    }

    #[test]
    fn background_events_leave_the_entire_current_thought_open_until_the_answer() {
        let mut t = Timeline::new();
        t.text(Kind::Thought, "first".into(), "First paragraph.", true);
        t.text(Kind::Tool, "read".into(), "Reading", false);
        t.text(Kind::Tool, "edit".into(), "Editing", false);
        assert_eq!(state(&mut t, 0), (false, false));
        t.text(Kind::Thought, "next".into(), "Second paragraph: ", true);
        let thought = 3;
        let fragment = "checking a detail; ".repeat(40);
        for i in 0..8 {
            t.text(Kind::Thought, "next".into(), &fragment, true);
            match i {
                0 => t.text(Kind::Info, "plan".into(), "Plano", false),
                1 => t.text(Kind::Error, "notice".into(), "Error notice", false),
                2 => t.text(Kind::Info, "process:stderr".into(), "Diagnostic\n", true),
                3 => t.text(Kind::Tool, "read".into(), "Completed", false),
                4 => t.text(Kind::Tool, "edit".into(), "Completed", false),
                5 => t.code("result".into(), None, "+final", false, true),
                _ => {}
            }
            assert_eq!(state(&mut t, thought), (true, true));
        }
        let expected = format!("Second paragraph: {}", fragment.repeat(8));
        assert_eq!(t.copy(thought), expected);
        t.text(Kind::Assistant, "answer".into(), "Answer", true);
        assert_eq!(state(&mut t, thought), (false, false));
        assert_eq!(t.copy(thought), expected);
        assert_eq!(t.copy(0), "First paragraph.");
    }

    #[test]
    fn permission_boundary_and_turn_completion_settle_live_rows_but_keep_contents() {
        let mut t = Timeline::new();
        t.start_work();
        t.text(Kind::Thought, "reason".into(), "Ask before writing", true);
        t.finish_thought();
        assert_eq!(state(&mut t, 1), (false, false));
        t.code(
            "write".into(),
            Some("src/a.rs".into()),
            "+new",
            false,
            false,
        );
        t.text(Kind::Thought, "more".into(), "Next", true);
        t.update_work(12, true);
        assert_eq!(t.list.item_count(), 1);
        t.toggle(0);
        assert_eq!(state(&mut t, 2), (false, false));
        assert_eq!(state(&mut t, 3), (false, false));
        t.toggle(2);
        assert_eq!(t.row(2).2.part(0).as_str(), "+new");
        assert_eq!(t.row(0).2.part(0).as_str(), "Trabalhou por 12s");
    }

    #[test]
    fn parallel_writes_complete_independently_and_late_snapshots_do_not_reopen_them() {
        let mut t = Timeline::new();
        t.text(Kind::Thought, "plan".into(), "Writing", true);
        t.code("a".into(), Some("a.rs".into()), "-old\n+", false, false);
        t.code("b".into(), None, "+second", false, false);
        assert_eq!(state(&mut t, 0), (false, false));
        assert_eq!(state(&mut t, 1), (true, true));
        assert_eq!(state(&mut t, 2), (true, true));
        t.code("a".into(), None, "café", true, false);
        t.code("a".into(), None, "", true, true);
        assert_eq!(t.row(1).2.code_path.as_ref().unwrap().as_str(), "a.rs");
        assert_eq!(t.row(1).2.part(0).as_str(), "-old\n+café");
        assert_eq!(state(&mut t, 1), (false, false));
        assert_eq!(state(&mut t, 2), (true, true));
        t.code("a".into(), Some("new.rs".into()), "+final", false, false);
        assert_eq!(state(&mut t, 1), (false, false));
        t.toggle(1);
        assert_eq!(t.row(1).2.code_path.as_ref().unwrap().as_str(), "new.rs");
        assert_eq!(t.row(1).2.part(0).as_str(), "+final");
        t.code("b".into(), None, " line", true, true);
        assert_eq!(t.row(2).2.part(0).as_str(), "+second line");
        assert_eq!(state(&mut t, 2), (false, false));
    }

    #[test]
    fn cancelling_freezes_disclosure_until_the_next_turn_without_dropping_final_bytes() {
        let mut t = Timeline::new();
        t.code("a".into(), None, "+one", true, false);
        t.code("b".into(), None, "-two", true, false);
        t.text(Kind::Thought, "reason".into(), "Thinking", true);
        t.finish_activity();
        t.code("a".into(), None, "\n", true, false);
        t.text(Kind::Thought, "late".into(), "Before cancellation", true);
        t.code("late".into(), None, "+last", true, false);
        for row in 0..5 {
            assert_eq!(state(&mut t, row), (false, false));
        }
        assert_eq!(t.row(0).2.part(0).as_str(), "+one\n");
        t.new_turn();
        t.code("a".into(), None, "+independent", false, false);
        assert_eq!(state(&mut t, 5), (true, true));
        assert_eq!(t.row(5).2.part(0).as_str(), "+independent");
    }

    #[test]
    fn byte_cut_diff_rows_inherit_the_original_sign_and_keep_literal_text() {
        let mut t = Timeline::new();
        let patch = format!(
            "@@ -1 +1 @@\n-old\n+{}\n{}",
            "é".repeat(BLOCK_BYTES),
            " same\n".repeat(30)
        );
        t.code("a".into(), None, &patch, false, false);
        assert_eq!(t.copy(0), patch);
        for (row, sign) in [None, Some('+'), Some('+'), None].into_iter().enumerate() {
            let (_, part, msg) = t.row(row);
            assert_eq!(msg.code_continuation(part), sign);
            assert!(msg.part(part).len() <= BLOCK_BYTES);
        }
    }

    #[test]
    fn folding_work_preserves_the_readers_row_and_pixel_offset() {
        let mut t = Timeline::new();
        t.start_work();
        t.text(Kind::Thought, "thought".into(), "Checking", true);
        t.text(Kind::Tool, "tool".into(), "Reading", false);
        let answer = "a".repeat(BLOCK_BYTES + 1);
        t.text(Kind::Assistant, "answer".into(), &answer, true);
        t.code("result".into(), None, "+done", false, true);
        t.text(Kind::Info, "note".into(), "Result saved", false);

        let offset = |item_ix| gpui::ListOffset {
            item_ix,
            offset_in_item: px(9.),
        };
        let assert_anchor = |t: &mut Timeline, row, id, part| {
            let anchor = t.list.logical_scroll_top();
            assert_eq!(anchor, offset(row));
            let (message, block, _) = t.row(anchor.item_ix);
            assert_eq!((message, block), (id, part));
        };

        // Seed real list height hints: replacing a surviving row would discard its height.
        t.list = t.list.clone().with_uniform_item_height(px(30.));
        t.list.scroll_to(offset(4)); // Second block of the answer.
        t.update_work(3, true);
        assert_anchor(&mut t, 2, 3, 1);
        assert_eq!(t.list.scroll_px_offset_for_scrollbar().y, -px(69.));

        t.new_turn();
        t.text(Kind::User, String::new(), &answer, false);
        t.start_work();
        t.list = t.list.clone().with_uniform_item_height(px(30.));
        for (collapsed, expanded, id, part) in [(2, 4, 3, 1), (3, 6, 5, 0), (5, 8, 6, 1)] {
            t.list.scroll_to(offset(collapsed));
            let pixel_offset = t.list.scroll_px_offset_for_scrollbar();
            t.toggle(0);
            assert_anchor(&mut t, expanded, id, part);
            // Reinserted activity has not been laid out yet; only retained rows
            // contribute to the physical scroll distance, just as before expansion.
            assert_eq!(t.list.scroll_px_offset_for_scrollbar(), pixel_offset);
            t.toggle(0);
            assert_anchor(&mut t, collapsed, id, part);
            assert_eq!(t.list.scroll_px_offset_for_scrollbar(), pixel_offset);
        }
    }

    #[test]
    fn folding_one_turn_keeps_interleaved_answers_and_other_turns_visible() {
        let mut t = Timeline::new();
        t.start_work();
        t.text(Kind::Thought, "thought".into(), "Primeira", true);
        t.text(Kind::Assistant, "answer".into(), "A", true);
        t.toggle(0);
        t.text(Kind::Thought, "thought".into(), "\n**Última** etapa", true);
        t.text(Kind::Tool, "tool".into(), "read", false);
        t.text(Kind::Assistant, "answer".into(), "B", true);
        assert_eq!(t.list.item_count(), 2);
        assert_eq!(t.row(1).2.part(0).as_str(), "AB");
        t.update_work(140, true);
        t.new_turn();
        t.text(Kind::User, String::new(), "Mais", false);
        t.start_work();
        t.update_work(3662, false);
        t.toggle(0);
        assert_eq!(t.row(1).2.preview(), "Última etapa");
        assert_eq!(t.row(3).2.kind, Kind::Tool);
        assert_eq!(t.row(4).2.kind, Kind::User);
        assert_eq!(t.row(5).2.part(0).as_str(), "Trabalhando há 1h 01m 02s");
        t.toggle(0);
        assert_eq!(t.row(0).2.part(0).as_str(), "Trabalhou por 2m 20s");
        assert_eq!(t.row(3).2.kind, Kind::Work);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn ten_thousand_deltas_keep_two_messages_and_bound_visible_fragments() {
        let mut t = Timeline::new();
        let start = Instant::now();
        for i in 0..10_000 {
            t.text(Kind::Assistant, "stream".into(), "á\n", true);
            if i % 100 == 0 {
                t.text(Kind::Tool, "stream".into(), "ok\n", true);
            }
        }
        eprintln!(
            "10.000 deltas + 100 atualizações de ferramenta: {:?}",
            start.elapsed()
        );

        assert_eq!(t.messages.len(), 2);
        assert_eq!(t.copy(0), "á\n".repeat(10_000));
        assert_eq!(t.copy(1), "ok\n".repeat(100));
        let parts = 10_000_usize.div_ceil(BLOCK_LINES);
        assert_eq!(t.list.item_count(), parts + 1);
        assert_eq!(t.row(parts).2.kind, Kind::Tool);
        for block in &t.messages[0].body.blocks {
            assert!(block.visible.len() <= BLOCK_BYTES);
            assert!(block.visible.lines().count() <= BLOCK_LINES);
        }
        t.toggle(1);
        assert_eq!(t.list.item_count(), parts + 100_usize.div_ceil(BLOCK_LINES));
        t.toggle(1);
        assert_eq!(t.list.item_count(), parts + 1);
    }

    #[test]
    fn unicode_and_newlines_survive_block_boundaries_and_delta_splits() {
        let text = format!("{}{}{}", "á🙂".repeat(1300), "\r\n".repeat(57), "fim");
        let mut body = Body::default();
        for c in text.chars() {
            body.push(c.encode_utf8(&mut [0; 4]));
        }
        assert_eq!(body.copy(), text);
        assert!(body.blocks.iter().all(|b| b.visible.len() <= BLOCK_BYTES));
    }

    #[test]
    fn fences_cross_virtual_rows_without_formatting_code_as_prose() {
        let mut t = Timeline::new();
        let prefix = format!("````rust\r\n{}", "é🙂\n".repeat(BLOCK_LINES - 1));
        let suffix = "```\n## literal\n````\n## Résumé";
        t.text(Kind::Assistant, "answer".into(), &prefix, false);
        t.text(Kind::Assistant, "answer".into(), suffix, true);
        // Read the tail first, as happens on a jump to the end of an unread answer.
        let tail = t.messages[0].passages(1);
        assert!(matches!(tail, [code, heading]
            if code.face == Face::Code && code.text.as_str() == "```\n## literal"
            && heading.face == Face::Heading && heading.text.as_str() == "Résumé"));
        assert_eq!(t.copy(0), prefix + suffix);

        t.text(
            Kind::Assistant,
            "answer".into(),
            "**Outra resposta**",
            false,
        );
        assert!(matches!(t.messages[0].passages(0), [h]
            if h.face == Face::Heading && h.text.as_str() == "Outra resposta"));
    }

    #[test]
    fn inline_markup_preserves_unicode_and_copy_source() {
        let raw = "Use **ação** e `a*b`. Sem par: **fim";
        let mut t = Timeline::new();
        t.text(Kind::Assistant, String::new(), raw, false);
        let p = &t.messages[0].passages(0)[0];
        assert_eq!(p.text.as_str(), "Use ação e a*b. Sem par: **fim");
        assert_eq!(&p.text[p.spans[0].0.clone()], "ação");
        assert_eq!(&p.text[p.spans[1].0.clone()], "a*b");
        assert_eq!(t.copy(0), raw);
    }

    #[test]
    fn byte_cut_does_not_turn_a_literal_suffix_into_a_fence() {
        let mut t = Timeline::new();
        let text = format!("{}~~~\n# Título", "é".repeat(BLOCK_BYTES / 2));
        t.text(Kind::Assistant, String::new(), &text, false);
        assert!(matches!(t.messages[0].passages(1), [literal, heading]
            if literal.face == Face::Prose && literal.text.as_str() == "~~~"
            && heading.face == Face::Heading && heading.text.as_str() == "Título"));
        assert_eq!(t.copy(0), text);
    }

    #[test]
    fn expanding_and_replacing_an_earlier_result_preserves_later_rows() {
        let mut t = Timeline::new();
        t.text(Kind::Tool, "a".into(), &"feito\n".repeat(80), false);
        t.text(Kind::Assistant, "a".into(), "resposta", false);
        assert_eq!(t.list.item_count(), 2);
        t.toggle(0);
        assert_eq!(t.row(4).2.kind, Kind::Assistant);
        t.text(Kind::Tool, "a".into(), "pronto", false);
        assert_eq!(t.row(1).2.kind, Kind::Assistant);
        t.new_turn();
        t.text(Kind::Assistant, "a".into(), "nova resposta", true);
        assert_eq!(t.copy(1), "resposta");
        assert_eq!(t.copy(2), "nova resposta");
    }

    #[test]
    fn tool_output_stops_at_the_display_limit_until_replaced() {
        let mut t = Timeline::new();
        // 301-byte lines put the cut inside a three-byte character.
        let line = format!("{}\n", "€".repeat(100));
        for _ in 0..OUTPUT_BYTES.div_ceil(line.len()) + 10 {
            t.text(Kind::Info, "process:stderr".into(), &line, true);
        }
        let shown = t.copy(0);
        let head = &shown[..shown.len() - CLIPPED.len() - 1];
        assert!(shown.ends_with(&format!("\n{CLIPPED}")));
        assert!(OUTPUT_BYTES - head.len() < "€".len());
        assert!(line.repeat(OUTPUT_BYTES / line.len() + 1).starts_with(head));
        let rows = t.list.item_count();
        t.text(Kind::Info, "process:stderr".into(), "mais", true);
        assert_eq!((t.copy(0), t.list.item_count()), (shown, rows));

        t.text(Kind::Info, "process:stderr".into(), "novo", false);
        assert_eq!(t.copy(0), "novo");
        let answer = "a".repeat(OUTPUT_BYTES + 1);
        t.text(Kind::Assistant, "r".into(), &answer, false);
        assert_eq!(t.copy(1), answer);
    }
}
