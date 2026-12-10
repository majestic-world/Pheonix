//! Window caption drawn in the app's palette. Windows keeps the behavior: the
//! caption and its buttons answer the system hit test, so dragging, double-click
//! maximize, the system menu, Snap layouts and the close confirmation stay native.
use crate::{Phoenix, theme::*};
use gpui::{prelude::*, *};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows::Win32::{
    Foundation::{HWND, LPARAM, WPARAM},
    UI::WindowsAndMessaging::{
        PostMessageW, SC_CLOSE, SC_MAXIMIZE, SC_MINIMIZE, SC_RESTORE, WM_SYSCOMMAND,
    },
};

/// Caption height; tests/window-timing.ps1 offsets its client coordinates by it.
const HEIGHT: f32 = 40.;
const CLOSE_HOVER: u32 = 0xc42b1c;

/// Assistive technology presses a caption button through the system command a mouse click produces.
fn system_command(window: &Window, command: u32) {
    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        return;
    };
    if let RawWindowHandle::Win32(handle) = handle.as_raw() {
        let hwnd = HWND(handle.hwnd.get() as _);
        // Fails only once the window is gone, when there is nothing left to command.
        let _ = unsafe {
            PostMessageW(
                Some(hwnd),
                WM_SYSCOMMAND,
                WPARAM(command as usize),
                LPARAM(0),
            )
        };
    }
}

fn control(
    id: &'static str,
    label: &'static str,
    area: WindowControlArea,
    command: u32,
    glyph: &'static str,
) -> Stateful<Div> {
    let close = command == SC_CLOSE;
    div()
        .id(id)
        .group(id)
        .role(Role::Button)
        .aria_label(label)
        .w(px(46.))
        .h_full()
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .window_control_area(area)
        .hover(move |d| d.bg(rgb(if close { CLOSE_HOVER } else { palette().raised })))
        .on_a11y_action(AccessibleAction::Click, move |_, window, _| {
            system_command(window, command)
        })
        .child(
            svg()
                .path(glyph)
                .size(px(if close { 15. } else { 13. }))
                .text_color(rgb(palette().muted))
                .group_hover(id, move |s| {
                    s.text_color(rgb(if close { 0xffffff } else { palette().text }))
                }),
        )
}

impl Phoenix {
    /// `dimmed` lays the modal scrim over the caption. The scrim takes no hits, so
    /// dragging and the caption buttons keep working while a dialog is open.
    pub(crate) fn title_bar(&self, window: &Window, dimmed: bool) -> Div {
        let active = window.is_window_active();
        let project = self
            .directory
            .file_name()
            .unwrap_or(self.directory.as_os_str())
            .to_string_lossy()
            .into_owned();
        let caption = div()
            .id("caption")
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .items_center()
            .gap(px(10.))
            .pl(px(20.))
            .window_control_area(WindowControlArea::Drag)
            .child(crate::art::mark(px(24.), (!active).then_some(palette().faint)))
            .child(
                div()
                    .flex_none()
                    .text_size(px(13.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(if active { palette().text } else { palette().muted }))
                    .child("Phoenix"),
            )
            .child(
                div()
                    .flex_none()
                    .ml(px(-4.))
                    .text_size(px(11.))
                    .text_color(rgb(palette().faint))
                    .child(concat!("v", env!("CARGO_PKG_VERSION"))),
            )
            .child(div().flex_none().text_color(rgb(palette().faint)).child("/"))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(px(13.))
                    .text_color(rgb(if active { palette().muted } else { palette().faint }))
                    .child(project),
            );
        let resize = if window.is_maximized() {
            control(
                "caption-restore",
                "Restaurar",
                WindowControlArea::Max,
                SC_RESTORE,
                "icons/copy.svg",
            )
        } else {
            control(
                "caption-maximize",
                "Maximizar",
                WindowControlArea::Max,
                SC_MAXIMIZE,
                "icons/square.svg",
            )
        };
        div()
            .relative()
            .flex_none()
            .flex()
            .h(px(HEIGHT))
            .bg(rgb(palette().frame))
            .child(caption)
            .child(control(
                "caption-minimize",
                "Minimizar",
                WindowControlArea::Min,
                SC_MINIMIZE,
                "icons/minus.svg",
            ))
            .child(resize)
            .child(control(
                "caption-close",
                "Fechar",
                WindowControlArea::Close,
                SC_CLOSE,
                "icons/x.svg",
            ))
            .when(dimmed, |d| d.child(div().absolute().inset_0().bg(rgba(palette().scrim))))
    }
}
