use crate::{
    Phoenix, Session, Size,
    browser::Browser,
    chat::process::Job,
    chat_view::ChatView,
    document::{Document, DocumentChanged},
    files::{Kind, kind},
    modal::confirm,
    panes::{Pane, Terminal},
    patch_view::PatchView,
    repository::{Change, Side, Snapshot},
};
use gpui::{prelude::*, *};
use std::{collections::HashMap, fs, io, path::{Path, PathBuf}, rc::Rc, sync::Arc};

pub(crate) struct Tab {
    pub id: u64,
    pub content: Content,
}

pub(crate) enum Content {
    Browser(BrowserTab),
    Terminal(Terminal),
    Chat {
        tool: &'static str,
        view: Entity<ChatView>,
        _closed: Subscription,
        _access: Subscription,
        _limits: Subscription,
    },
    File {
        path: PathBuf,
        title: SharedString,
        view: Entity<Document>,
    },
    Diff {
        root: PathBuf,
        path: String,
        side: Side,
        title: SharedString,
        view: Entity<PatchView>,
    },
}

/// The tab, not the currently rendered canvas or the project rail, owns the native session.
pub(crate) struct BrowserTab(pub(crate) Result<Rc<Browser>, BrowserFailure>);

pub(crate) struct BrowserFailure {
    pub(crate) message: String,
    url: Option<String>,
}

impl BrowserTab {
    fn open(id: u64, url: Option<String>, w: &mut Window, cx: &mut Context<Phoenix>) -> Self {
        Self(match Browser::open(id, w, cx) {
            Ok(browser) => {
                if let Some(url) = url { browser.restore_url(url); }
                Ok(browser)
            }
            Err(error) => Err(BrowserFailure {
                message: format!("Não foi possível iniciar o WebView2: {error}"), url,
            }),
        })
    }
}

impl Drop for BrowserTab {
    fn drop(&mut self) {
        if let Ok(browser) = &self.0 {
            browser.close();
        }
    }
}

/// Which tabs a tab's context menu closes.
#[derive(Clone, Copy)]
pub(crate) enum Closing {
    This,
    Others,
    Right,
    All,
}

#[derive(Default)]
pub(crate) struct ProjectTabs {
    pub items: Vec<Tab>,
    pub active: u64,
}

/// Resolve the containing folder, never the selected entry itself. Recycling a junction
/// removes its directory entry, not the checkout it points at.
#[derive(Clone, Debug)]
pub(crate) struct RemovalTarget {
    path: PathBuf,
    resolved: PathBuf,
    directory: bool,
}

impl RemovalTarget {
    pub(crate) fn resolve(path: &Path) -> io::Result<Self> {
        let parent = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
        let name = path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
        Ok(Self {
            path: path.to_owned(),
            resolved: parent.canonicalize()?.join(name),
            directory: kind(&fs::symlink_metadata(path)?) == Kind::Folder,
        })
    }

    // Used only in the background to check session folders before removing a worktree.
    pub(crate) fn excludes_folder(&self, folder: &Path) -> bool {
        !folder.starts_with(&self.path)
            && folder.canonicalize().is_ok_and(|dir| !dir.starts_with(&self.resolved))
    }

    fn includes(&self, file: &Path, identity: Option<(&Path, &Path)>) -> bool {
        let matches = |file: &Path, target: &Path| file == target || (self.directory && file.starts_with(target));
        if matches(file, &self.path) { return true; }
        let Some((root, relative)) = identity else { return false; };
        match self.resolved.strip_prefix(root) {
            Ok(target) => matches(relative, target),
            Err(_) => self.directory && root.starts_with(&self.resolved),
        }
    }
}

/// Capture the exact revisions cleared for removal. Any edit during disk I/O is
/// recoverable, even if a racing save has already cleared the editor's dirty flag.
#[derive(Debug)]
pub(crate) struct RemovalPlan {
    target: RemovalTarget,
    revisions: HashMap<u64, (PathBuf, u64)>,
}

#[derive(Debug, PartialEq)]
enum AfterRemoval { Keep, Close, Recover }

impl RemovalPlan {
    fn prepare<'a>(
        target: &RemovalTarget,
        documents: impl Iterator<Item = (u64, &'a Path, Option<(&'a Path, &'a Path)>, u64, bool)>,
    ) -> Result<Self, String> {
        let mut revisions = HashMap::new();
        for (id, file, identity, revision, dirty) in documents {
            if target.includes(file, identity) {
                if dirty {
                    return Err(format!("Salve ou feche o arquivo com alterações não salvas antes de continuar: {}", file.display()));
                }
                revisions.insert(id, (file.to_owned(), revision));
            }
        }
        Ok(Self { target: target.clone(), revisions })
    }

    fn after(&self, id: u64, file: &Path, identity: Option<(&Path, &Path)>, revision: u64, dirty: bool) -> AfterRemoval {
        let before = self.revisions.get(&id).filter(|(p, _)| p == file);
        if before.is_none() && !self.target.includes(file, identity) {
            AfterRemoval::Keep
        } else if dirty || revision != before.map_or(0, |(_, r)| *r) {
            AfterRemoval::Recover
        } else {
            AfterRemoval::Close
        }
    }
}

/// If the selected tab closes, select its next surviving neighbor, or the last tab.
fn retain_selected<T>(
    items: &mut Vec<T>, active: &mut u64, id: impl Fn(&T) -> u64, mut keep: impl FnMut(&T) -> bool,
) {
    let mut selected = None;
    let mut survivors = 0;
    items.retain(|item| {
        let keep = keep(item);
        if !keep && id(item) == *active {
            selected = Some(survivors);
        }
        survivors += usize::from(keep);
        keep
    });
    if let Some(index) = selected {
        *active = items.get(index).or_else(|| items.last()).map_or(0, id);
    }
}

impl Tab {
    /// A terminal tab whose first pane shares the tab's id.
    pub fn terminal(id: u64, tool: &'static str, session: Session, size: Size) -> Self {
        Self {
            id,
            content: Content::Terminal(Terminal::new(Pane::new(id, tool, session, size))),
        }
    }
    pub(crate) fn as_terminal(&self) -> Option<&Terminal> {
        match &self.content {
            Content::Terminal(terminal) => Some(terminal),
            _ => None,
        }
    }
    pub(crate) fn as_terminal_mut(&mut self) -> Option<&mut Terminal> {
        match &mut self.content {
            Content::Terminal(terminal) => Some(terminal),
            _ => None,
        }
    }
    /// Every process the tab runs: one per terminal pane, or its chat. The id is the pane's,
    /// or the tab's for a chat.
    fn session_jobs<'a>(&'a self, cx: &'a App) -> impl Iterator<Item = (u64, &'static str, &'a Arc<Job>, bool)> + 'a {
        let panes = self.as_terminal().map_or(&[][..], Terminal::panes);
        let chat = match &self.content {
            Content::Chat { tool, view, .. } => {
                let chat = view.read(cx);
                Some((self.id, *tool, chat.job(), chat.running()))
            }
            _ => None,
        };
        panes.iter().map(|pane| (pane.id, pane.tool, &pane.session.job, pane.session.running())).chain(chat)
    }

    /// Only on a destructive action: the launcher can exit before the last worker in
    /// its job. An unavailable membership count is not permission to stop that tree.
    fn sessions_to_stop<'a>(
        &'a self, cx: &'a App, include: impl Fn(&str) -> bool + 'a,
    ) -> impl Iterator<Item = String> + 'a {
        self.session_jobs(cx)
            .filter(move |(_, tool, job, running)| include(tool) && (*running || job.has_active_members().unwrap_or(true)))
            .map(|(id, tool, ..)| format!("{tool} #{id}"))
    }

    pub(crate) fn unsaved_path(&self, cx: &App) -> Option<&Path> {
        match &self.content {
            Content::File { path, view, .. } if view.read(cx).dirty() => Some(path),
            _ => None,
        }
    }
}

impl Phoenix {
    fn current_tab(&self) -> Option<&Tab> {
        self.tabs.iter().find(|t| t.id == self.active)
    }
    pub(crate) fn browser_tab(&self) -> Option<&BrowserTab> {
        match &self.current_tab()?.content {
            Content::Browser(tab) => Some(tab),
            _ => None,
        }
    }

    pub(crate) fn open_browser(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.next += 1;
        let id = self.next;
        let tab = BrowserTab::open(id, None, w, cx);
        self.tabs.push(Tab { id, content: Content::Browser(tab) });
        self.activate_tab(id, w, cx);
    }

    pub(crate) fn retry_browser(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.iter_mut().find(|t| t.id == self.active) else { return };
        let Content::Browser(previous) = &mut tab.content else { return };
        if let Err(failure) = &mut previous.0 {
            *previous = BrowserTab::open(tab.id, failure.url.take(), w, cx);
            self.activate_tab(self.active, w, cx);
        }
    }

    pub(crate) fn browser_start_failed(&mut self, id: u64, browser: &Rc<Browser>, error: String) {
        let mut tabs = self.tabs.iter_mut().chain(self.parked.values_mut().flat_map(|p| &mut p.items));
        if let Some(Tab { content: Content::Browser(tab), .. }) = tabs.find(|t| t.id == id)
            && tab.0.as_ref().is_ok_and(|session| Rc::ptr_eq(session, browser))
        {
            *tab = BrowserTab(Err(BrowserFailure { message: error, url: browser.last_url() }));
            if self.active == id { self.browser = None; }
        }
    }

    pub(crate) fn current_terminal(&self) -> Option<&Terminal> {
        self.current_tab()?.as_terminal()
    }
    pub(crate) fn current_terminal_mut(&mut self) -> Option<&mut Terminal> {
        let active = self.active;
        self.tabs.iter_mut().find(|t| t.id == active)?.as_terminal_mut()
    }
    /// The session of the active terminal's focused pane: keys and pastes go there.
    pub(crate) fn session(&self) -> Option<&Session> {
        self.current_terminal().map(|terminal| &terminal.focused().session)
    }
    /// The open pane `id`, in any project.
    pub(crate) fn find_pane(&self, id: u64) -> Option<&Pane> {
        self.tab_groups().flat_map(|(_, tabs)| tabs).filter_map(Tab::as_terminal).find_map(|t| t.pane(id))
    }

    pub(crate) fn sync_terminal_focus(&mut self, window: &Window, cx: &mut Context<Self>) {
        let next = (window.is_window_active() && self.focus.is_focused(window) && !self.settings && !self.launcher_open)
            .then(|| self.current_terminal().map(|terminal| terminal.focused().id))
            .flatten();
        if self.terminal_drag.is_some_and(|drag| next.is_none()
            || self.current_terminal().is_none_or(|terminal| terminal.pane(drag.pane()).is_none()))
        {
            self.terminal_drag = None;
        }
        if next == self.focused_terminal { return; }
        self.composing.cancel(window, cx);
        if let Some(old) = std::mem::replace(&mut self.focused_terminal, next)
            && let Some(pane) = self.find_pane(old)
        {
            pane.session.report_focus(false);
        }
        if next.is_some() && let Some(session) = self.session() {
            session.report_focus(true);
        }
    }
    /// Give the terminal keyboard focus as the window comes back, when it held focus on leaving
    /// or nothing else claims it. Overlays and other focused controls keep theirs.
    pub(crate) fn restore_terminal_focus(&mut self, window: &mut Window, cx: &mut App) {
        let unclaimed = self.terminal_focus_on_return
            || window.focused(cx).is_none_or(|focused| focused == self.workspace_focus);
        let visible = self.session().is_some() && !self.settings && !self.launcher_open
            && self.creator.is_none() && self.footer_popover.is_none() && !crate::modal::is_open(cx);
        if unclaimed && visible {
            window.focus(&self.focus, cx);
        }
    }
    pub(crate) fn tab_groups(&self) -> impl Iterator<Item = (&Path, &[Tab])> {
        std::iter::once((self.directory.as_path(), self.tabs.as_slice()))
            .chain(self.parked.iter().map(|(dir, group)| (dir.as_path(), group.items.as_slice())))
    }
    /// Every open terminal, parked projects included, follows a new scrollback preference.
    pub(crate) fn set_terminal_history(&self, lines: usize) {
        for terminal in self.tab_groups().flat_map(|(_, tabs)| tabs).filter_map(Tab::as_terminal) {
            for pane in terminal.panes() {
                pane.session.set_history(lines);
            }
        }
    }
    pub(crate) fn session_jobs<'a>(&'a self, cx: &'a App) -> impl Iterator<Item = (&'a Path, u64, &'static str, &'a Arc<Job>, bool)> + 'a {
        self.tab_groups().flat_map(move |(dir, tabs)| {
            tabs.iter().flat_map(move |t| t.session_jobs(cx).map(move |(id, n, job, live)| (dir, id, n, job, live)))
        })
    }
    /// Cheap launcher status for rendering. Destructive paths use `sessions_to_stop`.
    pub(crate) fn live_sessions<'a>(&'a self, cx: &'a App) -> impl Iterator<Item = (&'a Path, u64, &'static str, &'a Arc<Job>)> + 'a {
        self.session_jobs(cx).filter_map(|(dir, id, n, job, live)| live.then_some((dir, id, n, job)))
    }
    pub(crate) fn sessions_to_stop<'a>(
        &'a self, cx: &'a App, includes: impl Fn(&Path) -> bool + 'a,
    ) -> impl Iterator<Item = (&'a Path, String)> + 'a {
        self.tab_groups().filter(move |(dir, _)| includes(dir)).flat_map(move |(dir, tabs)| {
            tabs.iter().flat_map(move |tab| tab.sessions_to_stop(cx, |_| true).map(move |name| (dir, name)))
        })
    }
    pub(crate) fn active_chat(&self) -> Option<&Entity<ChatView>> {
        match &self.current_tab()?.content {
            Content::Chat { view, .. } => Some(view),
            _ => None,
        }
    }
    pub(crate) fn active_document(&self) -> Option<Entity<Document>> {
        match &self.current_tab()?.content {
            Content::File { view, .. } => Some(view.clone()),
            _ => None,
        }
    }
    pub(crate) fn active_diff(&self) -> Option<&Entity<PatchView>> {
        match &self.current_tab()?.content {
            Content::Diff { view, .. } => Some(view),
            _ => None,
        }
    }

    pub(crate) fn open_diff(
        &mut self,
        root: PathBuf,
        change: Change,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = if let Some(tab) = self.tabs.iter().find(|t| matches!(&t.content, Content::Diff { root: dir, path, side, .. } if dir == &root && path == &change.path && *side == change.side)) {
            if let Content::Diff { view, .. } = &tab.content {
                view.update(cx, |v, cx| {
                    v.reload(Some(change), cx);
                    v.reveal_first_again(cx);
                });
            }
            tab.id
        } else {
            let title = Path::new(&change.path).file_name().unwrap_or(change.path.as_ref()).to_string_lossy();
            let kind = match &change.side {
                Side::Index => "diff do índice".to_owned(),
                Side::Worktree => "diff".to_owned(),
                Side::Branch(_) => "diff da branch".to_owned(),
                Side::Commit { sha, .. } => sha.get(..7).unwrap_or(sha).to_owned(),
            };
            let title: SharedString = format!("{title} ({kind})").into();
            let path = change.path.clone();
            let side = change.side.clone();
            let view = cx.new(|cx| PatchView::new(root.clone(), change, cx));
            self.next += 1;
            self.tabs.push(Tab { id: self.next, content: Content::Diff { root, path, side, title, view } });
            self.next
        };
        self.focus_tab(id, w, cx);
    }

    pub(crate) fn sync_diff(&self, repo: &Snapshot, cx: &mut Context<Self>) {
        if let Some(Tab {
            content:
                Content::Diff {
                    root,
                    path,
                    side,
                    view,
                    ..
                },
            ..
        }) = self.current_tab()
            && *root == repo.root
        {
            let change = repo
                .files
                .iter()
                .chain(&repo.committed)
                .find(|c| c.path == *path && c.side == *side);
            // A commit never changes; its open comparison stays as it is.
            let fixed = matches!(side, Side::Commit { .. });
            if let Some(review) = &self.review {
                review.update(cx, |r, cx| r.select_comparison(change, cx));
            }
            if !fixed {
                view.update(cx, |v, cx| v.reload(change.cloned(), cx));
            }
        }
        if let Some(explorer) = &self.explorer {
            explorer.update(cx, |e, cx| e.sync_git(repo, cx));
        }
    }

    pub(crate) fn open_document(&mut self, path: PathBuf, w: &mut Window, cx: &mut Context<Self>) {
        if !path.starts_with(&self.directory) {
            return;
        }
        let open = self
            .tabs
            .iter()
            .find(|t| matches!(&t.content, Content::File {path: p,..} if *p == path));
        let id = if let Some(t) = open {
            t.id
        } else {
            self.next += 1;
            let view = cx.new(|cx| Document::new(self.directory.clone(), path.clone(), w, cx));
            // Redraw the tab strip when the document gains or loses unsaved changes.
            cx.subscribe(&view, |_, _, _: &DocumentChanged, cx| cx.notify())
                .detach();
            self.tabs.push(Tab {
                id: self.next,
                content: Content::File {
                    title: path
                        .file_name()
                        .unwrap_or(path.as_os_str())
                        .to_string_lossy()
                        .into_owned()
                        .into(),
                    path,
                    view,
                },
            });
            self.next
        };
        self.activate_tab(id, w, cx);
    }
    pub(crate) fn activate_tab(&mut self, id: u64, w: &mut Window, cx: &mut Context<Self>) {
        self.focus_tab(id, w, cx);
        // A parked comparison may have changed while a different tab was visible.
        if self.active_diff().is_some() {
            cx.defer_in(w, move |p, _, cx| {
                if p.active == id
                    && let Some(review) = &p.review
                    && review.read(cx).folder == p.directory
                {
                    review.update(cx, |r, cx| r.refresh(cx));
                }
            });
        }
    }
    fn focus_tab(&mut self, id: u64, w: &mut Window, cx: &mut Context<Self>) {
        self.active = id;
        let next_browser = self.browser_tab().and_then(|tab| tab.0.as_ref().ok()).cloned();
        if let Some(previous) = &self.browser
            && next_browser.as_ref().is_none_or(|next| !Rc::ptr_eq(next, previous))
        {
            previous.hide();
        }
        self.browser = next_browser;
        self.launcher_open = false;
        self.settings = false;
        self.notice.clear();
        if let Some(view) = self.active_chat().cloned() {
            view.update(cx, |chat, cx| chat.focus(w, cx));
        } else if let Some(document) = self.active_document() {
            cx.focus_view(&document, w);
        } else if let Some(browser) = &self.browser {
            browser.focus_address(w, cx);
        } else {
            w.focus(if self.session().is_some() { &self.focus } else { &self.workspace_focus }, cx);
        }
        self.sync_terminal_focus(w, cx);
        cx.notify();
    }
    pub(crate) fn close_tab(&mut self, id: u64, w: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.iter().find(|t| t.id == id) else {
            return;
        };
        let sessions: Vec<_> = tab.sessions_to_stop(cx, crate::is_agent_tool).collect();
        if !sessions.is_empty() {
            let (title, description, action) = if sessions.len() == 1 {
                ("Fechar a sessão em execução?", format!("{} será encerrada em {}.", sessions[0], self.directory.display()), "Encerrar sessão")
            } else {
                ("Fechar as sessões em execução?", format!("Sessões que serão encerradas em {}:\n{}", self.directory.display(), sessions.join("\n")), "Encerrar sessões")
            };
            confirm(
                title,
                &description,
                action,
                true,
                w,
                cx,
                move |v, w, cx| v.remove_tab(id, w, cx),
            );
        } else if let Content::File { title, view, .. } = &tab.content
            && view.read(cx).dirty()
        {
            confirm(
                "Descartar alterações?",
                &format!("{title} tem alterações que não foram salvas."),
                "Descartar",
                true,
                w,
                cx,
                move |v, w, cx| v.remove_tab(id, w, cx),
            );
        } else {
            self.remove_tab(id, w, cx);
        }
    }
    /// Close several tabs at once, asking once for running agents or unsaved files.
    pub(crate) fn close_tabs(&mut self, id: u64, which: Closing, w: &mut Window, cx: &mut Context<Self>) {
        let Some(at) = self.tabs.iter().position(|t| t.id == id) else {
            return;
        };
        if matches!(which, Closing::This) {
            return self.close_tab(id, w, cx);
        }
        let ids: Vec<u64> = self
            .tabs
            .iter()
            .enumerate()
            .filter(|&(i, t)| match which {
                Closing::This => t.id == id,
                Closing::Others => t.id != id,
                Closing::Right => i > at,
                Closing::All => true,
            })
            .map(|(_, t)| t.id)
            .collect();
        // Closing others or those to the right keeps the clicked tab, so it becomes current.
        let keep = (!matches!(which, Closing::All)).then_some(id);
        let mut losses = Vec::new();
        for tab in self.tabs.iter().filter(|t| ids.contains(&t.id)) {
            losses.extend(tab.sessions_to_stop(cx, crate::is_agent_tool).map(|session| format!("Sessão {session} será encerrada")));
            if let Content::File { title, view, .. } = &tab.content
                && view.read(cx).dirty()
            {
                losses.push(format!("{title} tem alterações não salvas"));
            }
        }
        if losses.is_empty() {
            return self.remove_tabs(&ids, keep, w, cx);
        }
        let title = match ids.len() {
            1 => "Fechar 1 aba?".to_owned(),
            n => format!("Fechar {n} abas?"),
        };
        confirm(
            &title,
            &losses.join("\n"),
            "Fechar",
            true,
            w,
            cx,
            move |v, w, cx| v.remove_tabs(&ids, keep, w, cx),
        );
    }
    fn remove_tabs(&mut self, ids: &[u64], keep: Option<u64>, w: &mut Window, cx: &mut Context<Self>) {
        if let Some(keep) = keep
            && ids.contains(&self.active)
        {
            self.activate_tab(keep, w, cx);
        }
        for &id in ids {
            self.remove_tab(id, w, cx);
        }
    }
    /// Unsaved documents in every project, for the exit confirmation.
    pub(crate) fn unsaved_documents(&self, cx: &App) -> Vec<PathBuf> {
        self.tab_groups().flat_map(|(_, tabs)| tabs.iter().filter_map(|t| t.unsaved_path(cx)))
            .map(Path::to_owned).collect()
    }
    /// Follow a rename in the explorer: open documents at or below `from` move to `to`.
    pub(crate) fn documents_moved(&mut self, from: &Path, to: &Path, cx: &mut Context<Self>) {
        for tab in self
            .tabs
            .iter_mut()
            .chain(self.parked.values_mut().flat_map(|group| &mut group.items))
        {
            if let Content::File { path, title, view } = &mut tab.content
                && let Ok(rest) = path.strip_prefix(from)
            {
                *path = if rest.as_os_str().is_empty() {
                    to.to_owned()
                } else {
                    to.join(rest)
                };
                *title = path
                    .file_name()
                    .unwrap_or(path.as_os_str())
                    .to_string_lossy()
                    .into_owned()
                    .into();
                let moved = path.clone();
                view.update(cx, |document, cx| document.moved(moved, cx));
            }
        }
        cx.notify();
    }
    pub(crate) fn plan_removal(&self, target: &RemovalTarget, cx: &App) -> Result<RemovalPlan, String> {
        let documents = self.tab_groups().flat_map(|(_, tabs)| tabs.iter()).filter_map(|tab| {
            let Content::File { path, view, .. } = &tab.content else { return None; };
            let document = view.read(cx);
            Some((tab.id, path.as_path(), document.path_identity(), document.edit_revision(), document.dirty()))
        });
        RemovalPlan::prepare(target, documents)
    }

    pub(crate) fn documents_removed(&mut self, plan: &RemovalPlan, w: &mut Window, cx: &mut Context<Self>) {
        let mut keep = |tab: &Tab| {
            let Content::File { path, view, .. } = &tab.content else { return true; };
            let document = view.read(cx);
            match plan.after(tab.id, path, document.path_identity(), document.edit_revision(), document.dirty()) {
                AfterRemoval::Keep => true,
                AfterRemoval::Close => false,
                AfterRemoval::Recover => {
                    view.update(cx, |doc, cx| doc.disk_removed(plan.target.directory, cx));
                    true
                }
            }
        };
        for group in self.parked.values_mut() {
            retain_selected(&mut group.items, &mut group.active, |t| t.id, &mut keep);
        }
        let previous = self.active;
        retain_selected(&mut self.tabs, &mut self.active, |t| t.id, keep);
        if previous != self.active {
            self.activate_tab(self.active, w, cx);
        }
        cx.notify();
    }
    fn remove_tab(&mut self, id: u64, w: &mut Window, cx: &mut Context<Self>) {
        let Some(i) = self.tabs.iter().position(|t| t.id == id) else {
            return;
        };
        self.tabs.remove(i);
        if id == self.active {
            let next = self
                .tabs
                .get(i)
                .or_else(|| self.tabs.last())
                .map_or(0, |t| t.id);
            self.activate_tab(next, w, cx);
        } else {
            cx.notify();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{AfterRemoval, RemovalPlan, RemovalTarget, retain_selected};
    use std::path::Path;

    #[test]
    fn deleting_a_folder_blocks_parked_drafts_and_recovers_concurrent_edits() {
        let target = Path::new("project/deleted");
        let one = target.join("one.rs");
        let two = target.join("nested/two.rs");
        let other = Path::new("project/elsewhere.rs");
        let target = RemovalTarget { path: target.into(), resolved: target.into(), directory: true };
        let tabs = [(1, one.as_path(), None, 4, false), (2, two.as_path(), None, 0, true)];
        assert!(RemovalPlan::prepare(&target, tabs.into_iter()).unwrap_err().contains("two.rs"));
        let plan = RemovalPlan::prepare(&target, [(1, one.as_path(), None, 4, false)].into_iter()).unwrap();
        assert_eq!(plan.after(1, &one, None, 4, false), AfterRemoval::Close);
        assert_eq!(plan.after(1, &one, None, 5, false), AfterRemoval::Recover);
        assert_eq!(plan.after(2, &two, None, 1, true), AfterRemoval::Recover);
        assert_eq!(plan.after(1, other, None, 5, true), AfterRemoval::Keep);
    }

    #[test]
    fn a_draft_opened_through_an_alias_still_blocks_removing_the_real_folder() {
        let target = RemovalTarget { path: "repo/src".into(), resolved: "volume/repo/src".into(), directory: true };
        let path = Path::new("alias/deep/draft");
        let identity = Some((Path::new("volume/repo/src/registered"), Path::new("deep/draft")));
        assert!(RemovalPlan::prepare(&target, [(1, path, identity, 4, true)].into_iter()).unwrap_err().contains("draft"));
        let plan = RemovalPlan::prepare(&target, std::iter::empty()).unwrap();
        assert_eq!(plan.after(2, path, identity, 1, true), AfterRemoval::Recover);
    }

    #[test]
    fn parked_selection_follows_surviving_neighbors_until_the_group_is_empty() {
        let (mut tabs, mut active) = (vec![1, 2, 3, 4], 2);
        retain_selected(&mut tabs, &mut active, |t| *t, |t| *t == 1 || *t == 4);
        assert_eq!(active, 4);
        retain_selected(&mut tabs, &mut active, |t| *t, |t| *t == 1);
        assert_eq!(active, 1);
        retain_selected(&mut tabs, &mut active, |t| *t, |_| false);
        assert_eq!(active, 0);
    }
}
