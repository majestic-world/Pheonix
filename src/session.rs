use crate::chat::Agent;
use crate::paste::ImagePaste;
use gpui::Image;
use std::cell::RefCell;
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

enum Input {
    Bytes(Vec<u8>),
    Image(ImagePaste),
}

#[derive(Clone)]
pub struct Replies(mpsc::Sender<Input>);
impl EventListener for Replies {
    fn send_event(&self, event: Event) {
        if let Event::PtyWrite(data) = event {
            let _ = self.0.send(Input::Bytes(data.into_bytes()));
        }
    }
}

pub struct Session {
    pub(crate) pid: Option<u32>,
    pub grid: Arc<Mutex<Term<Replies>>>,
    pub exit: Arc<Mutex<Option<String>>>,
    pub updates: async_channel::Receiver<()>,
    input: mpsc::Sender<Input>,
    images: RefCell<Vec<TempPath>>,
    master: Box<dyn MasterPty + Send>,
    killer: Box<dyn ChildKiller + Send + Sync>,
}
impl Session {
    pub fn running(&self) -> bool {
        self.exit.lock().unwrap().is_none()
    }
    pub fn open(program: &std::ffi::OsStr, directory: &Path, size: Size, full_agent: Option<Agent>) -> Result<Self> {
        anyhow::ensure!(
            directory.is_dir(),
            "Directory unavailable: {}",
            directory.display()
        );
        let exe = which::which(program)
            .with_context(|| format!("Cannot locate {}", program.to_string_lossy()))?;
        let pair = native_pty_system().openpty(size.pty())?;
        let mut read = pair.master.try_clone_reader()?;
        let mut write = pair.master.take_writer()?;
        let mut cmd = CommandBuilder::new(exe);
        if let Some(agent) = full_agent {
            cmd.args(agent.full_terminal_args());
        }
        cmd.cwd(directory);
        cmd.env("TERM", "xterm-256color");
        let mut child = pair.slave.spawn_command(cmd)?;
        let pid = child.process_id();
        drop(pair.slave);
        let killer = child.clone_killer();
        let (input, rx) = mpsc::channel();
        let grid = Arc::new(Mutex::new(Term::new(
            Config::default(),
            &size,
            Replies(input.clone()),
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
                Ok(s) => format!("Exited: {}", s.exit_code()),
                Err(e) => e.to_string(),
            });
            let _ = wake.try_send(());
        });
        Ok(Self {
            pid,
            grid,
            exit,
            updates,
            input,
            images: RefCell::default(),
            master: pair.master,
            killer,
        })
    }
    pub fn send(&self, bytes: Vec<u8>) {
        let _ = self.input.send(Input::Bytes(bytes));
    }
    pub fn paste_image(&self, image: Image) -> Result<async_channel::Receiver<String>> {
        let (paste, path, errors) = ImagePaste::prepare(image)?;
        self.input.send(Input::Image(paste)).map_err(|_| anyhow::anyhow!("Terminal encerrado"))?;
        self.images.borrow_mut().push(path);
        Ok(errors)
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
