mod conpty;
mod environment;
mod resume;

pub(crate) use environment::initialize_environment;

use crate::chat::{Agent, process::Job};
use crate::paste::ImagePaste;
use gpui::Image;
use std::cell::RefCell;
use std::ffi::OsStr;
use std::io::{Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, mpsc};
use std::thread;

use alacritty_terminal::Term;
use alacritty_terminal::event::{Event, EventListener};
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::term::{Config, TermMode};
use alacritty_terminal::vte::ansi::Processor;
use anyhow::Result;
use tempfile::TempPath;

/// Scrollback lines a terminal keeps unless the user picks another amount.
pub(crate) const DEFAULT_HISTORY: usize = 10_000;

#[derive(Clone, Copy)]
pub struct Size(pub usize, pub usize);
impl Dimensions for Size {
    fn columns(&self) -> usize {
        self.0
    }
    fn screen_lines(&self) -> usize {
        self.1
    }
    fn total_lines(&self) -> usize {
        self.1
    }
}

enum Input {
    Bytes(Vec<u8>),
    Image(ImagePaste),
}

#[derive(Clone)]
pub struct Replies {
    input: mpsc::Sender<Input>,
    bell: Arc<AtomicBool>,
}
impl EventListener for Replies {
    fn send_event(&self, event: Event) {
        match event {
            Event::PtyWrite(data) => { let _ = self.input.send(Input::Bytes(data.into_bytes())); }
            Event::Bell => self.bell.store(true, Ordering::Relaxed),
            _ => {}
        }
    }
}

pub struct Session {
    pub(crate) job: Arc<Job>,
    pub grid: Arc<Mutex<Term<Replies>>>,
    pub exit: Arc<Mutex<Option<String>>>,
    /// The program's exit code, once it exits.
    pub(crate) exit_code: Arc<OnceLock<u32>>,
    repaint: async_channel::WeakSender<()>,
    pub updates: async_channel::Receiver<()>,
    pub bell: Arc<AtomicBool>,
    input: mpsc::Sender<Input>,
    images: RefCell<Vec<TempPath>>,
    master: conpty::Console,
    resume_id: Option<String>,
}
impl Session {
    pub fn running(&self) -> bool {
        self.exit.lock().unwrap().is_none()
    }
    pub fn open(program: &OsStr, directory: &Path, size: Size, full_agent: Option<Agent>, history: usize) -> Result<Self> {
        let args = full_agent.map_or(&[][..], Agent::full_terminal_args).iter().map(OsStr::new);
        Self::start(program, args, directory, size, history)
    }
    /// None starts a new conversation; an empty ID continues the latest in this directory.
    pub(crate) fn open_agent(
        program: &OsStr, directory: &Path, size: Size, agent: Agent, full_access: bool,
        history: usize, resume: Option<&str>,
    ) -> Result<Self> {
        let launch = resume::Launch::new(agent, full_access, resume)?;
        let mut session = Self::start(program, launch.args().map(OsStr::new), directory, size, history)?;
        session.resume_id = launch.id;
        Ok(session)
    }
    pub(crate) fn resume_id(&self) -> Option<String> {
        self.resume_id.clone()
    }
    /// Run `program` with `args`, as a project's run configuration does.
    pub(crate) fn run(program: &OsStr, args: &[&OsStr], directory: &Path, size: Size, history: usize) -> Result<Self> {
        Self::start(program, args.iter().copied(), directory, size, history)
    }
    fn start<'a>(program: &OsStr, args: impl Iterator<Item = &'a OsStr>, directory: &Path, size: Size, history: usize) -> Result<Self> {
        anyhow::ensure!(
            directory.is_dir(),
            "Pasta indisponível: {}",
            directory.display()
        );
        let (exe, vars) = environment::prepare(program)?;
        let job = Arc::new(Job::new()?);
        let (master, mut read, mut write) = conpty::Console::open(size)?;
        let child = master.spawn(&exe, args, directory, &job, vars)?;
        let (input, rx) = mpsc::channel();
        let bell = Arc::new(AtomicBool::new(false));
        let grid = Arc::new(Mutex::new(Term::new(
            Config { scrolling_history: history, ..Config::default() },
            &size,
            Replies { input: input.clone(), bell: bell.clone() },
        )));
        let exit = Arc::new(Mutex::new(None));
        let (wake, updates) = async_channel::bounded(1);
        let repaint = wake.downgrade();
        let term = grid.clone();
        let update = wake.clone();
        thread::spawn(move || {
            let mut parser: Processor = Processor::new();
            let mut buf = [0; 16384];
            while let Ok(n) = read.read(&mut buf) {
                if n == 0 {
                    break;
                }
                parser.advance(&mut *term.lock().unwrap(), &buf[..n]);
                let _ = update.try_send(());
            }
        });
        thread::spawn(move || {
            for input in rx {
                let bytes = match input {
                    Input::Bytes(bytes) => bytes,
                    Input::Image(image) => match image.finish() {
                        Some(bytes) => bytes,
                        None => continue,
                    },
                };
                if write.write_all(&bytes).and_then(|_| write.flush()).is_err() {
                    break;
                }
            }
        });
        let status = exit.clone();
        let exit_code = Arc::new(OnceLock::new());
        let code = exit_code.clone();
        thread::spawn(move || {
            *status.lock().unwrap() = Some(match child.wait() {
                Ok(value) => {
                    let _ = code.set(value);
                    format!("Código de saída: {value}")
                }
                Err(e) => format!("Falha ao aguardar o processo: {e}"),
            });
            let _ = wake.try_send(());
        });
        Ok(Self {
            job,
            grid,
            exit,
            exit_code,
            updates,
            repaint,
            bell,
            input,
            images: RefCell::default(),
            master,
            resume_id: None,
        })
    }
    pub(crate) fn report_focus(&self, focused: bool) {
        if self.grid.lock().unwrap().mode().contains(TermMode::FOCUS_IN_OUT) {
            let report = if focused { b"\x1b[I" } else { b"\x1b[O" };
            let _ = self.input.send(Input::Bytes(report.to_vec()));
        }
    }
    fn user_input(&self, input: Input) -> Result<()> {
        // Follow the live cursor on user input, not on output or terminal-generated replies.
        // Reading history remains possible while an agent is streaming.
        {
            let mut term = self.grid.lock().unwrap();
            if term.grid().display_offset() != 0 {
                term.scroll_display(alacritty_terminal::grid::Scroll::Bottom);
                if let Some(wake) = self.repaint.upgrade() {
                    let _ = wake.try_send(());
                }
            }
        }
        self.input.send(input).map_err(|_| anyhow::anyhow!("Terminal encerrado"))
    }
    pub fn send(&self, bytes: Vec<u8>) {
        if !bytes.is_empty() {
            let _ = self.user_input(Input::Bytes(bytes));
        }
    }
    pub fn paste_image(&self, image: Image) -> Result<async_channel::Receiver<String>> {
        let bracketed = self.grid.lock().unwrap().mode().contains(TermMode::BRACKETED_PASTE);
        let (paste, path, errors) = ImagePaste::prepare(image, bracketed)?;
        self.user_input(Input::Image(paste))?;
        self.images.borrow_mut().push(path);
        Ok(errors)
    }
    pub fn resize(&self, size: Size) -> Result<()> {
        self.master.resize(size)?;
        self.grid.lock().unwrap().resize(size);
        Ok(())
    }
    /// Shrinking drops the oldest lines at once; growing keeps what the terminal still has.
    pub(crate) fn set_history(&self, lines: usize) {
        self.grid.lock().unwrap().set_options(Config { scrolling_history: lines, ..Config::default() });
        if let Some(wake) = self.repaint.upgrade() {
            let _ = wake.try_send(());
        }
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        self.job.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alacritty_terminal::{event::VoidListener, index::{Column, Line, Point}};
    use std::{fs, time::{Duration, Instant}};
    use windows::Win32::{
        Foundation::{HANDLE, WAIT_OBJECT_0},
        System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject},
    };
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};

    #[test]
    fn emoji_rows_keep_their_border_column_and_copy_the_whole_cluster() {
        let at = |row, col| Point::new(Line(row), Column(col));
        let mut term = Term::new(Config::default(), &Size(8, 4), VoidListener);
        let mut parser: Processor = Processor::new();
        // Separate PTY reads even in the middle of UTF-8; SGR between the gear
        // and VS16 must not split them into unrelated cells.
        for byte in "│⚙\x1b[32m\u{fe0f}\x1b[0m  │\r\n│👩‍💻  │\r\n╰────╯".bytes() {
            parser.advance(&mut term, &[byte]);
        }
        for (row, edge) in [(0, '│'), (1, '│'), (2, '╯')] {
            assert_eq!(term.grid()[at(row, 5)].c, edge);
        }
        assert_eq!(term.bounds_to_string(at(0, 2), at(0, 2)), "⚙️");
        assert_eq!(term.bounds_to_string(at(1, 2), at(1, 2)), "👩‍💻");

        // When a narrow character at the margin becomes wide, the entire
        // cluster wraps. The next glyph follows its spacer, not the old base.
        parser.advance(&mut term, "\x1b[3;8H⚙️│".as_bytes());
        assert_eq!(term.bounds_to_string(at(3, 0), at(3, 2)), "⚙️│");
    }

    fn until<T>(mut check: impl FnMut() -> Option<T>) -> T {
        let end = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(value) = check() { return value; }
            assert!(Instant::now() < end, "terminal did not report its result");
            thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn a_terminal_bell_requests_attention_but_an_osc_terminator_and_prompt_text_do_not() {
        let (input, _rx) = mpsc::channel();
        let bell = Arc::new(AtomicBool::new(false));
        let mut term = Term::new(Config::default(), &Size(80, 25), Replies { input, bell: bell.clone() });
        let mut parser: Processor = Processor::new();
        parser.advance(&mut term, b"Allow? Done!\x1b]0;window title\x07");
        assert!(!bell.load(Ordering::Relaxed));
        parser.advance(&mut term, b"\x07\x07");
        assert!(bell.swap(false, Ordering::Relaxed));
        parser.advance(&mut term, b"ordinary output");
        assert!(!bell.load(Ordering::Relaxed));
    }

    #[test]
    fn submitting_the_next_turn_leaves_scrollback_without_erasing_previous_output() {
        let folder = tempfile::tempdir().unwrap();
        let script = folder.path().join("two-turns.cmd");
        fs::write(&script, concat!("@echo off\r\n",
            "for /L %%n in (1,1,32) do echo first answer %%n\r\n",
            "echo ready>first.done\r\nset /p next=\r\n",
            "echo second answer\r\necho ready>second.done\r\nset /p wait=\r\n")).unwrap();
        let session = Session::open(script.as_os_str(), folder.path(), Size(50, 8), None, DEFAULT_HISTORY).unwrap();
        until(|| (folder.path().join("first.done").exists()
            && session.grid.lock().unwrap().history_size() >= 20).then_some(()));
        {
            let mut term = session.grid.lock().unwrap();
            term.scroll_display(alacritty_terminal::grid::Scroll::PageUp);
            let offset = term.grid().display_offset();
            assert!(offset > 0);
            // A cursor report received while reading history must not count as user input.
            let mut parser: Processor = Processor::new();
            parser.advance(&mut *term, b"\x1b[6n");
            assert_eq!(term.grid().display_offset(), offset);
        }
        session.send(b"next\r".to_vec());
        until(|| folder.path().join("second.done").exists().then_some(()));
        let term = session.grid.lock().unwrap();
        assert_eq!(term.grid().display_offset(), 0);
        assert!(term.history_size() >= 20);
    }

    #[test]
    fn scrollback_keeps_the_chosen_number_of_lines_and_shrinks_while_open() {
        let folder = tempfile::tempdir().unwrap();
        let script = folder.path().join("lines.cmd");
        fs::write(&script, "@echo off\r\nfor /L %%n in (1,1,60) do echo line %%n\r\nset /p wait=\r\n").unwrap();
        let session = Session::open(script.as_os_str(), folder.path(), Size(50, 8), None, 30).unwrap();
        until(|| (session.grid.lock().unwrap().history_size() == 30).then_some(()));
        session.set_history(5);
        assert_eq!(session.grid.lock().unwrap().history_size(), 5);
    }

    #[test]
    fn a_unicode_batch_launcher_preserves_the_directory_arguments_io_and_exit_code() {
        let folder = tempfile::tempdir().unwrap();
        let script = folder.path().join("ação & teste %TEMP%!.cmd");
        fs::write(&script, "@echo off\r\nset /p answer=\r\n>answer.txt echo %~1;%~2;%answer%;%TERM%\r\nexit /b 7\r\n").unwrap();
        let session = Session::open(script.as_os_str(), folder.path(), Size(80, 25), Some(Agent::Omp), DEFAULT_HISTORY).unwrap();
        session.resize(Size(100, 30)).unwrap();
        session.send(b"terminal input\r".to_vec());
        let exit = until(|| session.exit.lock().unwrap().clone());
        assert_eq!(exit, "Código de saída: 7");
        assert_eq!(fs::read_to_string(folder.path().join("answer.txt")).unwrap().trim_end(),
            "--approval-mode;yolo;terminal input;xterm-256color");
    }

    #[test]
    fn ordinary_powershell_descendants_stay_in_the_terminal_job_until_the_tab_closes() {
        let folder = tempfile::tempdir().unwrap();
        let script = folder.path().join("session.cmd");
        fs::write(&script, concat!("@echo off\r\n",
            "\"%SystemRoot%\\System32\\WindowsPowerShell\\v1.0\\powershell.exe\" -NoProfile -NoLogo -Command ",
            "\"[IO.File]::WriteAllText('worker.pid', [string]$PID); [Console]::ReadLine()\"\r\n")).unwrap();
        let session = Session::open(script.as_os_str(), folder.path(), Size(80, 25), None, DEFAULT_HISTORY).unwrap();
        let pid = until(|| fs::read_to_string(folder.path().join("worker.pid")).ok()?.parse::<u32>().ok());
        assert!(session.job.member_pids(&mut Vec::new()).unwrap().contains(&(pid as usize)));
        let handle = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, pid) }.unwrap();
        let worker = unsafe { OwnedHandle::from_raw_handle(handle.0) };
        drop(session);
        assert_eq!(unsafe { WaitForSingleObject(HANDLE(worker.as_raw_handle()), 5000) }, WAIT_OBJECT_0);
    }
}
