//! The project file tree in the inspector: browse, filter, and manage files through the
//! context menu (new file or folder, rename, Recycle Bin, reveal in File Explorer, copy path).
use crate::{
    files::{self, Kind, guard_folders, invalid_name, reason},
    modal::confirm,
    repository::{Side, Snapshot},
    tabs::{RemovalPlan, RemovalTarget},
    theme::{git_status, palette},
    workspace::{copy_with_check, copyable, icon_tile, wash},
};
use gpui::{prelude::*, *};
use gpui_kit::component::{
    Icon, IconName, Sizable,
    button::{Button, ButtonVariants},
    input::{Input, InputEvent, InputState},
    menu::{ContextMenuExt, PopupMenu},
    scroll::ScrollableElement,
    tooltip::Tooltip,
};
use std::{
    collections::{HashMap, HashSet},
    ffi::OsStr,
    io,
    ops::Range,
    path::{Path, PathBuf},
    sync::Arc,
};


struct Entry {
    path: PathBuf,
    name: SharedString,
    search: String,
    kind: Kind,
}

impl Entry {
    fn sort_key(&self) -> (bool, &str, &Path) {
        (self.kind != Kind::Folder, &self.search, &self.path)
    }
}

fn read_folder(root: &Path, path: &Path) -> io::Result<Vec<Arc<Entry>>> {
    let _guards = guard_folders(root, path)?;
    let mut entries = Vec::new();
    let mut add = |file_name: &OsStr, kind| -> io::Result<()> {
        if !file_name.eq_ignore_ascii_case(".git") {
            let name = file_name.to_string_lossy().into_owned();
            entries.push(Arc::new(Entry {
                path: path.join(file_name),
                search: name.to_lowercase(),
                name: name.into(),
                kind,
            }));
        }
        Ok(())
    };
    #[cfg(windows)]
    files::for_each_child(_guards.last().expect("pinned root"), &mut add)?;
    #[cfg(not(windows))]
    for item in std::fs::read_dir(path)? {
        let item = item?;
        let kind = item.metadata().map(|m| files::kind(&m)).unwrap_or(Kind::Unavailable);
        add(&item.file_name(), kind)?;
    }
    entries.sort_unstable_by(|a, b| a.sort_key().cmp(&b.sort_key()));
    Ok(entries)
}

enum Listing {
    Loading,
    Ready(Vec<Arc<Entry>>),
    Failed(&'static str),
}

/// Whether a re-read folder shows the same entries, so an unchanged tree is not redrawn.
fn same_listing(old: &Listing, new: &Listing) -> bool {
    match (old, new) {
        (Listing::Ready(a), Listing::Ready(b)) => {
            a.len() == b.len()
                && a.iter().zip(b).all(|(a, b)| a.path == b.path && a.kind == b.kind)
        }
        (Listing::Failed(a), Listing::Failed(b)) => a == b,
        _ => false,
    }
}

fn read_batch(root: &Path, paths: Vec<PathBuf>) -> Vec<(PathBuf, Listing)> {
    paths.into_iter().map(|path| {
        let listing = match read_folder(root, &path) {
            Ok(entries) => Listing::Ready(entries),
            Err(error) => Listing::Failed(reason(error)),
        };
        (path, listing)
    }).collect()
}

/// One reader serves both expansion and refresh. A burst queues one more batch
/// without starving the visible tree; closing a subtree invalidates only that subtree.
#[derive(Default)]
struct FolderReads {
    cache: HashMap<PathBuf, Listing>,
    reading: bool,
    reload: bool,
    closed_during_read: HashSet<PathBuf>,
}

impl FolderReads {
    fn load(&mut self, path: PathBuf) {
        self.cache.entry(path).or_insert(Listing::Loading);
    }

    fn collapse(&mut self, path: &Path) {
        self.cache.retain(|folder, _| !folder.starts_with(path));
        // If the folder is reopened before completion, its old result is still stale.
        if self.reading { self.closed_during_read.insert(path.to_owned()); }
    }

    fn next_batch(&mut self) -> Option<Vec<PathBuf>> {
        if self.reading { return None; }
        let all = std::mem::take(&mut self.reload);
        let paths: Vec<_> = self.cache.iter()
            .filter(|(_, listing)| all || matches!(listing, Listing::Loading))
            .map(|(path, _)| path.clone())
            .collect();
        self.reading = !paths.is_empty();
        self.reading.then_some(paths)
    }

    fn complete(&mut self, results: Vec<(PathBuf, Listing)>, expanded: &HashSet<PathBuf>) -> bool {
        self.reading = false;
        let mut changed = false;
        for (path, listing) in results {
            if !self.closed_during_read.is_empty()
                && path.ancestors().any(|p| self.closed_during_read.contains(p)) { continue; }
            let Some(cached) = self.cache.get(&path) else { continue; };
            if same_listing(cached, &listing) { continue; }
            if let Some(Listing::Ready(old)) = self.cache.remove(&path) {
                // A removed open folder no longer belongs to the visible batch,
                // even if its own result arrives after its parent's.
                for child in old.iter().take_while(|child| child.kind == Kind::Folder) {
                    if !self.cache.contains_key(&child.path) { continue; }
                    let remains = matches!(&listing, Listing::Ready(new) if new
                        .binary_search_by(|entry| entry.sort_key().cmp(&child.sort_key())).is_ok());
                    if !remains {
                        self.cache.retain(|folder, _| !folder.starts_with(&child.path));
                    }
                }
            }
            if let Listing::Ready(entries) = &listing {
                for entry in entries.iter().take_while(|entry| entry.kind == Kind::Folder) {
                    if expanded.contains(&entry.path) && !self.cache.contains_key(&entry.path) {
                        self.load(entry.path.clone());
                    }
                }
            }
            self.cache.insert(path, listing);
            changed = true;
        }
        self.closed_during_read.clear();
        changed
    }
}

enum Row {
    Entry(usize, Arc<Entry>),
    Note(usize, &'static str),
    /// The name field of a file or folder being created.
    Create(usize),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum EditKind {
    File,
    Folder,
    Rename,
}

/// A name being typed in the tree: a new item inside `folder`, or a rename of `target`.
struct Edit {
    kind: EditKind,
    folder: PathBuf,
    target: Option<PathBuf>,
    input: Entity<InputState>,
    _events: Subscription,
}

struct Walk<'a> {
    folders: &'a HashMap<PathBuf, Listing>,
    expanded: &'a HashSet<PathBuf>,
    query: &'a str,
    /// Where a new item's name field goes.
    creating: Option<&'a Path>,
}

fn collect_rows(walk: &Walk, folder: &Path, depth: usize, rows: &mut Vec<Row>) {
    let creating_here = walk.creating == Some(folder);
    if creating_here {
        rows.push(Row::Create(depth));
    }
    let entries = match walk.folders.get(folder) {
        Some(Listing::Ready(entries)) => entries,
        other => {
            let message = match other {
                Some(Listing::Failed(message)) => *message,
                _ => "Lendo pasta…",
            };
            if depth == 0 || walk.query.is_empty() {
                rows.push(Row::Note(depth, message));
            }
            return;
        }
    };
    if entries.is_empty() && walk.query.is_empty() && !creating_here {
        rows.push(Row::Note(depth, "Pasta vazia."));
    }
    for entry in entries {
        let matched = entry.search.contains(walk.query);
        let open = entry.kind == Kind::Folder && walk.expanded.contains(&entry.path);
        if !matched && !open {
            continue;
        }
        let index = rows.len();
        rows.push(Row::Entry(depth, entry.clone()));
        if open {
            collect_rows(walk, &entry.path, depth + 1, rows);
            // Keep a nonmatching ancestor only when it leads to a matching entry.
            if !matched && rows.len() == index + 1 {
                rows.pop();
            }
        }
    }
}

pub struct Explorer {
    root: PathBuf,
    root_name: SharedString,
    filter: Entity<InputState>,
    query: String,
    reads: FolderReads,
    expanded: HashSet<PathBuf>,
    rows: Vec<Row>,
    edit: Option<Edit>,
    error: Option<SharedString>,
    /// Git status code per changed file, and the strongest code below each changed folder.
    git: HashMap<PathBuf, char>,
    ignored: Arc<HashSet<PathBuf>>,
    /// The checked-out branch, once Git was read; the header copies it.
    branch: Option<String>,
    /// The name was just copied; its check is showing.
    copied: bool,
    /// The entry last clicked, marked in the tree.
    selected: Option<PathBuf>,
    owner: WeakEntity<crate::Phoenix>,
    scroll: UniformListScrollHandle,
}

impl Explorer {
    pub fn new(
        root: PathBuf,
        owner: WeakEntity<crate::Phoenix>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let filter =
            cx.new(|cx| InputState::new(window, cx).placeholder("Filtrar nas pastas abertas"));
        cx.subscribe(&filter, |this, input, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.query = input.read(cx).value().trim().to_lowercase();
                this.rebuild(cx);
            }
        })
        .detach();
        let root_name = root
            .file_name()
            .unwrap_or(root.as_os_str())
            .to_string_lossy()
            .into_owned()
            .into();
        let mut view = Self {
            root,
            root_name,
            filter,
            query: String::new(),
            reads: FolderReads::default(),
            expanded: HashSet::new(),
            rows: Vec::new(),
            edit: None,
            error: None,
            git: HashMap::new(),
            ignored: Arc::default(),
            branch: None,
            copied: false,
            scroll: UniformListScrollHandle::new(),
            selected: None,
            owner,
        };
        view.refresh(cx);
        view
    }

    fn rebuild(&mut self, cx: &mut Context<Self>) {
        self.rows.clear();
        let creating = self
            .edit
            .as_ref()
            .filter(|edit| edit.kind != EditKind::Rename)
            .map(|edit| edit.folder.as_path());
        let walk = Walk {
            folders: &self.reads.cache,
            expanded: &self.expanded,
            query: &self.query,
            creating,
        };
        collect_rows(&walk, &self.root, 0, &mut self.rows);
        if self.rows.is_empty() {
            self.rows
                .push(Row::Note(0, "Nenhum nome nas pastas abertas."));
        }
        cx.notify();
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.reads.cache.is_empty() { self.reads.load(self.root.clone()); }
        self.reload(cx);
        self.rebuild(cx);
    }

    pub(crate) fn sync_without_git(&mut self, cx: &mut Context<Self>) {
        if self.branch.take().is_some() || !self.git.is_empty() || !self.ignored.is_empty() {
            self.git.clear();
            self.ignored = Arc::default();
            cx.notify();
        }
        self.reload(cx);
    }

    /// Re-read the folders already shown, keeping the tree in place while it updates.
    fn reload(&mut self, cx: &mut Context<Self>) {
        self.reads.reload = true;
        self.schedule_read(cx);
    }

    fn schedule_read(&mut self, cx: &mut Context<Self>) {
        let Some(paths) = self.reads.next_batch() else { return; };
        let root = self.root.clone();
        let task = cx.background_spawn(async move { read_batch(&root, paths) });
        cx.spawn(async move |this, cx| {
            let results = task.await;
            let _ = this.update(cx, |view, cx| {
                if view.reads.complete(results, &view.expanded) {
                    view.rebuild(cx);
                }
                view.schedule_read(cx);
            });
        })
        .detach();
    }

    /// Take the repository's uncommitted changes as tree colors, and pick up files the
    /// change that triggered this refresh may have added or removed.
    pub fn sync_git(&mut self, repo: &Snapshot, cx: &mut Context<Self>) {
        // Conflicts outrank modifications, which outrank deletions, additions and renames.
        let rank = |code: char| match code {
            'U' => 5,
            'M' | 'T' => 4,
            'D' => 3,
            'A' | '?' => 2,
            _ => 1,
        };
        let mut git: HashMap<PathBuf, char> = HashMap::new();
        let mut mark = |path: PathBuf, code: char| {
            let slot = git.entry(path).or_insert(code);
            if rank(code) > rank(*slot) {
                *slot = code;
            }
        };
        for change in repo.files.iter().filter(|c| !matches!(c.side, Side::Branch(_))) {
            // Rebuild the path from components so Git's slashes compare like Windows paths.
            let path: PathBuf = repo
                .root
                .components()
                .chain(Path::new(&change.path).components())
                .collect();
            for folder in path.ancestors().skip(1) {
                if !folder.starts_with(&self.root) || folder == self.root {
                    break;
                }
                mark(folder.to_owned(), change.code);
            }
            mark(path, change.code);
        }
        let branch = Some(&repo.branch).filter(|b| self.branch.as_ref() != Some(b));
        if let Some(branch) = branch {
            self.branch = Some(branch.clone());
            cx.notify();
        }
        if git != self.git {
            self.git = git;
            cx.notify();
        }
        if self.ignored != repo.ignored {
            self.ignored = repo.ignored.clone();
            cx.notify();
        }
        self.reload(cx);
    }

    fn load(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.reads.load(path);
        self.schedule_read(cx);
    }

    fn select(&mut self, entry: &Entry, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected.as_ref() != Some(&entry.path) {
            self.selected = Some(entry.path.clone());
            cx.notify();
        }
        if entry.kind == Kind::Folder {
            if !self.expanded.remove(&entry.path) {
                self.expanded.insert(entry.path.clone());
                self.load(entry.path.clone(), cx);
            } else {
                self.reads.collapse(&entry.path);
            }
            self.rebuild(cx);
            return;
        }
        let _ = self.owner.update(cx, |owner, cx| {
            owner.open_document(entry.path.clone(), window, cx);
        });
    }

    /// Start typing a name: a new file or folder in `folder`, or a new name for `target`.
    fn begin(
        &mut self,
        kind: EditKind,
        folder: PathBuf,
        target: Option<&Entry>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if folder != self.root && self.expanded.insert(folder.clone()) {
            self.load(folder.clone(), cx);
        }
        let current = target.map(|entry| entry.name.clone());
        let placeholder = match kind {
            EditKind::File => "Nome do arquivo",
            EditKind::Folder => "Nome da pasta",
            EditKind::Rename => "Novo nome",
        };
        let input = cx.new(|cx| {
            let state = InputState::new(window, cx).placeholder(placeholder);
            match &current {
                Some(name) => state.default_value(name.clone()),
                None => state,
            }
        });
        let _events = cx.subscribe_in(&input, window, |view, input, event, window, cx| {
            let ours = view.edit.as_ref().is_some_and(|edit| edit.input == *input);
            match event {
                InputEvent::PressEnter { .. } if ours => view.commit(window, cx),
                InputEvent::Blur if ours => view.cancel(cx),
                _ => {}
            }
        });
        input.update(cx, |state, cx| {
            state.focus(window, cx);
            if current.is_some() {
                state.select_all(window, cx);
            }
        });
        self.error = None;
        self.edit = Some(Edit {
            kind,
            folder,
            target: target.map(|entry| entry.path.clone()),
            input,
            _events,
        });
        self.rebuild(cx);
    }

    fn cancel(&mut self, cx: &mut Context<Self>) {
        if self.edit.take().is_some() {
            self.error = None;
            self.rebuild(cx);
        }
    }

    fn commit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(edit) = &self.edit else { return };
        let name = edit.input.read(cx).value().trim().to_owned();
        if let Some(problem) = invalid_name(&name) {
            self.error = Some(problem.into());
            cx.notify();
            return;
        }
        let edit = self.edit.take().expect("checked above");
        let root = self.root.clone();
        let kind = edit.kind;
        let target = edit.target.clone();
        if target.as_ref().and_then(|t| t.file_name()) == Some(name.as_ref()) {
            self.rebuild(cx);
            return;
        }
        let task = cx.background_spawn({
            let (folder, target) = (edit.folder.clone(), target.clone());
            async move {
                match (kind, target) {
                    (EditKind::File, _) => files::create_file(&root, &folder, &name),
                    (EditKind::Folder, _) => files::create_folder(&root, &folder, &name),
                    (EditKind::Rename, Some(from)) => files::rename(&root, &from, &name),
                    (EditKind::Rename, None) => Err(io::ErrorKind::InvalidInput.into()),
                }
            }
        });
        self.rebuild(cx);
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |view, window, cx| {
                match result {
                    Ok(path) => {
                        view.error = None;
                        let owner = view.owner.clone();
                        let _ = owner.update(cx, |owner, cx| match (kind, &target) {
                            (EditKind::File, _) => owner.open_document(path.clone(), window, cx),
                            (EditKind::Rename, Some(from)) => {
                                owner.documents_moved(from, &path, cx)
                            }
                            _ => {}
                        });
                        if kind == EditKind::Rename
                            && let Some(from) = &target
                            && view.expanded.remove(from)
                        {
                            view.expanded.insert(path);
                        }
                    }
                    Err(error) => view.error = Some(reason(error).into()),
                }
                view.refresh(cx);
            });
        })
        .detach();
    }

    fn deletion_plan(&mut self, target: &RemovalTarget, cx: &mut Context<Self>) -> Option<RemovalPlan> {
        let owner = self.owner.upgrade()?;
        match owner.read(cx).plan_removal(target, cx) {
            Ok(plan) => Some(plan),
            Err(message) => {
                self.error = Some(message.into());
                cx.notify();
                None
            }
        }
    }

    fn delete(&mut self, path: PathBuf, name: SharedString, window: &mut Window, cx: &mut Context<Self>) {
        let task = cx.background_spawn(async move {
            let resolved = RemovalTarget::resolve(&path);
            (path, resolved)
        });
        cx.spawn_in(window, async move |this, cx| {
            let (path, resolved) = task.await;
            let _ = this.update_in(cx, |view, window, cx| match resolved {
                Ok(target) => view.confirm_delete(path, target, name, window, cx),
                Err(error) => {
                    view.error = Some(reason(error).into());
                    cx.notify();
                }
            });
        }).detach();
    }

    fn confirm_delete(
        &mut self, path: PathBuf, target: RemovalTarget, name: SharedString,
        window: &mut Window, cx: &mut Context<Self>,
    ) {
        if self.deletion_plan(&target, cx).is_none() {
            return;
        }
        confirm(
            "Mover para a Lixeira?",
            &format!("{name} será movido para a Lixeira do Windows."),
            "Mover para a Lixeira",
            true,
            window,
            cx,
            move |view, window, cx| {
                let Some(plan) = view.deletion_plan(&target, cx) else { return; };
                let owner = view.owner.clone();
                let root = view.root.clone();
                let task = cx.background_spawn(async move { files::recycle(&root, &path) });
                cx.spawn_in(window, async move |this, cx| {
                    let result = task.await;
                    // The user can switch projects and release this Explorer while the
                    // shell works. Reconcile every tab on the window's owner regardless.
                    let _ = owner.update_in(cx, |owner, window, cx| match &result {
                        Ok(()) => owner.documents_removed(&plan, window, cx),
                        Err(error) => {
                            owner.notice = format!("Não foi possível mover para a Lixeira: {error}");
                            cx.notify();
                        }
                    });
                    let _ = this.update(cx, |view, cx| {
                        view.error = result.err().map(|error| error.to_string().into());
                        view.refresh(cx);
                    });
                })
                .detach();
            },
        );
    }

    fn reveal(&mut self, path: &Path, select: bool, cx: &mut Context<Self>) {
        if let Err(error) = files::reveal(path, select) {
            self.error = Some(format!("Não foi possível abrir o Explorador: {error}").into());
            cx.notify();
        }
    }

    fn relative(&self, path: &Path) -> String {
        path.strip_prefix(&self.root)
            .unwrap_or(path)
            .display()
            .to_string()
    }

    /// The context menu of an entry, or of the project folder when `entry` is `None`.
    fn menu(
        this: WeakEntity<Self>,
        root: PathBuf,
        entry: Option<Arc<Entry>>,
    ) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static {
        move |menu, _, _| {
            let item = |label: &'static str,
                        icon: &'static str,
                        run: Box<dyn Fn(&mut Explorer, &mut Window, &mut Context<Explorer>)>| {
                let this = this.clone();
                let entry = if label == "Mover para a Lixeira" {
                    crate::workspace::Entry::Danger
                } else {
                    crate::workspace::Entry::Normal
                };
                crate::workspace::menu_entry(label, icon, entry)
                    .on_click(move |_, window, cx| {
                        let _ = this.update(cx, |view, cx| run(view, window, cx));
                    })
            };
            let (path, folder) = match &entry {
                Some(entry) if entry.kind == Kind::Folder => (entry.path.clone(), entry.path.clone()),
                Some(entry) => (
                    entry.path.clone(),
                    entry.path.parent().unwrap_or(&root).to_owned(),
                ),
                None => (root.clone(), root.clone()),
            };
            let mut menu = menu;
            if let Some(entry) = entry.clone().filter(|e| e.kind == Kind::File) {
                menu = menu
                    .item(item(
                        "Abrir",
                        "icons/file-pen.svg",
                        Box::new(move |view, window, cx| view.select(&entry, window, cx)),
                    ))
                    .separator();
            }
            if entry.as_ref().is_none_or(|e| e.kind == Kind::Folder) {
                let (file_folder, dir_folder) = (folder.clone(), folder.clone());
                menu = menu
                    .item(item(
                        "Novo arquivo",
                        "icons/file-plus.svg",
                        Box::new(move |view, window, cx| {
                            view.begin(EditKind::File, file_folder.clone(), None, window, cx)
                        }),
                    ))
                    .item(item(
                        "Nova pasta",
                        "icons/folder-plus.svg",
                        Box::new(move |view, window, cx| {
                            view.begin(EditKind::Folder, dir_folder.clone(), None, window, cx)
                        }),
                    ))
                    .separator();
            }
            if let Some(entry) = entry.clone() {
                let (renamed, deleted) = (entry.clone(), entry.clone());
                menu = menu
                    .item(item(
                        "Renomear",
                        "icons/pencil.svg",
                        Box::new(move |view, window, cx| {
                            let folder = renamed.path.parent().unwrap_or(&view.root).to_owned();
                            view.begin(EditKind::Rename, folder, Some(&renamed), window, cx)
                        }),
                    ))
                    .item(
                        item(
                            "Mover para a Lixeira",
                            "icons/trash.svg",
                            Box::new(move |view, window, cx| {
                                view.delete(deleted.path.clone(), deleted.name.clone(), window, cx)
                            }),
                        )
                        .danger(),
                    )
                    .separator();
            }
            let select = entry.is_some();
            let (shown, absolute, relative) = (path.clone(), path.clone(), path);
            menu.item(item(
                if select {
                    "Mostrar no Explorador de Arquivos"
                } else {
                    "Abrir no Explorador de Arquivos"
                },
                "icons/folder-search.svg",
                Box::new(move |view, _, cx| view.reveal(&shown, select, cx)),
            ))
            .item(item(
                "Copiar caminho",
                "icons/copy.svg",
                Box::new(move |_, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(absolute.display().to_string()))
                }),
            ))
            .when(select, |menu| {
                menu.item(item(
                    "Copiar caminho relativo",
                    "icons/copy.svg",
                    Box::new(move |view, _, cx| {
                        let text = view.relative(&relative);
                        cx.write_to_clipboard(ClipboardItem::new_string(text))
                    }),
                ))
            })
        }
    }

    fn name_field(&self, depth: usize, icon: IconName) -> Option<Div> {
        let edit = self.edit.as_ref()?;
        Some(
            div()
                .h(px(30.))
                .w_full()
                .min_w_0()
                .flex()
                .items_center()
                .gap(px(5.))
                .pl(px(18. + depth.min(10) as f32 * 12.))
                .pr_2()
                .child(Icon::new(icon).size(px(15.)).text_color(rgb(palette().muted)))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(Input::new(&edit.input).small()),
                ),
        )
    }

    fn row(&self, index: usize, row: &Row, cx: &Context<Self>) -> AnyElement {
        let line = div()
            .h(px(30.))
            .w_full()
            .min_w_0()
            .flex()
            .items_center()
            .gap(px(5.))
            .pr_2();
        let (depth, entry) = match row {
            Row::Note(depth, note) => {
                return line
                    .pl(px(14. + (*depth).min(10) as f32 * 12.))
                    .text_color(rgb(palette().faint))
                    .text_size(px(13.))
                    .child(*note)
                    .into_any_element();
            }
            Row::Create(depth) => {
                let icon = match self.edit.as_ref().map(|edit| edit.kind) {
                    Some(EditKind::Folder) => IconName::FolderClosed,
                    _ => IconName::File,
                };
                return self
                    .name_field(*depth, icon)
                    .map_or_else(|| line.into_any_element(), IntoElement::into_any_element);
            }
            Row::Entry(depth, entry) => (*depth, entry),
        };
        let open = entry.kind == Kind::Folder && self.expanded.contains(&entry.path);
        let icon = match entry.kind {
            Kind::Folder if open => IconName::FolderOpen,
            Kind::Folder => IconName::FolderClosed,
            Kind::Link => IconName::ExternalLink,
            Kind::Other => IconName::Ban,
            #[cfg(not(windows))]
            Kind::Unavailable => IconName::Ban,
            Kind::File => IconName::File,
        };
        let renaming = self
            .edit
            .as_ref()
            .is_some_and(|edit| edit.target.as_ref() == Some(&entry.path));
        if renaming && let Some(field) = self.name_field(depth, icon.clone()) {
            return field.into_any_element();
        }
        let target = entry.clone();
        let status = self.git.get(&entry.path).map(|&code| git_status(code));
        // Git reports the root of an ignored directory without listing its descendants.
        let ignored = status.is_none()
            && !self.ignored.is_empty()
            && entry.path.ancestors().any(|path| self.ignored.contains(path));
        let selected = self.selected.as_ref() == Some(&entry.path);
        let indent = 4. + depth.min(10) as f32 * 12.;
        // One guide per ancestor folder, under the center of its chevron.
        let guides = (0..depth.min(10)).map(|level| {
            div()
                .absolute()
                .top(px(-1.))
                .left(px(4. + level as f32 * 12. + 5.))
                .w(px(1.))
                .h(px(30.))
                .bg(wash(palette().faint, 0.45))
        });
        let line = div()
            .id(("explorer-row", index))
            .relative()
            .h(px(28.))
            .w_full()
            .min_w_0()
            .flex()
            .items_center()
            .gap(px(5.))
            .pl(px(indent))
            .pr_2()
            .rounded(px(6.))
            .role(Role::Button)
            .aria_label(entry.name.clone())
            .aria_selected(selected)
            .tab_index(0)
            .when(entry.kind == Kind::Folder, |d| d.aria_expanded(open))
            .focus_visible(|d| d.bg(rgb(palette().focus)))
            .when(selected, |d| d.bg(rgb(palette().accent_soft)))
            .when(!selected, |d| d.hover(|s| s.bg(rgb(palette().raised))))
            .cursor_pointer()
            .children(guides)
            .when(selected, |d| {
                d.child(
                    div()
                        .absolute()
                        .left_0()
                        .top(px(6.))
                        .bottom(px(6.))
                        .w(px(2.))
                        .rounded_full()
                        .bg(rgb(palette().accent)),
                )
            })
            .child(
                div()
                    .flex_none()
                    .w(px(12.))
                    .flex()
                    .items_center()
                    .text_color(rgb(if ignored { palette().faint } else { palette().muted }))
                    .when(entry.kind == Kind::Folder, |s| {
                        s.child(
                            Icon::new(if open {
                                IconName::ChevronDown
                            } else {
                                IconName::ChevronRight
                            })
                            .size(px(11.)),
                        )
                    }),
            )
            .child(
                Icon::new(icon)
                    .size(px(15.))
                    .text_color(rgb(if ignored {
                        palette().faint
                    } else if entry.kind == Kind::Folder {
                        palette().accent
                    } else if selected {
                        palette().text
                    } else {
                        palette().muted
                    })),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .when(entry.kind != Kind::Folder, |d| d.text_size(px(12.)))
                    .when_some(status.map(|(tint, _)| tint).or_else(|| ignored.then(|| palette().muted)), |d, tint| {
                        d.text_color(rgb(tint))
                    })
                    .child(entry.name.clone()),
            )
            .when_some(status, |d, (tint, letter)| {
                d.child(if entry.kind == Kind::Folder {
                    div()
                        .flex_none()
                        .size(px(6.))
                        .mr(px(3.))
                        .rounded_full()
                        .bg(rgb(tint))
                } else {
                    div()
                        .flex_none()
                        .text_size(px(11.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(tint))
                        .child(letter.to_string())
                })
            })
            .on_click(cx.listener(move |view, _, window, cx| view.select(&target, window, cx)))
            .context_menu(Self::menu(
                cx.weak_entity(),
                self.root.clone(),
                Some(entry.clone()),
            ));
        // Rows sit inset from the pane edges, so hover and selection read as rounded plates.
        div().w_full().px(px(6.)).py(px(1.)).child(line).into_any_element()
    }
}

impl Render for Explorer {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let header = div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(10.))
            .px(px(12.))
            .pt(px(12.))
            .pb(px(10.))
            .child(icon_tile("icons/folder-open.svg"))
            .child({
                // A branch name is what a merge request needs; a folder without Git copies its name.
                let (copy, what) = match &self.branch {
                    Some(branch) => (branch.clone(), format!("Clique para copiar a branch {branch}")),
                    None => (self.root_name.to_string(), "Clique para copiar o nome da pasta".to_owned()),
                };
                let tip: SharedString = what.into();
                let location = self.root.parent().map(|parent| parent.display().to_string());
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(1.))
                    .child(
                        copyable("explorer-root", self.root_name.clone(), self.copied)
                            .aria_label(tip.clone())
                            .tooltip(move |w, cx| Tooltip::new(tip.clone()).build(w, cx))
                            .on_click(cx.listener(move |view, _, _, cx| {
                                copy_with_check(view, copy.clone(), |v: &mut Explorer| &mut v.copied, cx)
                            })),
                    )
                    .children(location.map(|location| {
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(11.))
                            .text_color(rgb(palette().faint))
                            .child(location)
                    }))
            })
            .child(
                Button::new("explorer-new-file")
                    .ghost()
                    .small()
                    .icon(Icon::empty().path("icons/file-plus.svg"))
                    .tooltip("Novo arquivo")
                    .cursor_pointer()
                    .on_click(cx.listener(|view, _, window, cx| {
                        view.begin(EditKind::File, view.root.clone(), None, window, cx)
                    })),
            )
            .child(
                Button::new("explorer-new-folder")
                    .ghost()
                    .small()
                    .icon(Icon::empty().path("icons/folder-plus.svg"))
                    .tooltip("Nova pasta")
                    .cursor_pointer()
                    .on_click(cx.listener(|view, _, window, cx| {
                        view.begin(EditKind::Folder, view.root.clone(), None, window, cx)
                    })),
            )
            .child(
                Button::new("explorer-refresh")
                    .ghost()
                    .small()
                    .icon(IconName::RefreshCw)
                    .tooltip("Atualizar árvore")
                    .cursor_pointer()
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.refresh(cx);
                        let _ = view.owner.update(cx, |owner, cx| {
                            if let Some(review) = &owner.review {
                                review.update(cx, |r, cx| r.refresh(cx));
                            }
                        });
                    })),
            );
        let list = uniform_list(
            "explorer-files",
            self.rows.len(),
            cx.processor(|view, range: Range<usize>, _, cx| {
                range
                    .filter_map(|i| view.rows.get(i).map(|row| view.row(i, row, cx)))
                    .collect()
            }),
        )
        .track_scroll(&self.scroll)
        .size_full();
        div()
            .h_full()
            .w_full()
            .min_w_0()
            .min_h_0()
            .flex_1()
            .flex()
            .flex_col()
            .overflow_hidden()
            .text_size(px(14.))
            .text_color(rgb(palette().text))
            .capture_key_down(cx.listener(|view, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" && view.edit.is_some() {
                    view.cancel(cx);
                    cx.stop_propagation();
                }
            }))
            .child(header)
            .child(
                div().flex_none().px(px(12.)).pb(px(8.)).child(
                    Input::new(&self.filter)
                        .small()
                        .cleanable(true)
                        .prefix(Icon::new(IconName::Search).size(px(13.)))
                        .bg(rgb(palette().raised))
                        .border_color(rgb(palette().raised))
                        .rounded(px(8.)),
                ),
            )
            .when_some(self.error.clone(), |d, error| {
                d.child(
                    div()
                        .id("explorer-error")
                        .role(Role::Status)
                        .aria_label(error.clone())
                        .flex_none()
                        .px(px(14.))
                        .pb(px(8.))
                        .text_size(px(12.))
                        .text_color(rgb(palette().warning))
                        .child(error),
                )
            })
            .child(
                div()
                    .id("explorer-area")
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .overflow_hidden()
                    .pt(px(2.))
                    .child(list)
                    .vertical_scrollbar(&self.scroll)
                    .context_menu(Self::menu(cx.weak_entity(), self.root.clone(), None)),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{FolderReads, HashSet, Kind, Path, PathBuf, Row, Walk, collect_rows, read_batch, read_folder};
    use std::fs;

    fn visible_names(reads: &FolderReads, root: &Path, expanded: &HashSet<PathBuf>) -> Vec<String> {
        let mut rows = Vec::new();
        collect_rows(&Walk { folders: &reads.cache, expanded, query: "", creating: None }, root, 0, &mut rows);
        rows.into_iter().filter_map(|row| match row {
            Row::Entry(_, entry) => Some(entry.name.to_string()),
            _ => None,
        }).collect()
    }

    #[test]
    fn nested_listing_filters_git_and_sorts_folders_before_files() {
        let project = tempfile::tempdir().unwrap();
        let root = project.path();
        let folder = root.join("assets");
        fs::create_dir(&folder).unwrap();
        for name in [".GiT", "Zoo"] { fs::create_dir(folder.join(name)).unwrap(); }
        for name in ["b.txt", "Ação.txt"] { fs::write(folder.join(name), b"text").unwrap(); }
        let entries = read_folder(root, &folder).unwrap();
        assert_eq!(entries.iter().map(|e| e.name.as_ref()).collect::<Vec<&str>>(), ["Zoo", "Ação.txt", "b.txt"]);
        assert!(entries[0].kind == Kind::Folder && entries[1].kind == Kind::File);
        assert_eq!(entries[1].path, folder.join("Ação.txt"));
    }

    #[test]
    fn refresh_burst_publishes_each_completed_batch_and_queues_one_more() {
        let project = tempfile::tempdir().unwrap();
        let root = project.path();
        let mut reads = FolderReads::default();
        let expanded = HashSet::new();
        fs::write(root.join("initial"), b"initial").unwrap();
        reads.load(root.to_owned());
        let batch = reads.next_batch().unwrap();
        reads.complete(read_batch(root, batch), &expanded);
        fs::rename(root.join("initial"), root.join("intermediate")).unwrap();
        reads.reload = true;
        let delayed = read_batch(root, reads.next_batch().unwrap());
        fs::rename(root.join("intermediate"), root.join("latest")).unwrap();
        for _ in 0..8 {
            reads.reload = true;
            assert!(reads.next_batch().is_none());
        }
        assert_eq!(visible_names(&reads, root, &expanded), ["initial"]);
        reads.complete(delayed, &expanded);
        assert_eq!(visible_names(&reads, root, &expanded), ["intermediate"]);
        let batch = reads.next_batch().unwrap();
        reads.complete(read_batch(root, batch), &expanded);
        assert_eq!(visible_names(&reads, root, &expanded), ["latest"]);
        assert!(reads.next_batch().is_none());
    }

    #[test]
    fn reopening_before_a_delayed_expansion_finishes_reads_the_folder_again() {
        let project = tempfile::tempdir().unwrap();
        let root = project.path();
        let folder = root.join("assets");
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join("old"), b"old").unwrap();
        let expanded = HashSet::from([folder.clone()]);
        let mut reads = FolderReads::default();
        reads.load(root.to_owned());
        let batch = reads.next_batch().unwrap();
        reads.complete(read_batch(root, batch), &expanded);
        let delayed = read_batch(root, reads.next_batch().unwrap());
        reads.collapse(&folder);
        fs::rename(folder.join("old"), folder.join("new")).unwrap();
        reads.load(folder);
        reads.complete(delayed, &expanded);
        assert_eq!(visible_names(&reads, root, &expanded), ["assets"]);
        let batch = reads.next_batch().unwrap();
        reads.complete(read_batch(root, batch), &expanded);
        assert_eq!(visible_names(&reads, root, &expanded), ["assets", "new"]);
    }
}
