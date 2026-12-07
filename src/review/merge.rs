use super::Review;
use crate::{
    repository::{self, Snapshot},
    theme::palette,
    workspace::{Entry, menu_entry},
};
use gpui::{prelude::*, *};
use gpui_kit::component::{
    Disableable, IconName, Sizable,
    button::{Button, ButtonVariants},
    menu::DropdownMenu,
};
use std::sync::Arc;

#[derive(Default)]
pub(super) struct MergeForm {
    target: Option<String>,
}

fn same_source(before: &Snapshot, after: &Snapshot) -> bool {
    before.root == after.root && before.current_branch() == after.current_branch()
}

impl Review {
    /// A new checkout needs a new choice; a removed target must not be silently replaced.
    pub(super) fn sync_merge(&mut self, repo: &Snapshot) {
        let Some(form) = &mut self.merge else { return };
        if !self.repo.as_ref().is_some_and(|old| same_source(old, repo)) {
            self.merge = None;
        } else if form.target.as_ref().is_some_and(|t| !repo.branches.contains(t)) {
            form.target = None;
        }
    }

    /// A popup can outlive the snapshot that supplied its entries.
    fn can_merge_into(&self, shown: &Snapshot, target: &str, cx: &App) -> bool {
        self.visible && self.is_current(cx) && !self.busy && !self.queue.failed && self.merge.is_some()
            && self.repo.as_ref().is_some_and(|repo| {
                repo.has_commits() && same_source(shown, repo)
                    && repo.current_branch().is_some_and(|name| name != target)
                    && repo.branches.iter().any(|name| name == target)
            })
    }

    fn submit_merge(&mut self, shown: &Snapshot, target: &str, cx: &mut Context<Self>) {
        if !self.can_merge_into(shown, target, cx)
            || self.merge.as_ref().and_then(|form| form.target.as_deref()) != Some(target)
        {
            return;
        }
        let root = shown.root.clone();
        let source = shown.branch.clone();
        let target = target.to_owned();
        self.info = format!("Verificando o merge de {source} em {target}…");
        self.modify(cx, move || repository::merge_into(&root, &source, &target));
        cx.notify();
    }

    pub(super) fn merge_box(&self, repo: &Arc<Snapshot>, cx: &Context<Self>) -> Div {
        let p = palette();
        let expanded = self.merge.is_some();
        let header = Button::new("git-merge-local").small().ghost()
            .icon(if expanded { IconName::ChevronDown } else { IconName::ChevronRight })
            .label("Merge local").accessibility_label("Merge local")
            .h(px(24.)).cursor_pointer()
            .on_click(cx.listener(|v, _, _, cx| {
                v.merge = if v.merge.is_some() { None } else { Some(MergeForm::default()) };
                cx.notify();
            }));
        let section = div().flex_none().flex().flex_col().items_start()
            .px(px(12.)).pb(px(8.)).child(header);
        let Some(form) = &self.merge else { return section };
        let source = repo.current_branch();
        let hint = if source.is_none() {
            Some("Entre em uma branch local para fazer merge.")
        } else if !repo.has_commits() {
            Some("Crie o primeiro commit na branch de origem.")
        } else if !repo.branches.iter().any(|b| b != &repo.branch) {
            Some("Não há outra branch local para receber os commits.")
        } else {
            None
        };
        let label = |text: &'static str| div().flex_none().w(px(48.)).text_size(px(12.))
            .text_color(rgb(p.muted)).child(text);
        let target = form.target.as_deref();
        let unavailable = hint.is_some() || self.busy || self.queue.failed;
        let picker = Button::new("git-merge-target").small().min_w_0().max_w(relative(1.))
            .label(target.unwrap_or("Escolher branch").to_owned()).dropdown_caret(true)
            .accessibility_label(format!("Destino: {}", target.unwrap_or("Escolher branch")))
            .disabled(unavailable);
        let shown = Arc::clone(repo);
        let view = cx.weak_entity();
        let picker = picker.dropdown_menu_with_anchor(Anchor::TopLeft, move |menu, _, _| {
            let mut menu = menu.min_w(px(180.)).max_h(px(280.)).scrollable(true);
            for name in shown.branches.iter().filter(|name| *name != &shown.branch) {
                let (view, shown, target) = (view.clone(), Arc::clone(&shown), name.clone());
                menu = menu.item(menu_entry(name.clone(), "icons/git-branch.svg", Entry::Normal)
                    .on_click(move |_, _, cx| {
                        let _ = view.update(cx, |v, cx| {
                            if v.can_merge_into(&shown, &target, cx) && let Some(form) = &mut v.merge {
                                form.target = Some(target.clone());
                                cx.notify();
                            }
                        });
                    }));
            }
            menu
        });
        let submit = Button::new("git-merge-submit").small().primary()
            .label("Verificar e fazer merge").accessibility_label("Verificar e fazer merge")
            .disabled(unavailable || target.is_none())
            .when_some(target, |button, target| {
                let (shown, target) = (Arc::clone(repo), target.to_owned());
                button.on_click(cx.listener(move |v, _, _, cx| v.submit_merge(&shown, &target, cx)))
            });
        section.child(div().w_full().flex().flex_col().items_start().gap(px(6.))
            .mt(px(4.)).p(px(8.)).rounded(px(8.)).bg(rgb(p.raised))
            .child(div().w_full().flex().items_center().gap(px(6.))
                .child(label("Origem"))
                .child(div().min_w_0().truncate().font_weight(FontWeight::MEDIUM)
                    .child(source.unwrap_or("HEAD desconectado").to_owned())))
            .child(div().w_full().flex().items_center().gap(px(6.))
                .child(label("Destino")).child(picker))
            .child(div().text_size(px(11.)).text_color(rgb(p.muted))
                .child(hint.unwrap_or("Somente commits locais. Sem push ou troca de branch.")))
            .child(submit))
    }
}
