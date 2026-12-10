//! "Gerenciar branches": every branch of the repository, local and remote, with a delete
//! button that can also delete the branch on its remote. The main branch, the open one
//! and branches open in other worktrees are kept.
use super::Review;
use crate::{
    dialog::{self, Tone},
    modal,
    repository::branches::{self, Branch, BranchRef},
    theme::palette,
    workspace::wash,
};
use gpui::{prelude::*, *};
use gpui_kit::component::{
    Disableable, Icon, IconName, Sizable,
    button::{Button, ButtonVariants},
    checkbox::Checkbox,
    input::{Input, InputEvent, InputState},
    scroll::ScrollableElement,
    tooltip::Tooltip,
};
use std::{
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};

enum Listing {
    Loading,
    Ready(Vec<Branch>),
    Failed(String),
}

/// The branch whose deletion awaits confirmation, as it was listed, and whether its
/// remote copy goes too. The deletion refuses if the branch changed since.
struct Pending {
    branch: Branch,
    remote_too: bool,
}

struct BranchManager {
    review: Entity<Review>,
    root: PathBuf,
    listing: Listing,
    filter: Entity<InputState>,
    query: String,
    pending: Option<Pending>,
    /// A deletion is running.
    busy: bool,
    /// The last deletion's outcome, and whether it failed.
    status: Option<(String, bool)>,
    _load: Option<Task<()>>,
    _filter: Subscription,
}

fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

/// How long before `now` the moment `time` was (both Unix seconds), in words.
fn ago(time: i64, now: i64) -> String {
    let s = (now - time).max(0);
    let plural = |n: i64, one: &str, many: &str| format!("há {n} {}", if n == 1 { one } else { many });
    match s {
        0..60 => "agora".into(),
        60..3600 => plural(s / 60, "minuto", "minutos"),
        3600..86_400 => plural(s / 3600, "hora", "horas"),
        86_400..2_592_000 => plural(s / 86_400, "dia", "dias"),
        2_592_000..31_536_000 => plural(s / 2_592_000, "mês", "meses"),
        _ => plural(s / 31_536_000, "ano", "anos"),
    }
}

fn badge(label: impl Into<SharedString>, ink: u32) -> Div {
    div()
        .flex_none()
        .px(px(6.))
        .py(px(1.))
        .rounded(px(4.))
        .bg(wash(ink, 0.14))
        .text_size(px(12.))
        .line_height(px(16.))
        .text_color(rgb(ink))
        .child(label.into())
}

impl BranchManager {
    fn load(&mut self, cx: &mut Context<Self>) {
        let root = self.root.clone();
        let read = cx.background_spawn(async move { branches::list(&root) });
        self._load = Some(cx.spawn(async move |form, cx| {
            let result = read.await;
            let _ = form.update(cx, |form, cx| {
                form.listing = match result {
                    Ok(all) => Listing::Ready(all),
                    Err(e) => Listing::Failed(format!("Não foi possível listar as branches: {e}")),
                };
                cx.notify();
            });
        }));
    }

    fn ask(&mut self, branch: &Branch, cx: &mut Context<Self>) {
        // A branch only on the remote is deleted there. A local one keeps its remote copy
        // unless the user ticks the box, which starts ticked when both copies are merged.
        let remote_too = branch.merged && branch.deletable_remote().is_some_and(|copy| copy.merged);
        self.pending = Some(Pending { branch: branch.clone(), remote_too });
        self.status = None;
        cx.notify();
    }

    fn delete(&mut self, cx: &mut Context<Self>) {
        let Some(pending) = &self.pending else { return };
        let (branch, remote_too) = (pending.branch.clone(), pending.remote_too);
        let root = self.root.clone();
        let (send, receive) = async_channel::bounded(1);
        self.busy = true;
        self.review.update(cx, |v, cx| {
            v.info = format!("Excluindo a branch {}…", branch.name());
            v.modify(cx, move || {
                let result = branches::delete(&root, &branch, remote_too);
                let _ = send.try_send(result.as_ref().map(Clone::clone).map_err(|e| format!("{e:#}")));
                result
            });
        });
        cx.spawn(async move |form, cx| {
            let Ok(result) = receive.recv().await else { return };
            let _ = form.update(cx, |form, cx| {
                form.busy = false;
                form.pending = None;
                form.status = Some(match result {
                    Ok(message) => (message, false),
                    Err(error) => (error, true),
                });
                form.load(cx);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn row(&self, ix: usize, branch: &Branch, cx: &Context<Self>) -> AnyElement {
        let p = palette();
        let name = branch.name();
        let pending = self.pending.as_ref().filter(|pending| pending.branch.id == branch.id);
        let local = matches!(branch.id, BranchRef::Local(_));
        let glyph = if local { "icons/git-branch.svg" } else { "icons/cloud.svg" };
        let mut badges = div().flex().items_center().gap(px(4.)).min_w_0();
        if branch.default {
            badges = badges.child(badge("principal", p.accent));
        }
        if branch.current {
            badges = badges.child(badge("aberta", p.git_added));
        }
        if branch.worktree.is_some() {
            badges = badges.child(badge("worktree", p.muted));
        }
        if let (true, Some(copy)) = (local, &branch.remote) {
            badges = badges.child(badge(copy.branch.short(), p.muted));
        }
        if !local {
            badges = badges.child(badge("só no remoto", p.muted));
        }
        if !branch.merged && !branch.default {
            badges = badges.child(badge("não mesclada", p.warning));
        }
        let action = match branch.protected() {
            Some(reason) => div()
                .id(("branch-locked", ix))
                .size(px(26.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .child(svg().path("icons/lock.svg").size(px(13.)).text_color(rgb(p.faint)))
                .tooltip(move |w, cx| Tooltip::new(reason).build(w, cx))
                .into_any_element(),
            None => Button::new(("branch-delete", ix))
                .ghost()
                .xsmall()
                .icon(Icon::empty().path("icons/trash.svg"))
                .accessibility_label(format!("Excluir a branch {name}"))
                .tooltip("Excluir branch")
                .disabled(self.busy)
                .when(!self.busy, |b| b.cursor_pointer())
                .on_click({
                    let branch = branch.clone();
                    cx.listener(move |form, _, _, cx| form.ask(&branch, cx))
                })
                .into_any_element(),
        };
        let row = div()
            .flex()
            .items_center()
            .gap(px(10.))
            .px(px(10.))
            .py(px(7.))
            .child(svg().path(glyph).size(px(14.)).flex_none().text_color(rgb(if branch.current { p.git_added } else { p.muted })))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .min_w_0()
                            .child(div().flex_shrink(1.).min_w_0().truncate().font_weight(FontWeight::MEDIUM).child(name.clone()))
                            .child(badges),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(px(4.))
                            .min_w_0()
                            .text_size(px(13.))
                            .text_color(rgb(p.faint))
                            .child(div().flex_shrink(1.).min_w_0().truncate().child(branch.subject.clone()))
                            .child(div().flex_none().child(format!("· {}", ago(branch.time, now())))),
                    ),
            )
            .child(action);
        let Some(pending) = pending else {
            return div().rounded(px(8.)).hover(|d| d.bg(rgb(palette().raised))).child(row).into_any_element();
        };
        let mut warnings = Vec::new();
        if !branch.merged {
            warnings.push("Ela tem commits que não estão na branch principal; eles ficarão sem branch.".to_owned());
        }
        let copy = branch.deletable_remote().filter(|_| local);
        if let Some(copy) = copy.filter(|copy| !copy.merged) {
            warnings.push(format!("A cópia em {} tem commits que não estão na branch principal.", copy.branch.short()));
        }
        if let Some(worktree) = &branch.worktree {
            warnings.push(format!("Aberta em {worktree}."));
        }
        let remote_choice = copy.map(|copy| {
            Checkbox::new(("branch-remote-too", ix))
                .label(format!("Excluir também no remoto ({})", copy.branch.short()))
                .checked(pending.remote_too)
                .disabled(self.busy)
                .on_click(cx.listener(|form, checked: &bool, _, cx| {
                    if let Some(pending) = &mut form.pending {
                        pending.remote_too = *checked;
                    }
                    cx.notify();
                }))
        });
        let question = match &branch.id {
            BranchRef::Remote(remote) => format!("Excluir {} no remoto? Ela some do GitHub para todos.", remote.short()),
            BranchRef::Local(_) => format!("Excluir a branch local {name}?"),
        };
        div()
            .rounded(px(8.))
            .border_1()
            .border_color(rgb(p.danger_ink))
            .bg(wash(p.danger_ink, 0.06))
            .child(row)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .px(px(12.))
                    .pb(px(10.))
                    .child(div().text_size(px(13.)).child(question))
                    .children(warnings.into_iter().map(|w| dialog::hint(w)))
                    .children(remote_choice)
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap(px(8.))
                            .child(
                                Button::new("branch-delete-cancel")
                                    .ghost()
                                    .small()
                                    .label("Cancelar")
                                    .disabled(self.busy)
                                    .cursor_pointer()
                                    .on_click(cx.listener(|form, _, _, cx| {
                                        form.pending = None;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("branch-delete-confirm")
                                    .danger()
                                    .small()
                                    .label(if self.busy { "Excluindo…" } else { "Excluir" })
                                    .disabled(self.busy)
                                    .when(!self.busy, |b| b.cursor_pointer())
                                    .on_click(cx.listener(|form, _, _, cx| form.delete(cx))),
                            ),
                    ),
            )
            .into_any_element()
    }
}

impl Render for BranchManager {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette();
        let note = |text: String| dialog::hint(text).py(px(8.)).px(px(10.));
        let list = match &self.listing {
            Listing::Loading => note("Lendo branches…".into()).into_any_element(),
            Listing::Failed(error) => dialog::error(error.clone()).into_any_element(),
            Listing::Ready(all) => {
                let query = self.query.to_lowercase();
                let shown: Vec<(usize, &Branch)> =
                    all.iter().enumerate().filter(|(_, b)| b.name().to_lowercase().contains(&query)).collect();
                if shown.is_empty() {
                    note("Nenhuma branch encontrada.".into()).into_any_element()
                } else {
                    div()
                        .id("branch-list")
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .max_h(px(380.))
                        .overflow_y_scrollbar()
                        .children(shown.into_iter().map(|(ix, branch)| self.row(ix, branch, cx)))
                        .into_any_element()
                }
            }
        };
        let count = match &self.listing {
            Listing::Ready(all) if all.len() == 1 => "1 branch".to_owned(),
            Listing::Ready(all) => format!("{} branches", all.len()),
            Listing::Loading | Listing::Failed(_) => String::new(),
        };
        div()
            .flex()
            .flex_col()
            .child(dialog::header(
                "icons/git-branch.svg",
                Tone::Accent,
                "Gerenciar branches",
                "Exclua branches sem uso, aqui e no remoto. A principal fica protegida.",
                Some(Box::new(|_, w, cx| modal::cancel(w, cx))),
            ))
            .child(
                dialog::body()
                    .child(dialog::well(
                        Input::new(&self.filter)
                            .prefix(Icon::new(IconName::Search).size(px(14.)).text_color(rgb(p.muted)))
                            .cleanable(true)
                            .aria_label("Filtrar branches"),
                    ))
                    .when_some(self.status.as_ref(), |body, (message, failed)| {
                        body.child(if *failed {
                            dialog::error(message.clone()).into_any_element()
                        } else {
                            dialog::hint(message.clone()).text_color(rgb(p.git_added)).into_any_element()
                        })
                    })
                    .child(list),
            )
            .child(
                dialog::footer()
                    .child(div().flex_1().text_size(px(12.)).text_color(rgb(p.faint)).child(count))
                    .child(
                        Button::new("branches-close")
                            .ghost()
                            .label("Fechar")
                            .cursor_pointer()
                            .on_click(|_, w, cx| modal::cancel(w, cx)),
                    ),
            )
    }
}

impl Review {
    pub(super) fn can_manage_branches(&self, cx: &App) -> bool {
        self.repo.is_some() && !modal::is_open(cx)
    }

    pub(super) fn open_branch_manager(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_manage_branches(cx) {
            return;
        }
        let Some(root) = self.repo.as_ref().map(|r| r.root.clone()) else { return };
        let review = cx.entity();
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder("Filtrar branches"));
        let focus = filter.focus_handle(cx);
        let view = cx.new(|cx| {
            let subscription = cx.subscribe(&filter, |form: &mut BranchManager, field, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    form.query = field.read(cx).value().trim().to_owned();
                    cx.notify();
                }
            });
            let mut form = BranchManager {
                review,
                root,
                listing: Listing::Loading,
                filter,
                query: String::new(),
                pending: None,
                busy: false,
                status: None,
                _load: None,
                _filter: subscription,
            };
            form.load(cx);
            form
        });
        modal::form("Gerenciar branches", px(600.), view.into(), &focus, &self.more_focus, window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::ago;

    #[test]
    fn ages_read_in_portuguese_with_singular_and_plural() {
        let now = 1_700_000_000;
        assert_eq!(ago(now, now), "agora");
        assert_eq!(ago(now - 60, now), "há 1 minuto");
        assert_eq!(ago(now - 3 * 86_400, now), "há 3 dias");
        assert_eq!(ago(now - 400 * 86_400, now), "há 1 ano");
    }
}
