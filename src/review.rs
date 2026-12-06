use crate::{
    repository::{self, Change, Snapshot},
    workspace::action,
};
use anyhow::Result;
use gpui::{prelude::*, *};
use gpui_kit::component::{
    diff::{Diff, DiffMode, DiffState},
    input::{Input, InputState},
};
use std::path::PathBuf;

pub struct Review {
    pub folder: PathBuf,
    pub(crate) repo: Option<Snapshot>,
    pub(crate) trees: crate::worktrees::Trees,
    diff: Option<Entity<DiffState>>,
    message: Entity<InputState>,
    selected: Option<Change>,
    pub(crate) info: String,
    expanded: bool,
    split: bool,
    request: u64,
    pub(crate) busy: bool,
    reading: bool,
    revision: u64,
    watcher: Option<notify::RecommendedWatcher>,
    pending: bool,
}
impl Review {
    pub fn new(
        folder: PathBuf,
        owner: WeakEntity<crate::Phoenix>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let message = cx.new(|cx| InputState::new(w, cx).placeholder("Commit message"));
        cx.observe_window_activation(w, |v, w, cx| {
            if w.is_window_active() && v.expanded && !v.busy {
                v.refresh(cx)
            }
        })
        .detach();
        let mut v = Self {
            folder,
            trees: crate::worktrees::Trees::new(owner, w, cx),
            repo: None,
            diff: None,
            message,
            selected: None,
            info: String::new(),
            expanded: false,
            split: false,
            request: 0,
            busy: false,
            reading: false,
            revision: 0,
            watcher: None,
            pending: false,
        };
        v.refresh(cx);
        v
    }
    pub(crate) fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.busy || self.reading {
            self.pending = true;
            return;
        }
        self.reading = true;
        let revision = self.revision;
        self.request += 1;
        let folder = self.folder.clone();
        let open = self.trees.open;
        let watch = self.expanded && self.watcher.is_none();
        let task = cx.background_spawn(async move {
            let repo = Snapshot::load(&folder)?;
            let rows = if open {
                crate::worktrees::list(&repo.root)?
            } else {
                Vec::new()
            };
            let watcher = if watch {
                Some(crate::changes::observe(&repo.root))
            } else {
                None
            };
            Ok::<_, anyhow::Error>((repo, rows, watcher))
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |v, cx| {
                v.reading = false;
                if v.busy || v.revision != revision {
                    v.refresh(cx);
                    return;
                }
                match result {
                    Ok((repo, rows, watcher)) => {
                        match watcher {
                            Some(Ok((watcher, events))) => {
                                v.watcher = Some(watcher);
                                cx.spawn(async move |this, cx| {
                                    while events.recv().await.is_ok() {
                                        cx.background_executor()
                                            .timer(std::time::Duration::from_millis(180))
                                            .await;
                                        while events.try_recv().is_ok() {}
                                        if this
                                            .update(cx, |v, cx| {
                                                if v.expanded {
                                                    v.refresh(cx);
                                                }
                                            })
                                            .is_err()
                                        {
                                            break;
                                        }
                                    }
                                })
                                .detach();
                            }
                            Some(Err(e)) => v.info = format!("Automatic refresh unavailable: {e}"),
                            None => {}
                        }
                        v.trees.rows = rows;
                        v.repo = Some(repo);
                        if let Some(c) = v.selected.clone() {
                            if v.repo.as_ref().is_some_and(|r| r.files.contains(&c)) {
                                v.select(c, cx)
                            } else {
                                v.diff = None;
                                v.selected = None;
                            }
                        }
                    }
                    Err(e) => {
                        v.repo = None;
                        v.diff = None;
                        v.info = e.to_string();
                    }
                }
                if std::mem::take(&mut v.pending) {
                    v.refresh(cx);
                }
                cx.notify()
            });
        })
        .detach();
        cx.notify();
    }
    fn select(&mut self, c: Change, cx: &mut Context<Self>) {
        let Some(r) = &self.repo else { return };
        self.selected = Some(c.clone());
        self.diff = None;
        self.info.clear();
        self.request += 1;
        let id = self.request;
        let dir = r.root.clone();
        let task = cx.background_spawn(async move { repository::patch(&dir, &c) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |v, cx| {
                if v.request != id {
                    return;
                }
                match result {
                    Ok(files) => {
                        let mode = if v.split {
                            DiffMode::Split
                        } else {
                            DiffMode::Unified
                        };
                        v.diff = Some(cx.new(|cx| DiffState::new(files, cx).with_mode(mode)))
                    }
                    Err(e) => v.info = e.to_string(),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
    pub(crate) fn modify(
        &mut self,
        cx: &mut Context<Self>,
        f: impl FnOnce() -> Result<String> + Send + 'static,
    ) {
        if self.busy {
            self.info = "Another Git operation is in progress.".into();
            cx.notify();
            return;
        }
        self.busy = true;
        self.revision += 1;
        let task = cx.background_spawn(async move { f() });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |v, cx| {
                v.busy = false;
                v.info = result.unwrap_or_else(|e| e.to_string());
                v.selected = None;
                v.diff = None;
                v.refresh(cx);
            });
        })
        .detach();
        cx.notify();
    }
}
impl Render for Review {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let title = self
            .repo
            .as_ref()
            .map(|r| format!("{}  ·  {}", r.branch, r.root.display()))
            .unwrap_or_else(|| {
                if self.reading {
                    "Reading repository…".into()
                } else {
                    self.info.clone()
                }
            });
        let mut bar = div()
            .flex()
            .items_center()
            .gap_2()
            .child(action(
                "review",
                "Git review",
                cx.listener(|v, _, _, cx| {
                    v.expanded = !v.expanded;
                    if v.expanded {
                        v.refresh(cx);
                    }
                    cx.notify();
                }),
            ))
            .child(title);
        if self.repo.is_some() {
            bar = bar.child(action(
                "trees",
                "Worktrees",
                cx.listener(|v, _, _, cx| {
                    v.trees.open = !v.trees.open;
                    v.expanded = true;
                    v.refresh(cx);
                    cx.notify();
                }),
            ));
        }
        let mut panel = div().flex().flex_col().gap_1();
        if !self.expanded {
            return panel.child(bar);
        }
        bar = bar.child(action(
            "refresh",
            "Refresh",
            cx.listener(|v, _, _, cx| v.refresh(cx)),
        ));
        panel = panel.child(bar);
        if self.trees.open {
            panel = panel.child(self.trees_view(cx));
        }
        let Some(repo) = &self.repo else { return panel };
        let mut changes = div().id("changes").w(px(260.)).h_full().overflow_y_scroll();
        for (i, c) in repo.files.iter().enumerate() {
            let item = c.clone();
            let side = if c.staged { "Index" } else { "Working" };
            changes = changes.child(div().child(action(
                format!("file-{i}"),
                format!("{side} {}  {}", c.code, c.path),
                cx.listener(move |v, _, _, cx| v.select(item.clone(), cx)),
            )));
        }
        let mut controls = div().flex().gap_1().items_center();
        if let Some(c) = &self.selected {
            let item = c.clone();
            let dir = repo.root.clone();
            controls = controls.child(action(
                "change-index",
                if c.staged {
                    "Unstage file"
                } else {
                    "Stage file"
                },
                cx.listener(move |v, _, _, cx| {
                    let dir = dir.clone();
                    let item = item.clone();
                    v.modify(cx, move || {
                        repository::stage(&dir, &item)?;
                        Ok("Index updated".into())
                    });
                }),
            ));
        }
        controls = controls
            .child(action(
                "mode",
                if self.split {
                    "Unified"
                } else {
                    "Side by side"
                },
                cx.listener(|v, _, _, cx| {
                    v.split = !v.split;
                    if let Some(d) = &v.diff {
                        d.update(cx, |s, cx| {
                            s.set_mode(
                                if v.split {
                                    DiffMode::Split
                                } else {
                                    DiffMode::Unified
                                },
                                cx,
                            )
                        });
                    }
                    cx.notify();
                }),
            ))
            .child(div().w(px(310.)).child(Input::new(&self.message)))
            .child(action(
                "commit",
                "Commit index",
                cx.listener(|v, _, _, cx| {
                    let Some(r) = &v.repo else { return };
                    let dir = r.root.clone();
                    let guard = r.commit_guard();
                    let message = v.message.read(cx).value().to_string();
                    v.modify(cx, move || {
                        repository::commit_index(&dir, guard?, &message)?;
                        Ok("Commit created".into())
                    });
                }),
            ));
        panel
            .child(controls)
            .child(div().text_sm().child(self.info.clone()))
            .child(
                div().flex().h(px(260.)).child(changes).child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .h_full()
                        .when_some(self.diff.as_ref(), |d, s| d.child(Diff::new(s).size_full())),
                ),
            )
    }
}
