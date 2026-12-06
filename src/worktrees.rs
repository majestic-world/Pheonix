use crate::{
    Phoenix,
    repository::{run, text},
    review::Review,
    theme::{ACCENT, ACCENT_SOFT, LINE, MUTED},
    modal::confirm,
    workspace::action,
};
use anyhow::{Context as _, Result, ensure};
use gpui::{prelude::*, *};
use gpui_kit::component::input::{Input, InputState};
use std::{
    ops::Range,
    path::{Path, PathBuf},
};
#[derive(Clone)]
pub struct Tree {
    pub(crate) path: PathBuf,
    pub(crate) branch: Option<String>,
    pub(crate) primary: bool,
    locked: bool,
}
pub fn list(root: &Path) -> Result<Vec<Tree>> {
    let raw = run(root, &["worktree", "list", "--porcelain", "-z"])?;
    let mut trees: Vec<Tree> = Vec::new();
    for field in std::str::from_utf8(&raw)?.split('\0') {
        if let Some(path) = field.strip_prefix("worktree ") {
            trees.push(Tree {
                path: path.into(),
                branch: None,
                primary: trees.is_empty(),
                locked: false,
            });
        } else if let Some(t) = trees.last_mut() {
            if let Some(b) = field.strip_prefix("branch refs/heads/") {
                t.branch = Some(b.into())
            } else if field == "locked" || field.starts_with("locked ") {
                t.locked = true;
            }
        }
    }
    Ok(trees)
}
fn create(root: &Path, branch: &str, base: &str, dest: &Path, existing: bool) -> Result<()> {
    ensure!(
        dest.is_absolute(),
        "O destino deve ser um caminho absoluto."
    );
    ensure!(
        !branch.starts_with('-')
            && !branch.is_empty()
            && text(root, &["check-ref-format", "--branch", branch])? == branch,
        "Nome de branch inválido."
    );
    let path = dest.to_str().context("Destino inválido.")?;
    if existing {
        run(
            root,
            &["show-ref", "--verify", &format!("refs/heads/{branch}")],
        )?;
        run(root, &["worktree", "add", "--", path, branch])?;
    } else {
        let commit = text(
            root,
            &[
                "rev-parse",
                "--verify",
                "--end-of-options",
                &format!("{base}^{{commit}}"),
            ],
        )?;
        run(
            root,
            &["worktree", "add", "-b", branch, "--", path, &commit],
        )?;
    }
    Ok(())
}
fn remove(root: &Path, target: &Tree) -> Result<()> {
    let current = list(root)?
        .into_iter()
        .find(|t| t.path == target.path && t.branch == target.branch)
        .context("A worktree mudou. Atualize a lista antes de removê-la.")?;
    ensure!(
        !current.primary && !current.locked,
        "A worktree principal ou bloqueada não pode ser removida."
    );
    ensure!(
        run(
            &current.path,
            &["status", "--porcelain=v1", "-z", "--untracked-files=all"]
        )?
        .is_empty(),
        "A worktree contém alterações ou arquivos não rastreados."
    );
    run(
        root,
        &[
            "worktree",
            "remove",
            "--",
            current.path.to_str().context("Caminho inválido.")?,
        ],
    )?;
    Ok(())
}
pub struct Trees {
    pub open: bool,
    creating: bool,
    pub rows: Vec<Tree>,
    branch: Entity<InputState>,
    base: Entity<InputState>,
    dest: Entity<InputState>,
    existing: bool,
    owner: WeakEntity<Phoenix>,
}
impl Trees {
    pub fn new(owner: WeakEntity<Phoenix>, w: &mut Window, cx: &mut App) -> Self {
        Self {
            open: false,
            creating: false,
            rows: Vec::new(),
            branch: cx.new(|cx| InputState::new(w, cx).placeholder("Nome da branch")),
            base: cx.new(|cx| InputState::new(w, cx).placeholder("Base (HEAD)")),
            dest: cx.new(|cx| InputState::new(w, cx).placeholder("Destino (opcional)")),
            existing: false,
            owner,
        }
    }
}
impl Review {
    pub fn trees_view(&self, cx: &Context<Self>) -> Div {
        let ts = &self.trees;
        let mut view = div().flex().flex_col().flex_1().min_w_0().min_h_0();
        let toggle = action(
            "worktree-form",
            if ts.creating {
                "Voltar à lista"
            } else {
                "Nova worktree…"
            },
            cx.listener(|v, _, _, cx| {
                v.trees.creating = !v.trees.creating;
                cx.notify();
            }),
        );
        view = view.child(div().flex().flex_shrink_0().px_3().py_2().child(toggle));
        if !ts.creating {
            return view.child(
                uniform_list(
                    "tree-list",
                    ts.rows.len(),
                    cx.processor(|v, range: Range<usize>, _, cx| {
                        range.map(|i| v.tree_row(i, cx)).collect()
                    }),
                )
                .min_h_0()
                .min_w_0()
                .flex_1(),
            );
        }
        let mut modes = div().flex().flex_wrap().gap_1();
        for (id, label, existing) in [
            ("new-branch", "Nova branch", false),
            ("existing-branch", "Branch existente", true),
        ] {
            modes = modes.child(
                action(
                    id,
                    label,
                    cx.listener(move |v, _, _, cx| {
                        v.trees.existing = existing;
                        cx.notify();
                    }),
                )
                .when(ts.existing == existing, |b| {
                    b.bg(rgb(ACCENT_SOFT)).text_color(rgb(ACCENT))
                }),
            );
        }
        let mut form = div()
            .flex()
            .flex_col()
            .px_3()
            .py_2()
            .gap_2()
            .child(modes)
            .child(Input::new(&ts.branch));
        if !ts.existing {
            form = form.child(Input::new(&ts.base));
        }
        form = form
            .child(Input::new(&ts.dest))
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child("Sem destino, a nova pasta fica ao lado do repositório."),
            )
            .child(div().flex().child(action(
                "create-tree",
                "Criar worktree…",
                cx.listener(|v, _, w, cx| {
                    if v.busy {
                        return;
                    }
                    let Some(repo) = &v.repo else { return };
                    let root = repo.root.clone();
                    let branch = v.trees.branch.read(cx).value().to_string();
                    let base = v.trees.base.read(cx).value().to_string();
                    let base = if base.trim().is_empty() {
                        "HEAD".into()
                    } else {
                        base
                    };
                    let d = v.trees.dest.read(cx).value();
                    let dest = if d.trim().is_empty() {
                        root.with_file_name(format!(
                            "{}-{}",
                            root.file_name().unwrap_or_default().to_string_lossy(),
                            branch.replace(['/', '\\'], "-")
                        ))
                    } else {
                        PathBuf::from(d.as_str())
                    };
                    let existing = v.trees.existing;
                    let detail = if existing {
                        format!("Branch existente: {branch}")
                    } else {
                        format!("Nova branch: {branch}\nBase: {base}")
                    };
                    confirm(
                        "Criar worktree?",
                        &format!("{detail}\nDestino: {}", dest.display()),
                        "Criar worktree",
                        false,
                        w,
                        cx,
                        move |v, _, cx| {
                            v.modify(cx, move || {
                                create(&root, &branch, &base, &dest, existing)?;
                                Ok(format!("Worktree criada: {}", dest.display()))
                            });
                        },
                    );
                }),
            )));
        view.child(
            div()
                .id("worktree-fields")
                .overflow_y_scroll()
                .flex_1()
                .min_h_0()
                .child(form),
        )
    }

    fn tree_row(&self, i: usize, cx: &Context<Self>) -> Div {
        let tree = &self.trees.rows[i];
        let detail = if tree.primary && tree.locked {
            "Principal · Bloqueada"
        } else if tree.primary {
            "Principal"
        } else if tree.locked {
            "Bloqueada"
        } else {
            ""
        };
        let row = div()
            .h(px(96.))
            .w_full()
            .min_w_0()
            .overflow_hidden()
            .px_3()
            .py_1()
            .flex()
            .flex_col()
            .justify_center()
            .gap_1()
            .border_b_1()
            .border_color(rgb(LINE))
            .child(
                div()
                    .flex()
                    .min_w_0()
                    .items_center()
                    .gap_2()
                    .child(
                        div().min_w_0().flex_1().truncate().child(
                            tree.branch
                                .as_deref()
                                .unwrap_or("HEAD destacado")
                                .to_owned(),
                        ),
                    )
                    .when(!detail.is_empty(), |b| {
                        b.child(
                            div()
                                .flex_shrink_0()
                                .text_xs()
                                .text_color(rgb(ACCENT))
                                .child(detail),
                        )
                    }),
            )
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child(tree.path.display().to_string()),
            );
        let path = tree.path.clone();
        let mut controls = div().flex().gap_2().child(action(
            format!("open-tree-{i}"),
            "Abrir",
            cx.listener(move |v, _, w, cx| {
                if !v.busy {
                    let _ = v
                        .trees
                        .owner
                        .update(cx, |p, cx| p.choose(path.clone(), w, cx));
                }
            }),
        ));
        if !tree.primary && !tree.locked {
            let target = tree.clone();
            controls = controls.child(action(
                format!("remove-tree-{i}"),
                "Remover…",
                cx.listener(move |v, _, w, cx| {
                    if v.busy {
                        return;
                    }
                    let owner = v.trees.owner.clone();
                    let Some(p) = owner.upgrade() else { return };
                    let in_use = p.read(cx).uses_folder(&target.path);
                    if in_use {
                        v.info = "Encerre as sessões desta worktree antes de removê-la.".into();
                        cx.notify();
                        return;
                    }
                    let Some(repo) = &v.repo else { return };
                    let root = repo.root.clone();
                    let mut detail = format!("Remover {}?", target.path.display());
                    if let Some(branch) = &target.branch {
                        detail.push_str(&format!("\nA branch {branch} será mantida."));
                    }
                    let target = target.clone();
                    confirm(
                        "Remover worktree sem alterações?",
                        &detail,
                        "Remover",
                        true,
                        w,
                        cx,
                        move |v, w, cx| {
                            if p.read(cx).uses_folder(&target.path) {
                                v.info =
                                    "Encerre as sessões desta worktree antes de removê-la.".into();
                                cx.notify();
                                return;
                            }
                            p.update(cx, |p, _| p.removing = Some(target.path.clone()));
                            let original = v.trees.rows.first().map(|t| t.path.clone());
                            let path = target.path.clone();
                            v.busy = true;
                            let task = cx.background_spawn(async move { remove(&root, &target) });
                            cx.spawn_in(w, async move |this, cx| {
                                let result = task.await;
                                let ok = result.is_ok();
                                let _ = owner.update_in(cx, |p, w, cx| {
                                    p.removing = None;
                                    if ok && p.directory.starts_with(&path) {
                                        if let Some(orig) = original {
                                            p.choose(orig, w, cx);
                                        }
                                    }
                                    if ok {
                                        p.parked.retain(|dir, _| !dir.starts_with(&path));
                                    }
                                });
                                let _ = this.update(cx, |v, cx| {
                                    v.info = result
                                        .map(|_| "Worktree removida.".to_string())
                                        .unwrap_or_else(|e| e.to_string());
                                    v.busy = false;
                                    v.refresh(cx);
                                });
                            })
                            .detach();
                            cx.notify();
                        },
                    );
                }),
            ));
        }
        row.child(controls)
    }
}
impl Phoenix {
    pub fn uses_folder(&self, path: &Path) -> bool {
        let inside = |p: &Path| {
            p.ancestors()
                .any(|a| same_file::is_same_file(a, path).unwrap_or(true))
        };
        self.terminals()
            .any(|(dir, _, s)| s.running() && inside(dir))
    }
}
