use crate::{Phoenix, installer, modal, theme::palette, updater::{self, Update}};
use gpui::{prelude::*, *};
use gpui_kit::component::scroll::ScrollableElement;
use std::{path::PathBuf, time::{Duration, Instant}};

/// Between two requests to GitHub, so repeated checks never flood the repository.
pub(crate) const CHECK_INTERVAL: Duration = Duration::from_secs(10);

#[derive(Default)]
pub(crate) struct UpdateNotice {
    pending: Option<Pending>,
    checking: bool,
    last_request: Option<Instant>,
    checked: Option<Checked>,
}

/// What the last check found.
pub(crate) enum Checked {
    Current,
    Available(Update),
    Failed(String),
}

impl UpdateNotice {
    pub(crate) fn checking(&self) -> bool {
        self.checking
    }

    pub(crate) fn checked(&self) -> Option<&Checked> {
        self.checked.as_ref()
    }

    /// How long until the next request may go out.
    pub(crate) fn wait(&self) -> Duration {
        self.last_request.map_or(Duration::ZERO, |at| CHECK_INTERVAL.saturating_sub(at.elapsed()))
    }
}

struct Pending {
    release: Update,
    phase: Phase,
}

enum Phase {
    Offered,
    Downloading(u64),
    Ready(PathBuf),
    Launching,
    Failed { reason: SharedString, installer: Option<PathBuf> },
}

impl Phase {
    fn installer(&self) -> Option<&PathBuf> {
        match self {
            Self::Ready(path) | Self::Failed { installer: Some(path), .. } => Some(path),
            _ => None,
        }
    }
}

impl Phoenix {
    /// Ask GitHub for a newer release, at most once per `CHECK_INTERVAL`.
    pub(crate) fn check_for_update(&mut self, cx: &mut Context<Self>) {
        if self.update_notice.checking || !self.update_notice.wait().is_zero() {
            return;
        }
        self.update_notice.checking = true;
        self.update_notice.last_request = Some(Instant::now());
        let task = cx.background_spawn(async { updater::check() });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |app, cx| {
                let notice = &mut app.update_notice;
                notice.checking = false;
                notice.checked = Some(match result {
                    Ok(Some(release)) => {
                        if notice.pending.is_none() {
                            notice.pending = Some(Pending { release: release.clone(), phase: Phase::Offered });
                        }
                        Checked::Available(release)
                    }
                    Ok(None) => Checked::Current,
                    Err(error) => Checked::Failed(format!("{error:#}")),
                });
                cx.notify();
            });
            // Count the wait down in view, then enable the button again.
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let Ok(waiting) = this.update(cx, |app, cx| {
                    cx.notify();
                    !app.update_notice.wait().is_zero()
                }) else { return };
                if !waiting { return; }
            }
        }).detach();
        cx.notify();
    }

    /// Install a release the settings page found, bringing back its notice if dismissed.
    pub(crate) fn install_checked_update(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let notice = &mut self.update_notice;
        if notice.pending.is_none() && let Some(Checked::Available(release)) = &notice.checked {
            notice.pending = Some(Pending { release: release.clone(), phase: Phase::Offered });
        }
        self.accept_update(w, cx);
    }

    fn update_covered(&self, cx: &App) -> bool {
        modal::is_open(cx) || self.creator.is_some() || self.footer_popover.is_some()
    }

    pub(crate) fn render_update_notice(&self, cx: &Context<Self>) -> Option<Div> {
        let pending = self.update_notice.pending.as_ref()?;
        if self.update_covered(cx) { return None; }
        Some(card(&pending.release.version, pending.release.size, &pending.phase,
            cx.listener(|app, _, w, cx| app.accept_update(w, cx)),
            cx.listener(|app, _, _, cx| { app.update_notice.pending = None; cx.notify(); })))
    }

    fn accept_update(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.update_covered(cx) { return; }
        let Some(pending) = &mut self.update_notice.pending else { return };
        if pending.phase.installer().is_some() {
            self.confirm_exit_then(w, cx, |app, _, cx| app.launch_update(cx));
            return;
        }
        if !matches!(pending.phase, Phase::Offered | Phase::Failed { installer: None, .. }) { return; }
        let release = pending.release.clone();
        pending.phase = Phase::Downloading(0);
        cx.notify();

        // Keep at most one pending repaint, independent of asset size or network speed.
        let (tx, rx) = async_channel::bounded(1);
        let task = cx.background_spawn(async move {
            let mut last = Instant::now();
            updater::download(&release, |received| {
                if received == release.size || last.elapsed() >= Duration::from_millis(120) {
                    let _ = tx.try_send(received);
                    last = Instant::now();
                }
            })
        });
        cx.spawn_in(w, async move |this, cx| {
            while let Ok(received) = rx.recv().await {
                let visible = this.update_in(cx, |app, _, cx| {
                    if let Some(Pending { phase: Phase::Downloading(bytes), .. }) = &mut app.update_notice.pending {
                        *bytes = received;
                        cx.notify();
                        true
                    } else {
                        false
                    }
                });
                if !matches!(visible, Ok(true)) { return; }
            }
            let result = task.await;
            // The user may have dismissed the notice or closed the window during the download.
            let _ = this.update_in(cx, |app, w, cx| {
                let Some(pending) = &mut app.update_notice.pending else { return };
                if !matches!(pending.phase, Phase::Downloading(_)) { return; }
                let ready = result.is_ok();
                pending.phase = match result {
                    Ok(path) => Phase::Ready(path),
                    Err(error) => Phase::Failed { reason: error.to_string().into(), installer: None },
                };
                cx.notify();
                if ready { app.accept_update(w, cx); }
            });
        }).detach();
    }

    fn launch_update(&mut self, cx: &mut Context<Self>) {
        let Some(pending) = &mut self.update_notice.pending else { return };
        let Some(path) = pending.phase.installer().cloned() else { return };
        pending.phase = Phase::Launching;
        cx.notify();
        let task = cx.background_spawn(async move { (installer::launch(&path), path) });
        cx.spawn(async move |this, cx| {
            let (result, path) = task.await;
            let _ = this.update(cx, |app, cx| match result {
                Ok(()) => {
                    app.remember_agents(cx);
                    cx.quit();
                }
                Err(error) => {
                    if let Some(pending) = &mut app.update_notice.pending {
                        pending.phase = Phase::Failed { reason: error.to_string().into(), installer: Some(path) };
                        cx.notify();
                    }
                }
            });
        }).detach();
    }
}

fn button(id: &'static str, label: &'static str) -> Stateful<Div> {
    div().id(id).role(Role::Button).aria_label(label).focusable().tab_stop(true)
        .border_1().border_color(transparent_black()).focus_visible(|s| s.border_color(rgb(palette().ring)))
        .cursor_pointer().flex().items_center().justify_center().rounded(px(8.))
}

fn card(version: &str, total: u64, phase: &Phase,
    act: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    dismiss: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Div {
    let p = palette();
    let (title, action) = match phase {
        Phase::Offered => ("Atualização disponível", Some("Baixar e instalar")),
        Phase::Downloading(_) => ("Baixando atualização", None),
        Phase::Ready(_) => ("Atualização pronta", Some("Instalar e fechar")),
        Phase::Launching => ("Abrindo o instalador…", None),
        Phase::Failed { installer: None, .. } => ("Falha no download", Some("Tentar novamente")),
        Phase::Failed { installer: Some(_), .. } => ("Não foi possível abrir o instalador", Some("Tentar instalar novamente")),
    };
    let mut panel = div().id("update-notice").role(Role::Group).aria_label(title).occlude()
        .w_full().max_w(px(360.)).flex().flex_col().gap(px(10.)).p(px(14.))
        .rounded(px(13.)).border_1().border_color(rgb(if p.light { p.line } else { p.graph_line }))
        .bg(rgb(if p.light { p.panel } else { p.selected })).shadow_lg().text_color(rgb(p.text))
        .child(div().flex().items_center().gap(px(8.)).child(div().min_w_0().flex_1()
            .text_size(px(14.)).font_weight(FontWeight::SEMIBOLD).child(title))
            .when(!matches!(phase, Phase::Launching), |row| row.child(
                button("update-dismiss", "Dispensar atualização").size(px(26.)).flex_none()
                    .hover(|s| s.bg(rgb(palette().raised)))
                    .child(svg().path("icons/x.svg").size(px(14.)).text_color(rgb(p.muted))).on_click(dismiss))))
        .child(div().text_size(px(14.)).line_height(px(20.)).child(format!("Phoenix IDE {version}")));
    if let Phase::Downloading(received) = phase {
        let percent = u128::from((*received).min(total)) * 100 / u128::from(total.max(1));
        let status = format!("{percent}% · {received} de {total} bytes");
        panel = panel.child(div().flex().flex_col().gap(px(6.))
            .child(div().h(px(5.)).w_full().rounded_full().overflow_hidden().bg(rgb(if p.light { p.track } else { p.panel }))
                .child(div().h_full().w(relative(percent as f32 / 100.)).bg(rgb(p.accent))))
            .child(div().id("update-progress").role(Role::Status).aria_label(status.clone())
                .text_size(px(12.)).text_color(rgb(p.muted)).child(status)));
    }
    if let Phase::Failed { reason, .. } = phase {
        panel = panel.child(div().id("update-error").max_h(px(84.)).overflow_y_scrollbar()
            .text_size(px(12.)).line_height(px(17.)).text_color(rgb(p.danger_ink)).child(reason.clone()));
    }
    panel = panel.child(div().text_size(px(12.)).line_height(px(18.)).text_color(rgb(p.muted))
        .child("A instalação fecha o Phoenix IDE. Salve seu trabalho antes de continuar."));
    if let Some(label) = action {
        panel = panel.child(button("update-action", label).w_full().h(px(32.))
            .bg(rgb(p.primary)).text_color(rgb(p.button_text())).font_weight(FontWeight::MEDIUM)
            .text_size(px(13.)).hover(|s| s.bg(rgb(palette().primary_hover)))
            .focus_visible(|s| s.border_color(rgb(palette().button_text())))
            .child(label).on_click(act));
    }
    // Only the card occludes input; the strip used for responsive positioning does not.
    div().absolute().left(px(14.)).right(px(14.)).bottom(px(14.)).flex().justify_end().child(panel)
}

#[cfg(all(test, windows))]
mod preview {
    use super::{Phase, button, card};
    use crate::{settings::fonts, theme::{AppearanceTheme, palette}};
    use gpui::{prelude::*, Context, Window, WindowOptions, div, px, rgb};
    use std::path::PathBuf;

    struct Preview(Option<usize>);

    const SCENES: [&str; 5] = ["Oferta", "Progresso", "Pronta", "Falha no download", "Falha ao instalar"];

    impl Render for Preview {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let p = palette();
            let mut scenes = div().flex().gap(px(6.)).p(px(10.));
            for (index, label) in SCENES.into_iter().enumerate() {
                scenes = scenes.child(button(label, label).h(px(30.)).px(px(8.)).bg(rgb(p.raised))
                    .child(label).on_click(cx.listener(move |view, _, _, cx| { view.0 = Some(index); cx.notify(); })));
            }
            let mut frame = div().relative().size_full().bg(rgb(p.frame)).text_color(rgb(p.text)).child(scenes);
            if let Some(scene) = self.0 {
                let phase = match scene {
                    0 => Phase::Offered,
                    1 => Phase::Downloading(4_200_000),
                    2 => Phase::Ready(PathBuf::new()),
                    3 => Phase::Failed { reason: "Conexão interrompida.".into(), installer: None },
                    _ => Phase::Failed { reason: "Acesso negado.".into(), installer: Some(PathBuf::new()) },
                };
                frame = frame.child(card("0.2.0", 10_000_000, &phase,
                    cx.listener(move |v, _, _, cx| { v.0 = match scene { 0 | 3 => Some(1), _ => None }; cx.notify(); }),
                    cx.listener(|v, _, _, cx| { v.0 = None; cx.notify(); })));
            }
            frame
        }
    }

    #[test]
    #[ignore = "interactive GPUI fixture; close the preview window to finish"]
    fn notice_window() {
        gpui_platform::application().with_assets(gpui_kit::assets::AllAssets).run(|cx| {
            gpui_kit::init(cx);
            AppearanceTheme::Graphite.apply(None, None, cx);
            fonts::init(fonts::DEFAULT_FAMILY, cx);
            cx.on_window_closed(|cx, _| { if cx.windows().is_empty() { cx.quit(); } }).detach();
            gpui_kit::open_window(WindowOptions::default(), cx, |window, cx| {
                window.set_window_title("Phoenix IDE — Prévia da atualização");
                cx.new(|_| Preview(Some(0)))
            }).expect("open update notice preview");
            cx.activate(true);
        });
    }
}
