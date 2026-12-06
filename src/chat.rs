//! The structured agent transport is started only for chat tabs. No PTY, shell or idle polling.
mod acp;
mod claude;
mod codex;
mod diff;
mod launch;
mod process;
mod prompt;
mod usage;

pub(crate) use prompt::{Prompt, PromptPart};
pub(crate) use usage::context as context_summary;

use anyhow::{Context, Result, anyhow, ensure};
use async_channel::{Receiver, Sender};
use serde_json::Value;
use std::{
    ffi::OsStr,
    io::{BufRead, BufReader, Read, Write},
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
        mpsc::{self, SyncSender},
    },
    thread,
    time::{Duration, Instant},
};
use windows::Win32::System::Threading::CREATE_NO_WINDOW;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Agent {
    Codex,
    Claude,
    Omp,
    OpenCode,
}

impl Agent {
    pub(crate) fn for_command(command: &str) -> Option<Self> {
        match command {
            "codex" => Some(Self::Codex),
            "claude" => Some(Self::Claude),
            "omp" => Some(Self::Omp),
            "opencode2" => Some(Self::OpenCode),
            _ => None,
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) enum Action {
    Send(Prompt),
    Cancel,
    Set { key: String, value: String },
    Reply { id: String, choice: String },
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Kind {
    User,
    Work,
    Assistant,
    Thought,
    Tool,
    Code,
    Usage,
    Info,
    Error,
}
#[derive(Clone, Debug)]
pub(crate) struct Choice {
    pub id: String,
    pub label: String,
}
#[derive(Clone, Debug)]
pub(crate) struct Setting {
    pub key: String,
    pub label: String,
    pub value: String,
    pub choices: Vec<Choice>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ChatCommand {
    pub name: String,
    pub description: String,
    /// Input accepted by this agent, e.g. `/review` or `$review`.
    pub invocation: String,
}

impl ChatCommand {
    fn slash(name: &str, description: &str) -> Option<Self> {
        let name = name.strip_prefix('/').unwrap_or(name);
        if name.is_empty() || name.starts_with('/') || name.contains(|c: char| c.is_whitespace() || c.is_control()) {
            return None;
        }
        Some(Self { name: name.into(), description: description.into(), invocation: format!("/{name}") })
    }
}

#[derive(Clone, Debug)]
pub(crate) enum Event {
    ImageSupport(bool),
    Commands(Vec<ChatCommand>),
    /// Latest context occupancy, not cumulative usage across model calls.
    ContextUsage { used: Option<u64>, total: Option<u64> },
    Ready,
    Busy(bool),
    /// Key of the top-level assistant answer to a successfully completed turn.
    FinalAnswer(String),
    Text {
        kind: Kind,
        key: String,
        text: String,
        append: bool,
    },
    /// Literal unified-diff rows. A snapshot replaces the body; a delta extends it.
    Code {
        key: String,
        path: Option<String>,
        text: String,
        append: bool,
        done: bool,
    },
    EndThought(String),
    Options(Vec<Setting>),
    Ask {
        id: String,
        title: String,
        choices: Vec<Choice>,
    },
    DismissAsk(String),
    Closed(String),
}

trait Protocol: Send {
    fn start(&mut self, io: &mut Wire);
    fn action(&mut self, action: Action, io: &mut Wire);
    fn frame(&mut self, frame: Value, io: &mut Wire);
}

struct Wire {
    stdin: Box<dyn Write + Send>,
    events: Sender<Event>,
    ready: bool,
    closed: bool,
    failure: Option<String>,
    #[cfg(test)]
    frames: Option<Vec<Value>>,
}
impl Wire {
    fn new(stdin: impl Write + Send + 'static, events: Sender<Event>) -> Self {
        Self {
            stdin: Box::new(stdin),
            events,
            ready: false,
            closed: false,
            failure: None,
            #[cfg(test)]
            frames: None,
        }
    }
    fn send(&mut self, frame: Value) {
        #[cfg(test)]
        if let Some(frames) = &mut self.frames {
            frames.push(frame);
            return;
        }
        if self.closed || self.failure.is_some() {
            return;
        }
        if let Err(error) = serde_json::to_writer(&mut self.stdin, &frame)
            .and_then(|()| self.stdin.write_all(b"\n").map_err(serde_json::Error::io))
            .and_then(|()| self.stdin.flush().map_err(serde_json::Error::io))
        {
            self.failure = Some(format!("Falha ao enviar ao agente: {error}"));
        }
    }
    fn emit(&mut self, mut event: Event) {
        // A peer may echo a rejected request (including its inline media) in diagnostics.
        if let Event::Closed(message) | Event::Text { kind: Kind::Error, text: message, .. } = &mut event {
            if message.len() > 4096 {
                message.truncate(message.floor_char_boundary(4096));
                message.push('…');
                message.shrink_to_fit();
            }
        }
        self.ready |= matches!(event, Event::Ready);
        self.closed |= matches!(event, Event::Closed(_));
        if self.events.send_blocking(event).is_err() {
            self.closed = true;
        }
    }
    #[cfg(test)]
    fn test() -> (Self, Receiver<Event>) {
        let (tx, rx) = async_channel::unbounded();
        let mut wire = Self::new(std::io::sink(), tx);
        wire.frames = Some(Vec::new());
        (wire, rx)
    }
    #[cfg(test)]
    fn test_frames(&mut self) -> Vec<Value> {
        std::mem::take(self.frames.as_mut().unwrap())
    }
}

enum Input {
    Action(Action),
    Frame(Value),
    Diagnostic(String),
    End(Option<String>),
}
const MAX_FRAME: u64 = 8 * 1024 * 1024;

fn read_pipe(pipe: impl Read, stdout: bool, tx: SyncSender<Input>) {
    let mut reader = BufReader::new(pipe);
    let mut line = Vec::new();
    loop {
        line.clear();
        let input = match (&mut reader)
            .take(MAX_FRAME + 1)
            .read_until(b'\n', &mut line)
        {
            Ok(0) if !stdout => return,
            Ok(0) => Input::End(None),
            Ok(_) if line.len() as u64 > MAX_FRAME => Input::End(Some(
                "O agente excedeu o limite de 8 MiB por evento.".into(),
            )),
            Ok(_) if line.iter().all(u8::is_ascii_whitespace) => continue,
            Ok(_) if stdout => match serde_json::from_slice(&line) {
                Ok(v) => Input::Frame(v),
                Err(e) => Input::Diagnostic(format!(
                    "Saída fora do protocolo ({e}): {}",
                    String::from_utf8_lossy(&line[..line.len().min(4096)])
                )),
            },
            Ok(_) => Input::Diagnostic(String::from_utf8_lossy(&line[..line.len().min(4096)]).into_owned()),
            Err(error) => Input::End(Some(error.to_string())),
        };
        let done = matches!(input, Input::End(_));
        if tx.send(input).is_err() || done {
            return;
        }
    }
}

fn spawn_agent(
    args: impl IntoIterator<Item = &'static str>,
    program: &OsStr,
    cwd: &Path,
    job: &process::Job,
) -> Result<Child> {
    ensure!(cwd.is_dir(), "Pasta indisponível: {}", cwd.display());
    let executable = which::which(program).with_context(|| {
        format!(
            "Executável não encontrado: {}. Confira Preferências → Caminhos CLI.",
            program.to_string_lossy()
        )
    })?;
    let mut child = Command::new(&executable)
        .args(args)
        .current_dir(cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW.0)
        .spawn()
        .with_context(|| format!("Iniciar {}", executable.display()))?;
    if let Err(error) = job.assign(&child) {
        let _ = child.kill();
        let _ = child.wait();
        return Err(error);
    }
    Ok(child)
}

pub(crate) struct ChatSession {
    pub agent: Agent,
    pub cwd: PathBuf,
    /// Requested launch policy; this is not a grant for a subsequent permission request.
    pub full_access: bool,
    pub events: Receiver<Event>,
    pid: Arc<AtomicU32>,
    input: SyncSender<Input>,
    job: Arc<process::Job>,
}
impl ChatSession {
    pub(crate) fn open(agent: Agent, program: &OsStr, cwd: &Path, full_access: bool) -> Result<Self> {
        let args = agent.chat_args(full_access).context(
            "O OpenCode2 não oferece acesso total no chat ACP. Use o Terminal ou abra o Chat no modo padrão.",
        )?;
        let job = Arc::new(process::Job::new()?);
        let pid = Arc::new(AtomicU32::new(0));
        let worker_pid = pid.clone();
        let program = program.to_owned();
        let session_cwd = cwd.to_owned();
        let cwd = session_cwd.clone();
        // Bound both queues. An agent producing output faster than the view can consume
        // it eventually blocks on its pipe rather than filling the process heap.
        let (input, inbox) = mpsc::sync_channel(32);
        let (events_tx, events) = async_channel::bounded(128);
        let output = input.clone();
        let process_tree = job.clone();
        thread::Builder::new().name("chat-protocol".into()).spawn(move || {
            if events_tx.is_closed() { return; }
            let mut child = match spawn_agent(args, &program, &cwd, &process_tree) {
                Ok(child) => child,
                Err(error) => {
                    let _ = events_tx.send_blocking(Event::Closed(format!("{error:#}")));
                    return;
                }
            };
            // The user may have closed the tab while Windows was starting the CLI.
            if events_tx.is_closed() {
                process_tree.stop(); let _ = child.wait(); return;
            }
            worker_pid.store(child.id(), Ordering::Relaxed);
            let stdin = child.stdin.take().expect("piped stdin");
            let stdout = child.stdout.take().expect("piped stdout");
            let stderr = child.stderr.take().expect("piped stderr");
            let errors = output.clone();
            thread::spawn(move || read_pipe(stdout, true, output));
            thread::spawn(move || read_pipe(stderr, false, errors));
            let mut io = Wire::new(std::io::BufWriter::new(stdin), events_tx);
            let mut protocol: Box<dyn Protocol> = match agent {
                Agent::Codex => Box::new(codex::Driver::new(full_access, &cwd)),
                Agent::Claude => Box::new(claude::Driver::new(full_access)),
                Agent::Omp | Agent::OpenCode => Box::new(acp::Driver::new(agent, &cwd)),
            };
            protocol.start(&mut io);
            let deadline = Instant::now() + Duration::from_secs(90);
            let reason = loop {
                if io.closed { break String::new(); }
                if let Some(error) = io.failure.take() { break error; }
                let incoming = if io.ready { inbox.recv().ok() } else {
                    match inbox.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                        Ok(input) if Instant::now() < deadline => Some(input),
                        Err(mpsc::RecvTimeoutError::Disconnected) => None,
                        _ => break "O agente não concluiu a inicialização do chat em 90 segundos.".into(),
                    }
                };
                match incoming {
                    Some(Input::Action(action)) => protocol.action(action, &mut io),
                    Some(Input::Frame(frame)) => protocol.frame(frame, &mut io),
                    Some(Input::Diagnostic(text)) => io.emit(Event::Text { kind: Kind::Info, key: "process:stderr".into(), text, append: true }),
                    Some(Input::End(Some(error))) => break error,
                    Some(Input::End(None)) | None => break match child.try_wait() {
                        Ok(Some(code)) => format!("Processo encerrado: {code}"),
                        _ => "O agente fechou a conexão.".into(),
                    },
                }
            };
            process_tree.stop();
            let _ = child.wait();
            worker_pid.store(0, Ordering::Relaxed);
            if !io.closed { io.emit(Event::Closed(reason)); }
        })?;
        Ok(Self {
            agent,
            cwd: session_cwd,
            full_access,
            pid,
            events,
            input,
            job,
        })
    }
    pub(crate) fn pid(&self) -> Option<u32> {
        let pid = self.pid.load(Ordering::Relaxed);
        (pid != 0).then_some(pid)
    }
    pub(crate) fn act(&self, action: Action) -> Result<()> {
        self.input
            .try_send(Input::Action(action))
            .map_err(|err| match err {
                mpsc::TrySendError::Full(_) => {
                    anyhow!("O agente está processando eventos. Tente novamente.")
                }
                mpsc::TrySendError::Disconnected(_) => anyhow!("A sessão já foi encerrada."),
            })
    }
}
impl Drop for ChatSession {
    fn drop(&mut self) {
        self.events.close();
        self.job.stop();
    }
}

#[cfg(test)]
mod transport_tests {
    use super::{Agent, ChatSession, Event, Input, MAX_FRAME, read_pipe};
    use serde_json::json;
    use std::{
        io::{Read, repeat},
        sync::mpsc::sync_channel,
    };

    #[test]
    fn unavailable_configured_cli_reports_its_path_without_falling_back_to_another_agent() {
        let folder = tempfile::tempdir().unwrap();
        let missing = folder.path().join("missing-agent.exe");
        let session = ChatSession::open(Agent::Omp, missing.as_os_str(), folder.path(), false).unwrap();
        assert!(
            matches!(session.events.recv_blocking().unwrap(), Event::Closed(reason)
            if reason.contains("missing-agent.exe") && reason.contains("Caminhos CLI"))
        );
        assert_eq!(session.pid(), None);
    }

    #[test]
    fn unsupported_full_chat_is_rejected_before_resolving_the_program() {
        let folder = tempfile::tempdir().unwrap();
        let missing = folder.path().join("missing-agent.exe");
        let err = ChatSession::open(Agent::OpenCode, missing.as_os_str(), folder.path(), true)
            .err().expect("OpenCode2 does not offer --auto for ACP");
        assert!(err.to_string().contains("Terminal"));
    }

    #[test]
    fn diagnostics_do_not_discard_the_following_protocol_frame() {
        let (tx, rx) = sync_channel(3);
        read_pipe(
            b"startup notice\r\n{\"id\":1,\"result\":{}}\r\n".as_slice(),
            true,
            tx,
        );
        assert!(
            matches!(rx.recv().unwrap(), Input::Diagnostic(text) if text.contains("startup notice"))
        );
        assert!(
            matches!(rx.recv().unwrap(), Input::Frame(frame) if frame == json!({"id":1,"result":{}}))
        );
        assert!(matches!(rx.recv().unwrap(), Input::End(None)));
    }

    #[test]
    fn unterminated_oversized_frame_fails_without_reading_the_rest() {
        let (tx, rx) = sync_channel(1);
        let mut data = repeat(b'x').take(MAX_FRAME * 2);
        read_pipe(&mut data, true, tx);
        assert!(matches!(rx.recv().unwrap(), Input::End(Some(reason)) if reason.contains("8 MiB")));
        assert!(data.limit() > 0);
    }
}
