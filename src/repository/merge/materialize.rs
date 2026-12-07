use super::{local_git, output, value};
use crate::{chat::process::spawn_command, files::relative::{self, Mode}};
use anyhow::{Context, Result, bail, ensure};
use std::{collections::{BTreeSet, HashSet}, fs::{self, File}, io::{BufWriter, ErrorKind, Seek, Write}, path::{Path, PathBuf}, process::{Command, Stdio}};
use tempfile::{Builder, TempPath, tempfile};

mod disk;
#[cfg(test)]
mod tests;

struct Change<'a> { path: &'a str, before: &'a str, after: &'a str, blob: &'a str }

fn changes(raw: &str) -> Result<Vec<Change<'_>>> {
    let mut fields = raw.split_terminator('\0');
    let mut out = Vec::new();
    while let Some(header) = fields.next() {
        let mut meta = header.strip_prefix(':').context("Comparação Git inválida.")?.split(' ');
        let before = meta.next().context("Modo antigo ausente.")?;
        let after = meta.next().context("Modo novo ausente.")?;
        let blob = meta.next().context("Objeto antigo ausente.")?;
        let path = fields.next().context("Caminho ausente na comparação Git.")?;
        disk::valid_path(path)?;
        out.push(Change { path, before, after, blob });
    }
    Ok(out)
}

// Feed NUL-framed names in one Git invocation. File-backed stdin also avoids
// command-line limits and a full stderr pipe deadlocking a writer thread.
fn with_input(mut cmd: Command, args: &[&str], fill: impl FnOnce(&mut BufWriter<File>) -> Result<()>) -> Result<()> {
    let mut input = BufWriter::new(tempfile()?);
    fill(&mut input)?;
    input.rewind()?;
    let out = spawn_command(cmd.args(args).stdin(input.into_inner()?).stdout(Stdio::null()).stderr(Stdio::piped()))?.wait_with_output()?;
    ensure!(out.status.success(), "{}: {}", args[0], String::from_utf8_lossy(&out.stderr).trim_end());
    Ok(())
}

fn isolated(dir: &Path, admin: &Path, index: &Path, files: &Path, attrs: &str) -> Command {
    let mut cmd = local_git(dir);
    cmd.env("GIT_DIR", admin).env("GIT_INDEX_FILE", index).env("GIT_WORK_TREE", files)
        .current_dir(files).arg(format!("--attr-source={attrs}"))
        .args(["-c", "core.protectNTFS=true", "-c", "core.splitIndex=false", "-c", "core.sparseCheckout=false", "-c", "core.ignoreStat=false"]);
    cmd
}

pub(super) fn advance_files(dir: &Path, old: &str, new: &str) -> Result<Option<String>> {
    let tree = value(dir, &["ls-tree", "-r", "-t", "--name-only", "-z", new])?;
    disk::check_tree(&tree)?;
    let raw = value(dir, &["diff-tree", "-r", "--no-renames", "--ignore-submodules=none", "--no-commit-id", "--no-abbrev", "--raw", "-z", old, new])?;
    let paths = changes(&raw)?;
    if paths.is_empty() { return Ok(None); }
    let admin = PathBuf::from(value(dir, &["rev-parse", "--absolute-git-dir"])?);
    let admin_pin = disk::Root::pin(&admin)?;
    let index = admin.join("index");
    let lock = admin.join("index.lock");
    drop(File::create_new(&lock).context("Não foi possível bloquear o índice da worktree.")?);
    let lock = TempPath::try_from_path(lock)?;
    fs::copy(&index, &lock)?;
    let mut git = local_git(dir);
    git.env("GIT_INDEX_FILE", lock.as_os_str());
    ensure!(output(git, &["diff-index", "--cached", "--name-only", "--ignore-submodules=none", "-z", old])?.is_empty(),
        "O índice de destino tem alterações locais.");
    // A sparse checkout may intentionally have no files for an entire incoming
    // subtree. Do not expand it or silently clear its skip-worktree bits.
    let sparse = value(dir, &["config", "--type=bool", "--default=false", "--get", "core.sparseCheckout"])?;
    ensure!(sparse != "true", "Não é seguro materializar arquivos em um checkout esparso.");
    let root = disk::Root::pin(dir)?;
    // Prefer the administrative directory, invisible to git add and watchers.
    // A linked worktree can live on another volume; renames must stay local.
    let stage_root = if root.same_volume(&admin_pin)? { admin.as_path() } else { dir };
    let scratch = Builder::new().prefix(".phoenix-merge-").tempdir_in(stage_root)?;
    let _scratch_pin = disk::Root::pin(scratch.path())?;
    // Recovery copies must not be picked up by a later `git add -A`.
    fs::write(scratch.path().join(".gitignore"), b"*\n")?;
    let incoming = scratch.path().join("incoming");
    let saved = scratch.path().join("original");
    let old_index = scratch.path().join("original.index");
    fs::create_dir(&incoming)?;
    fs::create_dir(&saved)?;
    output(isolated(dir, &admin, &lock, &incoming, new), &["read-tree", "--no-recurse-submodules", "-i", "-m", old, new])?;
    let staging = disk::Root::pin(&incoming)?;
    let originals = disk::Root::pin(&saved)?;
    with_input(isolated(dir, &admin, &lock, &incoming, new), &["checkout-index", "--stdin", "-z"], |list| {
        for c in &paths { if blob(c.after) { write!(list, "{}\0", c.path)?; } }
        Ok(())
    })?;
    // Verify the actual bytes taken out of the checkout, not an earlier stat
    // observation. Use the old attributes/clean filters and a fresh stat cache.
    with_input(isolated(dir, &admin, &old_index, &saved, old), &["update-index", "-z", "--index-info"], |list| {
        for c in &paths { if blob(c.before) { write!(list, "{} {}\t{}\0", c.before, c.blob, c.path)?; } }
        Ok(())
    })?;

    let mut held_lock = Some(lock);
    let mut journal = Journal::default();
    let apply = (|| -> Result<()> {
        let mut prune = BTreeSet::new();
        let result_names: HashSet<_> = tree.split_terminator('\0').collect();
        for c in paths.iter().filter(|c| c.before != "000000") {
            let rel = Path::new(c.path);
            let source = root.parent(rel, false).with_context(|| c.path.to_owned())?;
            if c.before == "160000" {
                match source.remove_directory() {
                    Ok(()) => journal.empty.push(c.path),
                    Err(e) if io_kind(&e) == Some(ErrorKind::NotFound) => (),
                    Err(e) => bail!("O submódulo {} está presente no destino ou bloqueado: {e:#}", c.path),
                }
            } else {
                let file = source.blob(Mode::Replace, c.before == "120000").with_context(|| format!("Não foi possível retirar {}", c.path))?;
                originals.parent(rel, true)?.receive(&file)?;
                journal.taken.push((c.path, file));
            }
            let mut parent = c.path;
            while let Some((p, _)) = parent.rsplit_once('/') {
                // Also prune a directory becoming a blob at the same spelling.
                prune.insert(p);
                parent = p;
            }
        }
        let dirty = output(isolated(dir, &admin, &old_index, &saved, old), &[
            "diff", "--no-ext-diff", "--no-textconv", "--ignore-submodules=none", "--name-only", "-z", "--",
        ])?;
        ensure!(dirty.is_empty(), "Alterações locais em: {}", String::from_utf8_lossy(&dirty).trim_end_matches('\0').replace('\0', ", "));
        let incoming_files: HashSet<_> = paths.iter().filter(|c| blob(c.after)).map(|c| c.path).collect();
        for p in prune.into_iter().rev().filter(|p| !result_names.contains(p) || incoming_files.contains(p)) {
            if let Err(e) = root.parent(Path::new(p), false)?.remove_directory()
                && !matches!(io_kind(&e), Some(ErrorKind::NotFound | ErrorKind::DirectoryNotEmpty)) {
                return Err(e.context(p.to_owned()));
            }
        }
        for c in paths.iter().filter(|c| c.after != "000000") {
            let rel = Path::new(c.path);
            let dest = root.walk(rel, true, Some(&mut journal.parents)).with_context(|| format!("Diretório em colisão: {}", c.path))?;
            if c.after == "160000" {
                match dest.open(Mode::StageDirectory) {
                    Ok(file) => journal.created_dirs.push((c.path, file)),
                    Err(e) if e.kind() == ErrorKind::AlreadyExists => dest.empty_gitlink()?,
                    Err(e) => return Err(e).with_context(|| c.path.to_owned()),
                }
            } else {
                let file = staging.parent(rel, false)?.blob(Mode::Replace, c.after == "120000")?;
                dest.receive(&file)?;
                journal.installed.push((c.path, file));
            }
        }
        // The real index is still the old one until this atomic replacement.
        if let Err(error) = held_lock.take().unwrap().persist(&index) {
            held_lock = Some(error.path);
            return Err(error.error).context("Não foi possível publicar o índice atualizado.");
        }
        Ok(())
    })();
    let failure = match apply {
        Ok(()) => { drop(journal); None }
        Err(error) => {
            let recovery = journal.recover(&root, &originals, &staging);
            if !recovery.is_empty() {
                let backup = scratch.keep();
                bail!("{error:#}. Atualização parcial; índice e referência não publicados. Caminhos não repostos: {recovery:?}. Cópias em {}. Preserve edições posteriores: confira `git status`, compare os caminhos com as cópias em `original` e recupere somente em nomes livres, sem reset forçado.", backup.display());
            }
            Some(error)
        }
    };
    drop((originals, staging, _scratch_pin));
    let path = scratch.path().to_owned();
    let warning = scratch.close().err().map(|e| format!("Não foi possível limpar a área temporária em {}: {e}.", path.display()));
    match (failure, warning) {
        (Some(e), Some(warning)) => bail!("{e:#}. {warning}"),
        (Some(e), None) => Err(e),
        (None, warning) => Ok(warning),
    }
}

fn blob(mode: &str) -> bool { mode != "000000" && mode != "160000" }

fn io_kind(e: &anyhow::Error) -> Option<ErrorKind> { e.downcast_ref::<std::io::Error>().map(std::io::Error::kind) }

#[derive(Default)]
struct Journal<'a> {
    taken: Vec<(&'a str, File)>, installed: Vec<(&'a str, File)>, empty: Vec<&'a str>, created_dirs: Vec<(&'a str, File)>,
    parents: Vec<disk::CreatedDirectory>,
}

impl<'a> Journal<'a> {
    /// These handles deny write/delete sharing until success or recovery.
    /// Undo only our own file objects and never replace a newly occupied name.
    fn recover(self, root: &disk::Root, originals: &disk::Root, staging: &disk::Root) -> Vec<PathBuf> {
        let mut remaining = Vec::new();
        for (path, file) in self.installed.into_iter().rev() {
            if staging.parent(Path::new(path), false).and_then(|p| p.receive(&file)).is_err() { remaining.push(PathBuf::from(path)); }
        }
        for (path, file) in self.created_dirs.into_iter().rev() {
            if relative::delete_on_close(&file).is_err() { remaining.push(PathBuf::from(path)); }
        }
        for parent in self.parents.into_iter().rev() {
            if parent.undo(root).is_err() { remaining.push(parent.path); }
        }
        for (path, file) in self.taken.into_iter().rev() {
            let rel = Path::new(path);
            if originals.parent(rel, false).and_then(|_source| root.parent(rel, true)?.receive(&file)).is_err() {
                remaining.push(PathBuf::from(path));
            }
        }
        for path in self.empty {
            if root.parent(Path::new(path), true).and_then(|p| Ok(p.open(Mode::NewDirectory)?)).is_err() { remaining.push(PathBuf::from(path)); }
        }
        remaining
    }
}
