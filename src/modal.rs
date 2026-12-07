//! In-app modal dialogs share a scrim and restore focus to the workspace on close.
use crate::theme::*;
use gpui::{prelude::*, *};
use gpui_kit::component::FocusTrapElement;


struct Pending {
    focus: FocusHandle,
    previous: Option<FocusHandle>,
    content: Content,
}

enum Content {
    Confirm(Question),
    Form { title: SharedString, width: Pixels, view: AnyView },
}

struct Question {
    title: SharedString,
    detail: SharedString,
    action: SharedString,
    destructive: bool,
    accept: Box<dyn FnOnce(&mut Window, &mut App)>,
}

#[derive(Default)]
pub struct Modal(Option<Pending>);

impl Global for Modal {}

/// Ask before `accepted` runs on the entity that asked. A new question replaces an unanswered one.
pub fn confirm<T: 'static>(
    title: &str,
    detail: &str,
    action: &str,
    destructive: bool,
    window: &mut Window,
    cx: &mut Context<T>,
    accepted: impl FnOnce(&mut T, &mut Window, &mut Context<T>) + 'static,
) {
    let this = cx.weak_entity();
    open(Content::Confirm(Question {
        title: title.to_owned().into(),
        detail: detail.to_owned().into(),
        action: action.to_owned().into(),
        destructive,
        accept: Box::new(move |w, cx| {
            let _ = this.update(cx, |v, cx| accepted(v, w, cx));
        }),
    }), window.focused(cx), None, window, cx);
}

pub(crate) fn form(
    title: &'static str, width: Pixels, view: AnyView, initial: &FocusHandle, return_to: &FocusHandle,
    window: &mut Window, cx: &mut App,
) {
    open(Content::Form { title: title.into(), width, view }, Some(return_to.clone()), Some(initial), window, cx);
}

fn open(content: Content, previous: Option<FocusHandle>, initial: Option<&FocusHandle>, window: &mut Window, cx: &mut App) {
    let focus = cx.focus_handle();
    cx.global_mut::<Modal>().0 = Some(Pending { focus: focus.clone(), previous, content });
    window.focus(initial.unwrap_or(&focus), cx);
    window.refresh();
}

pub fn is_open(cx: &App) -> bool {
    cx.global::<Modal>().0.is_some()
}

pub(crate) fn cancel(window: &mut Window, cx: &mut App) {
    close(false, window, cx);
}

fn close(accept: bool, window: &mut Window, cx: &mut App) {
    let Some(pending) = cx.global_mut::<Modal>().0.take() else {
        return;
    };
    if let Some(previous) = &pending.previous {
        window.focus(previous, cx);
    }
    window.refresh();
    if accept && let Content::Confirm(question) = pending.content {
        (question.accept)(window, cx);
    }
}

fn button(id: &'static str, label: SharedString) -> Stateful<Div> {
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(label.clone())
        .h(px(34.))
        .px(px(14.))
        .flex()
        .items_center()
        .rounded(px(8.))
        .cursor_pointer()
        .text_size(px(13.))
        .font_weight(FontWeight::MEDIUM)
        .child(label)
}

fn confirmation(pending: &Question, focus: &FocusHandle) -> Stateful<Div> {
    let (badge, glyph, tint) = if pending.destructive {
        (palette().danger_badge, "icons/triangle-alert.svg", palette().danger_ink)
    } else {
        (palette().accent_soft, "icons/info.svg", palette().accent)
    };
    let confirm = button("modal-confirm", pending.action.clone())
        .on_click(|_, w, cx| close(true, w, cx))
        .map(|b| {
            if pending.destructive {
                b.bg(rgb(palette().danger_fill))
                    .text_color(rgb(0xffffff))
                    .hover(|s| s.bg(rgb(palette().danger_hover)))
            } else {
                b.bg(rgb(palette().primary))
                    .text_color(rgb(palette().button_text()))
                    .hover(|s| s.bg(rgb(palette().primary_hover)))
            }
        });
    let cancel = button("modal-cancel", "Cancelar".into())
        .border_1()
        .border_color(rgb(palette().line))
        .bg(rgb(palette().selected))
        .text_color(rgb(palette().text))
        .hover(|s| s.bg(rgb(palette().selected_hover)))
        .on_click(|_, w, cx| close(false, w, cx));
    div()
        .id("modal")
        .role(Role::AlertDialog)
        .aria_label(pending.title.clone())
        .aria_description(pending.detail.clone())
        .track_focus(focus)
        .on_key_down(|event: &KeyDownEvent, w, cx| {
            let k = &event.keystroke;
            if k.modifiers.control || k.modifiers.alt || k.modifiers.shift {
                return;
            }
            match k.key.as_str() {
                "escape" => close(false, w, cx),
                "enter" => close(true, w, cx),
                _ => return,
            }
            cx.stop_propagation();
        })
        .w_full()
        .max_w(px(440.))
        .flex()
        .flex_col()
        .rounded(px(14.))
        .border_1()
        .border_color(rgb(palette().line))
        .bg(rgb(palette().raised))
        .shadow_lg()
        .child(
            div()
                .flex()
                .gap(px(14.))
                .p(px(20.))
                .child(
                    div()
                        .size(px(36.))
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(10.))
                        .bg(rgb(badge))
                        .child(svg().path(glyph).size(px(18.)).text_color(rgb(tint))),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .child(
                            div()
                                .text_size(px(16.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(palette().text))
                                .child(pending.title.clone()),
                        )
                        .child(
                            div()
                                .text_size(px(13.))
                                .line_height(px(20.))
                                .text_color(rgb(palette().muted))
                                .child(pending.detail.clone()),
                        ),
                ),
        )
        .child(
            div()
                .flex()
                .justify_end()
                .gap(px(8.))
                .px(px(20.))
                .pb(px(20.))
                .child(cancel)
                .child(confirm),
        )
}

pub fn overlay(cx: &App) -> Option<Stateful<Div>> {
    let pending = cx.global::<Modal>().0.as_ref()?;
    let p = palette();
    let dialog = match &pending.content {
        Content::Confirm(question) => confirmation(question, &pending.focus).into_any_element(),
        Content::Form { title, width, view } => div()
            .id("modal-form").role(Role::Dialog).aria_label(title.clone())
            .tab_group()
            .on_key_down(|event: &KeyDownEvent, w, cx| {
                if event.keystroke.key == "escape" {
                    cancel(w, cx);
                    cx.stop_propagation();
                }
            })
            .w_full().max_w(*width).rounded(px(12.)).border_1()
            .border_color(rgb(if p.light { p.line } else { p.faint }))
            .bg(rgb(if p.light { p.panel } else { p.selected })).shadow_lg()
            .child(view.clone())
            .focus_trap("modal-form-scope", &pending.focus)
            .into_any_element(),
    };
    Some(
        div()
            .id("modal-scrim")
            .absolute()
            .inset_0()
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            .p_4()
            .bg(rgba(palette().scrim))
            .child(dialog),
    )
}
