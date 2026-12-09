//! A project file opened in a central tab. Text files up to `EDIT_BYTES` open in a code
//! editor and save with Ctrl+S; larger files show a read-only preview of their start.
//! Markdown and SVG documents open with their source beside a live preview.
mod format;
mod layout;
mod raster;
mod svg;
use self::layout::{Layout, PreviewKind, SvgPreview};
use self::format::Format;
use crate::{
    files::{DiskConflict, EDIT_BYTES, Kind, Recovery, WriteOutcome, invalid_name, is_artifact, kind, open_document, reason, recoveries, restore, write_text},
    theme::palette,
    workspace::{action, primary_action},
};
use gpui::{prelude::*, *};
use gpui_kit::component::{
    ActiveTheme, Rope, ThemeMode,
    highlighter::{HighlightTheme, Language, SyntaxHighlighter},
    input::{EditorState, InputEvent},
    scroll::{ScrollableElement, ScrollbarAxis},
};
use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use rfd::AsyncFileDialog;
use std::{
    cell::OnceCell,
    fmt::Write as _,
    fs,
    io::{self, Read},
    ops::Range,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

actions!(document, [SaveDocument]);

const PREVIEW_BYTES: usize = 16 * 1024;

/// Why a document reads its file again.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Reading {
    Open,
    /// The user discards the draft.
    Discard,
    /// Another program changed the file while the document had no draft.
    Follow,
}

/// Watch the file's folder so a clean document follows edits other programs make, including
/// editors that save by replacing the file.
fn watch_file(path: &Path, wake: async_channel::Sender<()>) -> Option<RecommendedWatcher> {
    let parent = path.parent()?;
    let name = path.file_name()?.to_os_string();
    let mut watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
        let touched = event.map_or(true, |e| {
            !matches!(e.kind, EventKind::Access(_))
                && (e.need_rescan()
                    || e.paths.iter().any(|p| p.file_name().is_some_and(|n| n.eq_ignore_ascii_case(&name))))
        });
        if touched {
            let _ = wake.try_send(());
        }
    })
    .ok()?;
    watcher.watch(parent, RecursiveMode::NonRecursive).ok()?;
    Some(watcher)
}

enum DocumentBody {
    Notice(&'static str),
    Image(Arc<RenderImage>),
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
        if matches!(self, Self::Text { syntax_mode, .. } if *syntax_mode != theme.appearance) {
            self.highlight(path, theme);
        }
    }

    fn highlight(&mut self, path: &Path, theme: &HighlightTheme) {
        if let Self::Text { text, highlights, syntax_mode, .. } = self {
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
    // Map file extensions that are not aliases in the language registry.
    Language::from_str(match extension.to_ascii_lowercase().as_str() {
        "jsx" | "mjs" | "cjs" => "javascript",
        "mts" | "cts" => "typescript",
        "htm" | "svg" => "html",
        "pyi" => "python",
        other => other,
    })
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
    let mut file = match open_file(root, path) {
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
    if let Some(decoded) = raster::load(&mut file, size, path)? {
        return Ok(Loaded::Read(match decoded {
            Ok(image) => DocumentBody::Image(image),
            Err(message) => DocumentBody::Notice(message),
        }));
    }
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

/// The native picker authorizes this new name, not replacement or traversal through
/// junctions. Pin the entire path even when the selected folder is outside the project.
fn write_copy(destination: &Path, text: &str) -> io::Result<()> {
    let name = destination.file_name().and_then(|n| n.to_str()).ok_or(io::ErrorKind::InvalidInput)?;
    if !destination.is_absolute() || invalid_name(name).is_some() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let root = destination.ancestors().last().ok_or(io::ErrorKind::InvalidInput)?;
    match write_text(root, destination, None, text)? {
        WriteOutcome::Saved(_) => Ok(()),
        WriteOutcome::Conflict(DiskConflict::Changed(_)) => Err(io::ErrorKind::AlreadyExists.into()),
        WriteOutcome::Conflict(_) => Err(io::Error::other("O destino não está disponível para criar a cópia.")),
        WriteOutcome::SaveCopyRequired => Err(io::ErrorKind::Unsupported.into()),
    }
}

enum Body {
    Read(DocumentBody),
    Edit {
        state: Entity<EditorState>,
        format: Format,
        preview_text: OnceCell<SharedString>,
        _changes: Subscription,
    },
}

/// Emitted when the tab title or unsaved state changes.
pub struct DocumentChanged;

pub struct Document {
    root: PathBuf,
    resolved_root: Option<PathBuf>,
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
    focus: FocusHandle,
    layout: Layout,
    svg_preview: SvgPreview,
    /// Wakes `_follow` when the file changes on disk; replaced when the file moves.
    disk_wake: async_channel::Sender<()>,
    _watcher: Option<RecommendedWatcher>,
    _follow: Task<()>,
}

impl EventEmitter<DocumentChanged> for Document {}

impl Focusable for Document {
    fn focus_handle(&self, _: &App) -> FocusHandle { self.focus.clone() }
}

impl Document {
    pub fn new(root: PathBuf, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let (disk_wake, changed) = async_channel::bounded(1);
        let follow = cx.spawn_in(window, async move |this, cx| {
            while changed.recv().await.is_ok() {
                // Writers touch a file several times per save; read once it settles.
                cx.background_executor().timer(Duration::from_millis(150)).await;
                while changed.try_recv().is_ok() {}
                if this.update_in(cx, |document, window, cx| document.follow_disk(window, cx)).is_err() {
                    return;
                }
            }
        });
        cx.on_release_in(window, |doc: &mut Self, w, cx| doc.release_images(w, cx)).detach();
        let mut document = Self {
            display: Self::display(&root, &path),
            focus: cx.focus_handle(),
            layout: Layout::default(),
            svg_preview: SvgPreview::default(),
            _watcher: watch_file(&path, disk_wake.clone()),
            disk_wake,
            _follow: follow,
            root,
            resolved_root: None,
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
        document.read_disk(Reading::Open, None, window, cx);
        document
    }

    /// Show what another program wrote, unless the user has a draft; a draft keeps its own
    /// conflict check on save. A read or save in flight is retried once it settles.
    fn follow_disk(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving {
            let _ = self.disk_wake.try_send(());
        } else if !self.dirty() && self.conflict.is_none() {
            self.read_disk(Reading::Follow, None, window, cx);
        }
    }

    fn read_disk(&mut self, reading: Reading, notice: Option<SharedString>, window: &mut Window, cx: &mut Context<Self>) {
        let discard = reading == Reading::Discard;
        if self.saving { return; }
        let revision = self.revision;
        let generation = self.disk_generation;
        let path = self.path.clone();
        let theme = cx.theme().highlight_theme.clone();
        let task = cx.background_spawn({
            let (root, path) = (self.root.clone(), path.clone());
            async move { (root.canonicalize().ok(), load(&root, &path, &theme)) }
        });
        self.saving = true;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let (resolved_root, loaded) = task.await;
            let _ = this.update_in(cx, |document, window, cx| {
                document.saving = false;
                if generation != document.disk_generation { cx.notify(); return; }
                if reading == Reading::Follow {
                    // A draft started meanwhile, or the file holds what the editor already shows.
                    let unchanged = match (&document.body, &loaded) {
                        (Body::Edit { format, .. }, Ok(Loaded::Edit(_, read))) => format.0 == read.0,
                        _ => false,
                    };
                    if document.revision != revision || document.path != path || unchanged {
                        cx.notify();
                        return;
                    }
                }
                if discard && (document.revision != revision || document.path != path) {
                    document.error = Some("O rascunho mudou; o recarregamento foi cancelado.".into());
                    cx.notify();
                    return;
                }
                if loaded.is_ok() && resolved_root.is_some() {
                    document.resolved_root = resolved_root;
                }
                document.recoveries.clear();
                document.previewed_recovery = None;
                let body = match loaded {
                    Ok(Loaded::Edit(text, format)) => {
                        let language = language(&document.path).name();
                        let state = cx.new(|cx| EditorState::new(window, cx).language(language).default_value(text));
                        let _changes = cx.subscribe(&state, |document, _, event, cx| {
                            if matches!(event, InputEvent::Change) {
                                if let Body::Edit { preview_text, .. } = &mut document.body {
                                    preview_text.take();
                                }
                                let was_dirty = document.dirty();
                                document.revision += 1;
                                if !was_dirty { cx.emit(DocumentChanged); }
                                cx.notify();
                            }
                        });
                        Body::Edit { state, format, preview_text: OnceCell::new(), _changes }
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
                    Ok(Loaded::Read(mut body)) => {
                        if path != document.path {
                            body.highlight(&document.path, &cx.theme().highlight_theme);
                        }
                        Body::Read(body)
                    }
                    Err(error) if discard => {
                        document.error = Some(format!("Rascunho mantido: {}", reason(error)).into());
                        cx.notify();
                        return;
                    }
                    Err(error) => Body::Read(DocumentBody::Notice(reason(error))),
                };
                document.replace_body(body, window, cx);
                if discard { document.revision += 1; }
                document.saved_revision = document.revision;
                document.error = notice;
                document.conflict = None;
                cx.emit(DocumentChanged);
                cx.notify();
            });
        }).detach();
    }

    /// A reload or recovery selection can replace the source without an editor change.
    /// Drop the old SVG task and its image before exposing the new body.
    fn replace_body(&mut self, body: Body, window: &mut Window, cx: &mut Context<Self>) {
        self.release_images(window, cx);
        self.body = body;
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

    pub(crate) fn path_identity(&self) -> Option<(&Path, &Path)> {
        Some((self.resolved_root.as_deref()?, self.path.strip_prefix(&self.root).ok()?))
    }

    pub(crate) fn edit_revision(&self) -> u64 { self.revision }

    fn set_conflict(&mut self, conflict: DiskConflict) {
        self.error = Some(match conflict {
            DiskConflict::Missing => "Arquivo removido. O rascunho foi mantido.",
            DiskConflict::MissingParent => "A pasta do arquivo foi removida. Salve uma cópia para conservar o rascunho.",
            DiskConflict::Changed(_) => "O arquivo mudou no disco. O rascunho foi mantido.",
            DiskConflict::Unavailable => "O destino mudou e não pode ser sobrescrito.",
        }.into());
        self.conflict = Some(conflict);
    }

    pub(crate) fn disk_removed(&mut self, parent_removed: bool, cx: &mut Context<Self>) {
        self.revision += 1;
        self.disk_generation += 1;
        self.set_conflict(if parent_removed { DiskConflict::MissingParent } else { DiskConflict::Missing });
        cx.emit(DocumentChanged);
        cx.notify();
    }

    /// Follow a rename of the file or of a folder above it.
    pub fn moved(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.display = Self::display(&self.root, &path);
        if PreviewKind::for_path(&path) != PreviewKind::for_path(&self.path) {
            self.layout = Layout::default();
        }
        let new_language = language(&path);
        if new_language != language(&self.path) {
            match &mut self.body {
                Body::Edit { state, .. } => state.update(cx, |editor, cx| {
                    editor.set_highlighter(new_language.name(), cx);
                }),
                Body::Read(body) => body.highlight(&path, &cx.theme().highlight_theme),
            }
        }
        if self.saving && matches!(self.body, Body::Edit { .. }) {
            self.disk_generation += 1;
            self.error = Some("Arquivo movido. Confira o rascunho e tente novamente.".into());
        }
        self.path = path;
        self._watcher = watch_file(&self.path, self.disk_wake.clone());
        cx.notify();
    }

    fn save(&mut self, resolve: bool, cx: &mut Context<Self>) {
        let Body::Edit { state, format, .. } = &self.body else {
            return;
        };
        if self.saving || !self.dirty() { return; }
        let (recreate, observed) = match (&self.conflict, resolve) {
            (None, false) => (false, None),
            (Some(DiskConflict::Missing), true) => (true, None),
            (Some(DiskConflict::Changed(bytes)), true) => (false, Some(bytes.clone())),
            _ => return,
        };
        let format = format.clone();
        let edit = state.read(cx).value();
        let generation = self.disk_generation;
        let revision = self.revision;
        let (root, path) = (self.root.clone(), self.path.clone());
        let task = cx.background_spawn(async move {
            let expected = (!recreate).then(|| observed.as_deref().unwrap_or_else(|| format.0.as_bytes()));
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
                    Ok(WriteOutcome::SaveCopyRequired) => {
                        document.error = Some("Não é possível substituir o original com segurança. Salve uma cópia em outro caminho.".into());
                    }
                    Ok(WriteOutcome::Conflict(conflict)) => document.set_conflict(conflict),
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

    fn save_copy(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Body::Edit { state, format, .. } = &self.body else { return; };
        if self.saving || !self.dirty() { return; }
        let picker = AsyncFileDialog::new().set_parent(window).set_title("Salvar uma cópia").set_directory(&self.root)
            .set_file_name(self.path.file_name().unwrap_or_default().to_string_lossy());
        let original = self.path.clone();
        let revision = self.revision;
        let format = format.clone();
        let text = state.read(cx).value();
        self.saving = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = if let Some(file) = picker.save_file().await {
                let destination = file.path().to_owned();
                Some(cx.background_executor().spawn(async move {
                    if destination == original {
                        return Err(io::Error::new(io::ErrorKind::InvalidInput, "Escolha outro caminho para a cópia."));
                    }
                    write_copy(&destination, &format.encode(&text))?;
                    Ok(destination)
                }).await)
            } else {
                None
            };
            let _ = this.update(cx, |document, cx| {
                document.saving = false;
                // Exporting a snapshot never changes the original tab, its base, or
                // its dirty revision, including edits made after opening the picker.
                if let Some(result) = result {
                    document.error = Some(match result {
                        Ok(path) if document.revision != revision =>
                            format!("Cópia salva em {}. As edições posteriores continuam na aba original.", path.display()),
                        Ok(path) => format!("Cópia salva em {}. O rascunho original foi mantido.", path.display()),
                        Err(e) if e.kind() == io::ErrorKind::AlreadyExists =>
                            "O destino já existe. Nenhum arquivo foi substituído.".to_owned(),
                        Err(e) => format!("Não foi possível salvar a cópia: {e}"),
                    }.into());
                }
                cx.notify();
            });
        }).detach();
    }

    fn inspect_recovery(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving { return; }
        let Some(choice) = self.recoveries.get(index).cloned() else { return; };
        let theme = cx.theme().highlight_theme.clone();
        let task = cx.background_spawn(async move {
            preview_bytes(choice.preview(PREVIEW_BYTES + 1)?, &choice.target, &theme)
        });
        self.saving = true;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let preview = task.await;
            let _ = this.update_in(cx, |document, window, cx| {
                document.saving = false;
                match preview {
                    Ok(body) => {
                        document.previewed_recovery = Some(index);
                        document.replace_body(Body::Read(body), window, cx);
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
                    Ok(warning) => {
                        // The restored original may be the very file we pinned for preview.
                        // Drop the pins before opening it for ordinary editing again.
                        document.recoveries.clear();
                        document.previewed_recovery = None;
                        if document.path == target {
                            document.read_disk(Reading::Open, warning.map(Into::into), window, cx);
                        } else {
                            document.error = Some(warning.unwrap_or_else(|| format!("Versão restaurada em {}.", target.display())).into());
                        }
                    }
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
            DocumentBody::Image(image) => layout::picture(image, self.display.clone(), ObjectFit::ScaleDown),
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
                .relative()
                .flex_1()
                .min_h_0()
                .min_w_0()
                .flex()
                .child(
                    div()
                        .id("document-content")
                        .track_scroll(&self.scroll)
                        .overflow_scroll()
                        .size_full()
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
                        })),
                )
                .scrollbar(&self.scroll, ScrollbarAxis::Both)
                .into_any_element(),
        }
    }
}

impl Render for Document {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let source_path = self.previewed_recovery
            .and_then(|index| self.recoveries.get(index))
            .map_or(self.path.as_path(), |choice| choice.target.as_path());
        if let Body::Read(body) = &mut self.body {
            body.recolor(source_path, &cx.theme().highlight_theme);
        }
        let kind = match self.body {
            Body::Edit { .. } | Body::Read(DocumentBody::Text { .. }) => PreviewKind::for_path(source_path),
            Body::Read(_) => None,
        };
        let status = match &self.body {
            Body::Read(DocumentBody::Text { truncated: true, .. }) => {
                Some("Somente leitura · primeiros 16 KiB")
            }
            Body::Read(_) => Some("Somente leitura"),
            Body::Edit { .. } if self.saving => Some("Salvando…"),
            Body::Edit { .. } => None,
        };
        let editable = matches!(self.body, Body::Edit { .. });
        let header = div()
            .flex_none()
            .flex()
            .items_center()
            .gap_2()
            .min_h(px(36.))
            .py(px(5.))
            .px_3()
            .border_b_1()
            .border_color(rgb(palette().line))
            .bg(rgb(palette().panel))
            .text_size(px(12.))
            .text_color(rgb(palette().muted))
            .child(crate::file_icons::file(&self.path, crate::file_icons::FilePlace::Document, window.scale_factor(), cx))
            .child(crate::chrome::document_title(self.display.clone(), self.dirty()).flex_1())
            .when_some(status, |d, status| d.child(div().flex_none().child(status)))
            .when(kind.is_some(), |d| d.child(self.mode_controls(cx)))
            .when(editable && self.dirty() && self.error.is_some() && !self.saving, |d| {
                d.child(action("save-copy", "Salvar uma cópia", cx.listener(|document, _, window, cx| {
                    document.save_copy(window, cx);
                })))
            })
            .when(editable && self.conflict.is_some() && !self.saving, |d| {
                d.child(action("copy-draft", "Copiar rascunho", cx.listener(|document, _, _, cx| {
                    if let Body::Edit { state, .. } = &document.body {
                        let text = state.read(cx).value().to_string();
                        cx.write_to_clipboard(ClipboardItem::new_string(text));
                    }
                })))
                .when(!matches!(self.conflict, Some(DiskConflict::Missing | DiskConflict::MissingParent)), |d| {
                    d.child(action("reload-document", "Descartar e recarregar", cx.listener(|document, _, window, cx| {
                        document.read_disk(Reading::Discard, None, window, cx);
                    })))
                })
                .when(matches!(self.conflict, Some(DiskConflict::Missing)), |d| {
                    d.child(action("recreate-document", "Recriar arquivo", cx.listener(|document, _, _, cx| document.save(true, cx))))
                })
                .when(matches!(self.conflict, Some(DiskConflict::Changed(_))), |d| {
                    d.child(action("overwrite-document", "Sobrescrever", cx.listener(|document, _, _, cx| document.save(true, cx))))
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
                    .h(px(crate::chrome::HEADER_BUTTON_HEIGHT))
                    .py_0()
                    .rounded(px(4.)),
                )
            });
        let content = self.content(kind, window, cx);
        div()
            .id("document-view")
            .role(Role::Group)
            .aria_label(if editable {
                "Editor de documento"
            } else {
                "Visualizador de documento"
            })
            .track_focus(&self.focus)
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
            .children(self.error.as_ref().map(|message| {
                div().id("document-error").role(Role::Alert).aria_label(message.clone())
                    .flex_none().px_3().py_1().text_size(px(12.))
                    .text_color(rgb(palette().warning)).child(message.clone())
            }))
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
                                cx.listener(move |document, _, window, cx| document.inspect_recovery(i, window, cx))))
                        }
                    })
            }))
            .child(content)
    }
}

#[cfg(test)]
mod tests {
    use super::{DocumentBody, EDIT_BYTES, HighlightTheme, Loaded, PREVIEW_BYTES, fs, load, load_stream, preview_bytes, write_copy, write_text, WriteOutcome};
    use std::io::Seek;
    use std::path::Path;

    #[test]
    fn previewable_documents_highlight_source_tokens_in_both_themes() {
        for theme in [HighlightTheme::default_light(), HighlightTheme::default_dark()] {
            for (name, source, token) in [
                ("readme.MD", "# Phoenix\n", "Phoenix"),
                ("notes.markdown", "## Detalhes\n", "Detalhes"),
                ("logo.SVG", "<svg><path fill=\"red\"/></svg>", "path"),
            ] {
                let offset = source.find(token).unwrap();
                let spans = super::document_highlights(Path::new(name), source, &theme);
                assert!(spans.iter().any(|(range, style)| {
                    range.contains(&offset) && style.color.is_some()
                }), "missing syntax color on {token} in {name}");
            }
        }
    }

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

    #[cfg(windows)]
    #[test]
    fn a_copy_can_leave_a_removed_project_without_replacing_an_existing_file() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("removed");
        fs::create_dir(&root).unwrap();
        let original = root.join("notes");
        fs::write(&original, "\u{feff}notes\r\n").unwrap();
        let Loaded::Edit(_, format) = load(&root, &original, &HighlightTheme::default_dark()).unwrap()
            else { panic!("expected editor"); };
        fs::remove_dir_all(&root).unwrap();
        let destination = dir.path().join("recovered");
        write_copy(&destination, &format.encode("saved\n")).unwrap();
        assert!(write_copy(&destination, "other draft").is_err());
        assert_eq!(fs::read_to_string(destination).unwrap(), "\u{feff}saved\r\n");
        assert!(!root.exists());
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
