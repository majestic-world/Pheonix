//! The project file tree in the inspector: browse, filter, and manage files through the
//! context menu (new file or folder, rename, Recycle Bin, reveal in File Explorer, copy path).
use crate::{
    files::{self, Kind, guard_folders, invalid_name, kind, reason},
    modal::confirm,
    repository::{Side, Snapshot},
    theme::{git_status, palette},
    workspace::{copy_with_check, copyable},
};
use gpui::{prelude::*, *};
use gpui_kit::component::{
    Icon, IconName, Sizable,
    button::{Button, ButtonVariants},
    input::{Input, InputEvent, InputState},
    menu::{ContextMenuExt, PopupMenu},
    tooltip::Tooltip,
};
use std::{
    collections::{HashMap, HashSet},
    fs, io,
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

fn read_folder(root: &Path, path: &Path) -> io::Result<Vec<Arc<Entry>>> {
    let _guards = guard_folders(root, path)?;
    let mut entries = Vec::new();
    for item in fs::read_dir(path)? {
        let item = item?;
        let name = item.file_name().to_string_lossy().into_owned();
        if name.eq_ignore_ascii_case(".git") {
            continue;
        }
        entries.push(Arc::new(Entry {
            path: item.path(),
            search: name.to_lowercase(),
            name: name.into(),
            kind: item
                .metadata()
                .map(|meta| kind(&meta))
                .unwrap_or(Kind::Unavailable),
        }));
    }
    entries.sort_unstable_by(|a, b| {
        (a.kind != Kind::Folder, &a.search, &a.path).cmp(&(
            b.kind != Kind::Folder,
            &b.search,
            &b.path,
        ))
    });
    Ok(entries)
}

enum Listing {
    Loading,
    Ready(Vec<Arc<Entry>>),
    Failed(&'static str),
}

/// Whether a re-read folder shows the same entries, so an unchanged tree is not redrawn.
fn same_listing(old: Option<&Listing>, new: &Listing) -> bool {
    match (old, new) {
        (Some(Listing::Ready(a)), Listing::Ready(b)) => {
            a.len() == b.len()
                && a.iter().zip(b).all(|(a, b)| a.path == b.path && a.kind == b.kind)
        }
        (Some(Listing::Failed(a)), Listing::Failed(b)) => a == b,
        _ => false,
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
    folders: HashMap<PathBuf, Listing>,
    expanded: HashSet<PathBuf>,
    rows: Vec<Row>,
    revision: u64,
    edit: Option<Edit>,
    error: Option<SharedString>,
    /// Git status code per changed file, and the strongest code below each changed folder.
    git: HashMap<PathBuf, char>,
    /// The checked-out branch, once Git was read; the header copies it.
    branch: Option<String>,
    /// The name was just copied; its check is showing.
    copied: bool,
    owner: WeakEntity<crate::Phoenix>,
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
            folders: HashMap::new(),
            expanded: HashSet::new(),
            rows: Vec::new(),
            revision: 0,
            edit: None,
            error: None,
            git: HashMap::new(),
            branch: None,
            copied: false,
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
            folders: &self.folders,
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
        self.revision += 1;
        self.folders.clear();
        self.load(self.root.clone(), cx);
        self.rebuild(cx);
    }

    fn folder_visible(&self, folder: &Path) -> bool {
        folder.starts_with(&self.root) && folder.ancestors()
            .take_while(|p| *p != self.root)
            .all(|p| self.expanded.contains(p))
    }

    pub(crate) fn sync_without_git(&mut self, cx: &mut Context<Self>) {
        if self.branch.take().is_some() || !self.git.is_empty() {
            self.git.clear();
            cx.notify();
        }
        self.reload(cx);
    }

    /// Re-read the folders already shown, keeping the tree in place while it updates.
    fn reload(&mut self, cx: &mut Context<Self>) {
        let revision = self.revision;
        let root = self.root.clone();
        let paths: Vec<PathBuf> = self
            .folders
            .iter()
            .filter(|(_, listing)| !matches!(listing, Listing::Loading))
            .map(|(path, _)| path.clone())
            .collect();
        let task = cx.background_spawn(async move {
            paths
                .into_iter()
                .map(|path| {
                    let result = read_folder(&root, &path);
                    (path, result)
                })
                .collect::<Vec<_>>()
        });
        cx.spawn(async move |this, cx| {
            let results = task.await;
            let _ = this.update(cx, |view, cx| {
                if view.revision != revision {
                    return;
                }
                let mut changed = false;
                for (path, result) in results {
                    if !view.folder_visible(&path) { continue; }
                    let listing = match result {
                        Ok(entries) => Listing::Ready(entries),
                        Err(e) => Listing::Failed(reason(e)),
                    };
                    if !same_listing(view.folders.get(&path), &listing) {
                        view.folders.insert(path, listing);
                        changed = true;
                    }
                }
                if changed {
                    view.rebuild(cx);
                }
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
        self.reload(cx);
    }

    fn load(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if self.folders.contains_key(&path) {
            return;
        }
        self.folders.insert(path.clone(), Listing::Loading);
        let revision = self.revision;
        let root = self.root.clone();
        let task = cx.background_spawn(async move {
            let result = read_folder(&root, &path);
            (path, result)
        });
        cx.spawn(async move |this, cx| {
            let (path, result) = task.await;
            let _ = this.update(cx, |view, cx| {
                if view.revision != revision || !view.folder_visible(&path) {
                    return;
                }
                let listing = match result {
                    Ok(entries) => {
                        for entry in &entries {
                            if entry.kind == Kind::Folder && view.expanded.contains(&entry.path) {
                                view.load(entry.path.clone(), cx);
                            }
                        }
                        Listing::Ready(entries)
                    }
                    Err(e) => Listing::Failed(reason(e)),
                };
                view.folders.insert(path, listing);
                view.rebuild(cx);
            });
        })
        .detach();
    }

    fn select(&mut self, entry: &Entry, window: &mut Window, cx: &mut Context<Self>) {
        if entry.kind == Kind::Folder {
            if !self.expanded.remove(&entry.path) {
                self.expanded.insert(entry.path.clone());
                self.load(entry.path.clone(), cx);
            } else {
                self.folders.retain(|path, _| !path.starts_with(&entry.path));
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

    fn deletion_plan(&mut self, path: &Path, cx: &mut Context<Self>) -> Option<crate::tabs::RemovalPlan> {
        let owner = self.owner.upgrade()?;
        match owner.read(cx).plan_removal(path, cx) {
            Ok(plan) => Some(plan),
            Err(message) => {
                self.error = Some(message.into());
                cx.notify();
                None
            }
        }
    }

    fn delete(&mut self, path: PathBuf, name: SharedString, window: &mut Window, cx: &mut Context<Self>) {
        if self.deletion_plan(&path, cx).is_none() {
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
                let Some(plan) = view.deletion_plan(&path, cx) else { return; };
                let owner = view.owner.clone();
                let root = view.root.clone();
                let task = cx.background_spawn({
                    let path = path.clone();
                    async move { files::recycle(&root, &path) }
                });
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
            Kind::Unavailable | Kind::Other => IconName::Ban,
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
        line.id(("explorer-row", index))
            .role(Role::Button)
            .aria_label(entry.name.clone())
            .tab_index(0)
            .when(entry.kind == Kind::Folder, |d| d.aria_expanded(open))
            .focus_visible(|d| d.bg(rgb(palette().focus)))
            .pl(px(6. + depth.min(10) as f32 * 12.))
            .hover(|s| s.bg(rgb(palette().raised)))
            .cursor_pointer()
            .child(
                div()
                    .flex_none()
                    .w(px(12.))
                    .flex()
                    .items_center()
                    .text_color(rgb(palette().muted))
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
                    .text_color(rgb(if entry.kind == Kind::Folder {
                        palette().accent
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
                    .when_some(status, |d, (tint, _)| d.text_color(rgb(tint)))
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
            ))
            .into_any_element()
    }
}

impl Render for Explorer {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let header = div()
            .flex_none()
            .flex()
            .items_center()
            .gap_2()
            .px(px(14.))
            .h(px(44.))
            .child(
                Icon::new(IconName::FolderOpen)
                    .size(px(16.))
                    .text_color(rgb(palette().accent)),
            )
            .child({
                // A branch name is what a merge request needs; a folder without Git copies its name.
                let (copy, what) = match &self.branch {
                    Some(branch) => (branch.clone(), format!("Clique para copiar a branch {branch}")),
                    None => (self.root_name.to_string(), "Clique para copiar o nome da pasta".to_owned()),
                };
                let tip: SharedString = what.into();
                div().flex_1().min_w_0().child(
                    copyable("explorer-root", self.root_name.clone(), self.copied)
                        .aria_label(tip.clone())
                        .tooltip(move |w, cx| Tooltip::new(tip.clone()).build(w, cx))
                        .on_click(cx.listener(move |view, _, _, cx| {
                            copy_with_check(view, copy.clone(), |v: &mut Explorer| &mut v.copied, cx)
                        })),
                )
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
                    .on_click(cx.listener(|view, _, _, cx| view.refresh(cx))),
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
            .bg(rgb(palette().panel))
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
                div().flex_none().px(px(10.)).pb(px(10.)).child(
                    Input::new(&self.filter)
                        .small()
                        .cleanable(true)
                        .prefix(Icon::new(IconName::Search).size(px(13.))),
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
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .overflow_hidden()
                    .border_t_1()
                    .border_color(rgb(palette().line))
                    .child(list)
                    .context_menu(Self::menu(cx.weak_entity(), self.root.clone(), None)),
            )
    }
}
