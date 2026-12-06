use crate::{
    Phoenix,
    repository::{run, text},
    review::Review,
    workspace::{action, confirm},
};
use anyhow::{Context as _, Result, ensure};
use gpui::{prelude::*, *};
use gpui_kit::component::input::{Input, InputState};
use std::path::{Path, PathBuf};
#[derive(Clone)]
pub struct Tree {
    path: PathBuf,
    branch: String,
    primary: bool,
    locked: bool,
}
impl Tree {
    fn label(&self) -> String {
        format!(
            "{} · {}{}{}",
            self.branch,
            self.path.display(),
            if self.primary { " · primary" } else { "" },
            if self.locked { " · locked" } else { "" }
        )
    }
}
pub fn list(root: &Path) -> Result<Vec<Tree>> {
    let raw = run(root, &["worktree", "list", "--porcelain", "-z"])?;
    let mut trees: Vec<Tree> = Vec::new();
    for field in std::str::from_utf8(&raw)?.split('\0') {
        if let Some(path) = field.strip_prefix("worktree ") {
            trees.push(Tree {
                path: path.into(),
                branch: "detached".into(),
                primary: trees.is_empty(),
                locked: false,
            });
        } else if let Some(t) = trees.last_mut() {
            if let Some(b) = field.strip_prefix("branch refs/heads/") {
                t.branch = b.into()
            } else if field == "locked" || field.starts_with("locked ") {
                t.locked = true;
            }
        }
    }
    Ok(trees)
}
fn create(root: &Path, branch: &str, base: &str, dest: &Path, existing: bool) -> Result<()> {
    ensure!(dest.is_absolute(), "Destination must be absolute");
    ensure!(
        !branch.starts_with('-')
            && !branch.is_empty()
            && text(root, &["check-ref-format", "--branch", branch])? == branch,
        "Invalid branch"
    );
    let path = dest.to_str().context("Invalid destination")?;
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
        .context("Worktree changed; refresh first")?;
    ensure!(
        !current.primary && !current.locked,
        "Primary or locked worktree cannot be removed"
    );
    ensure!(
        run(
            &current.path,
            &["status", "--porcelain=v1", "-z", "--untracked-files=all"]
        )?
        .is_empty(),
        "Worktree contains changes or untracked files"
    );
    run(
        root,
        &[
            "worktree",
            "remove",
            "--",
            current.path.to_str().context("Invalid path")?,
        ],
    )?;
    Ok(())
}
pub struct Trees {
    pub open: bool,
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
            rows: Vec::new(),
            branch: cx.new(|cx| InputState::new(w, cx).placeholder("Branch name")),
            base: cx.new(|cx| InputState::new(w, cx).placeholder("Base (HEAD)")),
            dest: cx
                .new(|cx| InputState::new(w, cx).placeholder("Destination (sibling by default)")),
            existing: false,
            owner,
        }
    }
}
impl Review {
    pub fn trees_view(&self, cx: &Context<Self>) -> Div {
        let mut view = div().flex().flex_col().gap_1();
        let Some(repo) = &self.repo else { return view };
        let ts = &self.trees;
        let mut form = div()
            .flex()
            .gap_1()
            .items_center()
            .child(action(
                "branch-mode",
                if ts.existing {
                    "Existing branch"
                } else {
                    "New branch"
                },
                cx.listener(|v, _, _, cx| {
                    v.trees.existing = !v.trees.existing;
                    cx.notify()
                }),
            ))
            .child(div().w(px(170.)).child(Input::new(&ts.branch)));
        if !ts.existing {
            form = form.child(div().w(px(140.)).child(Input::new(&ts.base)));
        }
        form = form
            .child(div().w(px(290.)).child(Input::new(&ts.dest)))
            .child(action(
                "create-tree",
                "Create worktree…",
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
                        format!("Existing branch: {branch}")
                    } else {
                        format!("New branch: {branch}\nBase: {base}")
                    };
                    confirm(
                        "Create worktree?",
                        &format!("{detail}\nDestination: {}", dest.display()),
                        w,
                        cx,
                        move |v, _, cx| {
                            v.modify(cx, move || {
                                create(&root, &branch, &base, &dest, existing)?;
                                Ok(format!("Created {}", dest.display()))
                            });
                        },
                    );
                }),
            ));
        view = view.child(form);
        let mut rows = div().id("tree-list").max_h(px(180.)).overflow_y_scroll();
        for (i, tree) in ts.rows.iter().enumerate() {
            let path = tree.path.clone();
            let mut row = div().flex().gap_1().items_center().child(action(
                format!("open-tree-{i}"),
                tree.label(),
                cx.listener(move |v, _, _, cx| {
                    if !v.busy {
                        let _ = v.trees.owner.update(cx, |p, cx| p.choose(path.clone(), cx));
                    }
                }),
            ));
            if !tree.primary && !tree.locked {
                let target = tree.clone();
                let root = repo.root.clone();
                row = row.child(action(
                    format!("remove-tree-{i}"),
                    "Remove…",
                    cx.listener(move |v, _, w, cx| {
                        if v.busy {
                            return;
                        }
                        let owner = v.trees.owner.clone();
                        let Some(p) = owner.upgrade() else { return };
                        let in_use = p.read(cx).uses_folder(&target.path);
                        if in_use {
                            v.info = "Cannot remove a worktree with an active session".into();
                            cx.notify();
                            return;
                        }
                        let detail = format!(
                            "Remove {}\nBranch {} will be kept.",
                            target.path.display(),
                            target.branch
                        );
                        let root = root.clone();
                        let target = target.clone();
                        confirm("Remove clean worktree?", &detail, w, cx, move |v, _, cx| {
                            if p.read(cx).uses_folder(&target.path) {
                                v.info = "Cannot remove a worktree with an active session".into();
                                cx.notify();
                                return;
                            }
                            p.update(cx, |p, _| p.removing = Some(target.path.clone()));
                            let original = v.trees.rows.first().map(|t| t.path.clone());
                            let path = target.path.clone();
                            v.busy = true;
                            let task = cx.background_spawn(async move { remove(&root, &target) });
                            cx.spawn(async move |this, cx| {
                                let result = task.await;
                                let ok = result.is_ok();
                                let _ = owner.update(cx, |p, cx| {
                                    p.removing = None;
                                    if ok && p.directory.starts_with(&path) {
                                        if let Some(orig) = original {
                                            p.choose(orig, cx);
                                        }
                                    }
                                });
                                let _ = this.update(cx, |v, cx| {
                                    v.info = result
                                        .map(|_| "Worktree removed; branch kept".to_string())
                                        .unwrap_or_else(|e| e.to_string());
                                    v.busy = false;
                                    v.refresh(cx);
                                });
                            })
                            .detach();
                            cx.notify();
                        });
                    }),
                ));
            }
            rows = rows.child(row);
        }
        view.child(rows)
    }
}
impl Phoenix {
    pub fn uses_folder(&self, path: &Path) -> bool {
        let inside = |p: &Path| {
            p.ancestors()
                .any(|a| same_file::is_same_file(a, path).unwrap_or(true))
        };
        self.session
            .as_ref()
            .is_some_and(|s| s.exit.lock().unwrap().is_none() && inside(&self.directory))
            || self
                .tabs
                .iter()
                .any(|t| t.session.exit.lock().unwrap().is_none() && inside(&t.folder))
    }
}
