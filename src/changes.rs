use crate::repository::text;
use anyhow::Result;
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use std::path::{Path, PathBuf};

pub fn observe(root: &Path) -> Result<(RecommendedWatcher, async_channel::Receiver<()>)> {
    let dir = PathBuf::from(text(root, &["rev-parse", "--absolute-git-dir"])?);
    let common = PathBuf::from(text(
        root,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )?);
    let root = root.to_path_buf();
    let metadata = root.join(".git");
    let watch_dir = dir.clone();
    let watch_common = common.clone();
    let (send, recv) = async_channel::bounded(1);
    let mut watcher = notify::recommended_watcher(move |event: notify::Result<Event>| {
        let relevant = event.map_or(true, |e| {
            !matches!(e.kind, EventKind::Access(_))
                && e.paths.iter().any(|p| {
                    if let Ok(rel) = p.strip_prefix(&watch_dir) {
                        return rel == Path::new("index")
                            || rel == Path::new("HEAD")
                            || rel.starts_with("refs")
                            || rel.starts_with("worktrees");
                    }
                    if let Ok(rel) = p.strip_prefix(&watch_common) {
                        return rel.starts_with("refs")
                            || rel.starts_with("worktrees")
                            || rel == Path::new("packed-refs");
                    }
                    !p.starts_with(&metadata)
                })
        });
        if relevant {
            let _ = send.try_send(());
        }
    })?;
    watcher.watch(&root, RecursiveMode::Recursive)?;
    if !dir.starts_with(&root) {
        watcher.watch(&dir, RecursiveMode::NonRecursive)?;
    }
    if !common.starts_with(&root) {
        watcher.watch(&common, RecursiveMode::Recursive)?;
    }
    Ok((watcher, recv))
}

/// Watch `folder` for a repository appearing in it: `git init` writes `.git`, and the
/// files inside it, from any terminal.
pub fn await_repository(folder: &Path) -> Result<(RecommendedWatcher, async_channel::Receiver<()>)> {
    let git = folder.join(".git");
    let (send, recv) = async_channel::bounded(1);
    let mut watcher = notify::recommended_watcher(move |event: notify::Result<Event>| {
        let relevant = event.map_or(true, |e| {
            !matches!(e.kind, EventKind::Access(_)) && e.paths.iter().any(|p| p.starts_with(&git))
        });
        if relevant {
            let _ = send.try_send(());
        }
    })?;
    watcher.watch(folder, RecursiveMode::Recursive)?;
    Ok((watcher, recv))
}
