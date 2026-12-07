mod conpty;
mod environment;

pub(crate) use environment::initialize_environment;

use crate::chat::{Agent, process::Job};
use crate::paste::ImagePaste;
use gpui::Image;
use std::cell::RefCell;
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{Read, Write};
use std::os::windows::{ffi::OsStringExt, fs::OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;

use alacritty_terminal::Term;
use alacritty_terminal::event::{Event, EventListener};
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::term::{Config, TermMode};
use alacritty_terminal::vte::ansi::Processor;
use anyhow::{Context, Result};
use tempfile::{NamedTempFile, TempPath};
use windows::Win32::{
    Storage::FileSystem::{FILE_FLAG_DELETE_ON_CLOSE, FILE_SHARE_READ},
    System::Com::CoTaskMemFree,
    UI::Shell::{FOLDERID_LocalAppData, KF_FLAG_DEFAULT, SHGetKnownFolderPath},
};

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

fn fullscreen_overlay() -> Result<NamedTempFile> {
    // Use the account's private known folder, not a TEMP override inherited from a workspace.
    let known = unsafe { SHGetKnownFolderPath(&FOLDERID_LocalAppData, KF_FLAG_DEFAULT, None)? };
    let parent = PathBuf::from(unsafe { OsString::from_wide(known.as_wide()) });
    unsafe { CoTaskMemFree(Some(known.0.cast())) };
    // Atomic creation; other handles may read but never write, rename or replace the file.
    // The kernel removes it on last close, including after a crash or a failed launch.
    let mut overlay = tempfile::Builder::new().prefix("Phoenix OMP ").suffix(".yml").disable_cleanup(true)
        .make_in(parent, |path| File::options().write(true).create_new(true).share_mode(FILE_SHARE_READ.0)
            .custom_flags(FILE_FLAG_DELETE_ON_CLOSE.0).open(path))?;
    overlay.write_all(b"tui:\n  screen: fullscreen\n")?;
    Ok(overlay)
}

pub struct Session {
    pub(crate) job: Arc<Job>,
    pub grid: Arc<Mutex<Term<Replies>>>,
    pub exit: Arc<Mutex<Option<String>>>,
    repaint: async_channel::WeakSender<()>,
    pub updates: async_channel::Receiver<()>,
    pub bell: Arc<AtomicBool>,
    input: mpsc::Sender<Input>,
    images: RefCell<Vec<TempPath>>,
    master: conpty::Console,
    _omp_overlay: Option<NamedTempFile>,
}
impl Session {
    pub fn running(&self) -> bool {
        self.exit.lock().unwrap().is_none()
    }
    pub fn open(program: &OsStr, directory: &Path, size: Size, full_agent: Option<Agent>, omp_fullscreen: bool) -> Result<Self> {
        anyhow::ensure!(
            directory.is_dir(),
            "Pasta indisponível: {}",
            directory.display()
        );
        let (exe, vars) = environment::prepare(program)?;
        let overlay = omp_fullscreen.then(fullscreen_overlay).transpose()
            .context("Preparar o modo tela cheia do OMP")?;
        let job = Arc::new(Job::new()?);
        let (master, mut read, mut write) = conpty::Console::open(size)?;
        let flags = full_agent.map_or(&[][..], Agent::full_terminal_args);
        let args = flags.iter().map(OsStr::new)
            .chain(overlay.iter().flat_map(|file| [OsStr::new("--config"), file.path().as_os_str()]));
        let child = master.spawn(&exe, args, directory, &job, vars)?;
        let (input, rx) = mpsc::channel();
        let bell = Arc::new(AtomicBool::new(false));
        let grid = Arc::new(Mutex::new(Term::new(
            Config::default(),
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
        thread::spawn(move || {
            *status.lock().unwrap() = Some(match child.wait() {
                Ok(code) => format!("Código de saída: {code}"),
                Err(e) => format!("Falha ao aguardar o processo: {e}"),
            });
            let _ = wake.try_send(());
        });
        Ok(Self {
            job,
            grid,
            exit,
            updates,
            repaint,
            bell,
            input,
            images: RefCell::default(),
            master,
            _omp_overlay: overlay,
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
}
impl Drop for Session {
    fn drop(&mut self) {
        self.job.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, time::{Duration, Instant}};
    use windows::Win32::{
        Foundation::{HANDLE, WAIT_OBJECT_0},
        System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject},
    };
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};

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
        let session = Session::open(script.as_os_str(), folder.path(), Size(50, 8), None, false).unwrap();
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
    fn a_unicode_batch_launcher_preserves_the_directory_arguments_io_and_exit_code() {
        let folder = tempfile::tempdir().unwrap();
        let script = folder.path().join("ação & teste %TEMP%!.cmd");
        fs::write(&script, "@echo off\r\nset /p answer=\r\n>answer.txt echo %~1;%~2;%answer%;%TERM%\r\nexit /b 7\r\n").unwrap();
        let session = Session::open(script.as_os_str(), folder.path(), Size(80, 25), Some(Agent::Omp), false).unwrap();
        session.resize(Size(100, 30)).unwrap();
        session.send(b"terminal input\r".to_vec());
        let exit = until(|| session.exit.lock().unwrap().clone());
        assert_eq!(exit, "Código de saída: 7");
        assert_eq!(fs::read_to_string(folder.path().join("answer.txt")).unwrap().trim_end(),
            "--approval-mode;yolo;terminal input;xterm-256color");
    }

    #[test]
    fn omp_fullscreen_overlay_is_an_independent_private_launch_argument() {
        for fullscreen in [false, true] {
            for full_access in [false, true] {
                let project = tempfile::tempdir().unwrap();
                let script = project.path().join("agent launcher.cmd");
                fs::write(&script, concat!("@echo off\r\n",
                    "if \"%~1\"==\"--approval-mode\" (\r\n if not \"%~2\"==\"yolo\" exit /b 2\r\n",
                    " echo yes>approved\r\n shift\r\n shift\r\n)\r\n",
                    "if \"%~1\"==\"--config\" (\r\n if not exist \"%~2\" exit /b 3\r\n",
                    " echo yes>configured\r\n shift\r\n shift\r\n)\r\n",
                    "if not \"%~1\"==\"\" exit /b 4\r\nexit /b 0\r\n")).unwrap();
                let session = Session::open(script.as_os_str(), project.path(), Size(80, 25),
                    full_access.then_some(Agent::Omp), fullscreen).unwrap();
                assert_eq!(until(|| session.exit.lock().unwrap().clone()), "Código de saída: 0");
                assert_eq!(project.path().join("approved").exists(), full_access);
                assert_eq!(project.path().join("configured").exists(), fullscreen);
                if fullscreen {
                    let path = session._omp_overlay.as_ref().unwrap().path().to_owned();
                    assert!(path.is_absolute() && !path.canonicalize().unwrap().starts_with(project.path().canonicalize().unwrap()));
                    assert_eq!(fs::read(&path).unwrap(), b"tui:\n  screen: fullscreen\n");
                    assert!(fs::write(&path, b"replacement").is_err());
                    assert!(fs::remove_file(&path).is_err());
                    drop(session);
                    assert!(!path.exists());
                }
            }
        }
    }

    #[test]
    fn ordinary_powershell_descendants_stay_in_the_terminal_job_until_the_tab_closes() {
        let folder = tempfile::tempdir().unwrap();
        let script = folder.path().join("session.cmd");
        fs::write(&script, concat!("@echo off\r\n",
            "\"%SystemRoot%\\System32\\WindowsPowerShell\\v1.0\\powershell.exe\" -NoProfile -NoLogo -Command ",
            "\"[IO.File]::WriteAllText('worker.pid', [string]$PID); [Console]::ReadLine()\"\r\n")).unwrap();
        let session = Session::open(script.as_os_str(), folder.path(), Size(80, 25), None, false).unwrap();
        let pid = until(|| fs::read_to_string(folder.path().join("worker.pid")).ok()?.parse::<u32>().ok());
        assert!(session.job.member_pids(&mut Vec::new()).unwrap().contains(&(pid as usize)));
        let handle = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, pid) }.unwrap();
        let worker = unsafe { OwnedHandle::from_raw_handle(handle.0) };
        drop(session);
        assert_eq!(unsafe { WaitForSingleObject(HANDLE(worker.as_raw_handle()), 5000) }, WAIT_OBJECT_0);
    }
}
