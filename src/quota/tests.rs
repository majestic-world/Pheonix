use super::*;
use std::time::{Duration, Instant, SystemTime};

const MIN: Duration = Duration::from_secs(60);

fn window(kind: WindowKind, used: f32) -> Window {
    Window { kind, used, resets_at: None }
}

fn ready(windows: Vec<Window>) -> Outcome {
    Outcome::Ready(Reading { credits: None, plan: None, windows })
}

/// Answers a query actually started by the scheduler, as a source would.
fn answer(quotas: &mut Quotas, provider: Provider, outcome: Outcome, now: Instant) {
    let flight = quotas.slots[provider.index()].flight.as_ref().expect("query in flight");
    let query = Query { provider, cancelled: flight.cancelled.clone() };
    quotas.complete(query, outcome, now);
}

fn one_query(queries: Vec<Query>) -> Query {
    let [query]: [Query; 1] = queries.try_into().expect("one query");
    query
}

#[test]
fn first_query_waits_for_an_active_window_then_repeats_every_fifteen_minutes() {
    let start = Instant::now();
    let mut quotas = Quotas::new([true, true]);
    assert!(quotas.due(start, false).is_empty(), "an inactive window never queries");
    assert_eq!(quotas.due(start, true), [Provider::Claude, Provider::Codex]);
    assert!(quotas.due(start, true).is_empty(), "a query in flight is not repeated");
    for provider in Provider::ALL {
        answer(&mut quotas, provider, ready(vec![window(WindowKind::Weekly, 10.)]), start + MIN);
    }
    assert!(quotas.due(start + 14 * MIN, true).is_empty());
    assert!(quotas.due(start + 15 * MIN, false).is_empty(), "still silent while inactive");
    assert_eq!(quotas.due(start + 15 * MIN, true), [Provider::Claude, Provider::Codex]);
}

#[test]
fn returning_to_the_window_queries_only_readings_older_than_five_minutes() {
    let start = Instant::now();
    let mut quotas = Quotas::new([true, true]);
    quotas.due(start, true);
    answer(&mut quotas, Provider::Claude, ready(vec![]), start);
    answer(&mut quotas, Provider::Codex, ready(vec![]), start);
    assert!(quotas.activated(start + 4 * MIN).is_empty());
    assert_eq!(quotas.activated(start + 5 * MIN), [Provider::Claude, Provider::Codex]);
}

#[test]
fn returning_to_the_window_uses_the_latest_live_codex_update() {
    let start = Instant::now();
    let mut quotas = Quotas::new([false, true]);
    let query = one_query(quotas.due(start, true));
    quotas.complete(query, ready(vec![]), start);
    quotas.live(Provider::Codex, Reading { credits: None, plan: None, windows: vec![window(WindowKind::Weekly, 41.)] }, start + 10 * MIN);
    assert!(quotas.activated(start + 14 * MIN).is_empty());
    assert_eq!(quotas.activated(start + 15 * MIN), [Provider::Codex]);
}

#[test]
fn manual_refresh_keeps_each_provider_minimum_interval() {
    let start = Instant::now();
    let mut quotas = Quotas::new([true, true]);
    quotas.due(start, true);
    answer(&mut quotas, Provider::Claude, ready(vec![]), start);
    answer(&mut quotas, Provider::Codex, ready(vec![]), start);
    assert!(quotas.refresh(start + 30 * Duration::from_secs(1)).is_empty());
    assert_eq!(quotas.manual_wait(Provider::Codex, start + 30 * Duration::from_secs(1)), Duration::from_secs(30));
    assert_eq!(quotas.refresh(start + MIN), [Provider::Codex]);
    answer(&mut quotas, Provider::Codex, ready(vec![]), start + MIN);
    assert_eq!(quotas.manual_wait(Provider::Claude, start + MIN), 4 * MIN);
    assert_eq!(quotas.refresh(start + 5 * MIN), [Provider::Claude, Provider::Codex]);
}

#[test]
fn the_wait_a_provider_asks_for_overrides_every_trigger() {
    let start = Instant::now();
    let mut quotas = Quotas::new([true, false]);
    quotas.due(start, true);
    answer(&mut quotas, Provider::Claude, Outcome::Failed {
        message: "Limite de consultas".into(),
        retry_after: Some(30 * MIN),
    }, start);
    let later = start + 20 * MIN;
    assert!(quotas.due(later, true).is_empty());
    assert!(quotas.activated(later).is_empty());
    assert!(quotas.refresh(later).is_empty());
    assert_eq!(quotas.manual_wait(Provider::Claude, later), 10 * MIN);
    assert_eq!(quotas.due(start + 30 * MIN, true), [Provider::Claude]);
}

#[test]
fn a_partial_live_update_keeps_absent_windows_and_postpones_the_codex_query() {
    let start = Instant::now();
    let mut quotas = Quotas::new([true, true]);
    quotas.due(start, true);
    let mut first = Reading { credits: None, plan: Some("Plus".into()), windows: vec![
        window(WindowKind::FiveHour, 20.), window(WindowKind::Weekly, 40.),
    ] };
    answer(&mut quotas, Provider::Codex, Outcome::Ready(first.clone()), start);
    answer(&mut quotas, Provider::Claude, ready(vec![]), start);
    quotas.live(Provider::Codex, Reading { credits: None, plan: None, windows: vec![window(WindowKind::FiveHour, 35.)] }, start + 10 * MIN);
    first.windows[0].used = 35.;
    let mut renewing = first.clone();
    let State::Ready { reading, .. } = quotas.state(Provider::Codex) else { panic!("{:?}", quotas.state(Provider::Codex)) };
    assert_eq!(reading, &first, "the weekly window and the plan survive");
    assert_eq!(quotas.due(start + 15 * MIN, true), [Provider::Claude], "a live reading is as good as a query");
    assert_eq!(quotas.due(start + 25 * MIN, true), [Provider::Codex]);
    let reset = SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000);
    answer(&mut quotas, Provider::Codex, Outcome::Ready(Reading { credits: None, plan: None, windows: vec![
        Window { resets_at: Some(reset), ..window(WindowKind::Weekly, 41.) },
    ] }), start + 25 * MIN);
    quotas.live(Provider::Codex, Reading { credits: None, plan: None, windows: vec![window(WindowKind::Weekly, 42.)] }, start + 26 * MIN);
    renewing.windows = vec![Window { resets_at: Some(reset), ..window(WindowKind::Weekly, 42.) }];
    renewing.plan = None;
    let State::Ready { reading, .. } = quotas.state(Provider::Codex) else { unreachable!() };
    assert_eq!(reading, &renewing, "an update without a reset time keeps the known one");
}

#[test]
fn a_live_update_without_a_prior_reading_becomes_the_reading() {
    let mut quotas = Quotas::new([true, true]);
    let update = Reading { credits: None, plan: None, windows: vec![window(WindowKind::Weekly, 5.)] };
    quotas.live(Provider::Claude, update.clone(), Instant::now());
    assert!(matches!(quotas.state(Provider::Claude), State::Ready { reading, .. } if *reading == update));
}

#[test]
fn a_failing_provider_leaves_the_other_untouched_and_rows_sort_by_tightest_window() {
    let start = Instant::now();
    let mut quotas = Quotas::new([true, true]);
    quotas.due(start, true);
    answer(&mut quotas, Provider::Codex, ready(vec![window(WindowKind::Weekly, 12.)]), start);
    answer(&mut quotas, Provider::Claude, Outcome::Failed { message: "rede".into(), retry_after: None }, start);
    assert!(matches!(quotas.state(Provider::Claude), State::Failed { .. }));
    assert!(matches!(quotas.state(Provider::Codex), State::Ready { .. }));
    assert_eq!(quotas.rows(), [Provider::Codex, Provider::Claude], "measured rows come first");
    quotas.refresh(start + 5 * MIN);
    answer(&mut quotas, Provider::Claude, ready(vec![
        window(WindowKind::FiveHour, 72.), window(WindowKind::Weekly, 38.),
    ]), start + 5 * MIN);
    assert_eq!(quotas.rows(), [Provider::Claude, Provider::Codex]);
    let State::Ready { reading, .. } = quotas.state(Provider::Claude) else { unreachable!() };
    assert_eq!(reading.tightest().unwrap().kind, WindowKind::FiveHour);
}

#[test]
fn disabling_a_provider_drops_its_reading_queries_and_live_updates() {
    let start = Instant::now();
    let mut quotas = Quotas::new([true, true]);
    quotas.due(start, true);
    quotas.set_enabled(Provider::Claude, false);
    answer(&mut quotas, Provider::Claude, ready(vec![window(WindowKind::Weekly, 50.)]), start);
    quotas.live(Provider::Claude, Reading { credits: None, plan: None, windows: vec![window(WindowKind::Weekly, 60.)] }, start);
    assert_eq!(quotas.state(Provider::Claude), &State::Disabled);
    assert_eq!(quotas.rows(), [Provider::Codex]);
    assert!(quotas.refresh(start + 20 * MIN).iter().all(|q| q.provider == Provider::Codex));
    quotas.set_enabled(Provider::Claude, true);
    assert_eq!(quotas.state(Provider::Claude), &State::Pending);
    assert_eq!(quotas.due(start + 20 * MIN, true), [Provider::Claude], "re-enabling measures again at once");
}

#[test]
fn turning_limits_back_on_waits_for_the_cancelled_worker_and_drops_its_reading() {
    let start = Instant::now();
    let mut quotas = Quotas::new([true, false]);
    let old = one_query(quotas.due(start, true));
    quotas.set_enabled(Provider::Claude, false);
    assert!(old.cancelled.load(AtomicOrdering::Relaxed));
    quotas.set_enabled(Provider::Claude, true);
    assert!(quotas.due(start, true).is_empty());
    assert!(quotas.activated(start).is_empty());
    assert!(quotas.refresh(start).is_empty());
    quotas.complete(old, ready(vec![window(WindowKind::Weekly, 99.)]), start);
    assert_eq!(quotas.state(Provider::Claude), &State::Pending);
    let new = one_query(quotas.due(start, true));
    quotas.complete(new, ready(vec![window(WindowKind::Weekly, 7.)]), start);
    assert!(matches!(quotas.state(Provider::Claude), State::Ready { reading, .. } if reading.windows[0].used == 7.));
}

#[test]
fn a_late_429_keeps_the_full_retry_after_without_replacing_a_new_generation_reading() {
    let start = Instant::now();
    let provider = Provider::Claude;
    let mut quotas = Quotas::new([true, false]);
    let old = one_query(quotas.due(start, true));
    quotas.set_enabled(provider, false);
    quotas.set_enabled(provider, true);
    let live = Reading { credits: None, plan: None, windows: vec![window(WindowKind::Weekly, 30.)] };
    quotas.live(provider, live.clone(), start + MIN);
    let wait = Duration::from_secs(u64::MAX);
    quotas.complete(old, Outcome::Failed { message: "limitado".into(), retry_after: Some(wait) }, start + MIN);

    assert!(matches!(quotas.state(provider), State::Ready { reading, .. } if *reading == live));
    assert_eq!(quotas.retry_wait(provider, start + 2 * MIN), Some(wait - MIN));
    assert_eq!(quotas.manual_wait(provider, start + 2 * MIN), wait - MIN);
    assert!(quotas.due(start + 20 * MIN, true).is_empty());
    assert!(quotas.activated(start + 20 * MIN).is_empty());
    assert!(quotas.refresh(start + 20 * MIN).is_empty());
}

#[test]
fn a_worker_that_returns_cancelled_does_not_delay_the_new_generation() {
    let now = Instant::now();
    let mut quotas = Quotas::new([false, true]);
    let old = one_query(quotas.due(now, true));
    quotas.set_enabled(Provider::Codex, false);
    quotas.set_enabled(Provider::Codex, true);
    quotas.complete(old, Outcome::Cancelled, now);
    assert_eq!(quotas.state(Provider::Codex), &State::Pending);
    assert_eq!(quotas.due(now, true), [Provider::Codex]);
}

#[test]
fn query_completion_keeps_only_the_fields_touched_by_newer_chat_events_over_its_baseline() {
    let start = Instant::now();
    let provider = Provider::Codex;
    let mut quotas = Quotas::new([false, true]);
    let query = one_query(quotas.due(start, true));
    let reset = SystemTime::UNIX_EPOCH + 60 * MIN;
    let newer_reset = reset + MIN;
    quotas.live(provider, Reading {
        credits: None,
        plan: Some("Pro".into()),
        windows: vec![Window { resets_at: Some(newer_reset), ..window(WindowKind::FiveHour, 50.) }],
    }, start);
    quotas.live(provider, Reading {
        credits: None,
        plan: None,
        windows: vec![window(WindowKind::FiveHour, 55.), window(WindowKind::Weekly, 40.)],
    }, start + MIN);
    quotas.complete(query, Outcome::Ready(Reading {
        credits: None,
        plan: Some("Plus".into()),
        windows: vec![
            Window { resets_at: Some(reset), ..window(WindowKind::FiveHour, 10.) },
            Window { resets_at: Some(reset), ..window(WindowKind::Weekly, 20.) },
            window(WindowKind::Other(60), 30.),
        ],
    }), start + 2 * MIN);

    let State::Ready { reading, .. } = quotas.state(provider) else { panic!("limits weren't measured") };
    assert_eq!(reading, &Reading {
        credits: None,
        plan: Some("Pro".into()),
        windows: vec![
            Window { resets_at: Some(newer_reset), ..window(WindowKind::FiveHour, 55.) },
            Window { resets_at: Some(reset), ..window(WindowKind::Weekly, 40.) },
            window(WindowKind::Other(60), 30.),
        ],
    });
}

#[test]
fn a_query_losing_access_cannot_erase_limits_just_reported_by_chat() {
    for (outcome, cooldown) in [
        (Outcome::SignedOut(None), None),
        (Outcome::Unavailable("conta sem limites".into()), None),
        (Outcome::Failed { message: "rede".into(), retry_after: Some(30 * MIN) }, Some(30 * MIN)),
    ] {
        let start = Instant::now();
        let provider = Provider::Claude;
        let mut quotas = Quotas::new([true, false]);
        let query = one_query(quotas.due(start, true));
        let original = Reading { credits: None, plan: None, windows: vec![window(WindowKind::Weekly, 35.)] };
        quotas.live(provider, original.clone(), start + MIN);
        quotas.complete(query, outcome, start + 2 * MIN);
        assert!(matches!(quotas.state(provider), State::Ready { reading, at, .. }
            if *reading == original && *at == start + MIN));
        assert_eq!(quotas.retry_wait(provider, start + 2 * MIN), cooldown);
        assert!(!quotas.fetching(provider));
    }
}

#[test]
fn omp_readings_do_not_mix_with_claude_chat_or_supersede_a_chat_event_in_flight() {
    let start = Instant::now();
    let provider = Provider::Claude;
    let mut quotas = Quotas::new([true, false]);
    let omp = Reading { credits: None, plan: Some("Max".into()), windows: vec![window(WindowKind::Weekly, 76.)] };
    let first = one_query(quotas.due(start, true));
    quotas.complete(first, Outcome::ReadyClaudeFallback(omp.clone()), start);
    assert!(matches!(quotas.state(provider), State::Ready { reading, claude_fallback: true, .. } if *reading == omp));

    let live = Reading { credits: None, plan: None, windows: vec![window(WindowKind::FiveHour, 18.)] };
    quotas.live(provider, live.clone(), start + MIN);
    assert!(matches!(quotas.state(provider), State::Ready { reading, claude_fallback: false, .. } if *reading == live));

    let query = one_query(quotas.refresh(start + 5 * MIN));
    let event = Reading { credits: None, plan: None, windows: vec![window(WindowKind::FiveHour, 21.)] };
    quotas.live(provider, event.clone(), start + 6 * MIN);
    quotas.complete(query, Outcome::ReadyClaudeFallback(omp), start + 7 * MIN);
    assert!(matches!(quotas.state(provider), State::Ready { reading, claude_fallback: false, .. } if *reading == event));
}

#[test]
fn normalized_measurements_sort_before_unavailable_and_nan_cannot_hide_a_known_window() {
    let start = Instant::now();
    let mut quotas = Quotas::new([true, true]);
    quotas.due(start, true);
    answer(&mut quotas, Provider::Claude, Outcome::Unavailable("sem login".into()), start);
    answer(&mut quotas, Provider::Codex, ready(vec![window(WindowKind::FiveHour, -5.)]), start);
    assert_eq!(quotas.rows(), [Provider::Codex, Provider::Claude]);

    quotas.live(Provider::Codex, Reading {
        credits: None,
        plan: None,
        windows: vec![window(WindowKind::FiveHour, 79.9), window(WindowKind::Weekly, f32::NAN)],
    }, start + MIN);
    let State::Ready { reading, .. } = quotas.state(Provider::Codex) else { panic!("limits weren't measured") };
    assert_eq!(reading.tightest().unwrap().used, 79.9, "color thresholds use the unrounded share");
}

#[test]
fn turning_a_provider_off_and_on_keeps_the_wait_it_asked_for() {
    let start = Instant::now();
    let mut quotas = Quotas::new([true, false]);
    quotas.due(start, true);
    answer(&mut quotas, Provider::Claude, Outcome::Failed { message: "limitado".into(), retry_after: Some(30 * MIN) }, start);
    assert_eq!(quotas.retry_wait(Provider::Claude, start + 10 * MIN), Some(20 * MIN));
    quotas.set_enabled(Provider::Claude, false);
    quotas.set_enabled(Provider::Claude, true);
    assert!(quotas.due(start + 10 * MIN, true).is_empty());
    assert_eq!(quotas.due(start + 30 * MIN, true), [Provider::Claude]);
    answer(&mut quotas, Provider::Claude, Outcome::Failed { message: "rede".into(), retry_after: None }, start + 30 * MIN);
    assert_eq!(quotas.retry_wait(Provider::Claude, start + 31 * MIN), None, "only a wait the provider asked for is announced");
}

#[test]
fn switching_project_logins_discards_a_pending_reading_from_the_previous_project() {
    let now = Instant::now();
    let mut quotas = Quotas::new([true, false]);
    let previous = quotas.due(now, true).pop().unwrap();
    quotas.live(Provider::Claude, Reading {
        credits: None,
        plan: None,
        windows: vec![window(WindowKind::Weekly, 85.)],
    }, now);
    quotas.invalidate_login(Provider::Claude);
    quotas.complete(previous, ready(vec![window(WindowKind::Weekly, 90.)]), now);
    assert_eq!(quotas.state(Provider::Claude), &State::Pending);
    assert_eq!(quotas.due(now, true), [Provider::Claude]);
}

#[test]
fn renewal_reads_in_portuguese_with_singular_and_plural() {
    let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000);
    let at = |minutes: u32| now + MIN * minutes;
    for (minutes, text) in [
        (0, "renova em instantes"),
        (1, "renova em 1 min"),
        (59, "renova em 59 min"),
        (60, "renova em 1 h"),
        (100, "renova em 1 h 40 min"),
        (24 * 60, "renova em 1 dia"),
        (28 * 60, "renova em 1 dia e 4 h"),
        (3 * 24 * 60 + 30, "renova em 3 dias"),
    ] {
        assert_eq!(renewal(at(minutes), now).text, text, "{minutes} min");
    }
    assert_eq!(renewal(now - MIN, now).text, "renova em instantes", "a past reset is imminent");
}

#[test]
fn age_and_percent_read_naturally_and_stay_in_range() {
    assert_eq!(age(Duration::from_secs(20)).text, "Atualizado agora");
    assert_eq!(age(MIN).text, "Atualizado há 1 min");
    assert_eq!(age(14 * MIN).text, "Atualizado há 14 min");
    assert_eq!(age(120 * MIN).text, "Atualizado há 2 h");
    for (used, shown) in [(-3., 0), (11.8, 12), (71.5, 72), (100., 100), (140., 100), (f32::NAN, 0)] {
        assert_eq!(window(WindowKind::Weekly, used).percent(), shown, "{used}");
    }
    for (kind, label) in [
        (WindowKind::FiveHour, "5 horas"),
        (WindowKind::Weekly, "Semanal"),
        (WindowKind::WeeklyModel("Opus"), "Semanal · Opus"),
        (WindowKind::Other(1440), "1 dia"),
        (WindowKind::Other(90), "1 h 30 min"),
    ] {
        assert_eq!(kind.label(), label);
    }
}

#[test]
fn the_absolute_renewal_names_day_month_and_time() {
    assert_eq!(clock(LocalTime { day: 4, month: 3, hour: 9, minute: 5 }), "04/03 às 09:05");
}
