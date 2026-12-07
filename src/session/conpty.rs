//! Use Windows' system ConPTY directly. The console and the session job are both
//! attributes of the initial CreateProcessW, never attached after the CLI starts.
use super::Size;
use crate::chat::process::{Child, Job, pipe};
use anyhow::{Context, Result};
use std::{
    ffi::OsStr,
    fs::File,
    os::windows::io::AsRawHandle,
    path::Path,
    process::Command,
};
use windows::Win32::{
    Foundation::HANDLE,
    System::Console::{COORD, ClosePseudoConsole, CreatePseudoConsole, HPCON, ResizePseudoConsole},
};

pub(super) struct Console(HPCON);

fn coordinates(size: Size) -> Result<COORD> {
    Ok(COORD { X: size.0.try_into()?, Y: size.1.try_into()? })
}

impl Console {
    pub(super) fn open(size: Size) -> Result<(Self, File, File)> {
        let (input, write) = pipe()?;
        let (read, output) = pipe()?;
        // Keep the Windows Terminal resize quirk and Win32 input mode. Each tab
        // starts at its own origin, so no cursor inheritance handshake is needed.
        let console = unsafe { CreatePseudoConsole(coordinates(size)?, HANDLE(input.as_raw_handle()),
            HANDLE(output.as_raw_handle()), 0x2 | 0x4) }.context("Criar o console do Windows")?;
        Ok((Self(console), read, write))
    }

    pub(super) fn resize(&self, size: Size) -> Result<()> {
        unsafe { ResizePseudoConsole(self.0, coordinates(size)?) }?;
        Ok(())
    }

    pub(super) fn spawn<'a>(&self, exe: &Path, args: impl Iterator<Item = &'a OsStr>, directory: &Path, job: &Job, vars: Command) -> Result<Child> {
        job.spawn_console(self.0, exe, args, directory, vars)
    }
}
impl Drop for Console {
    fn drop(&mut self) { unsafe { ClosePseudoConsole(self.0) }; }
}
