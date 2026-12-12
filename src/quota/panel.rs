//! The footer's limits button, its panel and the glue that runs the scheduled queries.
use super::{Provider, Query, Quotas, Reading, State, TimedLabel, Window as QuotaWindow, age, claude, clock, codex, local_time, renewal, wait_label};
use crate::{Phoenix, TOOLS, chrome::agent_logo, resources::FooterPanel, theme::*};
use gpui::{prelude::*, *};
use gpui_kit::component::{scroll::ScrollableElement, tooltip::Tooltip};
use std::{
    ffi::OsString,
    path::Path,
    sync::atomic::Ordering,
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

    fn uses_project_login(self) -> bool {
        let variables: &[&str] = match self {
            Self::Claude => &["CLAUDE_CONFIG_DIR", "PI_CODING_AGENT_DIR"],
            Self::Codex => &["CODEX_HOME"],
        };
        variables.iter().filter_map(std::env::var_os)
            .any(|value| !value.is_empty() && Path::new(&value).is_relative())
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

// Wake up the panel only at the next visible change. Individual labels can count in
// seconds, minutes or hours; a past renewal needs no timer at all.
struct PanelClock {
    now: Instant,
    wall: SystemTime,
    next: Option<Duration>,
}

impl PanelClock {
    fn new() -> Self {
        Self { now: Instant::now(), wall: SystemTime::now(), next: None }
    }

    fn show(&mut self, label: TimedLabel) -> String {
        if let Some(delay) = label.changes_in {
            self.next = Some(self.next.map_or(delay, |next| next.min(delay)));
        }
        label.text
    }

    fn age(&mut self, at: Instant) -> String {
        self.show(age(self.now.saturating_duration_since(at)))
    }

    fn renewal(&mut self, at: SystemTime) -> String {
        self.show(renewal(at, self.wall))
    }

    fn wait(&mut self, left: Duration) -> String {
        self.show(wait_label(left))
    }
}

pub(crate) struct LimitsPanel {
    owner: WeakEntity<Phoenix>,
    _ticker: Option<Task<()>>,
}

impl Render for LimitsPanel {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut clock = PanelClock::new();
        let panel = self.owner.upgrade().map_or_else(div, |owner| {
            self.panel(&owner.read(cx).quotas, w, cx, &mut clock)
        });
        self._ticker = clock.next.map(|delay| cx.spawn(async move |this, cx| {
            cx.background_executor().timer(delay).await;
            let _ = this.update(cx, |_, cx| cx.notify());
        }));
        panel
    }
}

impl Phoenix {
    /// Look at the schedule now and every `TICK`, for as long as the window lives.
    pub(crate) fn start_limits(&self, w: &mut Window, cx: &mut Context<Self>) {
        cx.spawn_in(w, async move |this, cx| {
            while this.update_in(cx, |v, w, cx| {
                let due = v.quotas.due(Instant::now(), w.is_window_active());
                if v.query_limits(due, cx) {
                    v.notify_limits_panel(cx);
                }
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
        self.quotas.set_enabled(provider, on);
        self.persist();
        if on {
            // Measure at once rather than at the next tick.
            let due = self.quotas.due(Instant::now(), true);
            self.query_limits(due, cx);
        }
        self.notify_limits_panel(cx);
        cx.notify();
    }

    /// The window came back to the front.
    pub(crate) fn limits_activated(&mut self, cx: &mut Context<Self>) {
        let due = self.quotas.activated(Instant::now());
        if self.query_limits(due, cx) {
            self.notify_limits_panel(cx);
        }
    }

    fn refresh_limits(&mut self, cx: &mut Context<Self>) -> bool {
        let due = self.quotas.refresh(Instant::now());
        self.query_limits(due, cx)
    }

    /// A project-relative config may switch accounts with the active directory.
    pub(crate) fn limits_workspace_changed(&mut self, w: &Window, cx: &mut Context<Self>) {
        let mut changed = false;
        for provider in Provider::ALL {
            if provider.uses_project_login() {
                self.quotas.invalidate_login(provider);
                changed = true;
            }
        }
        if changed {
            let due = self.quotas.due(Instant::now(), w.is_window_active());
            self.query_limits(due, cx);
            self.notify_limits_panel(cx);
        }
    }

    pub(crate) fn limits_live(&mut self, provider: Provider, reading: &Reading, cwd: &Path, cx: &mut Context<Self>) {
        if *self.quotas.state(provider) == State::Disabled
            || (cwd != self.directory && provider.uses_project_login())
        {
            return;
        }
        self.quotas.live(provider, reading.clone(), Instant::now());
        self.notify_limits_panel(cx);
        cx.notify();
    }

    fn notify_limits_panel(&self, cx: &mut Context<Self>) {
        if let Some(popover) = &self.footer_popover
            && let FooterPanel::Limits(view) = &popover.panel
        {
            view.update(cx, |_, cx| cx.notify());
        }
    }

    fn query_limits(&mut self, queries: Vec<Query>, cx: &mut Context<Self>) -> bool {
        if queries.is_empty() {
            return false;
        }
        for query in queries {
            let cwd = self.directory.clone();
            let task = match query.provider {
                Provider::Claude => cx.background_spawn(async move {
                    let outcome = claude::query(&cwd, &query.cancelled);
                    (query, outcome)
                }),
                Provider::Codex => {
                    // The same CLI the chat starts.
                    let program: OsString = self.prefs.programs[Provider::Codex.tool()].clone()
                        .map_or_else(|| Provider::Codex.command().into(), Into::into);
                    cx.background_spawn(async move {
                        let outcome = codex::query(&program, &cwd, &query.cancelled);
                        (query, outcome)
                    })
                }
            };
            cx.spawn(async move |this, cx| {
                let (query, outcome) = task.await;
                let _ = this.update(cx, |v, cx| {
                    let cancelled = query.cancelled.load(Ordering::Relaxed);
                    v.quotas.complete(query, outcome, Instant::now());
                    v.notify_limits_panel(cx);
                    if !cancelled {
                        cx.notify();
                    }
                });
            }).detach();
        }
        true
    }

    fn open_limits(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let owner = cx.weak_entity();
        let view = cx.new(|_| LimitsPanel { owner, _ticker: None });
        self.open_footer_popover(FooterPanel::Limits(view), w, cx);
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
            let shown = match self.quotas.state(provider) {
                State::Ready { reading, .. } => match reading.footer_credits() {
                    Some(credits) => Some((credits.label(), palette().accent)),
                    None => reading.tightest().map(|w| (format!("{}%", w.percent()), tone(w.used))),
                },
                _ => None,
            };
            let (text, color) = match shown {
                Some((text, color)) => {
                    summary.push(format!("{} {text}", provider.name()));
                    (text, color)
                }
                None => {
                    summary.push(format!("{} sem dados", provider.name()));
                    ("—".into(), palette().faint)
                }
            };
            div().flex().items_center().gap(px(4.))
                .child(div().text_color(rgb(palette().muted)).child(provider.name()))
                .child(div().text_color(rgb(color)).child(text))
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
}

impl LimitsPanel {
    fn panel(&self, quotas: &Quotas, w: &Window, cx: &Context<Self>, clock: &mut PanelClock) -> Div {
        let p = palette();
        let rows = quotas.rows();
        let fetching = rows.iter().any(|&provider| quotas.fetching(provider));
        let (label, idle): (SharedString, bool) = if fetching {
            ("Atualizando…".into(), false)
        } else if let Some(wait) = rows.iter().map(|&provider| quotas.manual_wait(provider, clock.now))
            .min().filter(|wait| !wait.is_zero())
        {
            (format!("Aguarde {}", clock.wait(wait)).into(), false)
        } else {
            ("Atualizar".into(), !rows.is_empty())
        };
        let refresh = div().id("limits-refresh").role(Role::Button).aria_label(label.clone())
            .tab_index(0).flex_none().flex().items_center().gap(px(6.)).h(px(28.)).px(px(8.))
            .rounded(px(7.)).border_1().border_color(rgb(p.selected)).text_color(rgb(p.muted))
            .focus_visible(|s| s.bg(rgb(palette().focus)))
            .child(glyph("icons/refresh-cw.svg", p.muted, 13.)).child(label)
            .when(idle, |b| b.cursor_pointer()
                .hover(|s| s.bg(rgb(palette().selected)).text_color(rgb(palette().text)))
                .on_click(cx.listener(|v, _, _, cx| {
                    if v.owner.update(cx, |app, cx| app.refresh_limits(cx)).unwrap_or_default() {
                        cx.notify();
                    }
                })))
            .when(!idle, |b| b.opacity(0.6));
        let close = div().id("limits-close").role(Role::Button).aria_label("Fechar").tab_index(0)
            .flex_none().flex().items_center().justify_center().size(px(28.)).rounded(px(7.)).cursor_pointer()
            .hover(|s| s.bg(rgb(palette().selected))).focus_visible(|s| s.bg(rgb(palette().focus)))
            .child(glyph("icons/x.svg", p.muted, 15.))
            .on_click(cx.listener(|v, _, w, cx| {
                let _ = v.owner.update(cx, |app, cx| app.close_footer_popover(w, cx));
            }));
        let header = div().flex_none().flex().items_center().px(px(18.)).py(px(13.)).gap(px(8.))
            .border_b_1().border_color(rgb(p.line))
            .child(div().size(px(30.)).rounded(px(8.)).bg(rgb(p.accent_soft))
                .flex().items_center().justify_center().child(glyph("icons/gauge.svg", p.accent, 17.)))
            .child(div().flex_1().min_w_0().truncate().text_size(px(16.)).font_weight(FontWeight::SEMIBOLD)
                .child("Limites de uso"))
            .child(refresh).child(close);
        let scale = w.scale_factor();
        let list = div().id("limits-list").min_h_0().overflow_y_scrollbar().flex().flex_col()
            .children(rows.iter().enumerate().map(|(i, &provider)| Self::row(quotas, i, provider, scale, clock)));
        let max_height = (w.viewport_size().height - px(72.)).min(px(574.));
        div().w_full().max_h(max_height).flex().flex_col().overflow_hidden()
            .bg(rgb(p.panel)).text_color(rgb(p.text)).text_size(px(12.))
            .child(header).child(list)
            .child(div().flex_none().border_t_1().border_color(rgb(p.line)).px(px(20.)).py(px(9.))
                .text_color(rgb(p.muted))
                .child("Números informados pelos provedores; podem divergir do site."))
    }

    fn row(quotas: &Quotas, index: usize, provider: Provider, scale: f32, clock: &mut PanelClock) -> Div {
        let p = palette();
        let state = quotas.state(provider);
        let (plan, fallback) = match state {
            State::Ready { reading, claude_fallback, .. } => (reading.plan.clone(), *claude_fallback),
            _ => (None, false),
        };
        let status = if quotas.fetching(provider) {
            Some("Atualizando…".to_owned())
        } else if let State::Ready { at, .. } = state {
            Some(clock.age(*at))
        } else {
            None
        };
        let title = div().flex().items_center().gap(px(9.))
            .child(div().size(px(28.)).flex_none().flex().items_center().justify_center()
                .rounded(px(7.)).bg(rgb(p.raised)).child(agent_logo(TOOLS[provider.tool()].0, 16., scale)))
            .child(div().text_size(px(14.)).font_weight(FontWeight::SEMIBOLD).child(provider.name()))
            .when_some(plan, |d, plan| d.child(div().px(px(6.)).rounded(px(5.)).bg(rgb(p.accent_soft))
                .text_size(px(11.)).text_color(rgb(p.accent)).child(plan)))
            .when(fallback, |d| d.child(div().text_size(px(11.)).text_color(rgb(p.muted)).child("Login do OMP")))
            .child(div().flex_1())
            .when_some(status, |d, status| d.child(div().text_size(px(11.)).text_color(rgb(p.muted)).child(status)));
        let note = |text: String, tint: u32| div().text_color(rgb(tint)).child(text);
        let body = match state {
            State::Disabled => div(),
            State::Pending => note("Carregando…".into(), p.muted),
            State::Ready { reading, .. } if reading.windows.is_empty() && reading.credits.is_none() => {
                note("O provedor não informou janelas de limite.".into(), p.muted)
            }
            State::Ready { reading, .. } => div().flex().flex_col().gap(px(8.))
                .children(reading.windows.iter().enumerate().map(|(j, window)| window_row(provider, j, window, clock)))
                .when_some(reading.credits, |d, credits| {
                    let label = credits.label();
                    d.child(div().id("codex-credits").role(Role::Group).aria_label(format!("Saldo: {label}"))
                        .flex().items_center().gap(px(10.))
                        .child(div().w(px(104.)).text_color(rgb(p.muted)).child("Saldo"))
                        .child(div().font_weight(FontWeight::MEDIUM).child(label)))
                }),
            State::SignedOut(hint) => note(match hint {
                Some(hint) => format!("Não conectado. {hint}"),
                None => "Não conectado.".into(),
            }, p.warning),
            State::Unavailable(reason) => note(format!("Indisponível: {reason}"), p.muted),
            State::Failed { message } => note(format!("Erro: {message}"), p.git_deleted),
        };
        let retry = quotas.retry_wait(provider, clock.now).map(|wait| {
            note(format!("A pausa pedida pelo provedor termina em {}.", clock.wait(wait)), p.muted)
        });
        div().flex().flex_col().gap(px(10.)).px(px(20.)).py(px(14.))
            .when(index > 0, |d| d.border_t_1().border_color(rgb(p.line)))
            .child(title).child(body).children(retry)
    }
}

fn window_row(provider: Provider, index: usize, window: &QuotaWindow, clock_now: &mut PanelClock) -> Stateful<Div> {
    let p = palette();
    let percent = window.percent();
    let label = window.kind.label();
    let renews = window.resets_at.map(|at| clock_now.renewal(at));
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
