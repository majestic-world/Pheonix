//! The parts every in-app dialog is built from, so all of them share one look: a header
//! led by the action's glyph, labelled fields on quiet wells, and a footer for the buttons.
use crate::theme::palette;
use gpui::{prelude::*, *};

/// The dialog's frame, on the panel color with a hairline edge.
pub(crate) fn surface(width: Pixels) -> Div {
    let p = palette();
    div()
        .w_full()
        .max_w(width)
        .flex()
        .flex_col()
        .rounded(px(12.))
        .border_1()
        .border_color(rgb(p.line))
        .bg(rgb(p.panel))
        .text_color(rgb(p.text))
        .text_size(px(13.))
        .shadow_2xl()
        .overflow_hidden()
}

/// How a header's glyph reads: the accent, or red for something that loses data.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Tone {
    Accent,
    Danger,
}

/// The glyph of what the dialog does, on a tinted plate.
pub(crate) fn badge(glyph: &'static str, tone: Tone) -> Div {
    let p = palette();
    let (plate, ink) = match tone {
        Tone::Accent => (p.accent_soft, p.accent),
        Tone::Danger => (p.danger_badge, p.danger_ink),
    };
    div()
        .size(px(34.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(9.))
        .bg(rgb(plate))
        .child(svg().path(glyph).size(px(17.)).text_color(rgb(ink)))
}

/// Glyph and title, with detail below the title when provided. With `close`, a close button
/// sits at the right.
pub(crate) fn header(
    glyph: &'static str,
    tone: Tone,
    title: impl Into<SharedString>,
    detail: impl Into<SharedString>,
    close: Option<Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>>,
) -> Div {
    let p = palette();
    let detail = detail.into();
    div()
        .flex()
        .items_start()
        .gap(px(14.))
        .px(px(20.))
        .pt(px(20.))
        .pb(px(18.))
        .child(badge(glyph, tone))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .min_h(px(34.))
                .flex()
                .flex_col()
                .justify_center()
                .child(div().text_size(px(15.)).line_height(px(18.)).font_weight(FontWeight::SEMIBOLD).child(title.into()))
                .when(!detail.is_empty(), |d| {
                    d.child(div().text_size(px(12.5)).line_height(px(16.)).text_color(rgb(p.muted)).child(detail))
                }),
        )
        .when_some(close, |d, close| {
            d.child(
                div()
                    .id("dialog-close")
                    .role(Role::Button)
                    .aria_label("Fechar")
                    .size(px(26.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(7.))
                    .cursor_pointer()
                    .hover(|s| s.bg(rgb(palette().raised)))
                    .on_click(close)
                    .child(svg().path("icons/x.svg").size(px(14.)).text_color(rgb(p.faint))),
            )
        })
}

/// The fields between header and footer.
pub(crate) fn body() -> Div {
    div().flex().flex_col().gap(px(16.)).px(px(20.)).pb(px(22.))
}

/// A labelled control.
pub(crate) fn field(label: &'static str, control: impl IntoElement) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(7.))
        .child(div().text_size(px(12.)).font_weight(FontWeight::MEDIUM).text_color(rgb(palette().muted)).child(label))
        .child(control)
}

/// A quiet well behind an input or select, visible on the dialog's panel color.
pub(crate) fn well<E: Styled>(control: E) -> E {
    let p = palette();
    control.bg(rgb(p.raised)).border_1().border_color(rgb(p.line)).rounded(px(8.))
}

/// Secondary text under a field.
pub(crate) fn hint(text: impl Into<SharedString>) -> Div {
    div().text_size(px(12.)).line_height(px(17.)).text_color(rgb(palette().faint)).child(text.into())
}

/// Why the dialog can't go on.
pub(crate) fn error(text: impl Into<SharedString>) -> Div {
    let ink = palette().git_deleted;
    div()
        .flex()
        .items_start()
        .gap(px(7.))
        .text_size(px(12.))
        .line_height(px(17.))
        .text_color(rgb(ink))
        .child(svg().path("icons/circle-alert.svg").size(px(14.)).flex_none().mt(px(1.)).text_color(rgb(ink)))
        .child(text.into())
}

/// The buttons, right-aligned on a slightly sunken strip.
pub(crate) fn footer() -> Div {
    let p = palette();
    div()
        .flex()
        .justify_end()
        .items_center()
        .gap(px(8.))
        .px(px(20.))
        .py(px(14.))
        .border_t_1()
        .border_color(rgb(p.line))
        .bg(if p.light { rgb(p.raised) } else { rgba(0x00000033) })
}
