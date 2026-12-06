use anyhow::{Context, Result, bail, ensure};
use gpui_kit::component::diff::DiffFile;
use std::{
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::Command,
};

pub fn run(dir: &Path, args: &[&str]) -> Result<Vec<u8>> {
    execute(dir, args, false)
}
fn execute(dir: &Path, args: &[&str], diff_exit: bool) -> Result<Vec<u8>> {
    let out = Command::new("git")
        .args(["--literal-pathspecs", "-c", "color.ui=false"])
        .args(args)
        .current_dir(dir)
        .creation_flags(0x08000000)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .output()
        .context("Git unavailable: check the installation and PATH")?;
    if !out.status.success() && !(diff_exit && out.status.code() == Some(1)) {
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
                    previous: if i == 0 { previous.clone() } else { None },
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
pub fn patch(dir: &Path, c: &Change) -> Result<Vec<DiffFile>> {
    let raw = if c.code == '?' {
        execute(
            dir,
            &[
                "diff",
                "--no-ext-diff",
                "--no-textconv",
                "--no-index",
                "--",
                "/dev/null",
                &c.path,
            ],
            true,
        )?
    } else {
        let mut args = vec!["diff", "--no-ext-diff", "--no-textconv", "--find-renames"];
        if c.staged {
            args.push("--cached");
        }
        args.push("--");
        args.extend(c.paths());
        run(dir, &args)?
    };
    Ok(DiffFile::parse(&String::from_utf8_lossy(&raw))
        .map_err(|e| anyhow::anyhow!("Cannot display patch: {e}"))?)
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
