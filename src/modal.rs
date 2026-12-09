//! In-app modal dialogs share a scrim and restore focus to the workspace on close.
use crate::{
    dialog::{self, Tone},
    theme::*,
};
use gpui::{prelude::*, *};
use gpui_kit::component::FocusTrapElement;


struct Pending {
    focus: FocusHandle,
    previous: Option<FocusHandle>,
    content: Content,
}

enum Content {
    Confirm(Question),
    /// `top` anchors the form under the header, like a command palette, instead of centering it.
    Form { title: SharedString, width: Pixels, view: AnyView, top: bool },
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
    open(Content::Form { title: title.into(), width, view, top: false }, Some(return_to.clone()), Some(initial), window, cx);
}

/// A form anchored near the top of the window, as a command palette opens.
pub(crate) fn anchored_form(
    title: &'static str, width: Pixels, view: AnyView, initial: &FocusHandle, return_to: &FocusHandle,
    window: &mut Window, cx: &mut App,
) {
    open(Content::Form { title: title.into(), width, view, top: true }, Some(return_to.clone()), Some(initial), window, cx);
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
    let p = palette();
    let (glyph, tone) = if pending.destructive {
        ("icons/triangle-alert.svg", Tone::Danger)
    } else {
        ("icons/info.svg", Tone::Accent)
    };
    let confirm = button("modal-confirm", pending.action.clone())
        .on_click(|_, w, cx| close(true, w, cx))
        .map(|b| {
            if pending.destructive {
                b.bg(rgb(p.danger_fill))
                    .text_color(rgb(0xffffff))
                    .hover(|s| s.bg(rgb(palette().danger_hover)))
            } else {
                b.bg(rgb(p.primary))
                    .text_color(rgb(p.button_text()))
                    .hover(|s| s.bg(rgb(palette().primary_hover)))
            }
        });
    let cancel = button("modal-cancel", "Cancelar".into())
        .text_color(rgb(p.text))
        .hover(|s| s.bg(rgb(palette().raised)))
        .on_click(|_, w, cx| close(false, w, cx));
    let close_button: Box<dyn Fn(&ClickEvent, &mut Window, &mut App)> = Box::new(|_, w, cx| close(false, w, cx));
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
        .child(
            dialog::surface(px(440.))
                .child(dialog::header(glyph, tone, pending.title.clone(), pending.detail.clone(), Some(close_button)))
                .child(dialog::footer().child(cancel).child(confirm)),
        )
}

pub fn overlay(cx: &App) -> Option<Stateful<Div>> {
    let pending = cx.global::<Modal>().0.as_ref()?;
    let top = matches!(pending.content, Content::Form { top: true, .. });
    let dialog = match &pending.content {
        Content::Confirm(question) => confirmation(question, &pending.focus).into_any_element(),
        Content::Form { title, width, view, .. } => div()
            .id("modal-form").role(Role::Dialog).aria_label(title.clone())
            .tab_group()
            .on_key_down(|event: &KeyDownEvent, w, cx| {
                if event.keystroke.key == "escape" {
                    cancel(w, cx);
                    cx.stop_propagation();
                }
            })
            .w_full().max_w(*width)
            .child(dialog::surface(*width).child(view.clone()))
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
            .justify_center()
            .map(|d| if top { d.items_start().pt(px(56.)) } else { d.items_center() })
            .px_4()
            .pb_4()
            .when(!top, |d| d.pt_4())
            .bg(rgba(palette().scrim))
            .child(dialog),
    )
}
