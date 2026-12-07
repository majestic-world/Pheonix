use super::{Kind, kind, listing::find_child, relative::{self, Mode}};
use std::{collections::HashSet, ffi::OsStr, fs::File, io::{self, Read, Write}, path::{Path, PathBuf}};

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
                Self::initialize(parent, folder, |rules| rules.write_all(RULES))?;
                relative::open(parent, name, Mode::Directory)?
            }
            found => found?,
        };
        Self::validated(dir, folder)?.ok_or_else(|| io::Error::other("A área de recuperação existente não pertence ao Phoenix ou foi alterada."))
    }

    // Only publish the reserved name after the rule is complete and durable. An
    // interrupted seed can contain an exclusion rule, never a user's document.
    fn initialize(parent: &File, folder: &Path, fill: impl FnOnce(&mut File) -> io::Result<()>) -> io::Result<()> {
        let seed = tempfile::Builder::new().prefix(".phoenix-init-").disable_cleanup(true)
            .make_in(folder, |path| relative::open(parent, relative::basename(path)?, Mode::StageDirectory))?.into_file();
        let name = OsStr::new(".gitignore");
        let result = (|| {
            let mut file = relative::open(&seed, name, Mode::Stage)?;
            let id = relative::file_info(&file)?;
            if let Err(e) = fill(&mut file).and_then(|()| file.sync_all()) {
                let _ = relative::delete_on_close(&file);
                return Err(e);
            }
            drop(file); // Directory renames require the child handles to be closed.
            if let Err(e) = relative::rename(&seed, parent, OsStr::new(NAME)) {
                if let Ok(ours) = relative::open(&seed, name, Mode::Replace)
                    && relative::file_info(&ours).is_ok_and(|now| relative::same_file(&id, &now)) {
                    let _ = relative::delete_on_close(&ours);
                }
                return Err(e);
            }
            Ok(())
        })();
        if result.is_err() { let _ = relative::delete_on_close(&seed); }
        match result {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(()), // Another initializer won.
            result => result,
        }
    }

    // None means an unowned directory, not a failure to inspect an owned record.
    fn validated(dir: File, folder: &Path) -> io::Result<Option<Self>> {
        if kind(&dir.metadata()?) != Kind::Folder { return Err(io::ErrorKind::NotADirectory.into()); }
        let rules = match relative::open(&dir, OsStr::new(".gitignore"), Mode::LockedRead) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            result => result?,
        };
        let meta = rules.metadata()?;
        if kind(&meta) != Kind::File || meta.len() != RULES.len() as u64 { return Ok(None); }
        let mut content = [0; RULES.len()];
        (&rules).read_exact(&mut content)?;
        if content != RULES { return Ok(None); }
        Ok(Some(Self { dir, path: folder.join(NAME), _rules: rules }))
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
    use std::fs;

    #[test]
    fn partial_rules_never_occupy_the_published_name_or_block_the_next_save() {
        let project = tempfile::tempdir().unwrap();
        let root = project.path();
        let pins = crate::files::guard_folders(root, root).unwrap();
        let parent = pins.last().unwrap();
        let error = Staging::initialize(parent, root, |file| {
            file.write_all(b"# partial")?;
            assert!(!root.join(NAME).exists());
            Err(io::Error::other("interrupted initialization"))
        }).unwrap_err();
        assert_eq!(error.to_string(), "interrupted initialization");
        assert!(matches!(write_text(root, &root.join("new"), None, "complete").unwrap(), crate::files::WriteOutcome::Saved(_)));
        assert_eq!(fs::read(root.join(NAME).join(".gitignore")).unwrap(), RULES);
        assert_eq!(fs::read(root.join("new")).unwrap(), b"complete");
    }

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
        let existing = find_child(parent, |name, _| {
            if selected.contains(folder.join(name).as_path()) { return Ok(None); }
            Ok(relative::open(parent, name, Mode::Anchor).ok())
        })?;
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
