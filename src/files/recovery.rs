use super::{Kind, guard_folders, invalid_name, kind, pinned_parent};
use std::{ffi::OsString, fs::File, io::{self, Read}, path::{Component, Path, PathBuf}, sync::Arc};
#[cfg(windows)]
use std::os::windows::{ffi::{OsStrExt, OsStringExt}, fs::FileExt};
#[cfg(windows)]
use super::{for_each_child, listing::find_child, relative::{self, Mode, basename}, staging::{self, Staging}};

pub(super) const PREFIX: &str = ".phoenix-save-";
const MAX_NAME_BYTES: u64 = 510; // NTFS component limit, in UTF-16 bytes.

#[derive(Clone)]
pub(crate) struct Recovery {
    pub(crate) source: PathBuf,
    pub(crate) target: PathBuf,
    snapshot: Arc<File>,
}

impl Recovery {
    pub(crate) fn label(&self) -> &'static str {
        if self.source.extension().is_some_and(|ext| ext == "draft") { "Rascunho" } else { "Original" }
    }

    /// Each cursor reads the same non-writable, non-deletable open file as the preview.
    fn reader(&self) -> SnapshotReader<'_> { SnapshotReader { source: &self.snapshot, offset: 0 } }

    pub(crate) fn preview(&self, limit: usize) -> io::Result<Vec<u8>> {
        let mut bytes = Vec::new();
        self.reader().take(limit as u64).read_to_end(&mut bytes)?;
        Ok(bytes)
    }
}

struct SnapshotReader<'a> { source: &'a File, offset: u64 }

impl Read for SnapshotReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        #[cfg(windows)]
        {
            let n = self.source.seek_read(buf, self.offset)?;
            self.offset += n as u64;
            Ok(n)
        }
        #[cfg(not(windows))]
        { let _ = buf; Err(io::ErrorKind::Unsupported.into()) }
    }
}

#[cfg(windows)]
pub(super) fn encode_target(path: &Path) -> io::Result<Vec<u8>> {
    let name = path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
    if invalid_name(&name.to_string_lossy()).is_some() { return Err(io::ErrorKind::InvalidInput.into()); }
    Ok(name.encode_wide().flat_map(u16::to_le_bytes).collect())
}

fn marker_for(path: &Path) -> Option<PathBuf> {
    if !path.parent()?.file_name()?.eq_ignore_ascii_case(".phoenix-staging") { return None; }
    let stem = path.file_stem()?.to_str()?.strip_prefix(PREFIX)?;
    if stem.is_empty() || !stem.bytes().all(|b| b.is_ascii_alphanumeric()) { return None; }
    match path.extension()?.to_str()? {
        "target" | "restored" | "original" | "draft" => Some(path.with_extension("target")),
        _ => None,
    }
}

#[cfg(windows)]
fn open_regular(dir: &File, path: &Path, mode: Mode) -> io::Result<File> {
    let file = relative::open(dir, basename(path)?, mode)?;
    if kind(&file.metadata()?) != Kind::File { return Err(io::ErrorKind::InvalidInput.into()); }
    Ok(file)
}

/// Keep the marker open and deny changes until the restoration finishes. It may name
/// only one ordinary sibling, not an absolute path, alternate stream, device or parent.
#[cfg(windows)]
fn read_target(area: &Staging, marker: &Path, mode: Mode) -> io::Result<(File, PathBuf)> {
    let mut file = open_regular(&area.dir, marker, mode)?;
    let mut bytes = Vec::new();
    (&mut file).take(MAX_NAME_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() > MAX_NAME_BYTES as usize || bytes.len() % 2 != 0 { return Err(io::ErrorKind::InvalidData.into()); }
    let wide: Vec<_> = bytes.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect();
    let name = OsString::from_wide(&wide);
    let mut parts = Path::new(&name).components();
    if invalid_name(&name.to_string_lossy()).is_some() || !matches!(parts.next(), Some(Component::Normal(_))) || parts.next().is_some() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok((file, area.path.parent().ok_or(io::ErrorKind::InvalidInput)?.join(name)))
}

#[cfg(windows)]
fn versions(area: &Staging, marker: &Path, target: PathBuf) -> Vec<Recovery> {
    ["original", "draft"].into_iter().filter_map(|ext| {
        let source = marker.with_extension(ext);
        let snapshot = Arc::new(open_regular(&area.dir, &source, if ext == "original" { Mode::Replace } else { Mode::LockedRead }).ok()?);
        Some(Recovery { source, target: target.clone(), snapshot })
    }).collect()
}

/// Discovery never changes disk. Ambiguous interrupted saves remain separate choices.
#[cfg(windows)]
pub(crate) fn recoveries(root: &Path, path: &Path, missing_target: bool) -> io::Result<Vec<Recovery>> {
    let artifact = marker_for(path);
    let Some(parent) = path.parent() else { return Err(io::ErrorKind::InvalidInput.into()); };
    let folder = if artifact.is_some() { parent.parent().ok_or(io::ErrorKind::InvalidInput)? } else { parent };
    let pins = guard_folders(root, folder)?;
    let area = match Staging::open(pins.last().expect("pinned root"), folder, false) {
        Ok(area) => area,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    if let Some(marker) = artifact {
        for candidate in [&marker, &marker.with_extension("restored")] {
            if let Ok((_guard, target)) = read_target(&area, candidate, Mode::LockedRead) {
                return Ok(versions(&area, candidate, target));
            }
        }
        return Ok(Vec::new());
    }
    let mut found = Vec::new();
    if missing_target {
        for_each_child(&area.dir, |name, entry_kind| {
            if entry_kind != Kind::File { return Ok(()); }
            let marker = area.path.join(name);
            if marker.extension().is_some_and(|ext| ext == "target") && marker_for(&marker).is_some()
                && let Ok((_guard, target)) = read_target(&area, &marker, Mode::LockedRead) && target == path {
                found.extend(versions(&area, &marker, target));
            }
            Ok(())
        })?;
        found.sort_by(|a, b| a.source.cmp(&b.source));
    }
    Ok(found)
}

#[cfg(not(windows))]
pub(crate) fn recoveries(_: &Path, _: &Path, _: bool) -> io::Result<Vec<Recovery>> { Ok(Vec::new()) }

pub(crate) fn is_artifact(path: &Path) -> bool { marker_for(path).is_some() }

/// Detection is deliberately more conservative than restoration. A changed or
/// unreadable exclusion rule does not mean the ignored drafts can be destroyed.
#[cfg(windows)]
pub(crate) fn pending_recovery(root: &Path) -> io::Result<Option<PathBuf>> {
    let mut stack = vec![root.to_owned()];
    while let Some(folder) = stack.pop() {
        let pins = guard_folders(root, &folder)?;
        let parent = pins.last().expect("pinned root");
        let pending = find_child(parent, |name, entry_kind| {
            if entry_kind != Kind::Folder || name.eq_ignore_ascii_case(".git") { return Ok(None); }
            let child = folder.join(name);
            let record = if name.eq_ignore_ascii_case(staging::NAME) {
                let dir = relative::open(parent, name, Mode::Directory)?;
                find_child(&dir, |name, kind| {
                    if kind != Kind::File { return Ok(None); }
                    let marker = child.join(name);
                    // A no-replace publication can leave only the private data file.
                    if marker.extension().is_some_and(|e| e == "pending")
                        && marker_for(&marker.with_extension("target")).is_some() {
                        return Ok(Some(marker));
                    }
                    if marker.extension().is_none_or(|e| e != "target") || marker_for(&marker).is_none() { return Ok(None); }
                    // Do not interpret the target or trust its contents here. A
                    // recognizable marker plus an existing version is reason to stop.
                    for ext in ["draft", "original", "writing"] {
                        match open_regular(&dir, &marker.with_extension(ext), Mode::Read) {
                            Ok(_) => return Ok(Some(marker)),
                            Err(e) if matches!(e.kind(), io::ErrorKind::NotFound | io::ErrorKind::InvalidInput) => {}
                            Err(e) => return Err(e),
                        }
                    }
                    Ok(None)
                })?
            } else { None };
            stack.push(child);
            Ok(record)
        })?;
        if pending.is_some() { return Ok(pending); }
    }
    Ok(None)
}

#[cfg(not(windows))]
pub(crate) fn pending_recovery(_: &Path) -> io::Result<Option<PathBuf>> { Err(io::ErrorKind::Unsupported.into()) }

#[cfg(windows)]
pub(crate) fn restore(root: &Path, choice: &Recovery) -> io::Result<Option<String>> {
    let _gate = super::PUBLICATION_GATE.read().unwrap_or_else(|e| e.into_inner());
    let pins = pinned_parent(root, &choice.target)?;
    let parent = pins.last().expect("pinned root");
    let folder = choice.target.parent().ok_or(io::ErrorKind::InvalidInput)?;
    let area = Staging::open(parent, folder, false)?;
    let marker = marker_for(&choice.source).ok_or(io::ErrorKind::InvalidInput)?;
    if marker == choice.source || marker.parent() != Some(area.path.as_path()) { return Err(io::ErrorKind::InvalidInput.into()); }
    let (record, target, pending) = match read_target(&area, &marker, Mode::Replace) {
        Ok((file, target)) => (file, target, true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            let (file, target) = read_target(&area, &marker.with_extension("restored"), Mode::LockedRead)?;
            (file, target, false)
        }
        Err(e) => return Err(e),
    };
    if target != choice.target { return Err(io::Error::other("O destino de recuperação mudou.")); }
    if choice.source.extension().is_some_and(|ext| ext == "original") {
        // Restore the exact previewed object: its DACL, streams and attributes
        // travel with its name. Never replace a concurrently recreated target.
        relative::rename(&choice.snapshot, parent, basename(&target)?)?;
    } else {
        super::save::publish_new(&area, parent, &target, choice.reader(), Some(&choice.snapshot))?;
    }
    if pending && let Err(e) = relative::rename(&record, &area.dir, basename(&marker.with_extension("restored"))?) {
        return Ok(Some(format!("Versão restaurada em {}. Descarte o registro pendente em {}: {e}", target.display(), marker.display())));
    }
    Ok(None)
}

#[cfg(not(windows))]
pub(crate) fn restore(_: &Path, _: &Recovery) -> io::Result<Option<String>> { Err(io::ErrorKind::Unsupported.into()) }

#[cfg(all(windows, test))]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn restoration_rejects_retargeted_and_non_sibling_records() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let pins = guard_folders(root, root).unwrap();
        let area = Staging::open(pins.last().unwrap(), root, true).unwrap();
        let marker = area.path.join(".phoenix-save-Ab1234.target");
        let source = marker.with_extension("original");
        fs::write(&source, b"original").unwrap();
        fs::write(&marker, encode_target(&root.join("first.txt")).unwrap()).unwrap();
        let choice = recoveries(root, &source, false).unwrap().pop().unwrap();
        assert_eq!(choice.preview(128).unwrap(), b"original");
        assert!(fs::write(&source, b"late edit").is_err());
        fs::write(&marker, encode_target(&root.join("other.txt")).unwrap()).unwrap();
        assert!(restore(root, &choice).is_err());
        assert!(!root.join("other.txt").exists());
        for unsafe_name in ["..\\\\outside", "C:\\\\outside", "a:stream", "NUL", ""] {
            let bytes: Vec<_> = unsafe_name.encode_utf16().flat_map(u16::to_le_bytes).collect();
            fs::write(&marker, bytes).unwrap();
            assert!(recoveries(root, &source, false).unwrap().is_empty());
            assert!(restore(root, &choice).is_err());
        }
        assert_eq!(fs::read(&source).unwrap(), b"original");
    }

    #[test]
    fn worktree_guard_distinguishes_pending_records_from_abandoned_or_discarded_records() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let folder = root.join("ignored");
        fs::create_dir(&folder).unwrap();
        let pins = guard_folders(root, &folder).unwrap();
        let area = Staging::open(pins.last().unwrap(), &folder, true).unwrap();
        let marker = area.path.join(".phoenix-save-Legacy.target");
        fs::write(&marker, encode_target(&folder.join(".settings")).unwrap()).unwrap();
        assert!(pending_recovery(root).unwrap().is_none());
        fs::write(marker.with_extension("draft"), b"recover me").unwrap();
        assert_eq!(pending_recovery(root).unwrap().as_deref(), Some(marker.as_path()));
        fs::remove_file(&marker).unwrap(); // Explicitly discard this record, not another folder's data.
        assert!(pending_recovery(root).unwrap().is_none());
        let interrupted_copy = area.path.join(".phoenix-save-Copy.pending");
        fs::write(&interrupted_copy, b"new document").unwrap();
        assert_eq!(pending_recovery(root).unwrap(), Some(interrupted_copy));
    }

    #[test]
    fn changed_exclusion_does_not_authorize_losing_hidden_drafts_or_restoring_them() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let stage = root.join(staging::NAME);
        fs::create_dir(&stage).unwrap();
        fs::write(stage.join(".gitignore"), b"# Phoenix IDE private save area v1\r\n*\r\n").unwrap();
        let marker = stage.join(".phoenix-save-Prior.target");
        let source = marker.with_extension("draft");
        fs::write(&marker, encode_target(&root.join("notes")).unwrap()).unwrap();
        fs::write(&source, b"only draft").unwrap();
        assert_eq!(pending_recovery(root).unwrap(), Some(marker));
        assert!(recoveries(root, &source, false).is_err());
        assert_eq!(fs::read(&source).unwrap(), b"only draft");
    }
}
