use std::io::{Read, Write};
use std::path::Path;
use std::sync::{Arc, Mutex, mpsc};
use std::thread;

use alacritty_terminal::Term;
use alacritty_terminal::event::{Event, EventListener};
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::term::Config;
use alacritty_terminal::vte::ansi::Processor;
use anyhow::{Context, Result};
use portable_pty::{ChildKiller, CommandBuilder, MasterPty, PtySize, native_pty_system};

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
impl Size {
    fn pty(self) -> PtySize {
        PtySize {
            cols: self.0 as u16,
            rows: self.1 as u16,
            pixel_width: 0,
            pixel_height: 0,
        }
    }
}

#[derive(Clone)]
pub struct Replies(mpsc::Sender<Vec<u8>>);
impl EventListener for Replies {
    fn send_event(&self, event: Event) {
        if let Event::PtyWrite(data) = event {
            let _ = self.0.send(data.into_bytes());
        }
    }
}

pub struct Session {
    pub grid: Arc<Mutex<Term<Replies>>>,
    pub exit: Arc<Mutex<Option<String>>>,
    pub ready: Arc<std::sync::atomic::AtomicBool>,
    pub updates: async_channel::Receiver<()>,
    input: mpsc::Sender<Vec<u8>>,
    master: Box<dyn MasterPty + Send>,
    killer: Box<dyn ChildKiller + Send + Sync>,
}
impl Session {
    pub fn running(&self) -> bool {
        self.exit.lock().unwrap().is_none()
    }
    pub fn open(program: &std::ffi::OsStr, directory: &Path, size: Size) -> Result<Self> {
        anyhow::ensure!(
            directory.is_dir(),
            "Directory unavailable: {}",
            directory.display()
        );
        let exe = which::which(program)
            .or_else(|err| {
                if program == std::ffi::OsStr::new("pwsh") {
                    which::which("powershell")
                } else {
                    Err(err)
                }
            })
            .with_context(|| format!("Cannot locate {}", program.to_string_lossy()))?;
        let pair = native_pty_system().openpty(size.pty())?;
        let mut read = pair.master.try_clone_reader()?;
        let mut write = pair.master.take_writer()?;
        let mut cmd = CommandBuilder::new(exe);
        cmd.cwd(directory);
        cmd.env("TERM", "xterm-256color");
        let mut child = pair.slave.spawn_command(cmd)?;
        drop(pair.slave);
        let killer = child.clone_killer();
        let (input, rx) = mpsc::channel::<Vec<u8>>();
        let grid = Arc::new(Mutex::new(Term::new(
            Config::default(),
            &size,
            Replies(input.clone()),
        )));
        let exit = Arc::new(Mutex::new(None));
        let (wake, updates) = async_channel::bounded(1);
        let term = grid.clone();
        let ready = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let received = ready.clone();
        let update = wake.clone();
        thread::spawn(move || {
            let mut parser: Processor = Processor::new();
            let mut buf = [0; 16384];
            while let Ok(n) = read.read(&mut buf) {
                if n == 0 {
                    break;
                }
                parser.advance(&mut *term.lock().unwrap(), &buf[..n]);
                received.store(true, std::sync::atomic::Ordering::Relaxed);
                let _ = update.try_send(());
            }
        });
        thread::spawn(move || {
            for bytes in rx {
                if write.write_all(&bytes).and_then(|_| write.flush()).is_err() {
                    break;
                }
            }
        });
        let status = exit.clone();
        thread::spawn(move || {
            *status.lock().unwrap() = Some(match child.wait() {
                Ok(s) => format!("Exited: {}", s.exit_code()),
                Err(e) => e.to_string(),
            });
            let _ = wake.try_send(());
        });
        Ok(Self {
            grid,
            exit,
            ready,
            updates,
            input,
            master: pair.master,
            killer,
        })
    }
    pub fn send(&self, bytes: Vec<u8>) {
        let _ = self.input.send(bytes);
    }
    pub fn resize(&self, size: Size) -> Result<()> {
        self.master.resize(size.pty())?;
        self.grid.lock().unwrap().resize(size);
        Ok(())
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        if self.exit.lock().unwrap().is_none() {
            let _ = self.killer.kill();
        }
    }
}
