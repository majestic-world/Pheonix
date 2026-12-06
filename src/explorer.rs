use gpui::{prelude::*, *};
use gpui_kit::component::{
    ActiveTheme, Icon, IconName, Rope, Sizable,
    button::{Button, ButtonVariants},
    highlighter::{HighlightTheme, Language, SyntaxHighlighter},
    input::{Input, InputEvent, InputState},
};
#[cfg(windows)]
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::{
    collections::{HashMap, HashSet},
    fmt::Write as _,
    fs::{self, Metadata, OpenOptions},
    io::{self, Read},
    ops::Range,
    path::{Component, Path, PathBuf},
    sync::Arc,
};

const PANEL: u32 = 0x17181c;
const SURFACE: u32 = 0x101114;
const EDGE: u32 = 0x303139;
const TEXT: u32 = 0xececf0;
const MUTED: u32 = 0xa5a6b2;
const ACCENT: u32 = 0xb8aaef;
const SELECTED: u32 = 0x2b2837;
const DOCUMENT_BYTES: usize = 16 * 1024;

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

// Keep each Windows directory pinned against replacement until the caller finishes its I/O.
fn guard_folders(root: &Path, path: &Path) -> io::Result<Vec<fs::File>> {
    let relative = path
        .strip_prefix(root)
        .map_err(|_| io::ErrorKind::InvalidInput)?;
    let mut folder = root.to_owned();
    let mut guards = Vec::new();
    let mut guard = |path: &Path| -> io::Result<()> {
        #[cfg(windows)]
        let handle = OpenOptions::new()
            .read(true)
            .share_mode(1) // FILE_SHARE_READ; no writes or renames during traversal
            .custom_flags(0x0220_0000) // BACKUP_SEMANTICS | OPEN_REPARSE_POINT
            .open(path)?;
        #[cfg(not(windows))]
        let handle = {
            if kind(&fs::symlink_metadata(path)?) != Kind::Folder {
                return Err(io::ErrorKind::NotADirectory.into());
            }
            fs::File::open(path)?
        };
        if kind(&handle.metadata()?) != Kind::Folder {
            return Err(io::ErrorKind::NotADirectory.into());
        }
        guards.push(handle);
        Ok(())
    };
    guard(&folder)?;
    for component in relative.components() {
        let Component::Normal(name) = component else {
            return Err(io::ErrorKind::InvalidInput.into());
        };
        folder.push(name);
        guard(&folder)?;
    }
    Ok(guards)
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

enum DocumentBody {
    Notice(&'static str),
    Text {
        text: SharedString,
        numbers: SharedString,
        highlights: Vec<(Range<usize>, HighlightStyle)>,
        truncated: bool,
    },
}

fn document_highlights(
    path: &Path,
    text: &str,
    theme: &HighlightTheme,
) -> Vec<(Range<usize>, HighlightStyle)> {
    let Some((_, extension)) = path
        .file_name()
        .and_then(|name| name.to_str())
        .and_then(|name| name.rsplit_once('.'))
    else {
        return Vec::new();
    };
    // Diff recognizes these file extensions in addition to the registry's language aliases.
    let language = Language::from_str(match extension.to_ascii_lowercase().as_str() {
        "jsx" | "mjs" | "cjs" => "javascript",
        "mts" | "cts" => "typescript",
        "htm" => "html",
        "pyi" => "python",
        other => other,
    });
    if language == Language::Plain {
        return Vec::new();
    }
    let mut highlighter = SyntaxHighlighter::new(language.name());
    highlighter.update(None, &Rope::from_str(text), None);
    let mut highlights = highlighter.styles(&(0..text.len()), theme);
    highlights.retain(|(_, style)| *style != HighlightStyle::default());
    highlights
}

fn read_document(root: &Path, path: &Path, theme: &HighlightTheme) -> io::Result<DocumentBody> {
    let _guards = guard_folders(root, path.parent().ok_or(io::ErrorKind::InvalidInput)?)?;
    let unsupported = |kind| {
        DocumentBody::Notice(if kind == Kind::Link {
            "Links e junções não são seguidos."
        } else {
            "Este tipo de arquivo não pode ser exibido."
        })
    };
    let file_kind = kind(&fs::symlink_metadata(path)?);
    if file_kind != Kind::File {
        return Ok(unsupported(file_kind));
    }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    options.custom_flags(0x0020_0000); // FILE_FLAG_OPEN_REPARSE_POINT
    let file = options.open(path)?;
    let meta = file.metadata()?;
    let opened_kind = kind(&meta);
    if opened_kind != Kind::File {
        return Ok(unsupported(opened_kind));
    }
    let mut bytes = Vec::with_capacity(meta.len().min((DOCUMENT_BYTES + 1) as u64) as usize);
    file.take((DOCUMENT_BYTES + 1) as u64)
        .read_to_end(&mut bytes)?;
    let truncated = bytes.len() > DOCUMENT_BYTES;
    bytes.truncate(DOCUMENT_BYTES);
    let binary =
        || DocumentBody::Notice("Não é possível exibir arquivos binários ou texto fora de UTF-8.");
    match std::str::from_utf8(&bytes) {
        Ok(_) => {}
        Err(err) if truncated && err.error_len().is_none() => bytes.truncate(err.valid_up_to()),
        Err(_) => return Ok(binary()),
    }
    let mut text = String::from_utf8(bytes).expect("validated UTF-8 prefix");
    if text
        .chars()
        .any(|ch| ch.is_control() && !matches!(ch, '\t' | '\r' | '\n'))
    {
        return Ok(binary());
    }
    if text.is_empty() {
        return Ok(DocumentBody::Notice("Arquivo vazio."));
    }
    if text.contains("\r\n") {
        text = text.replace("\r\n", "\n");
    }
    if text.contains('\r') {
        text = text.replace('\r', "\n");
    }
    let mut numbers = String::from("1");
    for (i, _) in text.match_indices('\n').enumerate() {
        write!(numbers, "\n{}", i + 2).expect("writing to a String cannot fail");
    }
    Ok(DocumentBody::Text {
        numbers: numbers.into(),
        highlights: document_highlights(path, &text, theme),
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
            owner,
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

    fn select(&mut self, entry: &Entry, window: &mut Window, cx: &mut Context<Self>) {
        if entry.kind == Kind::Folder {
            if !self.expanded.remove(&entry.path) {
                self.expanded.insert(entry.path.clone());
                self.load(entry.path.clone(), cx);
            }
            self.rebuild(cx);
            return;
        }
        let _ = self.owner.update(cx, |owner, cx| {
            owner.open_document(entry.path.clone(), window, cx);
        });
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
        let target = entry.clone();
        line.id(("explorer-row", index))
            .role(Role::Button)
            .aria_label(entry.name.clone())
            .tab_index(0)
            .when(entry.kind == Kind::Folder, |d| d.aria_expanded(open))
            .focus_visible(|d| d.bg(rgb(SELECTED)))
            .pl(px(6. + depth.min(10) as f32 * 12.))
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
            .on_click(cx.listener(move |view, _, window, cx| view.select(&target, window, cx)))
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
        div()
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
            )
    }
}

pub struct Document {
    path: SharedString,
    body: DocumentBody,
    scroll: ScrollHandle,
}

impl Document {
    pub fn new(root: PathBuf, path: PathBuf, cx: &mut Context<Self>) -> Self {
        let display_path = path
            .strip_prefix(&root)
            .unwrap_or(&path)
            .display()
            .to_string();
        let theme = cx.theme().highlight_theme.clone();
        let task = cx.background_spawn(async move {
            read_document(&root, &path, &theme)
                .unwrap_or_else(|error| DocumentBody::Notice(reason(error)))
        });
        cx.spawn(async move |this, cx| {
            let body = task.await;
            let _ = this.update(cx, |document, cx| {
                document.body = body;
                cx.notify();
            });
        })
        .detach();
        Self {
            path: display_path.into(),
            body: DocumentBody::Notice("Lendo arquivo…"),
            scroll: ScrollHandle::new(),
        }
    }
}

impl Render for Document {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let mode = match &self.body {
            DocumentBody::Text {
                truncated: true, ..
            } => "Somente leitura · primeiros 16 KiB",
            _ => "Somente leitura",
        };
        let header = div()
            .flex_none()
            .flex()
            .items_center()
            .gap_2()
            .h(px(35.))
            .px_3()
            .border_b_1()
            .border_color(rgb(EDGE))
            .bg(rgb(PANEL))
            .text_size(px(12.))
            .text_color(rgb(MUTED))
            .child(Icon::new(IconName::File).size(px(14.)))
            .child(div().flex_1().min_w_0().truncate().child(self.path.clone()))
            .child(div().flex_none().child(mode));
        let content = match &self.body {
            DocumentBody::Notice(note) => div()
                .p_3()
                .text_size(px(13.))
                .text_color(rgb(MUTED))
                .child(*note)
                .into_any_element(),
            DocumentBody::Text {
                text,
                numbers,
                highlights,
                ..
            } => div()
                .id("document-content")
                .track_scroll(&self.scroll)
                .overflow_scroll()
                .flex_1()
                .min_h_0()
                .min_w_0()
                .flex()
                .items_start()
                .py_2()
                .font_family("Consolas")
                .text_size(px(14.))
                .line_height(px(21.))
                .whitespace_nowrap()
                .child(
                    div()
                        .flex_none()
                        .min_w(px(44.))
                        .px_2()
                        .border_r_1()
                        .border_color(rgb(EDGE))
                        .text_color(rgb(MUTED))
                        .text_right()
                        .child(numbers.clone()),
                )
                .child(div().flex_none().px_3().child(if highlights.is_empty() {
                    text.clone().into_any_element()
                } else {
                    StyledText::new(text.clone())
                        .with_highlights(highlights.iter().cloned())
                        .into_any_element()
                }))
                .into_any_element(),
        };
        div()
            .id("document-view")
            .role(Role::Group)
            .aria_label("Visualizador de documento")
            .size_full()
            .min_h_0()
            .min_w_0()
            .flex()
            .flex_col()
            .overflow_hidden()
            .font_family("Segoe UI")
            .bg(rgb(SURFACE))
            .text_color(rgb(TEXT))
            .child(header)
            .child(content)
    }
}

#[cfg(test)]
mod tests {
    use super::{DOCUMENT_BYTES, DocumentBody, HighlightTheme, fs, read_document};

    #[test]
    fn highlights_use_displayed_utf8_offsets_in_a_truncated_document() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("example.JSON");
        let mut bytes = "{\r\n  \"ação\": 42\r\n}\r\n".as_bytes().to_vec();
        bytes.resize(DOCUMENT_BYTES - 1, b' ');
        bytes.extend_from_slice("é".as_bytes());
        fs::write(&path, bytes).unwrap();

        let theme = HighlightTheme::default_dark();
        let DocumentBody::Text {
            text,
            numbers,
            highlights,
            truncated,
        } = read_document(dir.path(), &path, &theme).unwrap()
        else {
            panic!("a truncated UTF-8 character must not hide the valid prefix");
        };
        assert!(truncated);
        assert_eq!(numbers.as_str(), "1\n2\n3\n4");
        assert_eq!(text.trim_end(), "{\n  \"ação\": 42\n}");
        let start = text.find("42").unwrap();
        let number = theme.style("number").unwrap();
        assert!(highlights.iter().any(|(range, style)| {
            range.contains(&start) && range.contains(&(start + 1)) && *style == number
        }));
    }
}
