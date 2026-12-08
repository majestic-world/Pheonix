//! Review unprotected multiline pastes and materialize clipboard images for terminal sessions.
use crate::{Phoenix, Session, TermMode, chat::process::Job, dialog, modal};
use std::borrow::Cow;
use std::fs::File;
use std::io::{BufWriter, Cursor, Write};
use std::sync::{Arc, Weak};

use anyhow::{Context as _, Result};
use gpui::{prelude::*, *};
use gpui_kit::component::{button::{Button, ButtonVariants}, scroll::ScrollableElement};
use image::{ImageFormat as Codec, ImageReader};
use tempfile::{Builder, TempPath};

/// Encode a paste as one write. Only the foreground program opts into bracketed paste;
/// discard embedded escapes there so the payload cannot close its own frame early.
pub(crate) fn terminal_bytes(text: &str, bracketed: bool) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(text.len() + if bracketed { 12 } else { 0 });
    if bracketed {
        bytes.extend_from_slice(b"\x1b[200~");
    }
    let mut input = text.bytes().peekable();
    while let Some(byte) = input.next() {
        if byte == b'\r' && input.peek() == Some(&b'\n') {
            continue;
        }
        match byte {
            b'\x1b' if bracketed => (),
            // ConPTY translates LF to Ctrl+Enter even between bracketed-paste markers.
            b'\n' => bytes.push(b'\r'),
            _ => bytes.push(byte),
        }
    }
    if bracketed {
        bytes.extend_from_slice(b"\x1b[201~");
    }
    bytes
}

const REVIEW_TITLE: &str = "Revisar colagem no terminal";

pub(super) enum TerminalText<'a> {
    Clipboard(String),
    InputMethod(&'a str),
}

enum Delivery {
    Write(Vec<u8>),
    Review(String),
}

impl TerminalText<'_> {
    fn plan(self, bracketed: impl FnOnce() -> bool) -> Delivery {
        let (text, has_enter) = match self {
            Self::InputMethod(text) => {
                // Printable keystrokes and ordinary IME commits are not pastes.
                if !text.contains(['\r', '\n']) { return Delivery::Write(text.as_bytes().to_vec()); }
                (Cow::Borrowed(text), true)
            }
            Self::Clipboard(text) => {
                let has_enter = text.contains(['\r', '\n']);
                (Cow::Owned(text), has_enter)
            }
        };
        let bracketed = bracketed();
        if has_enter && !bracketed { Delivery::Review(text.into_owned()) }
        else { Delivery::Write(terminal_bytes(&text, bracketed)) }
    }

    pub(super) fn deliver(self, host: &Phoenix, session: &Session, w: &mut Window, cx: &mut Context<Phoenix>) {
        match self.plan(|| session.grid.lock().unwrap().mode().contains(TermMode::BRACKETED_PASTE)) {
            Delivery::Write(bytes) => session.send(bytes),
            Delivery::Review(text) => confirm_text(text, session, host.active, &host.focus, w, cx),
        }
    }
}

struct PendingPaste {
    text: String,
    origin: Weak<Job>,
}

impl PendingPaste {
    fn deliver(self, destination: Option<&Session>) -> bool {
        // A run can replace the terminal in-place, keeping the same tab ID.
        let Some(session) = destination.filter(|s| Arc::as_ptr(&s.job) == self.origin.as_ptr() && s.running()) else {
            return false;
        };
        let bracketed = session.grid.lock().unwrap().mode().contains(TermMode::BRACKETED_PASTE);
        session.send(terminal_bytes(&self.text, bracketed));
        true
    }
}

fn preview(text: &str) -> String {
    let mut view = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\r' | '\n' => {
                if ch == '\r' && chars.peek() == Some(&'\n') { chars.next(); }
                // Show even the last Enter, or a final newline would look like harmless whitespace.
                view.push_str("↵\n");
            }
            '\t' => view.push('⇥'),
            c if c.is_control() || matches!(c, '\u{061c}' | '\u{200e}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}') => {
                view.extend(c.escape_unicode());
            }
            c => view.push(c),
        }
    }
    view
}

struct PasteReview {
    host: WeakEntity<Phoenix>,
    pending: Option<PendingPaste>,
    preview: SharedString,
    warning: SharedString,
    cancel: FocusHandle,
}

fn confirm_text(text: String, session: &Session, tab: u64, return_to: &FocusHandle,
    window: &mut Window, cx: &mut Context<Phoenix>) {
    let host = cx.weak_entity();
    let cancel = cx.focus_handle();
    let view = cx.new(|_| PasteReview {
        preview: preview(&text).into(),
        pending: Some(PendingPaste { text, origin: Arc::downgrade(&session.job) }),
        warning: format!("A sessão {tab} não usa colagem protegida. Cada ↵ pode executar uma linha imediatamente.").into(),
        host, cancel: cancel.clone(),
    });
    modal::form(REVIEW_TITLE, px(520.), view.into(), &cancel, return_to, window, cx);
}

impl Render for PasteReview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div().flex().flex_col()
            .child(dialog::header("icons/triangle-alert.svg", dialog::Tone::Danger, REVIEW_TITLE, self.warning.clone(), None))
            .child(dialog::body().child(dialog::field("Prévia da colagem",
                dialog::well(div().id("paste-preview").role(Role::Group).aria_label(self.preview.clone())).px(px(10.)).py(px(8.))
                    .max_h(px(190.)).overflow_y_scrollbar().child(self.preview.clone()))))
            .child(dialog::footer()
                .child(Button::new("cancel-paste").ghost().label("Cancelar").cursor_pointer().track_focus(&self.cancel)
                    .on_click(|_, w, cx| modal::cancel(w, cx)))
                .child(Button::new("approve-paste").primary().label("Colar no terminal").cursor_pointer()
                    .on_click(cx.listener(|v, _, w, cx| {
                        let Some(paste) = v.pending.take() else { return };
                        modal::cancel(w, cx);
                        let _ = v.host.update(cx, |host, cx| {
                            if host.settings || host.launcher_open || !paste.deliver(host.session()) {
                                host.notice = "Colagem cancelada: o terminal de destino mudou ou encerrou.".into();
                                cx.notify();
                            }
                        });
                    }))))
    }
}

pub(crate) struct ImagePaste {
    image: Image,
    file: File,
    input: Vec<u8>,
    failure: async_channel::Sender<String>,
}

impl ImagePaste {
    pub fn prepare(image: Image, bracketed: bool) -> Result<(Self, TempPath, async_channel::Receiver<String>)> {
        // Windows exposes plain clipboard bitmaps as BMP; agents accept PNG instead.
        let extension = match image.format {
            ImageFormat::Bmp => "png",
            format => format.extension(),
        };
        let (file, path) = Builder::new()
            .prefix("phoenix-paste-")
            .suffix(&format!(".{extension}"))
            .tempfile()?
            .into_parts();
        let name = path.to_str().context("Caminho temporário inválido")?;
        let input = terminal_bytes(name, bracketed);
        let (failure, errors) = async_channel::bounded(1);
        Ok((Self { image, file, input, failure }, path, errors))
    }

    /// Runs in the ordered PTY writer so later keystrokes cannot overtake the image.
    pub fn finish(mut self) -> Option<Vec<u8>> {
        match self.save() {
            Ok(()) => Some(self.input),
            Err(error) => {
                let _ = self.failure.try_send(error.to_string());
                None
            }
        }
    }

    fn save(&mut self) -> Result<()> {
        if self.image.format == ImageFormat::Bmp {
            let pixels = ImageReader::with_format(Cursor::new(&self.image.bytes), Codec::Bmp).decode()?;
            let mut out = BufWriter::new(&mut self.file);
            pixels.write_to(&mut out, Codec::Png)?;
            out.flush()?;
        } else {
            self.file.write_all(&self.image.bytes)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{Codec, Delivery, Image, ImageFormat, ImagePaste, PendingPaste, Session, TerminalText};
    use crate::session::Size;
    use image::{Rgb, RgbImage};
    use std::{fs, io::Cursor, sync::Arc};

    #[test]
    fn pasted_screenshots_are_readable_before_their_paths_reach_the_terminal() {
        let pixels = RgbImage::from_pixel(3, 2, Rgb([255, 128, 64]));
        for (format, codec, bracketed) in [(ImageFormat::Png, Codec::Png, false), (ImageFormat::Bmp, Codec::Bmp, true)] {
            let mut encoded = Cursor::new(Vec::new());
            pixels.write_to(&mut encoded, codec).unwrap();
            let image = Image { format, bytes: encoded.into_inner(), id: 0 };
            let (paste, guard, _) = ImagePaste::prepare(image, bracketed).unwrap();
            let path = guard.to_path_buf();
            let input = paste.finish().unwrap();
            let name = path.to_str().unwrap();
            if bracketed {
                assert_eq!(input, format!("\x1b[200~{name}\x1b[201~").as_bytes());
            } else {
                assert_eq!(input, name.as_bytes());
            }
            assert_eq!(path.extension().unwrap(), "png");
            let saved = image::load_from_memory_with_format(&fs::read(&path).unwrap(), Codec::Png).unwrap();
            assert_eq!(saved.to_rgb8(), pixels);
            drop(guard);
            assert!(!path.exists());
        }
    }

    #[test]
    fn replacing_the_terminal_invalidates_the_pending_paste() {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("read-line.cmd");
        // This recipient waits for input but never evaluates it.
        fs::write(&script, b"@echo off\r\nset /p line=\r\n").unwrap();
        let open = || Session::open(script.as_os_str(), dir.path(), Size(50, 8), None, crate::session::DEFAULT_HISTORY).unwrap();
        let first = open();
        let pending = PendingPaste { text: "linha um\nlinha dois".into(), origin: Arc::downgrade(&first.job) };
        drop(first);
        let replacement = open();
        assert!(replacement.running());
        assert!(!pending.deliver(Some(&replacement)));
    }

    #[test]
    fn multiline_input_method_commits_need_the_same_approval_as_clipboard_text() {
        for text in ["a\nb", "a\r", "\r\n"] {
            for source in [TerminalText::InputMethod(text), TerminalText::Clipboard(text.into())] {
                assert!(matches!(source.plan(|| false), Delivery::Review(original) if original == text));
            }
        }
        assert!(matches!(TerminalText::InputMethod("a\r\nb").plan(|| true),
            Delivery::Write(bytes) if bytes == b"\x1b[200~a\rb\x1b[201~"));
        assert!(matches!(TerminalText::InputMethod("ação").plan(|| true),
            Delivery::Write(bytes) if bytes == "ação".as_bytes()));
    }

    #[test]
    fn preview_shows_each_enter_including_a_trailing_one() {
        assert_eq!(super::preview("a\r\nb\nc\rd\r\n"), "a↵\nb↵\nc↵\nd↵\n");
    }

    #[test]
    fn text_paste_normalizes_newlines_and_cannot_close_its_own_frame() {
        assert_eq!(super::terminal_bytes("a\r\nb\nc", false), b"a\rb\rc");
        assert_eq!(super::terminal_bytes("a\r\nb\nc\rd\r\n\x1b[201~", true),
            b"\x1b[200~a\rb\rc\rd\r[201~\x1b[201~");
    }

    #[test]
    fn unreadable_bitmap_reports_failure_without_pasting_a_path() {
        let invalid = Image { format: ImageFormat::Bmp, bytes: vec![], id: 0 };
        let (paste, _path, errors) = ImagePaste::prepare(invalid, false).unwrap();
        assert!(paste.finish().is_none());
        assert!(errors.try_recv().is_ok());
    }
}
