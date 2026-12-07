use super::Review;
use crate::{modal, repository::{self, Snapshot}, theme::palette, workspace::{Entry, menu_entry}};
use gpui::{prelude::*, *};
use gpui_kit::component::{
    Disableable,
    button::{Button, ButtonVariants},
    menu::DropdownMenu,
};
use std::sync::Arc;

struct MergeForm {
    review: Entity<Review>,
    source: Arc<Snapshot>,
    target: Option<String>,
}

fn same_source(before: &Snapshot, after: &Snapshot) -> bool {
    before.root == after.root && before.current_branch() == after.current_branch()
}

impl Review {
    pub(super) fn open_merge(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(source) = self.repo.clone() else { return };
        let review = cx.entity();
        let view = cx.new(|cx| {
            cx.observe(&review, |form: &mut MergeForm, review, cx| {
                let repo = review.read(cx).repo.as_deref();
                if !repo.is_some_and(|repo| same_source(&form.source, repo)
                    && form.target.as_ref().is_none_or(|name| repo.branches.contains(name))) {
                    form.target = None;
                }
                cx.notify();
            }).detach();
            MergeForm { review, source, target: None }
        });
        modal::form("Merge local", view.into(), window, cx);
    }
}

impl MergeForm {
    fn submit(&self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(target) = &self.target else { return };
        self.review.update(cx, |v, cx| {
            let Some(repo) = &v.repo else { return };
            if !v.visible || !v.is_current(cx) || v.busy || v.queue.failed
                || !same_source(&self.source, repo) || !repo.has_commits()
                || !repo.current_branch().is_some_and(|name| name != target)
                || !repo.branches.contains(target) {
                return;
            }
            let (root, source, target) = (repo.root.clone(), repo.branch.clone(), target.clone());
            modal::cancel(window, cx);
            v.info = format!("Verificando o merge de {source} em {target}…");
            v.modify(cx, move || repository::merge_into(&root, &source, &target));
        });
    }
}

impl Render for MergeForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette();
        let review = self.review.read(cx);
        let current = review.repo.as_ref().filter(|r| same_source(&self.source, r));
        let repo = current.unwrap_or(&self.source);
        let source = self.source.current_branch();
        let hint = if current.is_none() || !review.visible || !review.is_current(cx) {
            Some("A origem mudou. Feche e abra o merge novamente.")
        } else if source.is_none() {
            Some("Entre em uma branch local para fazer merge.")
        } else if !repo.has_commits() {
            Some("Crie o primeiro commit na branch de origem.")
        } else if !repo.branches.iter().any(|b| b != &repo.branch) {
            Some("Não há outra branch local para receber os commits.")
        } else {
            None
        };
        let label = |text: &'static str| div().text_size(px(12.))
            .text_color(rgb(p.muted)).child(text);
        let target = self.target.as_deref();
        let unavailable = hint.is_some() || review.busy || review.queue.failed;
        let picker = Button::new("git-merge-target").w_full().min_w_0()
            .label(target.unwrap_or("Escolher branch").to_owned()).dropdown_caret(true)
            .accessibility_label(format!("Destino: {}", target.unwrap_or("Escolher branch")))
            .disabled(unavailable);
        let shown = Arc::clone(repo);
        let view = cx.weak_entity();
        let picker = picker.dropdown_menu_with_anchor(Anchor::TopLeft, move |menu, _, _| {
            let mut menu = menu.min_w(px(180.)).max_h(px(280.)).scrollable(true);
            for name in shown.branches.iter().filter(|name| *name != &shown.branch) {
                let (view, target) = (view.clone(), name.clone());
                menu = menu.item(menu_entry(name.clone(), "icons/git-branch.svg", Entry::Normal)
                    .on_click(move |_, _, cx| {
                        let _ = view.update(cx, |form, cx| {
                            form.target = Some(target.clone());
                            cx.notify();
                        });
                    }));
            }
            menu
        });
        let can_submit = !unavailable && target.is_some();
        let submit = Button::new("git-merge-submit").primary()
            .label("Verificar e fazer merge").accessibility_label("Verificar e fazer merge")
            .disabled(!can_submit)
            .when(can_submit, |button| button.cursor_pointer())
            .on_click(cx.listener(|form, _, w, cx| form.submit(w, cx)));
        div().flex().flex_col().text_color(rgb(p.text))
            .child(div().p(px(20.)).flex().flex_col().gap(px(6.))
                .child(div().text_size(px(18.)).font_weight(FontWeight::SEMIBOLD).child("Merge local"))
                .child(div().text_size(px(13.)).text_color(rgb(p.muted))
                    .child("Integre os commits da origem sem trocar de branch ou fazer push.")))
            .child(div().px(px(20.)).pb(px(20.)).flex().flex_col().gap(px(6.))
                .child(label("Origem"))
                .child(div().flex().items_center().gap(px(8.)).min_w_0().pb(px(8.))
                    .child(svg().path("icons/git-branch.svg").size(px(15.)).flex_none().text_color(rgb(p.muted)))
                    .child(div().min_w_0().truncate().font_weight(FontWeight::SEMIBOLD)
                        .child(source.unwrap_or("HEAD desconectado").to_owned())))
                .child(label("Destino"))
                .child(picker)
                .child(div().text_size(px(12.)).text_color(rgb(p.muted))
                    .child(hint.unwrap_or("Se houver conflito, nenhuma branch será alterada."))))
            .child(div().border_t_1().border_color(rgb(p.line)).px(px(20.)).py(px(12.))
                .flex().justify_end().items_center().gap(px(8.))
                .child(Button::new("cancel-merge").ghost().label("Cancelar").cursor_pointer()
                    .on_click(|_, w, cx| modal::cancel(w, cx)))
                .child(submit))
    }
}
