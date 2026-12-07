//! A project file opened in a central tab. Text files up to `EDIT_BYTES` open in a code
//! editor and save with Ctrl+S; larger files show a read-only preview of their start.
//! Markdown files open formatted, with a switch to the editor.
use crate::{
    files::{Kind, guard_folders, kind, reason, write_text},
    theme::palette,
    workspace::{action, primary_action},
};
use gpui::{prelude::*, *};
use gpui_kit::component::{
    ActiveTheme, Icon, IconName, Rope, ThemeMode,
    highlighter::{HighlightTheme, Language, SyntaxHighlighter},
    input::{Editor, EditorState, InputEvent},
    text::TextView,
};
#[cfg(windows)]
use std::os::windows::fs::OpenOptionsExt;
use std::{
    fmt::Write as _,
    fs::{self, OpenOptions},
    io::{self, Read},
    ops::Range,
    path::{Path, PathBuf},
};

actions!(document, [SaveDocument]);

const PREVIEW_BYTES: usize = 16 * 1024;
/// Larger files open as a read-only preview; the editor stays responsive below this size.
const EDIT_BYTES: u64 = 1024 * 1024;

enum DocumentBody {
    Notice(&'static str),
    Text {
        text: SharedString,
        numbers: SharedString,
        highlights: Vec<(Range<usize>, HighlightStyle)>,
        syntax_mode: ThemeMode,
        truncated: bool,
    },
}

impl DocumentBody {
    /// Large file previews cache resolved spans. Refresh only when their syntax scheme
    /// changes, including if a background read completed after a theme switch.
    fn recolor(&mut self, path: &Path, theme: &HighlightTheme) {
        if let Self::Text { text, highlights, syntax_mode, .. } = self
            && *syntax_mode != theme.appearance
        {
            *highlights = document_highlights(path, text, theme);
            *syntax_mode = theme.appearance;
        }
    }
}

/// The highlighter language for `path`, by extension.
fn language(path: &Path) -> Language {
    let Some((_, extension)) = path
        .file_name()
        .and_then(|name| name.to_str())
        .and_then(|name| name.rsplit_once('.'))
    else {
        return Language::Plain;
    };
    // Diff recognizes these file extensions in addition to the registry's language aliases.
    Language::from_str(match extension.to_ascii_lowercase().as_str() {
        "jsx" | "mjs" | "cjs" => "javascript",
        "mts" | "cts" => "typescript",
        "htm" => "html",
        "pyi" => "python",
        other => other,
    })
}

fn is_markdown(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("md") || e.eq_ignore_ascii_case("markdown"))
}

fn document_highlights(
    path: &Path,
    text: &str,
    theme: &HighlightTheme,
) -> Vec<(Range<usize>, HighlightStyle)> {
    let language = language(path);
    if language == Language::Plain {
        return Vec::new();
    }
    let mut highlighter = SyntaxHighlighter::new(language.name());
    highlighter.update(None, &Rope::from_str(text), None);
    let mut highlights = highlighter.styles(&(0..text.len()), theme);
    highlights.retain(|(_, style)| *style != HighlightStyle::default());
    highlights
}

const BINARY: &str = "Não é possível exibir arquivos binários ou texto fora de UTF-8.";

fn open_file(root: &Path, path: &Path) -> io::Result<Result<fs::File, &'static str>> {
    let unsupported = |kind| {
        if kind == Kind::Link {
            "Links e junções não são seguidos."
        } else {
            "Este tipo de arquivo não pode ser exibido."
        }
    };
    let file_kind = kind(&fs::symlink_metadata(path)?);
    if file_kind != Kind::File {
        return Ok(Err(unsupported(file_kind)));
    }
    let _guards = guard_folders(root, path.parent().ok_or(io::ErrorKind::InvalidInput)?)?;
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    options.custom_flags(0x0020_0000); // FILE_FLAG_OPEN_REPARSE_POINT
    let file = options.open(path)?;
    let opened_kind = kind(&file.metadata()?);
    if opened_kind != Kind::File {
        return Ok(Err(unsupported(opened_kind)));
    }
    Ok(Ok(file))
}

fn is_binary(text: &str) -> bool {
    text.chars()
        .any(|ch| ch.is_control() && !matches!(ch, '\t' | '\r' | '\n'))
}

fn read_document(root: &Path, path: &Path, theme: &HighlightTheme) -> io::Result<DocumentBody> {
    let file = match open_file(root, path)? {
        Ok(file) => file,
        Err(notice) => return Ok(DocumentBody::Notice(notice)),
    };
    let mut bytes = Vec::with_capacity(PREVIEW_BYTES + 1);
    file.take((PREVIEW_BYTES + 1) as u64)
        .read_to_end(&mut bytes)?;
    let truncated = bytes.len() > PREVIEW_BYTES;
    bytes.truncate(PREVIEW_BYTES);
    match std::str::from_utf8(&bytes) {
        Ok(_) => {}
        Err(err) if truncated && err.error_len().is_none() => bytes.truncate(err.valid_up_to()),
        Err(_) => return Ok(DocumentBody::Notice(BINARY)),
    }
    let mut text = String::from_utf8(bytes).expect("validated UTF-8 prefix");
    if is_binary(&text) {
        return Ok(DocumentBody::Notice(BINARY));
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
        syntax_mode: theme.appearance,
        text: text.into(),
        truncated,
    })
}

/// How the file stored its text, so saving writes it back the same way.
#[derive(Clone, Copy)]
struct Format {
    crlf: bool,
    bom: bool,
}

enum Loaded {
    Edit(String, Format),
    Read(DocumentBody),
}

fn load(root: &Path, path: &Path, theme: &HighlightTheme) -> io::Result<Loaded> {
    let mut file = match open_file(root, path)? {
        Ok(file) => file,
        Err(notice) => return Ok(Loaded::Read(DocumentBody::Notice(notice))),
    };
    if file.metadata()?.len() > EDIT_BYTES {
        return read_document(root, path, theme).map(Loaded::Read);
    }
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    let Ok(mut text) = String::from_utf8(bytes) else {
        return Ok(Loaded::Read(DocumentBody::Notice(BINARY)));
    };
    let bom = text.starts_with('\u{feff}');
    if bom {
        text.remove(0);
    }
    if is_binary(&text) {
        return Ok(Loaded::Read(DocumentBody::Notice(BINARY)));
    }
    let crlf = text.contains("\r\n");
    if crlf {
        text = text.replace("\r\n", "\n");
    }
    Ok(Loaded::Edit(text, Format { crlf, bom }))
}

enum Body {
    Read(DocumentBody),
    Edit {
        state: Entity<EditorState>,
        format: Format,
        _changes: Subscription,
    },
}

/// Emitted when the tab title or unsaved state changes.
pub struct DocumentChanged;

pub struct Document {
    root: PathBuf,
    path: PathBuf,
    display: SharedString,
    body: Body,
    /// Edits since the file was opened; a save clears `dirty` only if none arrived meanwhile.
    revision: u64,
    saved_revision: u64,
    saving: bool,
    error: Option<SharedString>,
    scroll: ScrollHandle,
    /// Markdown shows formatted until the user switches to the editor.
    formatted: bool,
}

impl EventEmitter<DocumentChanged> for Document {}

impl Document {
    pub fn new(root: PathBuf, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let theme = cx.theme().highlight_theme.clone();
        let task = cx.background_spawn({
            let (root, path) = (root.clone(), path.clone());
            async move { load(&root, &path, &theme) }
        });
        cx.spawn_in(window, async move |this, cx| {
            let loaded = task.await;
            let _ = this.update_in(cx, |document, window, cx| {
                document.body = match loaded {
                    Ok(Loaded::Edit(text, format)) => {
                        let language = language(&document.path).name().to_string();
                        let state = cx.new(|cx| {
                            EditorState::new(window, cx)
                                .language(language)
                                .default_value(text)
                        });
                        let _changes = cx.subscribe(&state, |document, _, event, cx| {
                            if matches!(event, InputEvent::Change) {
                                document.revision += 1;
                                if document.revision == document.saved_revision + 1 {
                                    cx.emit(DocumentChanged);
                                }
                                cx.notify();
                            }
                        });
                        Body::Edit {
                            state,
                            format,
                            _changes,
                        }
                    }
                    Ok(Loaded::Read(body)) => Body::Read(body),
                    Err(error) => Body::Read(DocumentBody::Notice(reason(error))),
                };
                cx.notify();
            });
        })
        .detach();
        Self {
            display: Self::display(&root, &path),
            formatted: is_markdown(&path),
            root,
            path,
            body: Body::Read(DocumentBody::Notice("Lendo arquivo…")),
            revision: 0,
            saved_revision: 0,
            saving: false,
            error: None,
            scroll: ScrollHandle::new(),
        }
    }

    fn display(root: &Path, path: &Path) -> SharedString {
        path.strip_prefix(root)
            .unwrap_or(path)
            .display()
            .to_string()
            .into()
    }

    pub fn dirty(&self) -> bool {
        self.revision != self.saved_revision
    }

    /// Follow a rename of the file or of a folder above it.
    pub fn moved(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.display = Self::display(&self.root, &path);
        if !is_markdown(&path) {
            self.formatted = false;
        }
        self.path = path;
        cx.notify();
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let Body::Edit { state, format, .. } = &self.body else {
            return;
        };
        if self.saving || !self.dirty() {
            return;
        }
        let mut text = state.read(cx).value().to_string();
        if format.crlf {
            text = text.replace('\n', "\r\n");
        }
        if format.bom {
            text.insert(0, '\u{feff}');
        }
        let revision = self.revision;
        let (root, path) = (self.root.clone(), self.path.clone());
        let task = cx.background_spawn(async move { write_text(&root, &path, &text) });
        self.saving = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |document, cx| {
                document.saving = false;
                match result {
                    Ok(()) => {
                        document.saved_revision = revision;
                        document.error = None;
                    }
                    Err(error) => {
                        document.error = Some(format!("Não foi possível salvar: {error}").into());
                    }
                }
                cx.emit(DocumentChanged);
                cx.notify();
            });
        })
        .detach();
    }

    fn preview(&self, body: &DocumentBody) -> AnyElement {
        match body {
            DocumentBody::Notice(note) => div()
                .p_3()
                .text_size(px(13.))
                .text_color(rgb(palette().muted))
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
                .text_size(px(14.))
                .line_height(px(21.))
                .whitespace_nowrap()
                .child(
                    div()
                        .flex_none()
                        .min_w(px(44.))
                        .px_2()
                        .border_r_1()
                        .border_color(rgb(palette().line))
                        .text_color(rgb(palette().faint))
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
        }
    }
}

impl Render for Document {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Body::Read(body) = &mut self.body {
            body.recolor(&self.path, &cx.theme().highlight_theme);
        }
        let markdown = is_markdown(&self.path);
        let source: Option<SharedString> = match &self.body {
            Body::Edit { state, .. } => Some(state.read(cx).value()),
            Body::Read(DocumentBody::Text { text, .. }) => Some(text.clone()),
            Body::Read(DocumentBody::Notice(_)) => None,
        };
        let rendered = (self.formatted && markdown).then_some(source).flatten();
        let (status, tone): (SharedString, u32) = match (&self.body, &self.error) {
            (_, Some(error)) => (error.clone(), palette().warning),
            (Body::Read(DocumentBody::Text { truncated: true, .. }), _) => {
                ("Somente leitura · primeiros 16 KiB".into(), palette().muted)
            }
            (Body::Read(_), _) => ("Somente leitura".into(), palette().muted),
            (Body::Edit { .. }, _) if self.saving => ("Salvando…".into(), palette().muted),
            (Body::Edit { .. }, _) if self.dirty() => ("Não salvo".into(), palette().warning),
            (Body::Edit { .. }, _) => ("Salvo".into(), palette().faint),
        };
        let editable = matches!(self.body, Body::Edit { .. });
        let header = div()
            .flex_none()
            .flex()
            .items_center()
            .gap_2()
            .h(px(36.))
            .px_3()
            .border_b_1()
            .border_color(rgb(palette().line))
            .bg(rgb(palette().panel))
            .text_size(px(12.))
            .text_color(rgb(palette().muted))
            .child(Icon::new(IconName::File).size(px(14.)))
            .child(div().flex_1().min_w_0().truncate().child(self.display.clone()))
            .child(div().flex_none().text_color(rgb(tone)).child(status))
            .when(markdown && editable, |d| {
                let formatted = self.formatted;
                d.child(
                    action(
                        "markdown-mode",
                        if formatted { "Editar" } else { "Visualizar" },
                        cx.listener(move |document, _, _, cx| {
                            document.formatted = !formatted;
                            cx.notify();
                        }),
                    )
                    .py(px(2.)),
                )
            })
            .when(editable && self.dirty() && !self.saving, |d| {
                d.child(
                    primary_action(
                        "save-document",
                        "Salvar",
                        cx.listener(|document, _, _, cx| document.save(cx)),
                    )
                    .aria_description("Atalho: Ctrl+S")
                    .py(px(2.)),
                )
            });
        let content = match (&self.body, rendered) {
            (_, Some(text)) => div()
                .id("markdown-view")
                .flex_1()
                .min_h_0()
                .min_w_0()
                .child(
                    TextView::markdown(
                        ElementId::Name(format!("markdown:{}", self.path.display()).into()),
                        text,
                    )
                        .scrollable(true)
                        .selectable(true)
                        .size_full()
                        .px(px(28.))
                        .py(px(20.))
                        .text_size(px(14.)),
                )
                .into_any_element(),
            (Body::Read(body), None) => self.preview(body),
            (Body::Edit { state, .. }, None) => div()
                .flex_1()
                .min_h_0()
                .min_w_0()
                .child(Editor::new(state).bordered(false).text_size(px(14.)).h_full())
                .into_any_element(),
        };
        div()
            .id("document-view")
            .role(Role::Group)
            .aria_label(if editable {
                "Editor de documento"
            } else {
                "Visualizador de documento"
            })
            .key_context("PhoenixDocument")
            .on_action(cx.listener(|document, _: &SaveDocument, _, cx| document.save(cx)))
            .size_full()
            .min_h_0()
            .min_w_0()
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(rgb(palette().panel))
            .text_color(rgb(palette().text))
            .child(header)
            .child(content)
    }
}

#[cfg(test)]
mod tests {
    use super::{DocumentBody, HighlightTheme, Loaded, PREVIEW_BYTES, fs, load, read_document};

    #[test]
    fn highlights_use_displayed_utf8_offsets_in_a_truncated_document() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("example.JSON");
        let mut bytes = "{\r\n  \"ação\": 42\r\n}\r\n".as_bytes().to_vec();
        bytes.resize(PREVIEW_BYTES - 1, b' ');
        bytes.extend_from_slice("é".as_bytes());
        fs::write(&path, bytes).unwrap();

        let theme = HighlightTheme::default_dark();
        let DocumentBody::Text {
            text,
            numbers,
            highlights,
            truncated,
            ..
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

    #[test]
    fn open_preview_recolors_from_its_buffer_not_the_file_on_disk() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("example.json");
        fs::write(&path, "{\"count\": 42}").unwrap();
        let dark = HighlightTheme::default_dark();
        let light = HighlightTheme::default_light();
        let mut preview = read_document(dir.path(), &path, &dark).unwrap();
        fs::remove_file(&path).unwrap();
        preview.recolor(&path, &light);
        let DocumentBody::Text { highlights, .. } = preview else { panic!("text preview") };
        let number = light.style("number").unwrap();
        assert_ne!(number, dark.style("number").unwrap());
        assert!(highlights.iter().any(|(range, style)| range.contains(&10) && *style == number));
    }

    #[test]
    fn editable_text_records_line_endings_and_bom_for_saving() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("index.php");
        fs::write(&path, "\u{feff}<?php\r\necho 1;\r\n").unwrap();
        let Loaded::Edit(text, format) =
            load(dir.path(), &path, &HighlightTheme::default_dark()).unwrap()
        else {
            panic!("a small UTF-8 file must open for editing");
        };
        assert_eq!(text, "<?php\necho 1;\n");
        assert!(format.crlf && format.bom);
    }
}
