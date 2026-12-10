use crate::{Phoenix, Session, chat::process::Job, paste::TerminalText};
use gpui::{App, Bounds, Context, Entity, InputHandler, Pixels, Point, UTF16Selection, Window};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::{cell::Cell, ops::Range, rc::Rc, sync::{Arc, Weak}};
use windows::Win32::{
    Foundation::HWND,
    UI::Input::{
        Ime::{CPS_CANCEL, ImmGetContext, ImmNotifyIME, ImmReleaseContext, NI_COMPOSITIONSTR},
        KeyboardAndMouse::GetFocus,
    },
};

/// Only uncommitted composition belongs to the host. The foreground program owns its line editor.
#[derive(Default)]
pub(super) struct TerminalComposition {
    pub text: String,
    cancelling: Option<Rc<Cell<bool>>>,
}

impl TerminalComposition {
    fn accepts_text(&self) -> bool {
        self.cancelling.as_ref().is_none_or(|pending| !pending.get())
    }

    pub(super) fn cancel(&mut self, window: &Window, cx: &mut Context<Phoenix>) {
        if self.text.is_empty() { return; }
        self.text.clear();
        cx.notify();
        let Ok(handle) = HasWindowHandle::window_handle(window) else { return };
        let RawWindowHandle::Win32(handle) = handle.as_raw() else { return };
        let hwnd = HWND(handle.hwnd.get() as _);
        let pending = Rc::new(Cell::new(true));
        self.cancelling = Some(pending.clone());
        // Pane changes keep the same native text context. Cancel it rather than letting
        // GPUI's next handler receive its result. IMM can synchronously reenter GPUI, so
        // run outside the entity update and reject text until the native call returns.
        cx.foreground_executor().spawn(async move {
            unsafe {
                if GetFocus() == hwnd {
                    let ime = ImmGetContext(hwnd);
                    if !ime.is_invalid() {
                        let _ = ImmNotifyIME(ime, NI_COMPOSITIONSTR, CPS_CANCEL, 0);
                        let _ = ImmReleaseContext(hwnd, ime);
                    }
                }
            }
            pending.set(false);
        }).detach();
    }
}

/// A paint-time input handler must not forward late callbacks to a different pane or to
/// a replacement session in the same pane.
pub(super) struct PaneInput {
    view: Entity<Phoenix>,
    bounds: Bounds<Pixels>,
    pane: u64,
    job: Weak<Job>,
}

impl PaneInput {
    pub(super) fn new(view: Entity<Phoenix>, bounds: Bounds<Pixels>, pane: u64, job: &Arc<Job>) -> Self {
        Self { view, bounds, pane, job: Arc::downgrade(job) }
    }

    fn session<'a>(&self, host: &'a Phoenix, window: &Window) -> Option<&'a Session> {
        if !window.is_window_active() || !host.focus.is_focused(window) || host.settings || host.launcher_open {
            return None;
        }
        let pane = host.current_terminal()?.focused();
        (self.pane == pane.id && std::ptr::eq(self.job.as_ptr(), Arc::as_ptr(&pane.session.job)))
            .then_some(&pane.session)
    }
}

impl InputHandler for PaneInput {
    fn text_for_range(
        &mut self, range: Range<usize>, _: &mut Option<Range<usize>>, window: &mut Window, cx: &mut App,
    ) -> Option<String> {
        let host = self.view.read(cx);
        self.session(host, window)?;
        let units: Vec<u16> = host.composing.text.encode_utf16().collect();
        String::from_utf16(units.get(range)?).ok()
    }

    fn selected_text_range(&mut self, _: bool, window: &mut Window, cx: &mut App) -> Option<UTF16Selection> {
        let host = self.view.read(cx);
        self.session(host, window)?;
        let end = host.composing.text.encode_utf16().count();
        Some(UTF16Selection { range: end..end, reversed: false })
    }

    fn marked_text_range(&mut self, window: &mut Window, cx: &mut App) -> Option<Range<usize>> {
        let host = self.view.read(cx);
        self.session(host, window)?;
        let text = &host.composing.text;
        (!text.is_empty()).then(|| 0..text.encode_utf16().count())
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut App) {
        self.view.update(cx, |host, cx| {
            if self.session(host, window).is_some() && !host.composing.text.is_empty() {
                host.composing.text.clear();
                cx.notify();
            }
        });
    }

    fn replace_and_mark_text_in_range(
        &mut self, _: Option<Range<usize>>, text: &str, _: Option<Range<usize>>, window: &mut Window, cx: &mut App,
    ) {
        self.view.update(cx, |host, cx| {
            if self.session(host, window).is_some() && host.composing.accepts_text() && host.composing.text != text {
                host.composing.text.clear();
                host.composing.text.push_str(text);
                cx.notify();
            }
        });
    }

    fn replace_text_in_range(&mut self, _: Option<Range<usize>>, text: &str, window: &mut Window, cx: &mut App) {
        self.view.update(cx, |host, cx| {
            if self.session(host, window).is_none() || !host.composing.accepts_text() { return; }
            if !host.composing.text.is_empty() {
                host.composing.text.clear();
                cx.notify();
            }
            if !text.is_empty() && let Some(session) = self.session(host, window) {
                TerminalText::InputMethod(text).deliver(host, session, window, cx);
            }
        });
    }

    fn bounds_for_range(&mut self, _: Range<usize>, window: &mut Window, cx: &mut App) -> Option<Bounds<Pixels>> {
        self.session(self.view.read(cx), window).map(|_| self.bounds)
    }

    fn character_index_for_point(&mut self, _: Point<Pixels>, _: &mut Window, _: &mut App) -> Option<usize> {
        None
    }
}
