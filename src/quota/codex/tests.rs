use super::*;
use crate::quota::{Outcome, Reading, Window, WindowKind};
use serde_json::{Value, json};
use std::time::{Duration, SystemTime};

/// Runs the exchange against scripted replies, answering each request id in turn.
fn talk(replies: Vec<Option<Value>>) -> (Outcome, Vec<Value>) {
    let mut sent = Vec::new();
    let lines = replies.into_iter().map(|reply| reply.map(|v| v.to_string()));
    let outcome = exchange(lines, &mut sent);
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
            "primary":{"usedPercent":31,"windowDurationMins":300,"resetsAt":1_796_917_535},
            "secondary":{"usedPercent":12,"windowDurationMins":10080,"resetsAt":1_797_191_987}
        }}})),
    ]);
    assert_eq!(outcome, Outcome::Ready(Reading { plan: Some("Plus".into()), windows: vec![
        Window { kind: WindowKind::FiveHour, used: 31., resets_at: at(1_796_917_535) },
        Window { kind: WindowKind::Weekly, used: 12., resets_at: at(1_797_191_987) },
    ] }));
    let methods: Vec<_> = frames.iter().map(|f| f["method"].as_str().unwrap()).collect();
    assert_eq!(methods, ["initialize", "initialized", "account/read", "account/rateLimits/read"]);
}

#[test]
fn a_weekly_only_plan_is_never_labelled_as_the_five_hour_window() {
    let snapshot = json!({"primary":{"usedPercent":40,"windowDurationMins":10080,"resetsAt":null},"secondary":null,"planType":"pro"});
    assert_eq!(reading(&snapshot), Reading { plan: Some("Pro".into()), windows: vec![
        Window { kind: WindowKind::Weekly, used: 40., resets_at: None },
    ] });
    let odd = json!({"primary":{"usedPercent":5,"windowDurationMins":1440},"secondary":{"usedPercent":9},"planType":"unknown"});
    assert_eq!(reading(&odd), Reading { plan: None, windows: vec![
        Window { kind: WindowKind::Other(1440), used: 5., resets_at: None },
    ] }, "a window of unknown length cannot be labelled and is left out");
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
fn silence_or_an_early_exit_fails_without_hanging() {
    let (silent, _) = talk(vec![Some(json!({"id":1,"result":{}})), None]);
    assert!(matches!(&silent, Outcome::Failed { message, retry_after: None } if message.contains("10 segundos")), "{silent:?}");
    let (ended, _) = talk(vec![Some(json!({"id":1,"result":{}}))]);
    assert!(matches!(ended, Outcome::Failed { .. }), "{ended:?}");
    let (broken, _) = talk(vec![Some(json!({"id":1,"error":{"code":-1,"message":"boom"}}))]);
    assert!(matches!(&broken, Outcome::Failed { message, .. } if message.contains("boom")), "{broken:?}");
}
