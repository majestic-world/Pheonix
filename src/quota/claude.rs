//! Claude limits, read with an OAuth login that is already on this machine: Claude Code's,
//! or Oh My Pi's while Claude Code's has expired. The token stays in memory for one request
//! to Anthropic and is never logged, shown, saved or renewed.
use super::{Outcome, Reading, Window, WindowKind};
use serde::Deserialize;
use serde_json::Value;
use std::{
    ffi::OsString,
    fmt,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, SystemTime},
};
use rusqlite::{Connection, OpenFlags};
use ureq::{Agent, tls::{RootCerts, TlsConfig, TlsProvider}};

#[cfg(test)]
mod tests;

const USAGE: &str = "https://api.anthropic.com/api/oauth/usage";
/// Largest reply accepted; a real one is a few KiB.
const LIMIT: usize = 64 * 1024;
/// When a throttled reply names no wait.
const THROTTLED: Duration = Duration::from_secs(15 * 60);
const RENEW: &str = "Abra o Claude Code ou o Oh My Pi para renovar o login.";

/// The access token, opaque to diagnostics.
struct Token(String);

impl fmt::Debug for Token {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Token(…)")
    }
}

/// One Anthropic OAuth login found on this machine.
#[derive(Debug)]
struct Login {
    token: Token,
    expires: Option<SystemTime>,
    plan: Option<String>,
    account: Option<String>,
}

impl Login {
    fn valid(&self, now: SystemTime) -> bool {
        self.expires.is_none_or(|at| at > now)
    }
}

/// `configured`, else `default` inside the user profile: `CLAUDE_CONFIG_DIR` or `.claude`
/// for Claude Code, `PI_CODING_AGENT_DIR` or `.omp\agent` for Oh My Pi.
fn config_dir(cwd: &Path, configured: Option<OsString>, profile: Option<OsString>, default: &str) -> Option<PathBuf> {
    match configured.filter(|dir| !dir.is_empty()) {
        Some(dir) => Some(cwd.join(dir)),
        None => profile.filter(|dir| !dir.is_empty()).map(|dir| cwd.join(dir).join(default)),
    }
}

/// An absent expiry is allowed, but an out-of-range expiry invalidates the login.
fn expiry(ms: Option<u64>) -> Option<Option<SystemTime>> {
    match ms {
        Some(ms) => Some(Some(SystemTime::UNIX_EPOCH.checked_add(Duration::from_millis(ms))?)),
        None => Some(None),
    }
}

/// The login Claude Code keeps in `.credentials.json`, expired or not.
fn claude_code(dir: &Path) -> Option<Login> {
    #[derive(Deserialize)]
    struct File {
        #[serde(rename = "claudeAiOauth")]
        oauth: Option<OAuth>,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct OAuth {
        access_token: Option<String>,
        /// Milliseconds since the Unix epoch.
        expires_at: Option<u64>,
        subscription_type: Option<String>,
        account_uuid: Option<String>,
    }
    let text = std::fs::read(dir.join(".credentials.json")).ok()?;
    let oauth = serde_json::from_slice::<File>(&text).ok()?.oauth?;
    let plan = oauth.subscription_type.filter(|plan| !plan.is_empty()).map(|plan| {
        let mut letters = plan.chars();
        letters.next().map(|first| first.to_uppercase().chain(letters).collect()).unwrap_or_default()
    });
    Some(Login {
        token: Token(oauth.access_token.filter(|token| !token.is_empty())?),
        expires: expiry(oauth.expires_at)?,
        plan,
        account: oauth.account_uuid,
    })
}

/// Oh My Pi's Anthropic OAuth logins in its `agent.db`, newest first. Disabled rows and
/// rows Oh My Pi encrypted are skipped; an unreadable database yields none.
fn omp(dir: &Path) -> Vec<Login> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct OAuth {
        access: Option<String>,
        /// Milliseconds since the Unix epoch.
        expires: Option<u64>,
        account_id: Option<String>,
    }
    let path = dir.join("agent.db");
    // Read-only: Oh My Pi owns the file and keeps it in WAL mode while it runs.
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let Ok(db) = Connection::open_with_flags(&path, flags) else { return Vec::new() };
    let _ = db.busy_timeout(Duration::from_secs(1));
    let rows = db.prepare(
        "SELECT data FROM auth_credentials WHERE provider = 'anthropic' AND credential_type = 'oauth'
         AND disabled_cause IS NULL AND salt IS NULL ORDER BY updated_at DESC",
    ).and_then(|mut query| query.query_map([], |row| row.get::<_, String>(0))?.collect::<Result<Vec<_>, _>>());
    rows.unwrap_or_default().iter().filter_map(|data| {
        let oauth = serde_json::from_str::<OAuth>(data).ok()?;
        Some(Login {
            token: Token(oauth.access.filter(|token| !token.is_empty())?),
            expires: expiry(oauth.expires)?,
            plan: None,
            account: oauth.account_id,
        })
    }).collect()
}

/// Claude Code's login while it is valid; else a valid Oh My Pi login, which takes Claude
/// Code's plan when both are the same account.
fn choose(
    claude: Option<Login>, omp: impl FnOnce() -> Result<Vec<Login>, Outcome>, now: SystemTime,
) -> Result<(Login, bool), Outcome> {
    let expired = match claude {
        Some(login) if login.valid(now) => return Ok((login, false)),
        expired => expired,
    };
    match (omp()?.into_iter().find(|login| login.valid(now)), expired) {
        (Some(mut fallback), Some(expired)) => {
            if fallback.account.is_some() && fallback.account == expired.account {
                fallback.plan = expired.plan;
            }
            Ok((fallback, true))
        }
        (Some(fallback), None) => Ok((fallback, true)),
        (None, Some(_)) => Err(Outcome::SignedOut(Some(RENEW.into()))),
        (None, None) => Err(Outcome::SignedOut(None)),
    }
}

/// Blocking; call on a worker.
pub(crate) fn query(cwd: &Path, cancelled: &AtomicBool) -> Outcome {
    let cancelled = || cancelled.load(Ordering::Relaxed);
    if cancelled() { return Outcome::Cancelled; }
    let profile = || std::env::var_os("USERPROFILE");
    let claude = config_dir(cwd, std::env::var_os("CLAUDE_CONFIG_DIR"), profile(), ".claude")
        .and_then(|dir| claude_code(&dir));
    let fallback = || {
        if cancelled() { return Err(Outcome::Cancelled); }
        Ok(config_dir(cwd, std::env::var_os("PI_CODING_AGENT_DIR"), profile(), ".omp\\agent")
            .map_or_else(Vec::new, |dir| omp(&dir)))
    };
    let login = choose(claude, fallback, SystemTime::now());
    if cancelled() { return Outcome::Cancelled; }
    let (login, fallback) = match login {
        Ok(login) => login,
        Err(outcome) => return outcome,
    };
    let agent: Agent = Agent::config_builder()
        .https_only(true)
        .tls_config(TlsConfig::builder().provider(TlsProvider::NativeTls).root_certs(RootCerts::PlatformVerifier).build())
        // The token must never follow a redirect to another host.
        .max_redirects(0)
        .max_redirects_will_error(true)
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(10)))
        .user_agent(concat!("Phoenix-IDE/", env!("CARGO_PKG_VERSION")))
        .build()
        .into();
    if cancelled() { return Outcome::Cancelled; }
    let response = agent.get(USAGE)
        .header("Authorization", &format!("Bearer {}", login.token.0))
        .header("anthropic-beta", "oauth-2025-04-20")
        .call();
    drop(login.token);
    let mut response = match response {
        Ok(response) => response,
        Err(_) if cancelled() => return Outcome::Cancelled,
        // The error names the host at most, never the request headers.
        Err(error) => return Outcome::Failed { message: format!("Não foi possível falar com o Claude: {error}"), retry_after: None },
    };
    let status = response.status().as_u16();
    if status == 429 {
        // The provider's pause applies even if the preference changed in flight.
        let retry_after = response.headers().get("retry-after").and_then(|v| v.to_str().ok());
        return interpret(status, retry_after, &[], SystemTime::now());
    }
    if cancelled() { return Outcome::Cancelled; }
    if status != 200 {
        return interpret(status, None, &[], SystemTime::now());
    }
    let body = response.body_mut().with_config().limit(LIMIT as u64 + 1).read_to_vec().unwrap_or_default();
    if cancelled() { return Outcome::Cancelled; }
    match interpret(status, None, &body, SystemTime::now()) {
        Outcome::Ready(mut reading) => {
            reading.plan = login.plan;
            if fallback { Outcome::ReadyClaudeFallback(reading) } else { Outcome::Ready(reading) }
        }
        outcome => outcome,
    }
}

/// The window a usage key names; other keys (`seven_day_cowork`…) are internal buckets.
fn window_kind(key: &str) -> Option<WindowKind> {
    match key {
        "five_hour" => Some(WindowKind::FiveHour),
        "seven_day" => Some(WindowKind::Weekly),
        "seven_day_opus" => Some(WindowKind::WeeklyModel("Opus")),
        "seven_day_sonnet" => Some(WindowKind::WeeklyModel("Sonnet")),
        _ => None,
    }
}

/// What a reply of the usage endpoint means.
fn interpret(status: u16, retry_after: Option<&str>, body: &[u8], now: SystemTime) -> Outcome {
    let failed = |message: String| Outcome::Failed { message, retry_after: None };
    match status {
        200 => {}
        401 => return Outcome::SignedOut(Some(RENEW.into())),
        404 => return Outcome::Unavailable("O Claude não informa limites para esta conta.".into()),
        429 => return Outcome::Failed {
            message: "O Claude limitou as consultas de uso.".into(),
            retry_after: Some(retry_after.and_then(|value| wait(value.trim_matches([' ', '\t']), now)).unwrap_or(THROTTLED)),
        },
        code => return failed(format!("O Claude respondeu {code}.")),
    }
    let parsed = (body.len() <= LIMIT).then(|| serde_json::from_slice::<Value>(body).ok()).flatten();
    let Some(usage) = parsed.as_ref().and_then(Value::as_object) else {
        return failed("Resposta inesperada do Claude.".into());
    };
    let windows = usage.iter().filter_map(|(key, window)| Some(Window {
        kind: window_kind(key)?,
        // Already a percentage, not a fraction.
        used: window["utilization"].as_f64()? as f32,
        resets_at: window["resets_at"].as_str().and_then(timestamp),
    })).collect();
    let mut reading = Reading::default();
    reading.merge(Reading { plan: None, credits: None, windows });
    Outcome::Ready(reading)
}

/// A `Retry-After` value: delay seconds or an HTTP date (RFC 9110).
fn wait(value: &str, now: SystemTime) -> Option<Duration> {
    if !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit()) {
        return Some(Duration::from_secs(value.parse().ok()?));
    }
    // IMF-fixdate, the form servers send: `Sun, 06 Nov 1994 08:49:37 GMT`.
    if value.len() != 29 || !value.is_ascii() || &value[3..5] != ", " || &value[7..8] != " "
        || &value[11..12] != " " || &value[16..17] != " " || &value[19..20] != ":"
        || &value[22..23] != ":" || &value[25..] != " GMT"
    {
        return None;
    }
    const WEEKDAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let weekday = WEEKDAYS.iter().position(|&d| d == &value[..3])? as i64;
    let month = MONTHS.iter().position(|&m| m == &value[8..11])? as i64 + 1;
    let digits = |start: usize, end: usize| decimal(value.get(start..end)?);
    let days = civil_days(digits(12, 16)?, month, digits(5, 7)?)?;
    if (days + 3).rem_euclid(7) != weekday {
        return None;
    }
    let (hour, minute, second) = (digits(17, 19)?, digits(20, 22)?, digits(23, 25)?);
    // SystemTime cannot represent leap seconds; use the following midnight.
    let at = if (hour, minute, second) == (23, 59, 60) {
        utc(days + 1, 0, 0, 0, 0)?
    } else {
        utc(days, hour, minute, second, 0)?
    };
    Some(at.duration_since(now).unwrap_or_default())
}

fn decimal(text: &str) -> Option<i64> {
    if !text.bytes().all(|b| b.is_ascii_digit()) { return None; }
    text.parse().ok()
}

/// An RFC 3339 instant such as `2026-12-10T15:30:00.110968+00:00`, to the second.
fn timestamp(text: &str) -> Option<SystemTime> {
    let number = |start: usize, end: usize| decimal(text.get(start..end)?);
    let bytes = text.as_bytes();
    if bytes.len() < 20 || bytes[4] != b'-' || bytes[7] != b'-' || !matches!(bytes[10], b'T' | b't' | b' ')
        || bytes[13] != b':' || bytes[16] != b':' {
        return None;
    }
    let days = civil_days(number(0, 4)?, number(5, 7)?, number(8, 10)?)?;
    let (hour, minute, second) = (number(11, 13)?, number(14, 16)?, number(17, 19)?);
    let mut rest = &text[19..];
    if let Some(fraction) = rest.strip_prefix('.') {
        rest = fraction.trim_start_matches(|c: char| c.is_ascii_digit());
        if rest.len() == fraction.len() { return None; }
    }
    let offset = match rest {
        "Z" | "z" => 0,
        _ if rest.len() == 6 && rest.as_bytes()[3] == b':' => {
            let sign = match rest.as_bytes()[0] { b'+' => 1, b'-' => -1, _ => return None };
            let hours = decimal(rest.get(1..3)?)?;
            let minutes = decimal(rest.get(4..6)?)?;
            if hours > 23 || minutes > 59 { return None; }
            sign * (hours * 3600 + minutes * 60)
        }
        _ => return None,
    };
    utc(days, hour, minute, second, offset)
}

/// Days from 1970-01-01 to a valid Gregorian date (Howard Hinnant's algorithm).
fn civil_days(year: i64, month: i64, day: i64) -> Option<i64> {
    let last = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) => 29,
        2 => 28,
        _ => return None,
    };
    if !(1..=last).contains(&day) { return None; }
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some(era * 146_097 + doe - 719_468)
}

fn utc(days: i64, hour: i64, minute: i64, second: i64, offset: i64) -> Option<SystemTime> {
    if hour > 23 || minute > 59 || second > 59 { return None; }
    let seconds = days * 86_400 + hour * 3600 + minute * 60 + second - offset;
    let distance = Duration::from_secs(seconds.unsigned_abs());
    if seconds < 0 { SystemTime::UNIX_EPOCH.checked_sub(distance) }
    else { SystemTime::UNIX_EPOCH.checked_add(distance) }
}

/// The `rate_limit_info` of a `rate_limit_event` from Claude Code's stream: the limiting
/// window at the top, every window in `unifiedWindows` on newer CLIs. Utilization is a
/// fraction here; reset times are Unix seconds.
pub(crate) fn live(info: &Value) -> Option<Reading> {
    let window = |name: &str, value: &Value| Some(Window {
        kind: window_kind(name)?,
        used: (value["utilization"].as_f64()? * 100.) as f32,
        resets_at: value["resetsAt"].as_u64().and_then(|s| SystemTime::UNIX_EPOCH.checked_add(Duration::from_secs(s))),
    });
    let top = info["rateLimitType"].as_str().and_then(|name| window(name, info));
    let unified = info["unifiedWindows"].as_object().into_iter().flatten()
        .filter_map(|(name, value)| window(name, value));
    let mut reading = Reading::default();
    reading.merge(Reading { plan: None, credits: None, windows: top.into_iter().collect() });
    reading.merge(Reading { plan: None, credits: None, windows: unified.collect() });
    (!reading.windows.is_empty()).then_some(reading)
}
