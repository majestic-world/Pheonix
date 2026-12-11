use super::super::tests::merge_into;
use crate::repository::{init, run, text};
use anyhow::Result;
use std::{fs, os::windows::fs::OpenOptionsExt, path::Path, thread, time::{Duration, Instant}};
use tempfile::{TempDir, tempdir};

fn branches() -> Result<(TempDir, TempDir)> {
    let dev = tempdir()?;
    let main = tempdir()?;
    init(dev.path())?;
    run(dev.path(), &["config", "user.name", "Test"])?;
    run(dev.path(), &["config", "user.email", "test@example.invalid"])?;
    run(dev.path(), &["commit", "--allow-empty", "-m", "initial"])?;
    run(dev.path(), &["switch", "-c", "dev"])?;
    run(dev.path(), &["worktree", "add", main.path().to_str().unwrap(), "main"])?;
    Ok((dev, main))
}

fn commit(dir: &Path) -> Result<()> {
    run(dir, &["add", "-A"])?;
    run(dir, &["commit", "-m", "files"])?;
    Ok(())
}

#[test]
fn merged_tree_cannot_alias_file_or_directory_components() -> Result<()> {
    for (ours, theirs) in [("Config", "config"), ("Lib/mine", "lib/theirs"), ("Doc", "doc/page")] {
        let (dev, main) = branches()?;
        for (root, path) in [(main.path(), ours), (dev.path(), theirs)] {
            let file = root.join(path);
            fs::create_dir_all(file.parent().unwrap())?;
            fs::write(file, path)?;
            commit(root)?;
        }
        let tip = text(main.path(), &["rev-parse", "HEAD"])?;
        let error = merge_into(dev.path(), dev.path(), "dev", "main").unwrap_err().to_string();
        assert!(error.contains("colisão"), "{error}");
        assert_eq!(text(main.path(), &["rev-parse", "HEAD"])?, tip);
        assert_eq!(fs::read_to_string(main.path().join(ours))?, ours);
        assert!(run(main.path(), &["status", "--porcelain"])?.is_empty());
    }
    Ok(())
}

#[test]
fn case_only_rename_changes_both_component_spellings() -> Result<()> {
    let (dev, main) = branches()?;
    fs::create_dir(main.path().join("lower"))?;
    fs::write(main.path().join("lower/name"), "preserved")?;
    commit(main.path())?;
    run(dev.path(), &["merge", "--ff-only", "main"])?;
    run(dev.path(), &["mv", "lower", "temporary"])?;
    run(dev.path(), &["mv", "temporary", "LOWER"])?;
    run(dev.path(), &["mv", "LOWER/name", "LOWER/NAME"])?;
    run(dev.path(), &["commit", "-m", "case only"])?;
    merge_into(dev.path(), dev.path(), "dev", "main")?;
    let actual = fs::canonicalize(main.path().join("lower/name"))?;
    assert_eq!(actual.file_name().unwrap().to_str(), Some("NAME"));
    assert_eq!(actual.parent().unwrap().file_name().unwrap().to_str(), Some("LOWER"));
    assert_eq!(fs::read(actual)?, b"preserved");
    assert!(run(main.path(), &["status", "--porcelain"])?.is_empty());
    Ok(())
}

#[test]
fn windows_delete_denied_restores_earlier_removals_and_keeps_index_and_ref() -> Result<()> {
    let (dev, main) = branches()?;
    for name in ["a-first", "z-locked"] { fs::write(main.path().join(name), name)?; }
    commit(main.path())?;
    run(dev.path(), &["merge", "--ff-only", "main"])?;
    run(dev.path(), &["rm", "a-first", "z-locked"])?;
    run(dev.path(), &["commit", "-m", "remove both"])?;
    let old = text(main.path(), &["rev-parse", "HEAD"])?;
    let _reader = fs::File::options().read(true).share_mode(1).open(main.path().join("z-locked"))?;
    let error = merge_into(dev.path(), dev.path(), "dev", "main").unwrap_err().to_string();
    assert!(error.contains("z-locked"), "{error}");
    assert_eq!(fs::read(main.path().join("a-first"))?, b"a-first");
    assert_eq!(fs::read(main.path().join("z-locked"))?, b"z-locked");
    assert_eq!(text(main.path(), &["rev-parse", "HEAD"])?, old);
    assert!(run(main.path(), &["status", "--porcelain"])?.is_empty());
    Ok(())
}

fn sh_path(path: &Path) -> String {
    format!("'{}'", path.to_string_lossy().replace('\\', "/").replace('\'', "'\\''"))
}

#[test]
fn ignored_file_created_during_checkout_is_preserved_and_earlier_updates_are_reversed() -> Result<()> {
    let (dev, main) = branches()?;
    fs::write(main.path().join("a"), "old")?;
    commit(main.path())?;
    run(dev.path(), &["merge", "--ff-only", "main"])?;
    fs::write(dev.path().join("a"), "incoming")?;
    fs::write(dev.path().join("z"), "tracked")?;
    commit(dev.path())?;
    fs::write(dev.path().join(".git/info/exclude"), "z\n")?;
    fs::write(dev.path().join(".git/info/attributes"), "a filter=late\n")?;
    run(dev.path(), &["config", "filter.late.smudge", &format!("printf ignored > {}; cat", sh_path(&main.path().join("z")))])?;
    let old = text(main.path(), &["rev-parse", "HEAD"])?;
    let error = merge_into(dev.path(), dev.path(), "dev", "main").unwrap_err().to_string();
    assert!(error.contains("z") && error.contains("colisão"), "{error}");
    assert_eq!(fs::read(main.path().join("z"))?, b"ignored");
    assert_eq!(fs::read(main.path().join("a"))?, b"old");
    assert!(run(main.path(), &["status", "--porcelain"])?.is_empty());
    assert_eq!(text(main.path(), &["rev-parse", "HEAD"])?, old);
    assert_eq!(text(main.path(), &["show", ":a"])?, "old");
    Ok(())
}

#[test]
fn concurrent_edit_in_a_displaced_name_survives_recovery_alongside_the_original() -> Result<()> {
    let (dev, main) = branches()?;
    fs::write(main.path().join("a"), "old")?;
    commit(main.path())?;
    run(dev.path(), &["merge", "--ff-only", "main"])?;
    fs::write(dev.path().join("a"), "new")?;
    commit(dev.path())?;
    let target = sh_path(&main.path().join("a"));
    fs::write(dev.path().join(".git/info/attributes"), "a filter=late\n")?;
    run(dev.path(), &["config", "filter.late.clean", &format!("test -e {target} || printf draft > {target}; cat")])?;
    let old = text(main.path(), &["rev-parse", "HEAD"])?;
    let error = merge_into(dev.path(), dev.path(), "dev", "main").unwrap_err().to_string();
    assert!(error.contains("parcial") && error.contains("\"a\""), "{error}");
    assert_eq!(fs::read(main.path().join("a"))?, b"draft");
    let backup = error.split_once("Cópias em ").unwrap().1.split_once(". Preserve").unwrap().0;
    assert_eq!(fs::read(Path::new(backup).join("original/a"))?, b"old");
    assert_eq!(text(main.path(), &["rev-parse", "HEAD"])?, old);
    assert_eq!(text(main.path(), &["show", ":a"])?, "old");
    Ok(())
}

#[test]
fn vendored_directory_becomes_an_empty_gitlink_and_populated_ignored_gitlink_is_protected() -> Result<()> {
    let (dev, main) = branches()?;
    fs::create_dir_all(main.path().join("component/lib"))?;
    fs::write(main.path().join("component/lib/code"), "vendor")?;
    commit(main.path())?;
    run(dev.path(), &["merge", "--ff-only", "main"])?;
    let nested = tempdir()?;
    init(nested.path())?;
    run(nested.path(), &["-c", "user.name=Test", "-c", "user.email=a@b.test", "commit", "--allow-empty", "-m", "first"])?;
    run(dev.path(), &["rm", "-r", "component"])?;
    run(dev.path(), &["-c", "protocol.file.allow=always", "submodule", "add", nested.path().to_str().unwrap(), "component"])?;
    run(dev.path(), &["commit", "-m", "convert"])?;
    merge_into(dev.path(), dev.path(), "dev", "main")?;
    assert!(fs::read_dir(main.path().join("component"))?.next().is_none());
    assert!(run(main.path(), &["status", "--porcelain"])?.is_empty());
    run(main.path(), &["-c", "protocol.file.allow=always", "submodule", "update", "--init"])?;
    let old = text(main.path(), &["rev-parse", "HEAD"])?;
    let nested_old = text(&main.path().join("component"), &["rev-parse", "HEAD"])?;
    run(&dev.path().join("component"), &["-c", "user.name=Test", "-c", "user.email=a@b.test", "commit", "--allow-empty", "-m", "second"])?;
    run(dev.path(), &["add", "component"])?;
    run(dev.path(), &["commit", "-m", "bump"])?;
    run(dev.path(), &["config", "submodule.component.ignore", "all"])?;
    let error = merge_into(dev.path(), dev.path(), "dev", "main").unwrap_err().to_string();
    assert!(error.contains("submódulo"), "{error}");
    assert_eq!(text(main.path(), &["rev-parse", "HEAD"])?, old);
    assert_eq!(text(&main.path().join("component"), &["rev-parse", "HEAD"])?, nested_old);
    Ok(())
}

#[test]
fn an_untracked_junction_cannot_redirect_an_installation() -> Result<()> {
    let (dev, main) = branches()?;
    let outside = tempdir()?;
    fs::create_dir(dev.path().join("nested"))?;
    fs::write(dev.path().join("nested/new"), "incoming")?;
    commit(dev.path())?;
    let junction = std::process::Command::new("cmd.exe").args(["/d", "/c", "mklink", "/j"])
        .arg(main.path().join("nested")).arg(outside.path()).output()?;
    assert!(junction.status.success(), "{}", String::from_utf8_lossy(&junction.stderr));
    let old = text(main.path(), &["rev-parse", "HEAD"])?;
    let error = merge_into(dev.path(), dev.path(), "dev", "main").unwrap_err().to_string();
    assert!(error.contains("nested"), "{error}");
    assert!(!outside.path().join("new").exists());
    assert_eq!(text(main.path(), &["rev-parse", "HEAD"])?, old);
    Ok(())
}

#[test]
fn new_gitlink_cannot_reuse_an_untracked_directory_with_the_wrong_case() -> Result<()> {
    let (dev, main) = branches()?;
    let old = text(main.path(), &["rev-parse", "HEAD"])?;
    run(dev.path(), &["update-index", "--add", "--cacheinfo", &format!("160000,{old},Module")])?;
    run(dev.path(), &["commit", "-m", "link"])?;
    fs::create_dir(main.path().join("module"))?;
    let error = merge_into(dev.path(), dev.path(), "dev", "main").unwrap_err().to_string();
    assert!(error.contains("colisão") && error.contains("Module"), "{error}");
    assert_eq!(text(main.path(), &["rev-parse", "HEAD"])?, old);
    assert_eq!(fs::canonicalize(main.path().join("Module"))?.file_name().unwrap(), "module");
    Ok(())
}

#[test]
fn a_stale_assume_unchanged_bit_does_not_allow_displacing_an_edit() -> Result<()> {
    let (dev, main) = branches()?;
    fs::write(main.path().join("doc"), "old")?;
    commit(main.path())?;
    run(dev.path(), &["merge", "--ff-only", "main"])?;
    fs::write(dev.path().join("doc"), "incoming")?;
    commit(dev.path())?;
    run(main.path(), &["update-index", "--assume-unchanged", "doc"])?;
    fs::write(main.path().join("doc"), "draft")?;
    let old = text(main.path(), &["rev-parse", "HEAD"])?;
    assert!(run(main.path(), &["status", "--porcelain"])?.is_empty());
    let error = merge_into(dev.path(), dev.path(), "dev", "main").unwrap_err().to_string();
    assert!(error.contains("doc"), "{error}");
    assert_eq!(text(main.path(), &["rev-parse", "HEAD"])?, old);
    assert_eq!(fs::read(main.path().join("doc"))?, b"draft");
    assert_eq!(text(main.path(), &["show", ":doc"])?, "old");
    Ok(())
}

#[test]
fn locked_filter_residue_is_reported_without_misrepresenting_a_published_merge() -> Result<()> {
    let (dev, main) = branches()?;
    fs::write(dev.path().join("doc"), "incoming")?;
    commit(dev.path())?;
    let tip = text(dev.path(), &["rev-parse", "HEAD"])?;
    let signals = tempdir()?;
    let ready = signals.path().join("ready");
    let release = signals.path().join("release");
    let signal = sh_path(&ready);
    fs::write(dev.path().join(".git/info/attributes"), "doc filter=hold\n")?;
    run(dev.path(), &["config", "filter.hold.smudge", &format!(
        "pwd -W > {signal}.tmp && mv {signal}.tmp {signal}; i=0; while test ! -e {} && test $i -lt 200; do sleep .05; i=$((i+1)); done; cat",
        sh_path(&release))])?;
    thread::scope(|scope| -> Result<()> {
        let merge = scope.spawn(|| merge_into(dev.path(), dev.path(), "dev", "main"));
        let deadline = Instant::now() + Duration::from_secs(10);
        while !ready.exists() && !merge.is_finished() && Instant::now() < deadline { thread::sleep(Duration::from_millis(10)); }
        let cwd = fs::read_to_string(&ready)?;
        let residue = Path::new(cwd.trim_end()).join("residue");
        let _held = fs::File::options().read(true).write(true).create_new(true).share_mode(1).open(&residue)?;
        fs::write(release, "")?;
        let message = merge.join().unwrap()?.message;
        assert!(message.contains("limpar") && residue.exists(), "{message}");
        assert_eq!(text(main.path(), &["rev-parse", "HEAD"])?, tip);
        assert_eq!(fs::read(main.path().join("doc"))?, b"incoming");
        Ok(())
    })
}

#[test]
fn a_late_obstruction_undoes_a_file_to_directory_conversion() -> Result<()> {
    let (dev, main) = branches()?;
    fs::write(main.path().join("a"), "original")?;
    commit(main.path())?;
    run(dev.path(), &["merge", "--ff-only", "main"])?;
    fs::remove_file(dev.path().join("a"))?;
    fs::create_dir(dev.path().join("a"))?;
    fs::write(dev.path().join("a/next"), "incoming")?;
    fs::write(dev.path().join("z"), "incoming")?;
    commit(dev.path())?;
    fs::write(main.path().join("z"), "local")?;
    let old = text(main.path(), &["rev-parse", "HEAD"])?;
    let error = merge_into(dev.path(), dev.path(), "dev", "main").unwrap_err().to_string();
    assert!(error.contains("colisão") && error.contains("z"), "{error}");
    assert_eq!(fs::read(main.path().join("a"))?, b"original");
    assert_eq!(fs::read(main.path().join("z"))?, b"local");
    assert_eq!(text(main.path(), &["rev-parse", "HEAD"])?, old);
    assert_eq!(text(main.path(), &["show", ":a"])?, "original");
    Ok(())
}
