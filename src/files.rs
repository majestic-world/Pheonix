//! File-system operations behind the explorer and the editor. Every target stays inside
//! the project root, and the folders on the way are pinned while the operation runs, so a
//! junction swapped in mid-operation cannot redirect it outside the project.
#[cfg(windows)]
use std::os::windows::{
    ffi::OsStrExt,
    fs::{MetadataExt, OpenOptionsExt},
};
#[cfg(windows)]
use windows::{
    Win32::UI::{
        Shell::{
            FO_DELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT,
            ILCreateFromPathW, ILFree, SEE_MASK_FLAG_NO_UI, SHELLEXECUTEINFOW, SHFILEOPSTRUCTW,
            SHFileOperationW, SHOpenFolderAndSelectItems, ShellExecuteExW,
        },
        WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow, SW_SHOWNORMAL},
    },
    core::{PCWSTR, w},
};
use std::{
    fs::{self, Metadata, OpenOptions},
    io::{self, Write},
    path::{Component, Path, PathBuf},
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Folder,
    File,
    Link,
    Other,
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
    let mut folder = root.to_owned();
    let mut guards = Vec::new();
    let mut guard = |path: &Path| -> io::Result<()> {
        #[cfg(windows)]
        let handle = OpenOptions::new()
            .read(true)
            .share_mode(1) // FILE_SHARE_READ; no writes or renames during traversal
            .custom_flags(0x0220_0000) // BACKUP_SEMANTICS | OPEN_REPARSE_POINT
            .open(path)?;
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
        guards.push(handle);
        Ok(())
    };
    guard(&folder)?;
    for component in relative.components() {
        let Component::Normal(name) = component else {
            return Err(io::ErrorKind::InvalidInput.into());
        };
        folder.push(name);
        guard(&folder)?;
    }
    Ok(guards)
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
    const RESERVED: [&str; 22] = [
        "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7",
        "COM8", "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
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

/// Pin the folders above `folder` so it cannot be swapped for a link, while leaving
/// `folder` itself writable: a pinned folder refuses new, renamed and deleted entries.
fn pin_folder(root: &Path, folder: &Path) -> io::Result<Vec<fs::File>> {
    let guards = match folder.parent() {
        Some(parent) if folder != root => guard_folders(root, parent)?,
        _ if folder == root => Vec::new(),
        _ => return Err(io::ErrorKind::InvalidInput.into()),
    };
    if kind(&fs::symlink_metadata(folder)?) != Kind::Folder {
        return Err(io::ErrorKind::NotADirectory.into());
    }
    Ok(guards)
}

/// The folder holding `path`, pinned as in [`pin_folder`].
fn pinned_parent(root: &Path, path: &Path) -> io::Result<Vec<fs::File>> {
    pin_folder(root, path.parent().ok_or(io::ErrorKind::InvalidInput)?)
}

pub fn create_file(root: &Path, folder: &Path, name: &str) -> io::Result<PathBuf> {
    let _guards = pin_folder(root, folder)?;
    let path = folder.join(name);
    OpenOptions::new().write(true).create_new(true).open(&path)?;
    Ok(path)
}

pub fn create_folder(root: &Path, folder: &Path, name: &str) -> io::Result<PathBuf> {
    let _guards = pin_folder(root, folder)?;
    let path = folder.join(name);
    fs::create_dir(&path)?;
    Ok(path)
}

pub fn rename(root: &Path, from: &Path, name: &str) -> io::Result<PathBuf> {
    let _guards = pinned_parent(root, from)?;
    let to = from.with_file_name(name);
    // A case-only rename targets the same entry; anything else must not overwrite.
    let same = to.to_string_lossy().eq_ignore_ascii_case(&from.to_string_lossy());
    if !same && fs::symlink_metadata(&to).is_ok() {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    fs::rename(from, &to)?;
    Ok(to)
}

/// Move `path` to the Recycle Bin, so a deletion can be undone from Windows.
#[cfg(windows)]
pub fn recycle(root: &Path, path: &Path) -> io::Result<()> {
    recycle_all(root, &[path.to_path_buf()])
}

/// Move `paths` to the Recycle Bin, a few hundred per shell operation.
#[cfg(windows)]
pub fn recycle_all(root: &Path, paths: &[PathBuf]) -> io::Result<()> {
    for batch in paths.chunks(256) {
        let _guards = batch
            .iter()
            .map(|path| pinned_parent(root, path))
            .collect::<io::Result<Vec<_>>>()?;
        // SHFileOperation takes NUL-separated paths, the list ending in two NULs.
        let from: Vec<u16> = batch
            .iter()
            .flat_map(|path| path.as_os_str().encode_wide().chain([0]))
            .chain([0])
            .collect();
        let mut operation = SHFILEOPSTRUCTW {
            wFunc: FO_DELETE,
            pFrom: PCWSTR(from.as_ptr()),
            fFlags: (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_NOERRORUI | FOF_SILENT).0 as u16,
            ..Default::default()
        };
        let code = unsafe { SHFileOperationW(&mut operation) };
        if code != 0 {
            return Err(io::Error::other(format!(
                "A Lixeira recusou a exclusão (código {code})."
            )));
        }
        if operation.fAnyOperationsAborted.as_bool() {
            return Err(io::Error::other("Exclusão cancelada."));
        }
    }
    Ok(())
}

/// Select `path` in a File Explorer window, or open it when `select` is false. The shell
/// calls reuse the running Explorer, and a window already showing the folder, instead of
/// starting `explorer.exe`. Call it from the UI thread: GPUI initializes COM there, which
/// `SHOpenFolderAndSelectItems` needs.
#[cfg(windows)]
pub fn reveal(path: &Path, select: bool) -> io::Result<()> {
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let path = PCWSTR(wide.as_ptr());
    // Explorer's window belongs to the shell's process. Phoenix holds the foreground after
    // the click and must pass that right on, or Windows leaves Explorer behind Phoenix.
    // It fails only when Phoenix is not in front, and then there is nothing to pass on.
    // SAFETY: a plain Win32 call without pointers.
    let _ = unsafe { AllowSetForegroundWindow(ASFW_ANY) };
    if select {
        // SAFETY: `wide` is NUL-terminated and outlives both calls; the ID list is freed
        // right after use.
        unsafe {
            let item = ILCreateFromPathW(path);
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
            fMask: SEE_MASK_FLAG_NO_UI,
            lpVerb: w!("open"),
            lpFile: path,
            nShow: SW_SHOWNORMAL.0,
            ..Default::default()
        };
        // SAFETY: `info` and the strings it points to outlive the call.
        unsafe { ShellExecuteExW(&mut info) }.map_err(io::Error::from)
    }
}

/// Replace a project file's contents through a temporary file in the same folder, so a
/// failed write never leaves it half written.
pub fn write_text(root: &Path, path: &Path, text: &str) -> io::Result<()> {
    let _guards = pinned_parent(root, path)?;
    if let Ok(meta) = fs::symlink_metadata(path)
        && kind(&meta) != Kind::File
    {
        return Err(io::Error::other("O destino não é um arquivo comum."));
    }
    let folder = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    let mut temp = tempfile::NamedTempFile::new_in(folder)?;
    temp.write_all(text.as_bytes())?;
    temp.as_file().sync_all()?;
    temp.persist(path).map_err(|e| e.error)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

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
        write_text(root, &file, "olá\r\n").unwrap();
        let renamed = rename(root, &file, "renamed.txt").unwrap();
        assert_eq!(fs::read_to_string(&renamed).unwrap(), "olá\r\n");
        let moved = rename(root, &sub, "outer").unwrap();
        assert!(moved.join("deep").join("renamed.txt").is_file());
    }
}
