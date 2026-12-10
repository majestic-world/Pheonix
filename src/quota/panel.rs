//! The footer's limits button, its panel and the glue that runs the scheduled queries.
use super::{Provider, Query, State, Window as QuotaWindow, age, claude, clock, codex, local_time, renewal, span};
use crate::{Phoenix, TOOLS, chrome::agent_logo, resources::FooterPanel, theme::*};
use gpui::{prelude::*, *};
use gpui_kit::component::{scroll::ScrollableElement, tooltip::Tooltip};
use std::{
    ffi::OsString,
    time::{Duration, Instant, SystemTime},
};

/// How often the schedule is looked at; queries themselves are far apart.
const TICK: Duration = Duration::from_secs(30);

impl Provider {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Claude => "Claude",
            Self::Codex => "Codex",
        }
    }

    /// The CLI identifier in `TOOLS`.
    fn command(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
        }
    }

    fn tool(self) -> usize {
        TOOLS.iter().position(|&(_, command)| command == self.command()).expect("agent listed in TOOLS")
    }
}

/// The context meter's thresholds, on the reported share before rounding: near the cap
/// from 80%, critical from 95%.
fn tone(used: f32) -> u32 {
    if used >= 95. {
        palette().git_deleted
    } else if used >= 80. {
        palette().git_modified
    } else {
        palette().accent
    }
}

fn glyph(path: &'static str, tint: u32, side: f32) -> Svg {
    svg().path(path).size(px(side)).flex_none().text_color(rgb(tint))
}

/// "45 s", "4 min": how long the refresh button stays blocked.
fn wait_text(wait: Duration) -> String {
    match wait.as_secs() {
        0..60 => format!("{} s", wait.as_secs().max(1)),
        secs => span(secs.div_ceil(60)),
    }
}

impl Phoenix {
    /// Look at the schedule now and every `TICK`, for as long as the window lives.
    pub(crate) fn start_limits(&self, w: &mut Window, cx: &mut Context<Self>) {
        cx.spawn_in(w, async move |this, cx| {
            while this.update_in(cx, |v, w, cx| {
                let due = v.quotas.due(Instant::now(), w.is_window_active());
                v.query_limits(due, cx);
            }).is_ok() {
                cx.background_executor().timer(TICK).await;
            }
        }).detach();
    }

    /// Turn a provider's limits on or off in Preferences.
    pub(crate) fn set_limits(&mut self, provider: Provider, on: bool, cx: &mut Context<Self>) {
        match provider {
            Provider::Claude => self.prefs.claude_limits = on,
            Provider::Codex => self.prefs.codex_limits = on,
        }
        self.persist();
        self.quotas.set_enabled(provider, on);
        if on {
            // Measure at once rather than at the next tick.
            let due = self.quotas.due(Instant::now(), true);
            self.query_limits(due, cx);
        }
        cx.notify();
    }

    /// The window came back to the front.
    pub(crate) fn limits_activated(&mut self, cx: &mut Context<Self>) {
        let due = self.quotas.activated(Instant::now());
        self.query_limits(due, cx);
    }

    fn refresh_limits(&mut self, cx: &mut Context<Self>) {
        let due = self.quotas.refresh(Instant::now());
        self.query_limits(due, cx);
    }

    fn query_limits(&mut self, queries: Vec<Query>, cx: &mut Context<Self>) {
        if queries.is_empty() {
            return;
        }
        for query in queries {
            let task = match query.provider {
                Provider::Claude => cx.background_spawn(async { claude::query() }),
                Provider::Codex => {
                    // The same CLI the chat starts.
                    let program: OsString = self.prefs.programs[Provider::Codex.tool()].clone()
                        .map_or_else(|| Provider::Codex.command().into(), Into::into);
                    cx.background_spawn(async move { codex::query(&program) })
                }
            };
            cx.spawn(async move |this, cx| {
                let outcome = task.await;
                let _ = this.update(cx, |v, cx| {
                    v.quotas.complete(query, outcome, Instant::now());
                    cx.notify();
                });
            }).detach();
        }
        cx.notify();
    }

    fn open_limits(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        // Renewal times and the refresh countdown move while the panel is open.
        let ticker = cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(Duration::from_secs(1)).await;
            if this.update(cx, |_, cx| cx.notify()).is_err() {
                break;
            }
        });
        self.open_footer_popover(FooterPanel::Limits, Some(ticker), w, cx);
    }

    /// The footer button: the tightest window of each enabled provider.
    pub(crate) fn limits_button(&self, cx: &Context<Self>) -> Option<Stateful<Div>> {
        let enabled: Vec<_> = Provider::ALL.into_iter()
            .filter(|&p| *self.quotas.state(p) != State::Disabled).collect();
        if enabled.is_empty() {
            return None;
        }
        let mut summary = Vec::new();
        let chips = enabled.into_iter().map(|provider| {
            let tightest = match self.quotas.state(provider) {
                State::Ready { reading, .. } => reading.tightest(),
                _ => None,
            };
            let shown = tightest.map(|w| format!("{}%", w.percent()));
            summary.push(format!("{} {}", provider.name(), shown.as_deref().unwrap_or("sem dados")));
            div().flex().items_center().gap(px(4.))
                .child(div().text_color(rgb(palette().muted)).child(provider.name()))
                .child(match (tightest, shown) {
                    (Some(window), Some(shown)) => div().text_color(rgb(tone(window.used))).child(shown),
                    _ => div().text_color(rgb(palette().faint)).child("—"),
                })
        }).collect::<Vec<_>>();
        Some(div().id("limits").role(Role::Button).aria_label(format!("Limites de uso: {}", summary.join(", ")))
            .tab_index(0).cursor_pointer().flex_none().flex().items_center()
            .gap(px(8.)).h(px(25.)).px(px(6.)).rounded(px(6.))
            .text_color(rgb(palette().text)).font_weight(FontWeight::MEDIUM)
            .hover(|d| d.bg(rgb(palette().selected))).focus_visible(|d| d.bg(rgb(palette().focus)))
            .on_click(cx.listener(|v, _, w, cx| v.open_limits(w, cx)))
            .child(glyph("icons/gauge.svg", palette().muted, 14.)).child("Limites")
            .children(chips))
    }

    pub(crate) fn limits_panel(&self, w: &Window, cx: &Context<Self>) -> Div {
        let p = palette();
        let now = Instant::now();
        let rows = self.quotas.rows();
        let fetching = rows.iter().any(|&provider| self.quotas.fetching(provider));
        let wait = rows.iter().map(|&provider| self.quotas.manual_wait(provider, now)).min().unwrap_or_default();
        let (label, idle): (SharedString, bool) = if fetching {
            ("Atualizando…".into(), false)
        } else if !wait.is_zero() {
            (format!("Aguarde {}", wait_text(wait)).into(), false)
        } else {
            ("Atualizar".into(), true)
        };
        let refresh = div().id("limits-refresh").role(Role::Button).aria_label(label.clone())
            .tab_index(0).flex_none().flex().items_center().gap(px(6.)).h(px(28.)).px(px(8.))
            .rounded(px(7.)).border_1().border_color(rgb(p.selected)).text_color(rgb(p.muted))
            .focus_visible(|s| s.bg(rgb(palette().focus)))
            .child(glyph("icons/refresh-cw.svg", p.muted, 13.)).child(label)
            .when(idle, |b| b.cursor_pointer()
                .hover(|s| s.bg(rgb(palette().selected)).text_color(rgb(palette().text)))
                .on_click(cx.listener(|v, _, _, cx| v.refresh_limits(cx))))
            .when(!idle, |b| b.opacity(0.6));
        let close = div().id("limits-close").role(Role::Button).aria_label("Fechar").tab_index(0)
            .flex_none().flex().items_center().justify_center().size(px(28.)).rounded(px(7.)).cursor_pointer()
            .hover(|s| s.bg(rgb(palette().selected))).focus_visible(|s| s.bg(rgb(palette().focus)))
            .child(glyph("icons/x.svg", p.muted, 15.))
            .on_click(cx.listener(|v, _, w, cx| v.close_footer_popover(w, cx)));
        let header = div().flex_none().flex().items_center().px(px(18.)).py(px(13.)).gap(px(8.))
            .border_b_1().border_color(rgb(p.line))
            .child(div().size(px(30.)).rounded(px(8.)).bg(rgb(p.accent_soft))
                .flex().items_center().justify_center().child(glyph("icons/gauge.svg", p.accent, 17.)))
            .child(div().flex_1().min_w_0().truncate().text_size(px(16.)).font_weight(FontWeight::SEMIBOLD)
                .child("Limites de uso"))
            .child(refresh).child(close);
        let scale = w.scale_factor();
        let list = div().id("limits-list").min_h_0().overflow_y_scrollbar().flex().flex_col()
            .children(rows.iter().enumerate().map(|(i, &provider)| self.limits_row(i, provider, scale, now)));
        let max_height = (w.viewport_size().height - px(72.)).min(px(574.));
        div().w_full().max_h(max_height).flex().flex_col().overflow_hidden()
            .bg(rgb(p.panel)).text_color(rgb(p.text)).text_size(px(12.))
            .child(header).child(list)
            .child(div().flex_none().border_t_1().border_color(rgb(p.line)).px(px(20.)).py(px(9.))
                .text_color(rgb(p.muted))
                .child("Números informados pelos provedores; podem divergir do site."))
    }

    fn limits_row(&self, index: usize, provider: Provider, scale: f32, now: Instant) -> Div {
        let p = palette();
        let state = self.quotas.state(provider);
        let (plan, updated) = match state {
            State::Ready { reading, at } => (reading.plan.clone(), Some(age(now.saturating_duration_since(*at)))),
            _ => (None, None),
        };
        let status = if self.quotas.fetching(provider) { Some("Atualizando…".to_owned()) } else { updated };
        let title = div().flex().items_center().gap(px(9.))
            .child(div().size(px(28.)).flex_none().flex().items_center().justify_center()
                .rounded(px(7.)).bg(rgb(p.raised)).child(agent_logo(TOOLS[provider.tool()].0, 16., scale)))
            .child(div().text_size(px(14.)).font_weight(FontWeight::SEMIBOLD).child(provider.name()))
            .when_some(plan, |d, plan| d.child(div().px(px(6.)).rounded(px(5.)).bg(rgb(p.accent_soft))
                .text_size(px(11.)).text_color(rgb(p.accent)).child(plan)))
            .child(div().flex_1())
            .when_some(status, |d, status| d.child(div().text_size(px(11.)).text_color(rgb(p.muted)).child(status)));
        let note = |text: String, tint: u32| div().text_color(rgb(tint)).child(text);
        let body = match state {
            State::Disabled => div(),
            State::Pending => note("Carregando…".into(), p.muted),
            State::Ready { reading, .. } if reading.windows.is_empty() => {
                note("O provedor não informou janelas de limite.".into(), p.muted)
            }
            State::Ready { reading, .. } => div().flex().flex_col().gap(px(8.)).children(
                reading.windows.iter().enumerate().map(|(j, window)| window_row(provider, j, window))),
            State::SignedOut(hint) => note(match hint {
                Some(hint) => format!("Não conectado. {hint}"),
                None => "Não conectado.".into(),
            }, p.warning),
            State::Unavailable(reason) => note(format!("Indisponível: {reason}"), p.muted),
            State::Failed { message } => {
                // A wait the provider asked for; the scheduled queries resume after it.
                let retry = self.quotas.retry_wait(provider, now)
                    .map_or(String::new(), |wait| format!(" A pausa pedida pelo provedor termina em {}.", wait_text(wait)));
                note(format!("Erro: {message}{retry}"), p.git_deleted)
            }
        };
        div().flex().flex_col().gap(px(10.)).px(px(20.)).py(px(14.))
            .when(index > 0, |d| d.border_t_1().border_color(rgb(p.line)))
            .child(title).child(body)
    }
}

fn window_row(provider: Provider, index: usize, window: &QuotaWindow) -> Stateful<Div> {
    let p = palette();
    let percent = window.percent();
    let label = window.kind.label();
    let renews = window.resets_at.map(|at| renewal(at, SystemTime::now()));
    let exact = window.resets_at.and_then(local_time).map(|at| format!("Renova em {}", clock(at)));
    let description = format!("{label}: {percent}% usado{}", renews.as_ref().map_or(String::new(), |r| format!(", {r}")));
    div().id(SharedString::from(format!("limit-{}-{index}", provider.name()))).role(Role::Group).aria_label(description)
        .flex().items_center().gap(px(10.))
        .child(div().w(px(104.)).flex_none().truncate().text_color(rgb(p.muted)).child(label))
        .child(div().flex_1().min_w(px(60.)).h(px(7.)).rounded(px(4.)).bg(rgb(p.line)).overflow_hidden()
            .child(div().h_full().w(relative(f32::from(percent) / 100.)).bg(rgb(tone(window.used)))))
        .child(div().w(px(38.)).flex_none().text_right().font_weight(FontWeight::MEDIUM)
            .text_color(rgb(tone(window.used))).child(format!("{percent}%")))
        .child(div().w(px(150.)).flex_none().truncate().text_color(rgb(p.muted))
            .child(renews.unwrap_or_default()))
        .when_some(exact, |d, exact| d.tooltip(move |w, cx| Tooltip::new(exact.clone()).build(w, cx)))
}
