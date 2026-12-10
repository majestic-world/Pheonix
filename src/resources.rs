//! The footer popovers: the resource monitor samples only while its popover is open.
use crate::{Phoenix, theme::*, usage::{Sampler, Snapshot, TerminalRoot}};
use gpui::{prelude::*, *};
use std::{collections::HashSet, path::PathBuf, time::Duration};

/// The panel a footer button opens over the window.
pub(crate) enum FooterPanel {
    Resources(Entity<ResourceManager>),
    /// Subscription limits; drawn from the app's own state.
    Limits,
}

pub(crate) struct FooterPopover {
    pub(crate) panel: FooterPanel,
    focus: FocusHandle,
    previous: Option<FocusHandle>,
    /// Repaints while open, for panels that count time down.
    _ticker: Option<Task<()>>,
}

pub(crate) struct ResourceManager {
    owner: WeakEntity<Phoenix>,
    sampler: Sampler,
    pub(super) snapshot: Option<Snapshot>,
    pub(super) error: Option<String>,
    pub(super) loading: bool,
    pub(super) collapsed: HashSet<PathBuf>,
    _ticker: Task<()>,
}

impl ResourceManager {
    fn new(owner: WeakEntity<Phoenix>, cx: &mut Context<Self>) -> Self {
        let ticker = cx.spawn(async move |this, cx| {
            while this.update(cx, |view, cx| view.refresh(cx)).is_ok() {
                cx.background_executor().timer(Duration::from_secs(2)).await;
            }
        });
        Self {
            owner,
            sampler: Sampler::default(),
            snapshot: None,
            error: None,
            loading: false,
            collapsed: HashSet::new(),
            _ticker: ticker,
        }
    }

    pub(super) fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.loading { return; }
        let Some(owner) = self.owner.upgrade() else { return };
        let app = owner.read(cx);
        // All project tabs use the same WebView2 user data folder and browser process.
        let observed = crate::usage::system_timestamp();
        let browser = app.tab_groups().flat_map(|(_, tabs)| tabs).find_map(|tab| match &tab.content {
            crate::tabs::Content::Browser(tab) => tab.0.as_ref().ok()?.process_id(),
            _ => None,
        }).map(|pid| (pid, observed));
        let roots = app.session_jobs(cx).map(|(folder, id, tool, job, live)| {
            (TerminalRoot { id, folder: folder.to_owned(), tool }, job.clone(), live)
        }).collect();
        self.loading = true;
        let mut sampler = std::mem::take(&mut self.sampler);
        let task = cx.background_spawn(async move {
            let result = sampler.sample(roots, browser);
            (sampler, result)
        });
        cx.spawn(async move |this, cx| {
            let (sampler, result) = task.await;
            let _ = this.update(cx, |view, cx| {
                view.sampler = sampler;
                view.loading = false;
                match result {
                    Ok(snapshot) => { view.snapshot = Some(snapshot); view.error = None; }
                    Err(error) => { view.error = Some(error.to_string()); }
                }
                cx.notify();
            });
        }).detach();
        cx.notify();
    }

    pub(super) fn close(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let _ = self.owner.update(cx, |app, cx| app.close_footer_popover(w, cx));
    }
}

impl Phoenix {
    pub(crate) fn open_resources(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let owner = cx.weak_entity();
        let view = cx.new(|cx| ResourceManager::new(owner, cx));
        self.open_footer_popover(FooterPanel::Resources(view), None, w, cx);
    }

    pub(crate) fn open_footer_popover(
        &mut self, panel: FooterPanel, ticker: Option<Task<()>>, w: &mut Window, cx: &mut Context<Self>,
    ) {
        let focus = cx.focus_handle();
        let previous = w.focused(cx);
        w.focus(&focus, cx);
        self.footer_popover = Some(FooterPopover { panel, focus, previous, _ticker: ticker });
        cx.notify();
    }

    pub(crate) fn close_footer_popover(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if let Some(popover) = self.footer_popover.take() {
            w.focus(popover.previous.as_ref().unwrap_or(&self.workspace_focus), cx);
            cx.notify();
        }
    }

    pub(crate) fn footer_overlay(&self, w: &Window, cx: &Context<Self>) -> Option<Stateful<Div>> {
        let popover = self.footer_popover.as_ref()?;
        let (label, content) = match &popover.panel {
            FooterPanel::Resources(view) => ("Gerenciador de recursos", view.clone().into_any_element()),
            FooterPanel::Limits => ("Limites de uso", self.limits_panel(w, cx).into_any_element()),
        };
        let outside = div().id("resources-outside").absolute().inset_0()
            .on_click(cx.listener(|app, _, w, cx| app.close_footer_popover(w, cx)));
        let dialog = div().id("resources-dialog").role(Role::Dialog)
            .aria_label(label).track_focus(&popover.focus)
            .on_key_down(cx.listener(|app, e: &KeyDownEvent, w, cx| {
                if e.keystroke.key == "escape" {
                    app.close_footer_popover(w, cx);
                    cx.stop_propagation();
                }
            }))
            .relative().occlude().w_full().max_w(px(536.)).min_h_0()
            .rounded(px(16.)).overflow_hidden().border_1().border_color(rgb(palette().selected))
            .bg(rgb(palette().panel)).shadow_lg().child(content);
        Some(div().id("resources-scrim").absolute().inset_0().occlude().flex()
            .items_center().justify_center().p_3().bg(rgba(palette().scrim))
            .child(outside).child(dialog))
    }
}
