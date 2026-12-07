use super::{Kind, kind, pinned_parent, recovery};
use std::{io::{self, Read}, path::Path, sync::Arc};
#[cfg(windows)]
use std::{fs::File, io::{Seek, Write}, os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle}, ptr};
#[cfg(windows)]
use windows::{Win32::{
    Foundation::{ERROR_CALL_NOT_IMPLEMENTED, ERROR_COMPRESSION_NOT_ALLOWED_IN_TRANSACTION, ERROR_EFS_NOT_ALLOWED_IN_TRANSACTION,
        ERROR_INVALID_FUNCTION, ERROR_NOT_SUPPORTED, ERROR_OPERATION_NOT_SUPPORTED_IN_TRANSACTION, ERROR_RM_NOT_ACTIVE,
        ERROR_SPARSE_NOT_ALLOWED_IN_TRANSACTION, ERROR_TRANSACTIONAL_OPEN_NOT_ALLOWED, ERROR_TRANSACTIONMANAGER_NOT_ONLINE,
        ERROR_TRANSACTIONS_UNSUPPORTED_REMOTE, ERROR_VOLUME_NOT_SUPPORTED, GENERIC_READ, GENERIC_WRITE, HANDLE, WIN32_ERROR},
    Security::{DACL_SECURITY_INFORMATION, GetKernelObjectSecurity, PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, SetKernelObjectSecurity},
    Storage::FileSystem::{CommitTransaction, CreateFileTransactedW, CreateTransaction, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_ENCRYPTED,
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_NAME_OPENED, FILE_SHARE_READ, GetFinalPathNameByHandleW, OPEN_EXISTING},
}, core::PCWSTR};
#[cfg(windows)]
use super::relative::delete_on_close;
#[cfg(windows)]
use super::{relative::{self, Mode, basename}, staging::Staging};

pub(crate) const EDIT_BYTES: usize = 1024 * 1024;

#[derive(Clone)]
pub(crate) enum DiskConflict {
    Changed(Arc<[u8]>),
    Missing,
    MissingParent,
    /// A directory, link, or file larger than the editor's observation limit.
    Unavailable,
}

pub(crate) enum WriteOutcome {
    Saved(Option<String>),
    /// The destination cannot be updated atomically without affecting another name.
    SaveCopyRequired,
    Conflict(DiskConflict),
}


#[cfg(windows)]
struct DraftFile { file: File, published: bool }

#[cfg(windows)]
impl Drop for DraftFile {
    fn drop(&mut self) {
        if !self.published {
            let _ = delete_on_close(&self.file);
        }
    }
}

#[cfg(windows)]
fn fresh(parent: &File, path: &Path) -> io::Result<DraftFile> {
    let file = relative::open(parent, basename(path)?, Mode::Stage)?;
    Ok(DraftFile { file, published: false })
}

/// No file is displaced. Publish a complete copy with the kernel's no-replace rename.
#[cfg(windows)]
pub(super) fn publish_new(area: &Staging, parent: &File, path: &Path, mut contents: impl Read, source_acl: Option<&File>) -> io::Result<()> {
    let mut stage = tempfile::Builder::new().prefix(recovery::PREFIX).suffix(".pending")
        .disable_cleanup(true).make_in(&area.path, |name| {
            if let Some(source) = source_acl {
                let file = relative::open(&area.dir, basename(name)?, Mode::PrivateStage)?;
                let draft = DraftFile { file, published: false };
                copy_dacl(source, &draft.file)?;
                Ok(draft)
            } else {
                fresh(&area.dir, name)
            }
        })?;
    io::copy(&mut contents, &mut stage.as_file_mut().file)?;
    stage.as_file().file.sync_all()?;
    relative::rename(&stage.as_file().file, parent, basename(path)?)?;
    stage.as_file_mut().published = true;
    Ok(())
}

/// Rollback (including an ordinary I/O error) cleans these handles. Process death
/// leaves the durable draft and target record, but never removes the public name.
#[cfg(windows)]
struct PendingDraft {
    marker: tempfile::NamedTempFile<DraftFile>,
    draft: DraftFile,
}

#[cfg(windows)]
impl PendingDraft {
    fn prepare(area: &Staging, path: &Path, source: &File, text: &str) -> io::Result<Self> {
        let mut marker = tempfile::Builder::new().prefix(recovery::PREFIX).suffix(".naming")
            .disable_cleanup(true).make_in(&area.path, |name| fresh(&area.dir, name))?;
        marker.as_file_mut().file.write_all(&recovery::encode_target(path)?)?;
        marker.as_file().file.sync_all()?;
        relative::rename(&marker.as_file().file, &area.dir, basename(&marker.path().with_extension("target"))?)?;
        let file = relative::open(&area.dir, basename(&marker.path().with_extension("writing"))?, Mode::PrivateStage)?;
        let mut draft = DraftFile { file, published: false };
        copy_dacl(source, &draft.file)?;
        draft.file.write_all(text.as_bytes())?;
        draft.file.sync_all()?;
        relative::rename(&draft.file, &area.dir, basename(&marker.path().with_extension("draft"))?)?;
        Ok(Self { marker, draft })
    }

    fn committed(mut self) -> WriteOutcome {
        // If the OS cannot remove the draft, keep its matching record and report
        // the cleanup failure separately from the already committed document.
        self.draft.published = true;
        self.marker.as_file_mut().published = true;
        let warning = delete_on_close(&self.draft.file).and_then(|()| delete_on_close(&self.marker.as_file().file))
            .err().map(|e| format!("Arquivo salvo. Descarte a recuperação em {}: {e}", self.marker.path().with_extension("target").display()));
        WriteOutcome::Saved(warning)
    }
}

#[cfg(windows)]
fn dacl(file: &File) -> io::Result<Vec<usize>> {
    let mut needed = 0;
    let handle = HANDLE(file.as_raw_handle());
    let sizing = unsafe { GetKernelObjectSecurity(handle, DACL_SECURITY_INFORMATION.0, None, 0, &mut needed) };
    if needed == 0 { sizing?; return Err(io::ErrorKind::InvalidData.into()); }
    let mut bytes = vec![0usize; (needed as usize).div_ceil(size_of::<usize>())];
    unsafe { GetKernelObjectSecurity(handle, DACL_SECURITY_INFORMATION.0,
        Some(PSECURITY_DESCRIPTOR(bytes.as_mut_ptr().cast())), needed, &mut needed) }?;
    Ok(bytes)
}

#[cfg(windows)]
fn copy_dacl(source: &File, dest: &File) -> io::Result<()> {
    // Do not write a private document under a possibly more permissive staging DACL.
    let mut descriptor = dacl(source)?;
    unsafe {
        SetKernelObjectSecurity(HANDLE(dest.as_raw_handle()), DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            PSECURITY_DESCRIPTOR(descriptor.as_mut_ptr().cast()))?;
    }
    Ok(())
}

#[cfg(windows)]
struct Transaction {
    // File first: on an uncommitted return, close the writer and then roll back
    // by closing the last KTM handle. No uncommitted bytes are visible to Git.
    file: File,
    transaction: OwnedHandle,
    can_journal: bool,
}

#[cfg(windows)]
impl Transaction {
    fn open(pin: &File) -> io::Result<Self> {
        let raw = HANDLE(pin.as_raw_handle());
        let needed = unsafe { GetFinalPathNameByHandleW(raw, &mut [], FILE_NAME_OPENED) };
        if needed == 0 { return Err(io::Error::last_os_error()); }
        let mut name = vec![0; needed as usize];
        let len = unsafe { GetFinalPathNameByHandleW(raw, &mut name, FILE_NAME_OPENED) };
        if len == 0 { return Err(io::Error::last_os_error()); }
        if len >= needed { return Err(io::Error::other("O caminho mudou durante o salvamento.")); }
        let tx = unsafe { CreateTransaction(ptr::null_mut(), ptr::null_mut(), 0, 0, 0, 0, PCWSTR::null()) }?;
        let transaction = unsafe { OwnedHandle::from_raw_handle(tx.0) };
        let handle = unsafe {
            CreateFileTransactedW(PCWSTR(name.as_ptr()), (GENERIC_READ | GENERIC_WRITE).0, FILE_SHARE_READ, None,
                OPEN_EXISTING, FILE_FLAG_OPEN_REPARSE_POINT, None, tx, None, None)
        }?;
        let file = unsafe { File::from_raw_handle(handle.0) };
        let info = relative::file_info(&file)?;
        if info.dwFileAttributes & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT).0 != 0
            || !relative::same_file(&relative::file_info(pin)?, &info) {
            return Err(io::Error::other("O arquivo mudou durante o salvamento."));
        }
        // Do not write through another link or leave plaintext in a staging directory
        // which need not inherit an individual file's EFS encryption.
        let can_journal = info.nNumberOfLinks == 1 && info.dwFileAttributes & FILE_ATTRIBUTE_ENCRYPTED.0 == 0;
        Ok(Self { file, transaction, can_journal })
    }

    fn replace(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.file.rewind()?;
        self.file.write_all(bytes)?;
        self.file.set_len(bytes.len() as u64)
    }

    fn commit(self) -> io::Result<()> {
        drop(self.file);
        unsafe { CommitTransaction(HANDLE(self.transaction.as_raw_handle())) }?;
        Ok(())
    }
}

#[cfg(windows)]
fn capability_error(error: &io::Error) -> bool {
    let Some(mut code) = error.raw_os_error().map(|e| e as u32) else { return false; };
    // windows-rs preserves HRESULT_FROM_WIN32, std::fs returns the Win32 code.
    if code >> 16 == 0x8007 { code &= 0xffff; }
    matches!(WIN32_ERROR(code), ERROR_INVALID_FUNCTION | ERROR_NOT_SUPPORTED | ERROR_CALL_NOT_IMPLEMENTED
        | ERROR_TRANSACTIONS_UNSUPPORTED_REMOTE | ERROR_RM_NOT_ACTIVE | ERROR_TRANSACTIONMANAGER_NOT_ONLINE
        | ERROR_EFS_NOT_ALLOWED_IN_TRANSACTION | ERROR_COMPRESSION_NOT_ALLOWED_IN_TRANSACTION | ERROR_OPERATION_NOT_SUPPORTED_IN_TRANSACTION
        | ERROR_SPARSE_NOT_ALLOWED_IN_TRANSACTION | ERROR_TRANSACTIONAL_OPEN_NOT_ALLOWED | ERROR_VOLUME_NOT_SUPPORTED)
}

#[cfg(windows)]
fn observed(file: &mut File, expected: Option<&[u8]>) -> io::Result<Option<DiskConflict>> {
    let meta = file.metadata()?;
    if kind(&meta) != Kind::File || meta.len() > EDIT_BYTES.max(expected.map_or(0, <[u8]>::len)) as u64 {
        return Ok(Some(DiskConflict::Unavailable));
    }
    if let Some(expected) = expected && expected.len() as u64 == meta.len() {
        let mut buf = [0; 8192];
        let mut matches = true;
        for chunk in expected.chunks(buf.len()) {
            file.read_exact(&mut buf[..chunk.len()])?;
            if &buf[..chunk.len()] != chunk { matches = false; break; }
        }
        if matches { return Ok(None); }
        file.rewind()?;
    }
    if meta.len() > EDIT_BYTES as u64 { return Ok(Some(DiskConflict::Unavailable)); }
    let mut contents = Vec::with_capacity(meta.len() as usize);
    file.take(meta.len()).read_to_end(&mut contents)?;
    Ok(Some(DiskConflict::Changed(contents.into())))
}

#[cfg(windows)]
pub(crate) fn write_text(root: &Path, path: &Path, expected: Option<&[u8]>, text: &str) -> io::Result<WriteOutcome> {
    let _gate = super::PUBLICATION_GATE.read().unwrap_or_else(|e| e.into_inner());
    super::staging::protect_rules(path)?;
    let _guards = match pinned_parent(root, path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(WriteOutcome::Conflict(DiskConflict::MissingParent)),
        Err(e) if e.kind() == io::ErrorKind::NotADirectory =>
            return Ok(WriteOutcome::Conflict(DiskConflict::Unavailable)),
        result => result?,
    };
    let folder = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    let parent = _guards.last().expect("pinned root");
    // Deny delete from the relative observation through commit. The initial read
    // pin allows write sharing; the transacted writer excludes competing writes
    // before comparison, including writers using another handle or filename.
    let mut pin = match relative::open(parent, basename(path)?, if expected.is_none() { Mode::LockedRead } else { Mode::Anchor }) {
        Ok(pin) => pin,
        Err(e) if e.kind() == io::ErrorKind::NotFound && expected.is_none() => {
            let area = Staging::open(parent, folder, true)?;
            publish_new(&area, parent, path, text.as_bytes(), None)?;
            return Ok(WriteOutcome::Saved(None));
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(WriteOutcome::Conflict(DiskConflict::Missing)),
        Err(e) => return Err(e),
    };
    if expected.is_none() {
        return Ok(WriteOutcome::Conflict(observed(&mut pin, None)?.expect("existing file cannot match absence")));
    }
    let metadata = pin.metadata()?;
    if kind(&metadata) != Kind::File { return Ok(WriteOutcome::Conflict(DiskConflict::Unavailable)); }
    if metadata.permissions().readonly() { return Err(io::ErrorKind::PermissionDenied.into()); }
    let replace = || -> io::Result<WriteOutcome> {
        let mut tx = Transaction::open(&pin)?;
        if let Some(conflict) = observed(&mut tx.file, expected)? { return Ok(WriteOutcome::Conflict(conflict)); }
        if !tx.can_journal { return Ok(WriteOutcome::SaveCopyRequired); }
        let area = Staging::open(parent, folder, true)?;
        let record = PendingDraft::prepare(&area, path, &pin, text)?;
        tx.replace(text.as_bytes())?;
        tx.commit()?;
        Ok(record.committed())
    };
    match replace() {
        Err(e) if capability_error(&e) => Ok(WriteOutcome::SaveCopyRequired),
        result => result,
    }
}

#[cfg(not(windows))]
pub(crate) fn write_text(_: &Path, _: &Path, _: Option<&[u8]>, _: &str) -> io::Result<WriteOutcome> {
    Err(io::ErrorKind::Unsupported.into())
}

#[cfg(all(windows, test))]
mod tests {
    use super::*;
    use crate::chat::process::command_output;
    use std::{env, fs, os::windows::fs::MetadataExt, process::{self, Command}};
    use windows::{Win32::Storage::FileSystem::{FILE_ATTRIBUTE_HIDDEN, SetFileAttributesW}, core::HSTRING};

    fn git(root: &Path, args: &[&str]) -> Vec<u8> {
        crate::repository::run(root, args).unwrap()
    }

    const CHILD_ROOT: &str = "PHOENIX_TEST_INTERRUPTED_SAVE_ROOT";
    const NAME: &str = "tracked.txt";

    #[test]
    #[ignore = "launched by the interrupted-save test in a disposable Git repository"]
    fn interrupted_writer_child() {
        let Some(root) = env::var_os(CHILD_ROOT) else { return; };
        let root = Path::new(&root);
        let path = root.join(NAME);
        let pins = pinned_parent(root, &path).unwrap();
        let parent = pins.last().unwrap();
        let original = relative::open(parent, basename(&path).unwrap(), Mode::Anchor).unwrap();
        let mut tx = Transaction::open(&original).unwrap();
        let area = Staging::open(parent, root, true).unwrap();
        let _pending = PendingDraft::prepare(&area, &path, &original, "draft").unwrap();
        tx.replace(b"draft").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"original");
        assert!(fs::write(&path, "concurrent modification").is_err());
        git(root, &["add", "-A"]);
        assert_eq!(git(root, &["show", ":tracked.txt"]), b"original");
        // No Rust destructors: KTM rolls back, but the independently flushed draft survives.
        process::exit(71);
    }

    #[test]
    fn interrupted_replacement_recovers_without_overwriting_or_consuming_the_draft() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let path = root.join(NAME);
        git(root, &["init", "-q", "--template="]);
        fs::write(&path, "original").unwrap();
        git(root, &["add", "--", NAME]);
        let child = command_output(Command::new(env::current_exe().unwrap())
            .args(["--ignored", "--exact", "files::save::tests::interrupted_writer_child"])
            .env(CHILD_ROOT, root)).unwrap();
        assert_eq!(child.status.code(), Some(71), "{}{}", String::from_utf8_lossy(&child.stdout), String::from_utf8_lossy(&child.stderr));
        assert_eq!(fs::read(&path).unwrap(), b"original");
        git(root, &["add", "-A"]);
        assert_eq!(git(root, &["ls-files", "-z"]), b"tracked.txt\0");
        assert_eq!(git(root, &["show", ":tracked.txt"]), b"original");
        let record = recovery::pending_recovery(root).unwrap().unwrap();
        let choices = recovery::recoveries(root, &record, false).unwrap();
        let draft = choices.iter().find(|item| item.label() == "Rascunho").unwrap();
        assert_eq!(draft.preview(100).unwrap(), b"draft");
        fs::write(&path, "concurrent creation").unwrap();
        assert_eq!(recovery::restore(root, draft).unwrap_err().kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&path).unwrap(), b"concurrent creation");
        fs::remove_file(&path).unwrap();
        assert_eq!(recovery::restore(root, draft).unwrap(), None);
        assert_eq!(fs::read(&path).unwrap(), b"draft");
        assert!(recovery::pending_recovery(root).unwrap().is_none());
        assert_eq!(fs::read(&draft.source).unwrap(), b"draft");
    }

    #[test]
    fn committed_save_and_legacy_original_restore_preserve_ntfs_metadata() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let target = root.join("notes");
        let stream = root.join("notes:sample");
        git(root, &["init", "-q", "--template="]);
        fs::write(&target, b"original").unwrap();
        fs::write(&stream, b"named stream").unwrap();
        let acl = command_output(Command::new("icacls").arg(&target).arg("/inheritance:d")).unwrap();
        assert!(acl.status.success(), "{}", String::from_utf8_lossy(&acl.stderr));
        unsafe { SetFileAttributesW(&HSTRING::from(target.as_os_str()), FILE_ATTRIBUTE_HIDDEN) }.unwrap();
        let before = dacl(&File::open(&target).unwrap()).unwrap();
        git(root, &["add", "--", "notes"]);
        assert!(matches!(write_text(root, &target, Some(b"original"), "saved").unwrap(), WriteOutcome::Saved(_)));
        git(root, &["add", "-A"]);
        assert_eq!(git(root, &["show", ":notes"]), b"saved");
        assert_eq!(git(root, &["ls-files", "-z"]), b"notes\0");
        assert_eq!(fs::read(&stream).unwrap(), b"named stream");
        assert_eq!(dacl(&File::open(&target).unwrap()).unwrap(), before);
        assert_ne!(fs::metadata(&target).unwrap().file_attributes() & FILE_ATTRIBUTE_HIDDEN.0, 0);
        assert!(recovery::pending_recovery(root).unwrap().is_none());

        let marker = root.join(super::super::staging::NAME).join(".phoenix-save-Legacy.target");
        let source = marker.with_extension("original");
        fs::rename(&target, &source).unwrap();
        fs::write(&marker, recovery::encode_target(&target).unwrap()).unwrap();
        let original = recovery::recoveries(root, &source, false).unwrap().pop().unwrap();
        assert_eq!(original.preview(100).unwrap(), b"saved");
        assert_eq!(recovery::restore(root, &original).unwrap(), None);
        assert!(recovery::pending_recovery(root).unwrap().is_none());
        drop(original);
        assert_eq!(fs::read(&target).unwrap(), b"saved");
        assert_eq!(fs::read(&stream).unwrap(), b"named stream");
        assert_eq!(dacl(&File::open(&target).unwrap()).unwrap(), before);
        assert_ne!(fs::metadata(&target).unwrap().file_attributes() & FILE_ATTRIBUTE_HIDDEN.0, 0);
    }

    #[test]
    fn copy_refuses_a_destination_created_while_its_bytes_are_being_prepared() {
        struct Concurrent<'a>(&'a Path, bool);
        impl Read for Concurrent<'_> {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                if self.1 { return Ok(0); }
                fs::write(self.0, b"another writer")?;
                self.1 = true;
                (&b"draft"[..]).read(buf)
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let target = root.join("copy");
        let pins = pinned_parent(root, &target).unwrap();
        let parent = pins.last().unwrap();
        let area = Staging::open(parent, root, true).unwrap();
        let result = publish_new(&area, parent, &target, Concurrent(&target, false), None);
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&target).unwrap(), b"another writer");
    }

    #[test]
    fn shared_file_keeps_both_names_unchanged_and_offers_a_separate_copy() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let target = root.join("notes");
        let alias = root.join("alias");
        fs::write(&target, b"shared").unwrap();
        fs::hard_link(&target, &alias).unwrap();
        assert!(matches!(write_text(root, &target, Some(b"shared"), "draft").unwrap(), WriteOutcome::SaveCopyRequired));
        assert_eq!(fs::read(&target).unwrap(), b"shared");
        assert_eq!(fs::read(alias).unwrap(), b"shared");
        let copy = root.join("copy");
        assert!(matches!(write_text(root, &copy, None, "draft").unwrap(), WriteOutcome::Saved(_)));
        assert_eq!(fs::read(copy).unwrap(), b"draft");
        assert!(recovery::pending_recovery(root).unwrap().is_none());
    }

    #[test]
    fn ordinary_rollback_keeps_the_public_file_and_leaves_no_pending_recovery() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let path = root.join("notes");
        fs::write(&path, b"original").unwrap();
        {
            let pins = pinned_parent(root, &path).unwrap();
            let parent = pins.last().unwrap();
            let pin = relative::open(parent, basename(&path).unwrap(), Mode::Anchor).unwrap();
            let mut tx = Transaction::open(&pin).unwrap();
            let area = Staging::open(parent, root, true).unwrap();
            let _pending = PendingDraft::prepare(&area, &path, &pin, "draft").unwrap();
            tx.replace(b"draft").unwrap();
            // Return without committing, as on an ordinary write or flush error.
        }
        assert_eq!(fs::read(&path).unwrap(), b"original");
        assert!(recovery::pending_recovery(root).unwrap().is_none());
    }
}
