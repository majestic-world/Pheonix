use crate::{
    Phoenix, Session,
    chat_view::ChatView,
    document::{Document, DocumentChanged},
    modal::confirm,
    patch_view::PatchView,
    repository::{Change, Side, Snapshot},
};
use gpui::{prelude::*, *};
use std::path::{Path, PathBuf};

pub(crate) struct Tab {
    pub id: u64,
    pub content: Content,
}

pub(crate) enum Content {
    Terminal {
        tool: &'static str,
        session: Session,
    },
    Chat {
        tool: &'static str,
        view: Entity<ChatView>,
        _closed: Subscription,
        _access: Subscription,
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

impl Tab {
    pub fn terminal(id: u64, tool: &'static str, session: Session) -> Self {
        Self {
            id,
            content: Content::Terminal { tool, session },
        }
    }
    fn as_terminal(&self) -> Option<(&'static str, &Session)> {
        match &self.content {
            Content::Terminal { tool, session } => Some((tool, session)),
            _ => None,
        }
    }
    fn live(&self, cx: &App) -> Option<(&'static str, Option<u32>)> {
        match &self.content {
            Content::Terminal { tool, session } if session.running() => Some((tool, session.pid)),
            Content::Chat { tool, view, .. } if view.read(cx).running() => Some((tool, view.read(cx).pid())),
            _ => None,
        }
    }
}

impl Phoenix {
    fn current_tab(&self) -> Option<&Tab> {
        self.tabs.iter().find(|t| t.id == self.active)
    }
    pub(crate) fn session(&self) -> Option<&Session> {
        self.current_tab()?.as_terminal().map(|(_, s)| s)
    }
    pub(crate) fn live_sessions<'a>(&'a self, cx: &'a App) -> impl Iterator<Item = (&'a Path, u64, &'static str, Option<u32>)> + 'a {
        std::iter::once((&self.directory, &self.tabs))
            .chain(
                self.parked
                    .iter()
                    .map(|(folder, group)| (folder, &group.items)),
            )
            .flat_map(move |(dir, tabs)| {
                tabs.iter()
                    .filter_map(move |t| t.live(cx).map(|(n, pid)| (dir.as_path(), t.id, n, pid)))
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
                view.update(cx, |v,cx|v.reload(Some(change),cx));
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
        self.launcher_open = false;
        self.settings = false;
        self.composing.clear();
        self.notice.clear();
        if let Some(s) = self.session()
            && let Err(e) = s.resize(self.size)
        {
            self.notice = e.to_string();
        }
        if let Some(view) = self.active_chat().cloned() {
            view.update(cx, |chat, cx| chat.focus(w, cx));
        } else {
            w.focus(if self.session().is_some() { &self.focus } else { &self.workspace_focus }, cx);
        }
        cx.notify();
    }
    pub(crate) fn close_tab(&mut self, id: u64, w: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.iter().find(|t| t.id == id) else {
            return;
        };
        if let Some((tool, _)) = tab.live(cx) {
            confirm(
                "Fechar a sessão em execução?",
                &format!("{tool} #{id} será encerrado em {}.", self.directory.display()),
                "Encerrar sessão",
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
    /// Close several tabs at once, asking once when sessions or unsaved files would be lost.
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
            if let Some((tool, _)) = tab.live(cx) {
                losses.push(format!("{tool} #{} será encerrado", tab.id));
                continue;
            }
            match &tab.content {
                Content::File { title, view, .. } if view.read(cx).dirty() => {
                    losses.push(format!("{title} tem alterações não salvas"))
                }
                _ => {}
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
        self.tabs
            .iter()
            .chain(self.parked.values().flat_map(|group| &group.items))
            .filter_map(|tab| match &tab.content {
                Content::File { path, view, .. } if view.read(cx).dirty() => Some(path.clone()),
                _ => None,
            })
            .collect()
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
    /// Close the tabs of documents at or below a path the explorer moved to the Recycle Bin.
    pub(crate) fn documents_removed(&mut self, removed: &Path, w: &mut Window, cx: &mut Context<Self>) {
        let inside = |tab: &Tab| matches!(&tab.content, Content::File { path, .. } if path.starts_with(removed));
        for group in self.parked.values_mut() {
            group.items.retain(|tab| !inside(tab));
        }
        let closing: Vec<u64> = self.tabs.iter().filter(|t| inside(t)).map(|t| t.id).collect();
        for id in closing {
            self.remove_tab(id, w, cx);
        }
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
