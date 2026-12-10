//! Claude limits, read with the OAuth login of Claude Code. The token stays in memory for
//! one request to Anthropic and is never logged, shown or saved.
use super::{Outcome, Reading, Window, WindowKind};
use serde::Deserialize;
use serde_json::Value;
use std::{
    ffi::OsString,
    fmt,
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};
use ureq::{Agent, tls::{RootCerts, TlsConfig, TlsProvider}};

#[cfg(test)]
mod tests;

const USAGE: &str = "https://api.anthropic.com/api/oauth/usage";
/// Largest reply accepted; a real one is a few KiB.
const LIMIT: usize = 64 * 1024;
/// When a throttled reply names no wait.
const THROTTLED: Duration = Duration::from_secs(15 * 60);
const RENEW: &str = "Abra o Claude Code para renovar o login.";

/// The access token, opaque to diagnostics.
struct Token(String);

impl fmt::Debug for Token {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Token(…)")
    }
}

#[derive(Debug)]
struct Credentials {
    token: Token,
    plan: Option<String>,
}

/// Where Claude Code keeps its login: `CLAUDE_CONFIG_DIR`, else `.claude` in the profile.
fn config_dir(configured: Option<OsString>, profile: Option<OsString>) -> Option<PathBuf> {
    match configured.filter(|dir| !dir.is_empty()) {
        Some(dir) => Some(dir.into()),
        None => profile.filter(|dir| !dir.is_empty()).map(|dir| PathBuf::from(dir).join(".claude")),
    }
}

fn credentials(dir: &Path, now: SystemTime) -> Result<Credentials, Outcome> {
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
    }
    let signed_out = || Outcome::SignedOut(None);
    let text = std::fs::read(dir.join(".credentials.json")).map_err(|_| signed_out())?;
    let oauth = serde_json::from_slice::<File>(&text).ok().and_then(|file| file.oauth).ok_or_else(signed_out)?;
    let token = oauth.access_token.filter(|token| !token.is_empty()).ok_or_else(signed_out)?;
    let expires = oauth.expires_at.map(|ms| SystemTime::UNIX_EPOCH + Duration::from_millis(ms));
    if expires.is_some_and(|at| at <= now) {
        return Err(Outcome::SignedOut(Some(RENEW.into())));
    }
    let plan = oauth.subscription_type.filter(|plan| !plan.is_empty()).map(|plan| {
        let mut letters = plan.chars();
        letters.next().map(|first| first.to_uppercase().chain(letters).collect()).unwrap_or_default()
    });
    Ok(Credentials { token: Token(token), plan })
}

/// Blocking; call on a worker.
pub(crate) fn query() -> Outcome {
    let Some(dir) = config_dir(std::env::var_os("CLAUDE_CONFIG_DIR"), std::env::var_os("USERPROFILE")) else {
        return Outcome::SignedOut(None);
    };
    let credentials = match credentials(&dir, SystemTime::now()) {
        Ok(credentials) => credentials,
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
    let response = agent.get(USAGE)
        .header("Authorization", &format!("Bearer {}", credentials.token.0))
        .header("anthropic-beta", "oauth-2025-04-20")
        .call();
    drop(credentials.token);
    let mut response = match response {
        Ok(response) => response,
        // The error names the host at most, never the request headers.
        Err(error) => return Outcome::Failed { message: format!("Não foi possível falar com o Claude: {error}"), retry_after: None },
    };
    let status = response.status().as_u16();
    let retry_after = response.headers().get("retry-after").and_then(|v| v.to_str().ok()).map(str::to_owned);
    let body = response.body_mut().with_config().limit(LIMIT as u64 + 1).read_to_vec().unwrap_or_default();
    match interpret(status, retry_after.as_deref(), &body, SystemTime::now()) {
        Outcome::Ready(mut reading) => {
            reading.plan = credentials.plan;
            Outcome::Ready(reading)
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
            retry_after: Some(retry_after.and_then(|value| wait(value.trim(), now)).unwrap_or(THROTTLED)),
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
    reading.merge(Reading { plan: None, windows });
    Outcome::Ready(reading)
}

/// A `Retry-After` value: delay seconds or an HTTP date (RFC 9110).
fn wait(value: &str, now: SystemTime) -> Option<Duration> {
    if let Ok(seconds) = value.parse() {
        return Some(Duration::from_secs(seconds));
    }
    // IMF-fixdate, the form servers send: `Sun, 06 Nov 1994 08:49:37 GMT`.
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let [_, day, month, year, time, "GMT"] = value.split_ascii_whitespace().collect::<Vec<_>>()[..] else {
        return None;
    };
    let month = MONTHS.iter().position(|&m| m == month)? as i64 + 1;
    let [hour, minute, second] = time.split(':').collect::<Vec<_>>()[..] else { return None };
    let digits = |text: &str, width: usize| {
        (text.len() == width && text.bytes().all(|b| b.is_ascii_digit())).then(|| text.parse::<i64>().ok()).flatten()
    };
    let year = digits(year, 4)?;
    let (day, hour, minute, second) = (digits(day, 2)?, digits(hour, 2)?, digits(minute, 2)?, digits(second, 2)?);
    // Only a well-formed date in the past means no wait left.
    if year < 1970 && civil(1970, month, day, hour, minute, second, 0).is_some() {
        return Some(Duration::ZERO);
    }
    let at = civil(year, month, day, hour, minute, second, 0)?;
    Some(at.duration_since(now).unwrap_or_default())
}

/// An RFC 3339 instant such as `2026-12-10T15:30:00.110968+00:00`, to the second.
fn timestamp(text: &str) -> Option<SystemTime> {
    let number = |range: std::ops::Range<usize>| text.get(range)?.parse::<i64>().ok();
    let bytes = text.as_bytes();
    if bytes.len() < 20 || bytes[4] != b'-' || bytes[7] != b'-' || !matches!(bytes[10], b'T' | b't' | b' ')
        || bytes[13] != b':' || bytes[16] != b':' {
        return None;
    }
    let (year, month, day) = (number(0..4)?, number(5..7)?, number(8..10)?);
    let (hour, minute, second) = (number(11..13)?, number(14..16)?, number(17..19)?);
    let mut rest = &text[19..];
    if let Some(fraction) = rest.strip_prefix('.') {
        rest = fraction.trim_start_matches(|c: char| c.is_ascii_digit());
    }
    let offset = match rest {
        "Z" | "z" => 0,
        _ if rest.len() == 6 && rest.as_bytes()[3] == b':' => {
            let sign = match rest.as_bytes()[0] { b'+' => 1, b'-' => -1, _ => return None };
            sign * (rest[1..3].parse::<i64>().ok()? * 3600 + rest[4..6].parse::<i64>().ok()? * 60)
        }
        _ => return None,
    };
    civil(year, month, day, hour, minute, second, offset)
}

/// A UTC instant from a civil date and time east of UTC by `offset` seconds.
fn civil(year: i64, month: i64, day: i64, hour: i64, minute: i64, second: i64, offset: i64) -> Option<SystemTime> {
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    // Days from 1970-01-01 to the civil date (Howard Hinnant's algorithm).
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    let seconds = days * 86_400 + hour * 3600 + minute * 60 + second - offset;
    Some(SystemTime::UNIX_EPOCH + Duration::from_secs(u64::try_from(seconds).ok()?))
}

/// The `rate_limit_info` of a `rate_limit_event` from Claude Code's stream: the limiting
/// window at the top, every window in `unifiedWindows` on newer CLIs. Utilization is a
/// fraction here; reset times are Unix seconds.
pub(crate) fn live(info: &Value) -> Option<Reading> {
    let window = |name: &str, value: &Value| Some(Window {
        kind: window_kind(name)?,
        used: (value["utilization"].as_f64()? * 100.) as f32,
        resets_at: value["resetsAt"].as_u64().map(|s| SystemTime::UNIX_EPOCH + Duration::from_secs(s)),
    });
    let top = info["rateLimitType"].as_str().and_then(|name| window(name, info));
    let unified = info["unifiedWindows"].as_object().into_iter().flatten()
        .filter_map(|(name, value)| window(name, value));
    let mut reading = Reading::default();
    reading.merge(Reading { plan: None, windows: top.into_iter().collect() });
    reading.merge(Reading { plan: None, windows: unified.collect() });
    (!reading.windows.is_empty()).then_some(reading)
}
