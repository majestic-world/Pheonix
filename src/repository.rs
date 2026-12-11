use crate::chat::process::{command_output, spawn_command};
use anyhow::{Context, Result, bail, ensure};
use gpui_kit::component::diff::DiffFile;
use std::{
    collections::{HashMap, HashSet},
    hash::{DefaultHasher, Hash, Hasher},
    fs::File,
    io::Read,
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{Arc, OnceLock},
};
#[cfg(test)]
use std::env;

mod discard;
pub mod branches;
mod merge;
pub use discard::CheckoutId;
use discard::DiskVersion;
pub(crate) use merge::{MergePush, merge_into};

fn git(dir: &Path) -> Command {
    let mut command = git_globbing(dir);
    command.arg("--literal-pathspecs");
    command
}

/// Git without `--literal-pathspecs`, for commands that pass their own pathspecs.
fn git_globbing(dir: &Path) -> Command {
    let mut command = Command::new("git");
    #[cfg(test)]
    isolate_test_git(&mut command, dir);
    // The selected project, not the process that launched Phoenix, owns this
    // checkout. Discovery and writes must resolve the same repository/index.
    for key in [
        "GIT_DIR", "GIT_COMMON_DIR", "GIT_WORK_TREE", "GIT_IMPLICIT_WORK_TREE",
        "GIT_INDEX_FILE", "GIT_OBJECT_DIRECTORY", "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        "GIT_NAMESPACE", "GIT_SHALLOW_FILE", "GIT_GRAFT_FILE", "GIT_CONFIG",
        "GIT_CONFIG_PARAMETERS", "GIT_CONFIG_COUNT", "GIT_PREFIX",
        "GIT_LITERAL_PATHSPECS", "GIT_GLOB_PATHSPECS", "GIT_NOGLOB_PATHSPECS", "GIT_ICASE_PATHSPECS",
    ] {
        command.env_remove(key);
    }
    command
        .args(["-c", "color.ui=false"])
        .current_dir(dir)
        .creation_flags(0x08000000)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_OPTIONAL_LOCKS", "0");
    command
}

/// Tests run concurrently. Isolate each Git child rather than changing the test
/// process's environment (a caller may have selected another worktree or index).
#[cfg(test)]
fn isolate_test_git(command: &mut Command, dir: &Path) {
    for (key, _) in env::vars_os() {
        if key.as_encoded_bytes().get(..4).is_some_and(|s| s.eq_ignore_ascii_case(b"GIT_")) {
            command.env_remove(key);
        }
    }
    command
        .env("GIT_CONFIG_GLOBAL", "NUL")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_ATTR_NOSYSTEM", "1")
        .env("GIT_CEILING_DIRECTORIES", env::temp_dir())
        .env("HOME", dir)
        .env("USERPROFILE", dir)
        .env("XDG_CONFIG_HOME", dir);
}

pub fn run(dir: &Path, args: &[&str]) -> Result<Vec<u8>> {
    output(git(dir), args)
}

fn output(mut command: Command, args: &[&str]) -> Result<Vec<u8>> {
    let out = command_output(command.args(args))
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

/// Serialize Phoenix checkout/topology changes across all linked worktrees and
/// processes. The OS releases the lock on exit. Never unlink this rendezvous file:
/// a waiter could still be holding a handle to it.
pub(crate) fn checkout_guard(dir: &Path) -> Result<File> {
    let common = text(dir, &["rev-parse", "--path-format=absolute", "--git-common-dir"])?;
    let file = File::options().read(true).write(true).create(true).truncate(false)
        .open(Path::new(&common).join("phoenix-checkout.lock"))
        .context("Não foi possível abrir a trava de checkout do repositório.")?;
    file.lock().context("Não foi possível reservar o checkout do repositório.")?;
    Ok(file)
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
    /// The disk entry (or previously certified staged blob) to expect on a queued add.
    source: Option<StageSource>,
    /// Only an actual worktree row with a known disk version may authorize discard.
    discard_index: Option<String>,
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
    fn disk(&self) -> Option<DiskVersion> {
        match self.source {
            Some(StageSource::Disk(disk)) => Some(disk),
            _ => None,
        }
    }
    pub fn can_discard(&self) -> bool {
        self.side == Side::Worktree && self.discard_index.is_some()
    }
}

/// The branch this one is compared against, e.g. `origin/main`.
#[derive(Clone)]
pub struct Base {
    pub name: String,
    /// The commit the base branch points to, so an unmoved base skips `merge-base`.
    tip: String,
}

/// What the Commits list depends on besides HEAD: the branches, local and remote, that
/// decorate it and decide which commits are unpushed.
#[derive(Clone, PartialEq)]
struct HistoryKey {
    head: Option<String>,
    refs: u64,
}

/// The version of the file whose contents were counted (the target for a link).
#[derive(Clone)]
struct Counted {
    version: DiskVersion,
    stat: Option<Stat>,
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
    /// Ignored files and directory roots, kept out of the list of actionable changes.
    pub(crate) ignored: Arc<HashSet<PathBuf>>,
    pub can_discard_all: bool,
    pub base: Option<Base>,
    pub committed: Vec<Change>,
    /// The latest commits reachable from HEAD, newest first; empty unless read.
    pub history: Arc<Vec<Commit>>,
    /// Whether `history` was read: it is skipped while the Commits pane is closed.
    pub history_loaded: bool,
    /// All commits reachable from HEAD that no remote-tracking branch has.
    pub unpushed: usize,
    /// Local branches, by name.
    pub branches: Vec<String>,
    pub merge_targets: Vec<String>,
    pub checkout_id: CheckoutId,
    /// Remote-tracking branches without a local branch of the same name, e.g. `origin/x`.
    pub remote_branches: Vec<String>,
    /// A stash exists to reapply.
    pub stashed: bool,
    index: IndexProof,
    head: Option<String>,
    detached: bool,
    history_key: HistoryKey,
    untracked: Arc<HashMap<String, Counted>>,
}

struct Status {
    info: BranchInfo,
    files: Vec<Change>,
    ignored: HashSet<PathBuf>,
    index: IndexEntries,
}

/// Both the staged rows and their commit signature come from the very same Git index
/// read. Worktree-only fields must not invalidate a partially staged file's signature.
fn status_changes(root: &Path, raw: &[u8], stamp: impl Fn(&str) -> Option<DiskVersion>) -> Result<Status> {
    let mut info = BranchInfo::default();
    let mut records = raw.split(|&c| c == 0);
    let mut index = Vec::new();
    let mut worktree = Vec::new();
    let mut ignored = HashSet::new();
    let mut signature = IndexEntries::new();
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
            source: None,
            discard_index: None,
        };
        let mut push = |fields: &[&str], path: &str, previous: Option<&str>| {
            let xy = fields[1].as_bytes();
            if xy[0] != b'.' {
                // Normalize renames to a deletion and an addition, so changing rename
                // detection doesn't make an untouched path appear to have a new blob.
                if xy[0] == b'R' && let Some(from) = previous {
                    signature.insert(from.to_owned(), String::new());
                }
                let version = if xy[0] == b'D' {
                    String::new()
                } else {
                    format!("{} {}", fields[4], fields[7])
                };
                signature.insert(path.to_owned(), version);
                index.push(change(xy[0], path, previous, Side::Index));
            }
            if xy[1] != b'.' {
                let mut row = change(xy[1], path, previous, Side::Worktree);
                if let Some(disk) = stamp(path)
                    .filter(|disk| matches!(disk, DiskVersion::Missing) == (xy[1] == b'D'))
                {
                    row.source = Some(StageSource::Disk(disk));
                    row.discard_index = Some(format!("{} {}", fields[4], fields[7]));
                }
                worktree.push(row);
            }
        };
        match record.as_bytes()[0] {
            b'#' => info.read(record),
            b'1' => {
                let fields: Vec<_> = record.splitn(9, ' ').collect();
                ensure!(fields.len() == 9, "Malformed git status");
                push(&fields, fields[8], None);
            }
            b'2' => {
                let fields: Vec<_> = record.splitn(10, ' ').collect();
                ensure!(fields.len() == 10, "Malformed git status");
                let previous = std::str::from_utf8(records.next().context("Missing rename source")?)?;
                push(&fields, fields[9], Some(previous));
            }
            b'u' => {
                let fields: Vec<_> = record.splitn(11, ' ').collect();
                ensure!(fields.len() == 11, "Malformed git status");
                let mut row = change(b'U', fields[10], None, Side::Worktree);
                row.source = stamp(fields[10]).map(StageSource::Disk);
                worktree.push(row);
            }
            b'?' => {
                let path = &record[2..];
                let mut row = change(b'?', path, None, Side::Worktree);
                if let Some(disk) = stamp(path).filter(|disk| !matches!(disk, DiskVersion::Missing)) {
                    row.source = Some(StageSource::Disk(disk));
                    row.discard_index = Some(String::new());
                }
                worktree.push(row);
            }
            b'!' => {
                ignored.insert(root.join(&record[2..]));
            }
            _ => {}
        }
    }
    index.append(&mut worktree);
    Ok(Status { info, files: index, ignored, index: signature })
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

/// Regular entries already carry the content version from the status read.
fn count_untracked(root: &Path, change: &Change, previous: Option<&Counted>) -> Option<Counted> {
    const LIMIT: u64 = 1024 * 1024;
    let (version, len) = change.disk()?.content(root, &change.path)?;
    if let Some(known) = previous.filter(|p| p.version == version) {
        return Some(known.clone());
    }
    let stat = (len <= LIMIT)
        .then(|| {
            let mut bytes = Vec::new();
            std::fs::File::open(root.join(&change.path))
                .ok()?
                .take(LIMIT)
                .read_to_end(&mut bytes)
                .ok()?;
            if bytes.contains(&0) {
                return None;
            }
            let breaks = bytes.iter().filter(|&&b| b == b'\n').count();
            let open_tail = bytes.last().is_some_and(|&b| b != b'\n');
            Some(Stat {
                added: (breaks + usize::from(open_tail)) as u32,
                deleted: 0,
            })
        })
        .flatten();
    Some(Counted { version, stat })
}

/// One ref from `for-each-ref`: its full name, the ref it points to (for `origin/HEAD`)
/// and its commit.
struct RefEntry {
    name: String,
    symref: String,
    oid: String,
}

/// Local and remote-tracking branches and the stash, read with a single `for-each-ref`.
fn read_refs(root: &Path) -> Result<Vec<RefEntry>> {
    let listing = text(
        root,
        &[
            "for-each-ref",
            "--format=%(refname)%00%(symref)%00%(objectname)",
            "refs/heads",
            "refs/remotes",
            "refs/stash",
        ],
    )?;
    Ok(listing
        .lines()
        .filter_map(|line| {
            let mut fields = line.split('\0');
            Some(RefEntry {
                name: fields.next()?.to_owned(),
                symref: fields.next()?.to_owned(),
                oid: fields.next()?.to_owned(),
            })
        })
        .collect())
}

/// Changes when a local or remote-tracking branch moves, appears or disappears.
fn refs_fingerprint(refs: &[RefEntry]) -> u64 {
    let mut hasher = DefaultHasher::new();
    for entry in refs.iter().filter(|r| r.name != "refs/stash") {
        entry.name.hash(&mut hasher);
        entry.oid.hash(&mut hasher);
    }
    hasher.finish()
}

fn short_ref(name: &str) -> &str {
    name.strip_prefix("refs/remotes/")
        .or_else(|| name.strip_prefix("refs/heads/"))
        .unwrap_or(name)
}

/// Refs that can name the repository's main branch, best first: origin's `HEAD` target,
/// other remotes' `HEAD` targets, then `main` and `master` on origin and locally. Takes
/// every ref as `(name, symref)`; returns only refs that exist.
pub(crate) fn main_branch_refs<'a>(refs: &[(&'a str, &'a str)]) -> Vec<&'a str> {
    const CANDIDATES: [&str; 4] = [
        "refs/remotes/origin/main",
        "refs/remotes/origin/master",
        "refs/heads/main",
        "refs/heads/master",
    ];
    let exists = |name: &str| refs.iter().any(|(n, _)| *n == name);
    let mut heads: Vec<(&str, &str)> = refs
        .iter()
        .filter(|(name, symref)| name.starts_with("refs/remotes/") && name.ends_with("/HEAD") && exists(symref))
        .copied()
        .collect();
    heads.sort_by_key(|(name, _)| *name != "refs/remotes/origin/HEAD");
    let mut found: Vec<&str> = heads.into_iter().map(|(_, symref)| symref).collect();
    for candidate in CANDIDATES {
        if let Some((name, _)) = refs.iter().find(|(n, _)| *n == candidate)
            && !found.contains(name)
        {
            found.push(name);
        }
    }
    found
}

/// The branch this one is measured against, with its commit: the repository's main
/// branch (see [`main_branch_refs`]), else the next candidate when this is it.
fn find_base(refs: &[RefEntry], branch: &str) -> Option<(String, String)> {
    let pairs: Vec<(&str, &str)> = refs.iter().map(|r| (r.name.as_str(), r.symref.as_str())).collect();
    main_branch_refs(&pairs)
        .into_iter()
        .filter_map(|name| refs.iter().find(|r| r.name == name))
        .map(|r| (short_ref(&r.name).to_owned(), r.oid.clone()))
        .find(|(name, _)| name != branch)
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
            source: None,
            discard_index: None,
        });
    }
    Ok(changes)
}

/// The most commits the Commits pane lists.
pub(crate) const HISTORY_LIMIT: usize = 300;

/// Only the visible history needs individual marks; a closed pane needs just a count.
fn read_history(root: &Path, head: &str, unpushed: usize, remote_refs: bool) -> Result<Vec<Commit>> {
    let limit = HISTORY_LIMIT.to_string();
    let local = if remote_refs && unpushed > 0 {
        text(root, &["rev-list", "-n", &limit, head, "--not", "--remotes"])?
    } else {
        String::new()
    };
    let local: HashSet<&str> = local.lines().collect();
    let raw = run(
        root,
        &[
            "log",
            "-n",
            &limit,
            "--date=format:%d/%m/%Y %H:%M",
            "--format=%H%x00%P%x00%an%x00%ae%x00%ad%x00%D%x00%s%x1e",
            head,
            "--",
        ],
    )?;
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
                local: !remote_refs || local.contains(sha.as_str()),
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
    /// Read the repository holding `folder`. What depends only on HEAD and the branches
    /// (the branch comparison, the Commits list) is reused from `previous` while those
    /// have not moved. `history` asks for the Commits list; without it only the unpushed
    /// count is read.
    pub fn load(folder: &Path, previous: Option<&Snapshot>, history: bool) -> Result<Self> {
        let discovery = text(folder, &["rev-parse", "--show-toplevel", "--absolute-git-dir"])?;
        let (root, admin) = discovery.split_once('\n').context("Git não identificou a worktree.")?;
        let root = PathBuf::from(root.trim_end_matches('\r'));
        let checkout_id = CheckoutId::read(Path::new(admin))?;
        let previous = previous.filter(|p| p.checkout_id == checkout_id);
        // Each Git process costs tens of milliseconds to start on Windows, so reads run
        // side by side: status, the refs and the remotes first, then what needs them.
        let (raw, refs, remotes) = std::thread::scope(|s| {
            let refs = s.spawn(|| read_refs(&root));
            let remotes = s.spawn(|| text(&root, &["remote"]));
            let raw = run(
                &root,
                &["status", "--porcelain=v2", "--branch", "-z", "--untracked-files=all", "--ignored=matching"],
            );
            (
                raw,
                refs.join().expect("git reader panicked"),
                remotes.join().expect("git reader panicked"),
            )
        });
        let Status { info, mut files, ignored, index } =
            status_changes(&root, &raw?, |path| DiskVersion::read(&root.join(path)).ok())?;
        let (refs, remotes) = (refs?, remotes?);
        let remotes: Vec<&str> = remotes.lines().collect();
        let tracked = |side: Side| files.iter().any(|c| c.side == side && c.code != '?');
        let (has_staged, has_working) = (tracked(Side::Index), tracked(Side::Worktree));
        let head = info.oid.clone();
        let history_key = HistoryKey {
            head: head.clone(),
            refs: refs_fingerprint(&refs),
        };
        let (staged_stats, working_stats, branch, based, log, untracked) =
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
                let branch = s.spawn(|| match &info.head {
                    Some(name) => Ok(name.clone()),
                    None => text(root, &["rev-parse", "--short", "HEAD"]),
                });
                let based = s.spawn(|| -> Result<_> {
                    let current = info.head.as_deref().unwrap_or("");
                    let (Some(_), Some((name, tip))) = (&head, find_base(&refs, current)) else {
                        return Ok((None, Vec::new()));
                    };
                    let kept = previous.filter(|p| p.head == head).and_then(|p| {
                        let base = p.base.as_ref().filter(|b| b.name == name && b.tip == tip)?;
                        Some((base.clone(), p.committed.clone()))
                    });
                    if let Some((base, committed)) = kept {
                        return Ok((Some(base), committed));
                    }
                    let Ok(fork) = text(root, &["merge-base", "HEAD", &tip]) else {
                        return Ok((None, Vec::new()));
                    };
                    let committed = committed_changes(root, &fork)?;
                    Ok((Some(Base { name, tip }), committed))
                });
                let log = s.spawn(|| -> Result<_> {
                    // A repository without commits has no history.
                    let Some(head) = head.as_deref() else {
                        return Ok((Arc::new(Vec::new()), 0, true));
                    };
                    let kept = previous
                        .filter(|p| p.history_key == history_key && (p.history_loaded || !history));
                    if let Some(p) = kept {
                        return Ok((p.history.clone(), p.unpushed, p.history_loaded));
                    }
                    let total = text(root, &["rev-list", "--count", head, "--not", "--remotes"])?.parse()?;
                    if !history {
                        return Ok((Arc::new(Vec::new()), total, false));
                    }
                    let remote_refs = refs.iter().any(|r| r.name.starts_with("refs/remotes/"));
                    Ok((Arc::new(read_history(root, head, total, remote_refs)?), total, true))
                });
                let untracked: HashMap<String, Counted> = files
                    .iter()
                    .filter(|c| c.code == '?')
                    .filter_map(|c| {
                        let known = previous.and_then(|p| p.untracked.get(&c.path));
                        Some((c.path.clone(), count_untracked(root, c, known)?))
                    })
                    .collect();
                (
                    staged_stats.join().expect("git reader panicked"),
                    working_stats.join().expect("git reader panicked"),
                    branch.join().expect("git reader panicked"),
                    based.join().expect("git reader panicked"),
                    log.join().expect("git reader panicked"),
                    untracked,
                )
            });
        let (staged_stats, working_stats, branch) = (staged_stats?, working_stats?, branch?);
        let (base, committed) = based?;
        let (history, unpushed, history_loaded) = log?;
        for change in &mut files {
            change.stat = match (&change.side, change.code) {
                (Side::Worktree, '?') => untracked.get(&change.path).and_then(|c| c.stat),
                (Side::Index, _) => staged_stats.get(&change.path).copied(),
                _ => working_stats.get(&change.path).copied(),
            };
        }
        let remote = (info.upstream.is_none() && info.head.is_some())
            .then(|| remotes.iter().find(|&&r| r == "origin").or(remotes.first()))
            .flatten()
            .map(|r| r.to_string());
        let branches: Vec<String> = refs
            .iter()
            .filter_map(|r| r.name.strip_prefix("refs/heads/"))
            .map(str::to_owned)
            .collect();
        let merge_targets = refs.iter().filter(|r| r.symref.is_empty())
            .filter_map(|r| r.name.strip_prefix("refs/heads/").map(str::to_owned)).collect();
        let remote_branches = refs
            .iter()
            .filter(|r| r.symref.is_empty())
            .filter_map(|r| r.name.strip_prefix("refs/remotes/"))
            .filter(|name| {
                name.split_once('/')
                    .is_some_and(|(_, local)| local != "HEAD" && !branches.iter().any(|b| b == local))
            })
            .map(str::to_owned)
            .collect();
        Ok(Self {
            root,
            branch,
            upstream: info.upstream,
            ahead: info.ahead,
            behind: info.behind,
            remote,
            can_discard_all: can_discard_all(&files),
            files,
            ignored: Arc::new(ignored),
            base,
            committed,
            history,
            history_loaded,
            unpushed,
            branches,
            merge_targets,
            checkout_id,
            remote_branches,
            stashed: refs.iter().any(|r| r.name == "refs/stash"),
            index: IndexProof::Read(Arc::new(index)),
            head,
            detached: info.head.is_none(),
            history_key,
            untracked: Arc::new(untracked),
        })
    }
    /// The local branch checked out in this worktree; detached HEAD has no branch.
    pub fn current_branch(&self) -> Option<&str> {
        (!self.detached).then_some(self.branch.as_str())
    }
    /// The repository has at least one commit.
    pub fn has_commits(&self) -> bool {
        self.head.is_some()
    }
    /// Both a real snapshot and a confirmed projection bind the exact staged blobs.
    pub fn commit_guard(&self) -> Result<CommitGuard> {
        ensure!(
            !self.files.iter().any(|c| !c.staged() && c.code == 'U'),
            "Resolva os conflitos antes de commitar."
        );
        Ok(CommitGuard {
            head: self.head.clone(),
            branch: self.current_branch().map(str::to_owned),
            index: self.index.clone(),
            smart_commit: !self.files.iter().any(Change::staged),
            allow_published: false,
        })
    }
    /// The status expected once `moved` changes switch sides, shown until Git confirms it.
    /// A change joining a path already listed on that side merges into the listed one.
    pub fn predict(&self, moved: impl Fn(&Change) -> bool) -> (Snapshot, Preparation) {
        let (mut index, mut worktree) = (Vec::new(), Vec::new());
        let mut staying = HashSet::new();
        let mut touched = HashMap::new();
        for change in &self.files {
            if !moved(change) {
                staying.insert((change.staged(), change.path.as_str()));
            } else {
                let intent = if change.staged() {
                    Move::Unstage
                } else {
                    Move::Stage { source: change.source.clone(), conflict: change.code == 'U' }
                };
                touched.insert(change.path.clone(), intent);
                if change.code == 'R' && let Some(from) = &change.previous {
                    touched.insert(from.clone(), if change.staged() {
                        Move::Unstage
                    } else {
                        Move::Stage { source: Some(StageSource::Disk(DiskVersion::Missing)), conflict: false }
                    });
                }
            }
        }
        for change in &self.files {
            if staying.contains(&(change.staged(), change.path.as_str())) {
                let mut change = change.clone();
                if change.staged() {
                    if let Some(Move::Stage { source, .. }) = touched.get(&change.path) {
                        change.source = source.clone();
                    }
                    index.push(change);
                } else {
                    if touched.contains_key(&change.path) {
                        change.discard_index = None;
                    }
                    worktree.push(change);
                }
                continue;
            }
            // Git lists each path once per side; only an existing opposite row can collide.
            if staying.contains(&(!change.staged(), change.path.as_str())) {
                continue;
            }
            let mut change = change.clone();
            if change.staged() && change.source.is_none() {
                // Reset leaves the worktree alone. On a subsequent add, require the
                // exact old blob, even if its receipt is still waiting in the queue.
                change.source = Some(StageSource::Index(self.index.clone()));
            }
            (change.side, change.code) = match (change.side, change.code) {
                (Side::Worktree, '?') => (Side::Index, 'A'),
                (Side::Worktree, code) => (Side::Index, code),
                (_, 'A') => (Side::Worktree, '?'),
                (_, code) => (Side::Worktree, code),
            };
            change.discard_index = None;
            if change.staged() { index.push(change) } else { worktree.push(change) }
        }
        index.sort_by(|a, b| a.path.cmp(&b.path));
        worktree.sort_by(|a, b| (a.code == '?', &a.path).cmp(&(b.code == '?', &b.path)));
        index.append(&mut worktree);
        let receipt = Arc::new(OnceLock::new());
        let preparation = Preparation { previous: self.index.clone(), touched, receipt: receipt.clone() };
        let snapshot = Snapshot {
            root: self.root.clone(),
            branch: self.branch.clone(),
            upstream: self.upstream.clone(),
            ahead: self.ahead,
            behind: self.behind,
            remote: self.remote.clone(),
            can_discard_all: can_discard_all(&index),
            files: index,
            ignored: self.ignored.clone(),
            base: self.base.clone(),
            committed: self.committed.clone(),
            history: self.history.clone(),
            history_loaded: self.history_loaded,
            unpushed: self.unpushed,
            branches: self.branches.clone(),
            merge_targets: self.merge_targets.clone(),
            checkout_id: self.checkout_id,
            remote_branches: self.remote_branches.clone(),
            stashed: self.stashed,
            index: IndexProof::Preparing(receipt),
            head: self.head.clone(),
            detached: self.detached,
            history_key: self.history_key.clone(),
            untracked: self.untracked.clone(),
        };
        (snapshot, preparation)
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
fn can_discard_all(files: &[Change]) -> bool {
    let working = &files[files.partition_point(Change::staged)..];
    !working.is_empty() && working.iter().all(Change::can_discard)
}

/// A deletion has no blob; every other entry contains Git's index mode and full OID.
type IndexEntries = HashMap<String, String>;

#[derive(Clone, Debug)]
enum IndexProof {
    Read(Arc<IndexEntries>),
    Preparing(Arc<OnceLock<IndexEntries>>),
}

impl IndexProof {
    fn entries(&self) -> Option<&IndexEntries> {
        match self {
            Self::Read(entries) => Some(entries),
            Self::Preparing(receipt) => receipt.get(),
        }
    }
}

#[derive(Clone, Debug)]
enum StageSource {
    Disk(DiskVersion),
    Index(IndexProof),
}

enum Move {
    Stage { source: Option<StageSource>, conflict: bool },
    Unstage,
}

pub struct Preparation {
    previous: IndexProof,
    touched: HashMap<String, Move>,
    receipt: Arc<OnceLock<IndexEntries>>,
}

impl Preparation {
    /// Seal only the index actually produced by the queued move. A concurrent edit
    /// doesn't undo a successful add/reset, but it requires review before committing.
    pub fn record(self, dir: &Path) -> Result<()> {
        let Some(previous) = self.previous.entries() else { return Ok(()) };
        let disk_matches = || self.touched.iter().all(|(path, movement)| match movement {
            Move::Unstage => true,
            Move::Stage { source: Some(StageSource::Disk(expected)), .. } => {
                DiskVersion::read(&dir.join(path)).ok() == Some(*expected)
            }
            Move::Stage { source: Some(StageSource::Index(_)), .. } => true,
            Move::Stage { source: None, .. } => false,
        });
        if !disk_matches() {
            return Ok(());
        }
        let Status { index, files, .. } = read_index(dir)?;
        // Compare in both directions: an independent staged path may be added,
        // removed, or replaced in-place without changing the visible filenames.
        let preserved = previous.iter().all(|(p, v)| self.touched.contains_key(p) || index.get(p) == Some(v))
            && index.keys().all(|p| self.touched.contains_key(p) || previous.contains_key(p));
        if !preserved {
            return Ok(());
        }
        // Git itself compares index to worktree, including filters, line endings and
        // file modes. The two disk identity checks bind that comparison to the file
        // the user selected. Every requested path must really have moved.
        if files.iter().any(|c| c.side == Side::Worktree
            && matches!(self.touched.get(&c.path), Some(Move::Stage { .. }))) {
            return Ok(());
        }
        let mut clean_resolutions = Vec::new();
        for (path, movement) in &self.touched {
            let actual = index.get(path);
            let matches = match movement {
                Move::Unstage => actual.is_none(),
                Move::Stage { source: Some(StageSource::Index(proof)), .. } => proof.entries()
                    .and_then(|entries| entries.get(path)).is_some_and(|old| actual == Some(old)),
                Move::Stage { source: Some(StageSource::Disk(disk)), conflict } => match actual {
                    Some(blob) => blob.is_empty() == (*disk == DiskVersion::Missing),
                    // Choosing our side can resolve a conflict with no diff against HEAD.
                    // A file on disk must still be tracked, not an omitted untracked file.
                    None if *conflict => {
                        if *disk != DiskVersion::Missing {
                            clean_resolutions.push(path.as_str());
                        }
                        true
                    }
                    None => false,
                },
                Move::Stage { source: None, .. } => false,
            };
            if !matches {
                return Ok(());
            }
        }
        for batch in clean_resolutions.chunks(100) {
            let entries = run(dir, &[&["ls-files", "-z", "--"][..], batch].concat())?;
            if entries.iter().filter(|&&b| b == 0).count() != batch.len() {
                return Ok(());
            }
        }
        if disk_matches() {
            let _ = self.receipt.set(index);
        }
        Ok(())
    }
}

fn read_index(dir: &Path) -> Result<Status> {
    status_changes(
        dir,
        &run(dir, &["status", "--porcelain=v2", "--branch", "-z", "--untracked-files=no"])?,
        |_| None,
    )
}

pub struct CommitGuard {
    head: Option<String>,
    branch: Option<String>,
    index: IndexProof,
    smart_commit: bool,
    allow_published: bool,
}

pub enum CommitResult {
    Created,
    /// No mutation took place. Only this exact HEAD and index may be confirmed.
    ConfirmPublished { sha: String, guard: CommitGuard },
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
    let mut child = spawn_command(command.stdout(Stdio::piped()).stderr(Stdio::null()))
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
    if c.code == 'R' {
        args.extend(c.previous.as_deref());
    }
    args.push(&c.path);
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
    discard_all(dir, std::slice::from_ref(c))
}
/// Drop the working-tree changes the user saw, as `discard` does for one.
pub fn discard_all(dir: &Path, changes: &[Change]) -> Result<()> {
    ensure!(
        changes.iter().all(|c| c.side == Side::Worktree),
        "Só alterações não preparadas podem ser descartadas."
    );
    if changes.is_empty() {
        return Ok(());
    }
    ensure!(
        !changes.iter().any(|c| c.code == 'U'),
        "Resolva o conflito antes de descartar a alteração."
    );
    let expected: HashMap<_, _> = changes.iter().map(|c| (c.path.as_str(), c)).collect();
    let Status { files, .. } = status_changes(
        dir,
        &run(dir, &["status", "--porcelain=v2", "-z", "--untracked-files=all"])?,
        |p| expected.contains_key(p).then(|| DiskVersion::read(&dir.join(p)).ok()).flatten(),
    )?;
    let matched = files.iter().filter(|c| c.side == Side::Worktree).filter(|c| {
        expected.get(c.path.as_str()).is_some_and(|old| {
            *old == *c && c.can_discard() && old.discard_index == c.discard_index && old.disk() == c.disk()
        })
    }).count();
    ensure!(matched == changes.len(),
        "As alterações mudaram. Revise os arquivos antes de descartá-los.");
    let tracked: Vec<&str> = changes
        .iter()
        .filter(|c| c.code != '?')
        .map(|c| c.path.as_str())
        .collect();
    // Batches keep each command line well under Windows' 32K-character limit.
    for batch in tracked.chunks(100) {
        run(dir, &[&["checkout", "--"][..], batch].concat())?;
    }
    let new: Vec<PathBuf> = changes
        .iter()
        .filter(|c| c.code == '?')
        .map(|c| dir.join(&c.path))
        .collect();
    crate::files::recycle_all(dir, &new)?;
    Ok(())
}

/// Transport credentials can be supplied through Git's environment config.
/// Keep that config for remote commands, but never inherit a foreign GIT_DIR.
fn transport(dir: &Path, args: &[&str]) -> Result<Vec<u8>> {
    #[allow(unused_mut)]
    let mut cmd = git(dir);
    #[cfg(not(test))]
    for name in ["GIT_CONFIG_COUNT", "GIT_CONFIG_PARAMETERS"] {
        if let Some(value) = std::env::var_os(name) { cmd.env(name, value); }
    }
    output(cmd, args)
}
/// Send the branch to its upstream, or publish it to `remote` and track it there.
pub fn push(dir: &Path, branch: &str, publish_to: Option<&str>) -> Result<()> {
    match publish_to {
        Some(remote) => transport(dir, &["push", "--set-upstream", remote, branch])?,
        None => transport(dir, &["push"])?,
    };
    Ok(())
}
/// Bring the upstream's commits in without creating a merge commit.
pub fn pull(dir: &Path) -> Result<()> {
    transport(dir, &["pull", "--ff-only"])?;
    Ok(())
}
/// Update the remote-tracking branches, so ahead and behind counts are current.
pub fn fetch(dir: &Path) -> Result<()> {
    transport(dir, &["fetch", "--prune"])?;
    Ok(())
}
/// Commit the prepared changes, or every change when nothing is prepared, provided the
/// index and HEAD still match what the user reviewed. `amend` folds them into the last
/// commit instead; an empty message then keeps that commit's message.
pub fn commit(dir: &Path, guard: CommitGuard, message: &str, amend: bool) -> Result<CommitResult> {
    let message = message.trim();
    ensure!(amend || !message.is_empty(), "Escreva uma mensagem para criar o commit.");
    let Status { info, files, index, .. } = read_index(dir)?;
    let expected = guard.index.entries().context(
        "Não foi possível confirmar o conteúdo preparado. Revise as alterações antes de commitar."
    )?;
    ensure!(expected == &index && info.oid == guard.head && info.head == guard.branch && !files.iter().any(|c| c.code == 'U'),
        "O índice ou o HEAD mudou. Revise as alterações antes de commitar.");
    if amend && !guard.allow_published {
        let sha = info.oid.context("Não há commit para emendar.")?;
        if text(dir, &["rev-list", "-1", &sha, "--not", "--remotes"])?.is_empty() {
            return Ok(CommitResult::ConfirmPublished {
                guard: CommitGuard {
                    head: Some(sha.clone()),
                    branch: info.head,
                    index: IndexProof::Read(Arc::new(index)),
                    smart_commit: guard.smart_commit,
                    allow_published: true,
                },
                sha,
            });
        }
    }
    if index.is_empty() && guard.smart_commit {
        run(dir, &["add", "-A"])?;
    }
    let mut args = vec!["commit"];
    if amend {
        args.push("--amend");
    }
    if message.is_empty() {
        args.push("--no-edit");
    } else {
        args.extend(["-m", message]);
    }
    run(dir, &args)?;
    Ok(CommitResult::Created)
}
/// Check out a local branch, or create a local branch tracking a remote one (`origin/x`).
pub fn switch_branch(dir: &Path, name: &str, remote: bool) -> Result<()> {
    let _guard = checkout_guard(dir)?;
    if remote {
        run(dir, &["switch", "--track", name])?;
    } else {
        run(dir, &["switch", name])?;
    }
    Ok(())
}
/// Create a branch at HEAD and check it out; the working tree comes along.
pub fn create_branch(dir: &Path, name: &str) -> Result<()> {
    let _guard = checkout_guard(dir)?;
    run(dir, &["switch", "-c", name])?;
    Ok(())
}
/// Put every uncommitted change, new files included, away on the stash.
pub fn stash(dir: &Path) -> Result<()> {
    // The stash saves new files through a pathspec of its own, which literal pathspecs
    // would break: they would stay behind.
    output(git_globbing(dir), &["stash", "push", "--include-untracked"])?;
    Ok(())
}
/// Reapply the latest stash and drop it; on a conflict Git keeps it for another try.
pub fn unstash(dir: &Path) -> Result<()> {
    run(dir, &["stash", "pop"])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::component::diff::DiffFileStatus;
    use std::{fs, io::Write};
    use tempfile::tempdir;

    #[test]
    fn git_children_ignore_the_callers_repository_index_and_configuration() -> Result<()> {
        const CHILD: &str = "PHOENIX_TEST_GIT_ENVIRONMENT_CHILD";
        let fixture = tempdir()?;
        let root = fixture.path();
        if env::var_os(CHILD).is_some() {
            // Construct an empty repository without invoking Git. Even a broken
            // sanitizer can only run read-only commands in this regression.
            let git_dir = root.join(".git");
            fs::create_dir_all(git_dir.join("refs"))?;
            fs::create_dir(git_dir.join("objects"))?;
            fs::write(git_dir.join("HEAD"), "ref: refs/heads/fixture\n")?;
            let actual = text(root, &["rev-parse", "--absolute-git-dir"])?;
            assert!(same_file::is_same_file(actual, git_dir)?);
            let index = text(root, &["rev-parse", "--git-path", "index"])?;
            assert_eq!(root.join(index), root.join(".git/index"));
            let config = text(root, &["config", "--list"])?;
            assert!(!config.lines().any(|line| line.starts_with("phoenix.foreign")));
            return Ok(());
        }

        let config = root.join("foreign.gitconfig");
        fs::write(&config, "[phoenix]\n\tforeignGlobal = yes\n")?;
        let child = command_output(Command::new(env::current_exe()?)
            .args(["--exact", "repository::tests::git_children_ignore_the_callers_repository_index_and_configuration"])
            .env(CHILD, "1")
            .env("gIt_DiR", root.join("foreign.git"))
            .env("Git_Index_File", root.join("foreign.index"))
            .env("GIT_CONFIG_GLOBAL", config)
            .env("GIT_CONFIG_COUNT", "1")
            .env("GIT_CONFIG_KEY_0", "phoenix.foreignCommand")
            .env("GIT_CONFIG_VALUE_0", "yes"))?;
        assert!(child.status.success(), "{}{}", String::from_utf8_lossy(&child.stdout), String::from_utf8_lossy(&child.stderr));
        assert!(String::from_utf8_lossy(&child.stdout).contains("1 passed"));
        Ok(())
    }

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
            source: None,
            discard_index: None,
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

        let snapshot = Snapshot::load(root, None, false)?;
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
        let again = Snapshot::load(root, Some(&snapshot), false)?;
        assert_eq!(again.committed, snapshot.committed);
        Ok(())
    }

    #[test]
    fn snapshot_reports_ignore_matches_separately_and_refreshes_them() -> Result<()> {
        let repo = tempdir()?;
        let root = repo.path();
        init(root)?;
        fs::create_dir(root.join("target"))?;
        fs::create_dir_all(root.join("dist/subdir"))?;
        fs::create_dir_all(root.join("src/target"))?;
        for path in ["dist/subdir/output", "src/target/input", "rascunho.tmp", "manter.tmp", "rastreado.tmp"] {
            fs::write(root.join(path), "content")?;
        }
        run(root, &["add", "rastreado.tmp"])?;
        let rules = root.join(".gitignore");
        fs::write(&rules, "/target/\n/dist/\n*.tmp\n!manter.tmp\n")?;

        let snapshot = Snapshot::load(root, None, false)?;
        assert_eq!(
            *snapshot.ignored,
            ["target", "dist", "rascunho.tmp"].map(|path| root.join(path)).into_iter().collect(),
        );
        for (path, code) in [("manter.tmp", '?'), ("src/target/input", '?'), ("rastreado.tmp", 'A')] {
            assert!(snapshot.files.iter().any(|change| change.path == path && change.code == code));
        }
        assert!(!snapshot.files.iter().any(|change| change.path == "rascunho.tmp" || change.path.starts_with("dist/")));

        fs::write(&rules, "/target/\n/dist/\n")?;
        let refreshed = Snapshot::load(root, Some(&snapshot), false)?;
        assert!(!refreshed.ignored.contains(&root.join("rascunho.tmp")));
        assert!(refreshed.files.iter().any(|change| change.path == "rascunho.tmp" && change.code == '?'));
        Ok(())
    }

    #[test]
    fn replacing_an_untracked_file_with_the_same_size_and_mtime_recounts_it() -> Result<()> {
        let dir = tempdir()?;
        let root = dir.path().join("repo");
        fs::create_dir(&root)?;
        init(&root)?;
        let path = root.join("untracked");
        fs::write(&path, b"a\nb\n")?;
        let modified = fs::metadata(&path)?.modified()?;
        let first = Snapshot::load(&root, None, false)?;
        assert_eq!(first.totals().added, 2);

        fs::rename(&path, dir.path().join("old"))?;
        fs::write(&path, b"abcd")?;
        fs::File::options().write(true).open(&path)?.set_modified(modified)?;
        let next = Snapshot::load(&root, Some(&first), false)?;
        assert_eq!(next.totals().added, 1);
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

        // A closed Commits pane reads only how many commits are unpushed.
        let closed = Snapshot::load(&root, None, false)?;
        assert!(!closed.history_loaded && closed.history.is_empty());
        assert_eq!(closed.unpushed, 1);
        // Opening it reads the list, even though nothing moved since.
        let snapshot = Snapshot::load(&root, Some(&closed), true)?;
        assert!(snapshot.history_loaded);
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

        // Pushing moves origin/main, so the kept list is read again.
        let amend_before_push = snapshot.commit_guard()?;
        git(&["push", "-q"])?;
        let pushed = Snapshot::load(&root, Some(&snapshot), true)?;
        assert_eq!(pushed.unpushed, 0);
        assert!(pushed.history.iter().all(|c| !c.local));
        let CommitResult::ConfirmPublished { sha, guard } = commit(&root, amend_before_push, "amend", true)? else {
            panic!("a queued amend must notice the push");
        };
        assert_eq!(sha, second.sha);
        assert_eq!(text(&root, &["log", "-1", "--format=%s"])?, second.subject);
        git(&["commit", "--allow-empty", "-qm", "novo HEAD"])?;
        assert!(commit(&root, guard, "amend", true).is_err());
        assert_eq!(text(&root, &["log", "-1", "--format=%s"])?, "novo HEAD");
        Ok(())
    }

    #[test]
    fn branches_stash_discard_and_amend_change_the_repository() -> Result<()> {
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

        // A branch only on the remote is offered; switching to it tracks it locally.
        git(&["push", "-q", "origin", "main:remota"])?;
        git(&["fetch", "-q"])?;
        let snapshot = Snapshot::load(&root, None, false)?;
        assert_eq!(snapshot.branches, ["main"]);
        assert_eq!(snapshot.remote_branches, ["origin/remota"]);
        switch_branch(&root, "origin/remota", true)?;
        let tracked = Snapshot::load(&root, None, false)?;
        assert_eq!(tracked.branch, "remota");
        assert_eq!(tracked.upstream.as_deref(), Some("origin/remota"));
        assert!(tracked.remote_branches.is_empty());
        create_branch(&root, "nova")?;
        assert_eq!(Snapshot::load(&root, None, false)?.branch, "nova");

        // Stashing puts edits and new files away until they are reapplied.
        fs::write(root.join("a.txt"), "editado\n")?;
        fs::write(root.join("novo.txt"), "x\n")?;
        stash(&root)?;
        let clean = Snapshot::load(&root, None, false)?;
        assert!(clean.files.is_empty() && clean.stashed);
        unstash(&root)?;
        let back = Snapshot::load(&root, None, false)?;
        assert_eq!(back.files.len(), 2);
        assert!(!back.stashed);

        // Discarding the edits restores the committed content. (New files would go to
        // the real Recycle Bin, so the test leaves them out.)
        let edits: Vec<Change> = back.files.iter().filter(|c| c.code != '?').cloned().collect();
        discard_all(&root, &edits)?;
        // core.autocrlf may check the file out with CRLF.
        assert_eq!(fs::read_to_string(root.join("a.txt"))?.replace("\r\n", "\n"), "um\n");
        fs::remove_file(root.join("novo.txt"))?;

        // Amending folds a change into the pushed last commit and keeps its message.
        fs::write(root.join("a.txt"), "corrigido\n")?;
        let before = Snapshot::load(&root, None, false)?;
        let CommitResult::ConfirmPublished { guard, .. } = commit(&root, before.commit_guard()?, "", true)? else {
            panic!("published HEAD requires consent");
        };
        assert!(matches!(commit(&root, guard, "", true)?, CommitResult::Created));
        assert_eq!(text(&root, &["log", "-1", "--format=%s"])?, "primeiro");
        assert_eq!(text(&root, &["show", "HEAD:a.txt"])?, "corrigido");
        assert_eq!(text(&root, &["rev-list", "--count", "HEAD"])?, "1");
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
        let snapshot = Snapshot::load(root, None, false)?;
        commit(root, snapshot.commit_guard()?, "tudo", false)?;
        assert!(Snapshot::load(root, None, false)?.files.is_empty());
        assert_eq!(text(root, &["show", "--name-only", "--format=", "HEAD"])?, "a.txt\nb.txt");

        // Something staged: only it is committed; the other edit stays pending.
        fs::write(root.join("a.txt"), "A\n")?;
        fs::write(root.join("b.txt"), "B\n")?;
        git(&["add", "a.txt"])?;
        let snapshot = Snapshot::load(root, None, false)?;
        commit(root, snapshot.commit_guard()?, "só a", false)?;
        assert_eq!(text(root, &["show", "--name-only", "--format=", "HEAD"])?, "a.txt");
        let left = Snapshot::load(root, None, false)?;
        assert_eq!(
            left.files.iter().map(|c| (c.path.as_str(), c.staged())).collect::<Vec<_>>(),
            [("b.txt", false)]
        );

        // A change staged after the user looked is not committed behind their back.
        let stale = Snapshot::load(root, None, false)?;
        git(&["add", "b.txt"])?;
        assert!(commit(root, stale.commit_guard()?, "atrasado", false).is_err());

        // The same visible path with a different staged blob is not the reviewed index.
        let staged = Snapshot::load(root, None, false)?;
        fs::write(root.join("b.txt"), "diferente\n")?;
        git(&["add", "b.txt"])?;
        assert!(commit(root, staged.commit_guard()?, "outra versão", false).is_err());
        assert_eq!(text(root, &["show", "HEAD:b.txt"])?, "b");
        Ok(())
    }

    #[test]
    fn failed_preparation_never_turns_a_selected_commit_into_a_smart_commit() -> Result<()> {
        let dir = tempdir()?;
        let root = dir.path();
        init(root)?;
        fs::write(root.join("wanted"), "selected")?;
        fs::write(root.join("other"), "not selected")?;
        let snapshot = Snapshot::load(root, None, false)?;
        let selected = snapshot.files.iter().find(|c| c.path == "wanted").unwrap();
        let (projected, _) = snapshot.predict(|c| c == selected);
        fs::remove_file(root.join("wanted"))?;
        assert!(stage(root, selected).is_err());
        assert!(commit(root, projected.commit_guard()?, "selecionado", false).is_err());
        assert_eq!(text(root, &["ls-files"])?, "");
        assert!(text(root, &["rev-parse", "--verify", "HEAD"]).is_err());
        Ok(())
    }

    fn queue_repository() -> Result<tempfile::TempDir> {
        let repo = tempdir()?;
        init(repo.path())?;
        run(repo.path(), &["config", "user.name", "Test"])?;
        run(repo.path(), &["config", "user.email", "test@example.invalid"])?;
        run(repo.path(), &["config", "commit.gpgsign", "false"])?;
        Ok(repo)
    }

    #[test]
    fn restaging_without_refresh_commits_only_the_previously_reviewed_blob() -> Result<()> {
        let repo = queue_repository()?;
        let root = repo.path();
        fs::write(root.join("wanted"), "reviewed")?;
        fs::write(root.join("other"), "not selected")?;
        run(root, &["add", "wanted"])?;
        let snapshot = Snapshot::load(root, None, false)?;
        let staged = snapshot.files.iter().find(|c| c.staged()).unwrap();
        let (unstaged, reset) = snapshot.predict(|c| c == staged);
        let worktree = unstaged.files.iter().find(|c| c.path == "wanted").unwrap();
        assert!(!worktree.can_discard());
        let (stale, stale_add) = unstaged.predict(|c| c == worktree);
        let (good, good_add) = unstaged.predict(|c| c == worktree);
        let (stale_commit, good_commit) = (stale.commit_guard()?, good.commit_guard()?);

        stage(root, staged)?;
        reset.record(root)?;
        fs::write(root.join("wanted"), "not reviewed")?;
        stage(root, worktree)?;
        stale_add.record(root)?;
        assert!(commit(root, stale_commit, "wrong bytes", false).is_err());
        assert!(text(root, &["rev-parse", "--verify", "HEAD"]).is_err());

        fs::write(root.join("wanted"), "reviewed")?;
        stage(root, worktree)?;
        good_add.record(root)?;
        assert!(matches!(commit(root, good_commit, "selected", false)?, CommitResult::Created));
        assert_eq!(text(root, &["show", "HEAD:wanted"])?, "reviewed");
        assert_eq!(text(root, &["ls-tree", "--name-only", "HEAD"])?, "wanted");
        Ok(())
    }

    #[test]
    fn queued_merge_commit_waits_for_the_last_resolution_and_skips_unrelated_files() -> Result<()> {
        let repo = queue_repository()?;
        let root = repo.path();
        let revision = |content: &str| -> Result<()> {
            for file in ["one", "two"] {
                fs::write(root.join(file), content)?;
            }
            stage_all(root)?;
            run(root, &["commit", "-qm", content])?;
            Ok(())
        };
        revision("base")?;
        create_branch(root, "incoming")?;
        revision("theirs")?;
        switch_branch(root, "main", false)?;
        revision("ours")?;
        let head = text(root, &["rev-parse", "HEAD"])?;
        assert!(run(root, &["merge", "--no-edit", "incoming"]).is_err());
        fs::write(root.join("one"), "ours")?;
        fs::write(root.join("two"), "ours")?;
        fs::write(root.join("other"), "not in the merge")?;
        let snapshot = Snapshot::load(root, None, false)?;
        let first = snapshot.files.iter().find(|c| c.path == "one").unwrap();
        assert_eq!(first.code, 'U');
        assert!(!first.can_discard());
        let (partial, first_add) = snapshot.predict(|c| c == first);
        assert!(partial.commit_guard().is_err(), "another conflict remains");
        let last = partial.files.iter().find(|c| c.path == "two").unwrap();
        let (unresolved, missed_add) = partial.predict(|c| c == last);
        let (omitted, removed_add) = partial.predict(|c| c == last);
        let (resolved, last_add) = partial.predict(|c| c == last);
        let (failed_commit, queued_commit) = (unresolved.commit_guard()?, resolved.commit_guard()?);

        stage(root, first)?;
        first_add.record(root)?;
        missed_add.record(root)?;
        stage(root, last)?;
        // A cached deletion hides the still-present file from tracked-only status.
        run(root, &["rm", "--cached", "--", "two"])?;
        removed_add.record(root)?;
        assert!(commit(root, omitted.commit_guard()?, "missing resolution", false).is_err());
        stage(root, last)?;
        last_add.record(root)?;
        assert!(commit(root, failed_commit, "uncertified", false).is_err());
        assert_eq!(text(root, &["rev-parse", "HEAD"])?, head);
        assert!(matches!(commit(root, queued_commit, "resolved", false)?, CommitResult::Created));
        assert_eq!(text(root, &["rev-parse", "HEAD^2"])?, text(root, &["rev-parse", "incoming"])?);
        assert_eq!(text(root, &["show", "HEAD:one"])?, "ours");
        assert_eq!(text(root, &["show", "HEAD:two"])?, "ours");
        assert_eq!(text(root, &["ls-files", "--others", "--exclude-standard"])?, "other");
        Ok(())
    }

    #[test]
    fn queued_commit_pins_untouched_and_newly_prepared_blobs() -> Result<()> {
        let dir = queue_repository()?;
        let root = dir.path();
        fs::write(root.join("a"), "already prepared")?;
        fs::write(root.join("b"), "requested addition")?;
        run(root, &["add", "a"])?;
        let snap = Snapshot::load(root, None, false)?;
        let select = || snap.predict(|c| c.path == "b");
        let (good, good_receipt) = select();
        let (stale_a, receipt_a) = select();
        let (stale_b, receipt_b) = select();
        run(root, &["add", "b"])?;
        let a = text(root, &["rev-parse", ":a"])?;
        let b = text(root, &["rev-parse", ":b"])?;
        let replace = |path, oid: &str| run(root, &["update-index", "--cacheinfo", "100644", oid, path]);
        good_receipt.record(root)?;

        // Another writer stages different bytes under the SAME untouched filename.
        replace("a", &b)?;
        receipt_a.record(root)?;
        assert!(commit(root, stale_a.commit_guard()?, "stale A", false).is_err());
        replace("a", &a)?;
        // And under the filename we asked Git to stage. Its worktree still contains b.
        replace("b", &a)?;
        receipt_b.record(root)?;
        assert!(commit(root, stale_b.commit_guard()?, "stale B", false).is_err());
        assert!(commit(root, good.commit_guard()?, "changed after staging", false).is_err());
        assert!(text(root, &["rev-parse", "--verify", "HEAD"]).is_err());

        replace("b", &b)?;
        fs::write(root.join("b"), "later unprepared edit")?;
        assert!(matches!(commit(root, good.commit_guard()?, "exact", false)?, CommitResult::Created));
        assert_eq!(text(root, &["show", "HEAD:a"])?, "already prepared");
        assert_eq!(text(root, &["show", "HEAD:b"])?, "requested addition");
        assert_eq!(fs::read(root.join("b"))?, b"later unprepared edit");
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "moves four temporary files to the Windows Recycle Bin"]
    fn discard_all_recycles_untracked_files_from_git_paths() -> Result<()> {
        let dir = tempdir()?;
        let root = dir.path();
        init(root)?;
        fs::create_dir_all(root.join("docs/agents"))?;
        let names = ["AGENTS.md", "docs/agents/domain.md", "docs/agents/issue-tracker.md", "docs/agents/triage-labels.md"];
        for name in names {
            fs::write(root.join(name), "temporary discard test")?;
        }
        let snapshot = Snapshot::load(root, None, false)?;
        assert_eq!(snapshot.files.len(), names.len());
        // A file created after confirmation must not be swept up with its siblings.
        let keep = root.join("docs/agents/keep.md");
        fs::write(&keep, "not selected")?;
        discard_all(&snapshot.root, &snapshot.files)?;
        for name in names {
            assert!(!root.join(name).try_exists()?);
        }
        assert_eq!(fs::read(keep)?, b"not selected");
        Ok(())
    }

    #[test]
    fn discard_rejects_the_whole_batch_if_a_target_changed() -> Result<()> {
        let dir = tempdir()?;
        let root = dir.path();
        init(root)?;
        for name in ["first", "second"] {
            fs::write(root.join(name), "base")?;
        }
        stage_all(root)?;
        run(root, &["-c", "user.name=Test", "-c", "user.email=test@example.invalid",
            "-c", "commit.gpgsign=false", "commit", "-qm", "base"])?;
        fs::write(root.join("first"), "keep my edit")?;
        fs::write(root.join("second"), "original edit")?;
        let snapshot = Snapshot::load(root, None, false)?;
        fs::rename(root.join("second"), dir.path().join("moved"))?;
        fs::write(root.join("second"), "original edit")?;
        assert!(discard_all(root, &snapshot.files).is_err());
        assert_eq!(fs::read(root.join("first"))?, b"keep my edit");
        assert_eq!(fs::read(root.join("second"))?, b"original edit");

        let untracked = Snapshot::load(root, None, false)?.files.into_iter()
            .find(|c| c.path == "moved").unwrap();
        run(root, &["add", "moved"])?;
        run(root, &["-c", "user.name=Test", "-c", "user.email=test@example.invalid",
            "-c", "commit.gpgsign=false", "commit", "-qm", "now tracked"])?;
        assert!(discard(root, &untracked).is_err());
        assert_eq!(fs::read(root.join("moved"))?, b"original edit");
        Ok(())
    }

    #[test]
    fn unstaging_a_copy_keeps_the_source_edit_prepared() -> Result<()> {
        let dir = tempdir()?;
        let root = dir.path();
        init(root)?;
        run(root, &["config", "status.renames", "copies"])?;
        fs::write(root.join("source"), "original version\n")?;
        stage_all(root)?;
        run(root, &["-c", "user.name=Test", "-c", "user.email=test@example.invalid",
            "-c", "commit.gpgsign=false", "commit", "-qm", "base"])?;
        fs::copy(root.join("source"), root.join("copy"))?;
        fs::write(root.join("source"), "independent edit\n")?;
        stage_all(root)?;
        let snapshot = Snapshot::load(root, None, false)?;
        let copy = snapshot.files.iter().find(|c| c.path == "copy" && c.code == 'C').unwrap();
        stage(root, copy)?;
        assert_eq!(text(root, &["diff", "--cached", "--name-only"])?, "source");
        assert_eq!(text(root, &["show", ":source"])?, "independent edit");
        Ok(())
    }

    #[test]
    fn unpushed_total_is_not_limited_by_the_history_window_or_remote_configuration() -> Result<()> {
        let dir = tempdir()?;
        let root = dir.path();
        init(root)?;
        // A single import keeps this boundary case cheap even on Windows.
        let mut import = spawn_command(git(root).args(["fast-import", "--quiet"]).stdin(Stdio::piped()))?;
        {
            let mut input = import.stdin.take().unwrap();
            for i in 1..=302 {
                writeln!(input, "commit refs/heads/main\ncommitter Test <test@example.invalid> {i} +0000\ndata 1\nx\n")?;
            }
            writeln!(input, "done")?;
        }
        assert!(import.wait()?.success());
        let isolated = Snapshot::load(root, None, true)?;
        assert_eq!(isolated.unpushed, 302);
        assert_eq!(isolated.history.len(), 300);
        assert!(isolated.history.iter().all(|c| c.local));

        run(root, &["remote", "add", "origin", "."])?;
        run(root, &["update-ref", "refs/remotes/origin/main", "HEAD~301"])?;
        let closed = Snapshot::load(root, Some(&isolated), false)?;
        assert_eq!(closed.unpushed, 301);
        let opened = Snapshot::load(root, Some(&closed), true)?;
        assert_eq!(opened.unpushed, 301);
        assert_eq!(opened.history.len(), 300);
        assert!(opened.history.iter().all(|c| c.local));
        Ok(())
    }

    #[test]
    fn prediction_moves_changes_like_git_would() -> Result<()> {
        let repo = queue_repository()?;
        let root = repo.path();
        fs::write(root.join("novo.txt"), "x\n")?;
        fs::write(root.join("outro.txt"), "y\n")?;
        let snapshot = Snapshot::load(root, None, false)?;
        let (staged, preparation) = snapshot.predict(|c| c.path == "novo.txt");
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
        preparation.record(root)?;
        assert_eq!(view(&Snapshot::load(root, None, false)?), view(&staged));
        let (unstaged, reset) = staged.predict(Change::staged);
        assert_eq!(view(&unstaged), view(&snapshot));
        let unconfirmed = unstaged.files.iter().find(|c| c.path == "novo.txt").unwrap();
        assert!(!unconfirmed.can_discard() && !unstaged.can_discard_all);
        let (restaged, add) = unstaged.predict(|c| c == unconfirmed);
        let commit_after_moves = restaged.commit_guard()?;
        unstage_all(root)?;
        reset.record(root)?;
        let confirmed = Snapshot::load(root, None, false)?;
        assert!(confirmed.can_discard_all && confirmed.files.iter().all(Change::can_discard));
        stage(root, unconfirmed)?;
        add.record(root)?;
        assert!(matches!(commit(root, commit_after_moves, "selected", false)?, CommitResult::Created));
        assert_eq!(text(root, &["ls-tree", "--name-only", "HEAD"])?, "novo.txt");
        Ok(())
    }
}
