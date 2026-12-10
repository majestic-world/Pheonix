//! Windows process creation shared by chat pipes and ConPTY. Both attach the job at creation.
use anyhow::{Context, Result, ensure};
use std::{
    ffi::{OsStr, OsString},
    fs::File,
    io,
    mem::{offset_of, size_of, size_of_val},
    os::windows::{ffi::{OsStrExt, OsStringExt}, io::{AsRawHandle, FromRawHandle, OwnedHandle}},
    path::{Path, PathBuf},
    process::{self, Command, Output, Stdio},
    sync::Mutex,
};
use windows::core::{BOOL, PCWSTR, PWSTR};
use windows::Win32::{
    Foundation::{ERROR_INSUFFICIENT_BUFFER, ERROR_MORE_DATA, HANDLE, HANDLE_FLAG_INHERIT, HWND,
        INVALID_HANDLE_VALUE, LPARAM, SetHandleInformation, WAIT_OBJECT_0, WAIT_TIMEOUT},
    System::{
        Console::HPCON,
        JobObjects::{
            CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JOBOBJECT_BASIC_PROCESS_ID_LIST,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectBasicAccountingInformation,
            JobObjectBasicProcessIdList, JobObjectExtendedLimitInformation,
            QueryInformationJobObject, SetInformationJobObject, TerminateJobObject,
        },
        Pipes::CreatePipe,
        SystemInformation::GetSystemDirectoryW,
        Threading::{
            CREATE_NO_WINDOW, CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT, CreateProcessW,
            DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT, GetExitCodeProcess, INFINITE,
            InitializeProcThreadAttributeList, LPPROC_THREAD_ATTRIBUTE_LIST, PROC_THREAD_ATTRIBUTE_HANDLE_LIST,
            PROC_THREAD_ATTRIBUTE_JOB_LIST, PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE, PROCESS_INFORMATION,
            ResumeThread, STARTF_USESTDHANDLES, STARTUPINFOEXW, UpdateProcThreadAttribute, WaitForSingleObject,
        },
    },
    UI::WindowsAndMessaging::{EnumWindows, GW_OWNER, GetWindow, GetWindowThreadProcessId, IsWindowVisible},
};

// HANDLE_LIST constrains our child, not a concurrent std::Command (which inherits broadly).
// All Phoenix launches that enable inheritance participate; never hold this across child I/O.
// Third-party code calling CreateProcess with unrestricted inheritance cannot share this guarantee.
static INHERIT_HANDLES: Mutex<()> = Mutex::new(());

pub(crate) fn spawn_command(command: &mut Command) -> io::Result<process::Child> {
    let _guard = INHERIT_HANDLES.lock().unwrap();
    command.spawn()
}

pub(crate) fn command_output(command: &mut Command) -> io::Result<Output> {
    spawn_command(command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()))?
        .wait_with_output()
}

pub(crate) fn pipe() -> Result<(File, File)> {
    let (mut reader, mut writer) = (HANDLE::default(), HANDLE::default());
    // Both ends start synchronous and non-inheritable.
    unsafe {
        CreatePipe(&mut reader, &mut writer, None, 0)?;
        Ok((File::from_raw_handle(reader.0), File::from_raw_handle(writer.0)))
    }
}

pub(crate) struct Child(OwnedHandle);
pub(crate) struct PipedChild {
    pub child: Child,
    pub stdin: File,
    pub stdout: File,
    pub stderr: File,
}

impl Child {
    pub(super) fn wait_for(&self, timeout: u32) -> Result<Option<u32>> {
        let handle = HANDLE(self.0.as_raw_handle());
        match unsafe { WaitForSingleObject(handle, timeout) } {
            WAIT_OBJECT_0 => {
                let mut code = 0;
                unsafe { GetExitCodeProcess(handle, &mut code)? };
                Ok(Some(code))
            }
            WAIT_TIMEOUT => Ok(None),
            _ => Err(io::Error::last_os_error().into()),
        }
    }

    pub(crate) fn wait(&self) -> Result<u32> {
        Ok(self.wait_for(INFINITE)?.expect("an infinite wait cannot time out"))
    }
}

pub(crate) struct Job {
    handle: OwnedHandle,
    stopped: Mutex<bool>,
}
impl Job {
    pub fn new() -> Result<Self> {
        // No name or inheritable handle: dropping the last owner also cleans up on app exit.
        let handle = unsafe { CreateJobObjectW(None, None)? };
        let job = Self {
            handle: unsafe { OwnedHandle::from_raw_handle(handle.0) },
            stopped: Mutex::new(false),
        };
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        unsafe {
            SetInformationJobObject(
                handle,
                JobObjectExtendedLimitInformation,
                (&raw const limits).cast(),
                size_of_val(&limits) as u32,
            )?;
        }
        Ok(job)
    }
    fn handle(&self) -> HANDLE {
        HANDLE(self.handle.as_raw_handle())
    }

    fn create_suspended_chat<'a>(
        &self, exe: &Path, args: impl IntoIterator<Item = &'a str>, cwd: &Path,
        cancelled: &impl Fn() -> bool,
    ) -> Result<(PipedChild, OwnedHandle)>
    {
        let mut launch = Launch::new(exe, args, cwd, None)?;
        let (input, stdin) = pipe()?;
        let (stdout, output) = pipe()?;
        let (stderr, error) = pipe()?;
        let (child, thread) = {
            let _guard = INHERIT_HANDLES.lock().unwrap();
            // Declare the owners after the guard: even on error the inheritable handles
            // must be closed before another Command is allowed to enter CreateProcess.
            let ends = [input, output, error];
            let handles = ends.each_ref().map(|file| HANDLE(file.as_raw_handle()));
            for handle in handles {
                unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT.0, HANDLE_FLAG_INHERIT)? };
            }
            ensure!(!cancelled(), "A sessão já foi encerrada.");
            launch.create(self, Startup::Pipes(&handles))?
        };
        Ok((PipedChild { child, stdin, stdout, stderr }, thread))
    }

    pub(super) fn spawn_chat<'a>(
        &self, exe: &Path, args: impl IntoIterator<Item = &'a str>, cwd: &Path,
        cancelled: impl Fn() -> bool,
    ) -> Result<PipedChild> {
        ensure!(!cancelled() && !*self.stopped.lock().unwrap(), "A sessão já foi encerrada.");
        let (child, thread) = self.create_suspended_chat(exe, args, cwd, &cancelled)?;
        // Creation (including on a network filesystem) never holds the tab's stop lock.
        // The child is already in the job even if Phoenix exits before this point.
        let start = || -> Result<()> {
            let stopped = self.stopped.lock().unwrap();
            ensure!(!*stopped && !cancelled(), "A sessão já foi encerrada.");
            let previous = unsafe { ResumeThread(HANDLE(thread.as_raw_handle())) };
            if previous == u32::MAX { return Err(io::Error::last_os_error()).context("Retomar o agente"); }
            ensure!(previous == 1, "Não foi possível iniciar o agente.");
            Ok(())
        };
        if let Err(error) = start() {
            // A stop may have completed before CreateProcess entered the job.
            self.stop();
            return Err(error);
        }
        Ok(child)
    }

    pub(crate) fn spawn_console<'a>(&self, console: HPCON, exe: &Path, args: impl Iterator<Item = &'a OsStr>, cwd: &Path, vars: Command) -> Result<Child> {
        let mut launch = Launch::new(exe, args, cwd, Some(vars))?;
        Ok(launch.create(self, Startup::Console(console))
            .with_context(|| format!("Iniciar {}", exe.display()))?.0)
    }

    pub(crate) fn has_active_members(&self) -> Result<bool> {
        let mut info = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
        unsafe {
            QueryInformationJobObject(Some(self.handle()), JobObjectBasicAccountingInformation,
                (&raw mut info).cast(), size_of_val(&info) as u32, None)
        }.context("Consultar os processos ativos da sessão")?;
        Ok(info.ActiveProcesses != 0)
    }

    pub(crate) fn member_pids<'a>(&self, buffer: &'a mut Vec<usize>) -> Result<&'a [usize]> {
        const HEADER: usize = offset_of!(JOBOBJECT_BASIC_PROCESS_ID_LIST, ProcessIdList) / size_of::<usize>();
        if buffer.is_empty() { buffer.resize(HEADER + 16, 0); }
        loop {
            let bytes = u32::try_from(size_of_val(buffer.as_slice()))?;
            let list = buffer.as_mut_ptr().cast::<JOBOBJECT_BASIC_PROCESS_ID_LIST>();
            let result = unsafe {
                QueryInformationJobObject(Some(self.handle()), JobObjectBasicProcessIdList,
                    list.cast(), bytes, None)
            };
            match result {
                Ok(()) => {
                    let (assigned, count) = unsafe {
                        ((*list).NumberOfAssignedProcesses as usize, (*list).NumberOfProcessIdsInList as usize)
                    };
                    if assigned == count {
                        return buffer.get(HEADER..HEADER + count).context("Lista de processos inválida");
                    }
                    buffer.resize(HEADER + assigned.max(buffer.len() * 2), 0);
                }
                Err(error) if error.code() == ERROR_MORE_DATA.to_hresult() => buffer.resize(buffer.len() * 2, 0),
                Err(error) => return Err(error.into()),
            }
        }
    }

    /// Whether a process of this job shows a top-level window: a launched app is up.
    pub(crate) fn has_visible_window(&self) -> Result<bool> {
        struct Search {
            pids: Vec<u32>,
            found: bool,
        }
        unsafe extern "system" fn visit(window: HWND, data: LPARAM) -> BOOL {
            // SAFETY: `data` is the `Search` borrowed for the duration of EnumWindows.
            let search = unsafe { &mut *(data.0 as *mut Search) };
            let mut pid = 0;
            unsafe { GetWindowThreadProcessId(window, Some(&mut pid)) };
            let owned = unsafe { GetWindow(window, GW_OWNER) }.is_ok_and(|owner| !owner.is_invalid());
            search.found = search.pids.contains(&pid) && !owned && unsafe { IsWindowVisible(window) }.as_bool();
            (!search.found).into()
        }
        let mut buffer = Vec::new();
        let pids = self.member_pids(&mut buffer)?.iter().filter_map(|&pid| u32::try_from(pid).ok()).collect();
        let mut search = Search { pids, found: false };
        // Stopping early reports an error without one; the flag carries the answer.
        let _ = unsafe { EnumWindows(Some(visit), LPARAM((&raw mut search) as isize)) };
        Ok(search.found)
    }

    pub(crate) fn stop(&self) {
        let mut stopped = self.stopped.lock().unwrap();
        *stopped = true;
        let _ = unsafe { TerminateJobObject(self.handle(), 1) };
    }
}

struct Attributes(Vec<usize>);
impl Attributes {
    fn new() -> Result<Self> {
        let mut bytes = 0;
        let size = unsafe { InitializeProcThreadAttributeList(None, 2, None, &mut bytes) };
        ensure!(size.is_err_and(|e| e.code() == ERROR_INSUFFICIENT_BUFFER.to_hresult()) && bytes != 0,
            "Não foi possível dimensionar os atributos do processo");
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

enum Startup<'a> { Console(HPCON), Pipes(&'a [HANDLE; 3]) }

struct Launch { exe: Vec<u16>, line: Vec<u16>, cwd: Vec<u16>, environment: Option<Vec<u16>> }
impl Launch {
    fn new(program: &Path, args: impl IntoIterator<Item = impl AsRef<OsStr>>, cwd: &Path, vars: Option<Command>) -> Result<Self> {
        let batch = program.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("cmd") || ext.eq_ignore_ascii_case("bat"));
        let interpreter;
        let exe = if batch { interpreter = system_cmd()?; interpreter.as_path() } else { program };
        let exe = wide(exe.as_os_str())?;
        let mut line = vec![b'"' as u16];
        line.extend_from_slice(&exe[..exe.len() - 1]);
        line.push(b'"' as u16);
        if batch {
            line.extend(" /d /e:on /v:off /s /c \"\"".encode_utf16());
            for c in program.as_os_str().encode_wide() {
                ensure!(!matches!(c, 0 | 10 | 13 | 34), "Caminho de script inválido");
                // Like std's batch argument quoting: the zero-length substring consumes
                // the adjacent expansion, leaving a literal percent without changing env.
                if c == b'%' as u16 { line.extend("%%cd:~,%".encode_utf16()); }
                else { line.push(c); }
            }
            line.push(b'"' as u16);
        }
        for arg in args {
            let arg = arg.as_ref();
            let bytes = arg.as_encoded_bytes();
            ensure!(!bytes.contains(&0), "Caractere nulo em um argumento");
            line.push(b' ' as u16);
            if batch {
                // A batch script sees quote characters in %1; keep plain CLI flags plain.
                ensure!(!bytes.iter().any(|b| matches!(b, b'"' | b'%' | b'\n' | b'\r')), "Argumento incompatível com um script do Windows");
                let quote = bytes.is_empty() || !bytes.iter().all(|b| b.is_ascii_alphanumeric() || b"-._/".contains(b));
                if quote { line.push(b'"' as u16); }
                line.extend(arg.encode_wide());
                if quote { line.push(b'"' as u16); }
            } else {
                line.push(b'"' as u16);
                let mut slashes = 0;
                for c in arg.encode_wide() {
                    if c == b'\\' as u16 { slashes += 1; continue; }
                    let quote = c == b'"' as u16;
                    line.extend(std::iter::repeat_n(b'\\' as u16, if quote { 2 * slashes + 1 } else { slashes }));
                    slashes = 0;
                    line.push(c);
                }
                line.extend(std::iter::repeat_n(b'\\' as u16, 2 * slashes));
                line.push(b'"' as u16);
            }
        }
        if batch { line.push(b'"' as u16); }
        line.push(0);
        // NULL means the exact native inherited block for chat, including drive directories.
        let environment = vars.map(|vars| {
            let mut block = Vec::new();
            for (key, value) in vars.get_envs() {
                block.extend(key.encode_wide());
                block.push(b'=' as u16);
                block.extend(value.expect("complete terminal environment").encode_wide());
                block.push(0);
            }
            block.push(0);
            block
        });
        Ok(Self { exe, line, cwd: wide(cwd.as_os_str())?, environment })
    }

    fn create(&mut self, job: &Job, mode: Startup<'_>) -> Result<(Child, OwnedHandle)> {
        let handle = job.handle();
        let mut attrs = Attributes::new()?;
        let attributes = attrs.pointer();
        let mut startup = STARTUPINFOEXW::default();
        startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
        startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
        startup.lpAttributeList = attributes;
        let mut flags = EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT;
        let inherit = matches!(mode, Startup::Pipes(_));
        let mut child = PROCESS_INFORMATION::default();
        unsafe {
            // JOB_LIST and HANDLE_LIST point to arrays; PSEUDOCONSOLE takes the handle
            // value itself. All backing handles and arrays outlive the attribute list.
            UpdateProcThreadAttribute(attributes, 0, PROC_THREAD_ATTRIBUTE_JOB_LIST as _,
                Some((&raw const handle).cast()), size_of_val(&handle), None, None)?;
            match mode {
                Startup::Console(console) => {
                    startup.StartupInfo.hStdInput = INVALID_HANDLE_VALUE;
                    startup.StartupInfo.hStdOutput = INVALID_HANDLE_VALUE;
                    startup.StartupInfo.hStdError = INVALID_HANDLE_VALUE;
                    UpdateProcThreadAttribute(attributes, 0, PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE as _,
                        Some(console.0 as *const _), size_of::<HPCON>(), None, None)?;
                }
                Startup::Pipes(handles) => {
                    [startup.StartupInfo.hStdInput, startup.StartupInfo.hStdOutput, startup.StartupInfo.hStdError] = *handles;
                    UpdateProcThreadAttribute(attributes, 0, PROC_THREAD_ATTRIBUTE_HANDLE_LIST as _,
                        Some(handles.as_ptr().cast()), size_of_val(handles), None, None)?;
                    flags |= CREATE_NO_WINDOW | CREATE_SUSPENDED;
                }
            }
            CreateProcessW(PCWSTR(self.exe.as_ptr()), Some(PWSTR(self.line.as_mut_ptr())), None, None, inherit, flags,
                self.environment.as_ref().map(|v| v.as_ptr().cast()), PCWSTR(self.cwd.as_ptr()), &startup.StartupInfo, &mut child)?;
            Ok((Child(OwnedHandle::from_raw_handle(child.hProcess.0)), OwnedHandle::from_raw_handle(child.hThread.0)))
        }
    }
}

fn wide(text: &OsStr) -> Result<Vec<u16>> {
    let mut wide: Vec<_> = text.encode_wide().collect();
    ensure!(!wide.contains(&0), "Caractere nulo no caminho");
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

#[cfg(test)]
mod tests {
    use super::Job;
    use std::{env, os::windows::io::AsRawHandle};
    use windows::Win32::{Foundation::HANDLE, System::Threading::TerminateProcess};

    #[test]
    fn losing_the_job_between_creation_and_resume_terminates_the_suspended_process() {
        let folder = tempfile::tempdir().unwrap();
        let job = Job::new().unwrap();
        let (agent, _thread) = job.create_suspended_chat(&env::current_exe().unwrap(),
            ["--list", "no-matching-tests"], folder.path(), &|| false).unwrap();
        assert_eq!(agent.child.wait_for(0).unwrap(), None);
        drop(job);
        let exited = agent.child.wait_for(5000);
        if !matches!(exited, Ok(Some(_))) {
            // Leave no suspended fixture behind even if job assignment regresses.
            unsafe { TerminateProcess(HANDLE(agent.child.0.as_raw_handle()), 1).unwrap() };
        }
        assert!(exited.unwrap().is_some());
    }
}
