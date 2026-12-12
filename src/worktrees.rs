//! Git worktrees of the projects in the rail: listing, the "Criar worktree" dialog and
//! removal. Naming follows Orca: the name becomes the folder and the branch, and a new
//! branch starts from a base that defaults to the remote's default branch.
use crate::{
    Phoenix,
    dialog::{self, Tone},
    modal::confirm,
    repository::{checkout_guard, run, text},
    tabs::{Content, RemovalPlan, RemovalTarget},
    theme::*,
    workspace::folder_name,
};
use anyhow::{Context as _, Result, bail, ensure};
use gpui::{prelude::*, *};
use gpui_kit::component::{
    Disableable, IndexPath,
    button::{Button, ButtonVariants},
    input::{Input, InputEvent, InputState},
    searchable_list::SearchableVec,
    select::{Select, SelectState},
};
use rfd::AsyncFileDialog;
use std::{
    collections::HashSet,
    env, fs, io,
    path::{Path, PathBuf},
};

#[derive(Clone)]
pub struct Tree {
    pub(crate) path: PathBuf,
    /// The project's folder in this worktree: the worktree itself, or, for a project
    /// registered by a subfolder of the checkout, that subfolder at the same place in it.
    pub(crate) folder: PathBuf,
    pub(crate) branch: Option<String>,
    pub(crate) primary: bool,
    /// Locked in Git (`git worktree lock`), with its reason, empty when none was given.
    pub(crate) lock: Option<String>,
}

/// Keep the last known rows navigable, but use them for ownership only after a
/// successful current listing. Replacing or dropping the task retires stale replies.
#[derive(Default)]
pub(crate) struct ProjectListing {
    pub(crate) trees: Vec<Tree>,
    pub(crate) current: bool,
    load: Option<Task<()>>,
}

impl ProjectListing {
    pub(crate) fn finish(&mut self, result: Option<Vec<Tree>>) {
        self.current = result.is_some();
        if let Some(trees) = result { self.trees = trees; }
    }
}

fn list_project(root: &Path) -> Option<Vec<Tree>> {
    if let Ok(trees) = list(root).and_then(|trees| in_subfolder(root, trees)) { return Some(trees); }
    // A plain folder is a conclusive empty listing. An inaccessible or broken
    // checkout (including a .git file or a bare repo) is not. Never infer absence
    // from localized Git stderr or an error other than a missing marker.
    let missing = |path: PathBuf| fs::symlink_metadata(path).is_err_and(|e| e.kind() == io::ErrorKind::NotFound);
    (env::var_os("GIT_DIR").is_none() && root.is_dir()
        && root.ancestors().all(|dir| missing(dir.join(".git")) && missing(dir.join("HEAD"))))
        .then(Vec::new)
}

/// Sibling projects registered by subfolders of one checkout each open their own
/// subfolder in every worktree instead of sharing the checkout's row.
fn in_subfolder(root: &Path, mut trees: Vec<Tree>) -> Result<Vec<Tree>> {
    let prefix = subfolder(root)?;
    if !prefix.is_empty() {
        for tree in &mut trees {
            tree.folder = tree.path.join(&prefix);
        }
    }
    Ok(trees)
}

/// Where `root` sits inside its checkout, with Windows separators; empty at the top.
fn subfolder(root: &Path) -> Result<String> {
    Ok(text(root, &["rev-parse", "--show-prefix"])?.trim_end_matches('/').replace('/', "\\"))
}

pub fn list(root: &Path) -> Result<Vec<Tree>> {
    let raw = run(root, &["worktree", "list", "--porcelain", "-z"])?;
    let mut trees: Vec<Tree> = Vec::new();
    for field in std::str::from_utf8(&raw)?.split('\0') {
        if let Some(path) = field.strip_prefix("worktree ") {
            // Git prints forward slashes; the rest of the IDE shows Windows paths.
            let path = PathBuf::from(path.replace('/', "\\"));
            trees.push(Tree {
                folder: path.clone(),
                path,
                branch: None,
                primary: trees.is_empty(),
                lock: None,
            });
        } else if let Some(t) = trees.last_mut() {
            if let Some(b) = field.strip_prefix("branch refs/heads/") {
                t.branch = Some(b.into())
            } else if field == "locked" {
                t.lock = Some(String::new());
            } else if let Some(reason) = field.strip_prefix("locked ") {
                t.lock = Some(reason.to_owned());
            }
        }
    }
    Ok(trees)
}

/// Letters, digits, `.`, `_` and `-` survive; any other run becomes one `-`, as in Orca.
fn sanitize(segment: &str) -> String {
    let mut out = String::new();
    for c in segment.trim().chars() {
        let c = if c.is_alphanumeric() || matches!(c, '.' | '_' | '-') {
            c
        } else {
            '-'
        };
        if (c == '-' || c == '.') && out.ends_with(c) {
            continue;
        }
        out.push(c);
    }
    out.trim_matches(['.', '-']).to_owned()
}

/// The folder and branch a worktree name produces. Branches keep `/` groups.
fn names(name: &str) -> Result<(String, String)> {
    let folder = sanitize(name);
    ensure!(!folder.is_empty(), "Use letras ou números no nome da worktree.");
    let stem = folder.split('.').next().unwrap_or_default().to_ascii_uppercase();
    let device = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.len() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.as_bytes()[3].is_ascii_digit());
    ensure!(!device, "{folder} é um nome reservado do Windows.");
    let branch = name
        .split('/')
        .map(sanitize)
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("/");
    Ok((folder, branch))
}

/// `<base>\<project>\<worktree>`, where `base` is the preference (`%USERPROFILE%\phoenix`
/// by default).
fn default_location(base: &Path, project: &Path, folder: &str) -> PathBuf {
    base.join(folder_name(project)).join(folder)
}

/// Branches a worktree may start from, and the one Orca would pick: the remote's
/// default branch, then main or master, then the current branch.
fn bases(root: &Path) -> Result<(Vec<String>, Option<String>)> {
    let raw = text(
        root,
        &[
            "for-each-ref",
            "--format=%(refname)%00%(symref)",
            "refs/heads",
            "refs/remotes",
        ],
    )?;
    let mut refs = Vec::new();
    let mut origin_head = None;
    for line in raw.lines() {
        let Some((name, target)) = line.split_once('\0') else {
            continue;
        };
        if !target.is_empty() {
            if name == "refs/remotes/origin/HEAD" {
                origin_head = target.strip_prefix("refs/remotes/").map(str::to_owned);
            }
            continue;
        }
        if let Some(short) = name
            .strip_prefix("refs/heads/")
            .or_else(|| name.strip_prefix("refs/remotes/"))
        {
            refs.push(short.to_owned());
        }
    }
    let present = |name: &str| refs.iter().any(|r| r == name);
    let default = origin_head
        .filter(|r| present(r))
        .or_else(|| {
            ["origin/main", "origin/master", "main", "master"]
                .into_iter()
                .find(|r| present(r))
                .map(str::to_owned)
        })
        .or_else(|| text(root, &["symbolic-ref", "--quiet", "--short", "HEAD"]).ok())
        .or_else(|| refs.first().cloned());
    Ok((refs, default))
}

fn create(root: &Path, name: &str, base: &str, dest: &Path) -> Result<()> {
    let (_, branch) = names(name)?;
    ensure!(
        dest.is_absolute(),
        "Informe o local com o caminho completo, como C:\\pasta."
    );
    ensure!(!dest.exists(), "{} já existe.", dest.display());
    ensure!(
        text(root, &["check-ref-format", "--branch", &branch]).is_ok_and(|b| b == branch),
        "Nome de branch inválido: {branch}"
    );
    if run(
        root,
        &["show-ref", "--verify", "--quiet", &format!("refs/heads/{branch}")],
    )
    .is_ok()
    {
        bail!("A branch {branch} já existe. Escolha outro nome.");
    }
    // Like Orca, a remote base starts from the remote's latest state when it is reachable.
    if let Some((remote, remote_branch)) = base.split_once('/')
        && text(root, &["remote"])?.lines().any(|r| r == remote)
    {
        let _ = run(root, &["fetch", "--no-tags", "--quiet", remote, remote_branch]);
    }
    let commit = text(
        root,
        &[
            "rev-parse",
            "--verify",
            "--end-of-options",
            &format!("{base}^{{commit}}"),
        ],
    )
    .with_context(|| format!("Base inválida: {base}"))?;
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("Não foi possível criar {}", parent.display()))?;
    }
    let path = dest.to_str().context("Local inválido.")?;
    let _guard = checkout_guard(root)?;
    run(root, &["worktree", "add", "-b", &branch, "--", path, &commit])?;
    Ok(())
}

fn remove(root: &Path, target: &Tree) -> Result<()> {
    let _guard = checkout_guard(root)?;
    crate::files::with_recovery_guard(|| remove_checked(root, target))
}

fn remove_checked(root: &Path, target: &Tree) -> Result<()> {
    let current = list(root)?
        .into_iter()
        .find(|t| t.path == target.path && t.branch == target.branch)
        .context("A worktree mudou. Atualize a lista antes de removê-la.")?;
    ensure!(!current.primary, "A worktree principal não pode ser removida.");
    ensure!(
        run(
            &current.path,
            &["status", "--porcelain=v1", "-z", "--untracked-files=all"]
        )?
        .is_empty(),
        "A worktree contém alterações ou arquivos não rastreados."
    );
    if let Some(marker) = crate::files::pending_recovery(&current.path)
        .context("Não foi possível verificar as recuperações desta worktree.")? {
        anyhow::bail!(
            "Há uma recuperação pendente em {}. Restaure o arquivo ou descarte a recuperação antes de remover a worktree.",
            marker.display()
        );
    }
    let path = current.path.to_str().context("Caminho inválido.")?;
    // The user confirmed removing a locked worktree; Git refuses it until it is unlocked.
    if current.lock.is_some() {
        run(root, &["worktree", "unlock", "--", path])?;
    }
    let removed = run(root, &["worktree", "remove", "--", path]);
    if removed.is_err() && let Some(reason) = &current.lock {
        let mut lock = vec!["worktree", "lock"];
        if !reason.is_empty() {
            lock.extend(["--reason", reason]);
        }
        lock.extend(["--", path]);
        let _ = run(root, &lock);
    }
    removed.map(drop)
}

/// Drop Git's record of a linked worktree whose folder is gone; nothing else changes.
fn forget_missing(root: &Path, target: &Tree) -> Result<()> {
    let _guard = checkout_guard(root)?;
    let current = list(root)?
        .into_iter()
        .find(|t| t.path == target.path)
        .context("A worktree mudou. Atualize a lista antes de removê-la.")?;
    ensure!(!current.primary, "A worktree principal não pode ser removida.");
    ensure!(
        fs::symlink_metadata(&current.path).is_err_and(|e| e.kind() == io::ErrorKind::NotFound),
        "A pasta da worktree existe de novo. Atualize a lista antes de removê-la."
    );
    if current.lock.is_some() {
        let path = current.path.to_str().context("Caminho inválido.")?;
        run(root, &["worktree", "unlock", "--", path])?;
    }
    // Prune only drops records whose folder is gone, as this one's is.
    run(root, &["worktree", "prune"])?;
    Ok(())
}

/// The open "Criar worktree" dialog.
pub struct Creator {
    project: PathBuf,
    name: Entity<InputState>,
    location: Entity<InputState>,
    base: Entity<SelectState<SearchableVec<SharedString>>>,
    /// The location follows the name until the user edits or picks it.
    custom_location: bool,
    loading: bool,
    busy: bool,
    error: Option<String>,
    _events: Vec<Subscription>,
}

impl Phoenix {
    fn worktree_removal_plan(&mut self, target: &RemovalTarget, outside: &HashSet<PathBuf>, cx: &mut Context<Self>) -> Option<RemovalPlan> {
        let result = if self.removing.is_some() {
            Err("Aguarde a remoção da outra worktree.".into())
        } else if self.sessions_to_stop(cx, |dir| !outside.contains(dir)).next().is_some() {
            Err("Encerre as sessões desta worktree antes de removê-la.".into())
        } else {
            self.plan_removal(target, cx)
        };
        match result {
            Ok(plan) => Some(plan),
            Err(message) => {
                self.notice = message;
                cx.notify();
                None
            }
        }
    }

    /// Read a project's worktrees in the background; the rail keeps the last listing meanwhile.
    pub fn load_trees(&mut self, root: PathBuf, cx: &mut Context<Self>) {
        let task = cx.background_spawn({
            let root = root.clone();
            async move { list_project(&root) }
        });
        let listing = self.project_trees.entry(root.clone()).or_default();
        listing.current = false;
        listing.load = Some(cx.spawn(async move |this, cx| {
            let listing = task.await;
            let _ = this.update(cx, |v, cx| {
                if let Some(project) = v.project_trees.get_mut(&root) {
                    project.finish(listing);
                    cx.notify();
                }
            });
        }));
    }

    // The caller added or removed a worktree from this registered project's rail.
    fn reload_trees_holding(&mut self, folder: &Path, cx: &mut Context<Self>) {
        let primary = self.project_trees.get(folder).and_then(|listing| listing.trees.first())
            .map(|tree| tree.path.clone());
        self.reload_checkout_trees(folder, primary.as_deref().unwrap_or(folder), cx);
    }

    /// Subfolders may share this checkout, but a separately initialized nested
    /// repository has its own branch and must not refresh its containing project.
    pub(crate) fn reload_checkout_trees(&mut self, folder: &Path, checkout: &Path, cx: &mut Context<Self>) {
        for index in 0..self.prefs.folders.len() {
            let root = &self.prefs.folders[index];
            if root == folder || self.project_trees.get(root)
                .is_some_and(|listing| listing.trees.iter().any(|t| t.path == checkout))
            {
                self.load_trees(root.clone(), cx);
            }
        }
    }

    pub fn load_all_trees(&mut self, cx: &mut Context<Self>) {
        for root in self.prefs.folders.clone() {
            self.load_trees(root, cx);
        }
    }

    pub fn open_creator(&mut self, project: PathBuf, w: &mut Window, cx: &mut Context<Self>) {
        let name = cx.new(|cx| InputState::new(w, cx).placeholder("Nome da worktree"));
        let location = cx.new(|cx| {
            let mut s = InputState::new(w, cx);
            let path = default_location(&self.prefs.worktree_base(), &project, "");
            s.set_value(path.display().to_string(), w, cx);
            s
        });
        let base = cx.new(|cx| {
            SelectState::new(SearchableVec::new(Vec::<SharedString>::new()), None, w, cx)
                .searchable(true)
        });
        let events = vec![
            cx.subscribe_in(&name, w, |v, _, e: &InputEvent, w, cx| match e {
                InputEvent::Change => v.follow_name(w, cx),
                InputEvent::PressEnter { .. } => v.create_tree(w, cx),
                _ => {}
            }),
            cx.subscribe_in(&location, w, |v, _, e: &InputEvent, w, cx| match e {
                // set_value never reports a change, so this is the user typing.
                InputEvent::Change => {
                    if let Some(c) = &mut v.creator {
                        c.custom_location = true;
                    }
                }
                InputEvent::PressEnter { .. } => v.create_tree(w, cx),
                _ => {}
            }),
        ];
        let task = cx.background_spawn({
            let root = project.clone();
            async move { bases(&root) }
        });
        let asked = project.clone();
        cx.spawn_in(w, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |v, w, cx| {
                let Some(c) = v.creator.as_mut().filter(|c| c.project == asked) else {
                    return;
                };
                c.loading = false;
                match result {
                    Ok((refs, default)) => {
                        let selected = default
                            .and_then(|d| refs.iter().position(|r| *r == d))
                            .map(IndexPath::new);
                        let items: Vec<SharedString> = refs.into_iter().map(Into::into).collect();
                        c.base.update(cx, |s, cx| {
                            s.set_items(SearchableVec::new(items), w, cx);
                            s.set_selected_index(selected, w, cx);
                        });
                    }
                    Err(e) => c.error = Some(format!("Não foi possível listar as branches: {e:#}")),
                }
                cx.notify();
            });
        })
        .detach();
        name.update(cx, |s, cx| s.focus(w, cx));
        self.creator = Some(Creator {
            project,
            name,
            location,
            base,
            custom_location: false,
            loading: true,
            busy: false,
            error: None,
            _events: events,
        });
        cx.notify();
    }

    fn close_creator(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.creator.take().is_some() {
            w.focus(&self.workspace_focus, cx);
            cx.notify();
        }
    }

    fn follow_name(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(c) = &self.creator else { return };
        if c.custom_location {
            return;
        }
        let folder = names(&c.name.read(cx).value())
            .map(|(folder, _)| folder)
            .unwrap_or_default();
        let path = default_location(&self.prefs.worktree_base(), &c.project, &folder);
        let path = path.display().to_string();
        c.location.update(cx, |s, cx| s.set_value(path, w, cx));
    }

    fn pick_location(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let picker = AsyncFileDialog::new()
            .set_parent(w)
            .set_title("Onde salvar a worktree");
        cx.spawn_in(w, async move |this, cx| {
            let Some(folder) = picker.pick_folder().await else {
                return;
            };
            let _ = this.update_in(cx, |v, w, cx| {
                let Some(c) = &mut v.creator else { return };
                let name = names(&c.name.read(cx).value()).map(|(folder, _)| folder);
                let path = match name {
                    Ok(name) => folder.path().join(name),
                    Err(_) => folder.path().to_path_buf(),
                };
                c.custom_location = true;
                c.location
                    .update(cx, |s, cx| s.set_value(path.display().to_string(), w, cx));
            });
        })
        .detach();
    }

    fn create_tree(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(c) = &mut self.creator else { return };
        if c.busy {
            return;
        }
        let name = c.name.read(cx).value().to_string();
        let dest = PathBuf::from(c.location.read(cx).value().trim());
        let base = c.base.read(cx).selected_value().cloned();
        let problem = if name.trim().is_empty() {
            Some("Dê um nome à worktree.")
        } else if base.is_none() {
            Some("Escolha a branch base.")
        } else {
            None
        };
        if let Some(problem) = problem {
            c.error = Some(problem.into());
            cx.notify();
            return;
        }
        let base = base.unwrap_or_default();
        c.busy = true;
        c.error = None;
        let root = c.project.clone();
        let task = cx.background_spawn({
            let root = root.clone();
            async move {
                create(&root, &name, &base, &dest)?;
                // A project registered by a subfolder opens that subfolder in the new worktree.
                Ok::<_, anyhow::Error>(match subfolder(&root) {
                    Ok(prefix) if !prefix.is_empty() => dest.join(prefix),
                    _ => dest,
                })
            }
        });
        cx.spawn_in(w, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |v, w, cx| {
                match result {
                    Ok(path) => {
                        v.close_creator(w, cx);
                        v.collapsed_projects.remove(&root);
                        v.reload_trees_holding(&root, cx);
                        v.choose(path, w, cx);
                    }
                    Err(e) => {
                        if let Some(c) = &mut v.creator {
                            c.busy = false;
                            c.error = Some(format!("{e:#}"));
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Ask, then remove a clean linked worktree; its branch stays. A worktree whose
    /// folder is gone only loses Git's record of it.
    pub fn remove_tree(&mut self, root: PathBuf, tree: Tree, w: &mut Window, cx: &mut Context<Self>) {
        // A parked session can be on a disconnected share. Never resolve its
        // directory in the window thread; an unknown/new session is not safe to stop.
        let sessions: Vec<_> = self.tab_groups().filter(|(_, tabs)| tabs.iter().any(|tab|
            matches!(tab.content, Content::Terminal(_) | Content::Chat { .. })))
            .map(|(dir, _)| dir.to_owned()).collect();
        let path = tree.path.clone();
        let resolve = cx.background_spawn(async move {
            if fs::symlink_metadata(&path).is_err_and(|e| e.kind() == io::ErrorKind::NotFound) {
                return Ok(None);
            }
            let target = RemovalTarget::resolve(&path)?;
            let outside = sessions.into_iter().filter(|dir| target.excludes_folder(dir)).collect();
            Ok::<_, io::Error>(Some((target, outside)))
        });
        let current = self.directory.clone();
        cx.spawn_in(w, async move |this, cx| {
            let result = resolve.await;
            let _ = this.update_in(cx, |view, w, cx| {
                if view.directory != current || !view.prefs.folders.contains(&root) { return; }
                match result {
                    Ok(Some((target, outside))) => view.confirm_tree_removal(root, tree, target, outside, w, cx),
                    Ok(None) => view.confirm_missing_removal(root, tree, w, cx),
                    Err(e) => {
                        view.notice = format!("Não foi possível conferir a worktree: {e}");
                        cx.notify();
                    }
                }
            });
        }).detach();
    }

    fn confirm_missing_removal(&mut self, root: PathBuf, tree: Tree, w: &mut Window, cx: &mut Context<Self>) {
        let detail = format!(
            "{}\nA pasta não existe mais. Só o registro dela no Git será apagado.",
            tree.path.display()
        );
        confirm("Remover worktree?", &detail, "Remover", true, w, cx, move |_, w, cx| {
            let task = cx.background_spawn({
                let root = root.clone();
                async move { forget_missing(&root, &tree) }
            });
            cx.spawn_in(w, async move |this, cx| {
                let result = task.await;
                let _ = this.update(cx, |v, cx| {
                    if let Err(e) = result {
                        v.notice = format!("Não foi possível remover a worktree: {e:#}");
                    }
                    v.reload_trees_holding(&root, cx);
                    cx.notify();
                });
            })
            .detach();
        });
    }

    fn confirm_tree_removal(&mut self, root: PathBuf, tree: Tree, target: RemovalTarget, outside: HashSet<PathBuf>, w: &mut Window, cx: &mut Context<Self>) {
        if self.worktree_removal_plan(&target, &outside, cx).is_none() {
            return;
        }
        let mut detail = tree.path.display().to_string();
        if let Some(branch) = &tree.branch {
            detail.push_str(&format!("\nA branch {branch} será mantida."));
        }
        if let Some(reason) = &tree.lock {
            detail.push_str("\nEla está bloqueada no Git");
            if !reason.is_empty() {
                detail.push_str(&format!(" ({reason})"));
            }
            detail.push_str(". Outro programa, como o Orca, pode estar usando-a.");
        }
        confirm(
            "Remover worktree?",
            &detail,
            "Remover",
            true,
            w,
            cx,
            move |v, w, cx| {
                let Some(plan) = v.worktree_removal_plan(&target, &outside, cx) else { return; };
                let path = tree.path.clone();
                v.removing = Some(path.clone());
                let task = cx.background_spawn({
                    let root = root.clone();
                    async move { remove(&root, &tree) }
                });
                cx.spawn_in(w, async move |this, cx| {
                    let result = task.await;
                    let _ = this.update_in(cx, |v, w, cx| {
                        v.removing = None;
                        match result {
                            Ok(()) => {
                                v.documents_removed(&plan, w, cx);
                                let pending = v.prefs.pending_agents.len();
                                v.prefs.pending_agents.retain(|dir, _| !dir.starts_with(&path));
                                if pending != v.prefs.pending_agents.len() { v.persist(); }
                                // Keep a group reachable if editing or saving raced Git.
                                if v.directory.starts_with(&path)
                                    && !v.tabs.iter().any(|t| t.unsaved_path(cx).is_some())
                                {
                                    v.choose_fallback(root.clone(), w, cx);
                                }
                                v.parked.retain(|dir, group| {
                                    !dir.starts_with(&path) || group.items.iter().any(|t| t.unsaved_path(cx).is_some())
                                });
                            }
                            Err(e) => {
                                v.notice = format!("Não foi possível remover a worktree: {e:#}")
                            }
                        }
                        v.reload_trees_holding(&root, cx);
                        cx.notify();
                    });
                })
                .detach();
            },
        );
    }

    /// The scrim and "Criar worktree" dialog while it is open.
    pub fn creator_overlay(&self, cx: &Context<Self>) -> Option<Stateful<Div>> {
        let c = self.creator.as_ref()?;
        let base = dialog::well(Select::new(&c.base))
            .placeholder(if c.loading {
                "Carregando branches…"
            } else {
                "Escolha uma branch"
            })
            .search_placeholder("Filtrar branches")
            .menu_max_h(px(260.))
            .accessibility_label("Branch base");
        let pick = dialog::well(div())
            .id("worktree-location-pick")
            .role(Role::Button)
            .aria_label("Escolher pasta")
            .size(px(36.))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .hover(|s| s.bg(rgb(palette().selected)))
            .on_click(cx.listener(|v, _, w, cx| v.pick_location(w, cx)))
            .child(
                svg()
                    .path("icons/folder-open.svg")
                    .size(px(15.))
                    .text_color(rgb(palette().muted)),
            );
        let location = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(div().flex_1().min_w_0().child(dialog::well(Input::new(&c.location))))
            .child(pick);
        let panel = div()
            .id("worktree-dialog")
            .role(Role::Dialog)
            .aria_label("Criar worktree")
            .on_key_down(cx.listener(|v, e: &KeyDownEvent, w, cx| {
                let k = &e.keystroke;
                let m = &k.modifiers;
                if k.key == "escape" && !m.control && !m.alt && !m.shift {
                    v.close_creator(w, cx);
                } else if k.key == "enter" && m.control {
                    v.create_tree(w, cx);
                } else {
                    return;
                }
                cx.stop_propagation();
            }))
            .w_full()
            .max_w(px(500.))
            .child(
                dialog::surface(px(500.))
                    .child(dialog::header(
                        "icons/git-branch-plus.svg",
                        Tone::Accent,
                        "Criar worktree",
                        format!("Uma nova branch em outra pasta de {}.", self.prefs.project_name(&c.project)),
                        Some(Box::new(cx.listener(|v, _, w, cx| v.close_creator(w, cx)))),
                    ))
                    .child(
                        dialog::body()
                            .child(dialog::field("Nome", dialog::well(Input::new(&c.name))))
                            .child(dialog::field("Criar a partir de", base))
                            .child(dialog::field("Local", location))
                            .when_some(c.error.clone(), |d, error| d.child(dialog::error(error))),
                    )
                    .child(
                        dialog::footer()
                            .child(
                                Button::new("worktree-cancel")
                                    .ghost()
                                    .label("Cancelar")
                                    .cursor_pointer()
                                    .on_click(cx.listener(|v, _, w, cx| v.close_creator(w, cx))),
                            )
                            .child(
                                Button::new("worktree-create")
                                    .primary()
                                    .label(if c.busy { "Criando…" } else { "Criar" })
                                    .accessibility_label("Criar worktree (Ctrl+Enter)")
                                    .disabled(c.busy)
                                    .cursor_pointer()
                                    .on_click(cx.listener(|v, _, w, cx| v.create_tree(w, cx))),
                            ),
                    ),
            );
        Some(
            div()
                .id("worktree-scrim")
                .absolute()
                .inset_0()
                .occlude()
                .flex()
                .items_center()
                .justify_center()
                .p_4()
                .bg(rgba(palette().scrim))
                .child(panel),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{forget_missing, list, list_project, names, remove, run};
    use anyhow::Result;
    use std::fs;

    fn repository() -> Result<tempfile::TempDir> {
        let repo = tempfile::tempdir()?;
        crate::repository::init(repo.path())?;
        run(repo.path(), &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "--allow-empty", "-m", "x"])?;
        Ok(repo)
    }

    #[test]
    fn a_locked_worktree_is_removed_and_keeps_its_branch() -> Result<()> {
        let (repo, place) = (repository()?, tempfile::tempdir()?);
        let (root, folder) = (repo.path(), place.path().join("locked"));
        run(root, &["worktree", "add", "-b", "kept", "--", folder.to_str().unwrap(), "HEAD"])?;
        run(root, &["worktree", "lock", "--reason", "outro programa", "--", folder.to_str().unwrap()])?;
        let tree = list(root)?.into_iter().find(|t| !t.primary).unwrap();
        assert_eq!(tree.lock.as_deref(), Some("outro programa"));
        remove(root, &tree)?;
        assert!(!folder.exists());
        assert_eq!(list(root)?.len(), 1);
        run(root, &["show-ref", "--verify", "--quiet", "refs/heads/kept"])?;
        Ok(())
    }

    #[test]
    fn a_worktree_whose_folder_is_gone_loses_only_its_record() -> Result<()> {
        let (repo, place) = (repository()?, tempfile::tempdir()?);
        let (root, folder) = (repo.path(), place.path().join("preparing"));
        run(root, &["worktree", "add", "--detach", "--", folder.to_str().unwrap(), "HEAD"])?;
        run(root, &["worktree", "lock", "--reason", "orca-create-preparation", "--", folder.to_str().unwrap()])?;
        let tree = list(root)?.into_iter().find(|t| !t.primary).unwrap();
        assert!(forget_missing(root, &tree).is_err(), "a folder that still exists is not forgotten");
        fs::remove_dir_all(&folder)?;
        forget_missing(root, &tree)?;
        assert_eq!(list(root)?.len(), 1);
        Ok(())
    }

    #[test]
    fn sibling_subfolders_of_one_checkout_open_their_own_folder_in_every_worktree() -> Result<()> {
        let (repo, place) = (tempfile::tempdir()?, tempfile::tempdir()?);
        let root = repo.path();
        crate::repository::init(root)?;
        for dir in ["vps", "Datapack"] {
            fs::create_dir(root.join(dir))?;
            fs::write(root.join(dir).join("readme.txt"), dir)?;
        }
        run(root, &["add", "."])?;
        run(root, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-m", "x"])?;
        let linked = place.path().join("feature");
        run(root, &["worktree", "add", "-b", "feature", "--", linked.to_str().unwrap(), "HEAD"])?;
        let checkouts: Vec<_> = list(root)?.into_iter().map(|t| t.path).collect();
        let folders = |project: &str| -> Vec<_> {
            list_project(&root.join(project)).unwrap().into_iter().map(|t| t.folder).collect()
        };
        assert_eq!(folders("vps"), checkouts.iter().map(|c| c.join("vps")).collect::<Vec<_>>());
        assert_eq!(folders("Datapack"), checkouts.iter().map(|c| c.join("Datapack")).collect::<Vec<_>>());
        assert!(list_project(root).unwrap().iter().all(|t| t.folder == t.path), "the checkout itself is unchanged");
        Ok(())
    }

    #[test]
    fn names_become_folders_and_branches_like_orca() {
        assert_eq!(
            names("  Fix login: tela nova!  ").unwrap(),
            ("Fix-login-tela-nova".into(), "Fix-login-tela-nova".into())
        );
        assert_eq!(
            names("feat/Ação rápida").unwrap(),
            ("feat-Ação-rápida".into(), "feat/Ação-rápida".into())
        );
        assert_eq!(names("..a..b..").unwrap().0, "a.b");
        assert!(names("  ?! ").is_err());
        assert!(names("con").is_err());
        assert!(names("com1.txt").is_err());
        assert_eq!(names("console").unwrap().0, "console");
    }
}
