//! The Git panel: branch state, prepared and working-tree changes with line counts,
//! the changes committed on the branch, commit and publish.
//!
//! Refreshing follows file-system activity the way Orca's source control does: a change
//! arms one short nudge (a burst of writes never postpones it), runs are spaced by a
//! minimum gap that grows with slow repositories, one trailing run follows activity
//! during a run, and a slow safety poll covers events the watcher missed. Nothing runs
//! while no Git consumer is shown.
use crate::{
    Phoenix,
    modal::confirm,
    repository::{self, Change, Snapshot, Stat},
    theme::{git_status, palette},
    workspace::{Entry, copy_with_check, copyable, menu_entry, pill, primary_action, wash},
};
use anyhow::Result;
use gpui::{prelude::*, *};
use gpui_kit::base::{A11yDisabledExt as _, Disableable};
use gpui_kit::component::{
    Icon, IconName, Sizable,
    button::{Button, ButtonVariants},
    menu::DropdownMenu,
    input::{Input, InputEvent, InputState},
    menu::{ContextMenuExt, PopupMenu},
    scroll::ScrollableElement,
    tooltip::Tooltip,
};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    ops::Range,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

mod branches;
mod history;
mod merge;

/// Coalesce one burst of writes (an editor's atomic save, a formatter) into one nudge.
const NUDGE_DELAY: Duration = Duration::from_millis(125);
/// Sustained activity never runs Git back to back.
const MIN_GAP: Duration = Duration::from_millis(1000);
/// Catch changes the watcher missed, such as an overflowed event queue.
const SAFETY_POLL: Duration = Duration::from_secs(60);

type Operation = Box<dyn FnOnce() -> Result<String> + Send>;

enum Write {
    Git(Operation),
    Checkout(Operation),
    /// The receiver holds the window context for a possible amend confirmation.
    Commit(async_channel::Sender<()>),
}

#[derive(Default)]
struct WriteQueue {
    jobs: VecDeque<Write>,
    failed: bool,
}

impl WriteQueue {
    /// A commit depends on all preceding writes. Keep independent writes in order.
    fn fail(&mut self) -> bool {
        self.failed = true;
        let before = self.jobs.len();
        self.jobs.retain(|job| !matches!(job, Write::Commit(_)));
        before != self.jobs.len()
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Section {
    Staged,
    Changes,
    Branch,
    /// The files of a commit opened in the Commits pane.
    History,
}

impl Section {
    fn title(self) -> &'static str {
        match self {
            Self::Staged => "Preparadas",
            Self::Changes => "Alterações",
            Self::Branch => "Commitado na branch",
            Self::History => "Commits",
        }
    }
    fn row_label(self) -> &'static str {
        match self {
            Self::Staged => "Preparada",
            Self::Changes => "Alteração",
            Self::Branch => "Na branch",
            Self::History => "No commit",
        }
    }
}

enum Row {
    Header(Section, usize),
    Change(Section, usize),
}

struct ChangeRows([(Section, Range<usize>, bool); 3]);

impl ChangeRows {
    fn len(&self) -> usize {
        self.0.iter().map(|(_, range, expanded)| {
            usize::from(!range.is_empty()) + if *expanded { range.len() } else { 0 }
        }).sum()
    }

    fn get(&self, mut index: usize) -> Option<Row> {
        for (section, range, expanded) in &self.0 {
            if range.is_empty() { continue; }
            if index == 0 { return Some(Row::Header(*section, range.len())); }
            index -= 1;
            if *expanded {
                if index < range.len() { return Some(Row::Change(*section, range.start + index)); }
                index -= range.len();
            }
        }
        None
    }
}

/// Thousands grouped the Brazilian way: 2.449.
fn grouped(n: u32) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push('.');
        }
        out.push(ch);
    }
    out
}

fn stat_label(stat: Stat) -> Div {
    div()
        .flex_none()
        .flex()
        .gap(px(4.))
        .text_size(px(12.))
        .when(stat.added > 0, |d| {
            d.child(div().text_color(rgb(palette().git_added)).child(format!("+{}", grouped(stat.added))))
        })
        .when(stat.deleted > 0, |d| {
            d.child(
                div()
                    .text_color(rgb(palette().git_deleted))
                    .child(format!("-{}", grouped(stat.deleted))),
            )
        })
}

pub struct Review {
    pub folder: PathBuf,
    pub(crate) repo: Option<Arc<Snapshot>>,
    owner: WeakEntity<Phoenix>,
    message: Entity<InputState>,
    more_focus: FocusHandle,
    selected: Option<Change>,
    pub(crate) info: String,
    visible: bool,
    window_active: bool,
    pub(crate) busy: bool,
    reading: bool,
    /// Git operations wait here and run one at a time, so clicks never get refused.
    queue: WriteQueue,
    /// The list shows the expected result of queued operations, not yet read from Git.
    predicted: bool,
    /// A commit has reserved a slot, including while its confirmation is open.
    commit_waiting: bool,
    /// A push is queued, running, or waiting for the snapshot to reflect its result.
    push_pending: bool,
    /// Keep a background result/draft available when the user returns to this project.
    unseen_result: bool,
    read_failed: bool,
    revision: u64,
    watcher: Option<notify::RecommendedWatcher>,
    /// While the folder has no repository: watches for `.git` appearing, as `git init`
    /// creates it from any terminal.
    awaiting: Option<notify::RecommendedWatcher>,
    /// The last read found no repository in the folder or its parents.
    uninitialized: bool,
    /// Activity arrived during a run; one trailing run follows it.
    pending: bool,
    /// A nudge is armed and will request a run when it fires.
    armed: bool,
    changes: u8,
    trees_changed: bool,
    /// A paced run is waiting for the minimum gap.
    scheduled: bool,
    last_finish: Option<Instant>,
    last_duration: Duration,
    collapsed: HashSet<Section>,
    /// The commit whose files the Commits pane lists.
    open_commit: Option<String>,
    /// Files of commits opened before; a commit never changes.
    commit_files: HashMap<String, Result<Vec<Change>, String>>,
    /// The next read starts over instead of reusing the last snapshot, as the refresh
    /// button asks.
    fresh: bool,
    /// The name field shown while creating a branch.
    new_branch: Option<Entity<InputState>>,
    /// The branch name was just copied; its check is showing.
    copied: bool,
    /// Scroll positions of the Changes and Commits lists.
    changes_scroll: UniformListScrollHandle,
    history_scroll: UniformListScrollHandle,
}

impl Review {
    pub fn new(
        folder: PathBuf,
        owner: WeakEntity<Phoenix>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let message = cx.new(|cx| InputState::new(w, cx).placeholder("Mensagem do commit"));
        // The composer frame shows focus; this view is cached, so focus changes must repaint it.
        let message_focus = message.read(cx).focus_handle(cx);
        cx.on_focus(&message_focus, w, |_, _, cx| cx.notify()).detach();
        cx.on_blur(&message_focus, w, |_, _, cx| cx.notify()).detach();
        cx.subscribe_in(&message, w, |v, _, event: &InputEvent, w, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                v.commit(w, cx);
            }
        })
        .detach();
        cx.observe_window_activation(w, |v, w, cx| {
            v.window_active = w.is_window_active();
            if v.window_active && v.visible && !v.busy {
                v.refresh(cx)
            }
        })
        .detach();
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(SAFETY_POLL).await;
                let Ok(()) = this.update(cx, |v, cx| {
                    if v.visible && v.window_active {
                        v.request(cx);
                    }
                }) else {
                    break;
                };
            }
        })
        .detach();
        Self {
            folder,
            owner,
            repo: None,
            message,
            more_focus: cx.focus_handle(),
            selected: None,
            info: String::new(),
            visible: false,
            window_active: w.is_window_active(),
            busy: false,
            reading: false,
            queue: WriteQueue::default(),
            predicted: false,
            commit_waiting: false,
            push_pending: false,
            unseen_result: false,
            read_failed: false,
            revision: 0,
            watcher: None,
            awaiting: None,
            uninitialized: false,
            pending: false,
            armed: false,
            scheduled: false,
            changes: 0,
            trees_changed: false,
            last_finish: None,
            last_duration: Duration::ZERO,
            collapsed: HashSet::from([Section::History]),
            open_commit: None,
            commit_files: HashMap::new(),
            fresh: false,
            new_branch: None,
            copied: false,
            changes_scroll: UniformListScrollHandle::new(),
            history_scroll: UniformListScrollHandle::new(),
        }
    }

    pub fn set_visible(&mut self, visible: bool, cx: &mut Context<Self>) {
        if self.visible == visible {
            return;
        }
        self.visible = visible;
        if visible {
            self.unseen_result = false;
            self.refresh(cx);
        } else {
            self.reload_parked_trees(cx);
            self.unseen_result |= self.queue.failed;
            if !self.busy && self.queue.jobs.is_empty() {
                self.predicted = false;
            }
            self.revision += 1;
            self.watcher = None;
            self.awaiting = None;
            self.pending = false;
        }
        cx.notify();
    }

    fn reload_parked_trees(&mut self, cx: &mut Context<Self>) {
        if !self.visible && std::mem::take(&mut self.trees_changed) && let Some(repo) = &self.repo {
            // A parked review may never take another snapshot. The project can
            // already be updating this review, so notify it outside that borrow.
            let owner = self.owner.clone();
            let folder = self.folder.clone();
            let checkout = repo.root.clone();
            cx.spawn(async move |_, cx| {
                let _ = owner.update(cx, |p, cx| p.reload_checkout_trees(&folder, &checkout, cx));
            }).detach();
        }
    }

    /// A file changed: arm one nudge unless one is already armed, so continuous writes
    /// cannot keep postponing the refresh.
    fn nudge(&mut self, changes: u8, cx: &mut Context<Self>) {
        self.changes |= changes;
        self.trees_changed |= changes & crate::changes::TREES != 0;
        if self.armed || !self.visible || !self.window_active {
            return;
        }
        self.armed = true;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(NUDGE_DELAY).await;
            let _ = this.update(cx, |v, cx| {
                v.armed = false;
                if !v.visible || !v.window_active { return; }
                let changes = std::mem::take(&mut v.changes);
                if v.uninitialized && changes == crate::changes::FILES {
                    v.refresh_plain_explorer(cx);
                } else {
                    v.request(cx);
                }
            });
        })
        .detach();
    }

    fn refresh_plain_explorer(&self, cx: &mut Context<Self>) {
        let _ = self.owner.update(cx, |p, cx| {
            if p.directory == self.folder && let Some(explorer) = &p.explorer {
                explorer.update(cx, |e, cx| e.sync_without_git(cx));
            }
        });
    }

    /// Run when the minimum gap since the last run allows, or once the current run ends.
    fn request(&mut self, cx: &mut Context<Self>) {
        if self.busy || self.reading {
            self.pending = true;
            return;
        }
        let gap = MIN_GAP.max(self.last_duration);
        let wait = self
            .last_finish
            .map_or(Duration::ZERO, |finish| (finish + gap).saturating_duration_since(Instant::now()));
        if wait.is_zero() {
            self.refresh(cx);
        } else if !self.scheduled {
            self.scheduled = true;
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(wait).await;
                let _ = this.update(cx, |v, cx| {
                    v.scheduled = false;
                    v.request(cx);
                });
            })
            .detach();
        }
    }

    /// Read the repository now; user actions and newly shown panels do not wait.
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
        let started = Instant::now();
        let revision = self.revision;
        let folder = self.folder.clone();
        let watch = self.watcher.is_none();
        let previous = if std::mem::take(&mut self.fresh) {
            None
        } else {
            self.repo.clone()
        };
        let history = !self.collapsed.contains(&Section::History);
        let task = cx.background_spawn(async move {
            let repo = match Snapshot::load(&folder, previous.as_deref(), history) {
                Ok(repo) => repo,
                // Git finds a repository through a `.git` here or in a parent folder.
                Err(e) => return Err((e, folder.ancestors().all(|f| !f.join(".git").exists()))),
            };
            let watcher = if watch {
                Some(crate::changes::observe(&repo.root))
            } else {
                None
            };
            Ok((repo, watcher))
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let mut sync = None;
            let _ = this.update(cx, |v, cx| {
                v.reading = false;
                v.last_finish = Some(Instant::now());
                v.last_duration = started.elapsed();
                if !v.visible {
                    return;
                }
                if v.busy || v.revision != revision {
                    v.pending = false;
                    v.refresh(cx);
                    return;
                }
                v.push_pending = false;
                match result {
                    Ok((repo, watcher)) => {
                        if std::mem::take(&mut v.read_failed) {
                            v.info.clear();
                        }
                        // A repository created, or a branch checked out, since the last
                        // read also changes the project's worktrees in the rail.
                        let rediscovered = std::mem::take(&mut v.uninitialized);
                        let moved = std::mem::take(&mut v.trees_changed) || rediscovered
                            || v.repo.as_ref().is_some_and(|r| r.branch != repo.branch);
                        v.awaiting = None;
                        match watcher {
                            Some(Ok((watcher, events))) => {
                                v.watcher = Some(watcher);
                                v.listen(events, cx);
                            }
                            Some(Err(e)) => {
                                v.info = format!("Atualização automática indisponível: {e}")
                            }
                            None => {}
                        }
                        if let Some(selected) = &v.selected {
                            let current = repo
                                .files
                                .iter()
                                .chain(&repo.committed)
                                .find(|c| c.path == selected.path && c.side == selected.side);
                            if current != Some(selected) {
                                v.selected = current.cloned();
                            }
                        }
                        let repo = Arc::new(repo);
                        sync = Some((v.owner.clone(), v.folder.clone(), Arc::clone(&repo), moved));
                        v.predicted = false;
                        v.queue.failed = false;
                        v.repo = Some(repo);
                    }
                    Err((e, missing)) => {
                        v.repo = None;
                        v.read_failed = true;
                        v.predicted = false;
                        v.selected = None;
                        v.uninitialized = missing;
                        v.watcher = None;
                        v.refresh_plain_explorer(cx);
                        v.info = if missing {
                            String::new()
                        } else {
                            format!("Não foi possível ler o repositório.\n{e}")
                        };
                        if v.awaiting.is_none() {
                            match crate::changes::await_repository(&v.folder) {
                                Ok((watcher, events)) => {
                                    v.awaiting = Some(watcher);
                                    v.listen(events, cx);
                                }
                                Err(e) => {
                                    v.info = format!("Atualização automática indisponível: {e}")
                                }
                            }
                        }
                    }
                }
                if std::mem::take(&mut v.pending) {
                    v.request(cx);
                }
                cx.notify()
            });
            if let Some((owner, folder, repo, moved)) = sync {
                let _ = owner.update(cx, |p, cx| {
                    if p.directory == folder {
                        p.adopt_parked_review(&folder, &repo.root, cx);
                        p.sync_diff(&repo, cx);
                    }
                    if moved {
                        p.reload_checkout_trees(&folder, &repo.root, cx);
                    }
                });
            }
        })
        .detach();
        cx.notify();
    }

    /// Nudge a read for every batch of watcher events, until the watcher is dropped.
    fn listen(&self, events: crate::changes::Events, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            while let Some(changes) = events.next().await {
                if this.update(cx, |v, cx| v.nudge(changes, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    /// Create the folder's repository with `main` as its first branch.
    fn init_repository(&mut self, cx: &mut Context<Self>) {
        let folder = self.folder.clone();
        self.modify(cx, move || {
            repository::init(&folder)?;
            Ok(String::new())
        });
    }

    pub(crate) fn select_comparison(&mut self, change: Option<&Change>, cx: &mut Context<Self>) {
        if self.selected.as_ref() != change {
            self.selected = change.cloned();
            cx.notify();
        }
    }

    fn open_change(&mut self, change: &Change, w: &mut Window, cx: &mut Context<Self>) {
        let Some(repo) = &self.repo else { return };
        let Some(owner) = self.owner.upgrade() else {
            return;
        };
        if owner.read(cx).directory != self.folder {
            return;
        }
        self.selected = Some(change.clone());
        let root = repo.root.clone();
        let change = change.clone();
        cx.notify();
        owner.update(cx, |p, cx| p.open_diff(root, change, w, cx));
    }

    fn open_file(&mut self, change: &Change, w: &mut Window, cx: &mut Context<Self>) {
        let Some(repo) = &self.repo else { return };
        let path = repo.root.join(&change.path);
        let _ = self
            .owner
            .update(cx, |p, cx| p.open_document(path, w, cx));
    }

    /// Project the move now; seal the exact index in this queue slot before the next
    /// action can run. A later commit cannot certify itself by re-reading changed rows.
    fn prepare(
        &mut self,
        moved: impl Fn(&Change) -> bool,
        apply: impl FnOnce(&Path) -> Result<()> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        let Some(repo) = &self.repo else { return };
        let root = repo.root.clone();
        let (snapshot, preparation) = repo.predict(moved);
        self.repo = Some(Arc::new(snapshot));
        self.predicted = true;
        cx.notify();
        self.modify(cx, move || {
            apply(&root)?;
            preparation.record(&root)?;
            Ok(String::new())
        });
    }

    fn toggle_staged(&mut self, target: &Change, cx: &mut Context<Self>) {
        let change = target.clone();
        self.prepare(|c| c == target, move |root| repository::stage(root, &change), cx);
    }

    fn stage_all(&mut self, staged: bool, cx: &mut Context<Self>) {
        self.prepare(
            |c| c.staged() == staged,
            move |root| if staged { repository::unstage_all(root) } else { repository::stage_all(root) },
            cx,
        );
    }

    fn discard(&mut self, change: Change, w: &mut Window, cx: &mut Context<Self>) {
        if !change.can_discard() { return; }
        let Some(root) = self.repo.as_ref().map(|r| r.root.clone()) else { return };
        let detail = if change.code == '?' {
            format!("{} é um arquivo novo e irá para a Lixeira.", change.path)
        } else {
            format!(
                "As alterações não preparadas de {} serão perdidas.",
                change.path
            )
        };
        confirm(
            "Descartar alterações?",
            &detail,
            "Descartar",
            true,
            w,
            cx,
            move |v, _, cx| {
                v.modify(cx, move || {
                    repository::discard(&root, &change)?;
                    Ok("Alterações descartadas.".into())
                });
            },
        );
    }

    /// Commit the prepared changes, or all of them when nothing is prepared, as VS Code
    /// does. Asked for while other Git work runs, it waits for that work to be confirmed.
    fn commit(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.commit_with(false, w, cx);
    }

    /// Fold the changes, and the message when one is written, into the last commit. An
    /// already pushed commit is rewritten only after the user agrees.
    fn amend(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.commit_with(true, w, cx);
    }

    fn commit_with(&mut self, amend: bool, w: &mut Window, cx: &mut Context<Self>) {
        let Some(repo) = &self.repo else { return };
        if self.commit_waiting || self.queue.failed {
            return;
        }
        let message = self.message.read(cx).value().to_string();
        if amend {
            if !repo.has_commits() {
                return;
            }
            if repo.files.is_empty() && message.trim().is_empty() {
                self.info = "Escreva a nova mensagem ou altere arquivos para fazer o commit amend.".into();
                cx.notify();
                return;
            }
        } else {
            if repo.files.is_empty() {
                return;
            }
            if message.trim().is_empty() {
                self.info = "Escreva uma mensagem para criar o commit.".into();
                cx.notify();
                return;
            }
        }
        let guard = match repo.commit_guard() {
            Ok(guard) => guard,
            Err(e) => {
                self.info = e.to_string();
                return cx.notify();
            }
        };
        let root = Arc::new(repo.root.clone());
        let requested_in = self.folder.clone();
        let message: Arc<str> = message.into();
        let (turn, ready) = async_channel::bounded(1);
        self.queue.jobs.push_back(Write::Commit(turn));
        self.commit_waiting = true;
        cx.spawn_in(w, async move |this, cx| {
            // A failed predecessor removes the barrier, closing this channel before any
            // Git command (including smart commit's add -A) can run.
            if ready.recv().await.is_err() {
                return;
            }
            let mut guard = guard;
            let result = loop {
                let (dir, text) = (root.clone(), message.clone());
                let attempt = cx.background_executor().spawn(async move {
                    repository::commit(&dir, guard, &text, amend)
                }).await;
                match attempt {
                    Ok(repository::CommitResult::Created) => break Ok(true),
                    Err(e) => break Err(e),
                    Ok(repository::CommitResult::ConfirmPublished { sha, guard: approved }) => {
                        let (accept, answer) = async_channel::bounded(1);
                        let shown = this.update_in(cx, |v, w, cx| {
                            if v.folder != requested_in || !v.is_current(cx) || crate::modal::is_open(cx) {
                                return false;
                            }
                            let confirmed_in = requested_in.clone();
                            confirm(
                                "Commit amend em um commit já enviado?",
                                &format!("O commit {sha} já está no remoto. O amend reescreve o histórico, e o próximo envio precisará de push forçado."),
                                "Commit amend", true, w, cx,
                                move |v, _, cx| {
                                    if v.folder == confirmed_in && v.is_current(cx) {
                                        let _ = accept.try_send(());
                                    }
                                },
                            );
                            true
                        });
                        if !matches!(shown, Ok(true)) {
                            break Err(anyhow::anyhow!("O commit já foi enviado. Volte ao projeto e confirme o amend."));
                        }
                        if answer.recv().await.is_err() {
                            break Ok(false);
                        }
                        guard = approved;
                    }
                }
            };
            let _ = this.update_in(cx, |v, w, cx| {
                v.commit_waiting = false;
                let result = result.map(|created| {
                    if !created {
                        return "Commit amend cancelado.".to_owned();
                    }
                    if &*v.message.read(cx).value() == &*message {
                        v.message.update(cx, |input, cx| input.set_value("", w, cx));
                    }
                    if amend { "Commit amend feito." } else { "Commit criado." }.into()
                });
                v.finish_write(result, cx);
            });
        })
        .detach();
        if !self.busy {
            self.next(cx);
        }
        cx.notify();
    }

    fn push(&mut self, cx: &mut Context<Self>) {
        if self.push_pending {
            return;
        }
        let Some(repo) = &self.repo else { return };
        let root = repo.root.clone();
        let branch = repo.branch.clone();
        let publish = repo.upstream.is_none().then(|| repo.remote.clone()).flatten();
        self.push_pending = true;
        self.info.clear();
        self.modify(cx, move || {
            repository::push(&root, &branch, publish.as_deref())?;
            Ok(String::new())
        });
        cx.notify();
    }

    fn pull(&mut self, cx: &mut Context<Self>) {
        let Some(repo) = &self.repo else { return };
        let root = repo.root.clone();
        self.info = "Trazendo commits…".into();
        self.modify(cx, move || {
            repository::pull(&root)?;
            Ok("Branch atualizada.".into())
        });
    }

    fn fetch(&mut self, cx: &mut Context<Self>) {
        let Some(repo) = &self.repo else { return };
        let root = repo.root.clone();
        self.info = "Buscando no remoto…".into();
        self.modify(cx, move || {
            repository::fetch(&root)?;
            Ok("Remoto atualizado.".into())
        });
    }

    /// Check out another branch; a remote one gets a local branch tracking it. Changes
    /// that do not collide come along, as with `git switch`.
    fn switch_branch(&mut self, name: String, remote: bool, cx: &mut Context<Self>) {
        let Some(repo) = &self.repo else { return };
        let root = repo.root.clone();
        self.info = format!("Trocando para {name}…");
        self.enqueue(Write::Checkout(Box::new(move || {
            repository::switch_branch(&root, &name, remote).map_err(|e| {
                anyhow::anyhow!("{e}\nGuarde as alterações locais antes de trocar, se elas colidirem.")
            })?;
            Ok(String::new())
        })), cx);
    }

    /// Show the name field for a new branch, which starts at HEAD.
    fn start_new_branch(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let state = cx.new(|cx| InputState::new(w, cx).placeholder("Nome da nova branch"));
        cx.subscribe_in(&state, w, |v, _, event: &InputEvent, _, cx| match event {
            InputEvent::PressEnter { .. } => v.create_branch(cx),
            InputEvent::Blur => v.cancel_new_branch(cx),
            _ => {}
        })
        .detach();
        state.update(cx, |s, cx| s.focus(w, cx));
        self.new_branch = Some(state);
        cx.notify();
    }

    fn cancel_new_branch(&mut self, cx: &mut Context<Self>) {
        if self.new_branch.take().is_some() {
            cx.notify();
        }
    }

    fn create_branch(&mut self, cx: &mut Context<Self>) {
        let (Some(state), Some(repo)) = (self.new_branch.take(), &self.repo) else { return };
        let name = state.read(cx).value().trim().to_owned();
        if name.is_empty() {
            return cx.notify();
        }
        let root = repo.root.clone();
        self.info = format!("Criando {name}…");
        self.enqueue(Write::Checkout(Box::new(move || {
            repository::create_branch(&root, &name)?;
            Ok(format!("Branch {name} criada."))
        })), cx);
    }

    fn stash(&mut self, cx: &mut Context<Self>) {
        let Some(repo) = &self.repo else { return };
        let root = repo.root.clone();
        self.modify(cx, move || {
            repository::stash(&root)?;
            Ok("Alterações guardadas.".into())
        });
    }

    fn unstash(&mut self, cx: &mut Context<Self>) {
        let Some(repo) = &self.repo else { return };
        let root = repo.root.clone();
        self.modify(cx, move || {
            repository::unstash(&root)?;
            Ok("Alterações guardadas reaplicadas.".into())
        });
    }

    /// Drop every unprepared change listed, after one confirmation.
    fn discard_all(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(repo) = &self.repo else { return };
        if !repo.can_discard_all { return; }
        let root = repo.root.clone();
        let changes: Vec<Change> = repo
            .files
            .iter()
            .filter(|c| c.side == repository::Side::Worktree)
            .cloned()
            .collect();
        let new = changes.iter().filter(|c| c.code == '?').count();
        let recycled = match new {
            1 => "1 arquivo novo irá para a Lixeira.".to_owned(),
            n => format!("{n} arquivos novos irão para a Lixeira."),
        };
        let detail = match (changes.len() - new, new) {
            (_, 0) => "As alterações não preparadas serão perdidas.".to_owned(),
            (0, _) => recycled,
            (_, _) => format!("As alterações não preparadas serão perdidas, e {recycled}"),
        };
        confirm(
            "Descartar todas as alterações?",
            &detail,
            "Descartar tudo",
            true,
            w,
            cx,
            move |v, _, cx| {
                v.modify(cx, move || {
                    repository::discard_all(&root, &changes)?;
                    Ok("Alterações descartadas.".into())
                });
            },
        );
    }

    /// Read the repository from scratch, as the refresh button asks.
    fn reload(&mut self, cx: &mut Context<Self>) {
        self.fresh = true;
        self.refresh(cx);
    }

    /// Queue a Git operation; operations run in order, then one read refreshes the list.
    pub(crate) fn modify(
        &mut self,
        cx: &mut Context<Self>,
        f: impl FnOnce() -> Result<String> + Send + 'static,
    ) {
        self.enqueue(Write::Git(Box::new(f)), cx);
    }

    fn enqueue(&mut self, job: Write, cx: &mut Context<Self>) {
        self.queue.jobs.push_back(job);
        if !self.busy {
            self.next(cx);
        }
    }

    fn is_current(&self, cx: &App) -> bool {
        self.owner.upgrade().is_some_and(|p| p.read(cx).directory == self.folder)
    }

    pub(crate) fn has_pending_writes(&self) -> bool {
        self.busy || self.predicted || self.commit_waiting || !self.queue.jobs.is_empty() || self.unseen_result
    }

    fn finish_write(&mut self, result: Result<String>, cx: &mut Context<Self>) {
        self.busy = false;
        match result {
            Ok(info) if !self.queue.failed => self.info = info,
            Ok(_) => {}
            Err(e) => {
                let canceled = self.queue.fail();
                self.info = if canceled {
                    self.commit_waiting = false;
                    format!("Commit cancelado: uma operação anterior do Git falhou. {e}")
                } else {
                    format!("Falha na operação do Git: {e}")
                };
            }
        }
        if !self.visible && (self.queue.failed || !self.message.read(cx).value().is_empty()) {
            self.unseen_result = true;
        }
        self.next(cx);
        cx.notify();
    }

    /// Start the next queued operation, or read the repository once the queue is empty.
    fn next(&mut self, cx: &mut Context<Self>) {
        let Some(job) = self.queue.jobs.pop_front() else {
            if !self.visible {
                self.predicted = false;
                let owner = self.owner.clone();
                let folder = self.folder.clone();
                cx.spawn(async move |_, cx| {
                    let _ = owner.update(cx, |p, cx| p.release_parked_review(&folder, cx));
                }).detach();
            }
            self.refresh(cx);
            return;
        };
        self.busy = true;
        self.revision += 1;
        let (operation, checkout) = match job {
            Write::Git(operation) => (operation, false),
            Write::Checkout(operation) => (operation, true),
            Write::Commit(turn) => {
                let _ = turn.try_send(());
                return;
            }
        };
        let task = cx.background_spawn(async move { operation() });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |v, cx| {
                if checkout && result.is_ok() {
                    v.trees_changed = true;
                    v.reload_parked_trees(cx);
                }
                v.finish_write(result, cx);
            });
        })
        .detach();
    }
}

impl Review {
    fn rows(&self) -> ChangeRows {
        let (files, staged, committed) = self.repo.as_ref().map_or((0, 0, 0), |repo| {
            (repo.files.len(), repo.files.partition_point(Change::staged), repo.committed.len())
        });
        ChangeRows([
            (Section::Staged, 0..staged),
            (Section::Changes, staged..files),
            (Section::Branch, 0..committed),
        ].map(|(section, range)| (section, range, !self.collapsed.contains(&section))))
    }

    fn change(&self, section: Section, index: usize) -> Option<&Change> {
        let repo = self.repo.as_ref()?;
        match section {
            Section::Branch => repo.committed.get(index),
            _ => repo.files.get(index),
        }
    }

    fn header_row(&self, section: Section, count: usize, cx: &Context<Self>) -> AnyElement {
        let collapsed = self.collapsed.contains(&section);
        let bulk = match section {
            Section::Staged => Some(("Despreparar tudo", "icons/minus.svg", true)),
            Section::Changes => Some(("Preparar tudo", "icons/plus.svg", false)),
            Section::Branch | Section::History => None,
        };
        let base = (section == Section::Branch)
            .then(|| self.repo.as_ref()?.base.as_ref().map(|b| b.name.clone()))
            .flatten();
        div()
            .id(("git-section", section as usize))
            .role(Role::Button)
            .aria_label(format!("{} ({count})", section.title()))
            .aria_expanded(!collapsed)
            .w_full()
            .h(px(32.))
            .px(px(10.))
            .flex()
            .items_center()
            .gap(px(6.))
            .cursor_pointer()
            .hover(|s| s.bg(rgb(palette().raised)))
            .on_click(cx.listener(move |v, _, _, cx| {
                if !v.collapsed.remove(&section) {
                    v.collapsed.insert(section);
                }
                cx.notify();
            }))
            .child(
                Icon::new(if collapsed {
                    IconName::ChevronRight
                } else {
                    IconName::ChevronDown
                })
                .size(px(13.))
                .text_color(rgb(palette().muted)),
            )
            .child(
                div()
                    .text_size(px(12.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(palette().muted))
                    .child(section.title()),
            )
            .child(
                div()
                    .px(px(6.))
                    .rounded_full()
                    .bg(rgb(palette().selected))
                    .text_size(px(11.))
                    .text_color(rgb(palette().muted))
                    .child(count.to_string()),
            )
            .child(div().flex_1())
            .when_some(base, |d, base| {
                d.child(
                    div()
                        .text_size(px(11.))
                        .text_color(rgb(palette().faint))
                        .child(format!("desde {base}")),
                )
            })
            .when_some(bulk, |d, (label, glyph, staged)| {
                d.child(
                    div()
                        .id(("git-bulk", section as usize))
                        .role(Role::Button)
                        .aria_label(label)
                        .size(px(22.))
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(5.))
                        .cursor_pointer()
                        .hover(|s| s.bg(rgb(palette().line)))
                        .tooltip(move |w, cx| Tooltip::new(label).build(w, cx))
                        .on_click(cx.listener(move |v, _, _, cx| {
                            cx.stop_propagation();
                            v.stage_all(staged, cx);
                        }))
                        .child(svg().path(glyph).size(px(14.)).text_color(rgb(palette().muted))),
                )
            })
            .into_any_element()
    }

    fn change_row(
        &self,
        row: usize,
        section: Section,
        change: &Change,
        scale: f32,
        cx: &Context<Self>,
    ) -> AnyElement {
        let (tint, letter) = git_status(change.code);
        let path = Path::new(&change.path);
        let name = path
            .file_name()
            .map_or_else(|| change.path.clone(), |n| n.to_string_lossy().into_owned());
        let folder = path
            .parent()
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .filter(|p| !p.is_empty());
        let selected = self.selected.as_ref() == Some(change);
        let group: SharedString = format!("git-row-{row}").into();
        let open = change.clone();
        let mut tip = change.path.clone();
        if let Some(previous) = &change.previous {
            tip = format!("{previous} → {tip}");
        }
        let toggle = matches!(section, Section::Staged | Section::Changes).then(|| {
            let target = change.clone();
            let (label, glyph) = if section == Section::Staged {
                ("Despreparar", "icons/minus.svg")
            } else {
                ("Preparar", "icons/plus.svg")
            };
            div()
                .id(("git-toggle", row))
                .role(Role::Button)
                .aria_label(format!("{label}: {}", change.path))
                .size(px(22.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(5.))
                .opacity(if selected { 1. } else { 0. })
                .group_hover(group.clone(), |s| s.opacity(1.))
                .cursor_pointer()
                .hover(|s| s.bg(rgb(palette().line)))
                .tooltip(move |w, cx| Tooltip::new(label).build(w, cx))
                .on_click(cx.listener(move |v, _, _, cx| {
                    cx.stop_propagation();
                    v.toggle_staged(&target, cx);
                }))
                .child(svg().path(glyph).size(px(14.)).text_color(rgb(palette().text)))
        });
        div()
            .id(("git-file", row))
            .group(group)
            .role(Role::Button)
            .aria_label(format!("{}: {}", section.row_label(), change.path))
            .aria_selected(selected)
            .w_full()
            .h(px(30.))
            .pl(px(28.))
            .pr(px(10.))
            .flex()
            .items_center()
            .gap(px(6.))
            .cursor_pointer()
            .when(selected, |d| d.bg(rgb(palette().accent_soft)))
            .when(!selected, |d| d.hover(|s| s.bg(rgb(palette().raised))))
            .tooltip(move |w, cx| Tooltip::new(tip.clone()).build(w, cx))
            .on_click(cx.listener(move |v, _, w, cx| v.open_change(&open, w, cx)))
            .child(crate::file_icons::file(
                path, crate::file_icons::FilePlace::Git { tint, root: self.repo.as_ref().map(|r| r.root.as_path()) }, scale, cx,
            ))
            .child(
                div()
                    .flex_none()
                    .max_w(relative(0.6))
                    .text_size(px(12.))
                    .truncate()
                    .text_color(rgb(if change.code == 'D' { palette().muted } else { palette().text }))
                    .when(change.code == 'D', |d| d.line_through())
                    .child(name),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(12.))
                    .text_color(rgb(palette().faint))
                    .children(folder),
            )
            .children(change.stat.map(stat_label))
            .children(toggle)
            .child(
                div()
                    .flex_none()
                    .w(px(12.))
                    .text_size(px(12.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(tint))
                    .child(letter.to_string()),
            )
            .context_menu(Self::menu(cx.weak_entity(), section, change.clone()))
            .into_any_element()
    }

    fn menu(
        this: WeakEntity<Self>,
        section: Section,
        change: Change,
    ) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static {
        move |menu, _, _| {
            let item = |label: &'static str,
                        icon: &'static str,
                        run: Box<dyn Fn(&mut Review, &mut Window, &mut Context<Review>)>| {
                let this = this.clone();
                let entry = if label.starts_with("Descartar") { Entry::Danger } else { Entry::Normal };
                menu_entry(label, icon, entry).on_click(move |_, window, cx| {
                    let _ = this.update(cx, |view, cx| run(view, window, cx));
                })
            };
            let (diff, file, toggle, discard, copy, reveal) = (
                change.clone(),
                change.clone(),
                change.clone(),
                change.clone(),
                change.clone(),
                change.clone(),
            );
            let mut menu = menu.item(item(
                "Abrir comparação",
                "icons/git-compare.svg",
                Box::new(move |v, w, cx| v.open_change(&diff, w, cx)),
            ));
            if change.code != 'D' {
                menu = menu.item(item(
                    "Abrir arquivo",
                    "icons/file-pen.svg",
                    Box::new(move |v, w, cx| v.open_file(&file, w, cx)),
                ));
            }
            if matches!(section, Section::Staged | Section::Changes) {
                menu = menu.separator().item(item(
                    if section == Section::Staged {
                        "Despreparar"
                    } else {
                        "Preparar"
                    },
                    if section == Section::Staged {
                        "icons/minus.svg"
                    } else {
                        "icons/plus.svg"
                    },
                    Box::new(move |v, _, cx| v.toggle_staged(&toggle, cx)),
                ));
            }
            if section == Section::Changes && change.can_discard() {
                menu = menu.item(
                    item(
                        "Descartar alterações",
                        "icons/undo-2.svg",
                        Box::new(move |v, w, cx| v.discard(discard.clone(), w, cx)),
                    )
                    .danger(),
                );
            }
            menu.separator()
                .item(item(
                    "Copiar caminho relativo",
                    "icons/copy.svg",
                    Box::new(move |_, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(copy.path.clone()))
                    }),
                ))
                .item(item(
                    "Mostrar no Explorador de Arquivos",
                    "icons/folder-search.svg",
                    Box::new(move |v, _, cx| {
                        let Some(repo) = &v.repo else { return };
                        if let Err(e) = crate::files::reveal(&repo.root.join(&reveal.path), true) {
                            v.info = format!("Não foi possível abrir o Explorador: {e}");
                            cx.notify();
                        }
                    }),
                ))
        }
    }

    fn list_rows(&self, range: Range<usize>, scale: f32, cx: &Context<Self>) -> Vec<AnyElement> {
        let rows = self.rows();
        range
            .filter_map(|i| match rows.get(i)? {
                Row::Header(section, count) => Some(self.header_row(section, count, cx)),
                Row::Change(section, index) => {
                    let change = self.change(section, index)?;
                    Some(self.change_row(i, section, change, scale, cx))
                }
            })
            .collect()
    }

    fn summary(&self, repo: &Snapshot, cx: &Context<Self>) -> Div {
        let p = palette();
        let totals = repo.totals();
        let sync: Option<AnyElement> = match (&repo.upstream, repo.ahead, repo.behind) {
            (None, _, _) => Some(
                pill(Some("icons/cloud-off.svg"), p.faint, rgb(p.selected))
                    .child("Sem upstream")
                    .into_any_element(),
            ),
            (Some(upstream), 0, 0) => Some(
                pill(Some("icons/check.svg"), p.faint, rgb(p.selected))
                    .min_w_0()
                    .flex_shrink(1.)
                    .child(div().min_w_0().truncate().child(upstream.clone()))
                    .into_any_element(),
            ),
            (Some(_), ahead, behind) => {
                let count = |glyph: &'static str, tint: u32, n: u32| {
                    div()
                        .flex()
                        .items_center()
                        .gap(px(2.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(p.text))
                        .child(svg().path(glyph).size(px(11.)).text_color(rgb(tint)))
                        .child(n.to_string())
                };
                let label = match (ahead, behind) {
                    (a, 0) => format!("{a} para enviar"),
                    (0, b) => format!("{b} para receber"),
                    (a, b) => format!("{a} para enviar, {b} para receber"),
                };
                Some(
                    pill(None, p.text, rgb(p.selected))
                        .gap(px(8.))
                        .id("git-sync")
                        .aria_label(label.clone())
                        .tooltip(move |w, cx| Tooltip::new(label.clone()).build(w, cx))
                        .when(ahead > 0, |d| d.child(count("icons/arrow-up.svg", p.unpushed, ahead)))
                        .when(behind > 0, |d| d.child(count("icons/arrow-down.svg", p.git_renamed, behind)))
                        .into_any_element(),
                )
            }
        };
        div()
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(6.))
            .px(px(12.))
            .pt(px(12.))
            .pb(px(10.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(svg().path("icons/git-branch.svg").size(px(15.)).flex_none().text_color(rgb(p.accent)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(
                                copyable("git-branch", repo.branch.clone(), self.copied)
                                    .text_size(px(14.))
                                    .aria_label(format!("Copiar o nome da branch {}", repo.branch))
                                    .on_click(cx.listener(|v, _, _, cx| {
                                        let Some(branch) = v.repo.as_ref().map(|r| r.branch.clone()) else {
                                            return;
                                        };
                                        copy_with_check(v, branch, |v: &mut Review| &mut v.copied, cx);
                                    })),
                            )
                            .children(sync),
                    )
                    .child(stat_label(totals))
                    .child(self.branch_menu(repo, cx))
                    .child(self.more_menu(repo, cx))
                    .child(
                        Button::new("refresh")
                            .ghost()
                            .xsmall()
                            .icon(IconName::RefreshCw)
                            .tooltip("Atualizar")
                            .cursor_pointer()
                            .on_click(cx.listener(|v, _, _, cx| v.reload(cx))),
                    ),
            )
            .when_some(self.new_branch.clone(), |d, state| {
                d.child(
                    div()
                        .on_key_down(cx.listener(|v, e: &KeyDownEvent, _, cx| {
                            if e.keystroke.key == "escape" {
                                v.cancel_new_branch(cx);
                            }
                        }))
                        .child(Input::new(&state).small()),
                )
            })
    }

    /// The commit message and the actions that use it, framed as one control.
    fn composer(&self, hint: bool, actions: impl IntoElement) -> Div {
        let p = palette();
        div().flex_none().px(px(12.)).pb(px(12.)).child(
            div()
                .flex()
                .flex_col()
                .rounded(px(10.))
                .border_1()
                .border_color(rgb(p.line))
                .bg(rgb(p.raised))
                .child(Input::new(&self.message).appearance(false))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .pl(px(12.))
                        .pr(px(6.))
                        .pb(px(6.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(px(11.))
                                .text_color(rgb(p.faint))
                                .when(hint, |d| d.child("Enter para commitar")),
                        )
                        .child(actions),
                ),
        )
    }

    fn commit_box(&self, repo: &Snapshot, cx: &Context<Self>) -> Div {
        if repo.files.is_empty() {
            if repo.upstream.is_some() || repo.remote.is_some() {
                return self.sync_box(repo, cx);
            }
            let idle = div()
                .h(px(28.))
                .px(px(12.))
                .flex()
                .items_center()
                .rounded(px(7.))
                .bg(rgb(palette().selected))
                .text_size(px(12.))
                .text_color(rgb(palette().faint))
                .child("Nada para commitar");
            return self.composer(false, idle);
        }
        let scope = if repo.files.iter().any(Change::staged) {
            "Commita as alterações preparadas"
        } else {
            "Nada preparado: commita todas as alterações"
        };
        let push_label = match (&repo.upstream, &repo.remote) {
            (None, Some(_)) => Some("Publicar branch".to_owned()),
            (Some(_), _) if repo.ahead > 0 => Some(format!("Enviar ↑{}", repo.ahead)),
            _ => None,
        };
        let actions = div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(2.))
            .child(
                primary_action("commit", "Commit", cx.listener(|v, _, w, cx| v.commit(w, cx)))
                    .aria_description(scope)
                    .tooltip(move |w, cx| Tooltip::new(scope).build(w, cx))
                    .h(px(24.))
                    .px(px(10.))
                    .py_0()
                    .text_size(px(12.)),
            )
            .when(repo.has_commits(), |d| {
                let this = cx.weak_entity();
                d.child(
                    Button::new("commit-menu")
                        .ghost()
                        .xsmall()
                        .icon(IconName::ChevronDown)
                        .accessibility_label("Mais opções de commit")
                        .tooltip("Mais opções de commit")
                        .cursor_pointer()
                        .h(px(24.))
                        .w(px(24.))
                        .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
                            let this = this.clone();
                            menu.item(
                                menu_entry("Commit amend", "icons/pencil.svg", Entry::Normal)
                                    .on_click(move |_, w, cx| {
                                        let _ = this.update(cx, |v, cx| v.amend(w, cx));
                                    }),
                            )
                        }),
                )
            })
            .when_some(push_label, |d, label| {
                d.child(
                    Button::new("push")
                        .xsmall()
                        .h(px(28.))
                        .px(px(10.))
                        .ml(px(4.))
                        .label(label)
                        .disabled(self.push_pending)
                        .on_click(cx.listener(|v, _, _, cx| v.push(cx))),
                )
            });
        self.composer(true, actions)
    }

    /// With everything committed the box offers syncing: a split button whose main half
    /// publishes, pushes or pulls, and whose menu holds every sync command.
    fn sync_box(&self, repo: &Snapshot, cx: &Context<Self>) -> Div {
        let tracked = repo.upstream.is_some();
        let (glyph, label, description) = if !tracked {
            ("icons/cloud-upload.svg", "Publicar branch", "Envia a branch ao remoto".to_owned())
        } else if repo.ahead > 0 {
            let what = match repo.ahead {
                1 => "1 commit".to_owned(),
                n => format!("{n} commits"),
            };
            ("icons/arrow-up.svg", "Push", format!("Envia {what}"))
        } else if repo.behind > 0 {
            let n = repo.behind;
            let what = if n == 1 { "1 commit".to_owned() } else { format!("{n} commits") };
            ("icons/arrow-down.svg", "Pull", format!("Traz {what} do remoto"))
        } else {
            ("icons/arrow-up.svg", "Push", "Nada para enviar".to_owned())
        };
        let idle = tracked && repo.ahead == 0 && repo.behind == 0;
        let pulls = tracked && repo.ahead == 0 && repo.behind > 0;
        let enabled = !idle && !self.busy && !self.push_pending;
        let main = div()
            .id("push")
            .role(Role::Button)
            .aria_label(label)
            .aria_description(description.clone())
            .px(px(12.))
            .h_full()
            .flex()
            .items_center()
            .justify_center()
            .gap(px(7.))
            .text_size(px(13.))
            // The 26px interior minus an even line box leaves whole pixels on both sides;
            // the default 21px box sat half a pixel high and its text read off-center.
            .line_height(px(20.))
            .font_weight(FontWeight::MEDIUM)
            .text_color(rgb(if enabled { palette().text } else { palette().faint }))
            .when(enabled, |d| {
                d.cursor_pointer()
                    .hover(|s| s.bg(rgb(palette().selected)))
                    .on_click(cx.listener(move |v, _, _, cx| {
                        if pulls { v.pull(cx) } else { v.push(cx) }
                    }))
            })
            .tooltip(move |w, cx| Tooltip::new(description.clone()).build(w, cx))
            .child(
                svg()
                    .path(glyph)
                    .size(px(14.))
                    .text_color(rgb(if enabled { palette().muted } else { palette().faint })),
            )
            .child(label)
            .when(tracked && repo.ahead > 0, |d| {
                d.child(
                    div()
                        .text_size(px(12.))
                        .text_color(rgb(if enabled { palette().unpushed } else { palette().faint }))
                        .child(format!("↑{}", repo.ahead)),
                )
            })
            .a11y_disabled(!enabled);
        let this = cx.weak_entity();
        let push_pending = self.push_pending;
        let menu = move |menu: PopupMenu, _: &mut Window, _: &mut Context<PopupMenu>| {
            let item = |label: &'static str,
                        icon: &'static str,
                        run: fn(&mut Review, &mut Context<Review>)| {
                let this = this.clone();
                menu_entry(label, icon, Entry::Normal).on_click(move |_, _, cx| {
                    let _ = this.update(cx, |v, cx| run(v, cx));
                })
            };
            let menu = menu.item(item(
                if tracked { "Push" } else { "Publicar branch" },
                "icons/arrow-up.svg",
                Review::push,
            ).disabled(push_pending));
            let menu = if tracked {
                menu.item(item("Pull", "icons/arrow-down.svg", Review::pull))
            } else {
                menu
            };
            menu.separator()
                .item(item("Fetch", "icons/refresh-cw.svg", Review::fetch))
                .separator()
                .item({
                    let this = this.clone();
                    menu_entry("Commit amend", "icons/pencil.svg", Entry::Normal)
                        .on_click(move |_, w, cx| {
                            let _ = this.update(cx, |v, cx| v.amend(w, cx));
                        })
                })
        };
        // One bordered control as tall as the Commit button: the action and its menu.
        let split = div()
            .flex_none()
            .h(px(28.))
            .flex()
            .rounded(px(7.))
            .border_1()
            .border_color(rgb(palette().line))
            .bg(rgb(palette().panel))
            .overflow_hidden()
            .child(main)
            .child(
                Button::new("sync-menu")
                    .ghost()
                    .xsmall()
                    .icon(IconName::ChevronDown)
                    .accessibility_label("Mais ações de sincronização")
                    .cursor_pointer()
                    .h_full()
                    .w(px(30.))
                    .border_l_1()
                    .border_color(rgb(palette().line))
                    .rounded_none()
                    .dropdown_menu_with_anchor(Anchor::TopRight, menu),
            );
        self.composer(false, split)
    }

    /// The branch switcher: a new branch from HEAD, then the local branches and the
    /// remote ones without a local branch yet.
    fn branch_menu(&self, repo: &Snapshot, cx: &Context<Self>) -> impl IntoElement {
        let this = cx.weak_entity();
        let current = repo.branch.clone();
        let local = repo.branches.clone();
        let remote = repo.remote_branches.clone();
        Button::new("git-branches")
            .ghost()
            .xsmall()
            .icon(Icon::empty().path("icons/chevrons-up-down.svg"))
            .accessibility_label("Trocar de branch")
            .tooltip("Trocar de branch")
            .cursor_pointer()
            .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
                let switch = |name: &str, remote: bool| {
                    let (this, name) = (this.clone(), name.to_owned());
                    move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                        let _ = this.update(cx, |v, cx| v.switch_branch(name.clone(), remote, cx));
                    }
                };
                let create = this.clone();
                let mut menu = menu.min_w(px(240.)).max_h(px(380.)).scrollable(true).item(
                    menu_entry("Nova branch…", "icons/git-branch-plus.svg", Entry::Normal).on_click(
                        move |_, w, cx| {
                            let _ = create.update(cx, |v, cx| v.start_new_branch(w, cx));
                        },
                    ),
                );
                if !local.is_empty() {
                    menu = menu.separator().label("Locais");
                    for name in &local {
                        menu = menu.item(if *name == current {
                            menu_entry(name.clone(), "icons/check.svg", Entry::Normal)
                        } else {
                            menu_entry(name.clone(), "icons/git-branch.svg", Entry::Normal)
                                .on_click(switch(name, false))
                        });
                    }
                }
                if !remote.is_empty() {
                    menu = menu.separator().label("Remotas");
                    for name in &remote {
                        menu = menu.item(
                            menu_entry(name.clone(), "icons/cloud.svg", Entry::Normal)
                                .on_click(switch(name, true)),
                        );
                    }
                }
                menu
            })
    }

    /// Branch, stash and discard commands that need no button of their own.
    fn more_menu(&self, repo: &Snapshot, cx: &Context<Self>) -> impl IntoElement {
        let this = cx.weak_entity();
        let changed = !repo.files.is_empty();
        let discardable = repo.can_discard_all;
        let stashed = repo.stashed;
        Button::new("git-more")
            .track_focus(&self.more_focus)
            .ghost()
            .xsmall()
            .icon(Icon::empty().path("icons/ellipsis.svg"))
            .accessibility_label("Mais ações do Git")
            .tooltip("Mais ações")
            .cursor_pointer()
            .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, cx| {
                let can_merge = this.upgrade().is_some_and(|review| review.read(cx).can_open_merge(cx));
                let can_manage = this.upgrade().is_some_and(|review| review.read(cx).can_manage_branches(cx));
                let item = |label: &'static str,
                            glyph: &'static str,
                            entry: Entry,
                            run: fn(&mut Review, &mut Window, &mut Context<Review>)| {
                    let this = this.clone();
                    menu_entry(label, glyph, entry).on_click(move |_, w, cx| {
                        let _ = this.update(cx, |v, cx| run(v, w, cx));
                    })
                };
                let enabled = |on: bool| if on { Entry::Normal } else { Entry::Disabled };
                menu.min_w(px(260.))
                    .item(item("Nova branch…", "icons/git-branch-plus.svg", Entry::Normal, |v, w, cx| {
                        v.start_new_branch(w, cx)
                    }))
                    .item(item("Merge local…", "icons/git-merge.svg", enabled(can_merge), Review::open_merge))
                    .item(item(
                        "Gerenciar branches…",
                        "icons/git-branch.svg",
                        enabled(can_manage),
                        Review::open_branch_manager,
                    ))
                    .separator()
                    .item(item("Guardar alterações", "icons/archive.svg", enabled(changed), |v, _, cx| {
                        v.stash(cx)
                    }))
                    .item(item(
                        "Reaplicar alterações guardadas",
                        "icons/archive-restore.svg",
                        enabled(stashed),
                        |v, _, cx| v.unstash(cx),
                    ))
                    .separator()
                    .item(item(
                        "Descartar todas as alterações",
                        "icons/undo-2.svg",
                        if discardable { Entry::Danger } else { Entry::Disabled },
                        |v, w, cx| v.discard_all(w, cx),
                    ))
            })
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
            .text_size(px(13.))
            .text_color(rgb(palette().text));
        let Some(repo) = self.repo.clone() else {
            if self.uninitialized {
                return panel.child(
                    div()
                        .flex()
                        .flex_col()
                        .items_start()
                        .gap(px(10.))
                        .p_3()
                        .child(
                            div()
                                .text_color(rgb(palette().muted))
                                .child("Esta pasta ainda não é um repositório Git."),
                        )
                        .child(if self.busy {
                            div()
                                .text_color(rgb(palette().muted))
                                .child("Iniciando repositório…")
                                .into_any_element()
                        } else {
                            primary_action(
                                "git-init",
                                "Iniciar repositório",
                                cx.listener(|v, _, _, cx| v.init_repository(cx)),
                            )
                            .tooltip(|w, cx| {
                                Tooltip::new("git init e git branch -M main").build(w, cx)
                            })
                            .into_any_element()
                        }),
                );
            }
            return panel.child(
                div()
                    .id("git-notice")
                    .p_3()
                    .text_color(rgb(palette().muted))
                    .child(if self.info.is_empty() {
                        if self.reading {
                            "Lendo repositório…".to_owned()
                        } else {
                            "Repositório".to_owned()
                        }
                    } else {
                        self.info.clone()
                    }),
            );
        };
        panel = panel.child(self.summary(&repo, cx));
        panel = panel.child(self.commit_box(&repo, cx));
        if !self.info.is_empty() {
            panel = panel.child(
                div()
                    .id("git-notice")
                    .role(Role::Status)
                    .aria_label(self.info.clone())
                    .h_auto()
                    .max_h(px(84.))
                    .overflow_y_scrollbar()
                    .flex_shrink_0()
                    .px(px(12.))
                    .pb(px(8.))
                    .text_size(px(12.))
                    .text_color(rgb(palette().muted))
                    .child(self.info.clone()),
            );
        }
        let count = self.rows().len();
        let history = self.history_pane(&repo, cx);
        // Without the Commits pane open, the changes take the remaining height.
        let fill = history
            .as_ref()
            .is_none_or(|_| self.collapsed.contains(&Section::History));
        let changes = if count == 0 {
            let p = palette();
            let (title, detail) = if repo.has_commits() {
                ("Tudo commitado".to_owned(), format!("Nenhuma alteração local em {}.", repo.branch))
            } else {
                ("Nenhuma alteração local".to_owned(), "Crie ou edite arquivos para o primeiro commit.".to_owned())
            };
            div()
                .id("git-clean")
                .role(Role::Status)
                .aria_label(format!("{title}. {detail}"))
                .when(fill, |d| d.flex_1())
                .when(!fill, |d| d.flex_none())
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(4.))
                .px_3()
                .py(px(20.))
                .child(
                    div()
                        .size(px(32.))
                        .mb(px(6.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(10.))
                        .bg(wash(p.git_added, 0.14))
                        .child(svg().path("icons/check.svg").size(px(16.)).text_color(rgb(p.git_added))),
                )
                .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
                .child(div().text_size(px(12.)).text_color(rgb(p.faint)).child(detail))
                .into_any_element()
        } else {
            div()
                .relative()
                .flex()
                .w_full()
                .border_t_1()
                .border_color(rgb(palette().line))
                .min_w_0()
                .min_h(px(90.))
                .flex_1()
                .child(
                    uniform_list(
                        "git-changes",
                        count,
                        cx.processor(|v, range, window, cx| v.list_rows(range, window.scale_factor(), cx)),
                    )
                    .track_scroll(&self.changes_scroll)
                    .size_full(),
                )
                .vertical_scrollbar(&self.changes_scroll)
                .into_any_element()
        };
        panel.child(changes).children(history)
    }
}
