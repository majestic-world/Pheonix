use gpui::{prelude::*, *};
use gpui_kit::component::{
    Icon, IconName, Sizable,
    button::{Button, ButtonVariants},
    input::{Input, InputEvent, InputState},
};
#[cfg(windows)]
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::{
    collections::{HashMap, HashSet},
    fs::{self, Metadata, OpenOptions},
    io::{self, Read},
    ops::Range,
    path::{Path, PathBuf},
    sync::Arc,
};

const PANEL: u32 = 0x17181c;
const SURFACE: u32 = 0x101114;
const EDGE: u32 = 0x303139;
const TEXT: u32 = 0xececf0;
const MUTED: u32 = 0xa5a6b2;
const ACCENT: u32 = 0xb8aaef;
const SELECTED: u32 = 0x2b2837;
const PREVIEW_BYTES: usize = 16 * 1024;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Folder,
    File,
    Link,
    Other,
    Unavailable,
}

fn kind(meta: &Metadata) -> Kind {
    #[cfg(windows)]
    if meta.file_attributes() & 0x400 != 0 {
        // FILE_ATTRIBUTE_REPARSE_POINT, including junctions
        return Kind::Link;
    }
    if meta.file_type().is_symlink() {
        Kind::Link
    } else if meta.is_dir() {
        Kind::Folder
    } else if meta.is_file() {
        Kind::File
    } else {
        Kind::Other
    }
}

fn check_folders(root: &Path, path: &Path) -> io::Result<()> {
    for folder in path.ancestors() {
        if kind(&fs::symlink_metadata(folder)?) != Kind::Folder {
            return Err(io::ErrorKind::NotADirectory.into());
        }
        if folder == root {
            return Ok(());
        }
    }
    Err(io::ErrorKind::InvalidInput.into())
}

fn reason(error: io::Error) -> &'static str {
    match error.kind() {
        io::ErrorKind::PermissionDenied => "Acesso negado.",
        io::ErrorKind::NotFound => "Item não encontrado. Atualize a árvore.",
        io::ErrorKind::NotADirectory => "Pasta indisponível. Links não são seguidos.",
        _ => "Falha de leitura. Verifique o acesso e atualize a árvore.",
    }
}

struct Entry {
    path: PathBuf,
    name: SharedString,
    search: String,
    kind: Kind,
}

fn read_folder(root: &Path, path: &Path) -> io::Result<Vec<Arc<Entry>>> {
    check_folders(root, path)?;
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

enum PreviewBody {
    Notice(&'static str),
    Text { text: SharedString, truncated: bool },
}

fn read_preview(root: &Path, path: &Path) -> io::Result<PreviewBody> {
    check_folders(root, path.parent().ok_or(io::ErrorKind::InvalidInput)?)?;
    let unsupported = || PreviewBody::Notice("A prévia só abre arquivos de texto comuns.");
    if kind(&fs::symlink_metadata(path)?) != Kind::File {
        return Ok(unsupported());
    }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    options.custom_flags(0x0020_0000); // FILE_FLAG_OPEN_REPARSE_POINT
    let file = options.open(path)?;
    let meta = file.metadata()?;
    if kind(&meta) != Kind::File {
        return Ok(unsupported());
    }
    let mut bytes = Vec::with_capacity(meta.len().min((PREVIEW_BYTES + 1) as u64) as usize);
    file.take((PREVIEW_BYTES + 1) as u64)
        .read_to_end(&mut bytes)?;
    let truncated = bytes.len() > PREVIEW_BYTES;
    bytes.truncate(PREVIEW_BYTES);
    let binary =
        || PreviewBody::Notice("Prévia indisponível: arquivo binário ou texto fora de UTF-8.");
    match std::str::from_utf8(&bytes) {
        Ok(_) => {}
        Err(err) if truncated && err.error_len().is_none() => bytes.truncate(err.valid_up_to()),
        Err(_) => return Ok(binary()),
    }
    let text = String::from_utf8(bytes).expect("validated UTF-8 prefix");
    if text
        .chars()
        .any(|ch| ch.is_control() && !matches!(ch, '\t' | '\r' | '\n'))
    {
        return Ok(binary());
    }
    if text.is_empty() {
        return Ok(PreviewBody::Notice("Arquivo vazio."));
    }
    Ok(PreviewBody::Text {
        text: text.into(),
        truncated,
    })
}

enum Listing {
    Loading,
    Ready(Vec<Arc<Entry>>),
    Failed(&'static str),
}

enum Row {
    Entry(usize, Arc<Entry>),
    Note(usize, &'static str),
}

fn collect_rows(
    folder: &Path,
    depth: usize,
    folders: &HashMap<PathBuf, Listing>,
    expanded: &HashSet<PathBuf>,
    query: &str,
    rows: &mut Vec<Row>,
) {
    let entries = match folders.get(folder) {
        Some(Listing::Ready(entries)) => entries,
        other => {
            let message = match other {
                Some(Listing::Failed(message)) => *message,
                _ => "Lendo pasta…",
            };
            if depth == 0 || query.is_empty() {
                rows.push(Row::Note(depth, message));
            }
            return;
        }
    };
    if entries.is_empty() && query.is_empty() {
        rows.push(Row::Note(depth, "Pasta vazia."));
    }
    for entry in entries {
        let matched = entry.search.contains(query);
        let open = entry.kind == Kind::Folder && expanded.contains(&entry.path);
        if !matched && !open {
            continue;
        }
        let index = rows.len();
        rows.push(Row::Entry(depth, entry.clone()));
        if open {
            collect_rows(&entry.path, depth + 1, folders, expanded, query, rows);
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
    preview_id: u64,
    preview: Option<(Arc<Entry>, PreviewBody)>,
}

impl Explorer {
    pub fn new(root: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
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
            preview_id: 0,
            preview: None,
        };
        view.refresh(cx);
        view
    }

    fn rebuild(&mut self, cx: &mut Context<Self>) {
        self.rows.clear();
        collect_rows(
            &self.root,
            0,
            &self.folders,
            &self.expanded,
            &self.query,
            &mut self.rows,
        );
        if self.rows.is_empty() {
            self.rows
                .push(Row::Note(0, "Nenhum nome nas pastas abertas."));
        }
        cx.notify();
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        self.revision += 1;
        self.preview = None;
        self.folders.clear();
        self.load(self.root.clone(), cx);
        self.rebuild(cx);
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
                if view.revision != revision {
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

    fn select(&mut self, entry: Arc<Entry>, cx: &mut Context<Self>) {
        if entry.kind == Kind::Folder {
            if !self.expanded.remove(&entry.path) {
                self.expanded.insert(entry.path.clone());
                self.load(entry.path.clone(), cx);
            }
            self.rebuild(cx);
            return;
        }
        self.preview_id += 1;
        let request = self.preview_id;
        let message = match entry.kind {
            Kind::File => "Lendo arquivo…",
            Kind::Link => "Links e junções não são seguidos.",
            Kind::Unavailable => "Arquivo indisponível. Atualize a árvore.",
            Kind::Other => "Este tipo de arquivo não tem prévia.",
            Kind::Folder => unreachable!(),
        };
        let read = entry.kind == Kind::File;
        self.preview = Some((entry.clone(), PreviewBody::Notice(message)));
        cx.notify();
        if !read {
            return;
        }
        let root = self.root.clone();
        let task = cx.background_spawn(async move {
            read_preview(&root, &entry.path).unwrap_or_else(|e| PreviewBody::Notice(reason(e)))
        });
        cx.spawn(async move |this, cx| {
            let body = task.await;
            let _ = this.update(cx, |view, cx| {
                if view.preview_id == request {
                    if let Some((_, current)) = &mut view.preview {
                        *current = body;
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    fn row(&self, index: usize, row: &Row, cx: &Context<Self>) -> AnyElement {
        let line = div()
            .h(px(28.))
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
                    .text_color(rgb(MUTED))
                    .text_size(px(12.))
                    .child(*note)
                    .into_any_element();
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
        let selected = self
            .preview
            .as_ref()
            .is_some_and(|(file, _)| file.path == entry.path);
        let target = entry.clone();
        line.id(("explorer-row", index))
            .role(Role::Button)
            .aria_label(entry.name.clone())
            .tab_index(0)
            .when(entry.kind == Kind::Folder, |d| d.aria_expanded(open))
            .focus_visible(|d| d.bg(rgb(SELECTED)))
            .pl(px(6. + depth.min(10) as f32 * 12.))
            .border_l_2()
            .border_color(rgb(if selected { ACCENT } else { PANEL }))
            .when(selected, |s| s.bg(rgb(SELECTED)))
            .hover(|s| s.bg(rgb(EDGE)))
            .cursor_pointer()
            .child(
                div()
                    .flex_none()
                    .w(px(12.))
                    .flex()
                    .items_center()
                    .text_color(rgb(MUTED))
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
                        ACCENT
                    } else {
                        MUTED
                    })),
            )
            .child(div().min_w_0().truncate().child(entry.name.clone()))
            .on_click(cx.listener(move |view, _, _, cx| view.select(target.clone(), cx)))
            .into_any_element()
    }

    fn preview_view(&self, entry: &Entry, body: &PreviewBody, cx: &Context<Self>) -> Div {
        let header = div()
            .flex_none()
            .flex()
            .items_center()
            .gap_2()
            .px_3()
            .py_1()
            .child(
                Icon::new(IconName::Eye)
                    .size(px(14.))
                    .text_color(rgb(ACCENT)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(entry.name.clone()),
            )
            .child(
                Button::new("explorer-close-preview")
                    .ghost()
                    .small()
                    .icon(IconName::Close)
                    .tooltip("Fechar prévia")
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.preview = None;
                        cx.notify();
                    })),
            );
        let mut pane = div()
            .flex()
            .flex_col()
            .min_w_0()
            .min_h_0()
            .max_h(relative(0.48))
            .border_t_1()
            .border_color(rgb(EDGE))
            .bg(rgb(SURFACE))
            .child(header);
        match body {
            PreviewBody::Notice(note) => {
                pane = pane.child(
                    div()
                        .px_3()
                        .pb_2()
                        .text_size(px(12.))
                        .text_color(rgb(MUTED))
                        .child(*note),
                )
            }
            PreviewBody::Text { text, truncated } => {
                let label = if *truncated {
                    "Somente leitura · primeiros 16 KiB"
                } else {
                    "Somente leitura"
                };
                pane = pane
                    .child(
                        div()
                            .flex_none()
                            .px_3()
                            .pb_1()
                            .text_size(px(11.))
                            .text_color(rgb(MUTED))
                            .child(label),
                    )
                    .child(
                        div()
                            .id("explorer-preview-text")
                            .min_w_0()
                            .min_h_0()
                            .overflow_y_scroll()
                            .px_3()
                            .pb_2()
                            .font_family("Consolas")
                            .text_size(px(12.))
                            .line_height(px(17.))
                            .child(text.clone()),
                    );
            }
        }
        pane
    }
}

impl Render for Explorer {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let header = div()
            .flex_none()
            .flex()
            .items_center()
            .gap_2()
            .px_3()
            .h(px(38.))
            .child(
                Icon::new(IconName::FolderOpen)
                    .size(px(16.))
                    .text_color(rgb(ACCENT)),
            )
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .truncate()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(self.root_name.clone()),
            )
            .child(
                Button::new("explorer-refresh")
                    .ghost()
                    .small()
                    .icon(IconName::RefreshCw)
                    .tooltip("Atualizar árvore")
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
        let mut panel = div()
            .h_full()
            .w_full()
            .min_w_0()
            .min_h_0()
            .flex_1()
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(rgb(PANEL))
            .font_family("Segoe UI")
            .text_size(px(13.))
            .text_color(rgb(TEXT))
            .child(header)
            .child(
                div().flex_none().px_2().pb_2().child(
                    Input::new(&self.filter)
                        .small()
                        .cleanable(true)
                        .prefix(Icon::new(IconName::Search).size(px(13.))),
                ),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .overflow_hidden()
                    .border_t_1()
                    .border_color(rgb(EDGE))
                    .child(list),
            );
        if let Some((entry, body)) = &self.preview {
            panel = panel.child(self.preview_view(entry, body, cx));
        }
        panel
    }
}
