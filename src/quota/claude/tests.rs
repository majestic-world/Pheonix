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

fn login(token: &str, expires: u64, plan: Option<&str>, account: Option<&str>) -> Login {
    Login {
        token: Token(token.into()),
        expires: at(expires),
        plan: plan.map(Into::into),
        account: account.map(Into::into),
    }
}

#[test]
fn the_claude_code_login_is_read_with_its_plan_account_and_expiry() {
    let dir = tempfile::tempdir().unwrap();
    assert!(claude_code(dir.path()).is_none(), "no file");
    let file = dir.path().join(".credentials.json");
    fs::write(&file, r#"{"mcpOAuth":{}}"#).unwrap();
    assert!(claude_code(dir.path()).is_none(), "no OAuth login");
    fs::write(&file, json!({"claudeAiOauth":{
        "accessToken":"sk-ant-oat-secret","expiresAt":1_800_000_600_000_u64,"subscriptionType":"max","accountUuid":"acc-1"
    }}).to_string()).unwrap();
    let found = claude_code(dir.path()).unwrap();
    assert_eq!(found.plan.as_deref(), Some("Max"));
    assert_eq!(found.account.as_deref(), Some("acc-1"));
    assert_eq!(found.expires, at(1_800_000_600));
    assert!(!format!("{found:?}").contains("secret"), "the token never shows in diagnostics");
}

#[test]
fn an_expired_claude_code_login_falls_back_to_the_oh_my_pi_login() {
    let now = at(1_800_000_000).unwrap();
    let fresh = || login("cc", 1_800_000_600, Some("Max"), Some("acc-1"));
    let chosen = choose(Some(fresh()), || panic!("Oh My Pi is read only when needed"), now).unwrap();
    assert_eq!(chosen.token.0, "cc");

    let expired = || login("cc", 1_799_999_999, Some("Max"), Some("acc-1"));
    let chosen = choose(Some(expired()), || vec![login("omp", 1_800_003_600, None, Some("acc-1"))], now).unwrap();
    assert_eq!((chosen.token.0.as_str(), chosen.plan.as_deref()), ("omp", Some("Max")), "same account keeps the plan");
    let chosen = choose(Some(expired()), || vec![login("other", 1_800_003_600, None, Some("acc-2"))], now).unwrap();
    assert_eq!((chosen.token.0.as_str(), chosen.plan), ("other", None), "another account's plan is unknown");
    let chosen = choose(None, || vec![
        login("stale", 1_799_000_000, None, None), login("live", 1_800_003_600, None, None),
    ], now).unwrap();
    assert_eq!(chosen.token.0, "live", "only a login that has not expired");

    assert!(matches!(&choose(Some(expired()), Vec::new, now), Err(Outcome::SignedOut(Some(hint))) if hint.contains("Claude Code")));
    assert!(matches!(choose(None, Vec::new, now), Err(Outcome::SignedOut(None))));
}

#[test]
fn the_oh_my_pi_logins_are_its_usable_anthropic_oauth_rows_newest_first() {
    let dir = tempfile::tempdir().unwrap();
    assert!(omp(dir.path()).is_empty(), "no database");
    let db = rusqlite::Connection::open(dir.path().join("agent.db")).unwrap();
    db.execute_batch("CREATE TABLE auth_credentials (id INTEGER PRIMARY KEY, provider TEXT NOT NULL,
        credential_type TEXT NOT NULL, data TEXT NOT NULL, disabled_cause TEXT, identity_key TEXT,
        created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL, salt TEXT);").unwrap();
    let row = |provider: &str, kind: &str, data: Value, disabled: Option<&str>, salt: Option<&str>, updated: i64| {
        db.execute("INSERT INTO auth_credentials (provider, credential_type, data, disabled_cause, created_at, updated_at, salt)
            VALUES (?1, ?2, ?3, ?4, 0, ?5, ?6)", rusqlite::params![provider, kind, data.to_string(), disabled, updated, salt]).unwrap();
    };
    let oauth = |access: &str| json!({"access":access,"refresh":"r","expires":1_800_003_600_000_u64,"accountId":"acc-1"});
    row("anthropic", "oauth", oauth("older"), None, None, 1);
    row("anthropic", "oauth", oauth("newer"), None, None, 2);
    row("anthropic", "oauth", oauth("disabled"), Some("revoked"), None, 3);
    row("anthropic", "oauth", oauth("encrypted"), None, Some("salt"), 4);
    row("anthropic", "api_key", json!({"key":"sk"}), None, None, 5);
    row("openai-codex", "oauth", oauth("codex"), None, None, 6);
    row("anthropic", "oauth", json!({"refresh":"r"}), None, None, 7);
    drop(db);
    let logins = omp(dir.path());
    let tokens: Vec<_> = logins.iter().map(|l| l.token.0.as_str()).collect();
    assert_eq!(tokens, ["newer", "older"]);
    assert_eq!(logins[0].expires, at(1_800_003_600));
    assert_eq!(logins[0].account.as_deref(), Some("acc-1"));
}

#[test]
fn the_login_folders_follow_their_environment_variables() {
    let profile = || Some("C:\\Users\\Ana".into());
    assert_eq!(config_dir(Some("D:\\perfis\\claude".into()), profile(), ".claude"),
        Some(std::path::PathBuf::from("D:\\perfis\\claude")));
    assert_eq!(config_dir(None, profile(), ".claude"), Some(std::path::PathBuf::from("C:\\Users\\Ana\\.claude")));
    assert_eq!(config_dir(None, profile(), ".omp\\agent"), Some(std::path::PathBuf::from("C:\\Users\\Ana\\.omp\\agent")));
    assert_eq!(config_dir(Some("".into()), None, ".claude"), None);
}
