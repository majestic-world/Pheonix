use super::{Kind, kind, relative::{self, Mode}};
use std::{collections::HashSet, ffi::OsStr, fs::{self, File}, io::{self, Read, Write}, path::{Path, PathBuf}};

pub(super) const NAME: &str = ".phoenix-staging";
const RULES: &[u8] = b"# Phoenix IDE private save area v1\n*\n";

pub(super) struct Staging {
    pub dir: File,
    pub path: PathBuf,
    // Keep the validated exclusion file in place and immutable throughout publication.
    _rules: File,
}

impl Staging {
    pub fn open(parent: &File, folder: &Path, create: bool) -> io::Result<Self> {
        let name = OsStr::new(NAME);
        let dir = match relative::open(parent, name, Mode::Directory) {
            Err(e) if create && e.kind() == io::ErrorKind::NotFound => {
                let dir = relative::open(parent, name, Mode::NewDirectory)?;
                let mut ignore = relative::open(&dir, OsStr::new(".gitignore"), Mode::Create)?;
                ignore.write_all(RULES)?;
                ignore.sync_all()?;
                dir
            }
            found => found?,
        };
        if kind(&dir.metadata()?) != Kind::Folder { return Err(io::ErrorKind::NotADirectory.into()); }
        let rules = relative::open(&dir, OsStr::new(".gitignore"), Mode::LockedRead)?;
        let meta = rules.metadata()?;
        let mut content = [0; RULES.len()];
        if kind(&meta) != Kind::File || meta.len() != RULES.len() as u64 || (&rules).read_exact(&mut content).is_err() || content != RULES {
            return Err(io::Error::other("A área de recuperação existente não pertence ao Phoenix ou foi alterada."));
        }
        Ok(Self { dir, path: folder.join(NAME), _rules: rules })
    }
}

/// Removing the exclusion while leaving crash artifacts behind would expose ignored
/// project contents even to ordinary `git add -A`. The entire area can be recycled.
pub(super) fn protect_rules(path: &Path) -> io::Result<()> {
    if path.file_name().and_then(OsStr::to_str).is_some_and(|s| s.eq_ignore_ascii_case(".gitignore"))
        && path.parent().and_then(Path::file_name).and_then(OsStr::to_str).is_some_and(|s| s.eq_ignore_ascii_case(NAME)) {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, "Não remova isoladamente a proteção da área de recuperação."));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files::write_text;

    #[test]
    fn changed_or_unowned_staging_is_never_repaired_over_user_data() {
        let project = tempfile::tempdir().unwrap();
        let root = project.path();
        let target = root.join("notes");
        fs::write(&target, "old").unwrap();
        let blocker = root.join(NAME);
        fs::create_dir(&blocker).unwrap();
        fs::write(blocker.join(".gitignore"), b"user rules").unwrap();
        assert!(write_text(root, &target, Some(b"old"), "draft").is_err());
        assert_eq!(fs::read(&target).unwrap(), b"old");
        assert_eq!(fs::read(blocker.join(".gitignore")).unwrap(), b"user rules");
    }
}

/// IFileOperation resolves names, unlike the editor's handle-relative mutations. Keep
/// each receiving folder nonempty: Windows refuses a directory junction on a nonempty
/// directory. The other folders already contain the next pinned component.
pub(super) fn shell_anchor(parent: &File, folder: &Path, selected: &HashSet<&Path>) -> io::Result<File> {
    let stage = folder.join(NAME);
    let anchor = if !selected.contains(stage.as_path()) && let Ok(pin) = relative::open(parent, OsStr::new(NAME), Mode::Anchor) {
        pin
    } else {
        let existing = fs::read_dir(folder)?.filter_map(Result::ok).find_map(|entry| {
            if selected.contains(entry.path().as_path()) { return None; }
            relative::open(parent, &entry.file_name(), Mode::Anchor).ok()
        });
        match existing {
            Some(pin) => pin,
            None => {
                // No surviving sibling. An empty directory adds no stageable data to Git;
                // DELETE_ON_CLOSE removes it even if the process exits during the shell call.
                tempfile::Builder::new().prefix(".phoenix-pin-").disable_cleanup(true)
                    .make_in(folder, |name| relative::open(parent, relative::basename(name)?, Mode::TemporaryDirectory))?.into_file()
            }
        }
    };
    if kind(&parent.metadata()?) != Kind::Folder { return Err(io::ErrorKind::NotADirectory.into()); }
    Ok(anchor)
}
