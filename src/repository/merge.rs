use super::{git_globbing, output};
use crate::chat::process::{command_output, spawn_command};
use anyhow::{Context, Result, bail, ensure};
use std::{
    fmt,
    fs,
    io::{ErrorKind, Read, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
};

fn local_git(dir: &Path) -> Command {
    let mut cmd = git_globbing(dir);
    cmd.args(["-c", "core.hooksPath=/dev/null", "-c", "core.fsmonitor=false"])
        .env("GIT_LFS_SKIP_SMUDGE", "1")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_ALLOW_PROTOCOL", "")
        .env("GIT_NO_REPLACE_OBJECTS", "1");
    cmd
}

fn value(dir: &Path, args: &[&str]) -> Result<String> {
    let mut value = String::from_utf8(output(local_git(dir), args)?)?;
    value.truncate(value.trim_end_matches(['\r', '\n']).len());
    Ok(value)
}

fn check_head(dir: &Path, branch: &str) -> Result<()> {
    let out = command_output(local_git(dir).args(["symbolic-ref", "--quiet", "--no-recurse", "HEAD"]))?;
    ensure!(out.status.success() || out.status.code() == Some(1),
        "Não foi possível ler o HEAD: {}", String::from_utf8_lossy(&out.stderr).trim());
    ensure!(
        out.status.success() && std::str::from_utf8(&out.stdout)?.trim_end() == branch,
        "A branch em checkout mudou ou o HEAD está destacado. Atualize o painel Git."
    );
    Ok(())
}

fn branch_tips(dir: &Path, source: &str, target: &str) -> Result<(String, String)> {
    let refs = value(dir, &[
        "for-each-ref", "--format=%(refname)%00%(objecttype)%00%(symref)%00%(objectname)",
        "--", source, target,
    ])?;
    let tip = |name: &str| {
        refs.lines().find_map(|line| {
            let mut fields = line.split('\0');
            if fields.next()? == name && fields.next()? == "commit" && fields.next()? == "" {
                fields.next()
            } else {
                None
            }
        }).with_context(|| format!("A branch local {} não existe, é simbólica ou não tem commit.", &name["refs/heads/".len()..]))
    };
    Ok((tip(source)?.to_owned(), tip(target)?.to_owned()))
}

/// A checkout can be forced in multiple worktrees. There is no safe single
/// checkout to update in that case.
fn checkout(dir: &Path, target: &str) -> Result<Option<PathBuf>> {
    let list = value(dir, &["worktree", "list", "--porcelain", "-z"])?;
    let mut found = None;
    for entry in list.split("\0\0") {
        let mut fields = entry.split('\0');
        let path = fields.next().unwrap_or_default();
        if fields.clone().any(|f| f.strip_prefix("branch ") == Some(target)) {
            ensure!(found.is_none(), "A branch de destino está aberta em mais de uma worktree.");
            ensure!(!fields.any(|f| matches!(f.split(' ').next(), Some("locked" | "prunable"))),
                "A worktree de destino está bloqueada ou indisponível.");
            found = Some(PathBuf::from(path.strip_prefix("worktree ").context("Worktree de destino inválida.")?));
        }
    }
    Ok(found)
}

// A rebase or bisect detaches HEAD but reserves its original branch; rebase
// --update-refs can also reserve other, currently unchecked-out branches.
fn check_reserved(common: &Path, target: &str) -> Result<()> {
    let check = |admin: &Path| -> Result<()> {
        for file in ["rebase-merge/head-name", "rebase-apply/head-name", "rebase-merge/update-refs", "BISECT_START"] {
            match fs::read_to_string(admin.join(file)) {
                Ok(text) => ensure!(!text.lines().any(|line| line == target
                    || (file == "BISECT_START" && target.strip_prefix("refs/heads/") == Some(line))),
                    "A branch de destino está em uso por um rebase ou bisect."),
                Err(e) if e.kind() == ErrorKind::NotFound => (),
                Err(e) => return Err(e.into()),
            }
        }
        Ok(())
    };
    check(common)?;
    match fs::read_dir(common.join("worktrees")) {
        Ok(entries) => {
            for entry in entries {
                let entry = entry?;
                if entry.file_type()?.is_dir() {
                    check(&entry.path())?;
                }
            }
        }
        Err(e) if e.kind() == ErrorKind::NotFound => (),
        Err(e) => return Err(e.into()),
    }
    Ok(())
}

fn check_worktree(dir: &Path, common: &Path, target: &str) -> Result<()> {
    let paths = value(dir, &["rev-parse", "--path-format=absolute", "--git-common-dir", "--show-toplevel", "--absolute-git-dir"])?;
    let mut paths = paths.lines();
    ensure!(same_file::is_same_file(common, paths.next().context("Repositório de destino ausente.")?)?
        && same_file::is_same_file(dir, paths.next().context("Worktree de destino ausente.")?)?,
        "A worktree de destino não corresponde mais ao repositório.");
    let admin = Path::new(paths.next().context("Diretório Git de destino ausente.")?);
    for state in ["MERGE_HEAD", "CHERRY_PICK_HEAD", "REVERT_HEAD", "BISECT_START", "rebase-apply", "rebase-merge", "sequencer"] {
        ensure!(!admin.join(state).try_exists()?, "Há uma operação Git em andamento na worktree de destino.");
    }
    check_head(dir, target)?;
    ensure!(output(local_git(dir), &[
        "status", "--porcelain=v1", "-z", "--untracked-files=no", "--ignore-submodules=none",
    ])?.is_empty(), "A worktree de destino tem alterações locais. Guarde-as antes do merge.");
    Ok(())
}

// Preparing first is important: receive-pack's updateInstead and a standalone
// read-tree followed by update-ref can both advance the files before a CAS fails.
// When the destination is checked out, updating *through HEAD* locks that
// worktree's HEAD as well as its branch, preventing a switch during read-tree.
struct Transaction(Child);

impl Transaction {
    fn prepare(dir: &Path, source: &str, from: &str, dest: &str, old: &str, new: &str) -> Result<Self> {
        let mut cmd = local_git(dir);
        let mut tx = Self(spawn_command(cmd.args(["update-ref", "-m", "merge local", "--stdin", "-z"])
            .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()))?);
        write!(tx.0.stdin.as_mut().unwrap(),
            "start\0verify {source}\0{from}\0update {dest}\0{new}\0{old}\0prepare\0")?;
        const ACK: &[u8] = b"start: ok\nprepare: ok\n";
        let mut reply = [0; ACK.len()];
        tx.0.stdout.as_mut().unwrap().read_exact(&mut reply)
            .context("As branches mudaram ou o Git não conseguiu bloqueá-las. Atualize o painel Git.")?;
        ensure!(reply == ACK, "O Git não confirmou o bloqueio das branches.");
        Ok(tx)
    }

    fn commit(mut self) -> Result<()> {
        self.0.stdin.take().unwrap().write_all(b"commit\0")?;
        ensure!(self.0.wait()?.success(), "O Git não confirmou a atualização da referência de destino.");
        Ok(())
    }
}

impl Drop for Transaction {
    fn drop(&mut self) {
        // EOF aborts an explicitly started, uncommitted update-ref transaction.
        drop(self.0.stdin.take());
        let _ = self.0.wait();
    }
}

mod policy;

mod materialize;

#[derive(Debug)]
pub(crate) struct MergeOutcome {
    pub message: String,
    pub push: Result<MergePush, String>,
}

#[derive(Clone)]
pub(crate) struct MergePush {
    root: PathBuf,
    checkout_id: super::CheckoutId,
    local_ref: String,
    tip: String,
    upstream: PushUpstream,
}

#[derive(Clone, PartialEq, Eq)]
struct PushUpstream {
    remote: String,
    reference: String,
    url: String,
}

impl fmt::Debug for MergePush {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MergePush").field("destination", &self.destination()).finish_non_exhaustive()
    }
}

fn push_target(dir: &Path, local_ref: &str, tip: &str) -> Result<PushUpstream> {
    let refs = value(dir, &[
        "for-each-ref",
        "--format=%(refname)%00%(symref)%00%(objectname)%00%(upstream:remotename)%00%(upstream:remoteref)",
        "--", local_ref,
    ])?;
    let (current, remote, remote_ref) = refs.lines().find_map(|line| {
        let mut fields = line.split('\0');
        if fields.next()? != local_ref || fields.next()? != "" {
            return None;
        }
        Some((fields.next()?, fields.next()?, fields.next()?))
    }).context("A branch de destino não está mais disponível.")?;
    ensure!(current == tip, "A branch de destino mudou desde o merge. Confira os commits antes de enviar.");
    ensure!(!remote.is_empty() && remote != "." && remote_ref.starts_with("refs/heads/"),
        "A branch de destino não acompanha uma branch remota. Nenhum push será feito aqui.");
    let url = value(dir, &["remote", "get-url", "--push", "--all", "--", remote])
        .context("O remoto configurado para a branch de destino não está disponível.")?;
    ensure!(url.lines().count() == 1, "O remoto tem mais de um endereço de push. Confira a configuração antes de enviar.");
    Ok(PushUpstream { remote: remote.to_owned(), reference: remote_ref.to_owned(), url })
}

impl MergePush {
    pub fn destination(&self) -> String {
        format!("{}/{}", self.upstream.remote, &self.upstream.reference["refs/heads/".len()..])
    }

    pub fn send(&self) -> Result<()> {
        checked_root(&self.root, &self.root, self.checkout_id)?;
        let upstream = push_target(&self.root, &self.local_ref, &self.tip)?;
        ensure!(upstream == self.upstream,
            "O upstream da branch de destino mudou desde o merge. Confira o remoto antes de enviar.");
        // Pin the approved commit even if the local branch moves after validation.
        // Explicit refs bypass push.default and remote.<name>.push; do not add tags or submodules.
        let refspec = format!("{}:{}", self.tip, upstream.reference);
        let no_mirror = format!("remote.{}.mirror=false", upstream.remote);
        output(git_globbing(&self.root), &[
            "-c", &no_mirror, "push", "--no-force", "--no-follow-tags", "--recurse-submodules=no",
            "--", &upstream.remote, &refspec,
        ])?;
        Ok(())
    }
}

fn checked_root(folder: &Path, shown_root: &Path, shown_id: super::CheckoutId) -> Result<PathBuf> {
    let paths = value(folder, &["rev-parse", "--show-toplevel", "--absolute-git-dir"])?;
    let (root, admin) = paths.split_once('\n').context("Git não identificou a worktree.")?;
    let root = PathBuf::from(root.trim_end_matches('\r'));
    ensure!(same_file::is_same_file(&root, shown_root)? && super::CheckoutId::read(Path::new(admin))? == shown_id,
        "O repositório da pasta selecionada mudou. Atualize o painel Git.");
    Ok(root)
}

/// Integrate only committed history into another local branch. The returned push is
/// a separate, optional operation; the merge itself never uses network transport.
pub(crate) fn merge_into(
    folder: &Path, shown_root: &Path, shown_id: super::CheckoutId, source: &str, target: &str,
) -> Result<MergeOutcome> {
    let _guard = super::checkout_guard(folder)?;
    let root = checked_root(folder, shown_root, shown_id)?;
    let (message, tip) = merge(&root, source, target)
        .map_err(|e| anyhow::anyhow!("Não foi possível fazer o merge local: {e:#}"))?;
    let push = (|| {
        let tip = tip.context("Confira a worktree de destino antes de fazer push.")?;
        let local_ref = format!("refs/heads/{target}");
        let upstream = push_target(&root, &local_ref, &tip)?;
        Ok::<_, anyhow::Error>(MergePush { root, checkout_id: shown_id, local_ref, tip, upstream })
    })().map_err(|error| error.to_string());
    Ok(MergeOutcome { message, push })
}

fn merge(dir: &Path, source: &str, target: &str) -> Result<(String, Option<String>)> {
    ensure!(source != target, "Escolha um destino diferente da branch de origem.");
    let source_ref = format!("refs/heads/{source}");
    let target_ref = format!("refs/heads/{target}");
    check_head(dir, &source_ref)?;
    let (from, into) = branch_tips(dir, &source_ref, &target_ref)?;
    let base = command_output(local_git(dir).args(["merge-base", &from, &into]))?;
    ensure!(base.status.code() != Some(1), "As branches não têm histórico em comum.");
    ensure!(base.status.success(), "Não foi possível comparar as branches: {}", String::from_utf8_lossy(&base.stderr).trim());
    let base = std::str::from_utf8(&base.stdout)?.trim_end();
    if base == from {
        return Ok((format!("{target} já contém os commits de {source}."), Some(into)));
    }
    let common = PathBuf::from(value(dir, &["rev-parse", "--path-format=absolute", "--git-common-dir"])?);
    let worktree = checkout(dir, &target_ref)?;
    if let Some(path) = worktree.as_deref() {
        check_worktree(path, &common, &target_ref)?;
    }
    let new = policy::merge_tip(dir, worktree.as_deref(), &from, &into, source, target, base == into)?;
    let (tx_dir, dest) = worktree.as_deref().map_or((dir, target_ref.as_str()), |w| (w, "HEAD"));
    let tx = Transaction::prepare(tx_dir, &source_ref, &from, dest, &into, &new)?;
    check_head(dir, &source_ref)?;
    let (current_source, current_target) = branch_tips(dir, &source_ref, &target_ref)?;
    ensure!(current_source == from && current_target == into,
        "As branches mudaram. Atualize o painel Git.");
    check_reserved(&common, &target_ref)?;
    ensure!(checkout(dir, &target_ref)? == worktree, "A worktree de destino mudou. Atualize o painel Git.");
    let cleanup_warning = if let Some(path) = worktree.as_deref() {
        check_worktree(path, &common, &target_ref)?;
        materialize::advance_files(path, &into, &new).with_context(|| format!(
            "Não foi possível atualizar a worktree de {target} em {} ({into} → {new})", path.display()))?
    } else { None };
    let warning = cleanup_warning.map(|message| format!(" {message}")).unwrap_or_default();
    if let Err(error) = tx.commit() {
        if let Some(path) = worktree.as_deref() {
            // The transaction is no longer holding locks. Another writer may
            // already own these files; never issue an unconditional rollback.
            bail!("{error}. Os arquivos e o índice em {} foram atualizados para {new}, mas a referência não foi confirmada. Se a branch em checkout ainda for {target}, HEAD for {into} e `git diff` e `git diff --cached {new}` estiverem vazios, finalize ali com `git update-ref HEAD {new} {into}`. Caso contrário, preserve as alterações locais e confira `git status`.{warning}",
                path.display());
        }
        return Err(error);
    }
    // External Git processes do not take Phoenix's coordination lock. Never
    // reset a checkout which appeared or moved around the publication.
    match checkout(dir, &target_ref) {
        Ok(None) if worktree.is_none() => (),
        Ok(Some(path)) if check_worktree(&path, &common, &target_ref).is_ok() => (),
        _ => return Ok((format!("O merge em {target} foi publicado, mas a worktree de destino mudou durante a operação. Confira `git status` nela antes de continuar; nenhum reset foi feito.{warning}"), None)),
    }
    Ok((format!("Merge local concluído: {source} → {target}.{warning}"), Some(new.into_owned())))
}

#[cfg(test)]
mod tests {
    use crate::repository::{Snapshot, checkout_guard, init, run, switch_branch, text};
    use anyhow::Result;
    use std::{fs, path::Path, sync::mpsc, thread, time::Duration};
    use tempfile::{TempDir, tempdir};

    pub(super) fn merge_into(dir: &Path, shown_root: &Path, source: &str, target: &str) -> Result<super::MergeOutcome> {
        let admin = text(shown_root, &["rev-parse", "--absolute-git-dir"])?;
        super::merge_into(dir, shown_root, super::super::CheckoutId::read(Path::new(&admin))?, source, target)
    }

    fn tracked_repo() -> Result<(TempDir, TempDir)> {
        let local = repo()?;
        let remote = tempdir()?;
        let dir = local.path();
        run(remote.path(), &["init", "--bare", "-b", "release"])?;
        run(dir, &["remote", "add", "origin", remote.path().to_str().unwrap()])?;
        run(dir, &["push", "-u", "origin", "main:release"])?;
        run(dir, &["push", "origin", "main:dev"])?;
        Ok((local, remote))
    }

    #[test]
    fn merge_push_sends_only_the_reviewed_destination_without_switching_worktrees() -> Result<()> {
        let (local, remote) = tracked_repo()?;
        let dev = local.path();
        let main = open_branch(dev, "main")?;
        let old = text(remote.path(), &["rev-parse", "refs/heads/release"])?;
        let new = commit_file(dev, "feature", "incoming")?;
        run(dev, &["config", "remote.origin.push", "refs/heads/dev:refs/heads/dev"])?;
        run(dev, &["config", "remote.origin.mirror", "true"])?;
        run(dev, &["config", "push.followTags", "true"])?;
        run(dev, &["tag", "-a", "local-tag", "-m", "local-only"])?;
        let result = merge_into(dev, dev, "dev", "main")?;
        assert_eq!(text(remote.path(), &["rev-parse", "refs/heads/release"])?, old);
        let push = result.push.expect("target has an upstream");
        assert_eq!(push.destination(), "origin/release");
        push.send()?;
        assert_eq!(text(remote.path(), &["rev-parse", "refs/heads/release"])?, new);
        assert_eq!(text(remote.path(), &["rev-parse", "refs/heads/dev"])?, old);
        assert!(text(remote.path(), &["show-ref", "--verify", "refs/tags/local-tag"]).is_err());
        assert_eq!(text(dev, &["branch", "--show-current"])?, "dev");
        assert_eq!(text(main.path(), &["branch", "--show-current"])?, "main");
        assert_eq!(text(dev, &["rev-parse", "refs/remotes/origin/release"])?, new);
        Ok(())
    }

    #[test]
    fn merge_push_refuses_changed_local_tip_or_upstream() -> Result<()> {
        let (local, remote) = tracked_repo()?;
        let dev = local.path();
        let before = run(remote.path(), &["show-ref"])?;
        commit_file(dev, "feature", "incoming")?;
        let push = merge_into(dev, dev, "dev", "main")?.push.expect("target has an upstream");
        run(dev, &["branch", "--set-upstream-to=origin/dev", "main"])?;
        assert!(push.send().unwrap_err().to_string().contains("upstream"));
        run(dev, &["branch", "--set-upstream-to=origin/release", "main"])?;
        run(dev, &["remote", "set-url", "--push", "origin", "."])?;
        assert!(push.send().unwrap_err().to_string().contains("upstream"));
        run(dev, &["config", "--unset", "remote.origin.pushurl"])?;
        run(dev, &["update-ref", "refs/heads/main", "refs/remotes/origin/release"])?;
        assert!(push.send().unwrap_err().to_string().contains("desde o merge"));
        assert_eq!(run(remote.path(), &["show-ref"])?, before);
        Ok(())
    }

    #[test]
    fn merge_push_does_not_force_over_a_remote_advance() -> Result<()> {
        let (local, remote) = tracked_repo()?;
        let dev = local.path();
        let other = open_branch(dev, "main")?;
        let advance = commit_file(other.path(), "remote-only", "advanced elsewhere")?;
        run(other.path(), &["push", "origin", "main:release"])?;
        run(other.path(), &["reset", "--hard", "HEAD^"])?;
        commit_file(dev, "feature", "incoming")?;
        let push = merge_into(dev, dev, "dev", "main")?.push.expect("target has an upstream");
        assert!(push.send().is_err());
        assert_eq!(text(remote.path(), &["rev-parse", "refs/heads/release"])?, advance);
        Ok(())
    }

    #[test]
    fn merge_without_a_target_upstream_stays_local() -> Result<()> {
        let local = repo()?;
        let dev = local.path();
        let incoming = commit_file(dev, "feature", "incoming")?;
        let result = merge_into(dev, dev, "dev", "main")?;
        assert!(result.push.unwrap_err().contains("não acompanha uma branch remota"));
        assert_eq!(text(dev, &["rev-parse", "refs/heads/main"])?, incoming);
        Ok(())
    }

    #[test]
    fn replacing_git_directory_invalidates_open_merge_even_at_same_path() -> Result<()> {
        let repo_a = repo()?;
        let repo_b = repo()?;
        let root = repo_a.path();
        let shown = Snapshot::load(root, None, false)?;
        commit_file(repo_b.path(), "another-file", "separate project")?;
        fs::rename(root.join(".git"), root.join("previous-admin"))?;
        fs::rename(repo_b.path().join(".git"), root.join(".git"))?;
        let before = run(root, &["show-ref"])?;
        let err = super::merge_into(root, &shown.root, shown.checkout_id, "dev", "main").unwrap_err();
        assert!(err.to_string().contains("repositório"));
        assert_eq!(run(root, &["show-ref"])?, before);
        Ok(())
    }

    pub(super) fn repo() -> Result<TempDir> {
        let repo = tempdir()?;
        let dir = repo.path();
        init(dir)?;
        run(dir, &["config", "user.name", "Test"])?;
        run(dir, &["config", "user.email", "test@example.invalid"])?;
        commit_file(dir, "base", "base")?;
        run(dir, &["switch", "-c", "dev"])?;
        Ok(repo)
    }

    pub(super) fn commit_file(dir: &Path, path: &str, contents: &str) -> Result<String> {
        fs::write(dir.join(path), contents)?;
        run(dir, &["add", "--", path])?;
        run(dir, &["commit", "-m", path])?;
        text(dir, &["rev-parse", "HEAD"])
    }

    pub(super) fn open_branch(dir: &Path, branch: &str) -> Result<TempDir> {
        let checkout = tempdir()?;
        run(dir, &["worktree", "add", checkout.path().to_str().unwrap(), branch])?;
        Ok(checkout)
    }

    fn index(dir: &Path) -> Result<Vec<u8>> {
        let path = text(dir, &["rev-parse", "--path-format=absolute", "--git-path", "index"])?;
        Ok(fs::read(path)?)
    }

    #[test]
    fn switch_in_linked_worktree_waits_for_repository_checkout_guard() -> Result<()> {
        let repo = repo()?;
        let root = repo.path();
        run(root, &["branch", "other", "main"])?;
        let linked = open_branch(root, "main")?;
        let path = linked.path();
        let guard = checkout_guard(root)?;
        thread::scope(|scope| -> Result<()> {
            let (started, ready) = mpsc::channel();
            let (finished, done) = mpsc::channel();
            scope.spawn(move || {
                started.send(()).unwrap();
                finished.send(switch_branch(path, "other", false)).unwrap();
            });
            ready.recv()?;
            let waiting = matches!(done.recv_timeout(Duration::from_millis(250)), Err(mpsc::RecvTimeoutError::Timeout));
            drop(guard);
            assert!(waiting, "switch must wait for the other worktree's merge");
            done.recv_timeout(Duration::from_secs(5))??;
            assert_eq!(text(path, &["branch", "--show-current"])?, "other");
            Ok(())
        })
    }

    #[test]
    fn fast_forward_updates_the_clean_linked_worktree_but_not_the_dirty_source() -> Result<()> {
        let repo = repo()?;
        let dir = repo.path();
        let target = open_branch(dir, "main")?;
        let tip = commit_file(dir, "file", "committed")?;
        fs::write(dir.join("file"), "staged")?;
        run(dir, &["add", "file"])?;
        fs::write(dir.join("file"), "unstaged")?;
        let index = fs::read(dir.join(".git/index"))?;
        let subfolder = dir.join("project");
        fs::create_dir(&subfolder)?;
        assert!(merge_into(&subfolder, target.path(), "dev", "main").is_err());
        assert_ne!(text(target.path(), &["rev-parse", "HEAD"])?, tip);
        merge_into(&subfolder, dir, "dev", "main")?;
        assert_eq!(text(target.path(), &["rev-parse", "HEAD"])?, tip);
        assert_eq!(text(target.path(), &["symbolic-ref", "HEAD"])?, "refs/heads/main");
        assert_eq!(fs::read(target.path().join("file"))?, b"committed");
        assert!(run(target.path(), &["status", "--porcelain"])?.is_empty());
        assert_eq!(text(dir, &["symbolic-ref", "HEAD"])?, "refs/heads/dev");
        assert_eq!(fs::read(dir.join("file"))?, b"unstaged");
        assert_eq!(fs::read(dir.join(".git/index"))?, index);
        Ok(())
    }

    #[test]
    fn divergent_merge_from_linked_to_primary_has_both_parents_and_is_idempotent() -> Result<()> {
        let repo = repo()?;
        let main = repo.path();
        run(main, &["switch", "main"])?;
        let target_tip = commit_file(main, "target-only", "preserved")?;
        let linked = open_branch(main, "dev")?;
        let dev = linked.path();
        let source_tip = commit_file(dev, "source-only", "integrated")?;
        merge_into(dev, dev, "dev", "main")?;
        assert_eq!(text(main, &["show", "-s", "--format=%P", "HEAD"])?, format!("{target_tip} {source_tip}"));
        assert_eq!(text(main, &["rev-parse", "dev"])?, source_tip);
        assert_eq!(fs::read(main.join("target-only"))?, b"preserved");
        assert_eq!(fs::read(main.join("source-only"))?, b"integrated");
        assert!(run(main, &["status", "--porcelain"])?.is_empty());
        assert!(!dev.join("target-only").exists());
        let refs = run(main, &["show-ref"])?;
        assert!(merge_into(dev, dev, "dev", "main")?.message.contains("já contém"));
        assert_eq!(run(main, &["show-ref"])?, refs);
        Ok(())
    }

    #[test]
    fn conflicting_commits_leave_both_worktrees_indices_and_refs_intact() -> Result<()> {
        let repo = repo()?;
        let dev = repo.path();
        let checkout = open_branch(dev, "main")?;
        let main = checkout.path();
        commit_file(main, "base", "main")?;
        commit_file(dev, "base", "dev")?;
        fs::write(dev.join("base"), "local edit")?;
        let refs = run(dev, &["show-ref", "--head"])?;
        let trees = run(dev, &["worktree", "list", "--porcelain", "-z"])?;
        let before = (index(main)?, index(dev)?);
        let error = merge_into(dev, dev, "dev", "main").unwrap_err().to_string();
        assert!(error.contains("Conflito") && error.contains("base"), "{error}");
        assert_eq!(run(dev, &["show-ref", "--head"])?, refs);
        assert_eq!(run(dev, &["worktree", "list", "--porcelain", "-z"])?, trees);
        assert_eq!((index(main)?, index(dev)?), before);
        assert_eq!(fs::read(main.join("base"))?, b"main");
        assert_eq!(fs::read(dev.join("base"))?, b"local edit");
        for worktree in [main, dev] {
            let state = text(worktree, &["rev-parse", "--path-format=absolute", "--git-path", "MERGE_HEAD"])?;
            assert!(!Path::new(&state).exists());
        }
        Ok(())
    }

    #[test]
    fn untracked_and_ignored_obstructions_are_not_overwritten() -> Result<()> {
        let repo = repo()?;
        let dev = repo.path();
        let checkout = open_branch(dev, "main")?;
        let main = checkout.path();
        commit_file(dev, "cache", "incoming file")?;
        let refs = run(main, &["show-ref"])?;
        let before = index(main)?;
        fs::write(main.join("cache"), "untracked file")?;
        assert!(merge_into(dev, dev, "dev", "main").unwrap_err().to_string().contains("colisão"));
        assert_eq!(fs::read(main.join("cache"))?, b"untracked file");
        fs::remove_file(main.join("cache"))?;
        fs::write(dev.join(".git/info/exclude"), "cache/\n")?;
        fs::create_dir(main.join("cache"))?;
        fs::write(main.join("cache/user-data"), "ignored file")?;
        assert!(run(main, &["status", "--porcelain"])?.is_empty());
        assert!(merge_into(dev, dev, "dev", "main").unwrap_err().to_string().contains("colisão"));
        assert_eq!(fs::read(main.join("cache/user-data"))?, b"ignored file");
        assert_eq!(index(main)?, before);
        assert_eq!(run(main, &["show-ref"])?, refs);
        Ok(())
    }

    #[test]
    fn dirty_or_busy_destination_keeps_its_commit_and_files() -> Result<()> {
        let repo = repo()?;
        let dev = repo.path();
        let checkout = open_branch(dev, "main")?;
        let main = checkout.path();
        let initial = text(main, &["rev-parse", "HEAD"])?;
        commit_file(dev, "incoming", "new")?;
        fs::write(main.join("base"), "draft")?;
        for staged in [false, true] {
            if staged { run(main, &["add", "base"])?; }
            let before = index(main)?;
            assert!(merge_into(dev, dev, "dev", "main").unwrap_err().to_string().contains("alterações locais"));
            assert_eq!(index(main)?, before);
            assert_eq!(fs::read(main.join("base"))?, b"draft");
            assert!(!main.join("incoming").exists());
            assert_eq!(text(main, &["rev-parse", "HEAD"])?, initial);
        }
        run(main, &["restore", "--worktree", "--staged", "base"])?;
        run(dev, &["branch", "empty", "main"])?;
        let other = open_branch(dev, "empty")?;
        run(other.path(), &["commit", "--allow-empty", "-m", "empty"])?;
        run(main, &["merge", "--no-commit", "--no-ff", "empty"])?;
        assert!(run(main, &["status", "--porcelain"])?.is_empty());
        assert!(merge_into(dev, dev, "dev", "main").unwrap_err().to_string().contains("andamento"));
        assert_eq!(text(main, &["rev-parse", "HEAD"])?, initial);
        assert!(!main.join("incoming").exists());
        Ok(())
    }

    #[test]
    fn only_exact_local_branches_and_expected_head_can_be_merged() -> Result<()> {
        let repo = repo()?;
        let dev = repo.path();
        let tip = commit_file(dev, "incoming", "new")?;
        run(dev, &["update-ref", "refs/remotes/origin/remote-only", "main"])?;
        run(dev, &["symbolic-ref", "refs/heads/alias", "refs/heads/main"])?;
        let snapshot = Snapshot::load(dev, None, false)?;
        assert!(snapshot.branches.iter().any(|name| name == "alias"));
        let branches = snapshot.merge_targets;
        assert!(branches.iter().any(|name| name == "main"));
        assert!(!branches.iter().any(|name| name == "alias"));
        let refs = run(dev, &["show-ref"])?;
        for (source, target) in [("dev", "dev"), ("dev", "origin/remote-only"), ("dev", "alias"),
                                 ("dev", "main~0"), ("main", "dev"), ("dev", "*")] {
            assert!(merge_into(dev, dev, source, target).is_err());
        }
        run(dev, &["switch", "--detach", "dev"])?;
        assert!(merge_into(dev, dev, "dev", "main").is_err());
        assert_eq!(run(dev, &["show-ref"])?, refs);
        run(dev, &["switch", "dev"])?;
        merge_into(dev, dev, "dev", "main")?;
        assert_eq!(text(dev, &["rev-parse", "main"])?, tip);
        assert_ne!(text(dev, &["rev-parse", "origin/remote-only"])?, tip);
        Ok(())
    }

    #[test]
    fn concurrent_target_ref_lock_does_not_advance_worktree_files_or_index() -> Result<()> {
        let repo = repo()?;
        let dev = repo.path();
        let checkout = open_branch(dev, "main")?;
        let main = checkout.path();
        commit_file(dev, "incoming", "new")?;
        let refs = run(dev, &["show-ref"])?;
        let before = index(main)?;
        fs::write(dev.join(".git/refs/heads/main.lock"), "another writer")?;
        assert!(merge_into(dev, dev, "dev", "main").is_err());
        assert_eq!(run(dev, &["show-ref"])?, refs);
        assert_eq!(index(main)?, before);
        assert!(!main.join("incoming").exists());
        assert_eq!(fs::read(dev.join(".git/refs/heads/main.lock"))?, b"another writer");
        Ok(())
    }

    #[test]
    fn a_branch_reserved_by_a_detached_rebase_cannot_be_advanced() -> Result<()> {
        let repo = repo()?;
        let dir = repo.path();
        let checkout = open_branch(dir, "main")?;
        let main = checkout.path();
        let original = commit_file(main, "mine", "original")?;
        commit_file(dir, "incoming", "source")?;
        assert!(run(main, &["rebase", "--force-rebase", "--exec", "exit 1", "HEAD~1"]).is_err());
        assert!(run(main, &["symbolic-ref", "-q", "HEAD"]).is_err());
        let before = index(main)?;
        let error = merge_into(dir, dir, "dev", "main").unwrap_err().to_string();
        assert!(error.contains("rebase"), "{error}");
        assert_eq!(text(dir, &["rev-parse", "main"])?, original);
        assert_eq!(index(main)?, before);
        assert!(!main.join("incoming").exists());
        Ok(())
    }

    #[test]
    fn a_populated_submodule_is_not_abandoned_or_overwritten() -> Result<()> {
        let repo = repo()?;
        let dev = repo.path();
        let nested = repo.path().join("setup");
        fs::create_dir(&nested)?;
        init(&nested)?;
        run(&nested, &["config", "user.name", "Test"])?;
        run(&nested, &["config", "user.email", "test@example.invalid"])?;
        let sub_tip = commit_file(&nested, "valuable", "content")?;
        run(dev, &["-c", "protocol.file.allow=always", "submodule", "add", nested.to_str().unwrap(), "component"])?;
        run(dev, &["commit", "-m", "include component"])?;
        run(dev, &["branch", "-f", "main", "dev"])?;
        let checkout = open_branch(dev, "main")?;
        let main = checkout.path();
        run(main, &["-c", "protocol.file.allow=always", "submodule", "update", "--init"])?;
        run(dev, &["rm", "-f", "component"])?;
        run(dev, &["commit", "-m", "remove component"])?;
        let refs = run(dev, &["show-ref"])?;
        let before = index(main)?;
        assert!(merge_into(dev, dev, "dev", "main").unwrap_err().to_string().contains("submódulo"));
        assert_eq!(text(&main.join("component"), &["rev-parse", "HEAD"])?, sub_tip);
        assert_eq!(fs::read(main.join("component/valuable"))?, b"content");
        assert_eq!(index(main)?, before);
        assert_eq!(run(dev, &["show-ref"])?, refs);
        Ok(())
    }

    #[test]
    fn source_and_target_are_revalidated_after_the_conflict_check() -> Result<()> {
        // A real custom merge driver gives an external Git writer a
        // deterministic turn between object computation and ref publication.
        for (action, moved, expect_checkout) in [
            ("git update-ref refs/heads/main HEAD~1", "main", false),
            ("git update-ref refs/heads/dev HEAD~1", "dev", false),
            ("git worktree add --quiet late main", "", true),
        ] {
            let repo = repo()?;
            let dir = repo.path();
            run(dir, &["switch", "main"])?;
            let initial = text(dir, &["rev-parse", "HEAD"])?;
            let main = commit_file(dir, "base", "target")?;
            run(dir, &["switch", "dev"])?;
            let dev = commit_file(dir, "base", "source")?;
            fs::write(dir.join(".git/info/attributes"), "base merge=concurrent\n")?;
            run(dir, &["config", "merge.concurrent.driver", action])?;
            let before = index(dir)?;
            assert!(merge_into(dir, dir, "dev", "main").is_err());
            assert_eq!(&text(dir, &["rev-parse", "main"])?, if moved == "main" { &initial } else { &main });
            assert_eq!(&text(dir, &["rev-parse", "dev"])?, if moved == "dev" { &initial } else { &dev });
            assert_eq!(index(dir)?, before);
            assert_eq!(fs::read(dir.join("base"))?, b"source");
            if expect_checkout {
                assert_eq!(fs::read(dir.join("late/base"))?, b"target");
                assert!(run(&dir.join("late"), &["status", "--porcelain"])?.is_empty());
            }
        }
        Ok(())
    }
}
