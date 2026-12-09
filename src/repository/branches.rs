//! The branch manager's view of a repository: every local branch, every remote branch
//! without a local one, and deleting a branch locally and on its remote.
use super::{checkout_guard, run, text, transport};
use anyhow::{Context, Result, bail, ensure};
use std::collections::HashSet;

/// A branch on a remote: `origin` and `feat/x` for `origin/feat/x`.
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

#[derive(Clone, Debug)]
pub struct Branch {
    /// The local branch; `None` for a branch that exists only on a remote.
    pub local: Option<String>,
    /// Where the branch lives on its remote, while it still does.
    pub remote: Option<RemoteBranch>,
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
        match (&self.local, &self.remote) {
            (Some(local), _) => local.clone(),
            (None, Some(remote)) => remote.short(),
            (None, None) => String::new(),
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

    fn same(&self, other: &Branch) -> bool {
        self.local == other.local && (self.local.is_some() || self.remote == other.remote)
    }
}

/// `refs/remotes/<remote>/<name>` split by the configured remotes, whose names may hold `/`.
fn remote_ref(refname: &str, remotes: &[String]) -> Option<RemoteBranch> {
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

/// Every branch the manager shows: the main branch first, then the open one, then the
/// rest by their last commit, newest first.
pub fn list(dir: &std::path::Path) -> Result<Vec<Branch>> {
    let remotes: Vec<String> = text(dir, &["remote"])?.lines().map(str::to_owned).collect();
    let current = text(dir, &["branch", "--show-current"])?;
    let top = text(dir, &["rev-parse", "--show-toplevel"])?;
    let listing = text(
        dir,
        &[
            "for-each-ref",
            "--format=%(refname)%00%(symref)%00%(upstream)%00%(upstream:track)%00%(worktreepath)%00%(committerdate:unix)%00%(contents:subject)",
            "refs/heads",
            "refs/remotes",
        ],
    )?;
    struct Row<'a> {
        name: &'a str,
        symref: &'a str,
        upstream: &'a str,
        gone: bool,
        worktree: &'a str,
        time: i64,
        subject: &'a str,
    }
    let rows: Vec<Row> = listing
        .lines()
        .filter_map(|line| {
            let mut f = line.split('\0');
            Some(Row {
                name: f.next()?,
                symref: f.next()?,
                upstream: f.next()?,
                gone: f.next()? == "[gone]",
                worktree: f.next()?,
                time: f.next()?.parse().unwrap_or(0),
                subject: f.next().unwrap_or_default(),
            })
        })
        .collect();
    let exists = |name: &str| rows.iter().any(|r| r.name == name);
    // origin's default branch, else main or master: as remote ref and as local name.
    let remote_default = rows
        .iter()
        .find(|r| r.name == "refs/remotes/origin/HEAD" && exists(r.symref))
        .map(|r| r.symref.to_owned())
        .or_else(|| {
            ["refs/remotes/origin/main", "refs/remotes/origin/master"].into_iter().find(|n| exists(n)).map(str::to_owned)
        });
    let default_name = remote_default
        .as_deref()
        .and_then(|r| remote_ref(r, &remotes))
        .map(|b| b.name)
        .or_else(|| ["main", "master"].into_iter().find(|n| exists(&format!("refs/heads/{n}"))).map(str::to_owned));
    let default_ref = default_name
        .as_ref()
        .map(|n| format!("refs/heads/{n}"))
        .filter(|r| exists(r))
        .or(remote_default.clone());
    let merged: HashSet<String> = match &default_ref {
        Some(base) => text(dir, &["for-each-ref", "--merged", base, "--format=%(refname)", "refs/heads", "refs/remotes"])?
            .lines()
            .map(str::to_owned)
            .collect(),
        None => HashSet::new(),
    };
    let tracked: HashSet<&str> = rows.iter().filter(|r| r.name.starts_with("refs/heads/")).map(|r| r.upstream).collect();
    let mut branches = Vec::new();
    for row in &rows {
        if let Some(local) = row.name.strip_prefix("refs/heads/") {
            let remote = (!row.gone && exists(row.upstream)).then(|| remote_ref(row.upstream, &remotes)).flatten();
            branches.push(Branch {
                local: Some(local.to_owned()),
                remote,
                current: local == current,
                default: default_name.as_deref() == Some(local),
                worktree: (!row.worktree.is_empty() && !same_path(row.worktree, &top)).then(|| row.worktree.to_owned()),
                merged: merged.contains(row.name),
                subject: row.subject.to_owned(),
                time: row.time,
            });
        } else if row.symref.is_empty() && !tracked.contains(row.name) {
            let Some(remote) = remote_ref(row.name, &remotes) else { continue };
            if exists(&format!("refs/heads/{}", remote.name)) {
                continue;
            }
            branches.push(Branch {
                local: None,
                default: remote_default.as_deref() == Some(row.name),
                remote: Some(remote),
                current: false,
                worktree: None,
                merged: merged.contains(row.name),
                subject: row.subject.to_owned(),
                time: row.time,
            });
        }
    }
    branches.sort_by_key(|b| (!b.default, !b.current, -b.time));
    Ok(branches)
}

/// Delete `branch`: its remote copy first when `remote_too` (or when it exists only
/// there), then the local branch. Fails without touching anything if the branch changed
/// or became protected since it was listed. Returns what was done, with the local tip to
/// recover it from.
pub fn delete(dir: &std::path::Path, branch: &Branch, remote_too: bool) -> Result<String> {
    let current = list(dir)?
        .into_iter()
        .find(|b| b.same(branch))
        .context("A branch mudou. Atualize a lista antes de excluí-la.")?;
    if let Some(reason) = current.protected() {
        bail!("{reason}");
    }
    let remote = current.remote.as_ref().filter(|_| remote_too || current.local.is_none());
    ensure!(current.local.is_some() || remote.is_some(), "A branch não existe mais.");
    let mut done = Vec::new();
    if let Some(remote) = remote {
        // Also drops the remote-tracking ref, so the branch leaves every list.
        transport(dir, &["push", &remote.remote, "--delete", &remote.name])
            .with_context(|| format!("Não foi possível excluir {} no remoto", remote.short()))?;
        done.push(format!("{} excluída no remoto", remote.short()));
    }
    if let Some(local) = &current.local {
        let _guard = checkout_guard(dir)?;
        let tip = text(dir, &["rev-parse", "--short", &format!("refs/heads/{local}")])?;
        // The manager already told the user what an unmerged branch loses.
        run(dir, &["branch", "-D", "--", local])?;
        done.push(format!("{local} excluída (era {tip})"));
    }
    Ok(format!("Branch {}.", done.join("; ")))
}

#[cfg(test)]
mod tests {
    use super::{delete, list};
    use crate::repository::{init, run, text};
    use anyhow::Result;
    use std::{fs, path::Path};
    use tempfile::tempdir;

    fn commit(dir: &Path, file: &str) -> Result<()> {
        fs::write(dir.join(file), file)?;
        run(dir, &["add", "--", file])?;
        run(dir, &["commit", "-m", file])?;
        Ok(())
    }

    #[test]
    fn lists_protects_and_deletes_branches_locally_and_on_the_remote() -> Result<()> {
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
        run(dir, &["switch", "-c", "done"])?;
        run(dir, &["push", "-u", "origin", "done"])?;
        run(dir, &["switch", "-c", "wip"])?;
        commit(dir, "wip")?;
        run(dir, &["push", "origin", "wip:feat/only-remote"])?;
        run(dir, &["switch", "main"])?;

        let branches = list(dir)?;
        let names: Vec<_> = branches.iter().map(|b| b.name()).collect();
        assert_eq!(names[0], "main");
        assert!(branches[0].default && branches[0].protected().is_some());
        let done = branches.iter().find(|b| b.name() == "done").unwrap();
        assert!(done.merged && done.protected().is_none());
        assert_eq!(done.remote.as_ref().unwrap().short(), "origin/done");
        let wip = branches.iter().find(|b| b.name() == "wip").unwrap();
        assert!(!wip.merged && wip.remote.is_none());
        let only = branches.iter().find(|b| b.name() == "origin/feat/only-remote").unwrap();
        assert!(only.local.is_none());

        delete(dir, done, true)?;
        delete(dir, only, false)?;
        delete(dir, wip, false)?;
        let left: Vec<_> = list(dir)?.iter().map(|b| b.name()).collect();
        assert_eq!(left, ["main"]);
        assert!(text(remote.path(), &["branch", "--list", "done", "feat/only-remote"])?.is_empty());
        Ok(())
    }

    #[test]
    fn refuses_the_current_branch_even_if_listed_before_switching() -> Result<()> {
        let repo = tempdir()?;
        let dir = repo.path();
        init(dir)?;
        run(dir, &["config", "user.name", "Test"])?;
        run(dir, &["config", "user.email", "test@example.invalid"])?;
        commit(dir, "base")?;
        run(dir, &["branch", "other"])?;
        let other = list(dir)?.into_iter().find(|b| b.name() == "other").unwrap();
        run(dir, &["switch", "other"])?;
        assert!(delete(dir, &other, false).is_err());
        assert!(text(dir, &["branch", "--list", "other"])?.contains("other"));
        Ok(())
    }
}
