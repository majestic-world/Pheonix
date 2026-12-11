use super::Review;
use crate::{dialog::{self, Tone}, modal, repository::{self, MergePush, Snapshot}, theme::palette, workspace::{Entry, menu_entry}};
use gpui::{prelude::*, *};
use gpui_kit::component::{
    Disableable,
    button::{Button, ButtonVariants},
    menu::DropdownMenu,
    scroll::ScrollableElement,
};
use std::sync::Arc;

struct MergeForm {
    review: Entity<Review>,
    source: Arc<Snapshot>,
    target: Destination,
    picker_focus: FocusHandle,
    cancel_focus: FocusHandle,
    picker_open: bool,
    status: Option<MergeStatus>,
}

enum MergeStatus {
    Running(String),
    Finished { message: String, push: PushAction },
}

enum PushAction {
    None,
    Unavailable(String),
    Ready { plan: MergePush, error: Option<String> },
    Sending(String),
}

impl PushAction {
    fn button(&self, cx: &Context<MergeForm>) -> Option<Button> {
        let sending = match self {
            Self::Ready { .. } => false,
            Self::Sending(_) => true,
            Self::None | Self::Unavailable(_) => return None,
        };
        Some(Button::new("push-merge-target").secondary().label("Fazer push")
            .disabled(sending).when(!sending, |b| b.cursor_pointer())
            .on_click(cx.listener(|form, _, _, cx| form.push_target(cx))))
    }

    fn hint(&self) -> Option<String> {
        match self {
            Self::None => None,
            Self::Unavailable(reason) => Some(reason.clone()),
            Self::Ready { plan, .. } => Some(format!("Destino do push: {}.", plan.destination())),
            Self::Sending(destination) => Some(format!("Destino do push: {destination}.")),
        }
    }

    fn error(&self) -> Option<&str> {
        match self {
            Self::Ready { error, .. } => error.as_deref(),
            Self::None | Self::Unavailable(_) | Self::Sending(_) => None,
        }
    }
}

fn same_source(before: &Snapshot, after: &Snapshot) -> bool {
    before.root == after.root && before.checkout_id == after.checkout_id
        && before.current_branch() == after.current_branch()
}

#[derive(Clone, Copy)]
struct Targets<'a> {
    source: &'a str,
    branches: &'a [String],
}

impl<'a> Targets<'a> {
    fn names(self) -> impl Iterator<Item = &'a str> {
        self.branches.iter().map(String::as_str).filter(move |name| *name != self.source)
    }
}

type Choices<'a> = Result<Targets<'a>, &'static str>;

fn can_pick(choices: Choices<'_>) -> bool {
    choices.is_ok_and(|targets| targets.names().next().is_some())
}

fn choices<'a>(source: &Snapshot, review: &'a Review, cx: &App) -> Choices<'a> {
    let Some(repo) = review.repo.as_deref().filter(|repo| {
        review.visible && review.is_current(cx) && same_source(source, repo)
    }) else {
        return Err("A origem mudou. Feche e abra o merge novamente.");
    };
    if review.busy || review.commit_waiting {
        return Err("Aguarde a operação do Git terminar.");
    }
    if review.queue.failed {
        return Err("Atualize o painel do Git antes de fazer o merge.");
    }
    let source = repo.current_branch().ok_or("Entre em uma branch local para fazer merge.")?;
    if !repo.has_commits() {
        return Err("Crie o primeiro commit na branch de origem.");
    }
    Ok(Targets { source, branches: &repo.merge_targets })
}

enum Destination {
    Empty,
    Selected(String),
    Removed,
}

impl Destination {
    // A popup can still display a branch that a newer snapshot no longer contains.
    // Forget that selection permanently; even if the name reappears it needs a new click.
    fn validate(&mut self, choices: Choices<'_>) -> Option<&str> {
        if let Self::Selected(name) = self {
            match choices {
                Ok(choices) if choices.names().any(|candidate| candidate == name) => {}
                Ok(_) => *self = Self::Removed,
                Err(_) => *self = Self::Empty,
            }
        }
        match self {
            Self::Selected(name) => Some(name),
            Self::Empty | Self::Removed => None,
        }
    }

    fn hint(&self, choices: Choices<'_>) -> &'static str {
        match choices {
            Err(hint) => hint,
            Ok(_) if matches!(self, Self::Removed) => "A branch de destino não está mais disponível.",
            Ok(targets) if targets.names().next().is_none() => "Não há outra branch local para receber os commits.",
            Ok(_) => "Se houver conflito, nenhuma branch será alterada.",
        }
    }
}

impl Review {
    pub(super) fn can_open_merge(&self, cx: &App) -> bool {
        self.repo.is_some() && self.visible && self.is_current(cx) && !self.commit_waiting && !modal::is_open(cx)
    }

    pub(super) fn open_merge(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_open_merge(cx) { return; }
        let Some(source) = self.repo.clone() else { return };
        let review = cx.entity();
        let picker_focus = cx.focus_handle();
        let cancel_focus = cx.focus_handle();
        let initial = if can_pick(choices(&source, self, cx)) {
            &picker_focus
        } else {
            &cancel_focus
        };
        let view = cx.new(|cx| {
            cx.observe(&review, |form: &mut MergeForm, review, cx| {
                form.target.validate(choices(&form.source, review.read(cx), cx));
                cx.notify();
            }).detach();
            MergeForm {
                review, source, target: Destination::Empty, picker_open: false,
                status: None,
                picker_focus: picker_focus.clone(), cancel_focus: cancel_focus.clone(),
            }
        });
        modal::form("Merge local", px(420.), view.into(), initial, &self.more_focus, window, cx);
    }
}

impl MergeForm {
    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.status.is_some() { return; }
        let (send, receive) = async_channel::bounded(1);
        let review = self.review.clone();
        review.update(cx, |v, cx| {
            let Some(target) = self.target.validate(choices(&self.source, v, cx)) else { return };
            let folder = v.folder.clone();
            let checkout_id = self.source.checkout_id;
            let (root, source, target) = (self.source.root.clone(), self.source.branch.clone(), target.to_owned());
            let progress = format!("Verificando o merge de {source} em {target}…");
            self.status = Some(MergeStatus::Running(progress.clone()));
            v.info = progress;
            v.modify(cx, move || {
                match repository::merge_into(&folder, &root, checkout_id, &source, &target) {
                    Ok(outcome) => {
                        let message = outcome.message.clone();
                        let push = match outcome.push {
                            Ok(plan) => PushAction::Ready { plan, error: None },
                            Err(reason) => PushAction::Unavailable(reason),
                        };
                        let _ = send.try_send(MergeStatus::Finished { message: outcome.message, push });
                        Ok(message)
                    }
                    Err(error) => {
                        let _ = send.try_send(MergeStatus::Finished {
                            message: error.to_string(), push: PushAction::None,
                        });
                        Err(error)
                    }
                }
            });
        });
        if self.status.is_none() { return; }
        window.focus(&self.cancel_focus, cx);
        cx.spawn(async move |form, cx| {
            if let Ok(status) = receive.recv().await {
                let _ = form.update(cx, |form, cx| { form.status = Some(status); cx.notify(); });
            }
        }).detach();
        cx.notify();
    }

    fn push_target(&mut self, cx: &mut Context<Self>) {
        let Some(MergeStatus::Finished { push, .. }) = &mut self.status else { return };
        let PushAction::Ready { plan, .. } = push else { return };
        let plan = plan.clone();
        *push = PushAction::Sending(plan.destination());
        let (send, receive) = async_channel::bounded(1);
        self.review.update(cx, |review, cx| {
            review.info.clear();
            review.modify(cx, move || {
                let result = plan.send();
                let status = match &result {
                    Ok(()) => PushAction::None,
                    Err(error) => PushAction::Ready { plan, error: Some(format!("Não foi possível fazer push: {error}")) },
                };
                let _ = send.try_send(status);
                result.map(|()| String::new())
            });
        });
        cx.spawn(async move |form, cx| {
            if let Ok(result) = receive.recv().await {
                let _ = form.update(cx, |form, cx| {
                    if let Some(MergeStatus::Finished { push, .. }) = &mut form.status {
                        *push = result;
                        cx.notify();
                    }
                });
            }
        }).detach();
        cx.notify();
    }
}

impl Render for MergeForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette();
        let close: Box<dyn Fn(&ClickEvent, &mut Window, &mut App)> = Box::new(|_, w, cx| modal::cancel(w, cx));
        if let Some(status) = &self.status {
            let (message, push) = match status {
                MergeStatus::Running(message) => (message, None),
                MergeStatus::Finished { message, push } => (message, Some(push)),
            };
            return div().flex().flex_col()
                .child(dialog::header("icons/git-merge.svg", Tone::Accent, "Merge local",
                    "Resultado da verificação e do merge.", Some(close)))
                .child(dialog::body()
                    .child(div().id("merge-result").role(Role::Status).aria_label(message.clone())
                        .h_auto().max_h(px(220.)).overflow_y_scrollbar().line_height(px(19.)).child(message.clone()))
                    .children(push.and_then(PushAction::hint).map(dialog::hint))
                    .when_some(push.and_then(PushAction::error), |body, error| {
                        body.child(div().id("merge-push-error").role(Role::Status).aria_label(error.to_owned())
                            .h_auto().max_h(px(120.)).overflow_y_scrollbar().child(dialog::error(error.to_owned())))
                    }))
                .child(dialog::footer()
                    .children(push.and_then(|action| action.button(cx)))
                    .child(Button::new("close-merge").primary().label("OK")
                        .cursor_pointer().track_focus(&self.cancel_focus).on_click(|_, w, cx| modal::cancel(w, cx))));
        }
        let available = choices(&self.source, self.review.read(cx), cx);
        let source = self.source.current_branch();
        let picker_enabled = can_pick(available);
        let target = self.target.validate(available);
        let can_submit = target.is_some();
        let picker = dialog::well(Button::new("git-merge-target").w_full().min_w_0()
            .label(target.unwrap_or("Escolher branch").to_owned()).dropdown_caret(true)
            .accessibility_label(format!("Destino: {}", target.unwrap_or("Escolher branch")))
            .track_focus(&self.picker_focus)
            .disabled(!picker_enabled));
        let picker = if picker_enabled || self.picker_open {
            let view = cx.weak_entity();
            let on_change = view.clone();
            picker.dropdown_menu_with_anchor(Anchor::TopLeft, move |menu, _, cx| {
                let mut menu = menu.min_w(px(180.)).max_h(px(280.)).scrollable(true);
                let Some(form) = view.upgrade() else { return menu };
                let form = form.read(cx);
                if let Ok(targets) = choices(&form.source, form.review.read(cx), cx) {
                    for name in targets.names() {
                        let (view, name) = (view.clone(), name.to_owned());
                        menu = menu.item(menu_entry(name.clone(), "icons/git-branch.svg", Entry::Normal)
                            .on_click(move |_, _, cx| {
                                let _ = view.update(cx, |form, cx| {
                                    form.target = Destination::Selected(name.clone());
                                    form.target.validate(choices(&form.source, form.review.read(cx), cx));
                                    cx.notify();
                                });
                            }));
                    }
                }
                menu
            }).on_open_change(move |open, window, cx| {
                let _ = on_change.update(cx, |form, cx| {
                    form.picker_open = *open;
                    if !open && modal::is_open(cx) {
                        let available = choices(&form.source, form.review.read(cx), cx);
                        let focus = if can_pick(available) {
                            &form.picker_focus
                        } else {
                            &form.cancel_focus
                        };
                        window.focus(focus, cx);
                    }
                    cx.notify();
                });
            }).into_any_element()
        } else {
            picker.into_any_element()
        };
        let submit = Button::new("git-merge-submit").primary()
            .label("Verificar e fazer merge").accessibility_label("Verificar e fazer merge")
            .disabled(!can_submit)
            .when(can_submit, |button| button.cursor_pointer())
            .on_click(cx.listener(|form, _, w, cx| form.submit(w, cx)));
        let origin = dialog::well(div()).flex().items_center().gap(px(9.)).h(px(36.)).px(px(12.)).min_w_0()
            .child(svg().path("icons/git-branch.svg").size(px(15.)).flex_none().text_color(rgb(p.muted)))
            .child(div().min_w_0().truncate().font_weight(FontWeight::MEDIUM)
                .child(source.unwrap_or("HEAD desconectado").to_owned()));
        div().flex().flex_col()
            .child(dialog::header("icons/git-merge.svg", Tone::Accent, "Merge local",
                "Integre os commits da origem sem trocar de branch. O push é opcional depois do merge.", Some(close)))
            .child(dialog::body()
                .child(dialog::field("Origem", origin))
                .child(dialog::field("Destino", div().flex().flex_col().gap(px(7.))
                    .child(picker)
                    .child(dialog::hint(self.target.hint(available))))))
            .child(dialog::footer()
                .child(Button::new("cancel-merge").ghost().label("Cancelar").cursor_pointer().track_focus(&self.cancel_focus)
                    .on_click(|_, w, cx| modal::cancel(w, cx)))
                .child(submit))
    }
}

#[cfg(test)]
mod tests {
    use super::{Destination, Targets, can_pick, same_source};
    use crate::repository::{self, Snapshot};
    use std::fs;

    #[test]
    fn replacing_checkout_at_same_path_invalidates_open_form() -> anyhow::Result<()> {
        let fixture = tempfile::tempdir()?;
        let root = fixture.path().join("project");
        fs::create_dir(&root)?;
        repository::init(&root)?;
        let shown = Snapshot::load(&root, None, false)?;
        fs::rename(root.join(".git"), fixture.path().join("original.git"))?;
        repository::init(&root)?;
        let current = Snapshot::load(&root, None, false)?;
        assert!(!same_source(&shown, &current));
        Ok(())
    }

    #[test]
    fn stale_popup_item_cannot_submit_even_with_other_destinations() {
        let branches = ["dev".to_owned(), "main".to_owned()];
        let current = Ok(Targets { source: "dev", branches: &branches });
        assert!(can_pick(current));
        let mut selection = Destination::Selected("release".into());
        assert_eq!(selection.validate(current), None);
        assert_eq!(selection.hint(current), "A branch de destino não está mais disponível.");
        let restored = ["dev".to_owned(), "release".to_owned()];
        assert_eq!(selection.validate(Ok(Targets { source: "dev", branches: &restored })), None);
        selection = Destination::Selected("main".into());
        assert_eq!(selection.validate(current), Some("main"));
    }

    #[test]
    fn removing_last_destination_explains_why_submission_stopped() {
        let branches = ["dev".to_owned(), "topic".to_owned()];
        let mut selection = Destination::Selected("topic".into());
        assert_eq!(selection.validate(Ok(Targets { source: "dev", branches: &branches })), Some("topic"));
        let alone = Ok(Targets { source: "dev", branches: &branches[..1] });
        assert!(!can_pick(alone));
        assert_eq!(selection.validate(alone), None);
        assert_eq!(selection.hint(alone), "A branch de destino não está mais disponível.");
        assert_eq!(Destination::Empty.hint(alone), "Não há outra branch local para receber os commits.");
    }
}
