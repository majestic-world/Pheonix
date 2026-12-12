//! The structured agent transport is started only for chat tabs. No PTY, shell or idle polling.
mod acp;
mod claude;
mod codex;
mod diff;
mod launch;
pub(crate) mod process;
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
    path::{Path, PathBuf},
    sync::{Arc, OnceLock},
    thread,
    time::{Duration, Instant},
};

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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WorkState {
    Pending,
    Running,
    Done,
    Failed,
    Cancelled,
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PlanItem {
    pub title: String,
    pub state: WorkState,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct WorkerUpdate {
    pub id: String,
    pub name: Option<String>,
    pub detail: Option<String>,
    pub state: WorkState,
}

#[derive(Clone, Debug)]
pub(crate) enum Event {
    /// Complete provider snapshot; an empty plan clears the previous one.
    Plan(Vec<PlanItem>),
    /// Incremental update keyed by the provider's worker identity.
    Worker(WorkerUpdate),
    ImageSupport(bool),
    Commands(Vec<ChatCommand>),
    /// Latest context occupancy, not cumulative usage across model calls.
    ContextUsage { used: Option<u64>, total: Option<u64> },
    /// Subscription limits the CLI saw; possibly partial, to merge into the last reading.
    RateLimits(crate::quota::Reading),
    Ready,
    /// The adapter accepted the pending user prompt; autonomous turns only emit Busy.
    SendAccepted,
    SendRejected,
    SendCancelled,
    InterruptRejected,
    Busy(bool),
    /// Authoritative top-level turn outcome; idle/EOF alone is not success.
    TurnFinished,
    TurnFailed,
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

#[derive(Clone, Copy)]
enum SendWait {
    Activity,
    Cancellation,
}

impl SendWait {
    fn limit(self) -> Duration {
        Duration::from_secs(match self {
            Self::Activity => 120,
            Self::Cancellation => 10,
        })
    }

    fn timeout_message(self) -> &'static str {
        match self {
            Self::Activity => "O agente não deu sinal de atividade em 120 segundos. A sessão foi encerrada sem confirmar o envio.",
            Self::Cancellation => "O agente não respondeu ao cancelamento em 10 segundos. A sessão foi encerrada.",
        }
    }
}

struct Wire {
    stdin: Box<dyn Write + Send>,
    events: Sender<Event>,
    session_id: Arc<OnceLock<String>>,
    ready: bool,
    send_wait: Option<(Instant, SendWait)>,
    closed: bool,
    failure: Option<String>,
    #[cfg(test)]
    frames: Option<Vec<Value>>,
}
impl Wire {
    fn new(stdin: impl Write + Send + 'static, events: Sender<Event>, session_id: Arc<OnceLock<String>>) -> Self {
        Self {
            stdin: Box::new(stdin),
            events,
            session_id,
            ready: false,
            send_wait: None,
            closed: false,
            failure: None,
            #[cfg(test)]
            frames: None,
        }
    }
    fn session_id(&self) -> Option<&str> {
        self.session_id.get().map(String::as_str)
    }

    // A resume must never silently switch the tab to a different conversation.
    fn bind_session(&mut self, id: &str) -> bool {
        if id.trim().is_empty() {
            self.emit(Event::Closed("O agente não retornou o ID da conversa.".into()));
            return false;
        }
        if self.session_id.get_or_init(|| id.to_owned()) != id {
            self.emit(Event::Closed("O agente retornou outra conversa em vez da sessão salva.".into()));
            return false;
        }
        true
    }

    fn dispatch(&mut self, protocol: &mut dyn Protocol, action: Action, now: Instant) {
        match action {
            Action::Send(_) => self.send_wait = Some((now + SendWait::Activity.limit(), SendWait::Activity)),
            Action::Cancel if let Some((deadline, SendWait::Activity)) = self.send_wait => {
                self.send_wait = Some((deadline.min(now + SendWait::Cancellation.limit()), SendWait::Cancellation));
            }
            _ => {}
        }
        protocol.action(action, self);
    }

    fn deadline(&self, startup: Instant) -> Option<(Instant, &'static str)> {
        if !self.ready {
            Some((startup, "O agente não concluiu a inicialização do chat em 90 segundos."))
        } else {
            self.send_wait.map(|(deadline, wait)| (deadline, wait.timeout_message()))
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
        match (&event, self.send_wait) {
            (Event::SendAccepted, Some((_, SendWait::Activity)))
            | (Event::SendRejected | Event::SendCancelled, _)
            | (Event::Busy(false) | Event::InterruptRejected, Some((_, SendWait::Cancellation))) => {
                self.send_wait = None;
            }
            _ => {}
        }
        self.closed |= matches!(event, Event::Closed(_));
        if self.events.send_blocking(event).is_err() {
            self.closed = true;
        }
    }
    #[cfg(test)]
    fn test() -> (Self, Receiver<Event>) {
        let (tx, rx) = async_channel::unbounded();
        let mut wire = Self::new(std::io::sink(), tx, Arc::default());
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
// One 8 MiB frame must not pin its line buffer for the rest of the session.
const RETAINED_LINE: usize = 64 * 1024;

/// Pipe backpressure must not prevent the user from stopping a turn.
fn next_input(
    actions: &flume::Receiver<Action>,
    output: &flume::Receiver<Input>,
    deadline: Option<Instant>,
) -> std::result::Result<Option<Input>, flume::select::SelectError> {
    if deadline.is_some_and(|limit| Instant::now() >= limit) {
        return Err(flume::select::SelectError::Timeout);
    }
    if let Ok(action) = actions.try_recv() {
        return Ok(Some(Input::Action(action)));
    }
    if let Ok(frame) = output.try_recv() {
        return Ok(Some(frame));
    }
    let wait = flume::Selector::new()
        .recv(actions, |action| action.ok().map(Input::Action))
        .recv(output, |frame| frame.ok());
    match deadline {
        Some(limit) => wait.wait_deadline(limit),
        None => Ok(wait.wait()),
    }
}

fn read_pipe(pipe: impl Read, stdout: bool, tx: flume::Sender<Input>) {
    let mut reader = BufReader::new(pipe);
    let mut line = Vec::new();
    loop {
        line.clear();
        line.shrink_to(RETAINED_LINE);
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

pub(crate) fn spawn_agent<'a>(
    args: impl IntoIterator<Item = &'a str>,
    program: &OsStr,
    cwd: &Path,
    job: &process::Job,
) -> Result<process::PipedChild> {
    ensure!(cwd.is_dir(), "Pasta indisponível: {}", cwd.display());
    let executable = resolve_agent(program)?;
    spawn_resolved_agent(args, &executable, cwd, job, || false)
}

pub(crate) fn resolve_agent(program: &OsStr) -> Result<PathBuf> {
    which::which(program).with_context(|| {
        format!(
            "Executável não encontrado: {}. Confira Preferências → Agentes → Agentes e ferramentas.",
            program.to_string_lossy()
        )
    })
}

pub(crate) fn spawn_resolved_agent<'a>(
    args: impl IntoIterator<Item = &'a str>,
    executable: &Path,
    cwd: &Path,
    job: &process::Job,
    cancelled: impl Fn() -> bool,
) -> Result<process::PipedChild> {
    job.spawn_chat(executable, args, cwd, cancelled)
        .with_context(|| format!("Iniciar {}", executable.display()))
}

pub(crate) struct ChatSession {
    pub agent: Agent,
    pub cwd: PathBuf,
    /// Requested launch policy; this is not a grant for a subsequent permission request.
    pub full_access: bool,
    pub events: Receiver<Event>,
    // Shared with the protocol so quitting need not wait for the UI event pump.
    session_id: Arc<OnceLock<String>>,
    actions: flume::Sender<Action>,
    pub(crate) job: Arc<process::Job>,
}
impl ChatSession {
    #[cfg(test)]
    pub(crate) fn open(agent: Agent, program: &OsStr, cwd: &Path, full_access: bool) -> Result<Self> {
        Self::open_resuming(agent, program, cwd, full_access, None)
    }

    pub(crate) fn resume_id(&self) -> Option<&str> {
        self.session_id.get().map(String::as_str)
    }

    pub(crate) fn open_resuming(
        agent: Agent, program: &OsStr, cwd: &Path, full_access: bool, resume: Option<String>,
    ) -> Result<Self> {
        if let Some(id) = &resume {
            ensure!(!id.trim().is_empty(), "O ID da conversa salva está vazio.");
            ensure!(agent != Agent::Claude || claude::valid_session_id(id), "O ID da conversa salva do Claude é inválido.");
        }
        ensure!(
            !full_access || agent.supports_full_chat(),
            "O OpenCode2 não oferece acesso total no chat ACP. Use o Terminal ou abra o Chat no modo padrão.",
        );
        let job = Arc::new(process::Job::new()?);
        let program = program.to_owned();
        let session_cwd = cwd.to_owned();
        let cwd = session_cwd.clone();
        let (actions, controls) = flume::unbounded();
        let (output, inbox) = flume::bounded(32);
        let (events_tx, events) = async_channel::bounded(128);
        let process_tree = job.clone();
        let session_id = Arc::new(resume.map(OnceLock::from).unwrap_or_default());
        let protocol_id = session_id.clone();
        thread::Builder::new().name("chat-protocol".into()).spawn(move || {
            if events_tx.is_closed() { return; }
            let args = agent.chat_args(full_access, protocol_id.get().map(String::as_str))
                .expect("full access support checked before launch");
            let process::PipedChild { child, stdin, stdout, stderr } = match spawn_agent(args, &program, &cwd, &process_tree) {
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
            let errors = output.clone();
            thread::spawn(move || read_pipe(stdout, true, output));
            thread::spawn(move || read_pipe(stderr, false, errors));
            let mut io = Wire::new(std::io::BufWriter::new(stdin), events_tx, protocol_id);
            if io.session_id().is_some() {
                io.emit(Event::Text {
                    kind: Kind::Info,
                    key: String::new(),
                    text: "Retomada da conversa salva. As mensagens anteriores ficam no agente.".into(),
                    append: false,
                });
            }
            let mut protocol: Box<dyn Protocol> = match agent {
                Agent::Codex => Box::new(codex::Driver::new(full_access, &cwd)),
                Agent::Claude => Box::new(claude::Driver::new(full_access)),
                Agent::Omp | Agent::OpenCode => Box::new(acp::Driver::new(agent, &cwd)),
            };
            protocol.start(&mut io);
            let startup_deadline = Instant::now() + Duration::from_secs(90);
            let reason = loop {
                if io.closed { break String::new(); }
                if let Some(error) = io.failure.take() { break error; }
                let deadline = io.deadline(startup_deadline);
                let incoming = match next_input(&controls, &inbox, deadline.map(|(at, _)| at)) {
                    Ok(input) => input,
                    // Stop the old process before unlocking the draft. It could have
                    // received the prompt even though it never sent an acknowledgment.
                    Err(_) => break deadline.expect("only a timed wait can expire").1.into(),
                };
                match incoming {
                    Some(Input::Action(action)) => io.dispatch(protocol.as_mut(), action, Instant::now()),
                    Some(Input::Frame(frame)) => protocol.frame(frame, &mut io),
                    Some(Input::Diagnostic(text)) => io.emit(Event::Text { kind: Kind::Info, key: "process:stderr".into(), text, append: true }),
                    Some(Input::End(Some(error))) => break error,
                    Some(Input::End(None)) | None => break match child.wait_for(0) {
                        Ok(Some(code)) => format!("Processo encerrado: {code}"),
                        _ => "O agente fechou a conexão.".into(),
                    },
                }
            };
            process_tree.stop();
            let _ = child.wait();
            if !io.closed { io.emit(Event::Closed(reason)); }
        })?;
        Ok(Self {
            agent,
            cwd: session_cwd,
            full_access,
            events,
            session_id,
            actions,
            job,
        })
    }
    pub(crate) fn act(&self, action: Action) -> Result<()> {
        self.actions.send(action).map_err(|_| anyhow!("A sessão já foi encerrada."))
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
    use super::{Action, Agent, ChatSession, Event, Input, MAX_FRAME, next_input, process::Job, read_pipe, spawn_agent};
    use crate::usage::{Sampler, TerminalRoot};
    use flume::bounded;
    use serde_json::json;
    use std::{
        env, fs, io::{self, Read, Write, repeat}, os::windows::{fs::OpenOptionsExt, io::{AsRawHandle, FromRawHandle, OwnedHandle}},
        process::Command,
        sync::Arc, thread, time::{Duration, Instant},
    };
    use windows::Win32::{
        Foundation::{HANDLE, HANDLE_FLAG_INHERIT, SetHandleInformation, WAIT_OBJECT_0},
        System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject},
    };

    #[test]
    fn cancel_and_permission_reply_precede_an_existing_output_backlog() {
        let (writer, output) = bounded(32);
        let (user, controls) = flume::unbounded();
        for _ in 0..32 { assert!(writer.try_send(Input::Frame(json!({}))).is_ok()); }
        user.send(Action::Cancel).unwrap();
        user.send(Action::Reply { id: "q".into(), choice: "deny".into() }).unwrap();
        assert!(matches!(next_input(&controls, &output, None), Ok(Some(Input::Action(Action::Cancel)))));
        assert!(matches!(next_input(&controls, &output, None), Ok(Some(Input::Action(Action::Reply { choice, .. }))) if choice == "deny"));
        assert!(matches!(next_input(&controls, &output, None), Ok(Some(Input::Frame(_)))));
    }

    #[test]
    fn unavailable_configured_cli_reports_its_path_without_falling_back_to_another_agent() {
        let folder = tempfile::tempdir().unwrap();
        let missing = folder.path().join("missing-agent.exe");
        let session = ChatSession::open(Agent::Omp, missing.as_os_str(), folder.path(), false).unwrap();
        assert!(
            matches!(session.events.recv_blocking().unwrap(), Event::Closed(reason)
            if reason.contains("missing-agent.exe") && reason.contains("Agentes e ferramentas"))
        );
        assert!(session.job.member_pids(&mut Vec::new()).unwrap().is_empty());
    }

    #[test]
    fn cancelling_before_start_never_runs_the_launcher() {
        let folder = tempfile::tempdir().unwrap();
        let script = folder.path().join("session.cmd");
        fs::write(&script, "@echo started>started.txt\r\n").unwrap();
        let job = Job::new().unwrap();
        job.stop();
        assert!(spawn_agent([], script.as_os_str(), folder.path(), &job).is_err());
        assert!(!folder.path().join("started.txt").exists());
    }

    #[test]
    fn a_chat_launcher_preserves_its_path_arguments_working_directory_and_three_distinct_pipes() {
        let folder = tempfile::tempdir().unwrap();
        let script = folder.path().join("ação & %TEMP%!.cmd");
        fs::write(folder.path().join("ready.txt"), b"").unwrap();
        fs::write(&script, concat!("@echo off\r\nif not exist ready.txt exit /b 91\r\n",
            "if not defined SystemRoot exit /b 92\r\nset /p answer=\r\n",
            "echo %1;%~2;%answer%\r\n>&2 echo diagnostic\r\nexit /b 7\r\n")).unwrap();
        let job = Job::new().unwrap();
        let mut agent = spawn_agent(["--flag", "two words"], script.as_os_str(), folder.path(), &job).unwrap();
        agent.stdin.write_all(b"chat input\r\n").unwrap();
        drop(agent.stdin);
        assert_eq!(agent.child.wait_for(5000).unwrap(), Some(7));
        let mut output = String::new();
        agent.stdout.read_to_string(&mut output).unwrap();
        assert_eq!(output.trim_end(), "--flag;two words;chat input");
        output.clear();
        agent.stderr.read_to_string(&mut output).unwrap();
        assert_eq!(output.trim_end(), "diagnostic");
    }

    #[test]
    fn native_chat_preserves_argv_without_holding_unrelated_files_open() {
        const TEST: &str = "chat::transport_tests::native_chat_preserves_argv_without_holding_unrelated_files_open";
        const OWNER: &str = "chat file owner fixture";
        const AGENT: &str = "chat argv fixture";
        const VALUE: &str = "ação com \"aspas\" e barra final\\";
        if env::args_os().any(|arg| arg == AGENT) {
            assert_eq!(env::args_os().last().unwrap(), VALUE);
            let mut signal = [0];
            io::stdin().read_exact(&mut signal).unwrap();
            assert_eq!(signal, [1]);
            println!("native argument received");
            return;
        }
        let exe = env::current_exe().unwrap();
        if !env::args_os().any(|arg| arg == OWNER) {
            // Only the isolated fixture may hold a deliberately inheritable file; other
            // tests run in parallel in this process and may be launching their own CLIs.
            let result = super::process::command_output(Command::new(exe)
                .args(["--exact", TEST, "--nocapture", OWNER])).unwrap();
            assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
            assert!(String::from_utf8_lossy(&result.stdout).contains("exclusive file released"));
            return;
        }
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("owner.txt");
        let file = fs::OpenOptions::new().write(true).create_new(true).share_mode(0).open(&path).unwrap();
        unsafe { SetHandleInformation(HANDLE(file.as_raw_handle()), HANDLE_FLAG_INHERIT.0, HANDLE_FLAG_INHERIT).unwrap() };
        let job = Job::new().unwrap();
        let mut agent = spawn_agent(["--exact", TEST, "--nocapture", AGENT, VALUE], exe.as_os_str(), folder.path(), &job).unwrap();
        drop(file);
        drop(fs::File::open(path).expect("a live chat must not retain an unrelated file"));
        agent.stdin.write_all(&[1]).unwrap();
        assert_eq!(agent.child.wait_for(5000).unwrap(), Some(0));
        let mut output = String::new();
        agent.stdout.read_to_string(&mut output).unwrap();
        assert!(output.contains("native argument received"));
        println!("exclusive file released");
    }

    #[test]
    fn a_reopened_monitor_tracks_the_worker_of_a_finished_launcher_until_close() {
        let folder = tempfile::tempdir().unwrap();
        let script = folder.path().join("session.cmd");
        fs::write(&script, concat!(
            "@start \"\" /b \"%SystemRoot%\\System32\\WindowsPowerShell\\v1.0\\powershell.exe\" ",
            "-NoProfile -NonInteractive -Command \"[IO.File]::WriteAllText('ready.pid', [string]$PID); Start-Sleep -Seconds 30\"\r\n",
        )).unwrap();
        let job = Arc::new(Job::new().unwrap());
        let launcher = spawn_agent([], script.as_os_str(), folder.path(), &job).unwrap();
        assert_eq!(launcher.child.wait_for(5000).unwrap(), Some(0));
        drop(launcher);
        let until = Instant::now() + Duration::from_secs(10);
        let pid = loop {
            if let Some(pid) = fs::read_to_string(folder.path().join("ready.pid")).ok()
                .and_then(|text| text.parse::<u32>().ok()) { break pid; }
            assert!(Instant::now() < until, "worker did not start");
            thread::sleep(Duration::from_millis(10));
        };
        assert!(job.member_pids(&mut Vec::new()).unwrap().contains(&(pid as usize)));
        assert!(job.has_active_members().unwrap());
        for _ in 0..2 {
            let root = TerminalRoot { id: 1, folder: folder.path().into(), tool: "PowerShell" };
            let snapshot = Sampler::default().sample(vec![(root, job.clone(), false)], None).unwrap();
            assert!(snapshot.sessions[0].1.bytes > 0);
            assert_eq!(snapshot.sessions[0].1.cpu, None);
        }
        let handle = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, pid) }.unwrap();
        let worker = unsafe { OwnedHandle::from_raw_handle(handle.0) };
        job.stop();
        assert_eq!(unsafe { WaitForSingleObject(HANDLE(worker.as_raw_handle()), 5000) }, WAIT_OBJECT_0);
        let until = Instant::now() + Duration::from_secs(5);
        while job.has_active_members().unwrap() {
            assert!(Instant::now() < until, "terminated job still reports an active member");
            thread::sleep(Duration::from_millis(10));
        }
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
        let (tx, rx) = bounded(3);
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
        let (tx, rx) = bounded(1);
        let mut data = repeat(b'x').take(MAX_FRAME * 2);
        read_pipe(&mut data, true, tx);
        assert!(matches!(rx.recv().unwrap(), Input::End(Some(reason)) if reason.contains("8 MiB")));
        assert!(data.limit() > 0);
    }
}
