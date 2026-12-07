//! A project file opened in a central tab. Text files up to `EDIT_BYTES` open in a code
//! editor and save with Ctrl+S; larger files show a read-only preview of their start.
//! Markdown files open formatted, with a switch to the editor.
mod format;
use self::format::Format;
use crate::{
    files::{DiskConflict, EDIT_BYTES, Kind, Recovery, WriteOutcome, is_artifact, kind, open_document, reason, recoveries, restore, write_text},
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
use std::{
    fmt::Write as _,
    fs,
    io::{self, Read},
    ops::Range,
    path::{Path, PathBuf},
    sync::Arc,
};

actions!(document, [SaveDocument]);

const PREVIEW_BYTES: usize = 16 * 1024;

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
    let file = open_document(root, path)?;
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

fn preview_bytes(mut bytes: Vec<u8>, path: &Path, theme: &HighlightTheme) -> io::Result<DocumentBody> {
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


enum Loaded {
    Edit(String, Format),
    Read(DocumentBody),
    Recover(DocumentBody, Vec<Recovery>),
}

fn load(root: &Path, path: &Path, theme: &HighlightTheme) -> io::Result<Loaded> {
    if is_artifact(path) {
        let choices = recoveries(root, path, false)?;
        if !choices.is_empty() {
            let body = if let Some(choice) = choices.iter().find(|choice| choice.source == path) {
                preview_bytes(choice.preview(PREVIEW_BYTES + 1)?, &choice.target, theme)?
            } else {
                DocumentBody::Notice("Gravação interrompida. Confira uma versão antes de restaurar.")
            };
            return Ok(Loaded::Recover(body, choices));
        }
    }
    let file = match open_file(root, path) {
        Ok(Ok(file)) => file,
        Ok(Err(notice)) => return Ok(Loaded::Read(DocumentBody::Notice(notice))),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            let choices = recoveries(root, path, true)?;
            if choices.is_empty() { return Err(e); }
            return Ok(Loaded::Recover(DocumentBody::Notice("O arquivo está ausente. Uma gravação interrompida deixou versões recuperáveis."), choices));
        }
        Err(e) => return Err(e),
    };
    let size = file.metadata()?.len();
    load_stream(file, size, path, theme)
}

fn load_stream(file: impl Read, size: u64, path: &Path, theme: &HighlightTheme) -> io::Result<Loaded> {
    let limit = if size > EDIT_BYTES as u64 { PREVIEW_BYTES } else { EDIT_BYTES };
    let mut bytes = Vec::with_capacity(size.min(limit as u64 + 1) as usize);
    file.take(limit as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        return preview_bytes(bytes, path, theme).map(Loaded::Read);
    }
    let Ok(raw) = String::from_utf8(bytes) else {
        return Ok(Loaded::Read(DocumentBody::Notice(BINARY)));
    };
    if is_binary(&raw) {
        return Ok(Loaded::Read(DocumentBody::Notice(BINARY)));
    }
    let format = Format(Arc::new(raw));
    Ok(Loaded::Edit(format.editor_text(), format))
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
    disk_generation: u64,
    conflict: Option<DiskConflict>,
    recoveries: Vec<Recovery>,
    previewed_recovery: Option<usize>,
    error: Option<SharedString>,
    scroll: ScrollHandle,
    /// Markdown shows formatted until the user switches to the editor.
    formatted: bool,
}

impl EventEmitter<DocumentChanged> for Document {}

impl Document {
    pub fn new(root: PathBuf, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut document = Self {
            display: Self::display(&root, &path),
            formatted: is_markdown(&path),
            root,
            path,
            body: Body::Read(DocumentBody::Notice("Lendo arquivo…")),
            revision: 0,
            saved_revision: 0,
            saving: false,
            disk_generation: 0,
            conflict: None,
            recoveries: Vec::new(),
            previewed_recovery: None,
            error: None,
            scroll: ScrollHandle::new(),
        };
        document.read_disk(false, window, cx);
        document
    }

    fn read_disk(&mut self, discard: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving { return; }
        let revision = self.revision;
        let generation = self.disk_generation;
        let path = self.path.clone();
        let theme = cx.theme().highlight_theme.clone();
        let task = cx.background_spawn({
            let (root, path) = (self.root.clone(), path.clone());
            async move { load(&root, &path, &theme) }
        });
        self.saving = true;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let loaded = task.await;
            let _ = this.update_in(cx, |document, window, cx| {
                document.saving = false;
                if generation != document.disk_generation { cx.notify(); return; }
                if discard && (document.revision != revision || document.path != path) {
                    document.error = Some("O rascunho mudou; o recarregamento foi cancelado.".into());
                    cx.notify();
                    return;
                }
                document.recoveries.clear();
                document.previewed_recovery = None;
                document.body = match loaded {
                    Ok(Loaded::Edit(text, format)) => {
                        let language = language(&document.path).name().to_string();
                        let state = cx.new(|cx| EditorState::new(window, cx).language(language).default_value(text));
                        let _changes = cx.subscribe(&state, |document, _, event, cx| {
                            if matches!(event, InputEvent::Change) {
                                let was_dirty = document.dirty();
                                document.revision += 1;
                                if !was_dirty { cx.emit(DocumentChanged); }
                                cx.notify();
                            }
                        });
                        Body::Edit { state, format, _changes }
                    }
                    Ok(Loaded::Recover(_, _)) if discard && document.dirty() => {
                        document.error = Some("Arquivo ausente; o rascunho não foi descartado. Abra o registro de recuperação no Explorador.".into());
                        cx.notify();
                        return;
                    }
                    Ok(Loaded::Recover(body, choices)) => {
                        document.previewed_recovery = choices.iter().position(|choice| choice.source == document.path);
                        document.recoveries = choices;
                        Body::Read(body)
                    }
                    Ok(Loaded::Read(body)) => Body::Read(body),
                    Err(error) if discard => {
                        document.error = Some(format!("Rascunho mantido: {}", reason(error)).into());
                        cx.notify();
                        return;
                    }
                    Err(error) => Body::Read(DocumentBody::Notice(reason(error))),
                };
                if discard { document.revision += 1; }
                document.saved_revision = document.revision;
                document.error = None;
                document.conflict = None;
                cx.emit(DocumentChanged);
                cx.notify();
            });
        }).detach();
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

    pub(crate) fn edit_revision(&self) -> u64 { self.revision }

    pub(crate) fn disk_removed(&mut self, cx: &mut Context<Self>) {
        self.revision += 1;
        self.disk_generation += 1;
        self.conflict = Some(DiskConflict::Missing);
        self.error = Some("Arquivo removido. Copie o rascunho ou recrie o arquivo.".into());
        cx.emit(DocumentChanged);
        cx.notify();
    }

    /// Follow a rename of the file or of a folder above it.
    pub fn moved(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.display = Self::display(&self.root, &path);
        if !is_markdown(&path) {
            self.formatted = false;
        }
        if self.saving && matches!(self.body, Body::Edit { .. }) {
            self.disk_generation += 1;
            self.error = Some("Arquivo movido. Confira o rascunho e tente novamente.".into());
        }
        self.path = path;
        cx.notify();
    }

    fn save(&mut self, resolve: bool, cx: &mut Context<Self>) {
        let Body::Edit { state, format, .. } = &self.body else {
            return;
        };
        if self.saving || !self.dirty() || resolve != self.conflict.is_some() {
            return;
        }
        if matches!(self.conflict, Some(DiskConflict::Unavailable)) { return; }
        let conflict = self.conflict.clone();
        let format = format.clone();
        let edit = state.read(cx).value();
        let generation = self.disk_generation;
        let revision = self.revision;
        let (root, path) = (self.root.clone(), self.path.clone());
        let task = cx.background_spawn(async move {
            let expected = match &conflict {
                Some(DiskConflict::Changed(bytes)) => Some(bytes.as_ref()),
                Some(DiskConflict::Missing) => None,
                Some(DiskConflict::Unavailable) => unreachable!("not eligible for overwrite"),
                None => Some(format.0.as_bytes()),
            };
            let text = format.encode(&edit);
            (write_text(&root, &path, expected, &text), text)
        });
        self.saving = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let (result, text) = task.await;
            let _ = this.update(cx, |document, cx| {
                document.saving = false;
                if generation != document.disk_generation { cx.notify(); return; }
                match result {
                    Ok(WriteOutcome::Saved(warning)) => {
                        if let Body::Edit { format, .. } = &mut document.body {
                            *format = Format(Arc::new(text));
                        }
                        document.saved_revision = revision;
                        document.conflict = None;
                        document.error = warning.map(Into::into);
                    }
                    Ok(WriteOutcome::Conflict(conflict)) => {
                        document.error = Some(match conflict {
                            DiskConflict::Missing => "Arquivo removido. O rascunho foi mantido.",
                            DiskConflict::Changed(_) => "O arquivo mudou no disco. O rascunho foi mantido.",
                            DiskConflict::Unavailable => "O destino mudou e não pode ser sobrescrito.",
                        }.into());
                        document.conflict = Some(conflict);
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

    fn inspect_recovery(&mut self, index: usize, cx: &mut Context<Self>) {
        if self.saving { return; }
        let Some(choice) = self.recoveries.get(index).cloned() else { return; };
        let theme = cx.theme().highlight_theme.clone();
        let task = cx.background_spawn(async move {
            preview_bytes(choice.preview(PREVIEW_BYTES + 1)?, &choice.target, &theme)
        });
        self.saving = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let preview = task.await;
            let _ = this.update(cx, |document, cx| {
                document.saving = false;
                match preview {
                    Ok(body) => {
                        document.previewed_recovery = Some(index);
                        document.body = Body::Read(body);
                        document.error = None;
                    }
                    Err(e) => document.error = Some(format!("Não foi possível ler a versão: {e}").into()),
                }
                cx.notify();
            });
        }).detach();
    }

    fn restore_copy(&mut self, choice: Recovery, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving { return; }
        let root = self.root.clone();
        let task = cx.background_spawn(async move { (restore(&root, &choice), choice.target) });
        self.saving = true;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let (result, target) = task.await;
            let _ = this.update_in(cx, |document, window, cx| {
                document.saving = false;
                match result {
                    Ok(()) if document.path == target => document.read_disk(false, window, cx),
                    Ok(()) => document.error = Some(format!("Versão restaurada em {}. As cópias foram mantidas.", target.display()).into()),
                    Err(e) if e.kind() == io::ErrorKind::AlreadyExists =>
                        document.error = Some("O destino já existe. Nenhum arquivo foi substituído.".into()),
                    Err(e) => document.error = Some(format!("Não foi possível restaurar: {e}").into()),
                }
                cx.notify();
            });
        }).detach();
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
            .when(editable && self.conflict.is_some() && !self.saving, |d| {
                d.child(action("copy-draft", "Copiar rascunho", cx.listener(|document, _, _, cx| {
                    if let Body::Edit { state, .. } = &document.body {
                        let text = state.read(cx).value().to_string();
                        cx.write_to_clipboard(ClipboardItem::new_string(text));
                    }
                })))
                .when(!matches!(self.conflict, Some(DiskConflict::Missing)), |d| {
                    d.child(action("reload-document", "Descartar e recarregar", cx.listener(|document, _, window, cx| {
                        document.read_disk(true, window, cx);
                    })))
                })
                .when(!matches!(self.conflict, Some(DiskConflict::Unavailable)), |d| {
                    let label = if matches!(self.conflict, Some(DiskConflict::Missing)) { "Recriar arquivo" } else { "Sobrescrever" };
                    d.child(action("overwrite-document", label, cx.listener(|document, _, _, cx| document.save(true, cx))))
                })
            })
            .when(editable && self.dirty() && !self.saving && self.conflict.is_none(), |d| {
                d.child(
                    primary_action(
                        "save-document",
                        "Salvar",
                        cx.listener(|document, _, _, cx| document.save(false, cx)),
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
            .on_action(cx.listener(|document, _: &SaveDocument, _, cx| document.save(false, cx)))
            .size_full()
            .min_h_0()
            .min_w_0()
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(rgb(palette().panel))
            .text_color(rgb(palette().text))
            .child(header)
            .children(self.recoveries.iter().enumerate().map(|(i, item)| {
                let choice = item.clone();
                div().flex().items_center().gap_2().px_3().py_1().text_size(px(12.))
                    .child(format!("{}: {} → {}", item.label(), Self::display(&self.root, &item.source), Self::display(&self.root, &item.target)))
                    .when(!self.saving, |row| {
                        if self.previewed_recovery == Some(i) {
                            row.child(action(format!("restore-{i}"), "Restaurar sem substituir",
                                cx.listener(move |document, _, window, cx| document.restore_copy(choice.clone(), window, cx))))
                        } else {
                            row.child(action(format!("preview-{i}"), "Ver versão",
                                cx.listener(move |document, _, _, cx| document.inspect_recovery(i, cx))))
                        }
                    })
            }))
            .child(content)
    }
}

#[cfg(test)]
mod tests {
    use super::{DocumentBody, EDIT_BYTES, HighlightTheme, Loaded, PREVIEW_BYTES, fs, load, load_stream, preview_bytes, write_text, WriteOutcome};
    use std::io::Seek;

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
        } = preview_bytes(fs::read(&path).unwrap(), &path, &theme).unwrap()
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
        let mut preview = preview_bytes(fs::read(&path).unwrap(), &path, &dark).unwrap();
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
        fs::write(&path, "\u{feff}<?php\r\necho 1;\nend\r\nbye\r").unwrap();
        let Loaded::Edit(text, format) =
            load(dir.path(), &path, &HighlightTheme::default_dark()).unwrap()
        else {
            panic!("a small UTF-8 file must open for editing");
        };
        assert_eq!(text, "<?php\necho 1;\nend\nbye\n");
        let edit = "<?php\necho 2;\nend\ninserted\nbye\n";
        let encoded = format.encode(edit);
        assert!(matches!(write_text(dir.path(), &path, Some(format.0.as_bytes()), &encoded).unwrap(), WriteOutcome::Saved(_)));
        assert_eq!(fs::read_to_string(&path).unwrap(), "\u{feff}<?php\r\necho 2;\nend\r\ninserted\r\nbye\r");
    }

    #[test]
    fn growing_file_is_previewed_from_the_bounded_read() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("growing.txt");
        fs::write(&path, vec![b'x'; EDIT_BYTES]).unwrap();
        let mut opened = fs::File::open(&path).unwrap();
        let observed = opened.metadata().unwrap().len();
        fs::OpenOptions::new().write(true).open(&path).unwrap().set_len(observed + 128).unwrap();
        let Loaded::Read(DocumentBody::Text { text, truncated: true, .. }) =
            load_stream(&mut opened, observed, &path, &HighlightTheme::default_dark()).unwrap()
        else { panic!("the growing file must not become editable"); };
        assert_eq!(text.len(), PREVIEW_BYTES);
        assert_eq!(opened.stream_position().unwrap(), EDIT_BYTES as u64 + 1);
    }
}
