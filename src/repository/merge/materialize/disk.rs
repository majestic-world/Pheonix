use crate::files::relative::{self, Mode};
use anyhow::{Context, Result, ensure};
use std::{cmp::Ordering, fs::{self, File}, io::{self, ErrorKind}, os::windows::fs::{MetadataExt, OpenOptionsExt}, path::{Component, Path, PathBuf}};
use windows::Win32::Storage::FileSystem::{BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ, FILE_SHARE_WRITE};

#[link(name = "kernel32")]
unsafe extern "system" {
    fn CompareStringOrdinal(left: *const u16, nleft: i32, right: *const u16, nright: i32, ignore_case: i32) -> i32;
}

/// Compare every component, not just the leaves. The ordinal Windows upcase
/// table differs from Unicode's multi-character uppercase mappings.
pub(super) fn check_tree(list: &str) -> Result<()> {
    let mut names = Vec::new();
    for path in list.split_terminator('\0') {
        valid_path(path)?;
        names.push((path, path.encode_utf16().collect::<Vec<_>>()));
    }
    let cmp = |a: &[u16], b: &[u16]| {
        // Paths are nonempty and shorter than i32::MAX (Git's own path limit).
        unsafe { CompareStringOrdinal(a.as_ptr(), a.len() as i32, b.as_ptr(), b.len() as i32, 1) }.cmp(&2)
    };
    names.sort_unstable_by(|a, b| cmp(&a.1, &b.1));
    for pair in names.windows(2) {
        ensure!(cmp(&pair[0].1, &pair[1].1) != Ordering::Equal,
            "Há colisão de caminhos na árvore de destino: {} e {}.", pair[0].0, pair[1].0);
    }
    Ok(())
}

pub(super) fn valid_path(path: &str) -> Result<()> {
    ensure!(path.split('/').all(|part| !part.is_empty() && !part.contains(['\\', ':'])
        && !part.ends_with([' ', '.']) && !part.eq_ignore_ascii_case(".git")
        && matches!(Path::new(part).components().next(), Some(Component::Normal(_)))),
        "Caminho incompatível com o destino: {path:?}.");
    Ok(())
}

fn reparse(metadata: &fs::Metadata) -> bool {
    metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0
}

pub(super) struct Root<'a> { path: &'a Path, file: File }

impl<'a> Root<'a> {
    pub(super) fn pin(path: &'a Path) -> Result<Self> {
        let file = File::options().read(true).share_mode(FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0 | FILE_FLAG_BACKUP_SEMANTICS.0).open(path)?;
        directory(&file).with_context(|| path.display().to_string())?;
        Ok(Self { path, file })
    }

    pub(super) fn same_volume(&self, other: &Self) -> Result<bool> {
        Ok(relative::file_info(&self.file)?.dwVolumeSerialNumber == relative::file_info(&other.file)?.dwVolumeSerialNumber)
    }

    pub(super) fn parent<'r>(&'r self, rel: &'r Path, create: bool) -> Result<Parent<'r>> {
        self.walk(rel, create, None)
    }

    pub(super) fn walk<'r>(&'r self, rel: &'r Path, create: bool, mut record: Option<&mut Vec<CreatedDirectory>>) -> Result<Parent<'r>> {
        let mut pins = Vec::new();
        let mut path = self.path.to_owned();
        for part in rel.parent().into_iter().flat_map(Path::components) {
            path.push(part);
            let parent = pins.last().unwrap_or(&self.file);
            let name = part.as_os_str();
            let existing = || relative::open(parent, name, Mode::Directory);
            let file = if create {
                match relative::open(parent, name, Mode::NewDirectory) {
                    Ok(file) => {
                        if let Some(journal) = record.as_mut() {
                            journal.push(CreatedDirectory { path: path.strip_prefix(self.path)?.to_owned(), id: relative::file_info(&file)? });
                        }
                        file
                    }
                    Err(e) if e.kind() == ErrorKind::AlreadyExists => existing()?,
                    Err(e) => return Err(e.into()),
                }
            } else { existing()? };
            directory(&file).with_context(|| path.display().to_string())?;
            pins.push(file);
            ensure!(fs::canonicalize(&path)?.file_name() == path.file_name(),
                "Grafia do diretório local em colisão: {}.", path.display());
        }
        Ok(Parent { root: self, pins, rel })
    }
}

pub(super) struct CreatedDirectory { pub path: PathBuf, id: BY_HANDLE_FILE_INFORMATION }

impl CreatedDirectory {
    pub(super) fn undo(&self, root: &Root) -> Result<()> {
        let parent = root.parent(&self.path, false)?;
        let file = parent.open(Mode::Rename)?;
        ensure!(relative::same_file(&self.id, &relative::file_info(&file)?), "O diretório foi substituído.");
        Ok(relative::delete_on_close(&file)?)
    }
}

fn directory(handle: &File) -> Result<()> {
    let m = handle.metadata()?;
    ensure!(m.is_dir() && !reparse(&m), "Diretório em colisão ou ponto de reanálise.");
    Ok(())
}

/// Resolve and rename only single components relative to pinned directories;
/// neither a junction nor a rename can redirect the final operation.
pub(super) struct Parent<'a> { root: &'a Root<'a>, pins: Vec<File>, rel: &'a Path }

impl Parent<'_> {
    fn directory(&self) -> &File { self.pins.last().unwrap_or(&self.root.file) }
    pub(super) fn open(&self, mode: Mode) -> io::Result<File> {
        relative::open(self.directory(), self.rel.file_name().unwrap(), mode)
    }
    pub(super) fn blob(&self, mode: Mode, symlink: bool) -> Result<File> {
        let handle = self.open(mode)?;
        let m = handle.metadata()?;
        ensure!((!reparse(&m) && m.is_file()) || (symlink && m.file_type().is_symlink()),
            "Tipo de arquivo inesperado em {}.", self.rel.display());
        Ok(handle)
    }
    pub(super) fn receive(&self, file: &File) -> Result<()> {
        relative::rename(file, self.directory(), self.rel.file_name().unwrap())
            .with_context(|| format!("Falha de acesso ou colisão em {}", self.rel.display()))
    }
    pub(super) fn empty_gitlink(&self) -> Result<()> {
        let pin = self.open(Mode::Directory)?;
        directory(&pin)?;
        ensure!(fs::canonicalize(self.root.path.join(self.rel))?.file_name() == self.rel.file_name(),
            "Grafia do submódulo local em colisão: {}.", self.rel.display());
        ensure!(fs::read_dir(self.root.path.join(self.rel))?.next().is_none(),
            "O submódulo {} está presente no destino ou há colisão com arquivos locais.", self.rel.display());
        Ok(())
    }
    pub(super) fn remove_directory(&self) -> Result<()> {
        let file = self.open(Mode::Rename)?;
        directory(&file)?;
        Ok(relative::delete_on_close(&file)?)
    }
}
