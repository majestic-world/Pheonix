use crate::{Phoenix, Session, explorer::Document, workspace::confirm};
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
    File {
        path: PathBuf,
        title: SharedString,
        view: Entity<Document>,
    },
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
            Content::File { .. } => None,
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
    pub(crate) fn terminals(&self) -> impl Iterator<Item = (&Path, &'static str, &Session)> {
        std::iter::once((&self.directory, &self.tabs))
            .chain(
                self.parked
                    .iter()
                    .map(|(folder, group)| (folder, &group.items)),
            )
            .flat_map(|(dir, tabs)| {
                tabs.iter()
                    .filter_map(move |t| t.as_terminal().map(|(n, s)| (dir.as_path(), n, s)))
            })
    }
    pub(crate) fn active_document(&self) -> Option<Entity<Document>> {
        match &self.current_tab()?.content {
            Content::File { view, .. } => Some(view.clone()),
            Content::Terminal { .. } => None,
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
            let view = cx.new(|cx| Document::new(self.directory.clone(), path.clone(), cx));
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
        self.active = id;
        self.launcher_open = false;
        self.composing.clear();
        self.notice.clear();
        if let Some(s) = self.session()
            && let Err(e) = s.resize(self.size)
        {
            self.notice = e.to_string();
        }
        w.focus(
            if self.session().is_some() {
                &self.focus
            } else {
                &self.workspace_focus
            },
            cx,
        );
        cx.notify();
    }
    pub(crate) fn close_tab(&mut self, id: u64, w: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.iter().find(|t| t.id == id) else {
            return;
        };
        if let Some((tool, s)) = tab.as_terminal()
            && s.running()
        {
            confirm(
                "Fechar a sessão em execução?",
                &format!("Encerrar {tool} #{id} em {}?", self.directory.display()),
                w,
                cx,
                move |v, w, cx| v.remove_tab(id, w, cx),
            );
        } else {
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
