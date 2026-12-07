//! Use Windows' system ConPTY directly. The console and the session job are both
//! attributes of the initial CreateProcessW, never attached after the CLI starts.
use super::Size;
use crate::chat::process::Job;
use anyhow::{Context, Result, ensure};
use std::{
    ffi::{OsStr, OsString},
    fs::File,
    io,
    mem::{size_of, size_of_val},
    os::windows::{ffi::{OsStrExt, OsStringExt}, io::{AsRawHandle, FromRawHandle, OwnedHandle}},
    path::{Path, PathBuf},
    process::Command,
};
use windows::{
    Win32::{
        Foundation::{ERROR_INSUFFICIENT_BUFFER, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0},
        System::{
            Console::{COORD, ClosePseudoConsole, CreatePseudoConsole, HPCON, ResizePseudoConsole},
            Pipes::CreatePipe,
            SystemInformation::GetSystemDirectoryW,
            Threading::{
                CREATE_UNICODE_ENVIRONMENT, CreateProcessW, DeleteProcThreadAttributeList,
                EXTENDED_STARTUPINFO_PRESENT, GetExitCodeProcess, INFINITE,
                InitializeProcThreadAttributeList, LPPROC_THREAD_ATTRIBUTE_LIST,
                PROC_THREAD_ATTRIBUTE_JOB_LIST, PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE,
                PROCESS_INFORMATION, STARTF_USESTDHANDLES, STARTUPINFOEXW,
                UpdateProcThreadAttribute, WaitForSingleObject,
            },
        },
    },
    core::{PCWSTR, PWSTR},
};

pub(super) struct Console(HPCON);
pub(super) struct Child(OwnedHandle);

fn coordinates(size: Size) -> Result<COORD> {
    Ok(COORD { X: size.0.try_into()?, Y: size.1.try_into()? })
}

fn pipe() -> Result<(File, File)> {
    let (mut reader, mut writer) = (HANDLE::default(), HANDLE::default());
    // ConPTY requires synchronous pipes; none of their handles should be inherited.
    unsafe {
        CreatePipe(&mut reader, &mut writer, None, 0)?;
        Ok((File::from_raw_handle(reader.0), File::from_raw_handle(writer.0)))
    }
}

struct Attributes(Vec<usize>);
impl Attributes {
    fn new() -> Result<Self> {
        let mut bytes = 0;
        let size = unsafe { InitializeProcThreadAttributeList(None, 2, None, &mut bytes) };
        ensure!(size.is_err_and(|e| e.code() == ERROR_INSUFFICIENT_BUFFER.to_hresult()) && bytes != 0,
            "Não foi possível dimensionar os atributos do terminal");
        let mut storage = vec![0usize; bytes.div_ceil(size_of::<usize>())];
        unsafe { InitializeProcThreadAttributeList(Some(LPPROC_THREAD_ATTRIBUTE_LIST(storage.as_mut_ptr().cast())), 2, None, &mut bytes)? };
        Ok(Self(storage))
    }
    fn pointer(&mut self) -> LPPROC_THREAD_ATTRIBUTE_LIST {
        LPPROC_THREAD_ATTRIBUTE_LIST(self.0.as_mut_ptr().cast())
    }
}
impl Drop for Attributes {
    fn drop(&mut self) { unsafe { DeleteProcThreadAttributeList(self.pointer()) }; }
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

    pub(super) fn spawn(&self, exe: &Path, args: &[&str], directory: &Path, job: &Job, vars: Command) -> Result<Child> {
        let mut spec = Launch::new(exe, args, vars)?;
        let cwd = wide(directory.as_os_str())?;
        let handle = job.handle();
        let mut attrs = Attributes::new()?;
        let attributes = attrs.pointer();
        let mut startup = STARTUPINFOEXW::default();
        startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
        startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
        startup.StartupInfo.hStdInput = INVALID_HANDLE_VALUE;
        startup.StartupInfo.hStdOutput = INVALID_HANDLE_VALUE;
        startup.StartupInfo.hStdError = INVALID_HANDLE_VALUE;
        startup.lpAttributeList = attributes;
        let mut child = PROCESS_INFORMATION::default();
        unsafe {
            // PSEUDOCONSOLE takes the handle value; JOB_LIST takes the address of
            // an array of handles. The backing values live through CreateProcessW.
            UpdateProcThreadAttribute(attributes, 0, PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE as _,
                Some(self.0.0 as *const _), size_of::<HPCON>(), None, None)?;
            UpdateProcThreadAttribute(attributes, 0, PROC_THREAD_ATTRIBUTE_JOB_LIST as _,
                Some((&raw const handle).cast()), size_of_val(&handle), None, None)?;
            CreateProcessW(PCWSTR(spec.exe.as_ptr()), Some(PWSTR(spec.line.as_mut_ptr())), None, None, false,
                EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT,
                Some(spec.environment.as_ptr().cast()), PCWSTR(cwd.as_ptr()), &startup.StartupInfo, &mut child)
                .with_context(|| format!("Iniciar {}", exe.display()))?;
            drop(OwnedHandle::from_raw_handle(child.hThread.0));
            Ok(Child(OwnedHandle::from_raw_handle(child.hProcess.0)))
        }
    }
}
impl Drop for Console {
    fn drop(&mut self) { unsafe { ClosePseudoConsole(self.0) }; }
}
impl Child {
    pub(super) fn wait(self) -> Result<u32> {
        let handle = HANDLE(self.0.as_raw_handle());
        let mut code = 0;
        unsafe {
            if WaitForSingleObject(handle, INFINITE) != WAIT_OBJECT_0 { return Err(io::Error::last_os_error().into()); }
            GetExitCodeProcess(handle, &mut code)?;
        }
        Ok(code)
    }
}

fn wide(text: &OsStr) -> Result<Vec<u16>> {
    let mut wide: Vec<_> = text.encode_wide().collect();
    ensure!(!wide.contains(&0), "Caractere nulo no caminho do terminal");
    wide.push(0);
    Ok(wide)
}

fn system_cmd() -> Result<PathBuf> {
    let mut dir = vec![0; 260];
    loop {
        let length = unsafe { GetSystemDirectoryW(Some(&mut dir)) } as usize;
        if length == 0 { return Err(io::Error::last_os_error().into()); }
        if length < dir.len() { return Ok(PathBuf::from(OsString::from_wide(&dir[..length])).join("cmd.exe")); }
        dir.resize(length, 0);
    }
}

struct Launch { exe: Vec<u16>, line: Vec<u16>, environment: Vec<u16> }
impl Launch {
    fn new(program: &Path, args: &[&str], mut vars: Command) -> Result<Self> {
        let batch = program.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("cmd") || ext.eq_ignore_ascii_case("bat"));
        let interpreter;
        let exe = if batch { interpreter = system_cmd()?; interpreter.as_path() } else { program };
        let exe = wide(exe.as_os_str())?;
        let mut line = vec![b'"' as u16];
        line.extend_from_slice(&exe[..exe.len() - 1]);
        line.push(b'"' as u16);
        if batch {
            // Expand the script pathname once inside quotes, with delayed expansion
            // disabled. A percent or ampersand in a user's directory stays literal.
            vars.env("PHOENIX_TERMINAL_SCRIPT", program);
            line.extend(" /d /v:off /s /c \"\"%PHOENIX_TERMINAL_SCRIPT%\"".encode_utf16());
        }
        for &arg in args {
            ensure!(!arg.contains('\0'), "Caractere nulo em um argumento do terminal");
            line.extend([b' ' as u16, b'"' as u16]);
            if batch {
                // All current launcher flags are literals; do not pass an argument
                // that cmd could expand or that could terminate its quoted field.
                ensure!(!arg.contains(['"', '%', '\n', '\r']), "Argumento incompatível com um script do Windows");
                line.extend(arg.encode_utf16());
            } else {
                let mut slashes = 0;
                for c in arg.encode_utf16() {
                    if c == b'\\' as u16 { slashes += 1; continue; }
                    let quote = c == b'"' as u16;
                    line.extend(std::iter::repeat_n(b'\\' as u16, if quote { 2 * slashes + 1 } else { slashes }));
                    slashes = 0;
                    line.push(c);
                }
                line.extend(std::iter::repeat_n(b'\\' as u16, 2 * slashes));
            }
            line.push(b'"' as u16);
        }
        if batch { line.push(b'"' as u16); }
        line.push(0);
        let mut environment = Vec::new();
        for (key, value) in vars.get_envs() {
            environment.extend(key.encode_wide());
            environment.push(b'=' as u16);
            environment.extend(value.expect("no removed variables").encode_wide());
            environment.push(0);
        }
        environment.push(0);
        Ok(Self { exe, line, environment })
    }
}
