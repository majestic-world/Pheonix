use anyhow::{Context, Result, bail, ensure};
use gpui_kit::component::diff::DiffFile;
use std::{
    collections::HashMap,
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
/// Create a repository in `dir` whose first branch is `main`, whatever Git's default.
pub fn init(dir: &Path) -> Result<()> {
    run(dir, &["init"])?;
    run(dir, &["branch", "-M", "main"])?;
    Ok(())
}
/// Which comparison a change belongs to.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Side {
    /// HEAD → index: prepared for the next commit.
    Index,
    /// Index → working tree.
    Worktree,
    /// Committed on this branch since it left its base: merge-base → HEAD.
    Branch(String),
    /// One commit against its first parent (the empty tree for a root commit).
    Commit { parent: String, sha: String },
}

/// Git's empty tree, the "parent" of a root commit.
const EMPTY_TREE: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";

/// One entry of the branch history.
#[derive(Clone, Debug)]
pub struct Commit {
    pub sha: String,
    pub parent: String,
    pub author: String,
    pub email: String,
    pub date: String,
    /// Branches and tags pointing here, such as `main` or `origin/main`.
    pub refs: Vec<String>,
    pub subject: String,
    /// On no remote yet: committed locally and not pushed.
    pub local: bool,
}

impl Commit {
    pub fn short(&self) -> &str {
        self.sha.get(..7).unwrap_or(&self.sha)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Stat {
    pub added: u32,
    pub deleted: u32,
}

#[derive(Clone, Debug)]
pub struct Change {
    pub code: char,
    pub path: String,
    pub previous: Option<String>,
    pub side: Side,
    /// Changed lines; `None` for binary files and files too large to count.
    pub stat: Option<Stat>,
}

// A change keeps its identity while its line counts move, so an open comparison
// refreshes in place instead of starting over.
impl PartialEq for Change {
    fn eq(&self, other: &Self) -> bool {
        self.code == other.code
            && self.path == other.path
            && self.previous == other.previous
            && self.side == other.side
    }
}
impl Eq for Change {}

impl Change {
    fn paths(&self) -> Vec<&str> {
        self.previous
            .iter()
            .map(String::as_str)
            .chain(Some(self.path.as_str()))
            .collect()
    }
    pub fn staged(&self) -> bool {
        self.side == Side::Index
    }
}

/// The branch this one is compared against, e.g. `origin/main`.
#[derive(Clone)]
pub struct Base {
    pub name: String,
    pub fork: String,
}

pub struct Snapshot {
    pub root: PathBuf,
    pub branch: String,
    pub upstream: Option<String>,
    pub ahead: u32,
    pub behind: u32,
    /// A remote to publish to when the branch has no upstream yet.
    pub remote: Option<String>,
    /// Index changes first, then working-tree changes, each in Git's path order.
    pub files: Vec<Change>,
    pub base: Option<Base>,
    pub committed: Vec<Change>,
    /// The latest commits reachable from HEAD, newest first.
    pub history: Vec<Commit>,
    index: Option<Vec<u8>>,
    head: Option<String>,
}

/// One record of `git status --porcelain=v2 -z`, before it becomes changes.
fn status_changes(raw: &[u8]) -> Result<(BranchInfo, Vec<Change>)> {
    let mut info = BranchInfo::default();
    let mut records = raw.split(|&c| c == 0);
    let mut index = Vec::new();
    let mut worktree = Vec::new();
    while let Some(record) = records.next().filter(|r| !r.is_empty()) {
        let record = std::str::from_utf8(record)?;
        let change = |code: u8, path: &str, previous: Option<&str>, side: Side| Change {
            code: code as char,
            path: path.to_owned(),
            previous: previous
                .filter(|_| matches!(code, b'R' | b'C'))
                .map(str::to_owned),
            side,
            stat: None,
        };
        let mut push = |xy: &[u8], path: &str, previous: Option<&str>| {
            if xy[0] != b'.' {
                index.push(change(xy[0], path, previous, Side::Index));
            }
            if xy[1] != b'.' {
                worktree.push(change(xy[1], path, previous, Side::Worktree));
            }
        };
        match record.as_bytes()[0] {
            b'#' => info.read(record),
            b'1' => {
                let fields: Vec<_> = record.splitn(9, ' ').collect();
                ensure!(fields.len() == 9, "Malformed git status");
                push(fields[1].as_bytes(), fields[8], None);
            }
            b'2' => {
                let fields: Vec<_> = record.splitn(10, ' ').collect();
                ensure!(fields.len() == 10, "Malformed git status");
                let previous = std::str::from_utf8(records.next().context("Missing rename source")?)?;
                push(fields[1].as_bytes(), fields[9], Some(previous));
            }
            b'u' => {
                let fields: Vec<_> = record.splitn(11, ' ').collect();
                ensure!(fields.len() == 11, "Malformed git status");
                worktree.push(change(b'U', fields[10], None, Side::Worktree));
            }
            b'?' => worktree.push(change(b'?', &record[2..], None, Side::Worktree)),
            _ => {}
        }
    }
    index.append(&mut worktree);
    Ok((info, index))
}

#[derive(Default)]
struct BranchInfo {
    oid: Option<String>,
    head: Option<String>,
    upstream: Option<String>,
    ahead: u32,
    behind: u32,
}
impl BranchInfo {
    fn read(&mut self, line: &str) {
        let Some((key, value)) = line.strip_prefix("# ").and_then(|l| l.split_once(' ')) else {
            return;
        };
        match key {
            "branch.oid" if value != "(initial)" => self.oid = Some(value.to_owned()),
            "branch.head" if value != "(detached)" => self.head = Some(value.to_owned()),
            "branch.upstream" => self.upstream = Some(value.to_owned()),
            "branch.ab" => {
                for part in value.split(' ') {
                    let count = |s: &str| s.parse().unwrap_or(0);
                    if let Some(n) = part.strip_prefix('+') {
                        self.ahead = count(n);
                    } else if let Some(n) = part.strip_prefix('-') {
                        self.behind = count(n);
                    }
                }
            }
            _ => {}
        }
    }
}

/// Line counts from `git diff --numstat -z`, keyed by the new path.
fn numstat(raw: &[u8]) -> Result<HashMap<String, Stat>> {
    let mut stats = HashMap::new();
    let mut records = raw.split(|&c| c == 0);
    while let Some(record) = records.next().filter(|r| !r.is_empty()) {
        let record = std::str::from_utf8(record)?;
        let mut fields = record.splitn(3, '\t');
        let (added, deleted, path) = (fields.next(), fields.next(), fields.next());
        let path = match path {
            // A rename lists its source and destination as the next two records.
            Some("") => {
                records.next();
                std::str::from_utf8(records.next().context("Missing rename target")?)?
            }
            Some(path) => path,
            None => continue,
        };
        // Binary files report "-" for both counts.
        if let (Some(Ok(added)), Some(Ok(deleted))) =
            (added.map(str::parse), deleted.map(str::parse))
        {
            stats.insert(path.to_owned(), Stat { added, deleted });
        }
    }
    Ok(stats)
}

/// Lines in an untracked file, as Git would count them; binary and large files have none.
fn untracked_stat(root: &Path, path: &str) -> Option<Stat> {
    const LIMIT: u64 = 1024 * 1024;
    let file = std::fs::File::open(root.join(path)).ok()?;
    if file.metadata().ok()?.len() > LIMIT {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(LIMIT).read_to_end(&mut bytes).ok()?;
    if bytes.contains(&0) {
        return None;
    }
    let breaks = bytes.iter().filter(|&&b| b == b'\n').count();
    let open_tail = bytes.last().is_some_and(|&b| b != b'\n');
    Some(Stat {
        added: (breaks + usize::from(open_tail)) as u32,
        deleted: 0,
    })
}

/// The branch this one is measured against: origin's default branch, else main/master,
/// resolved with a single `for-each-ref`.
fn find_base(root: &Path, branch: &str) -> Option<String> {
    const CANDIDATES: [&str; 5] = [
        "refs/remotes/origin/HEAD",
        "refs/remotes/origin/main",
        "refs/remotes/origin/master",
        "refs/heads/main",
        "refs/heads/master",
    ];
    let listing = run(
        root,
        &[&["for-each-ref", "--format=%(refname)%00%(symref)"][..], &CANDIDATES].concat(),
    )
    .ok()?;
    let listing = String::from_utf8(listing).ok()?;
    let refs: HashMap<&str, &str> = listing
        .lines()
        .filter_map(|line| line.split_once('\0'))
        .collect();
    let short = |name: &str| {
        name.strip_prefix("refs/remotes/")
            .or_else(|| name.strip_prefix("refs/heads/"))
            .unwrap_or(name)
            .to_owned()
    };
    let remote_head = refs
        .get(CANDIDATES[0])
        .filter(|target| !target.is_empty())
        .map(|target| short(target));
    remote_head
        .into_iter()
        .chain(
            CANDIDATES[1..]
                .iter()
                .filter(|name| refs.contains_key(*name))
                .map(|name| short(name)),
        )
        .find(|name| name != branch)
}

/// Changes committed on this branch since it forked from `base`.
fn committed_changes(root: &Path, fork: &str) -> Result<Vec<Change>> {
    range_changes(root, fork, "HEAD", Side::Branch(fork.to_owned()))
}

/// The files one commit changed, against its first parent.
pub fn commit_changes(root: &Path, commit: &Commit) -> Result<Vec<Change>> {
    let side = Side::Commit {
        parent: commit.parent.clone(),
        sha: commit.sha.clone(),
    };
    range_changes(root, &commit.parent, &commit.sha, side)
}

fn range_changes(root: &Path, from: &str, to: &str, side: Side) -> Result<Vec<Change>> {
    let range = [from, to];
    let names = run(root, &[&["diff", "-z", "--name-status", "--find-renames"][..], &range].concat())?;
    let stats = numstat(&run(root, &[&["diff", "-z", "--numstat", "--find-renames"][..], &range].concat())?)?;
    let mut records = names.split(|&c| c == 0);
    let mut changes = Vec::new();
    while let Some(status) = records.next().filter(|r| !r.is_empty()) {
        let code = status[0];
        let first = std::str::from_utf8(records.next().context("Missing path")?)?.to_owned();
        let (path, previous) = if matches!(code, b'R' | b'C') {
            let target = std::str::from_utf8(records.next().context("Missing rename target")?)?;
            (target.to_owned(), Some(first))
        } else {
            (first, None)
        };
        changes.push(Change {
            code: code as char,
            stat: stats.get(&path).copied(),
            path,
            previous,
            side: side.clone(),
        });
    }
    Ok(changes)
}

/// The latest commits from HEAD, with which ones no remote has yet.
fn history(root: &Path) -> Result<Vec<Commit>> {
    const LIMIT: &str = "300";
    let raw = run(
        root,
        &[
            "log",
            "-n",
            LIMIT,
            "--date=format:%d/%m/%Y %H:%M",
            "--format=%H%x00%P%x00%an%x00%ae%x00%ad%x00%D%x00%s%x1e",
            "HEAD",
            "--",
        ],
    )?;
    let has_remote = !text(root, &["remote"])?.trim().is_empty();
    let local: std::collections::HashSet<String> = if has_remote {
        text(root, &["rev-list", "-n", LIMIT, "HEAD", "--not", "--remotes"])?
            .lines()
            .map(str::to_owned)
            .collect()
    } else {
        Default::default()
    };
    let raw = String::from_utf8_lossy(&raw);
    Ok(raw
        .split('\x1e')
        .filter_map(|record| {
            let mut f = record.trim_start_matches(['\n', '\r']).split('\0');
            let sha = f.next().filter(|s| !s.is_empty())?.to_owned();
            let parent = f
                .next()?
                .split(' ')
                .next()
                .filter(|p| !p.is_empty())
                .unwrap_or(EMPTY_TREE)
                .to_owned();
            let (author, email, date) = (f.next()?.to_owned(), f.next()?.to_owned(), f.next()?.to_owned());
            let refs = f
                .next()?
                .split(", ")
                .filter(|r| !r.is_empty() && *r != "HEAD" && !r.ends_with("/HEAD"))
                .map(|r| r.strip_prefix("HEAD -> ").unwrap_or(r).to_owned())
                .collect();
            let subject = f.next().unwrap_or_default().trim_end().to_owned();
            Some(Commit {
                local: local.contains(&sha),
                sha,
                parent,
                author,
                email,
                date,
                refs,
                subject,
            })
        })
        .collect())
}

impl Snapshot {
    /// Read the repository holding `folder`. Branch changes are reused from `previous`
    /// while HEAD and the base have not moved.
    pub fn load(folder: &Path, previous: Option<&Snapshot>) -> Result<Self> {
        let root = match previous {
            Some(p) => p.root.clone(),
            None => PathBuf::from(text(folder, &["rev-parse", "--show-toplevel"])?),
        };
        let raw = run(
            &root,
            &["status", "--porcelain=v2", "--branch", "-z", "--untracked-files=all"],
        )?;
        let (info, mut files) = status_changes(&raw)?;
        let tracked = |side: Side| files.iter().any(|c| c.side == side && c.code != '?');
        let (has_staged, has_working) = (tracked(Side::Index), tracked(Side::Worktree));
        let staged = files.iter().any(Change::staged);
        let head = info.oid.clone();
        // Each Git process costs tens of milliseconds to start on Windows, so the reads
        // that only depend on the status run side by side.
        let (staged_stats, working_stats, index, branch, based, remote, untracked, history) =
            std::thread::scope(|s| {
                let root = &root;
                let staged_stats = s.spawn(move || match has_staged {
                    true => numstat(&run(root, &["diff", "--cached", "--numstat", "-z"])?),
                    false => Ok(HashMap::new()),
                });
                let working_stats = s.spawn(move || match has_working {
                    true => numstat(&run(root, &["diff", "--numstat", "-z"])?),
                    false => Ok(HashMap::new()),
                });
                let index = s.spawn(move || staged.then(|| index_signature(root)).transpose());
                let branch = s.spawn(|| match &info.head {
                    Some(name) => Ok(name.clone()),
                    None => text(root, &["rev-parse", "--short", "HEAD"]),
                });
                let based = s.spawn(|| -> Result<_> {
                    let current = info.head.as_deref().unwrap_or("");
                    let (Some(_), Some(name)) = (&head, find_base(root, current)) else {
                        return Ok((None, Vec::new()));
                    };
                    let Ok(fork) = text(root, &["merge-base", "HEAD", &name]) else {
                        return Ok((None, Vec::new()));
                    };
                    let reuse = previous.filter(|p| {
                        p.head == head && p.base.as_ref().is_some_and(|b| b.fork == fork)
                    });
                    let committed = match reuse {
                        Some(p) => p.committed.clone(),
                        None => committed_changes(root, &fork)?,
                    };
                    Ok((Some(Base { name, fork }), committed))
                });
                let remote = s.spawn(|| -> Result<_> {
                    if info.upstream.is_some() || info.head.is_none() {
                        return Ok(None);
                    }
                    let remotes = text(root, &["remote"])?;
                    let names: Vec<&str> = remotes.lines().collect();
                    Ok(names
                        .iter()
                        .find(|&&r| r == "origin")
                        .or(names.first())
                        .map(|r| r.to_string()))
                });
                // A repository without commits has no history.
                let history = s.spawn(|| match &head {
                    Some(_) => history(root),
                    None => Ok(Vec::new()),
                });
                let untracked: HashMap<String, Option<Stat>> = files
                    .iter()
                    .filter(|c| c.code == '?')
                    .map(|c| (c.path.clone(), untracked_stat(root, &c.path)))
                    .collect();
                (
                    staged_stats.join().expect("git reader panicked"),
                    working_stats.join().expect("git reader panicked"),
                    index.join().expect("git reader panicked"),
                    branch.join().expect("git reader panicked"),
                    based.join().expect("git reader panicked"),
                    remote.join().expect("git reader panicked"),
                    untracked,
                    history.join().expect("git reader panicked"),
                )
            });
        let (staged_stats, working_stats, branch) = (staged_stats?, working_stats?, branch?);
        let (base, committed) = based?;
        let (remote, index, history) = (remote?, index?, history?);
        let mut untracked = untracked;
        for change in &mut files {
            change.stat = match (&change.side, change.code) {
                (Side::Worktree, '?') => untracked.remove(&change.path).flatten(),
                (Side::Index, _) => staged_stats.get(&change.path).copied(),
                _ => working_stats.get(&change.path).copied(),
            };
        }
        Ok(Self {
            root,
            branch,
            upstream: info.upstream,
            ahead: info.ahead,
            behind: info.behind,
            remote,
            files,
            base,
            committed,
            history,
            index,
            head,
        })
    }
    /// What the user saw: the prepared changes (empty when nothing is staged) and HEAD.
    pub fn commit_guard(&self) -> Result<(Vec<u8>, Option<String>)> {
        ensure!(
            !self.files.iter().any(|c| c.code == 'U'),
            "Resolva os conflitos antes de commitar."
        );
        Ok((self.index.clone().unwrap_or_default(), self.head.clone()))
    }
    /// The status expected once `moved` changes switch sides, shown until Git confirms it.
    /// A change joining a path already listed on that side merges into the listed one.
    pub fn predict(&self, moved: impl Fn(&Change) -> bool) -> Snapshot {
        let (mut index, mut worktree): (Vec<Change>, Vec<Change>) = (Vec::new(), Vec::new());
        let mut arriving = Vec::new();
        for change in &self.files {
            if !moved(change) {
                match change.side {
                    Side::Index => index.push(change.clone()),
                    _ => worktree.push(change.clone()),
                }
                continue;
            }
            let mut change = change.clone();
            (change.side, change.code) = match (change.side, change.code) {
                (Side::Worktree, '?') => (Side::Index, 'A'),
                (Side::Worktree, code) => (Side::Index, code),
                (_, 'A') => (Side::Worktree, '?'),
                (_, code) => (Side::Worktree, code),
            };
            arriving.push(change);
        }
        for change in arriving {
            let side = if change.side == Side::Index { &mut index } else { &mut worktree };
            if !side.iter().any(|c| c.path == change.path) {
                side.push(change);
            }
        }
        index.sort_by(|a, b| a.path.cmp(&b.path));
        worktree.sort_by(|a, b| (a.code == '?', &a.path).cmp(&(b.code == '?', &b.path)));
        index.append(&mut worktree);
        Snapshot {
            root: self.root.clone(),
            branch: self.branch.clone(),
            upstream: self.upstream.clone(),
            ahead: self.ahead,
            behind: self.behind,
            remote: self.remote.clone(),
            files: index,
            base: self.base.clone(),
            committed: self.committed.clone(),
            history: self.history.clone(),
            index: self.index.clone(),
            head: self.head.clone(),
        }
    }
    /// Lines added and removed across the uncommitted changes.
    pub fn totals(&self) -> Stat {
        self.files
            .iter()
            .filter_map(|c| c.stat)
            .fold(Stat { added: 0, deleted: 0 }, |t, s| Stat {
                added: t.added + s.added,
                deleted: t.deleted + s.deleted,
            })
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
        match &change.side {
            Side::Index => {
                command.arg("--cached");
            }
            Side::Branch(fork) => {
                command.args([fork.as_str(), "HEAD"]);
            }
            Side::Commit { parent, sha } => {
                command.args([parent.as_str(), sha.as_str()]);
            }
            Side::Worktree => {}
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
    let mut args = match c.side {
        Side::Worktree => vec!["add", "-A", "--"],
        Side::Index => vec!["reset", "-q", "--"],
        Side::Branch(_) | Side::Commit { .. } => {
            bail!("Alterações já commitadas não podem ser preparadas.")
        }
    };
    args.extend(c.paths());
    run(dir, &args)?;
    Ok(())
}
/// Prepare every working-tree change, including new and deleted files.
pub fn stage_all(dir: &Path) -> Result<()> {
    run(dir, &["add", "-A"])?;
    Ok(())
}
/// Return every prepared change to the working tree, which keeps its content.
pub fn unstage_all(dir: &Path) -> Result<()> {
    run(dir, &["reset", "-q", "--", "."])?;
    Ok(())
}
/// Drop a working-tree change: tracked files return to their prepared or committed
/// content; new files go to the Recycle Bin, where they can still be recovered.
pub fn discard(dir: &Path, c: &Change) -> Result<()> {
    ensure!(c.side == Side::Worktree, "Só alterações não preparadas podem ser descartadas.");
    match c.code {
        '?' => crate::files::recycle(dir, &dir.join(&c.path))?,
        'U' => bail!("Resolva o conflito antes de descartar a alteração."),
        _ => {
            run(dir, &["checkout", "--", &c.path])?;
        }
    }
    Ok(())
}
/// Send the branch to its upstream, or publish it to `remote` and track it there.
pub fn push(dir: &Path, branch: &str, publish_to: Option<&str>) -> Result<()> {
    match publish_to {
        Some(remote) => run(dir, &["push", "--set-upstream", remote, branch])?,
        None => run(dir, &["push"])?,
    };
    Ok(())
}
/// Bring the upstream's commits in without creating a merge commit.
pub fn pull(dir: &Path) -> Result<()> {
    run(dir, &["pull", "--ff-only"])?;
    Ok(())
}
/// Update the remote-tracking branches, so ahead and behind counts are current.
pub fn fetch(dir: &Path) -> Result<()> {
    run(dir, &["fetch", "--prune"])?;
    Ok(())
}
/// Commit the prepared changes, or every change when nothing is prepared, provided the
/// index and HEAD still match what the user reviewed.
pub fn commit(dir: &Path, guard: (Vec<u8>, Option<String>), message: &str) -> Result<()> {
    ensure!(!message.trim().is_empty(), "Escreva uma mensagem para criar o commit.");
    ensure!(
        index_signature(dir)? == guard.0
            && text(dir, &["rev-parse", "--verify", "HEAD"]).ok() == guard.1,
        "O índice ou o HEAD mudou. Revise as alterações antes de commitar."
    );
    if guard.0.is_empty() {
        run(dir, &["add", "-A"])?;
    }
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
            side: Side::Worktree,
            previous: None,
            stat: None,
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
        change.side = Side::Index;
        let staged = patch(root, &change, None)?.unwrap();
        fs::write(root.join(path), "editada depois\n")?;
        assert!(patch(root, &change, Some(&staged.bytes))?.is_none());
        change.code = 'M';
        change.side = Side::Worktree;
        let working = patch(root, &change, None)?.unwrap();
        let lines: Vec<_> = working.files[0]
            .source_lines()
            .map(|(_, text)| &**text)
            .collect();
        assert_eq!(lines, ["preparada", "editada depois"]);
        Ok(())
    }

    #[test]
    fn snapshot_reads_sides_line_counts_and_branch_changes() -> Result<()> {
        let repo = tempdir()?;
        let root = repo.path();
        let git = |args: &[&str]| run(root, args).map(drop);
        git(&["init", "-b", "main"])?;
        git(&["config", "user.name", "Phoenix"])?;
        git(&["config", "user.email", "phoenix@example.invalid"])?;
        git(&["config", "commit.gpgsign", "false"])?;
        fs::write(root.join("base.txt"), "um\ndois\n")?;
        fs::write(root.join("old name.txt"), "a\nb\nc\n")?;
        git(&["add", "-A"])?;
        git(&["commit", "-qm", "base"])?;
        git(&["switch", "-qc", "feature"])?;
        fs::write(root.join("feature.rs"), "fn a() {}\nfn b() {}\n")?;
        git(&["add", "feature.rs"])?;
        git(&["commit", "-qm", "feature"])?;
        git(&["mv", "old name.txt", "new name.txt"])?;
        fs::write(root.join("base.txt"), "um\nDOIS\ntrês\n")?;
        fs::write(root.join("novo arquivo.md"), "x\ny")?;

        let snapshot = Snapshot::load(root, None)?;
        assert_eq!(snapshot.branch, "feature");
        let find = |path: &str, side: Side| {
            snapshot.files.iter().find(|c| c.path == path && c.side == side).cloned()
        };
        let renamed = find("new name.txt", Side::Index).expect("staged rename");
        assert_eq!((renamed.code, renamed.previous.as_deref()), ('R', Some("old name.txt")));
        let edited = find("base.txt", Side::Worktree).expect("working-tree edit");
        assert_eq!(edited.stat, Some(Stat { added: 2, deleted: 1 }));
        let new = find("novo arquivo.md", Side::Worktree).expect("untracked file");
        assert_eq!((new.code, new.stat), ('?', Some(Stat { added: 2, deleted: 0 })));
        assert_eq!(snapshot.totals(), Stat { added: 4, deleted: 1 });

        let base = snapshot.base.as_ref().expect("main is the base");
        assert_eq!(base.name, "main");
        let [committed] = snapshot.committed.as_slice() else {
            panic!("one file committed on the branch");
        };
        assert_eq!((committed.code, committed.path.as_str()), ('A', "feature.rs"));
        assert_eq!(committed.stat, Some(Stat { added: 2, deleted: 0 }));
        let patch = patch(root, committed, None)?.unwrap();
        assert_eq!(&**patch.files[0].path(), "feature.rs");

        // Unchanged HEAD and base reuse the branch comparison.
        let again = Snapshot::load(root, Some(&snapshot))?;
        assert_eq!(again.committed, snapshot.committed);
        Ok(())
    }

    #[test]
    fn history_marks_unpushed_commits_and_opens_each_commit_against_its_parent() -> Result<()> {
        let dir = tempdir()?;
        let (origin, root) = (dir.path().join("origin.git"), dir.path().join("work"));
        fs::create_dir_all(&root)?;
        let git = |args: &[&str]| run(&root, args).map(drop);
        run(dir.path(), &["init", "-q", "--bare", "-b", "main", origin.to_str().unwrap()])?;
        git(&["init", "-q", "-b", "main"])?;
        git(&["config", "user.name", "Phoenix"])?;
        git(&["config", "user.email", "phoenix@example.invalid"])?;
        git(&["config", "commit.gpgsign", "false"])?;
        git(&["remote", "add", "origin", origin.to_str().unwrap()])?;
        fs::write(root.join("a.txt"), "um\n")?;
        git(&["add", "-A"])?;
        git(&["commit", "-qm", "primeiro"])?;
        git(&["push", "-q", "-u", "origin", "main"])?;
        fs::write(root.join("a.txt"), "um\ndois\n")?;
        fs::write(root.join("b.txt"), "novo\n")?;
        git(&["add", "-A"])?;
        git(&["commit", "-qm", "segundo, com vírgula"])?;

        let snapshot = Snapshot::load(&root, None)?;
        let [second, first] = snapshot.history.as_slice() else {
            panic!("two commits, newest first");
        };
        assert_eq!(second.subject, "segundo, com vírgula");
        assert_eq!((second.author.as_str(), second.email.as_str()), ("Phoenix", "phoenix@example.invalid"));
        assert!(second.local && !first.local, "only the second commit is unpushed");
        assert_eq!(second.refs, ["main"]);
        assert_eq!(first.refs, ["origin/main"]);
        assert_eq!(second.parent, first.sha);
        assert_eq!(first.parent, EMPTY_TREE);

        let files = commit_changes(&root, second)?;
        let summary: Vec<_> = files.iter().map(|c| (c.code, c.path.as_str(), c.stat)).collect();
        assert_eq!(
            summary,
            [
                ('M', "a.txt", Some(Stat { added: 1, deleted: 0 })),
                ('A', "b.txt", Some(Stat { added: 1, deleted: 0 })),
            ]
        );
        let shown = patch(&root, &files[0], None)?.unwrap();
        assert_eq!(&**shown.files[0].path(), "a.txt");
        // The root commit compares against the empty tree.
        let [root_file] = commit_changes(&root, first)?.try_into().unwrap();
        assert_eq!((root_file.code, root_file.path.as_str()), ('A', "a.txt"));
        assert!(patch(&root, &root_file, None)?.is_some());
        Ok(())
    }

    #[test]
    fn commit_takes_only_staged_changes_or_everything_when_none_are_staged() -> Result<()> {
        let repo = tempdir()?;
        let root = repo.path();
        let git = |args: &[&str]| run(root, args).map(drop);
        git(&["init", "-b", "main"])?;
        git(&["config", "user.name", "Phoenix"])?;
        git(&["config", "user.email", "phoenix@example.invalid"])?;
        git(&["config", "commit.gpgsign", "false"])?;
        fs::write(root.join("a.txt"), "a\n")?;
        fs::write(root.join("b.txt"), "b\n")?;

        // Nothing staged: both new files are committed, as VS Code's smart commit does.
        let snapshot = Snapshot::load(root, None)?;
        commit(root, snapshot.commit_guard()?, "tudo")?;
        assert!(Snapshot::load(root, None)?.files.is_empty());
        assert_eq!(text(root, &["show", "--name-only", "--format=", "HEAD"])?, "a.txt\nb.txt");

        // Something staged: only it is committed; the other edit stays pending.
        fs::write(root.join("a.txt"), "A\n")?;
        fs::write(root.join("b.txt"), "B\n")?;
        git(&["add", "a.txt"])?;
        let snapshot = Snapshot::load(root, None)?;
        commit(root, snapshot.commit_guard()?, "só a")?;
        assert_eq!(text(root, &["show", "--name-only", "--format=", "HEAD"])?, "a.txt");
        let left = Snapshot::load(root, None)?;
        assert_eq!(
            left.files.iter().map(|c| (c.path.as_str(), c.staged())).collect::<Vec<_>>(),
            [("b.txt", false)]
        );

        // A change staged after the user looked is not committed behind their back.
        let stale = Snapshot::load(root, None)?;
        git(&["add", "b.txt"])?;
        assert!(commit(root, stale.commit_guard()?, "atrasado").is_err());
        Ok(())
    }

    #[test]
    fn prediction_moves_changes_like_git_would() -> Result<()> {
        let repo = tempdir()?;
        let root = repo.path();
        run(root, &["init"])?;
        fs::write(root.join("novo.txt"), "x\n")?;
        fs::write(root.join("outro.txt"), "y\n")?;
        let snapshot = Snapshot::load(root, None)?;
        let staged = snapshot.predict(|c| c.path == "novo.txt");
        let view = |s: &Snapshot| {
            s.files.iter().map(|c| (c.path.clone(), c.code, c.side.clone())).collect::<Vec<_>>()
        };
        assert_eq!(
            view(&staged),
            [
                ("novo.txt".into(), 'A', Side::Index),
                ("outro.txt".into(), '?', Side::Worktree)
            ]
        );
        run(root, &["add", "novo.txt"])?;
        assert_eq!(view(&Snapshot::load(root, None)?), view(&staged));
        let unstaged = staged.predict(Change::staged);
        assert_eq!(view(&unstaged), view(&snapshot));
        Ok(())
    }
}
