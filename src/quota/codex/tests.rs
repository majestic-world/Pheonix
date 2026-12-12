use super::*;
use crate::quota::{Outcome, Reading, Window, WindowKind};
use serde_json::{Value, json};
use std::time::{Duration, SystemTime};

/// Runs the exchange against scripted replies, answering each request id in turn.
fn talk(replies: Vec<Option<Value>>) -> (Outcome, Vec<Value>) {
    let mut sent = Vec::new();
    let lines = replies.into_iter().map(|reply| reply.map(|v| v.to_string()));
    let outcome = exchange(lines, |frame| send(&mut sent, frame));
    let frames = String::from_utf8(sent).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    (outcome, frames)
}

fn at(seconds: u64) -> Option<SystemTime> {
    Some(SystemTime::UNIX_EPOCH + Duration::from_secs(seconds))
}

fn chatgpt() -> Value {
    json!({"id":2,"result":{"account":{"type":"chatgpt","email":null,"planType":"plus"},"requiresOpenaiAuth":true}})
}

#[test]
fn a_chatgpt_login_reports_windows_classified_by_their_length() {
    let (outcome, frames) = talk(vec![
        Some(json!({"id":1,"result":{"userAgent":"codex"}})),
        Some(json!({"method":"account/updated","params":{"authMode":"chatgpt"}})),
        Some(chatgpt()),
        Some(json!({"id":3,"result":{"rateLimits":{
            "limitId":"codex","planType":"plus",
            "credits":{"hasCredits":true,"unlimited":false,"balance":"42.50"},
            "primary":{"usedPercent":31,"windowDurationMins":300,"resetsAt":1_796_917_535},
            "secondary":{"usedPercent":12,"windowDurationMins":10080,"resetsAt":1_797_191_987}
        }}})),
    ]);
    assert_eq!(outcome, Outcome::Ready(Reading { credits: Some(Credits::Balance(42.5)), plan: Some("Plus".into()), windows: vec![
        Window { kind: WindowKind::FiveHour, used: 31., resets_at: at(1_796_917_535) },
        Window { kind: WindowKind::Weekly, used: 12., resets_at: at(1_797_191_987) },
    ] }));
    let methods: Vec<_> = frames.iter().map(|f| f["method"].as_str().unwrap()).collect();
    assert_eq!(methods, ["initialize", "initialized", "account/read", "account/rateLimits/read"]);
}

#[test]
fn credit_labels_group_whole_credits_without_rounding_up() {
    for (balance, label) in [
        (0.5, "< 1 crédito"), (1., "1 crédito"), (999.04, "999 créditos"), (1_000., "1.000 créditos"),
        (6_639.99, "6.639 créditos"), (999_950., "999.950 créditos"), (1_250_001., "1.250.001 créditos"),
    ] {
        assert_eq!(Credits::Balance(balance).label(), label);
    }
}

#[test]
fn only_an_exhausted_five_hour_window_switches_to_available_credits() {
    let mut current = reading(&json!({
        "primary":{"usedPercent":100,"windowDurationMins":10080},
        "credits":{"hasCredits":true,"unlimited":false,"balance":"42.50"}
    }));
    assert_eq!(current.credits.unwrap().label(), "42 créditos");
    assert_eq!(current.footer_credits(), None);
    let usage = |used| reading(&json!({"secondary":{"usedPercent":used,"windowDurationMins":300}}));
    current.merge(usage(99.9));
    assert_eq!(current.footer_credits(), None);
    current.merge(usage(100.));
    assert_eq!(current.footer_credits().unwrap().label(), "42 créditos");
    current.merge(reading(&json!({"credits":{"hasCredits":false,"unlimited":false,"balance":"0"}})));
    assert_eq!(current.footer_credits(), None);
    assert_eq!(current.credits.unwrap().label(), "0 créditos");
    current.merge(reading(&json!({"credits":{"hasCredits":true,"unlimited":true}})));
    assert_eq!(current.footer_credits().unwrap().label(), "Créditos ilimitados");
    current.merge(usage(0.));
    assert_eq!(current.footer_credits(), None);
}

#[test]
fn a_weekly_only_plan_is_never_labelled_as_the_five_hour_window() {
    let snapshot = json!({"primary":{"usedPercent":40,"windowDurationMins":10080,"resetsAt":null},"secondary":null,"planType":"pro"});
    assert_eq!(reading(&snapshot), Reading { credits: None, plan: Some("Pro".into()), windows: vec![
        Window { kind: WindowKind::Weekly, used: 40., resets_at: None },
    ] });
    let odd = json!({"primary":{"usedPercent":5,"windowDurationMins":1440},"secondary":{"usedPercent":9},"planType":"unknown"});
    assert_eq!(reading(&odd), Reading { credits: None, plan: None, windows: vec![
        Window { kind: WindowKind::Other(1440), used: 5., resets_at: None },
    ] }, "a window of unknown length cannot be labelled and is left out");
}

#[test]
fn a_live_update_keeps_valid_windows_beside_a_malformed_slot() {
    let snapshot = json!({
        "primary":{"usedPercent":25,"windowDurationMins":"300"},
        "secondary":{"usedPercent":40,"windowDurationMins":10080}
    });
    assert_eq!(reading(&snapshot).windows, [
        Window { kind: WindowKind::Weekly, used: 40., resets_at: None },
    ]);
}

#[test]
fn an_invalid_renewal_preserves_the_window_without_a_date() {
    for reset in [json!(u64::MAX), json!("1796917535")] {
        let (outcome, _) = talk(vec![
            Some(json!({"id":1,"result":{}})),
            Some(chatgpt()),
            Some(json!({"id":3,"result":{"rateLimits":{
                "primary":{"usedPercent":32,"windowDurationMins":300,"resetsAt":reset}
            }}})),
        ]);
        assert_eq!(outcome, Outcome::Ready(Reading { credits: None, plan: Some("Plus".into()), windows: vec![
            Window { kind: WindowKind::FiveHour, used: 32., resets_at: None },
        ] }));
    }
}

#[test]
fn missing_or_foreign_logins_explain_why_there_are_no_limits() {
    let signed_out = json!({"id":2,"result":{"account":null,"requiresOpenaiAuth":true}});
    assert!(matches!(talk(vec![Some(json!({"id":1,"result":{}})), Some(signed_out)]).0, Outcome::SignedOut(_)));
    let api_key = json!({"id":2,"result":{"account":{"type":"apiKey"},"requiresOpenaiAuth":false}});
    assert_eq!(talk(vec![Some(json!({"id":1,"result":{}})), Some(api_key)]).0,
        Outcome::Unavailable("Conta por chave de API não informa limites".into()));
    let rejected = json!({"id":3,"error":{"code":-32600,"message":"codex account authentication required to read rate limits"}});
    assert!(matches!(talk(vec![Some(json!({"id":1,"result":{}})), Some(chatgpt()), Some(rejected)]).0, Outcome::SignedOut(_)));
    let coded = json!({"id":3,"error":{"code":-32600,"message":"not allowed"}});
    assert!(matches!(talk(vec![Some(json!({"id":1,"result":{}})), Some(chatgpt()), Some(coded)]).0, Outcome::SignedOut(_)));
}

#[test]
fn malformed_rpc_replies_are_failures_not_missing_logins_or_empty_readings() {
    let init = || Some(json!({"id":1,"result":{}}));
    for replies in [
        vec![Some(json!({"id":1}))],
        vec![Some(json!({"id":1,"result":null}))],
        vec![init(), Some(json!({"id":2}))],
        vec![init(), Some(json!({"id":2,"result":{}}))],
        vec![init(), Some(json!({"id":2,"result":{"account":{}}}))],
        vec![init(), Some(json!({"id":2,"result":{"account":{"type":false}}}))],
        vec![init(), Some(chatgpt()), Some(json!({"id":3}))],
        vec![init(), Some(chatgpt()), Some(json!({"id":3,"result":[]}))],
        vec![init(), Some(chatgpt()), Some(json!({"id":3,"result":{}}))],
        vec![init(), Some(chatgpt()), Some(json!({"id":3,"result":{"rateLimits":null}}))],
        vec![init(), Some(chatgpt()), Some(json!({"id":3,"result":{"rateLimits":{"primary":"bad"}}}))],
        vec![init(), Some(chatgpt()), Some(json!({"id":3,"result":{"rateLimits":{"secondary":{}}}}))],
        vec![init(), Some(chatgpt()), Some(json!({"id":3,"result":{"rateLimits":{
            "primary":{"usedPercent":25,"windowDurationMins":"300"},
            "secondary":{"usedPercent":40,"windowDurationMins":10080}
        }}}))],
        vec![init(), Some(chatgpt()), Some(json!({"id":3,"result":{"rateLimits":{
            "secondary":{"usedPercent":25,"windowDurationMins":0.5}
        }}}))],
        vec![init(), Some(chatgpt()), Some(json!({"id":3,"result":{"rateLimits":{
            "secondary":{"usedPercent":25,"windowDurationMins":4_294_967_296_u64}
        }}}))],
        vec![init(), Some(chatgpt()), Some(json!({"id":3,"error":{"code":-32600}}))],
        vec![init(), Some(chatgpt()), Some(json!({"id":3,"error":{"code":-32600,"message":"not allowed"},"result":{}}))],
    ] {
        let (outcome, _) = talk(replies);
        assert!(matches!(&outcome, Outcome::Failed { message, .. } if message.contains("Resposta inesperada")), "{outcome:?}");
    }
}

#[test]
fn a_valid_reply_with_no_windows_still_confirms_the_account_plan() {
    for rate_limits in [
        json!({}),
        json!({"primary":null,"secondary":null}),
        json!({"primary":{"usedPercent":25},"secondary":{"usedPercent":40,"windowDurationMins":null}}),
    ] {
        let (outcome, _) = talk(vec![
            Some(json!({"id":1,"result":{}})),
            Some(chatgpt()),
            Some(json!({"id":3,"result":{"rateLimits":rate_limits}})),
        ]);
        assert_eq!(outcome, Outcome::Ready(Reading { credits: None, plan: Some("Plus".into()), windows: Vec::new() }));
    }
}

#[test]
fn silence_or_an_early_exit_fails_without_hanging() {
    let (silent, _) = talk(vec![Some(json!({"id":1,"result":{}})), None]);
    assert!(matches!(&silent, Outcome::Failed { message, retry_after: None } if message.contains("10 segundos")), "{silent:?}");
    let (ended, _) = talk(vec![Some(json!({"id":1,"result":{}}))]);
    assert!(matches!(ended, Outcome::Failed { .. }), "{ended:?}");
    let (broken, _) = talk(vec![Some(json!({"id":1,"error":{"code":-1,"message":"boom"}}))]);
    assert!(matches!(&broken, Outcome::Failed { message, .. } if message.contains("boom")), "{broken:?}");
}
