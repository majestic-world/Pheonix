//! File-system operations behind the explorer and the editor. Every target stays inside
//! the project root, and the folders on the way are pinned while the operation runs, so a
//! junction swapped in mid-operation cannot redirect it outside the project.
#[cfg(windows)]
pub(crate) mod relative;
#[cfg(windows)]
mod staging;
#[cfg(windows)]
mod listing;
#[cfg(windows)]
pub(crate) use listing::for_each_child;
#[cfg(windows)]
mod recycle_bin;
mod recovery;
pub(crate) use recovery::{Recovery, is_artifact, pending_recovery, recoveries, restore};
mod save;
pub(crate) use save::{DiskConflict, EDIT_BYTES, WriteOutcome, write_text};
#[cfg(windows)]
use std::collections::HashSet;
#[cfg(windows)]
use std::os::windows::{
    ffi::OsStrExt,
    fs::{MetadataExt, OpenOptionsExt},
};
#[cfg(windows)]
use windows::{
    Win32::UI::{
        Shell::{ILCreateFromPathW, ILFree, SEE_MASK_CLASSNAME, SEE_MASK_FLAG_NO_UI, SHELLEXECUTEINFOW,
            SHOpenFolderAndSelectItems, ShellExecuteExW},
        WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow, SW_SHOWNORMAL},
    },
    core::{PCWSTR, w},
};
use std::{
    fs::{self, Metadata, OpenOptions},
    io,
    path::{Component, Path, PathBuf},
};

// The worker removing a worktree holds this across its last checks and Git removal.
// A single gate also covers projects opened through aliases or nested project roots.
static PUBLICATION_GATE: std::sync::RwLock<()> = std::sync::RwLock::new(());

pub(crate) fn with_recovery_guard<T>(remove: impl FnOnce() -> T) -> T {
    let _guard = PUBLICATION_GATE.write().unwrap_or_else(|e| e.into_inner());
    remove()
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Folder,
    File,
    Link,
    Other,
    #[cfg(not(windows))]
    Unavailable,
}

pub fn kind(meta: &Metadata) -> Kind {
    #[cfg(windows)]
    if meta.file_attributes() & 0x400 != 0 {
        // FILE_ATTRIBUTE_REPARSE_POINT, including junctions
        return Kind::Link;
    }
    if meta.file_type().is_symlink() {
        Kind::Link
    } else if meta.is_dir() {
        Kind::Folder
    } else if meta.is_file() {
        Kind::File
    } else {
        Kind::Other
    }
}

// Keep each Windows directory pinned against replacement until the caller finishes its I/O.
pub fn guard_folders(root: &Path, path: &Path) -> io::Result<Vec<fs::File>> {
    let relative = path
        .strip_prefix(root)
        .map_err(|_| io::ErrorKind::InvalidInput)?;
    let mut guards: Vec<fs::File> = Vec::new();
    let guard = |path: &Path, parent: Option<&fs::File>| -> io::Result<fs::File> {
        #[cfg(windows)]
        let handle = match parent {
            Some(parent) => relative::open(parent, relative::basename(path)?, relative::Mode::Directory)?,
            None => OpenOptions::new().read(true).share_mode(3)
                .custom_flags(0x0220_0000).open(path)?,
        };
        #[cfg(not(windows))]
        let handle = {
            if kind(&fs::symlink_metadata(path)?) != Kind::Folder {
                return Err(io::ErrorKind::NotADirectory.into());
            }
            fs::File::open(path)?
        };
        if kind(&handle.metadata()?) != Kind::Folder {
            return Err(io::ErrorKind::NotADirectory.into());
        }
        Ok(handle)
    };
    guards.push(guard(root, None)?);
    #[cfg(not(windows))]
    let mut folder = root.to_owned();
    for component in relative.components() {
        let Component::Normal(name) = component else {
            return Err(io::ErrorKind::InvalidInput.into());
        };
        #[cfg(not(windows))]
        let child = { folder.push(name); folder.as_path() };
        #[cfg(windows)]
        let child = Path::new(name);
        let handle = guard(child, guards.last())?;
        guards.push(handle);
    }
    Ok(guards)
}

pub(crate) fn open_document(root: &Path, path: &Path) -> io::Result<fs::File> {
    let guards = pinned_parent(root, path)?;
    #[cfg(windows)]
    return relative::open(guards.last().expect("pinned root"), relative::basename(path)?, relative::Mode::Read);
    #[cfg(not(windows))]
    {
        let _ = guards;
        if kind(&fs::symlink_metadata(path)?) == Kind::Link { return Err(io::ErrorKind::InvalidInput.into()); }
        fs::File::open(path)
    }
}

pub fn reason(error: io::Error) -> &'static str {
    match error.kind() {
        io::ErrorKind::PermissionDenied => "Acesso negado.",
        io::ErrorKind::NotFound => "Item não encontrado. Atualize a árvore.",
        io::ErrorKind::NotADirectory => "Pasta indisponível. Links não são seguidos.",
        io::ErrorKind::AlreadyExists => "Já existe um item com esse nome.",
        io::ErrorKind::InvalidInput => "O item fica fora do projeto.",
        _ => "Falha de acesso. Verifique as permissões e atualize a árvore.",
    }
}

/// Why `name` cannot name a file or folder on Windows, if it cannot.
pub fn invalid_name(name: &str) -> Option<&'static str> {
    const RESERVED: &[&str] = &[
        "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7",
        "COM8", "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
        "CONIN$", "CONOUT$", "COM¹", "COM²", "COM³", "LPT¹", "LPT²", "LPT³",
    ];
    let stem = name.split('.').next().unwrap_or_default().trim_end();
    if name.trim().is_empty() {
        Some("Digite um nome.")
    } else if name.contains(['\\', '/', ':', '*', '?', '"', '<', '>', '|']) || name.contains(char::is_control) {
        Some("O nome não pode conter \\ / : * ? \" < > |.")
    } else if name == "." || name == ".." || name.ends_with(['.', ' ']) {
        Some("O nome não pode terminar com ponto ou espaço.")
    } else if RESERVED.iter().any(|r| r.eq_ignore_ascii_case(stem)) {
        Some("Esse nome é reservado pelo Windows.")
    } else {
        None
    }
}

fn check_name(name: &str) -> io::Result<()> {
    match invalid_name(name) {
        Some(message) => Err(io::Error::new(io::ErrorKind::InvalidInput, message)),
        None => Ok(()),
    }
}

fn pinned_parent(root: &Path, path: &Path) -> io::Result<Vec<fs::File>> {
    if path.file_name().is_none() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    guard_folders(root, path.parent().ok_or(io::ErrorKind::InvalidInput)?)
}

pub fn create_file(root: &Path, folder: &Path, name: &str) -> io::Result<PathBuf> {
    check_name(name)?;
    let _guards = guard_folders(root, folder)?;
    let path = folder.join(name);
    #[cfg(windows)]
    relative::open(_guards.last().expect("pinned root"), name.as_ref(), relative::Mode::Create)?;
    #[cfg(not(windows))]
    OpenOptions::new().write(true).create_new(true).open(&path)?;
    Ok(path)
}

pub fn create_folder(root: &Path, folder: &Path, name: &str) -> io::Result<PathBuf> {
    check_name(name)?;
    let _guards = guard_folders(root, folder)?;
    let path = folder.join(name);
    #[cfg(windows)]
    relative::open(_guards.last().expect("pinned root"), name.as_ref(), relative::Mode::NewDirectory)?;
    #[cfg(not(windows))]
    fs::create_dir(&path)?;
    Ok(path)
}

pub fn rename(root: &Path, from: &Path, name: &str) -> io::Result<PathBuf> {
    check_name(name)?;
    let _guards = pinned_parent(root, from)?;
    let to = from.with_file_name(name);
    #[cfg(windows)]
    {
        staging::protect_rules(from)?;
        let parent = _guards.last().expect("pinned root");
        let source = relative::open(parent, relative::basename(from)?, relative::Mode::Rename)?;
        relative::rename(&source, parent, name.as_ref())?;
        Ok(to)
    }
    #[cfg(not(windows))]
    {
        let _ = to;
        Err(io::ErrorKind::Unsupported.into())
    }
}

/// Move `path` to the Recycle Bin, so a deletion can be undone from Windows.
#[cfg(windows)]
pub fn recycle(root: &Path, path: &Path) -> io::Result<()> {
    recycle_all(root, &[path.to_path_buf()])
}

/// Move `paths` to the Recycle Bin, a few hundred per shell operation.
#[cfg(windows)]
pub fn recycle_all(root: &Path, paths: &[PathBuf]) -> io::Result<()> {
    recycle_bin::in_apartment(|| {
        for batch in paths.chunks(256) {
            let selected: HashSet<&Path> = batch.iter().map(PathBuf::as_path).collect();
            let mut folders = HashSet::new();
            let mut guards = Vec::new();
            for path in batch {
                staging::protect_rules(path)?;
                let folder = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
                if folders.insert(folder) {
                    let pins = pinned_parent(root, path)?;
                    let anchor = staging::shell_anchor(pins.last().expect("pinned root"), folder, &selected)?;
                    guards.push((anchor, pins));
                }
            }
            recycle_bin::batch(batch)?;
        }
        Ok(())
    })
}

/// Select `path` in a File Explorer window, or open it when `select` is false. The shell
/// calls reuse the running Explorer, and a window already showing the folder, instead of
/// starting `explorer.exe`. Call it from the UI thread: GPUI initializes COM there, which
/// `SHOpenFolderAndSelectItems` needs.
#[cfg(windows)]
pub fn reveal(path: &Path, select: bool) -> io::Result<()> {
    // Explorer rows and terminal links may be stale. For navigation, hold the actual
    // folder until the Shell call returns; never dispatch to a file association.
    let _folder = (!select).then(|| guard_folders(path, path)).transpose()?;
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let shell_path = PCWSTR(wide.as_ptr());
    // Explorer's window belongs to the shell's process. Phoenix holds the foreground after
    // the click and must pass that right on, or Windows leaves Explorer behind Phoenix.
    // It fails only when Phoenix is not in front, and then there is nothing to pass on.
    // SAFETY: a plain Win32 call without pointers.
    let _ = unsafe { AllowSetForegroundWindow(ASFW_ANY) };
    if select {
        // SAFETY: `wide` is NUL-terminated and outlives both calls; the ID list is freed
        // right after use.
        unsafe {
            let item = ILCreateFromPathW(shell_path);
            if item.is_null() {
                return Err(io::ErrorKind::NotFound.into());
            }
            let shown = SHOpenFolderAndSelectItems(item, None, 0);
            ILFree(Some(item));
            shown.map_err(io::Error::from)
        }
    } else {
        let mut info = SHELLEXECUTEINFOW {
            cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
            // Report failures to the caller instead of a shell dialog.
            fMask: SEE_MASK_FLAG_NO_UI | SEE_MASK_CLASSNAME,
            lpClass: w!("Folder"),
            lpVerb: w!("explore"),
            lpFile: shell_path,
            nShow: SW_SHOWNORMAL.0,
            ..Default::default()
        };
        // SAFETY: `info` and the strings it points to outlive the call.
        unsafe { ShellExecuteExW(&mut info) }.map_err(io::Error::from)
    }
}


#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn folder_navigation_refuses_a_replaced_directory() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("entry");
        fs::create_dir(&path).unwrap();
        fs::remove_dir(&path).unwrap();
        fs::write(&path, "replacement").unwrap();
        assert_eq!(reveal(&path, false).unwrap_err().kind(), io::ErrorKind::NotADirectory);
    }

    #[test]
    fn names_windows_cannot_hold_are_rejected() {
        for bad in ["", "  ", "a/b", "a\\b", "x:y", "what?", "con", "Com1.txt", "trail.", "trail "] {
            assert!(invalid_name(bad).is_some(), "{bad:?} must be rejected");
        }
        for good in ["main.rs", ".gitignore", "Relatório final.md", "console.log"] {
            assert_eq!(invalid_name(good), None, "{good:?} must be accepted");
        }
    }

    #[test]
    fn rename_refuses_to_overwrite_but_allows_case_changes() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::write(root.join("a.txt"), "a").unwrap();
        fs::write(root.join("b.txt"), "b").unwrap();
        let err = rename(root, &root.join("a.txt"), "b.txt").unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read_to_string(root.join("b.txt")).unwrap(), "b");
        let renamed = rename(root, &root.join("a.txt"), "A.txt").unwrap();
        assert_eq!(fs::read_to_string(renamed).unwrap(), "a");
    }

    #[test]
    fn external_writes_and_removals_require_a_new_decision() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let file = root.join("source.txt");
        fs::write(&file, "agent").unwrap();
        let WriteOutcome::Conflict(DiskConflict::Changed(observed)) =
            write_text(root, &file, Some(b"local"), "draft").unwrap() else { panic!("conflict") };
        assert_eq!(fs::read(&file).unwrap(), b"agent");
        fs::write(&file, "newer").unwrap();
        assert!(matches!(write_text(root, &file, Some(&observed), "draft").unwrap(), WriteOutcome::Conflict(_)));
        assert_eq!(fs::read(&file).unwrap(), b"newer");
        fs::remove_file(&file).unwrap();
        assert!(matches!(write_text(root, &file, Some(b"newer"), "draft").unwrap(), WriteOutcome::Conflict(DiskConflict::Missing)));
        assert!(!file.exists());
        assert!(matches!(write_text(root, &file, None, "draft").unwrap(), WriteOutcome::Saved(_)));
        assert_eq!(fs::read(&file).unwrap(), b"draft");
        assert!(matches!(write_text(root, &file, None, "another").unwrap(), WriteOutcome::Conflict(_)));
        assert_eq!(fs::read(&file).unwrap(), b"draft");
    }

    #[cfg(windows)]
    #[test]
    fn losing_the_parent_before_recreation_never_creates_directories() {
        let project = tempfile::tempdir().unwrap();
        let folder = project.path().join("gone");
        fs::create_dir(&folder).unwrap();
        let file = folder.join("notes");
        assert!(matches!(write_text(project.path(), &file, Some(b"old"), "draft").unwrap(),
            WriteOutcome::Conflict(DiskConflict::Missing)));
        fs::remove_dir(&folder).unwrap();
        assert!(matches!(write_text(project.path(), &file, None, "draft").unwrap(),
            WriteOutcome::Conflict(DiskConflict::MissingParent)));
        assert!(!folder.exists());
    }

    #[cfg(windows)]
    #[test]
    fn pinned_destination_allows_child_io_but_not_replacement() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("project");
        fs::create_dir(&project).unwrap();
        let root = project.as_path();
        let folder = create_folder(root, root, "nested").unwrap();
        let guards = guard_folders(root, &folder).unwrap();
        let entry = create_file(root, &folder, "new").unwrap();
        assert!(fs::rename(&folder, root.join("moved")).is_err());
        assert!(fs::rename(root, root.with_extension("moved")).is_err());
        fs::remove_file(entry).unwrap();
        drop(guards);
        fs::rename(&folder, root.join("moved")).unwrap();
    }

    #[test]
    fn operations_stay_inside_the_project() {
        let project = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let err = create_file(project.path(), outside.path(), "x.txt").unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        assert!(!outside.path().join("x.txt").exists());
    }
    #[test]
    fn nested_items_can_be_created_written_and_renamed() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let sub = create_folder(root, root, "sub").unwrap();
        let deep = create_folder(root, &sub, "deep").unwrap();
        let file = create_file(root, &deep, "notes.txt").unwrap();
        assert!(matches!(write_text(root, &file, Some(b""), "olá\r\n").unwrap(), WriteOutcome::Saved(_)));
        let renamed = rename(root, &file, "renamed.txt").unwrap();
        assert_eq!(fs::read_to_string(&renamed).unwrap(), "olá\r\n");
        let moved = rename(root, &sub, "outer").unwrap();
        assert!(moved.join("deep").join("renamed.txt").is_file());
    }
}
