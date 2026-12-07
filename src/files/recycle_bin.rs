use std::{cell::Cell, io, os::windows::ffi::OsStrExt, path::PathBuf};
use windows::{
    Win32::{Foundation::E_ABORT, System::Com::{CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize}, UI::Shell::{FOF_NOERRORUI, FOF_NO_CONNECTED_ELEMENTS, FOF_SILENT, FOFX_ADDUNDORECORD, FOFX_EARLYFAILURE, FOFX_RECYCLEONDELETE, FileOperation, IFileOperation, IFileOperationProgressSink, IFileOperationProgressSink_Impl, IShellItem, SHCreateItemFromParsingName, TSF_DELETE_RECYCLE_IF_POSSIBLE}},
    core::{ComObject, HRESULT, PCWSTR, Ref, Result as ComResult, implement},
};

#[implement(IFileOperationProgressSink)]
struct RecycleOnly { refused: Cell<bool> }

type Item<'a> = Ref<'a, IShellItem>;

fn require_recycle(flags: u32) -> ComResult<()> {
    if flags & TSF_DELETE_RECYCLE_IF_POSSIBLE.0 as u32 == 0 { Err(E_ABORT.into()) } else { Ok(()) }
}

#[allow(non_snake_case)]
impl IFileOperationProgressSink_Impl for RecycleOnly_Impl {
    fn PreDeleteItem(&self, flags: u32, _: Item<'_>) -> ComResult<()> {
        let allowed = require_recycle(flags);
        if allowed.is_err() { self.refused.set(true); }
        allowed
    }
    fn PostDeleteItem(&self, _: u32, _: Item<'_>, result: HRESULT, _: Item<'_>) -> ComResult<()> {
        if result.is_err() { self.refused.set(true); }
        result.ok()
    }
    fn StartOperations(&self) -> ComResult<()> { Ok(()) }
    fn FinishOperations(&self, result: HRESULT) -> ComResult<()> { result.ok() }
    fn PreRenameItem(&self, _: u32, _: Item<'_>, _: &PCWSTR) -> ComResult<()> { Err(E_ABORT.into()) }
    fn PostRenameItem(&self, _: u32, _: Item<'_>, _: &PCWSTR, result: HRESULT, _: Item<'_>) -> ComResult<()> { result.ok() }
    fn PreMoveItem(&self, _: u32, _: Item<'_>, _: Item<'_>, _: &PCWSTR) -> ComResult<()> { Err(E_ABORT.into()) }
    fn PostMoveItem(&self, _: u32, _: Item<'_>, _: Item<'_>, _: &PCWSTR, result: HRESULT, _: Item<'_>) -> ComResult<()> { result.ok() }
    fn PreCopyItem(&self, _: u32, _: Item<'_>, _: Item<'_>, _: &PCWSTR) -> ComResult<()> { Err(E_ABORT.into()) }
    fn PostCopyItem(&self, _: u32, _: Item<'_>, _: Item<'_>, _: &PCWSTR, result: HRESULT, _: Item<'_>) -> ComResult<()> { result.ok() }
    fn PreNewItem(&self, _: u32, _: Item<'_>, _: &PCWSTR) -> ComResult<()> { Err(E_ABORT.into()) }
    fn PostNewItem(&self, _: u32, _: Item<'_>, _: &PCWSTR, _: &PCWSTR, _: u32, result: HRESULT, _: Item<'_>) -> ComResult<()> { result.ok() }
    fn UpdateProgress(&self, _: u32, _: u32) -> ComResult<()> { Ok(()) }
    fn ResetTimer(&self) -> ComResult<()> { Ok(()) }
    fn PauseTimer(&self) -> ComResult<()> { Ok(()) }
    fn ResumeTimer(&self) -> ComResult<()> { Ok(()) }
}

struct Apartment;
impl Drop for Apartment { fn drop(&mut self) { unsafe { CoUninitialize() } } }

/// The invoking executor may already be MTA. Shell file operations require an STA.
pub(super) fn in_apartment(work: impl FnOnce() -> io::Result<()> + Send) -> io::Result<()> {
    std::thread::scope(|scope| {
        std::thread::Builder::new().name("phoenix-recycle".into()).spawn_scoped(scope, || {
            unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?; }
            let _apartment = Apartment;
            work()
        })?.join().map_err(|_| io::Error::other("Falha ao acessar a Lixeira."))?
    })
}

pub(super) fn batch(paths: &[PathBuf]) -> io::Result<()> {
    let operation: IFileOperation = unsafe { CoCreateInstance(&FileOperation, None, CLSCTX_INPROC_SERVER)? };
    let sink = ComObject::new(RecycleOnly { refused: Cell::new(false) });
    let progress: IFileOperationProgressSink = sink.to_interface();
    unsafe {
        operation.SetOperationFlags(FOFX_RECYCLEONDELETE | FOFX_ADDUNDORECORD | FOF_NOERRORUI | FOFX_EARLYFAILURE | FOF_SILENT | FOF_NO_CONNECTED_ELEMENTS)?;
        for path in paths {
            // Git emits '/' even on Windows. The Shell parser, unlike Win32 file I/O,
            // requires a native path. Normalize lexically without following links.
            let path = std::path::absolute(path)?;
            let wide: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
            let item: IShellItem = SHCreateItemFromParsingName(PCWSTR(wide.as_ptr()), None)?;
            operation.DeleteItem(&item, &progress)?;
        }
        let performed = operation.PerformOperations();
        if sink.refused.get() || operation.GetAnyOperationsAborted()?.as_bool() {
            return Err(io::Error::other("O Windows não pôde mover todos os itens para a Lixeira."));
        }
        performed?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::windows::fs::OpenOptionsExt;

    #[test]
    fn item_locked_against_deletion_stays_on_disk() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("locked.txt");
        std::fs::write(&path, b"original").unwrap();
        let _lock = std::fs::OpenOptions::new().read(true).share_mode(1).open(&path).unwrap();
        assert!(super::super::recycle(dir.path(), &path).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"original");
    }

    #[test]
    fn shell_permanent_deletion_is_vetoed() {
        assert!(require_recycle(0).is_err());
        assert!(require_recycle(TSF_DELETE_RECYCLE_IF_POSSIBLE.0 as u32).is_ok());
    }
}
