use super::{ChatView, mention_files::ProjectFiles};
use crate::{chat::ChatCommand, theme::palette};
use gpui::{prelude::*, *};
use gpui_kit::component::{
    input::{Enter, Escape, IndentInline, InlineToken, InlineTokenContext, InlineTokenSpan, InputToken, MoveDown, MoveUp, Rope},
    scroll::ScrollableElement,
    tooltip::Tooltip,
};
use std::{collections::HashSet, ops::Range, sync::Arc, time::{Duration, Instant}};

const FILE_LIMIT: usize = 48;
const FILE_CACHE_AGE: Duration = Duration::from_secs(15);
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
        Some(b'@') => palette().git_renamed,
        Some(b'/' | b'$') => palette().git_modified,
        _ => return token, // Image attachments retain their native appearance.
    };
    token.text_color(rgb(tint)).font_weight(FontWeight::MEDIUM).px_0().border_0()
        .when(!context.is_selected(), |t| t.bg(transparent_black()))
}

struct FileSnapshot {
    index: Arc<ProjectFiles>,
    refreshed: Instant,
}

struct FileQuery {
    index: Arc<ProjectFiles>,
    query: String,
    revision: u64,
}

impl FileQuery {
    fn run(self) -> (u64, Vec<Entry>) {
        let rows = self.index.search(&self.query, FILE_LIMIT).into_iter().map(|path| {
            let title: SharedString = path.into();
            Entry { value: title.clone(), title, detail: "".into() }
        }).collect();
        (self.revision, rows)
    }
}

pub(super) struct Completion {
    commands: Vec<Entry>,
    files: Option<FileSnapshot>,
    scan: Option<Task<()>>,
    refresh: Option<Task<()>>,
    rank: Option<Task<()>>,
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
            files: None, scan: None, refresh: None, rank: None, caret: None, target: None, dismissed: false,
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

    pub(super) fn reset_target(&mut self) {
        self.set_target(None);
    }

    fn set_target(&mut self, target: Option<Target>) -> bool {
        if self.target == target { return false; }
        let same_token = self.target.as_ref().zip(target.as_ref())
            .is_some_and(|(a, b)| a.source == b.source && a.range.start == b.range.start);
        self.dismissed &= same_token;
        self.target = target;
        if self.source() != Some(Source::Files) { self.refresh = None; }
        self.fill(false);
        true
    }

    fn refresh_in(&self, now: Instant) -> Duration {
        self.files.as_ref().map_or(Duration::ZERO, |files| {
            FILE_CACHE_AGE.saturating_sub(now.saturating_duration_since(files.refreshed))
        })
    }

    fn install_files(&mut self, index: ProjectFiles, now: Instant) -> Option<FileSnapshot> {
        if self.source() == Some(Source::Files) { self.revision += 1; }
        self.files.replace(FileSnapshot { index: Arc::new(index), refreshed: now })
    }

    fn file_query(&self) -> Option<FileQuery> {
        let target = self.target.as_ref().filter(|t| !self.dismissed && t.source == Source::Files)?;
        Some(FileQuery {
            index: self.files.as_ref()?.index.clone(),
            query: target.query.clone(),
            revision: self.revision,
        })
    }

    fn publish_matches(&mut self, revision: u64, rows: Vec<Entry>) -> bool {
        if self.revision != revision || self.source() != Some(Source::Files) { return false; }
        let previous = self.rows.get(self.selected).map(|r| r.value.clone());
        self.rows = rows;
        self.revision += 1;
        self.select_previous(previous);
        true
    }

    fn fill(&mut self, keep_selection: bool) {
        let previous = keep_selection.then(|| self.rows.get(self.selected)).flatten().map(|r| r.value.clone());
        self.revision += 1;
        self.rows.clear();
        if let Some(t) = self.target.as_ref().filter(|t| !self.dismissed && t.source == Source::Commands) {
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
        self.select_previous(previous);
    }

    fn select_previous(&mut self, previous: Option<SharedString>) {
        self.selected = previous.and_then(|v| self.rows.iter().position(|r| r.value == v)).unwrap_or(0);
        self.scroll.scroll_to_item(self.selected, ScrollStrategy::Nearest);
    }
}

impl ChatView {
    pub(super) fn sync_completion(&mut self, force: bool, w: &mut Window, cx: &mut Context<Self>) {
        let editor = self.composer.read(cx);
        let selection = editor.selected_range();
        let caret = (self.live && !self.draft_locked() && self.composer.focus_handle(cx).is_focused(w)
            && selection.is_empty() && !editor.is_composing()).then_some(selection.start);
        if !force && caret == self.completion.caret { return; }
        self.completion.caret = caret;
        let target = caret.and_then(|p| Target::at(editor.text(), p, editor.tokens()));
        if !self.completion.set_target(target) { return; }
        if self.completion.source() == Some(Source::Files) {
            self.refresh_file_cache(cx);
            self.rank_files(cx);
        }
        cx.notify();
    }

    fn refresh_file_cache(&mut self, cx: &mut Context<Self>) {
        if self.completion.scan.is_some() || self.completion.refresh.is_some() { return; }
        let delay = self.completion.refresh_in(Instant::now());
        if !delay.is_zero() {
            let timer = cx.background_executor().timer(delay);
            self.completion.refresh = Some(cx.spawn(async move |this, cx| {
                timer.await;
                let _ = this.update(cx, |v, cx| {
                    v.completion.refresh = None;
                    if v.live && v.completion.source() == Some(Source::Files) {
                        v.refresh_file_cache(cx);
                    }
                });
            }));
            return;
        }
        let cwd = self.session.cwd.clone();
        let scan = cx.background_executor().spawn(async move {
            ProjectFiles::scan(&cwd)
        });
        self.completion.scan = Some(cx.spawn(async move |this, cx| {
            let files = scan.await;
            let _ = this.update(cx, |v, cx| {
                v.completion.scan = None;
                let old = v.completion.install_files(files, Instant::now());
                // The last reference may own 100k paths: release it off the UI thread too.
                if let Some(old) = old {
                    cx.background_executor().spawn(async move { drop(old) }).detach();
                }
                if v.live && v.completion.source() == Some(Source::Files) {
                    v.rank_files(cx);
                    v.refresh_file_cache(cx);
                    cx.notify();
                }
            });
        }));
    }

    fn rank_files(&mut self, cx: &mut Context<Self>) {
        if self.completion.rank.is_some() { return; }
        let Some(query) = self.completion.file_query() else { return; };
        let rank = cx.background_executor().spawn(async move { query.run() });
        self.completion.rank = Some(cx.spawn(async move |this, cx| {
            let (revision, rows) = rank.await;
            let _ = this.update(cx, |v, cx| {
                v.completion.rank = None;
                if !v.live { return; }
                if v.completion.publish_matches(revision, rows) {
                    cx.notify();
                } else {
                    // Coalesce intermediate keystrokes: rank only the newest target/snapshot.
                    v.rank_files(cx);
                }
            });
        }));
    }

    fn dismiss_completion(&mut self, cx: &mut Context<Self>) {
        self.completion.dismissed = true;
        self.completion.refresh = None;
        self.completion.fill(false);
        cx.notify();
    }

    fn accept_completion(&mut self, ix: usize, revision: u64, w: &mut Window, cx: &mut Context<Self>) {
        if self.draft_locked() { return; }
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
        if !self.live || self.draft_locked() || !self.composer.focus_handle(cx).is_focused(w) { return None; }
        let (title, empty) = match self.completion.source()? {
            Source::Commands => ("Comandos e skills", "Nenhum comando encontrado"),
            Source::Files if self.completion.scan.is_some() || self.completion.rank.is_some() => ("Arquivos do projeto", "Buscando arquivos…"),
            Source::Files => ("Arquivos do projeto", "Nenhum arquivo encontrado"),
        };
        let count = self.completion.rows.len();
        let height = px(count.min(6) as f32 * ROW_HEIGHT).min(w.viewport_size().height * 0.32);
        Some(div().id("composer-completions").role(Role::Group).aria_label(title)
            .flex().flex_col().w_full().min_w_0().border_b_1().border_color(rgb(palette().line)).pb(px(5.))
            .child(div().flex().justify_between().items_center().px(px(6.)).py(px(3.))
                .text_size(px(11.)).text_color(rgb(palette().muted)).child(title)
                .child(div().text_color(rgb(palette().faint)).child("↑ ↓ navegar · Tab inserir · Esc fechar")))
            .when(count == 0, |d| d.child(div().px(px(6.)).py(px(4.)).text_size(px(12.)).text_color(rgb(palette().muted)).child(empty)))
            .when(count > 0, |d| d.child(div().relative().w_full().h(height)
                .child(uniform_list("composer-matches", count,
                    cx.processor(|v, range: Range<usize>, _, cx| range.filter_map(|ix| v.completion_row(ix, cx)).collect()))
                    .size_full().track_scroll(&self.completion.scroll))
                .vertical_scrollbar(&self.completion.scroll))))
    }

    fn completion_row(&self, ix: usize, cx: &Context<Self>) -> Option<Stateful<Div>> {
        let row = self.completion.rows.get(ix)?;
        let selected = ix == self.completion.selected;
        let revision = self.completion.revision;
        Some(div().id(("composer-match", ix)).role(Role::Button).aria_label(row.title.clone()).aria_selected(selected)
            .h(px(ROW_HEIGHT)).w_full().min_w_0().flex().items_center().gap(px(8.)).px(px(7.)).rounded(px(5.))
            .cursor_pointer().when(selected, |d| d.bg(rgb(palette().selected))).hover(|d| d.bg(rgb(palette().selected)))
            .child(div().flex_shrink_0().max_w_full().truncate().text_size(px(13.)).text_color(rgb(if selected { palette().accent } else { palette().text })).child(row.title.clone()))
            .when(!row.detail.is_empty(), |d| d.child(div().flex_1().min_w_0().truncate().text_size(px(12.)).text_color(rgb(palette().muted)).child(row.detail.clone())))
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
    use super::{Completion, FILE_CACHE_AGE, Instant, ProjectFiles, Rope, Target, mention};
    use std::fs;
    use tempfile::tempdir;

    #[test]
    fn moving_between_mentions_reuses_files_and_rejects_outdated_rankings() {
        let root = tempdir().unwrap();
        for name in ["alpha.rs", "beta.rs"] { fs::write(root.path().join(name), "").unwrap(); }
        let mut c = Completion::new();
        let now = Instant::now();
        let text = "use @alpha then @beta";
        let rope = Rope::from(text);
        let caret_at = |offset| Target::at(&rope, offset, &[]);
        c.set_target(caret_at(text.find(" then").unwrap()));
        c.install_files(ProjectFiles::scan(root.path()), now);
        let (alpha_revision, alpha) = c.file_query().unwrap().run();
        assert_eq!(alpha[0].value, "alpha.rs");

        c.set_target(caret_at(text.find("then").unwrap() + 1));
        assert!(c.file_query().is_none());
        c.set_target(caret_at(text.find("@beta").unwrap() + 1));
        assert!(!c.refresh_in(now).is_zero());
        let (prefix_revision, prefix) = c.file_query().unwrap().run();
        c.set_target(caret_at(text.len()));
        assert!(!c.publish_matches(alpha_revision, alpha));
        assert!(!c.publish_matches(prefix_revision, prefix));
        let (revision, beta) = c.file_query().unwrap().run();
        assert!(c.publish_matches(revision, beta));
        assert!(c.rows.iter().map(|r| r.value.as_ref()).eq(["beta.rs"]));
    }

    #[test]
    fn expired_snapshot_stays_usable_until_refresh_replaces_matches_and_preserves_selection() {
        let root = tempdir().unwrap();
        for name in ["beta.rs", "beta.txt"] { fs::write(root.path().join(name), "").unwrap(); }
        let now = Instant::now();
        let mut c = Completion::new();
        c.set_target(Target::at(&Rope::from("@beta"), 5, &[]));
        c.install_files(ProjectFiles::scan(root.path()), now);
        let (revision, rows) = c.file_query().unwrap().run();
        assert!(c.publish_matches(revision, rows));

        fs::remove_file(root.path().join("beta.txt")).unwrap();
        fs::write(root.path().join("beta"), "").unwrap();
        assert!(c.refresh_in(now + FILE_CACHE_AGE).is_zero());
        let (stale_revision, stale) = c.file_query().unwrap().run();
        assert!(stale.iter().map(|r| r.value.as_ref()).eq(["beta.rs", "beta.txt"]));
        c.install_files(ProjectFiles::scan(root.path()), now + FILE_CACHE_AGE);
        assert!(!c.publish_matches(stale_revision, stale));
        assert_eq!(c.rows[c.selected].value, "beta.rs");
        let (revision, rows) = c.file_query().unwrap().run();
        assert!(c.publish_matches(revision, rows));
        assert!(c.rows.iter().map(|r| r.value.as_ref()).eq(["beta", "beta.rs"]));
        assert_eq!(c.rows[c.selected].value, "beta.rs");
    }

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
