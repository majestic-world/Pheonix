//! Subscription limits of the agents' plans ("Limites de uso"): how much of each window
//! the provider counts as used and when it renews. Not to be confused with `usage`, the
//! CPU and memory sampler of the resource monitor.
use std::{
    cmp::Ordering,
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
    /// The share shown to the user: whole percent within 0–100.
    pub(crate) fn percent(&self) -> u8 {
        if self.used.is_nan() { 0 } else { self.used.round().clamp(0., 100.) as u8 }
    }
}

/// "1 h 40 min", "1 dia e 4 h": coarse enough to read at a glance.
fn span(minutes: u64) -> String {
    let (days, hours, minutes) = (minutes / 1440, minutes / 60 % 24, minutes % 60);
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

/// How long until `resets_at`, as the panel words it.
pub(crate) fn renewal(resets_at: SystemTime, now: SystemTime) -> String {
    let minutes = resets_at.duration_since(now).map_or(0, |left| left.as_secs() / 60);
    if minutes == 0 { "renova em instantes".into() } else { format!("renova em {}", span(minutes)) }
}

/// How old a reading is.
pub(crate) fn age(elapsed: Duration) -> String {
    match elapsed.as_secs() / 60 {
        0 => "Atualizado agora".into(),
        m @ 1..60 => format!("Atualizado há {m} min"),
        m => format!("Atualizado há {} h", m / 60),
    }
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
    let ticks = (since.as_secs() + EPOCH_GAP) * 10_000_000 + u64::from(since.subsec_nanos() / 100);
    let file = FILETIME { dwLowDateTime: ticks as u32, dwHighDateTime: (ticks >> 32) as u32 };
    let (mut utc, mut local) = (SYSTEMTIME::default(), SYSTEMTIME::default());
    // SAFETY: both calls only read and write the local structures passed in.
    unsafe {
        FileTimeToSystemTime(&file, &mut utc).ok()?;
        SystemTimeToTzSpecificLocalTime(None, &utc, &mut local).ok()?;
    }
    Some(LocalTime { day: local.wDay, month: local.wMonth, hour: local.wHour, minute: local.wMinute })
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Reading {
    pub plan: Option<String>,
    pub windows: Vec<Window>,
}

impl Reading {
    /// Apply a sparse update: its windows replace those of the same kind, and an absent
    /// plan or reset time keeps the known one.
    fn merge(&mut self, update: Reading) {
        if update.plan.is_some() {
            self.plan = update.plan;
        }
        for window in update.windows {
            match self.windows.iter_mut().find(|w| w.kind == window.kind) {
                Some(known) => *known = Window { resets_at: window.resets_at.or(known.resets_at), ..window },
                None => self.windows.push(window),
            }
        }
        self.windows.sort_by(|a, b| a.kind.partial_cmp(&b.kind).unwrap_or(Ordering::Equal));
    }

    /// The window closest to its cap.
    pub(crate) fn tightest(&self) -> Option<&Window> {
        self.windows.iter().max_by(|a, b| a.used.total_cmp(&b.used))
    }
}

/// What one query of a provider found.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Outcome {
    Ready(Reading),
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
    Ready { reading: Reading, at: Instant },
    SignedOut(Option<String>),
    Unavailable(String),
    Failed { message: String },
}

/// One query in flight. Its answer counts only while the provider has not been turned
/// off since it started.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Query {
    pub provider: Provider,
    generation: u64,
}

impl PartialEq<Provider> for Query {
    fn eq(&self, provider: &Provider) -> bool {
        self.provider == *provider
    }
}

struct Slot {
    enabled: bool,
    state: State,
    fetching: bool,
    requested: Option<Instant>,
    /// The provider asked not to be queried before this.
    retry_at: Option<Instant>,
    /// The last reading a running chat passed on.
    live_at: Option<Instant>,
    /// Bumped whenever the provider is turned off or on: older answers are stale.
    generation: u64,
}

impl Slot {
    fn new(enabled: bool) -> Self {
        Self {
            enabled,
            state: if enabled { State::Pending } else { State::Disabled },
            fetching: false,
            requested: None,
            retry_at: None,
            live_at: None,
            generation: 0,
        }
    }

    fn idle_for(&self, now: Instant, gap: Duration) -> bool {
        self.requested.is_none_or(|at| now.saturating_duration_since(at) >= gap)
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
        self.slots[provider.index()].fetching
    }

    /// Enabled providers, the one closest to a cap first; unmeasured ones last.
    pub(crate) fn rows(&self) -> Vec<Provider> {
        let tightest = |provider: Provider| match self.state(provider) {
            State::Ready { reading, .. } => reading.tightest().map_or(-1., |w| w.used),
            _ => -2.,
        };
        let mut rows: Vec<_> = Provider::ALL.into_iter().filter(|&p| self.slots[p.index()].enabled).collect();
        rows.sort_by(|&a, &b| tightest(b).total_cmp(&tightest(a)));
        rows
    }

    /// Turning a provider off forgets its reading; turning it on measures it again. A
    /// wait the provider asked for still holds.
    pub(crate) fn set_enabled(&mut self, provider: Provider, enabled: bool) {
        let slot = self.slot(provider);
        if slot.enabled != enabled {
            let (generation, retry_at) = (slot.generation + 1, slot.retry_at);
            *slot = Slot { generation, retry_at, ..Slot::new(enabled) };
        }
    }

    /// A running chat reported this provider's limits; partial updates are merged.
    pub(crate) fn live(&mut self, provider: Provider, update: Reading, now: Instant) {
        let slot = self.slot(provider);
        if !slot.enabled {
            return;
        }
        match &mut slot.state {
            State::Ready { reading, at } => {
                reading.merge(update);
                *at = now;
            }
            state => {
                let mut reading = Reading::default();
                reading.merge(update);
                *state = State::Ready { reading, at: now };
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
            let live = provider == Provider::Codex
                && slot.live_at.is_some_and(|at| now.saturating_duration_since(at) < PERIOD);
            !live && slot.idle_for(now, PERIOD)
        })
    }

    /// The window came back to the front: refresh what is getting old.
    pub(crate) fn activated(&mut self, now: Instant) -> Vec<Query> {
        self.start(now, |_, slot| slot.idle_for(now, STALE))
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
        let retry = slot.retry_at.map_or(Duration::ZERO, |at| at.saturating_duration_since(now));
        interval.max(retry)
    }

    /// How long until the query the provider postponed, if it asked for a wait.
    pub(crate) fn retry_wait(&self, provider: Provider, now: Instant) -> Option<Duration> {
        self.slots[provider.index()].retry_at.filter(|&at| at > now).map(|at| at - now)
    }

    fn start(&mut self, now: Instant, wanted: impl Fn(Provider, &Slot) -> bool) -> Vec<Query> {
        Provider::ALL.into_iter().filter_map(|provider| {
            let slot = self.slot(provider);
            let ready = slot.retry_at.is_none_or(|at| now >= at);
            let go = slot.enabled && !slot.fetching && ready && wanted(provider, slot);
            go.then(|| {
                slot.fetching = true;
                slot.requested = Some(now);
                Query { provider, generation: slot.generation }
            })
        }).collect()
    }

    pub(crate) fn complete(&mut self, query: Query, outcome: Outcome, now: Instant) {
        let slot = self.slot(query.provider);
        if !slot.enabled || slot.generation != query.generation {
            return;
        }
        slot.fetching = false;
        slot.retry_at = None;
        slot.state = match outcome {
            Outcome::Ready(reading) => State::Ready { reading, at: now },
            Outcome::SignedOut(hint) => State::SignedOut(hint),
            Outcome::Unavailable(reason) => State::Unavailable(reason),
            Outcome::Failed { message, retry_after } => {
                slot.retry_at = retry_after.map(|wait| now + wait);
                State::Failed { message }
            }
        };
    }
}
