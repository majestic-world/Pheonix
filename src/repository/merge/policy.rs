use super::{local_git, value};
use crate::{chat::process::command_output, repository::output};
use anyhow::{Context, Result, bail, ensure};
use std::{borrow::Cow, io::Write, path::Path, process::Command};
use tempfile::{Builder, TempPath};

#[derive(Clone, Copy, PartialEq, Eq)]
enum FastForward { Allow, Only, Never }

struct Policy {
    ff: FastForward,
    verify: bool,
    sign: bool,
}

fn config_matches(dir: &Path, args: &[&str]) -> Result<Vec<u8>> {
    let out = command_output(local_git(dir).args(["config", "-z"]).args(args))?;
    // Exit 1 with no output means no matching key, not a failed config read.
    ensure!(out.status.success() || (out.status.code() == Some(1) && out.stdout.is_empty() && out.stderr.is_empty()),
        "Não foi possível ler a configuração do Git: {}", String::from_utf8_lossy(&out.stderr).trim());
    Ok(out.stdout)
}

impl Policy {
    fn read(dir: &Path, target: &str, target_checked_out: bool) -> Result<Self> {
        let mut policy = Self { ff: FastForward::Allow, verify: false, sign: false };
        // Let Git normalize booleans, including implicit true and numeric aliases.
        // Entries arrive in config precedence order (worktree after repository).
        let settings = config_matches(dir, &["--type=bool-or-str", "--get-regexp",
            r"^(merge\.(ff|verifysignatures)|commit\.gpgsign)$"])?;
        for entry in std::str::from_utf8(&settings)?.split_terminator('\0') {
            let (key, val) = entry.split_once('\n').context("Resposta inválida de git config.")?;
            match (key, val) {
                ("merge.ff", "true") => policy.ff = FastForward::Allow,
                ("merge.ff", "false") => policy.ff = FastForward::Never,
                ("merge.ff", "only") => policy.ff = FastForward::Only,
                ("merge.verifysignatures", "true" | "false") => policy.verify = val == "true",
                ("commit.gpgsign", "true" | "false") => policy.sign = val == "true",
                _ => bail!("Configuração de merge inválida: {key}={val}."),
            }
        }
        let key = format!("branch.{target}.mergeoptions");
        // Unmatched includeIf declarations are visible even though Git skips
        // their contents. Inspect included configs too: an onbranch rule can
        // introduce a target policy or override a shared policy on the source.
        let pattern = if target_checked_out { r"^branch\..+\.mergeoptions$" }
            else { r"^(branch\..+\.mergeoptions|includeif\.onbranch:.*\.path)$" };
        let branches = config_matches(dir, &["--includes", "--get-regexp", pattern])?;
        let mut options = "";
        for entry in branches.split(|&c| c == 0) {
            let mut fields = entry.splitn(2, |&c| c == b'\n');
            let name = fields.next().unwrap_or_default();
            ensure!(!name.starts_with(b"includeif."), "A configuração usa includeIf.onbranch. Abra {target} em uma worktree limpa para aplicar a política correta antes de fazer merge.");
            if name == key.as_bytes() {
                // A bare mergeOptions key is an error in git merge, not an empty option list.
                options = std::str::from_utf8(fields.next().with_context(|| format!("Falta o valor de {key}."))?)?;
            }
        }
        // Git interprets branch options after the general policy. Only implement
        // options with the exact same effect here; never drop an unknown option.
        for option in options.split_ascii_whitespace() {
            match option {
                "--ff" => policy.ff = FastForward::Allow,
                "--no-ff" => policy.ff = FastForward::Never,
                "--ff-only" => policy.ff = FastForward::Only,
                "--verify-signatures" => policy.verify = true,
                "-S" | "--gpg-sign" => policy.sign = true,
                _ => bail!("O merge local não suporta a opção {option} em {key}. Use o Git diretamente."),
            }
        }
        Ok(policy)
    }
}

pub(super) fn merge_tip<'a>(
    dir: &Path, checkout: Option<&Path>, from: &'a str, into: &str, source: &str, target: &str, can_ff: bool,
) -> Result<Cow<'a, str>> {
    let dir = checkout.unwrap_or(dir);
    let policy = Policy::read(dir, target, checkout.is_some())?;
    ensure!(can_ff || policy.ff != FastForward::Only,
        "{target} exige fast-forward, mas divergiu de {source}.");
    if policy.verify {
        // verify-commit's default trust threshold is lower than git merge's.
        let trust = value(dir, &["config", "--default", "marginal", "--get", "gpg.minTrustLevel"])?;
        let out = command_output(local_git(dir).args(["-c", &format!("gpg.minTrustLevel={trust}"),
            "verify-commit", "--raw", from]))?;
        // Recent Git accepts EXPKEYSIG in verify-commit, but not in merge.
        ensure!(out.status.success() && !out.stderr.split(|&b| b == b'\n')
            .any(|line| line.starts_with(b"[GNUPG:] EXPKEYSIG ")),
            "Não foi possível validar a assinatura de {source} ({from}): {}",
            String::from_utf8_lossy(&out.stderr).trim());
    }
    if can_ff && policy.ff != FastForward::Never {
        return Ok(Cow::Borrowed(from));
    }
    let tree = if can_ff {
        format!("{from}^{{tree}}")
    } else {
        merged_tree(dir, from, into, source, target)?
    };
    let mut cmd = local_git(dir);
    let _wrapper = if policy.sign { noninteractive_signer(dir, &mut cmd)? } else { None };
    cmd.arg("commit-tree");
    if policy.sign { cmd.arg("-S"); }
    let oid = output(cmd, &[&tree, "-p", into, "-p", from, "-m", &format!("Merge de {source} em {target}")])
        .context("Não foi possível criar o commit de merge")?;
    let mut oid = String::from_utf8(oid)?;
    oid.truncate(oid.trim_end_matches(['\r', '\n']).len());
    Ok(Cow::Owned(oid))
}

fn merged_tree(dir: &Path, from: &str, into: &str, source: &str, target: &str) -> Result<String> {
    // The global option (unlike only setting GIT_ATTR_SOURCE) makes old Git
    // explicitly fail instead of silently using the launching checkout's files.
    let out = command_output(local_git(dir).args([
        &format!("--attr-source={into}"), "merge-tree", "--write-tree", "--name-only", "--no-messages", "-z", into, from,
    ]))?;
    let mut fields = out.stdout.split(|&c| c == 0);
    let tree = fields.next().context("O Git não retornou a árvore de merge.")?;
    if out.status.code() == Some(1) {
        let paths: Vec<_> = fields.take_while(|f| !f.is_empty()).take(5).map(String::from_utf8_lossy).collect();
        let detail = if paths.is_empty() { String::new() } else { format!(": {}", paths.join(", ")) };
        bail!("Conflito ao integrar {source} em {target}{detail}. Nenhuma branch foi alterada.");
    }
    ensure!(out.status.success(), "Não foi possível calcular o merge com os atributos de {target} (requer Git 2.43 ou mais recente): {}",
        String::from_utf8_lossy(&out.stderr).trim());
    Ok(std::str::from_utf8(tree)?.to_owned())
}

fn noninteractive_signer(dir: &Path, cmd: &mut Command) -> Result<Option<TempPath>> {
    cmd.env("SSH_ASKPASS_REQUIRE", "never");
    let format = value(dir, &["config", "--default", "openpgp", "--get", "gpg.format"])?;
    let (key, pattern, default_program) = match format.as_str() {
        "ssh" => return Ok(None),
        "openpgp" => ("gpg.openpgp.program", r"^gpg\.(openpgp\.)?program$", "gpg"),
        "x509" => ("gpg.x509.program", r"^gpg\.x509\.program$", "gpgsm"),
        _ => bail!("Formato de assinatura não suportado: {format}."),
    };
    // Git accepts only an executable in gpg.*.program, not extra arguments.
    // Preserve its configured signer (including the historical gpg.program
    // alias in config order), and refuse to open pinentry on the desktop.
    let programs = config_matches(dir, &["--type=path", "--get-regexp", pattern])?;
    let program = if programs.is_empty() { default_program } else {
        std::str::from_utf8(&programs)?.split_terminator('\0').next_back()
            .and_then(|entry| entry.split_once('\n')).map(|(_, v)| v).context("Assinador inválido.")?
    };
    let mut wrapper = Builder::new().prefix("phoenix-gpg-").suffix(".sh").tempfile()?;
    wrapper.write_all(b"#!/bin/sh\nexec \"$PHOENIX_GPG_SIGNER\" --batch --no-tty --pinentry-mode error \"$@\"\n")?;
    let wrapper = wrapper.into_temp_path();
    cmd.env("PHOENIX_GPG_SIGNER", program).arg("-c").arg(format!("{key}={}", wrapper.display()));
    Ok(Some(wrapper))
}

#[cfg(test)]
mod tests {
    use super::super::tests::{commit_file, merge_into, open_branch, repo};
    use crate::repository::{run, text};
    use anyhow::Result;
    use std::fs;
    use tempfile::tempdir;

    #[test]
    fn destination_commit_supplies_merge_attributes_even_without_a_checkout() -> Result<()> {
        let repo = repo()?;
        let dir = repo.path();
        run(dir, &["switch", "main"])?;
        commit_file(dir, ".gitattributes", "base merge=union\n")?;
        commit_file(dir, "base", "target\n")?;
        run(dir, &["switch", "dev"])?;
        commit_file(dir, "base", "source\n")?;
        fs::write(dir.join(".gitattributes"), "base -merge\n")?;
        merge_into(dir, dir, "dev", "main")?;
        assert_eq!(text(dir, &["show", "main:base"])?, "target\nsource");
        assert_eq!(fs::read(dir.join(".gitattributes"))?, b"base -merge\n");
        Ok(())
    }

    #[test]
    fn unchecked_destination_refuses_nested_branch_conditional_policies() -> Result<()> {
        let repo = repo()?;
        let dir = repo.path();
        let old = text(dir, &["rev-parse", "main"])?;
        commit_file(dir, "source", "new")?;
        let config = tempdir()?;
        let nested = config.path().join("nested");
        let rules = config.path().join("rules");
        run(dir, &["config", "merge.verifySignatures", "false"])?;
        run(dir, &["config", "include.path", nested.to_str().unwrap()])?;
        for (branch, default, override_) in [("main", "false", "true"), ("dev", "true", "false")] {
            run(dir, &["config", "merge.verifySignatures", default])?;
            fs::write(&nested, format!("[includeIf \"onbranch:{branch}\"]\n\tpath = rules\n"))?;
            fs::write(&rules, format!("[merge]\n\tverifySignatures = {override_}\n"))?;
            let error = merge_into(dir, dir, "dev", "main").unwrap_err();
            assert!(format!("{error:#}").contains("onbranch"), "{error:#}");
            assert_eq!(text(dir, &["rev-parse", "main"])?, old);
        }
        let _linked = open_branch(dir, "main")?;
        let error = merge_into(dir, dir, "dev", "main").unwrap_err();
        assert!(format!("{error:#}").contains("assinatura"), "{error:#}");
        assert_eq!(text(dir, &["rev-parse", "main"])?, old);
        Ok(())
    }

    #[test]
    fn destination_verification_refuses_unsigned_fast_forward_before_writing_files() -> Result<()> {
        let repo = repo()?;
        let dir = repo.path();
        let wt = open_branch(dir, "main")?;
        let dest = wt.path();
        let old = text(dest, &["rev-parse", "HEAD"])?;
        commit_file(dir, "source", "new")?;
        run(dir, &["config", "extensions.worktreeConfig", "true"])?;
        run(dest, &["config", "--worktree", "merge.verifySignatures", "true"])?;
        let error = merge_into(dir, dir, "dev", "main").unwrap_err();
        assert!(format!("{error:#}").contains("assinatura"), "{error:#}");
        assert_eq!(text(dest, &["rev-parse", "HEAD"])?, old);
        assert!(!dest.join("source").exists());
        Ok(())
    }

    #[test]
    fn ff_only_and_unsupported_destination_branch_options_do_not_publish() -> Result<()> {
        let repo = repo()?;
        let dir = repo.path();
        run(dir, &["switch", "main"])?;
        let old = commit_file(dir, "target", "target")?;
        run(dir, &["switch", "dev"])?;
        commit_file(dir, "source", "source")?;
        run(dir, &["config", "merge.ff", "only"])?;
        let error = merge_into(dir, dir, "dev", "main").unwrap_err();
        assert!(format!("{error:#}").contains("fast-forward"), "{error:#}");
        assert_eq!(text(dir, &["rev-parse", "main"])?, old);
        run(dir, &["config", "merge.ff", "true"])?;
        run(dir, &["config", "branch.main.mergeOptions", "--no-commit"])?;
        let error = merge_into(dir, dir, "dev", "main").unwrap_err();
        assert!(format!("{error:#}").contains("--no-commit"), "{error:#}");
        assert_eq!(text(dir, &["rev-parse", "main"])?, old);
        Ok(())
    }

    #[test]
    fn signing_failure_does_not_fall_back_to_an_unsigned_commit_or_fast_forward() -> Result<()> {
        let repo = repo()?;
        let dir = repo.path();
        let old = text(dir, &["rev-parse", "main"])?;
        commit_file(dir, "source", "source")?;
        run(dir, &["config", "branch.main.mergeOptions", "--no-ff"])?;
        run(dir, &["config", "commit.gpgSign", "true"])?;
        run(dir, &["config", "gpg.openpgp.program", "missing-test-signer"])?;
        let error = merge_into(dir, dir, "dev", "main").unwrap_err();
        assert!(format!("{error:#}").contains("missing-test-signer"), "{error:#}");
        assert_eq!(text(dir, &["rev-parse", "main"])?, old);
        Ok(())
    }

    #[test]
    fn signed_no_ff_merge_uses_the_destination_identity_and_trust_policy() -> Result<()> {
        let repo = repo()?;
        let dir = repo.path();
        let wt = open_branch(dir, "main")?;
        let dest = wt.path();
        let keys = tempdir()?;
        let key = keys.path().join("test-key");
        let signers = keys.path().join("signers");
        // Run the key generator supplied with Git for Windows; never consult an agent or ask for a passphrase.
        run(dir, &["-c", "alias.test-key=!ssh-keygen -q -t ed25519 -N '' -f", "test-key", key.to_str().unwrap()])?;
        fs::write(&signers, format!("tester {}", fs::read_to_string(key.with_extension("pub"))?))?;
        run(dir, &["config", "extensions.worktreeConfig", "true"])?;
        run(dir, &["config", "gpg.format", "ssh"])?;
        run(dir, &["config", "user.signingKey", key.to_str().unwrap()])?;
        run(dir, &["config", "commit.gpgSign", "true"])?;
        let old = text(dest, &["rev-parse", "HEAD"])?;
        let tip = commit_file(dir, "source", "integrated")?;
        run(dest, &["config", "--worktree", "user.name", "Target User"])?;
        run(dest, &["config", "--worktree", "gpg.ssh.allowedSignersFile", signers.to_str().unwrap()])?;
        run(dest, &["config", "--worktree", "merge.verifySignatures", "true"])?;
        run(dest, &["config", "--worktree", "merge.ff", "false"])?;
        // SSH gives a listed signer "fully" trusted status, not "ultimate".
        run(dest, &["config", "--worktree", "gpg.minTrustLevel", "ultimate"])?;
        let error = merge_into(dir, dir, "dev", "main").unwrap_err();
        assert!(format!("{error:#}").contains("assinatura"), "{error:#}");
        assert_eq!(text(dest, &["rev-parse", "HEAD"])?, old);
        run(dest, &["config", "--worktree", "--unset", "gpg.minTrustLevel"])?;
        merge_into(dir, dir, "dev", "main")?;
        assert_eq!(text(dest, &["show", "-s", "--format=%P%n%cn%n%G?", "HEAD"])?, format!("{old} {tip}\nTarget User\nG"));
        Ok(())
    }
}
