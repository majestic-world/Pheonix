//! Subscription limits of the agents' plans ("Limites de uso"): how much of each window
//! the provider counts as used and when it renews. Not to be confused with `usage`, the
//! CPU and memory sampler of the resource monitor.
use std::{
    cmp::Ordering,
    sync::{Arc, atomic::{AtomicBool, Ordering as AtomicOrdering}},
    time::{Duration, Instant, SystemTime},
};
#[cfg(windows)]
use windows::Win32::{
    Foundation::{FILETIME, SYSTEMTIME},
    System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime},
};

#[cfg(test)]
mod tests;

pub(crate) mod claude;
pub(crate) mod codex;
mod panel;
pub(crate) use panel::LimitsPanel;

/// Between two scheduled queries while the window stays active.
const PERIOD: Duration = Duration::from_secs(15 * 60);
/// Returning to the window refreshes readings older than this.
const STALE: Duration = Duration::from_secs(5 * 60);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Provider {
    Claude,
    Codex,
}

impl Provider {
    pub(crate) const ALL: [Self; 2] = [Self::Claude, Self::Codex];

    fn index(self) -> usize {
        match self {
            Self::Claude => 0,
            Self::Codex => 1,
        }
    }

    /// The shortest gap between two queries the user asks for.
    fn manual_interval(self) -> Duration {
        match self {
            // The usage endpoint throttles aggressively.
            Self::Claude => Duration::from_secs(5 * 60),
            Self::Codex => Duration::from_secs(60),
        }
    }
}

/// Variants are in display order.
#[derive(Clone, Debug, PartialEq, PartialOrd)]
pub(crate) enum WindowKind {
    FiveHour,
    Weekly,
    /// A weekly allowance of one model family, by display name.
    WeeklyModel(&'static str),
    /// Any other rolling window, by its length in minutes.
    Other(u32),
}

impl WindowKind {
    pub(crate) fn label(&self) -> String {
        match self {
            Self::FiveHour => "5 horas".into(),
            Self::Weekly => "Semanal".into(),
            Self::WeeklyModel(model) => format!("Semanal · {model}"),
            Self::Other(minutes) => span(u64::from(*minutes)),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Window {
    pub kind: WindowKind,
    /// Percentage as the provider reports it; it may exceed 100 past the cap.
    pub used: f32,
    pub resets_at: Option<SystemTime>,
}

impl Window {
    fn normalized(&self) -> f32 {
        if self.used > 0. { self.used.min(100.) } else { 0. }
    }

    /// The share shown to the user: whole percent within 0–100.
    pub(crate) fn percent(&self) -> u8 {
        self.normalized().round() as u8
    }
}

const MINUTES_PER_DAY: u64 = 24 * 60;

fn span_precision(minutes: u64) -> u64 {
    if minutes < MINUTES_PER_DAY { 1 } else { 60 }
}

/// "1 h 40 min", "1 dia e 4 h": coarse enough to read at a glance.
fn span(minutes: u64) -> String {
    let (days, hours, minutes) = (minutes / MINUTES_PER_DAY, minutes / 60 % 24, minutes % 60);
    match (days, hours, minutes) {
        (0, 0, m) => format!("{m} min"),
        (0, h, 0) => format!("{h} h"),
        (0, h, m) => format!("{h} h {m} min"),
        (d, h, _) => {
            let noun = if d == 1 { "dia" } else { "dias" };
            if h == 0 { format!("{d} {noun}") } else { format!("{d} {noun} e {h} h") }
        }
    }
}

struct TimedLabel {
    text: String,
    changes_in: Option<Duration>,
}

fn below(left: Duration, seconds: u64) -> Duration {
    // The label changes just after crossing an inclusive boundary.
    left - Duration::from_secs(seconds) + Duration::from_millis(1)
}

fn renewal(resets_at: SystemTime, now: SystemTime) -> TimedLabel {
    let left = resets_at.duration_since(now).unwrap_or_default();
    let minutes = left.as_secs() / 60;
    if minutes == 0 {
        return TimedLabel { text: "renova em instantes".into(), changes_in: None };
    }
    let step = span_precision(minutes);
    TimedLabel {
        text: format!("renova em {}", span(minutes)),
        changes_in: Some(below(left, minutes / step * step * 60)),
    }
}

fn age(elapsed: Duration) -> TimedLabel {
    let (text, step) = match elapsed.as_secs() / 60 {
        0 => ("Atualizado agora".into(), 60),
        m @ 1..60 => (format!("Atualizado há {m} min"), 60),
        m => (format!("Atualizado há {} h", m / 60), 3600),
    };
    let into_step = Duration::new(elapsed.as_secs() % step, elapsed.subsec_nanos());
    TimedLabel { text, changes_in: Some(Duration::from_secs(step) - into_step) }
}

fn wait_label(left: Duration) -> TimedLabel {
    let seconds = left.as_secs();
    let (text, changes_in) = if seconds < 60 {
        (format!("{} s", seconds.max(1)), if seconds < 2 { left } else { below(left, seconds) })
    } else {
        let minutes = seconds.div_ceil(60);
        let step = span_precision(minutes);
        let displayed = minutes / step * step;
        (span(minutes), below(left, ((displayed - 1) * 60 + 1).max(60)))
    };
    TimedLabel { text, changes_in: Some(changes_in) }
}

/// A wall-clock moment in the user's time zone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct LocalTime {
    pub day: u16,
    pub month: u16,
    pub hour: u16,
    pub minute: u16,
}

pub(crate) fn clock(at: LocalTime) -> String {
    format!("{:02}/{:02} às {:02}:{:02}", at.day, at.month, at.hour, at.minute)
}

/// `at` on the Windows clock, with the current time zone rules.
#[cfg(windows)]
pub(crate) fn local_time(at: SystemTime) -> Option<LocalTime> {
    // FILETIME counts 100 ns ticks since 1601-01-01.
    const EPOCH_GAP: u64 = 11_644_473_600;
    let since = at.duration_since(SystemTime::UNIX_EPOCH).ok()?;
    let ticks = since.as_secs().checked_add(EPOCH_GAP)?.checked_mul(10_000_000)?
        .checked_add(u64::from(since.subsec_nanos() / 100))?;
    let file = FILETIME { dwLowDateTime: ticks as u32, dwHighDateTime: (ticks >> 32) as u32 };
    let (mut utc, mut local) = (SYSTEMTIME::default(), SYSTEMTIME::default());
    // SAFETY: both calls only read and write the local structures passed in.
    unsafe {
        FileTimeToSystemTime(&file, &mut utc).ok()?;
        SystemTimeToTzSpecificLocalTime(None, &utc, &mut local).ok()?;
    }
    Some(LocalTime { day: local.wDay, month: local.wMonth, hour: local.wHour, minute: local.wMinute })
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Credits {
    Balance(f64),
    Available,
    Unlimited,
}

impl Credits {
    fn label(self) -> String {
        match self {
            Self::Unlimited => "Créditos ilimitados".into(),
            Self::Available => "Créditos disponíveis".into(),
            Self::Balance(n) if n > 0. && n < 1. => "< 1 crédito".into(),
            Self::Balance(n) => {
                let mut amount = n.trunc().to_string();
                for i in (1..=amount.len()).rev().step_by(3).skip(1) {
                    amount.insert(i, '.');
                }
                let unit = if amount == "1" { "crédito" } else { "créditos" };
                format!("{amount} {unit}")
            }
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Reading {
    pub plan: Option<String>,
    pub credits: Option<Credits>,
    pub windows: Vec<Window>,
}

impl Reading {
    /// Apply a sparse update: its windows replace those of the same kind, and an absent
    /// plan or reset time keeps the known one.
    fn merge(&mut self, update: Reading) {
        if update.plan.is_some() {
            self.plan = update.plan;
        }
        if update.credits.is_some() {
            self.credits = update.credits;
        }
        for window in update.windows {
            match self.windows.iter_mut().find(|w| w.kind == window.kind) {
                Some(known) => *known = Window { resets_at: window.resets_at.or(known.resets_at), ..window },
                None => self.windows.push(window),
            }
        }
        self.windows.sort_by(|a, b| a.kind.partial_cmp(&b.kind).unwrap_or(Ordering::Equal));
    }

    fn footer_credits(&self) -> Option<Credits> {
        let credits = self.credits.filter(|c| *c != Credits::Balance(0.))?;
        self.windows.iter().any(|w| w.kind == WindowKind::FiveHour && w.used >= 100.).then_some(credits)
    }

    /// The window closest to its cap.
    pub(crate) fn tightest(&self) -> Option<&Window> {
        self.windows.iter().max_by(|a, b| a.normalized().total_cmp(&b.normalized()))
    }
}

/// What one query of a provider found.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Outcome {
    Ready(Reading),
    /// Obtained with the OMP login, which may not be the chat's account.
    ReadyClaudeFallback(Reading),
    Cancelled,
    /// No usable login; the hint says how to fix it.
    SignedOut(Option<String>),
    /// The provider cannot report limits for this setup (no CLI, API-key login…).
    Unavailable(String),
    /// The query failed; `retry_after` is the wait the provider asked for.
    Failed { message: String, retry_after: Option<Duration> },
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum State {
    /// Turned off in Preferences: never queried, nothing kept.
    Disabled,
    /// Enabled but not measured yet.
    Pending,
    Ready { reading: Reading, at: Instant, claude_fallback: bool },
    SignedOut(Option<String>),
    Unavailable(String),
    Failed { message: String },
}

/// One query in flight. Its token is also its identity, even across preference changes.
#[derive(Debug)]
pub(crate) struct Query {
    pub provider: Provider,
    pub cancelled: Arc<AtomicBool>,
}

#[cfg(test)]
impl PartialEq<Provider> for Query {
    fn eq(&self, provider: &Provider) -> bool {
        self.provider == *provider
    }
}

struct Flight {
    cancelled: Arc<AtomicBool>,
    /// Only fields reported by chat since this query started.
    live: Option<Reading>,
}

struct Cooldown {
    since: Instant,
    wait: Duration,
}

struct Slot {
    enabled: bool,
    state: State,
    flight: Option<Flight>,
    requested: Option<Instant>,
    retry: Option<Cooldown>,
    live_at: Option<Instant>,
}

impl Slot {
    fn new(enabled: bool) -> Self {
        Self {
            enabled,
            state: if enabled { State::Pending } else { State::Disabled },
            flight: None,
            requested: None,
            retry: None,
            live_at: None,
        }
    }

    fn idle_for(&self, now: Instant, gap: Duration) -> bool {
        self.requested.is_none_or(|at| now.saturating_duration_since(at) >= gap)
    }

    fn live_recent(&self, now: Instant, gap: Duration) -> bool {
        self.live_at.is_some_and(|at| now.saturating_duration_since(at) < gap)
    }

    fn retry_wait(&self, now: Instant) -> Option<Duration> {
        self.retry.as_ref()
            .map(|retry| retry.wait.saturating_sub(now.saturating_duration_since(retry.since)))
            .filter(|wait| !wait.is_zero())
    }

    fn forget_reading(&mut self) {
        self.state = if self.enabled { State::Pending } else { State::Disabled };
        self.requested = None;
        self.live_at = None;
        // Keep the slot occupied until the worker returns: it may already have received a 429.
        if let Some(flight) = &mut self.flight {
            flight.cancelled.store(true, AtomicOrdering::Relaxed);
            flight.live = None;
        }
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        if let Some(flight) = &self.flight {
            flight.cancelled.store(true, AtomicOrdering::Relaxed);
        }
    }
}

/// Which provider to query when, and what each one last reported. Pure: the caller
/// runs the queries and passes the clock in.
pub(crate) struct Quotas {
    slots: [Slot; 2],
}

impl Quotas {
    pub(crate) fn new(enabled: [bool; 2]) -> Self {
        Self { slots: enabled.map(Slot::new) }
    }

    fn slot(&mut self, provider: Provider) -> &mut Slot {
        &mut self.slots[provider.index()]
    }

    pub(crate) fn state(&self, provider: Provider) -> &State {
        &self.slots[provider.index()].state
    }

    pub(crate) fn fetching(&self, provider: Provider) -> bool {
        self.slots[provider.index()].flight.is_some()
    }

    /// Enabled providers, the one closest to a cap first; unmeasured ones last.
    pub(crate) fn rows(&self) -> Vec<Provider> {
        let tightest = |provider: Provider| match self.state(provider) {
            State::Ready { reading, .. } => reading.tightest().map(Window::normalized),
            _ => None,
        };
        let mut rows: Vec<_> = Provider::ALL.into_iter().filter(|&p| self.slots[p.index()].enabled).collect();
        rows.sort_by(|&a, &b| match (tightest(a), tightest(b)) {
            (Some(a), Some(b)) => b.total_cmp(&a),
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (None, None) => Ordering::Equal,
        });
        rows
    }

    /// Turning a provider off forgets its reading; turning it on measures it again. A
    /// wait the provider asked for still holds.
    pub(crate) fn set_enabled(&mut self, provider: Provider, enabled: bool) {
        let slot = self.slot(provider);
        if slot.enabled == enabled {
            return;
        }
        slot.enabled = enabled;
        slot.forget_reading();
    }

    /// A relative CLI login path is resolved in the current project.
    pub(super) fn invalidate_login(&mut self, provider: Provider) {
        self.slot(provider).forget_reading();
    }

    /// A running chat reported this provider's limits; partial updates are merged.
    pub(crate) fn live(&mut self, provider: Provider, update: Reading, now: Instant) {
        let slot = self.slot(provider);
        if !slot.enabled {
            return;
        }
        if let Some(flight) = slot.flight.as_mut().filter(|f| !f.cancelled.load(AtomicOrdering::Relaxed)) {
            flight.live.get_or_insert_with(Reading::default).merge(update.clone());
        }
        match &mut slot.state {
            State::Ready { reading, at, claude_fallback: false } => {
                reading.merge(update);
                *at = now;
            }
            state => {
                let mut reading = Reading::default();
                reading.merge(update);
                *state = State::Ready { reading, at: now, claude_fallback: false };
            }
        }
        slot.live_at = Some(now);
    }

    /// Providers whose scheduled query is due; they are marked as in flight.
    pub(crate) fn due(&mut self, now: Instant, active: bool) -> Vec<Query> {
        if !active {
            return Vec::new();
        }
        self.start(now, |provider, slot| {
            // Codex chats report every change of its limits; a recent one makes a query moot.
            let live = provider == Provider::Codex && slot.live_recent(now, PERIOD);
            !live && slot.idle_for(now, PERIOD)
        })
    }

    /// The window came back to the front: refresh what is getting old.
    pub(crate) fn activated(&mut self, now: Instant) -> Vec<Query> {
        self.start(now, |provider, slot| {
            slot.idle_for(now, STALE) && !(provider == Provider::Codex && slot.live_recent(now, STALE))
        })
    }

    /// The user asked to refresh: every provider past its minimum interval.
    pub(crate) fn refresh(&mut self, now: Instant) -> Vec<Query> {
        self.start(now, |provider, slot| slot.idle_for(now, provider.manual_interval()))
    }

    /// How long until the user may refresh `provider` again.
    pub(crate) fn manual_wait(&self, provider: Provider, now: Instant) -> Duration {
        let slot = &self.slots[provider.index()];
        let interval = slot.requested.map_or(Duration::ZERO, |at| {
            provider.manual_interval().saturating_sub(now.saturating_duration_since(at))
        });
        interval.max(slot.retry_wait(now).unwrap_or_default())
    }

    /// How long until the query the provider postponed, if it asked for a wait.
    pub(crate) fn retry_wait(&self, provider: Provider, now: Instant) -> Option<Duration> {
        self.slots[provider.index()].retry_wait(now)
    }

    fn start(&mut self, now: Instant, wanted: impl Fn(Provider, &Slot) -> bool) -> Vec<Query> {
        Provider::ALL.into_iter().filter_map(|provider| {
            let slot = self.slot(provider);
            let go = slot.enabled && slot.flight.is_none() && slot.retry_wait(now).is_none() && wanted(provider, slot);
            go.then(|| {
                let cancelled = Arc::new(AtomicBool::new(false));
                slot.flight = Some(Flight { cancelled: cancelled.clone(), live: None });
                slot.requested = Some(now);
                slot.retry = None;
                Query { provider, cancelled }
            })
        }).collect()
    }

    pub(crate) fn complete(&mut self, query: Query, outcome: Outcome, now: Instant) {
        let slot = self.slot(query.provider);
        let Some(flight) = slot.flight.take_if(|flight| Arc::ptr_eq(&flight.cancelled, &query.cancelled)) else {
            return;
        };
        if let Outcome::Failed { retry_after: Some(wait), .. } = &outcome {
            slot.retry = Some(Cooldown { since: now, wait: *wait });
        }
        if flight.cancelled.load(AtomicOrdering::Relaxed) {
            return;
        }
        slot.state = match (outcome, flight.live) {
            (Outcome::Ready(mut reading), live) => {
                // A query supplies the baseline; any newer chat fields win independently.
                if let Some(live) = live {
                    reading.merge(live);
                }
                State::Ready { reading, at: now, claude_fallback: false }
            }
            (Outcome::Cancelled, _) | (_, Some(_)) => return,
            (Outcome::ReadyClaudeFallback(reading), None) => State::Ready { reading, at: now, claude_fallback: true },
            (Outcome::SignedOut(hint), None) => State::SignedOut(hint),
            (Outcome::Unavailable(reason), None) => State::Unavailable(reason),
            (Outcome::Failed { message, .. }, None) => State::Failed { message },
        };
    }
}
