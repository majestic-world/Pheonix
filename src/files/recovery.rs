use super::{Kind, guard_folders, invalid_name, kind, pinned_parent};
use std::{ffi::OsString, fs::{self, File}, io::{self, Read}, path::{Component, Path, PathBuf}, sync::Arc};
#[cfg(windows)]
use std::os::windows::{ffi::{OsStrExt, OsStringExt}, fs::FileExt};
#[cfg(windows)]
use super::{relative::{self, Mode, basename}, staging::Staging};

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
        "target" | "original" | "draft" => Some(path.with_extension("target")),
        _ => None,
    }
}

#[cfg(windows)]
fn open_regular(area: &Staging, path: &Path) -> io::Result<File> {
    let file = relative::open(&area.dir, basename(path)?, Mode::LockedRead)?;
    if kind(&file.metadata()?) != Kind::File { return Err(io::ErrorKind::InvalidInput.into()); }
    Ok(file)
}

/// Keep the marker open and deny changes until the restoration finishes. It may name
/// only one ordinary sibling, not an absolute path, alternate stream, device or parent.
#[cfg(windows)]
fn read_target(area: &Staging, marker: &Path) -> io::Result<(File, PathBuf)> {
    let mut file = open_regular(area, marker)?;
    let mut bytes = Vec::new();
    (&mut file).take(MAX_NAME_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() > MAX_NAME_BYTES as usize || bytes.len() % 2 != 0 { return Err(io::ErrorKind::InvalidData.into()); }
    let wide: Vec<_> = bytes.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect();
    #[cfg(windows)]
    let name = OsString::from_wide(&wide);
    #[cfg(not(windows))]
    let name = OsString::from(String::from_utf16_lossy(&wide));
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
        let snapshot = Arc::new(open_regular(area, &source).ok()?);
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
    if let Some(marker) = artifact && let Ok((_guard, target)) = read_target(&area, &marker) {
        return Ok(versions(&area, &marker, target));
    }
    let mut found = Vec::new();
    if missing_target {
        for entry in fs::read_dir(&area.path)? {
            let marker = entry?.path();
            if marker.extension().is_some_and(|ext| ext == "target") && marker_for(&marker).is_some()
                && let Ok((_guard, target)) = read_target(&area, &marker) && target == path {
                found.extend(versions(&area, &marker, target));
            }
        }
        found.sort_by(|a, b| a.source.cmp(&b.source));
    }
    Ok(found)
}

#[cfg(not(windows))]
pub(crate) fn recoveries(_: &Path, _: &Path, _: bool) -> io::Result<Vec<Recovery>> { Ok(Vec::new()) }

pub(crate) fn is_artifact(path: &Path) -> bool { marker_for(path).is_some() }

#[cfg(windows)]
pub(crate) fn restore(root: &Path, choice: &Recovery) -> io::Result<()> {
    let pins = pinned_parent(root, &choice.target)?;
    let parent = pins.last().expect("pinned root");
    let folder = choice.target.parent().ok_or(io::ErrorKind::InvalidInput)?;
    let area = Staging::open(parent, folder, false)?;
    let marker = marker_for(&choice.source).ok_or(io::ErrorKind::InvalidInput)?;
    if marker == choice.source || marker.parent() != Some(area.path.as_path()) { return Err(io::ErrorKind::InvalidInput.into()); }
    let (_marker, target) = read_target(&area, &marker)?;
    if target != choice.target { return Err(io::Error::other("O destino de recuperação mudou.")); }
    super::save::publish_new(&area, parent, &target, choice.reader())
}

#[cfg(not(windows))]
pub(crate) fn restore(_: &Path, _: &Recovery) -> io::Result<()> { Err(io::ErrorKind::Unsupported.into()) }

#[cfg(all(windows, test))]
mod tests {
    use super::*;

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
}
