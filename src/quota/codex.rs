//! Codex limits, read from a short-lived `codex app-server` with the CLI's own login.
use super::{Outcome, Reading, Window, WindowKind};
use serde_json::{Value, json};
use std::{
    ffi::OsStr,
    io::{BufRead, BufReader, Read, Write},
    path::PathBuf,
    thread,
    time::{Duration, Instant, SystemTime},
};

#[cfg(test)]
mod tests;

/// The whole conversation, from start to the last reply.
const DEADLINE: Duration = Duration::from_secs(10);
/// Longest line read from the server; a reply is a few KiB.
const MAX_LINE: u64 = 1024 * 1024;

/// Blocking; call on a worker. `program` is the Codex CLI the chat would start.
pub(crate) fn query(program: &OsStr) -> Outcome {
    if which::which(program).is_err() {
        return Outcome::Unavailable("Codex não encontrado. Confira Preferências → Agentes → Agentes e ferramentas.".into());
    }
    let cwd = std::env::var_os("USERPROFILE").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    let job = match crate::chat::process::Job::new() {
        Ok(job) => job,
        Err(error) => return failed(format!("Não foi possível iniciar o Codex: {error:#}")),
    };
    let child = match crate::chat::spawn_agent(["app-server"], program, &cwd, &job) {
        Ok(child) => child,
        Err(error) => return failed(format!("{error:#}")),
    };
    let crate::chat::process::PipedChild { child, stdin, stdout, stderr } = child;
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
    thread::spawn(move || std::io::copy(&mut BufReader::new(stderr), &mut std::io::sink()));
    let deadline = Instant::now() + DEADLINE;
    let replies = std::iter::from_fn(|| {
        // A busy stream of notifications must not outlast the deadline either.
        if Instant::now() >= deadline {
            return Some(None);
        }
        match inbox.recv_deadline(deadline) {
            Ok(line) => Some(Some(line)),
            Err(flume::RecvTimeoutError::Disconnected) => None,
            Err(flume::RecvTimeoutError::Timeout) => Some(None),
        }
    });
    let outcome = exchange(replies, &mut std::io::BufWriter::new(stdin));
    job.stop();
    let _ = child.wait();
    outcome
}

fn failed(message: String) -> Outcome {
    Outcome::Failed { message, retry_after: None }
}

/// Talk to an app-server: each reply is a line, `None` once the deadline passed; the
/// replies end when the server exits.
fn exchange(mut replies: impl Iterator<Item = Option<String>>, out: &mut impl Write) -> Outcome {
    match converse(&mut replies, out) {
        Ok(outcome) | Err(outcome) => outcome,
    }
}

fn converse(replies: &mut impl Iterator<Item = Option<String>>, out: &mut impl Write) -> Result<Outcome, Outcome> {
    let client = json!({"clientInfo":{"name":"phoenix_ide","version":env!("CARGO_PKG_VERSION")}});
    ask(replies, out, 1, "initialize", Some(client))?;
    send(out, &json!({"method":"initialized"}))?;
    let account = ask(replies, out, 2, "account/read", Some(json!({})))?;
    match account["account"]["type"].as_str() {
        Some("chatgpt") => {}
        None => return Ok(signed_out()),
        Some("apiKey") => return Ok(Outcome::Unavailable("Conta por chave de API não informa limites".into())),
        Some(_) => return Ok(Outcome::Unavailable("Esta forma de login do Codex não informa limites".into())),
    }
    let limits = ask(replies, out, 3, "account/rateLimits/read", None)?;
    let mut reading = reading(&limits["rateLimits"]);
    if reading.plan.is_none() {
        reading.plan = plan(&account["account"]["planType"]);
    }
    Ok(Outcome::Ready(reading))
}

fn send(out: &mut impl Write, frame: &Value) -> Result<(), Outcome> {
    writeln!(out, "{frame}").and_then(|()| out.flush())
        .map_err(|error| failed(format!("Falha ao falar com o Codex: {error}")))
}

/// Send a request and wait for its reply, skipping notifications and server requests.
fn ask(
    replies: &mut impl Iterator<Item = Option<String>>, out: &mut impl Write,
    id: u64, method: &str, params: Option<Value>,
) -> Result<Value, Outcome> {
    let mut frame = json!({"id":id,"method":method});
    if let Some(params) = params {
        frame["params"] = params;
    }
    send(out, &frame)?;
    loop {
        let line = match replies.next() {
            Some(Some(line)) => line,
            Some(None) => return Err(failed("O Codex não respondeu em 10 segundos.".into())),
            None => return Err(failed("O Codex encerrou antes de responder.".into())),
        };
        let Ok(mut reply) = serde_json::from_str::<Value>(&line) else { continue };
        if reply["id"] != id || reply.get("method").is_some() { continue; }
        if let Some(error) = reply.get("error") {
            return Err(rejected(method, error));
        }
        return Ok(reply["result"].take());
    }
}

fn signed_out() -> Outcome {
    Outcome::SignedOut(Some("Entre no Codex pelo terminal com `codex login`.".into()))
}

fn rejected(method: &str, error: &Value) -> Outcome {
    let message = error["message"].as_str().unwrap_or_default();
    // The rate-limit read answers -32600 when no ChatGPT login is active.
    let auth = error["code"] == -32600 && method == "account/rateLimits/read";
    if auth || message.contains("authentication") {
        signed_out()
    } else {
        failed(format!("O Codex recusou a consulta: {message}"))
    }
}

/// A `RateLimitSnapshot`, from a query or a sparse update: absent windows are left out.
pub(crate) fn reading(snapshot: &Value) -> Reading {
    let windows = ["primary", "secondary"].into_iter().filter_map(|slot| {
        let window = &snapshot[slot];
        // The slots are positions, not kinds: a weekly-only plan reports it as primary.
        let kind = match window["windowDurationMins"].as_u64()? {
            300 => WindowKind::FiveHour,
            10080 => WindowKind::Weekly,
            minutes => WindowKind::Other(u32::try_from(minutes).ok()?),
        };
        Some(Window {
            kind,
            used: window["usedPercent"].as_f64()? as f32,
            resets_at: window["resetsAt"].as_u64().map(|s| SystemTime::UNIX_EPOCH + Duration::from_secs(s)),
        })
    });
    let mut reading = Reading { plan: plan(&snapshot["planType"]), windows: Vec::new() };
    reading.merge(Reading { plan: None, windows: windows.collect() });
    reading
}

/// "plus" → "Plus", "edu_plus" → "Edu Plus".
fn plan(value: &Value) -> Option<String> {
    let id = value.as_str().filter(|id| !id.is_empty() && *id != "unknown")?;
    Some(id.split('_').map(|word| {
        let mut letters = word.chars();
        letters.next().map(|first| first.to_uppercase().chain(letters).collect::<String>()).unwrap_or_default()
    }).collect::<Vec<_>>().join(" "))
}
