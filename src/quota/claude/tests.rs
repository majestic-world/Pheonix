use super::*;
use crate::quota::{Outcome, Reading, Window, WindowKind};
use serde_json::json;
use std::{fs, time::{Duration, SystemTime}};

/// 2026-12-10 10:30:00 UTC.
const NOW: u64 = 1_796_898_600;

fn at(seconds: u64) -> Option<SystemTime> {
    Some(SystemTime::UNIX_EPOCH + Duration::from_secs(seconds))
}

#[test]
fn the_usage_reply_reads_percentages_and_only_named_model_windows() {
    let body = json!({
        "five_hour":{"utilization":12.0,"resets_at":"2026-12-10T15:30:00.110968+00:00"},
        "seven_day":{"utilization":31.5,"resets_at":"2026-12-15T01:00:00Z"},
        "seven_day_opus":{"utilization":80.0,"resets_at":null},
        "seven_day_sonnet":null,
        "seven_day_cowork":{"utilization":3.0,"resets_at":null},
        "extra_usage":{"utilization":null}
    }).to_string();
    let now = at(NOW).unwrap();
    assert_eq!(interpret(200, None, body.as_bytes(), now), Outcome::Ready(Reading { plan: None, windows: vec![
        Window { kind: WindowKind::FiveHour, used: 12., resets_at: at(1_796_916_600) },
        Window { kind: WindowKind::Weekly, used: 31.5, resets_at: at(1_797_296_400) },
        Window { kind: WindowKind::WeeklyModel("Opus"), used: 80., resets_at: None },
    ] }), "utilization is already a percentage, and internal names stay out");
    assert_eq!(interpret(200, None, br#"{"five_hour":null,"seven_day":null}"#, now), Outcome::Ready(Reading::default()));
}

#[test]
fn refusals_map_to_states_and_honour_the_requested_wait() {
    let now = at(NOW).unwrap();
    assert!(matches!(interpret(401, None, b"", now), Outcome::SignedOut(Some(_))));
    assert!(matches!(interpret(404, None, b"", now), Outcome::Unavailable(_)));
    for (header, wait) in [
        (Some("120"), 120),
        (Some("Thu, 10 Dec 2026 11:00:00 GMT"), 30 * 60),
        (Some("Thu, 10 Dec 2026 10:00:00 GMT"), 0),
        (Some("Thu, 01 Jan 1960 00:00:00 GMT"), 0),
        (Some("Fri, 01 Jan 1960 99:00:00 GMT"), 15 * 60),
        (Some("Thu, 10 Dec 99999999999999999 10:00:00 GMT"), 15 * 60),
        (Some("Thu, 10 Dec 2026 10:00 GMT"), 15 * 60),
        (None, 15 * 60),
        (Some("soon"), 15 * 60),
    ] {
        let Outcome::Failed { retry_after, .. } = interpret(429, header, b"", now) else { panic!("429 must fail") };
        assert_eq!(retry_after, Some(Duration::from_secs(wait)), "{header:?}");
    }
    assert!(matches!(interpret(500, None, b"", now), Outcome::Failed { retry_after: None, .. }));
    assert!(matches!(interpret(200, None, b"<html>", now), Outcome::Failed { .. }));
    assert!(matches!(interpret(200, None, &vec![b' '; LIMIT + 1], now), Outcome::Failed { .. }), "an oversized body is refused");
}

#[test]
fn credentials_come_from_the_claude_code_login_and_never_outlive_it() {
    let dir = tempfile::tempdir().unwrap();
    let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000);
    assert!(matches!(credentials(dir.path(), now), Err(Outcome::SignedOut(None))), "no file");
    let file = dir.path().join(".credentials.json");
    fs::write(&file, r#"{"mcpOAuth":{}}"#).unwrap();
    assert!(matches!(credentials(dir.path(), now), Err(Outcome::SignedOut(None))), "no OAuth login");
    let login = |expires_ms: u64| json!({"claudeAiOauth":{
        "accessToken":"sk-ant-oat-secret","expiresAt":expires_ms,"subscriptionType":"max"
    }}).to_string();
    fs::write(&file, login(1_800_000_000_000 - 1)).unwrap();
    assert!(matches!(&credentials(dir.path(), now), Err(Outcome::SignedOut(Some(hint))) if hint.contains("Claude Code")));
    fs::write(&file, login(1_800_000_600_000)).unwrap();
    let found = credentials(dir.path(), now).unwrap();
    assert_eq!(found.plan.as_deref(), Some("Max"));
    assert!(!format!("{found:?}").contains("secret"), "the token never shows in diagnostics");
}

#[test]
fn the_login_folder_follows_claude_config_dir() {
    assert_eq!(config_dir(Some("D:\\perfis\\claude".into()), Some("C:\\Users\\Ana".into())),
        Some(std::path::PathBuf::from("D:\\perfis\\claude")));
    assert_eq!(config_dir(None, Some("C:\\Users\\Ana".into())),
        Some(std::path::PathBuf::from("C:\\Users\\Ana\\.claude")));
    assert_eq!(config_dir(Some("".into()), None), None);
}
