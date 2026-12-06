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
use std::{ops::Range, path::PathBuf};

pub struct Review {
    pub folder: PathBuf,
    pub(crate) repo: Option<Snapshot>,
    pub(crate) trees: crate::worktrees::Trees,
    diff: Option<Entity<DiffState>>,
    message: Entity<InputState>,
    selected: Option<Change>,
    pub(crate) info: String,
    visible: bool,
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
        let message = cx.new(|cx| InputState::new(w, cx).placeholder("Mensagem do commit"));
        cx.observe_window_activation(w, |v, w, cx| {
            if w.is_window_active() && v.visible && !v.busy {
                v.refresh(cx)
            }
        })
        .detach();
        Self {
            folder,
            trees: crate::worktrees::Trees::new(owner, w, cx),
            repo: None,
            diff: None,
            message,
            selected: None,
            info: String::new(),
            visible: false,
            split: false,
            request: 0,
            busy: false,
            reading: false,
            revision: 0,
            watcher: None,
            pending: false,
        }
    }
    pub fn set_visible(&mut self, visible: bool, cx: &mut Context<Self>) {
        if self.visible == visible {
            return;
        }
        self.visible = visible;
        if visible {
            self.refresh(cx);
        } else {
            self.revision += 1;
            self.request += 1;
            self.watcher = None;
            self.pending = false;
        }
        cx.notify();
    }
    pub(crate) fn refresh(&mut self, cx: &mut Context<Self>) {
        if !self.visible {
            return;
        }
        if self.busy || self.reading {
            self.pending = true;
            return;
        }
        self.pending = false;
        self.reading = true;
        let revision = self.revision;
        self.request += 1;
        let folder = self.folder.clone();
        let open = self.trees.open;
        let watch = self.watcher.is_none();
        let task = cx.background_spawn(async move {
            let mut repo = Snapshot::load(&folder)?;
            // Keep Git's path order within each section of the virtual list.
            repo.files.sort_by_key(|change| !change.staged);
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
                if !v.visible {
                    return;
                }
                if v.busy || v.revision != revision || v.trees.open != open {
                    v.pending = false;
                    v.refresh(cx);
                    return;
                }
                match result {
                    Ok((repo, rows, watcher)) => {
                        if v.repo.is_none() {
                            v.info.clear();
                        }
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
                                                v.refresh(cx);
                                            })
                                            .is_err()
                                        {
                                            break;
                                        }
                                    }
                                })
                                .detach();
                            }
                            Some(Err(e)) => {
                                v.info = format!("Atualização automática indisponível: {e}")
                            }
                            None => {}
                        }
                        v.trees.rows = rows;
                        v.repo = Some(repo);
                        if let Some(c) = v.selected.clone().filter(|_| !v.trees.open) {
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
                        v.selected = None;
                        v.diff = None;
                        v.info = format!("Não foi possível ler o repositório.\n{e}");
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
        if self.selected.as_ref() != Some(&c) {
            self.diff = None;
            self.info.clear();
            self.selected = Some(c.clone());
        }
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
                    Err(e) => {
                        v.diff = None;
                        v.info = format!("Não foi possível exibir o diff: {e}");
                    }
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
            self.info = "Outra operação do Git está em andamento.".into();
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
                v.info = result.unwrap_or_else(|e| format!("Falha na operação do Git: {e}"));
                v.selected = None;
                v.diff = None;
                v.refresh(cx);
            });
        })
        .detach();
        cx.notify();
    }
}
impl Review {
    fn change_rows(&self, range: Range<usize>, cx: &Context<Self>) -> Vec<AnyElement> {
        let Some(repo) = &self.repo else {
            return Vec::new();
        };
        let staged = repo.files.partition_point(|change| change.staged);
        range
            .filter_map(|row| {
                let section = if row == 0 {
                    Some(("Preparadas", staged))
                } else if row == staged + 1 {
                    Some(("Não preparadas", repo.files.len() - staged))
                } else {
                    None
                };
                if let Some((label, count)) = section {
                    return Some(
                        div()
                            .h(px(32.))
                            .px_3()
                            .flex()
                            .items_center()
                            .justify_between()
                            .text_sm()
                            .text_color(rgb(0xa5a6b2))
                            .bg(rgb(0x1d1e24))
                            .child(label)
                            .child(count.to_string())
                            .into_any_element(),
                    );
                }
                let index = if row <= staged { row - 1 } else { row - 2 };
                let change = repo.files.get(index)?;
                let side = if change.staged {
                    "Preparada"
                } else {
                    "Alteração"
                };
                let item = change.clone();
                Some(
                    div()
                        .id(("git-file", index))
                        .role(Role::Button)
                        .aria_label(format!("{side}: {}", change.path))
                        .h(px(32.))
                        .w_full()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .px_3()
                        .gap_2()
                        .cursor_pointer()
                        .hover(|s| s.bg(rgb(0x26252d)))
                        .on_click(cx.listener(move |v, _, _, cx| {
                            v.select(item.clone(), cx);
                        }))
                        .child(
                            div()
                                .w(px(18.))
                                .flex_shrink_0()
                                .text_color(rgb(0xb8aaef))
                                .child(change.code.to_string()),
                        )
                        .child(div().min_w_0().truncate().child(change.path.clone()))
                        .into_any_element(),
                )
            })
            .collect()
    }

    fn commit_view(&self, cx: &Context<Self>, staged: bool) -> Div {
        let footer = div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .min_w_0()
            .p_3()
            .gap_2()
            .border_t_1()
            .border_color(rgb(0x303139))
            .child(Input::new(&self.message));
        let button = if staged && !self.busy {
            action(
                "commit",
                "Criar commit",
                cx.listener(|v, _, _, cx| {
                    let Some(repo) = &v.repo else { return };
                    let message = v.message.read(cx).value().to_string();
                    if message.trim().is_empty() {
                        v.info = "Escreva uma mensagem para criar o commit.".into();
                        cx.notify();
                        return;
                    }
                    let root = repo.root.clone();
                    let guard = repo.commit_guard();
                    v.modify(cx, move || {
                        repository::commit_index(&root, guard?, &message)?;
                        Ok("Commit criado.".into())
                    });
                }),
            )
            .bg(rgb(0xb8aaef))
            .text_color(rgb(0x17181c))
            .hover(|s| s.bg(rgb(0xcbbff7)))
            .into_any_element()
        } else {
            div()
                .px_2()
                .py_1()
                .text_color(rgb(0xa5a6b2))
                .child("Criar commit")
                .into_any_element()
        };
        footer.child(div().flex().justify_end().child(button))
    }

    fn diff_view(&self, change: &Change, cx: &Context<Self>) -> Div {
        let toolbar = div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .p_3()
            .gap_2()
            .child(div().flex().child(action(
                "back-changes",
                "Voltar às alterações",
                cx.listener(|v, _, _, cx| {
                    v.request += 1;
                    v.selected = None;
                    v.diff = None;
                    v.info.clear();
                    cx.notify();
                }),
            )))
            .child(div().min_w_0().truncate().child(change.path.clone()))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(action(
                        "change-index",
                        if change.staged {
                            "Despreparar"
                        } else {
                            "Preparar"
                        },
                        cx.listener(|v, _, _, cx| {
                            let (Some(repo), Some(change)) = (&v.repo, v.selected.clone()) else {
                                return;
                            };
                            let root = repo.root.clone();
                            v.modify(cx, move || {
                                repository::stage(&root, &change)?;
                                Ok(if change.staged {
                                    "Alteração retirada da preparação."
                                } else {
                                    "Alteração preparada."
                                }
                                .into())
                            });
                        }),
                    ))
                    .child(action(
                        "mode",
                        if self.split {
                            "Unificar diff"
                        } else {
                            "Dividir diff"
                        },
                        cx.listener(|v, _, _, cx| {
                            v.split = !v.split;
                            if let Some(diff) = &v.diff {
                                diff.update(cx, |s, cx| {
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
                    )),
            );
        let content = div().min_w_0().min_h_0().flex_1().overflow_hidden();
        let content = if let Some(diff) = &self.diff {
            content.child(Diff::new(diff).size_full())
        } else if self.info.is_empty() {
            content
                .p_3()
                .text_color(rgb(0xa5a6b2))
                .child("Carregando diff…")
        } else {
            content
        };
        div()
            .flex()
            .flex_col()
            .min_w_0()
            .min_h_0()
            .flex_1()
            .child(toolbar)
            .child(content)
    }
}

impl Render for Review {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut panel = div()
            .size_full()
            .min_w_0()
            .min_h_0()
            .overflow_hidden()
            .flex()
            .flex_col()
            .font_family("Segoe UI")
            .text_sm()
            .bg(rgb(0x17181c))
            .text_color(rgb(0xececf0));
        let branch = self
            .repo
            .as_ref()
            .map(|r| r.branch.as_str())
            .unwrap_or(if self.reading {
                "Lendo repositório…"
            } else {
                "Repositório"
            });
        panel = panel.child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .p_3()
                .flex_shrink_0()
                .border_b_1()
                .border_color(rgb(0x303139))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .min_w_0()
                        .child(
                            div()
                                .text_xs()
                                .text_color(rgb(0xa5a6b2))
                                .child("Branch atual"),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_color(rgb(0xb8aaef))
                                .child(branch.to_owned()),
                        )
                        .when_some(self.repo.as_ref(), |d, repo| {
                            let root: SharedString = repo.root.display().to_string().into();
                            let tip = root.clone();
                            d.child(
                                div()
                                    .id("worktree-root")
                                    .truncate()
                                    .text_xs()
                                    .text_color(rgb(0xa5a6b2))
                                    .tooltip(move |w, cx| {
                                        gpui_kit::component::tooltip::Tooltip::new(tip.clone())
                                            .build(w, cx)
                                    })
                                    .child(root),
                            )
                        }),
                )
                .child(
                    action(
                        "refresh",
                        "Atualizar",
                        cx.listener(|v, _, _, cx| v.refresh(cx)),
                    )
                    .flex_shrink_0(),
                ),
        );
        if !self.info.is_empty() {
            panel = panel.child(
                div()
                    .id("git-notice")
                    .max_h(px(84.))
                    .overflow_y_scroll()
                    .flex_shrink_0()
                    .px_3()
                    .py_2()
                    .text_sm()
                    .text_color(rgb(0xa5a6b2))
                    .child(self.info.clone()),
            );
        }
        let Some(repo) = &self.repo else { return panel };
        let mut tabs = div().flex().flex_shrink_0().gap_1().px_3().py_2();
        for (id, label, trees) in [
            ("changes", "Alterações", false),
            ("trees", "Worktrees", true),
        ] {
            let selected = self.trees.open == trees;
            tabs = tabs.child(
                action(
                    id,
                    label,
                    cx.listener(move |v, _, _, cx| {
                        if v.trees.open != trees {
                            v.trees.open = trees;
                            v.request += 1;
                            v.selected = None;
                            v.diff = None;
                            v.refresh(cx);
                        }
                    }),
                )
                .when(selected, |b| b.bg(rgb(0x302d3b)).text_color(rgb(0xb8aaef))),
            );
        }
        panel = panel.child(tabs);
        if self.trees.open {
            return panel.child(self.trees_view(cx));
        }
        if let Some(change) = &self.selected {
            return panel.child(self.diff_view(change, cx));
        }
        if repo.files.is_empty() {
            panel = panel.child(
                div()
                    .flex_1()
                    .p_3()
                    .text_color(rgb(0xa5a6b2))
                    .child("Nenhuma alteração local."),
            );
        } else {
            panel = panel.child(
                uniform_list(
                    "git-changes",
                    repo.files.len() + 2,
                    cx.processor(|v, range, _, cx| v.change_rows(range, cx)),
                )
                .min_w_0()
                .min_h_0()
                .flex_1(),
            );
        }
        panel.child(self.commit_view(cx, repo.files.first().is_some_and(|c| c.staged)))
    }
}
