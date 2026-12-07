//! A session owns a non-inheritable Windows job, including normal CLI descendants.
use anyhow::{Context, Result, ensure};
use std::{
    io,
    mem::{offset_of, size_of, size_of_val},
    os::windows::{
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
        process::{ChildExt, CommandExt},
    },
    process::{Child, Command},
    sync::Mutex,
};
use windows::Win32::{
    Foundation::{ERROR_MORE_DATA, HANDLE},
    System::{
        JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JOBOBJECT_BASIC_PROCESS_ID_LIST,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectBasicAccountingInformation,
            JobObjectBasicProcessIdList, JobObjectExtendedLimitInformation,
            QueryInformationJobObject, SetInformationJobObject, TerminateJobObject,
        },
        Threading::{CREATE_NO_WINDOW, CREATE_SUSPENDED, ResumeThread},
    },
};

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
    pub(crate) fn handle(&self) -> HANDLE {
        HANDLE(self.handle.as_raw_handle())
    }

    /// Preserve std's Windows quoting (including .cmd launchers) and pipe setup.
    /// Only this short assignment/resume section contends with closing the tab;
    /// filesystem lookup and process creation never hold the cancellation lock.
    pub(super) fn spawn_chat(&self, command: &mut Command) -> Result<Child> {
        let mut child = command.creation_flags((CREATE_SUSPENDED | CREATE_NO_WINDOW).0).spawn()?;
        let start = || -> Result<()> {
            let stopped = self.stopped.lock().unwrap();
            ensure!(!*stopped, "A sessão já foi encerrada.");
            unsafe { AssignProcessToJobObject(self.handle(), HANDLE(child.as_raw_handle())) }
                .context("Vincular o processo à sessão de chat")?;
            let previous = unsafe { ResumeThread(HANDLE(child.main_thread_handle().as_raw_handle())) };
            if previous == u32::MAX {
                return Err(io::Error::last_os_error()).context("Retomar o agente");
            }
            ensure!(previous == 1, "Não foi possível iniciar o agente.");
            Ok(())
        };
        if let Err(error) = start() {
            if child.kill().is_ok() {
                let _ = child.wait();
            }
            return Err(error);
        }
        Ok(child)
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

    pub(crate) fn stop(&self) {
        let mut stopped = self.stopped.lock().unwrap();
        *stopped = true;
        let _ = unsafe { TerminateJobObject(self.handle(), 1) };
    }
}
