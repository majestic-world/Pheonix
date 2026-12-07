use super::{Kind, kind, pinned_parent, recovery};
use std::{fs, io::{self, Read}, path::{Path, PathBuf}, sync::Arc};
#[cfg(windows)]
use std::mem::size_of_val;
#[cfg(windows)]
use std::{fs::File, io::Write, os::windows::io::AsRawHandle};
#[cfg(windows)]
use windows::Win32::{Foundation::HANDLE, Storage::FileSystem::{FILE_DISPOSITION_INFO, FileDispositionInfo, SetFileInformationByHandle}};
#[cfg(windows)]
use super::{relative::{self, Mode, basename}, staging::Staging};

pub(crate) const EDIT_BYTES: usize = 1024 * 1024;

#[derive(Clone)]
pub(crate) enum DiskConflict {
    Changed(Arc<[u8]>),
    Missing,
    /// A directory, link, or file larger than the editor's observation limit.
    Unavailable,
}

pub(crate) enum WriteOutcome {
    Saved(Option<String>),
    Conflict(DiskConflict),
}

#[cfg(windows)]
fn delete_on_close(file: &fs::File) -> io::Result<()> {
    let info = FILE_DISPOSITION_INFO { DeleteFile: true };
    unsafe { SetFileInformationByHandle(HANDLE(file.as_raw_handle()), FileDispositionInfo, (&raw const info).cast(), size_of_val(&info) as u32) }?;
    Ok(())
}

#[cfg(windows)]
struct DraftFile { file: fs::File, published: bool }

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
pub(super) fn publish_new(area: &Staging, parent: &File, path: &Path, mut contents: impl Read) -> io::Result<()> {
    let mut stage = tempfile::Builder::new().prefix(recovery::PREFIX).suffix(".pending")
        .disable_cleanup(true).make_in(&area.path, |name| fresh(&area.dir, name))?;
    io::copy(&mut contents, &mut stage.as_file_mut().file)?;
    stage.as_file().file.sync_all()?;
    relative::rename(&stage.as_file().file, parent, basename(path)?)?;
    stage.as_file_mut().published = true;
    Ok(())
}

/// All bytes and the one-component target record are complete before the existing
/// file is moved. If the process stops at this boundary, both versions are visible.
#[cfg(windows)]
struct PendingReplacement {
    original: fs::File,
    marker: tempfile::NamedTempFile<DraftFile>,
    draft: DraftFile,
    backup: PathBuf,
}

#[cfg(windows)]
impl PendingReplacement {
    fn prepare(area: &Staging, path: &Path, original: fs::File, text: &str) -> io::Result<Self> {
        let mut marker = tempfile::Builder::new().prefix(recovery::PREFIX).suffix(".pending")
            .disable_cleanup(true).make_in(&area.path, |name| fresh(&area.dir, name))?;
        let mut draft = fresh(&area.dir, &marker.path().with_extension("draft"))?;
        let backup = marker.path().with_extension("original");
        draft.file.write_all(text.as_bytes())?;
        draft.file.sync_all()?;
        marker.as_file_mut().file.write_all(&recovery::encode_target(path)?)?;
        marker.as_file().file.sync_all()?;
        relative::rename(&marker.as_file().file, &area.dir, basename(&marker.path().with_extension("target"))?)?;
        relative::rename(&original, &area.dir, basename(&backup)?)?;
        Ok(Self { original, marker, draft, backup })
    }

    fn publish(mut self, parent: &File, path: &Path) -> io::Result<WriteOutcome> {
        let name = basename(path)?;
        if let Err(e) = relative::rename(&self.draft.file, parent, name) {
            if let Err(restore) = relative::rename(&self.original, parent, name) {
                self.marker.as_file_mut().published = true;
                self.draft.published = true;
                return Err(io::Error::other(format!("O destino mudou. Original e rascunho preservados; abra {}: {restore}", self.backup.display())));
            }
            return Err(e);
        }
        self.draft.published = true;
        let warning = delete_on_close(&self.original).err().map(|e| {
            self.marker.as_file_mut().published = true;
            format!("Salvo. A cópia anterior permanece em {}: {e}", self.backup.display())
        });
        Ok(WriteOutcome::Saved(warning))
    }
}

#[cfg(windows)]
pub(crate) fn write_text(root: &Path, path: &Path, expected: Option<&[u8]>, text: &str) -> io::Result<WriteOutcome> {
    super::staging::protect_rules(path)?;
    let _guards = match pinned_parent(root, path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound && expected.is_some() =>
            return Ok(WriteOutcome::Conflict(DiskConflict::Missing)),
        Err(e) if e.kind() == io::ErrorKind::NotADirectory =>
            return Ok(WriteOutcome::Conflict(DiskConflict::Unavailable)),
        result => result?,
    };
    let folder = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    let parent = _guards.last().expect("pinned root");
    let original = match relative::open(parent, basename(path)?, Mode::Replace) {
        Ok(mut file) => {
            let meta = file.metadata()?;
            if kind(&meta) != Kind::File || meta.len() > EDIT_BYTES.max(expected.map_or(0, <[u8]>::len)) as u64 {
                return Ok(WriteOutcome::Conflict(DiskConflict::Unavailable));
            }
            let mut contents = Vec::new();
            (&mut file).take(meta.len() + 1).read_to_end(&mut contents)?;
            if Some(contents.as_slice()) != expected {
                return Ok(WriteOutcome::Conflict(if contents.len() > EDIT_BYTES {
                    DiskConflict::Unavailable
                } else { DiskConflict::Changed(contents.into()) }));
            }
            if meta.permissions().readonly() { return Err(io::ErrorKind::PermissionDenied.into()); }
            Some(file)
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound && expected.is_none() => None,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(WriteOutcome::Conflict(DiskConflict::Missing)),
        Err(e) => return Err(e),
    };
    let area = Staging::open(parent, folder, true)?;
    let Some(original) = original else {
        publish_new(&area, parent, path, text.as_bytes())?;
        return Ok(WriteOutcome::Saved(None));
    };
    PendingReplacement::prepare(&area, path, original, text)?.publish(parent, path)
}

#[cfg(not(windows))]
pub(crate) fn write_text(_: &Path, _: &Path, _: Option<&[u8]>, _: &str) -> io::Result<WriteOutcome> {
    Err(io::ErrorKind::Unsupported.into())
}

#[cfg(all(windows, test))]
mod tests {
    use super::*;
    use std::{env, process::{self, Command}};

    #[test]
    fn interrupted_replacement_recovers_without_overwriting_or_consuming_the_draft() {
        const CHILD_ROOT: &str = "PHOENIX_TEST_INTERRUPTED_SAVE_ROOT";
        const NAME: &str = ".env";
        if let Some(root) = env::var_os(CHILD_ROOT) {
            let root = Path::new(&root);
            let path = root.join(NAME);
            let pins = pinned_parent(root, &path).unwrap();
            let parent = pins.last().unwrap();
            let original = relative::open(parent, basename(&path).unwrap(), Mode::Replace).unwrap();
            let area = Staging::open(parent, root, true).unwrap();
            let _pending = PendingReplacement::prepare(&area, &path, original, "draft").unwrap();
            // Simulate the editor process exiting before publication; no Rust destructors run.
            process::exit(71);
        }
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let path = root.join(NAME);
        assert!(Command::new("git").args(["init", "-q"]).current_dir(root).status().unwrap().success());
        fs::write(root.join(".gitignore"), b".env\n").unwrap();
        fs::write(&path, "original").unwrap();
        let child = Command::new(env::current_exe().unwrap())
            .args(["--exact", "files::save::tests::interrupted_replacement_recovers_without_overwriting_or_consuming_the_draft"])
            .env(CHILD_ROOT, root).output().unwrap();
        assert_eq!(child.status.code(), Some(71), "{}", String::from_utf8_lossy(&child.stdout));
        assert!(!path.exists());
        assert!(Command::new("git").args(["add", "-A"]).current_dir(root).status().unwrap().success());
        let index = Command::new("git").args(["ls-files", "-z"]).current_dir(root).output().unwrap();
        assert!(index.status.success());
        assert_eq!(index.stdout, b".gitignore\0");
        let choices = recovery::recoveries(root, &path, true).unwrap();
        let original = choices.iter().find(|item| item.label() == "Original").unwrap();
        let draft = choices.iter().find(|item| item.label() == "Rascunho").unwrap();
        fs::write(&path, "concurrent creation").unwrap();
        assert_eq!(recovery::restore(root, original).unwrap_err().kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&path).unwrap(), b"concurrent creation");
        fs::remove_file(&path).unwrap();
        recovery::restore(root, draft).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"draft");
        assert_eq!(fs::read(&original.source).unwrap(), b"original");
        assert_eq!(fs::read(&draft.source).unwrap(), b"draft");
    }
}
