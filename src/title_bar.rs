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
        .hover(move |d| d.bg(rgb(if close { CLOSE_HOVER } else { RAISED })))
        .on_a11y_action(AccessibleAction::Click, move |_, window, _| {
            system_command(window, command)
        })
        .child(
            svg()
                .path(glyph)
                .size(px(if close { 15. } else { 13. }))
                .text_color(rgb(MUTED))
                .group_hover(id, move |s| {
                    s.text_color(rgb(if close { 0xffffff } else { TEXT }))
                }),
        )
}

/// The stepped phoenix mark, drawn on a 13-cell grid.
fn mark(cell: f32, color: u32) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            for (x, y, width, height) in [
                (0, 0, 1, 3),
                (1, 2, 2, 2),
                (1, 4, 4, 1),
                (2, 5, 4, 1),
                (3, 6, 4, 1),
                (4, 7, 5, 1),
                (5, 8, 4, 1),
                (6, 9, 2, 1),
                (5, 10, 2, 1),
                (4, 11, 2, 1),
                (3, 12, 2, 1),
                (7, 5, 3, 2),
                (9, 4, 2, 1),
                (10, 3, 2, 1),
                (11, 2, 2, 1),
                (12, 1, 1, 1),
                (6, 4, 2, 2),
                (7, 3, 2, 1),
            ] {
                window.paint_quad(fill(
                    Bounds::new(
                        bounds.origin + point(px(x as f32 * cell), px(y as f32 * cell)),
                        size(px(width as f32 * cell), px(height as f32 * cell)),
                    ),
                    rgb(color),
                ));
            }
        },
    )
    .size(px(13. * cell))
    .flex_none()
}

impl Phoenix {
    pub(crate) fn title_bar(&self, window: &Window) -> Div {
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
            .child(mark(1.5, if active { ACCENT } else { FAINT }))
            .child(
                div()
                    .flex_none()
                    .text_size(px(13.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(if active { TEXT } else { MUTED }))
                    .child("Phoenix"),
            )
            .child(div().flex_none().text_color(rgb(FAINT)).child("/"))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(px(13.))
                    .text_color(rgb(if active { MUTED } else { FAINT }))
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
            .flex_none()
            .flex()
            .h(px(HEIGHT))
            .bg(rgb(FRAME))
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
    }
}
