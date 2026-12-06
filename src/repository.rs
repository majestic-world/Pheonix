use anyhow::{Context, Result, bail, ensure};
use gpui_kit::component::diff::DiffFile;
use std::{
    io::Read,
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

fn git(dir: &Path) -> Command {
    let mut command = Command::new("git");
    command
        .args(["--literal-pathspecs", "-c", "color.ui=false"])
        .current_dir(dir)
        .creation_flags(0x08000000)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_OPTIONAL_LOCKS", "0");
    command
}

pub fn run(dir: &Path, args: &[&str]) -> Result<Vec<u8>> {
    let out = git(dir)
        .args(args)
        .output()
        .context("Git unavailable: check the installation and PATH")?;
    if !out.status.success() {
        bail!("{}", String::from_utf8_lossy(&out.stderr).trim_end());
    }
    Ok(out.stdout)
}
pub fn text(dir: &Path, args: &[&str]) -> Result<String> {
    Ok(String::from_utf8(run(dir, args)?)?
        .trim_end_matches(['\r', '\n'])
        .into())
}
#[derive(Clone, PartialEq, Eq)]
pub struct Change {
    pub code: char,
    pub path: String,
    pub previous: Option<String>,
    pub staged: bool,
}
impl Change {
    fn paths(&self) -> Vec<&str> {
        self.previous
            .iter()
            .map(String::as_str)
            .chain(Some(self.path.as_str()))
            .collect()
    }
}
pub struct Snapshot {
    pub root: PathBuf,
    pub branch: String,
    pub files: Vec<Change>,
    index: Option<Vec<u8>>,
    head: Option<String>,
}
impl Snapshot {
    pub fn load(folder: &Path) -> Result<Self> {
        let root = PathBuf::from(text(folder, &["rev-parse", "--show-toplevel"])?);
        let raw = run(
            &root,
            &["status", "--porcelain=v1", "-z", "--untracked-files=all"],
        )?;
        let mut records = raw.split(|&c| c == 0);
        let mut files = Vec::new();
        while let Some(record) = records.next().filter(|r| !r.is_empty()) {
            ensure!(record.len() >= 4, "Malformed git status");
            let path = std::str::from_utf8(&record[3..])?.to_owned();
            let previous = if record[..2].iter().any(|c| b"RC".contains(c)) {
                Some(
                    std::str::from_utf8(records.next().context("Missing rename source")?)?
                        .to_owned(),
                )
            } else {
                None
            };
            for (i, &code) in record[..2].iter().enumerate() {
                if code == b' ' || (code == b'?' && i == 0) {
                    continue;
                }
                files.push(Change {
                    code: code as char,
                    path: path.clone(),
                    previous: if matches!(code, b'R' | b'C') {
                        previous.clone()
                    } else {
                        None
                    },
                    staged: i == 0,
                });
            }
        }
        let head = text(&root, &["rev-parse", "--verify", "HEAD"]).ok();
        let branch = text(&root, &["symbolic-ref", "--quiet", "--short", "HEAD"])
            .or_else(|_| text(&root, &["rev-parse", "--short", "HEAD"]))?;
        let index = if files.iter().any(|f| f.staged) {
            Some(index_signature(&root)?)
        } else {
            None
        };
        Ok(Self {
            root,
            branch,
            files,
            index,
            head,
        })
    }
    pub fn commit_guard(&self) -> Result<(Vec<u8>, Option<String>)> {
        Ok((
            self.index
                .clone()
                .context("No committable index; stage changes or resolve conflicts")?,
            self.head.clone(),
        ))
    }
}
fn index_signature(dir: &Path) -> Result<Vec<u8>> {
    run(
        dir,
        &[
            "diff",
            "--cached",
            "--raw",
            "--no-abbrev",
            "--no-renames",
            "-z",
        ],
    )
}

const PATCH_BYTES: usize = 4 * 1024 * 1024;
const PATCH_LINES: usize = 64_000;
const PATCH_LIMIT: &str = "A comparação excede o limite de 4 MiB ou 64 mil linhas.";

pub struct Patch {
    pub bytes: Vec<u8>,
    pub files: Vec<DiffFile>,
}

/// None means the exact patch is already installed, including its metadata.
pub fn patch(dir: &Path, change: &Change, cached: Option<&[u8]>) -> Result<Option<Patch>> {
    let bytes = match patch_bytes(dir, change, "--unified=4096")? {
        Some(bytes) => bytes,
        None if matches!(change.code, 'M' | 'R' | 'C' | 'T') => {
            patch_bytes(dir, change, "--unified=12")?.context(PATCH_LIMIT)?
        }
        None => bail!("{PATCH_LIMIT}"),
    };
    if cached == Some(bytes.as_slice()) {
        return Ok(None);
    }
    let text = std::str::from_utf8(&bytes).context("O arquivo não contém texto UTF-8.")?;
    ensure!(
        !text.contains('\0'),
        "O conteúdo binário não pode ser exibido como texto."
    );
    let mut files = DiffFile::parse(text).map_err(|err| {
        anyhow::anyhow!("Não foi possível interpretar a comparação do Git: {err}")
    })?;
    // A copy's source can have its own independent patch within these pathspecs.
    files.retain(|file| &**file.path() == change.path.as_str());
    Ok(Some(Patch { bytes, files }))
}

fn patch_bytes(dir: &Path, change: &Change, context: &str) -> Result<Option<Vec<u8>>> {
    let untracked = change.code == '?';
    let mut command = git(dir);
    command.env("LC_ALL", "C").args([
        "diff",
        "--patch",
        "--no-ext-diff",
        "--no-textconv",
        "--no-relative",
        "--src-prefix=a/",
        "--dst-prefix=b/",
        context,
    ]);
    if untracked {
        command.args(["--no-index", "--", "/dev/null", &change.path]);
    } else {
        command.arg(if change.code == 'C' {
            "--find-copies-harder"
        } else {
            "--find-renames"
        });
        if change.staged {
            command.arg("--cached");
        }
        command.arg("--").args(change.paths());
    }
    // Do not collect unbounded output (or parse a cut hunk as if it were complete).
    let mut child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .context("Não foi possível iniciar o Git.")?;
    let mut bytes = Vec::new();
    let read = child
        .stdout
        .take()
        .expect("piped stdout")
        .take((PATCH_BYTES + 1) as u64)
        .read_to_end(&mut bytes);
    if read.is_err() || bytes.len() > PATCH_BYTES {
        let _ = child.kill();
    }
    let status = child.wait()?;
    read?;
    if bytes.len() > PATCH_BYTES {
        return Ok(None);
    }
    ensure!(
        status.success() || (untracked && status.code() == Some(1)),
        "O Git não conseguiu ler a alteração ({status})."
    );
    if bytes
        .iter()
        .filter(|&&byte| byte == b'\n')
        .nth(PATCH_LINES)
        .is_some()
    {
        return Ok(None);
    }
    Ok(Some(bytes))
}

pub fn stage(dir: &Path, c: &Change) -> Result<()> {
    let mut args = if !c.staged {
        vec!["add", "-A", "--"]
    } else {
        vec!["reset", "-q", "--"]
    };
    args.extend(c.paths());
    run(dir, &args)?;
    Ok(())
}
pub fn commit_index(dir: &Path, guard: (Vec<u8>, Option<String>), message: &str) -> Result<()> {
    ensure!(!message.trim().is_empty(), "Enter a commit message");
    ensure!(
        index_signature(dir)? == guard.0
            && text(dir, &["rev-parse", "--verify", "HEAD"]).ok() == guard.1,
        "Index or HEAD changed. Refresh and review before committing."
    );
    run(dir, &["commit", "-m", message])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::component::diff::DiffFileStatus;
    use std::fs;
    use tempfile::tempdir;

    #[test]
    fn staged_add_keeps_index_content_after_worktree_edit() -> Result<()> {
        let repo = tempdir()?;
        let root = repo.path();
        run(root, &["init"])?;
        let path = "ação [prévia] do arquivo.txt";
        fs::write(root.join(path), "preparada\n")?;
        let mut change = Change {
            path: path.into(),
            code: '?',
            staged: false,
            previous: None,
        };
        for quote in ["true", "false"] {
            run(root, &["config", "core.quotePath", quote])?;
            let patch = patch(root, &change, None)?.unwrap();
            let file = &patch.files[0];
            assert_eq!(file.status(), DiffFileStatus::Added);
            assert_eq!(&**file.path(), path);
            assert_eq!(
                file.source_lines().next().map(|(_, text)| &**text),
                Some("preparada")
            );
        }
        run(root, &["add", "--", path])?;
        change.code = 'A';
        change.staged = true;
        let staged = patch(root, &change, None)?.unwrap();
        fs::write(root.join(path), "editada depois\n")?;
        assert!(patch(root, &change, Some(&staged.bytes))?.is_none());
        change.code = 'M';
        change.staged = false;
        let working = patch(root, &change, None)?.unwrap();
        let lines: Vec<_> = working.files[0]
            .source_lines()
            .map(|(_, text)| &**text)
            .collect();
        assert_eq!(lines, ["preparada", "editada depois"]);
        Ok(())
    }
}
