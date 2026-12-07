mod conpty;
mod environment;

pub(crate) use environment::initialize_environment;

use crate::chat::{Agent, process::Job};
use crate::paste::ImagePaste;
use gpui::Image;
use std::cell::RefCell;
use std::io::{Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;

use alacritty_terminal::Term;
use alacritty_terminal::event::{Event, EventListener};
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::term::{Config, TermMode};
use alacritty_terminal::vte::ansi::Processor;
use anyhow::Result;
use tempfile::TempPath;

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
    pub updates: async_channel::Receiver<()>,
    pub bell: Arc<AtomicBool>,
    input: mpsc::Sender<Input>,
    images: RefCell<Vec<TempPath>>,
    master: conpty::Console,
}
impl Session {
    pub fn running(&self) -> bool {
        self.exit.lock().unwrap().is_none()
    }
    pub fn open(program: &std::ffi::OsStr, directory: &Path, size: Size, full_agent: Option<Agent>) -> Result<Self> {
        anyhow::ensure!(
            directory.is_dir(),
            "Pasta indisponível: {}",
            directory.display()
        );
        let (exe, vars) = environment::prepare(program)?;
        let job = Arc::new(Job::new()?);
        let (master, mut read, mut write) = conpty::Console::open(size)?;
        let args = full_agent.map_or(&[][..], Agent::full_terminal_args);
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
            bell,
            input,
            images: RefCell::default(),
            master,
        })
    }
    pub fn send(&self, bytes: Vec<u8>) {
        let _ = self.input.send(Input::Bytes(bytes));
    }
    pub fn paste_image(&self, image: Image) -> Result<async_channel::Receiver<String>> {
        let bracketed = self.grid.lock().unwrap().mode().contains(TermMode::BRACKETED_PASTE);
        let (paste, path, errors) = ImagePaste::prepare(image, bracketed)?;
        self.input.send(Input::Image(paste)).map_err(|_| anyhow::anyhow!("Terminal encerrado"))?;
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
    fn a_unicode_batch_launcher_preserves_the_directory_arguments_io_and_exit_code() {
        let folder = tempfile::tempdir().unwrap();
        let script = folder.path().join("ação & teste %TEMP%!.cmd");
        fs::write(&script, "@echo off\r\nset /p answer=\r\n>answer.txt echo %~1;%~2;%answer%;%TERM%\r\nexit /b 7\r\n").unwrap();
        let session = Session::open(script.as_os_str(), folder.path(), Size(80, 25), Some(Agent::Omp)).unwrap();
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
        let session = Session::open(script.as_os_str(), folder.path(), Size(80, 25), None).unwrap();
        let pid = until(|| fs::read_to_string(folder.path().join("worker.pid")).ok()?.parse::<u32>().ok());
        assert!(session.job.member_pids(&mut Vec::new()).unwrap().contains(&(pid as usize)));
        let handle = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, pid) }.unwrap();
        let worker = unsafe { OwnedHandle::from_raw_handle(handle.0) };
        drop(session);
        assert_eq!(unsafe { WaitForSingleObject(HANDLE(worker.as_raw_handle()), 5000) }, WAIT_OBJECT_0);
    }
}
