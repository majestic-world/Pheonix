//! The branch manager's view of a repository: every local branch, every remote branch
//! without a local one, and deleting a branch locally and on its remote.
use super::{checkout_guard, main_branch_refs, run, text, transport};
use anyhow::{Context, Result, bail, ensure};
use std::{collections::HashSet, path::Path};

/// A branch on a remote: `origin` and `feat/x` for the remote's `refs/heads/feat/x`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteBranch {
    pub remote: String,
    pub name: String,
}

impl RemoteBranch {
    pub fn short(&self) -> String {
        format!("{}/{}", self.remote, self.name)
    }
}

/// Which ref a row stands for: what the manager confirms and deletes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BranchRef {
    Local(String),
    /// A branch only on a remote.
    Remote(RemoteBranch),
}

/// A branch's copy on its remote, as its remote-tracking ref last saw it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteCopy {
    pub branch: RemoteBranch,
    pub tip: String,
    /// Every commit is in the main branch.
    pub merged: bool,
    /// It is the remote's main branch, so it is never deleted.
    pub default: bool,
}

#[derive(Clone, Debug)]
pub struct Branch {
    pub id: BranchRef,
    pub tip: String,
    /// The branch on its remote, while it still is there. A remote-only branch's own copy.
    pub remote: Option<RemoteCopy>,
    /// Checked out in the folder the manager was opened from.
    pub current: bool,
    /// The repository's main branch, which every other one is measured against.
    pub default: bool,
    /// Another worktree has it checked out.
    pub worktree: Option<String>,
    /// Every commit is in the main branch, so deleting it loses nothing.
    pub merged: bool,
    pub subject: String,
    /// The last commit's time, in Unix seconds.
    pub time: i64,
}

impl Branch {
    pub fn name(&self) -> String {
        match &self.id {
            BranchRef::Local(name) => name.clone(),
            BranchRef::Remote(remote) => remote.short(),
        }
    }

    /// Why the branch cannot be deleted, if it cannot.
    pub fn protected(&self) -> Option<&'static str> {
        if self.default {
            Some("A branch principal não pode ser excluída.")
        } else if self.current {
            Some("É a branch aberta nesta pasta. Troque de branch antes de excluí-la.")
        } else if self.worktree.is_some() {
            Some("Está aberta em outra worktree. Remova a worktree antes de excluí-la.")
        } else {
            None
        }
    }

    /// The remote copy a deletion may take along; never the remote's main branch.
    pub fn deletable_remote(&self) -> Option<&RemoteCopy> {
        self.remote.as_ref().filter(|copy| !copy.default)
    }
}

/// Remotes that fetch with Git's default refspec, `refs/heads/*` to `refs/remotes/<name>/*`.
/// Only for those does a remote-tracking ref name the branch it mirrors.
fn plain_remotes(dir: &Path) -> Result<Vec<String>> {
    let remotes: Vec<String> = text(dir, &["remote"])?.lines().map(str::to_owned).collect();
    // Exit status 1 means no fetch refspec is configured at all.
    let fetch = text(dir, &["config", "--get-regexp", r"^remote\..*\.fetch$"]).unwrap_or_default();
    Ok(remotes
        .into_iter()
        .filter(|remote| {
            let key = format!("remote.{remote}.fetch");
            let plain = format!("refs/heads/*:refs/remotes/{remote}/*");
            fetch.lines().any(|line| {
                line.split_once(' ').is_some_and(|(k, v)| k.eq_ignore_ascii_case(&key) && v.trim_start_matches('+') == plain)
            })
        })
        .collect())
}

/// `refs/remotes/<remote>/<name>` for a remote with the default refspec.
fn tracking(refname: &str, remotes: &[String]) -> Option<RemoteBranch> {
    let rest = refname.strip_prefix("refs/remotes/")?;
    remotes
        .iter()
        .filter_map(|remote| {
            let name = rest.strip_prefix(remote.as_str())?.strip_prefix('/')?;
            Some(RemoteBranch { remote: remote.clone(), name: name.to_owned() })
        })
        .max_by_key(|branch| branch.remote.len())
}

/// Paths as Git prints them, comparable across `/` and `\` and letter case.
fn same_path(a: &str, b: &str) -> bool {
    a.replace('\\', "/").eq_ignore_ascii_case(&b.replace('\\', "/"))
}

struct Row<'a> {
    name: &'a str,
    symref: &'a str,
    tip: &'a str,
    upstream: &'a str,
    upstream_remote: &'a str,
    upstream_ref: &'a str,
    gone: bool,
    worktree: &'a str,
    time: i64,
    subject: &'a str,
}

/// Every branch the manager shows: the main branch first, then the open one, then the
/// rest by their last commit, newest first.
pub fn list(dir: &Path) -> Result<Vec<Branch>> {
    let remotes = plain_remotes(dir)?;
    let current = text(dir, &["branch", "--show-current"])?;
    let top = text(dir, &["rev-parse", "--show-toplevel"])?;
    let listing = text(
        dir,
        &[
            "for-each-ref",
            "--format=%(refname)%00%(symref)%00%(objectname)%00%(upstream)%00%(upstream:remotename)%00%(upstream:remoteref)%00%(upstream:track)%00%(worktreepath)%00%(committerdate:unix)%00%(contents:subject)",
            "refs/heads",
            "refs/remotes",
        ],
    )?;
    let rows: Vec<Row> = listing
        .lines()
        .filter_map(|line| {
            let mut f = line.split('\0');
            Some(Row {
                name: f.next()?,
                symref: f.next()?,
                tip: f.next()?,
                upstream: f.next()?,
                upstream_remote: f.next()?,
                upstream_ref: f.next()?,
                gone: f.next()? == "[gone]",
                worktree: f.next()?,
                time: f.next()?.parse().unwrap_or(0),
                subject: f.next().unwrap_or_default(),
            })
        })
        .collect();
    let row = |name: &str| rows.iter().find(|r| r.name == name);
    let pairs: Vec<(&str, &str)> = rows.iter().map(|r| (r.name, r.symref)).collect();
    let main = main_branch_refs(&pairs).first().copied();
    // The main branch as a remote ref and as a local name.
    let main_remote = main.and_then(|m| tracking(m, &remotes));
    let main_local: Option<String> = match main {
        Some(m) if m.starts_with("refs/heads/") => m.strip_prefix("refs/heads/").map(str::to_owned),
        Some(m) => rows
            .iter()
            .find(|r| r.name.starts_with("refs/heads/") && r.upstream == m)
            .and_then(|r| r.name.strip_prefix("refs/heads/"))
            .or_else(|| main_remote.as_ref().map(|b| b.name.as_str()).filter(|n| row(&format!("refs/heads/{n}")).is_some()))
            .map(str::to_owned),
        None => None,
    };
    let base = main_local.as_ref().map(|n| format!("refs/heads/{n}")).or(main.map(str::to_owned));
    let merged: HashSet<String> = match &base {
        Some(base) => text(dir, &["for-each-ref", "--merged", base, "--format=%(refname)", "refs/heads", "refs/remotes"])?
            .lines()
            .map(str::to_owned)
            .collect(),
        None => HashSet::new(),
    };
    let copy = |refname: &str, branch: RemoteBranch| {
        row(refname).map(|r| RemoteCopy {
            default: main_remote.as_ref() == Some(&branch),
            branch,
            tip: r.tip.to_owned(),
            merged: merged.contains(refname),
        })
    };
    let mut claimed: HashSet<String> = HashSet::new();
    let mut branches = Vec::new();
    for r in rows.iter().filter(|r| r.name.starts_with("refs/heads/")) {
        let local = &r.name["refs/heads/".len()..];
        // The upstream as Git maps it; without one, the same name on a plain remote, origin first.
        let upstream = (!r.upstream.is_empty() && !r.gone)
            .then(|| {
                let name = r.upstream_ref.strip_prefix("refs/heads/")?;
                (r.upstream_remote != ".").then(|| (r.upstream.to_owned(), RemoteBranch { remote: r.upstream_remote.to_owned(), name: name.to_owned() }))
            })
            .flatten();
        let guess = || {
            let mut ordered: Vec<&String> = remotes.iter().collect();
            ordered.sort_by_key(|remote| *remote != "origin");
            ordered.into_iter().find_map(|remote| {
                let refname = format!("refs/remotes/{remote}/{local}");
                row(&refname).map(|_| (refname, RemoteBranch { remote: remote.clone(), name: local.to_owned() }))
            })
        };
        let remote = upstream.or_else(|| if r.upstream.is_empty() { guess() } else { None }).and_then(|(refname, branch)| {
            claimed.insert(refname.clone());
            copy(&refname, branch)
        });
        branches.push(Branch {
            id: BranchRef::Local(local.to_owned()),
            tip: r.tip.to_owned(),
            remote,
            current: local == current,
            default: main_local.as_deref() == Some(local),
            worktree: (!r.worktree.is_empty() && !same_path(r.worktree, &top)).then(|| r.worktree.to_owned()),
            merged: merged.contains(r.name),
            subject: r.subject.to_owned(),
            time: r.time,
        });
    }
    for r in rows.iter().filter(|r| r.name.starts_with("refs/remotes/") && r.symref.is_empty()) {
        if claimed.contains(r.name) {
            continue;
        }
        let Some(branch) = tracking(r.name, &remotes) else { continue };
        let Some(remote) = copy(r.name, branch.clone()) else { continue };
        branches.push(Branch {
            id: BranchRef::Remote(branch),
            tip: r.tip.to_owned(),
            current: false,
            default: remote.default,
            worktree: None,
            merged: remote.merged,
            remote: Some(remote),
            subject: r.subject.to_owned(),
            time: r.time,
        });
    }
    branches.sort_by_key(|b| (!b.default, !b.current, -b.time));
    Ok(branches)
}

/// Delete `listed`: its remote copy first when `remote_too` (or when it exists only there),
/// then the local branch. Refuses without touching anything if the branch, its tip or its
/// remote copy changed since it was listed, or if it became protected. Returns what was
/// done, with the local tip to recover it from.
pub fn delete(dir: &Path, listed: &Branch, remote_too: bool) -> Result<String> {
    let current = list(dir)?
        .into_iter()
        .find(|b| b.id == listed.id)
        .context("A branch não existe mais. Atualize a lista.")?;
    ensure!(
        current.tip == listed.tip && current.remote == listed.remote,
        "A branch mudou desde que foi listada. Confira a lista e tente de novo."
    );
    if let Some(reason) = current.protected() {
        bail!("{reason}");
    }
    let local = match &current.id {
        BranchRef::Local(name) => Some(name),
        BranchRef::Remote(_) => None,
    };
    let remote = if remote_too || local.is_none() {
        Some(current.deletable_remote().context("A branch principal do remoto não pode ser excluída.")?)
    } else {
        None
    };
    let mut done = Vec::new();
    if let Some(copy) = remote {
        let target = format!("refs/heads/{}", copy.branch.name);
        // The lease makes the remote refuse if the branch moved there since the last fetch;
        // the full ref name keeps a tag of the same name out of reach.
        let lease = format!("--force-with-lease={target}:{}", copy.tip);
        transport(dir, &["push", &lease, &copy.branch.remote, "--delete", &target])
            .with_context(|| format!("Não foi possível excluir {} no remoto", copy.branch.short()))?;
        done.push(format!("{} excluída no remoto", copy.branch.short()));
    }
    if let Some(local) = local {
        let deleted = checkout_guard(dir).and_then(|_guard| {
            // The manager already told the user what an unmerged branch loses.
            run(dir, &["branch", "-D", "--", local])
        });
        if let Err(e) = deleted {
            match done.first() {
                Some(remote) => bail!("Branch {remote}, mas a local {local} não foi excluída: {e:#}"),
                None => return Err(e),
            }
        }
        done.push(format!("{local} excluída (era {})", &current.tip[..current.tip.len().min(7)]));
    }
    Ok(format!("Branch {}.", done.join("; ")))
}

#[cfg(test)]
mod tests {
    use super::{BranchRef, delete, list};
    use crate::repository::{init, run, text};
    use anyhow::Result;
    use std::{fs, path::Path};
    use tempfile::{TempDir, tempdir};

    fn commit(dir: &Path, file: &str) -> Result<()> {
        fs::write(dir.join(file), file)?;
        run(dir, &["add", "--", file])?;
        run(dir, &["commit", "-m", file])?;
        Ok(())
    }

    /// A repository with `main` pushed to a bare `origin`.
    fn published() -> Result<(TempDir, TempDir)> {
        let remote = tempdir()?;
        run(remote.path(), &["init", "--bare"])?;
        let repo = tempdir()?;
        let dir = repo.path();
        init(dir)?;
        run(dir, &["config", "user.name", "Test"])?;
        run(dir, &["config", "user.email", "test@example.invalid"])?;
        commit(dir, "base")?;
        run(dir, &["remote", "add", "origin", remote.path().to_str().unwrap()])?;
        run(dir, &["push", "-u", "origin", "main"])?;
        Ok((remote, repo))
    }

    fn find(dir: &Path, name: &str) -> Result<super::Branch> {
        Ok(list(dir)?.into_iter().find(|b| b.name() == name).unwrap())
    }

    #[test]
    fn lists_protects_and_deletes_branches_locally_and_on_the_remote() -> Result<()> {
        let (remote, repo) = published()?;
        let dir = repo.path();
        run(dir, &["switch", "-c", "done"])?;
        run(dir, &["push", "-u", "origin", "done"])?;
        run(dir, &["switch", "-c", "wip"])?;
        commit(dir, "wip")?;
        run(dir, &["push", "origin", "wip:feat/only-remote"])?;
        run(dir, &["switch", "main"])?;

        let branches = list(dir)?;
        assert_eq!(branches[0].name(), "main");
        assert!(branches[0].default && branches[0].protected().is_some());
        let done = find(dir, "done")?;
        assert!(done.merged && done.protected().is_none());
        assert_eq!(done.remote.as_ref().unwrap().branch.short(), "origin/done");
        let wip = find(dir, "wip")?;
        assert!(!wip.merged && wip.remote.is_none());
        let only = find(dir, "origin/feat/only-remote")?;
        assert!(matches!(only.id, BranchRef::Remote(_)) && !only.merged);

        delete(dir, &done, true)?;
        delete(dir, &only, false)?;
        delete(dir, &wip, false)?;
        let left: Vec<_> = list(dir)?.iter().map(|b| b.name()).collect();
        assert_eq!(left, ["main"]);
        assert!(text(remote.path(), &["branch", "--list", "done", "feat/only-remote"])?.is_empty());
        Ok(())
    }

    #[test]
    fn same_labels_stay_distinct_and_untracked_remote_copies_are_offered() -> Result<()> {
        let (remote, repo) = published()?;
        let dir = repo.path();
        // A local branch literally named like the remote one.
        run(dir, &["push", "origin", "main:topic"])?;
        run(dir, &["fetch", "origin"])?;
        run(dir, &["branch", "origin/topic"])?;
        // A local `side` without upstream, and its remote copy.
        run(dir, &["push", "origin", "main:side"])?;
        run(dir, &["fetch", "origin"])?;
        run(dir, &["branch", "--no-track", "side", "main"])?;
        let all = list(dir)?;
        let labelled: Vec<_> = all.iter().filter(|b| b.name() == "origin/topic").map(|b| b.id.clone()).collect();
        assert_eq!(labelled.len(), 2);
        let local = all.iter().find(|b| b.id == BranchRef::Local("origin/topic".into())).unwrap();
        delete(dir, local, false)?;
        assert!(text(remote.path(), &["branch", "--list", "topic"])?.contains("topic"));
        let side = find(dir, "side")?;
        assert_eq!(side.remote.as_ref().unwrap().branch.short(), "origin/side");
        assert!(!list(dir)?.iter().any(|b| b.name() == "origin/side"));
        Ok(())
    }

    #[test]
    fn refuses_moved_or_protected_branches_and_never_deletes_tags() -> Result<()> {
        let (remote, repo) = published()?;
        let dir = repo.path();
        run(dir, &["branch", "other"])?;
        let other = find(dir, "other")?;
        run(dir, &["switch", "other"])?;
        assert!(delete(dir, &other, false).is_err());
        run(dir, &["switch", "main"])?;
        // Moved after listing: refused, kept.
        let listed = find(dir, "other")?;
        run(dir, &["switch", "other"])?;
        commit(dir, "moved")?;
        run(dir, &["switch", "main"])?;
        assert!(delete(dir, &listed, false).unwrap_err().to_string().contains("mudou"));
        // A tag named like a remote branch that is gone stays.
        run(dir, &["push", "origin", "main:release"])?;
        run(dir, &["fetch", "origin"])?;
        let release = find(dir, "origin/release")?;
        run(remote.path(), &["branch", "-D", "release"])?;
        run(remote.path(), &["tag", "release", "main"])?;
        assert!(delete(dir, &release, false).is_err());
        assert!(text(remote.path(), &["tag", "--list", "release"])?.contains("release"));
        Ok(())
    }

    #[test]
    fn protects_the_main_branch_of_any_remote() -> Result<()> {
        let remote = tempdir()?;
        run(remote.path(), &["init", "--bare"])?;
        let repo = tempdir()?;
        let dir = repo.path();
        init(dir)?;
        run(dir, &["config", "user.name", "Test"])?;
        run(dir, &["config", "user.email", "test@example.invalid"])?;
        commit(dir, "base")?;
        run(dir, &["branch", "-m", "trunk"])?;
        run(dir, &["remote", "add", "upstream", remote.path().to_str().unwrap()])?;
        run(dir, &["push", "-u", "upstream", "trunk"])?;
        run(dir, &["remote", "set-head", "upstream", "trunk"])?;
        run(dir, &["switch", "-c", "feature"])?;
        let trunk = find(dir, "trunk")?;
        assert!(trunk.default && trunk.protected().is_some() && trunk.deletable_remote().is_none());
        assert!(delete(dir, &trunk, true).is_err());
        Ok(())
    }
}
