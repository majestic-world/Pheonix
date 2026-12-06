use super::{ChatView, mention_files::ProjectFiles};
use crate::{chat::ChatCommand, theme::{ACCENT, FAINT, GIT_MODIFIED, GIT_RENAMED, LINE, MUTED, SELECTED, TEXT}};
use gpui::{prelude::*, *};
use gpui_kit::component::{
    input::{Enter, Escape, IndentInline, InlineToken, InlineTokenContext, InlineTokenSpan, InputToken, MoveDown, MoveUp, Rope},
    tooltip::Tooltip,
};
use std::{collections::HashSet, ops::Range};

const FILE_LIMIT: usize = 48;
const ROW_HEIGHT: f32 = 29.;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Source { Commands, Files }

#[derive(Debug, PartialEq, Eq)]
struct Target {
    source: Source,
    range: Range<usize>,
    query: String,
}

impl Target {
    fn at(text: &Rope, caret: usize, tokens: &[InlineTokenSpan]) -> Option<Self> {
        let mut left = text.char_indices_at(caret);
        let mut first = None;
        while let Some((offset, ch)) = left.prev() {
            if ch.is_whitespace() { break; }
            first = Some((offset, ch));
        }
        let (start, prefix) = first?;
        let source = match prefix {
            '/' => Source::Commands,
            '@' => Source::Files,
            _ => return None,
        };
        // Never interpret an already quoted mention, an absolute path or an email as a command.
        let word = |c: char| match source {
            Source::Commands => c.is_alphanumeric() || matches!(c, '-' | '_' | ':' | '.'),
            Source::Files => !c.is_whitespace() && !matches!(c, '"' | ',' | ';' | ')' | ']' | '}'),
        };
        let query = text.slice(start + 1..caret);
        if !query.chars().all(word) { return None; }
        let next_token = tokens.partition_point(|t| t.range().end <= start);
        let limit = tokens.get(next_token).map_or(text.len(), |t| t.range().start);
        if limit < caret { return None; }
        let mut end = caret;
        for ch in text.chars_at(caret) {
            if end >= limit || !word(ch) { break; }
            end += ch.len_utf8();
        }
        // The caret can be in the middle of a Unix/Windows path: don't offer a partial slash command.
        if source == Source::Commands && matches!(text.chars_at(end).next(), Some('/' | '\\')) {
            return None;
        }
        Some(Self { source, range: start..end, query: query.to_string() })
    }
}

#[derive(Clone)]
struct Entry {
    title: SharedString,
    detail: SharedString,
    value: SharedString,
}

impl Entry {
    fn command(name: &str, detail: impl Into<SharedString>, value: impl Into<SharedString>) -> Self {
        Self { title: format!("/{name}").into(), detail: detail.into(), value: value.into() }
    }
}

fn mention(path: &str) -> String {
    if !path.chars().any(|c| c.is_whitespace() || matches!(c, '"' | '\\' | ',' | ';' | ')' | ']' | '}')) {
        return format!("@{path}");
    }
    let mut result = String::with_capacity(path.len() + 3);
    result.push_str("@\"");
    for c in path.chars() {
        if matches!(c, '\\' | '"') { result.push('\\'); }
        result.push(c);
    }
    result.push('"');
    result
}

pub(super) fn draft_token(context: &InlineTokenContext, _: &mut Window, _: &mut App) -> InputToken {
    let token = InputToken::new(context);
    let tint = match context.token().id().as_bytes().first() {
        Some(b'@') => GIT_RENAMED,
        Some(b'/' | b'$') => GIT_MODIFIED,
        _ => return token, // Image attachments retain their native appearance.
    };
    token.text_color(rgb(tint)).font_weight(FontWeight::MEDIUM).px_0().border_0()
        .when(!context.is_selected(), |t| t.bg(transparent_black()))
}

pub(super) struct Completion {
    commands: Vec<Entry>,
    files: Option<ProjectFiles>,
    scan: Option<Task<()>>,
    rescan: bool,
    caret: Option<usize>,
    target: Option<Target>,
    dismissed: bool,
    rows: Vec<Entry>,
    selected: usize,
    revision: u64,
    scroll: UniformListScrollHandle,
}

impl Completion {
    pub(super) fn new() -> Self {
        Self {
            commands: vec![
                Entry::command("config", "Abrir configurações da conversa", "/config"),
                Entry::command("skills", "Listar comandos e skills disponíveis", "/skills"),
            ],
            files: None, scan: None, rescan: false, caret: None, target: None, dismissed: false,
            rows: Vec::new(), selected: 0, revision: 0, scroll: UniformListScrollHandle::new(),
        }
    }

    pub(super) fn set_commands(&mut self, commands: Vec<ChatCommand>) {
        self.commands.truncate(2);
        let mut seen: HashSet<SharedString> = self.commands.iter().map(|entry| entry.value.clone()).collect();
        for cmd in commands {
            let invocation: SharedString = cmd.invocation.into();
            if seen.insert(invocation.clone()) {
                self.commands.push(Entry::command(&cmd.name, cmd.description, invocation));
            }
        }
        if self.source() == Some(Source::Commands) { self.fill(true); }
    }

    fn source(&self) -> Option<Source> {
        self.target.as_ref().filter(|_| !self.dismissed).map(|t| t.source)
    }

    fn fill(&mut self, keep_selection: bool) {
        let previous = keep_selection.then(|| self.rows.get(self.selected)).flatten().map(|r| r.value.clone());
        self.revision += 1;
        self.rows.clear();
        if let Some(t) = self.target.as_ref().filter(|_| !self.dismissed) {
            match t.source {
                Source::Commands => {
                    // Exact names first; a longer prefix match must never hijack a typed command.
                    let query = t.query.as_bytes();
                    let mut exact = None;
                    // /config and /skills are whole-message UI actions, not inline references.
                    let entries = if t.range.start == 0 { &self.commands[..] } else { &self.commands[2..] };
                    for row in entries {
                        let name = &row.title.as_bytes()[1..];
                        if name.eq_ignore_ascii_case(query) {
                            if exact.is_none() { exact = Some(self.rows.len()); }
                        } else if !query.is_empty() && !name.windows(query.len()).any(|w| w.eq_ignore_ascii_case(query)) {
                            continue;
                        }
                        self.rows.push(row.clone());
                    }
                    if let Some(ix) = exact { self.rows[..=ix].rotate_right(1); }
                }
                Source::Files => {
                    if let Some(index) = &self.files {
                        for path in index.search(&t.query, FILE_LIMIT) {
                            let title: SharedString = path.to_owned().into();
                            self.rows.push(Entry { value: title.clone(), title, detail: "".into() });
                        }
                    }
                }
            }
        }
        self.selected = previous.and_then(|v| self.rows.iter().position(|r| r.value == v)).unwrap_or(0);
        self.scroll.scroll_to_item(self.selected, ScrollStrategy::Nearest);
    }
}

impl ChatView {
    pub(super) fn show_command_picker(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.composer.update(cx, |s, cx| {
            s.set_value("/", w, cx);
            s.set_selected_range(1..1, cx);
        });
        self.has_draft = true;
        self.completion.target = None;
        self.focus(w, cx);
        self.sync_completion(true, w, cx);
        cx.notify();
    }

    pub(super) fn sync_completion(&mut self, force: bool, w: &mut Window, cx: &mut Context<Self>) {
        let editor = self.composer.read(cx);
        let selection = editor.selected_range();
        let caret = (self.live && self.composer.focus_handle(cx).is_focused(w)
            && selection.is_empty() && !editor.is_composing()).then_some(selection.start);
        if !force && caret == self.completion.caret { return; }
        self.completion.caret = caret;
        let target = caret.and_then(|p| Target::at(editor.text(), p, editor.tokens()));
        if self.completion.target == target { return; }
        let old = self.completion.source();
        let same_token = self.completion.target.as_ref().zip(target.as_ref())
            .is_some_and(|(a, b)| a.source == b.source && a.range.start == b.range.start);
        self.completion.dismissed &= same_token;
        self.completion.target = target;
        let new = self.completion.source();
        if new == Some(Source::Files) && (old != new || !same_token) {
            self.start_file_scan(cx);
        }
        if old.is_some() || new.is_some() {
            self.completion.fill(false);
            cx.notify();
        }
    }

    fn start_file_scan(&mut self, cx: &mut Context<Self>) {
        // Coalesce reopenings: never walk the same tree concurrently, and don't publish a
        // snapshot requested by an earlier picker after files may have changed on disk.
        if self.completion.scan.is_some() {
            self.completion.rescan = true;
            return;
        }
        self.completion.rescan = false;
        let cwd = self.session.cwd.clone();
        let previous = self.completion.files.take();
        let scan = cx.background_executor().spawn(async move {
            drop(previous);
            ProjectFiles::scan(&cwd)
        });
        self.completion.scan = Some(cx.spawn(async move |this, cx| {
            let files = scan.await;
            let _ = this.update(cx, |v, cx| {
                v.completion.scan = None;
                if v.completion.source() != Some(Source::Files) { return; }
                if v.completion.rescan {
                    v.start_file_scan(cx);
                } else {
                    v.completion.files = Some(files);
                    v.completion.fill(true);
                    cx.notify();
                }
            });
        }));
    }

    fn dismiss_completion(&mut self, cx: &mut Context<Self>) {
        self.completion.dismissed = true;
        self.completion.fill(false);
        cx.notify();
    }

    fn accept_completion(&mut self, ix: usize, revision: u64, w: &mut Window, cx: &mut Context<Self>) {
        self.sync_completion(true, w, cx);
        if self.completion.revision != revision || self.completion.dismissed { return; }
        let Some(t) = &self.completion.target else { return; };
        let Some(entry) = self.completion.rows.get(ix) else { return; };
        let (literal, label) = match t.source {
            Source::Files => {
                let literal = SharedString::from(mention(&entry.value));
                let label = if literal.starts_with("@\"") {
                    format!("@{}", entry.title).into()
                } else {
                    literal.clone()
                };
                (literal, label)
            }
            Source::Commands => {
                let label = entry.title.strip_prefix("/skill:").filter(|s| !s.is_empty())
                    .map_or_else(|| entry.title.clone(), |name| format!("/{name}").into());
                let literal = if t.range.start != 0 && self.session.agent == crate::chat::Agent::Omp
                    && let Some(name) = entry.value.strip_prefix("/skill:")
                {
                    format!("skill://{name}").into()
                } else {
                    entry.value.clone()
                };
                (literal, label)
            }
        };
        let end = t.range.start + literal.len();
        let id = if t.source == Source::Commands { entry.value.clone() } else { literal.clone() };
        let token = InlineToken::new(id, literal).with_label(label);
        let range = t.range.clone();
        self.composer.update(cx, |s, cx| {
            let whitespace = s.text().chars_at(range.end).next().filter(|c| c.is_whitespace());
            if s.replace_range_with_token(range, token, w, cx).is_ok() {
                if let Some(space) = whitespace {
                    s.set_selected_range(end + space.len_utf8()..end + space.len_utf8(), cx);
                } else {
                    s.replace_text_in_range(None, " ", w, cx);
                }
            }
        });
        self.focus(w, cx);
        self.sync_completion(true, w, cx);
    }

    pub(super) fn completion_keys(&self, cx: &Context<Self>) -> Div {
        div()
            .capture_action(cx.listener(|v, _: &MoveUp, w, cx| v.navigate_completion(false, w, cx)))
            .capture_action(cx.listener(|v, _: &MoveDown, w, cx| v.navigate_completion(true, w, cx)))
            .capture_action(cx.listener(|v, _: &IndentInline, w, cx| v.pick_selected(w, cx)))
            .capture_action(cx.listener(|v, e: &Enter, w, cx| {
                if !e.shift { v.pick_selected(w, cx); }
            }))
            .capture_action(cx.listener(|v, _: &Escape, w, cx| {
                v.sync_completion(false, w, cx);
                if v.completion.source().is_some() { v.dismiss_completion(cx); cx.stop_propagation(); }
            }))
    }

    fn navigate_completion(&mut self, down: bool, w: &mut Window, cx: &mut Context<Self>) {
        self.sync_completion(false, w, cx);
        if self.completion.source().is_none() { return; }
        cx.stop_propagation();
        let n = self.completion.rows.len();
        if n == 0 { return; }
        self.completion.selected = (self.completion.selected + if down { 1 } else { n - 1 }) % n;
        self.completion.scroll.scroll_to_item(self.completion.selected, ScrollStrategy::Nearest);
        cx.notify();
    }

    fn pick_selected(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.sync_completion(false, w, cx);
        if self.completion.source().is_some() {
            cx.stop_propagation(); // Loading or no matches is not an instruction to send the draft.
            self.accept_completion(self.completion.selected, self.completion.revision, w, cx);
        }
    }

    pub(super) fn completion_panel(&self, w: &Window, cx: &Context<Self>) -> Option<Stateful<Div>> {
        if !self.live || !self.composer.focus_handle(cx).is_focused(w) { return None; }
        let (title, empty) = match self.completion.source()? {
            Source::Commands => ("Comandos e skills", "Nenhum comando encontrado"),
            Source::Files if self.completion.scan.is_some() => ("Arquivos do projeto", "Buscando arquivos…"),
            Source::Files => ("Arquivos do projeto", "Nenhum arquivo encontrado"),
        };
        let count = self.completion.rows.len();
        let height = px(count.min(6) as f32 * ROW_HEIGHT).min(w.viewport_size().height * 0.32);
        Some(div().id("composer-completions").role(Role::Group).aria_label(title)
            .flex().flex_col().w_full().min_w_0().border_b_1().border_color(rgb(LINE)).pb(px(5.))
            .child(div().flex().justify_between().items_center().px(px(6.)).py(px(3.))
                .text_size(px(11.)).text_color(rgb(MUTED)).child(title)
                .child(div().text_color(rgb(FAINT)).child("↑ ↓ navegar · Tab inserir · Esc fechar")))
            .when(count == 0, |d| d.child(div().px(px(6.)).py(px(4.)).text_size(px(12.)).text_color(rgb(MUTED)).child(empty)))
            .when(count > 0, |d| d.child(uniform_list("composer-matches", count,
                cx.processor(|v, range: Range<usize>, _, cx| range.filter_map(|ix| v.completion_row(ix, cx)).collect()))
                .w_full().h(height).track_scroll(&self.completion.scroll))))
    }

    fn completion_row(&self, ix: usize, cx: &Context<Self>) -> Option<Stateful<Div>> {
        let row = self.completion.rows.get(ix)?;
        let selected = ix == self.completion.selected;
        let revision = self.completion.revision;
        Some(div().id(("composer-match", ix)).role(Role::Button).aria_label(row.title.clone()).aria_selected(selected)
            .h(px(ROW_HEIGHT)).w_full().min_w_0().flex().items_center().gap(px(8.)).px(px(7.)).rounded(px(5.))
            .cursor_pointer().when(selected, |d| d.bg(rgb(SELECTED))).hover(|d| d.bg(rgb(SELECTED)))
            .child(div().flex_shrink_0().max_w_full().truncate().text_size(px(13.)).text_color(rgb(if selected { ACCENT } else { TEXT })).child(row.title.clone()))
            .when(!row.detail.is_empty(), |d| d.child(div().flex_1().min_w_0().truncate().text_size(px(12.)).text_color(rgb(MUTED)).child(row.detail.clone())))
            .tooltip({
                let title = row.title.clone();
                move |w, cx| Tooltip::new(title.clone()).build(w, cx)
            })
            .on_mouse_down(MouseButton::Left, |_, w, _| w.prevent_default())
            .on_click(cx.listener(move |v, _, w, cx| v.accept_completion(ix, revision, w, cx))))
    }
}

#[cfg(test)]
mod tests {
    use super::{Rope, Target, mention};

    #[test]
    fn completes_only_the_active_token_at_the_caret() {
        let prompt = "📎 use @src/old.rs and @second";
        let caret = prompt.find("old").unwrap();
        let t = Target::at(&Rope::from(prompt), caret, &[]).unwrap();
        assert_eq!(t.query, "src/");
        assert_eq!(&prompt[t.range], "@src/old.rs");
        for prompt in ["olá, use a skill /", "primeira linha\n/revisar depois"] {
            let start = prompt.find('/').unwrap();
            let end = prompt[start..].find(' ').map_or(prompt.len(), |i| start + i);
            let target = Target::at(&Rope::from(prompt), start + 1, &[]).unwrap();
            assert_eq!(target.range, start..end);
            assert_eq!(target.query, "");
        }
        for (s, caret) in [("user@site", 9), ("src/@name", 9), ("src/help", 8), ("https://example", 15), ("/tmp/bin", 4), ("/help arg", 9)] {
            assert!(Target::at(&Rope::from(s), caret, &[]).is_none(), "{s}");
        }
    }

    #[test]
    fn chosen_paths_are_literal_unambiguous_mentions() {
        assert_eq!(mention("src/main.rs"), "@src/main.rs");
        assert_eq!(mention("design/one two.png"), "@\"design/one two.png\"");
        assert_eq!(mention("docs/a\"b"), "@\"docs/a\\\"b\"");
    }
}
