//! Codex limits, read from a short-lived `codex app-server` with the CLI's own login.
use super::{Credits, Outcome, Reading, Window, WindowKind};
use crate::chat::{process::{Job, PipedChild}, resolve_agent, spawn_resolved_agent};
use serde_json::{Value, json};
use std::{
    ffi::OsStr,
    io::{self, BufRead, BufReader, Read, Write},
    path::Path,
    sync::{Arc, Mutex, TryLockError, atomic::{AtomicBool, Ordering}, mpsc},
    thread,
    time::{Duration, Instant, SystemTime},
};

#[cfg(test)]
mod tests;

/// The whole conversation, from start to the last reply.
const DEADLINE: Duration = Duration::from_secs(10);
/// How quickly a preference change can interrupt the blocking wait.
const CANCEL_POLL: Duration = Duration::from_millis(20);
/// Longest line read from the server; a reply is a few KiB.
const MAX_LINE: u64 = 1024 * 1024;
const SLOTS: [&str; 2] = ["primary", "secondary"];

/// Only one standalone conversation may hold blocking process or pipe operations.
static WORKER: Mutex<()> = Mutex::new(());

/// Blocking; call on a worker. `program` is the Codex CLI the chat would start.
pub(crate) fn query(program: &OsStr, cwd: &Path, cancelled: &Arc<AtomicBool>) -> Outcome {
    let deadline = Instant::now() + DEADLINE;
    if cancelled.load(Ordering::Relaxed) { return Outcome::Cancelled; }
    let program = program.to_owned();
    let cwd = cwd.to_owned();
    let worker_cancelled = cancelled.clone();
    let (complete, result) = mpsc::sync_channel(1);
    let (running, stop) = mpsc::channel();
    // Resolution, CreateProcess and pipe writes are blocking, so none can hold
    // up the caller's deadline. The caller never joins the worker or the reaper.
    if let Err(error) = thread::Builder::new().name("codex-quota".into()).spawn(move || {
        let worker = match WORKER.try_lock() {
            Ok(worker) => worker,
            Err(TryLockError::Poisoned(error)) => error.into_inner(),
            Err(TryLockError::WouldBlock) => {
                let _ = complete.send(failed("A consulta anterior do Codex ainda não terminou.".into()));
                return;
            }
        };
        let outcome = run(&program, &cwd, &worker_cancelled, deadline, stop).unwrap_or_else(|outcome| outcome);
        drop(worker);
        let _ = complete.send(outcome);
    }) {
        return failed(format!("Não foi possível iniciar a consulta do Codex: {error}"));
    }
    let outcome = receive(result, cancelled, deadline).unwrap_or_else(|outcome| outcome);
    drop(running);
    outcome
}

fn time_left(cancelled: &AtomicBool, deadline: Instant) -> Result<Duration, Outcome> {
    if cancelled.load(Ordering::Relaxed) { return Err(Outcome::Cancelled); }
    let left = deadline.saturating_duration_since(Instant::now());
    if left.is_zero() { return Err(timed_out()); }
    Ok(left)
}

fn receive(result: mpsc::Receiver<Outcome>, cancelled: &AtomicBool, deadline: Instant) -> Result<Outcome, Outcome> {
    loop {
        let left = time_left(cancelled, deadline)?;
        let outcome = match result.recv_timeout(left.min(CANCEL_POLL)) {
            Ok(outcome) => Ok(outcome),
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => Err(failed("A consulta do Codex foi interrompida.".into())),
        };
        time_left(cancelled, deadline)?;
        return outcome;
    }
}

fn run(
    program: &OsStr, cwd: &Path, cancelled: &AtomicBool, deadline: Instant, stop: mpsc::Receiver<()>,
) -> Result<Outcome, Outcome> {
    let check = || time_left(cancelled, deadline).map(|_| ());
    check()?;
    let executable = resolve_agent(program).map_err(|error| Outcome::Unavailable(error.to_string()))?;
    check()?;
    let job = Arc::new(Job::new().map_err(|error| failed(format!("Não foi possível iniciar o Codex: {error:#}")))?);
    check()?;
    let reaper_job = job.clone();
    thread::Builder::new().name("codex-quota-reaper".into()).spawn(move || {
        // Disconnecting the sender triggers cleanup even if a pipe write is blocked.
        let _ = stop.recv();
        reaper_job.stop();
    }).map_err(|error| failed(format!("Não foi possível preparar a consulta do Codex: {error}")))?;
    let PipedChild { stdin, stdout, stderr, .. } =
        spawn_resolved_agent(["app-server"], &executable, cwd, &job, || check().is_err())
            .map_err(|error| failed(format!("{error:#}")))?;
    check()?;
    let (lines, inbox) = flume::bounded(16);
    thread::spawn(move || {
        let mut reader = BufReader::new(stdout);
        loop {
            let mut line = Vec::new();
            match (&mut reader).take(MAX_LINE).read_until(b'\n', &mut line) {
                Ok(0) | Err(_) => break,
                // A line this long is not a reply we wait for; the deadline ends the talk.
                Ok(_) if !line.ends_with(b"\n") && line.len() as u64 == MAX_LINE => break,
                // The protocol is UTF-8 JSON; anything else is not a reply.
                Ok(_) => {
                    let Ok(text) = String::from_utf8(line) else { break };
                    if lines.send(text).is_err() { break; }
                }
            }
        }
    });
    // Unread diagnostics must not fill the pipe and stall the server.
    thread::spawn(move || io::copy(&mut BufReader::new(stderr), &mut io::sink()));
    let replies = std::iter::from_fn(|| {
        // A busy stream of notifications must not outlast the deadline either.
        if check().is_err() {
            return Some(None);
        }
        match inbox.recv_deadline(deadline) {
            Ok(line) => Some(Some(line)),
            Err(flume::RecvTimeoutError::Disconnected) => None,
            Err(flume::RecvTimeoutError::Timeout) => Some(None),
        }
    });
    let mut out = io::BufWriter::new(stdin);
    Ok(exchange(replies, |frame| {
        check()?;
        send(&mut out, frame)
    }))
}

fn failed(message: String) -> Outcome {
    Outcome::Failed { message, retry_after: None }
}

fn timed_out() -> Outcome {
    failed("O Codex não respondeu em 10 segundos.".into())
}

fn malformed(method: &str) -> Outcome {
    failed(format!("Resposta inesperada do Codex para {method}."))
}

/// Talk to an app-server: each reply is a line, `None` once the deadline passed; the
/// replies end when the server exits.
fn exchange(mut replies: impl Iterator<Item = Option<String>>, mut send: impl FnMut(&Value) -> Result<(), Outcome>) -> Outcome {
    match converse(&mut replies, &mut send) {
        Ok(outcome) | Err(outcome) => outcome,
    }
}

fn converse(
    replies: &mut impl Iterator<Item = Option<String>>, send: &mut impl FnMut(&Value) -> Result<(), Outcome>,
) -> Result<Outcome, Outcome> {
    let client = json!({"clientInfo":{"name":"phoenix_ide","version":env!("CARGO_PKG_VERSION")}});
    ask(replies, send, 1, "initialize", Some(client))?;
    send(&json!({"method":"initialized"}))?;
    let result = ask(replies, send, 2, "account/read", Some(json!({})))?;
    let account = match result.get("account") {
        Some(Value::Null) => return Ok(signed_out()),
        Some(account @ Value::Object(_)) => account,
        _ => return Err(malformed("account/read")),
    };
    match account["type"].as_str() {
        Some("chatgpt") => {}
        Some("apiKey") => return Ok(Outcome::Unavailable("Conta por chave de API não informa limites".into())),
        Some(kind) if !kind.is_empty() => return Ok(Outcome::Unavailable("Esta forma de login do Codex não informa limites".into())),
        _ => return Err(malformed("account/read")),
    }
    let method = "account/rateLimits/read";
    let limits = ask(replies, send, 3, method, None)?;
    let snapshot = limits.get("rateLimits").filter(|value| value.is_object())
        .ok_or_else(|| malformed(method))?;
    let windows = parsed_windows(snapshot).collect::<Result<_, _>>().map_err(|()| malformed(method))?;
    let mut reading = reading_with_windows(snapshot, windows);
    if reading.plan.is_none() {
        reading.plan = plan(&account["planType"]);
    }
    Ok(Outcome::Ready(reading))
}

fn send(out: &mut impl Write, frame: &Value) -> Result<(), Outcome> {
    writeln!(out, "{frame}").and_then(|()| out.flush())
        .map_err(|error| failed(format!("Falha ao falar com o Codex: {error}")))
}

/// Send a request and wait for its reply, skipping notifications and server requests.
fn ask(
    replies: &mut impl Iterator<Item = Option<String>>, send: &mut impl FnMut(&Value) -> Result<(), Outcome>,
    id: u64, method: &str, params: Option<Value>,
) -> Result<Value, Outcome> {
    let mut frame = json!({"id":id,"method":method});
    if let Some(params) = params {
        frame["params"] = params;
    }
    send(&frame)?;
    loop {
        let line = match replies.next() {
            Some(Some(line)) => line,
            Some(None) => return Err(timed_out()),
            None => return Err(failed("O Codex encerrou antes de responder.".into())),
        };
        let Ok(Value::Object(mut reply)) = serde_json::from_str(&line) else { continue };
        if !reply.get("id").is_some_and(|value| value.as_u64() == Some(id)) || reply.contains_key("method") { continue; }
        if let Some(error) = reply.get("error") {
            if reply.contains_key("result") { return Err(malformed(method)); }
            return Err(rejected(method, error));
        }
        return reply.remove("result").filter(Value::is_object).ok_or_else(|| malformed(method));
    }
}

fn signed_out() -> Outcome {
    Outcome::SignedOut(Some("Entre no Codex pelo terminal com `codex login`.".into()))
}

fn rejected(method: &str, error: &Value) -> Outcome {
    let (Some(code), Some(message)) = (error["code"].as_i64(), error["message"].as_str()) else {
        return malformed(method);
    };
    // The rate-limit read answers -32600 when no ChatGPT login is active.
    let auth = code == -32600 && method == "account/rateLimits/read";
    if auth || message.contains("authentication") {
        signed_out()
    } else {
        failed(format!("O Codex recusou a consulta: {message}"))
    }
}

/// A live notification may omit windows; a malformed slot does not discard its siblings.
pub(crate) fn reading(snapshot: &Value) -> Reading {
    reading_with_windows(snapshot, parsed_windows(snapshot).filter_map(Result::ok).collect())
}

fn reading_with_windows(snapshot: &Value, windows: Vec<Window>) -> Reading {
    let mut reading = Reading::default();
    reading.merge(Reading { plan: plan(&snapshot["planType"]), credits: credits(&snapshot["credits"]), windows });
    reading
}

fn credits(value: &Value) -> Option<Credits> {
    if value["unlimited"] == true { return Some(Credits::Unlimited); }
    if value["hasCredits"] == false { return Some(Credits::Balance(0.)); }
    let balance = &value["balance"];
    if balance.is_null() {
        return (value["hasCredits"] == true).then_some(Credits::Available);
    }
    let amount = balance.as_f64().or_else(|| balance.as_str()?.trim().parse().ok())?;
    (amount.is_finite() && amount >= 0.).then_some(Credits::Balance(amount))
}

fn parsed_windows(snapshot: &Value) -> impl Iterator<Item = Result<Window, ()>> + '_ {
    SLOTS.into_iter().filter_map(move |slot| parse_window(&snapshot[slot]).transpose())
}

fn parse_window(window: &Value) -> Result<Option<Window>, ()> {
    if window.is_null() { return Ok(None); }
    let used = window["usedPercent"].as_f64().ok_or(())? as f32;
    let duration = &window["windowDurationMins"];
    if duration.is_null() { return Ok(None); }
    let minutes = duration.as_u64().and_then(|minutes| u32::try_from(minutes).ok()).ok_or(())?;
    // The slots are positions, not kinds: a weekly-only plan reports it as primary.
    let kind = match minutes {
        300 => WindowKind::FiveHour,
        10080 => WindowKind::Weekly,
        minutes => WindowKind::Other(minutes),
    };
    let resets_at = window["resetsAt"].as_u64().and_then(|s| SystemTime::UNIX_EPOCH.checked_add(Duration::from_secs(s)));
    Ok(Some(Window { kind, used, resets_at }))
}

/// "plus" → "Plus", "edu_plus" → "Edu Plus".
fn plan(value: &Value) -> Option<String> {
    let id = value.as_str().filter(|id| !id.is_empty() && *id != "unknown")?;
    Some(id.split('_').map(|word| {
        let mut letters = word.chars();
        letters.next().map(|first| first.to_uppercase().chain(letters).collect::<String>()).unwrap_or_default()
    }).collect::<Vec<_>>().join(" "))
}
