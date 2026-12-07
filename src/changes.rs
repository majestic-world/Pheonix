use crate::repository::text;
use anyhow::Result;
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use std::{path::{Path, PathBuf}, sync::{Arc, atomic::{AtomicU8, Ordering}}};

pub const FILES: u8 = 1;
pub const GIT: u8 = 2;
pub const TREES: u8 = 4;

/// One outstanding wakeup, without losing a new category during a burst.
pub struct Events {
    wake: async_channel::Receiver<()>,
    pending: Arc<AtomicU8>,
}

impl Events {
    pub async fn next(&self) -> Option<u8> {
        self.wake.recv().await.ok()?;
        Some(self.pending.swap(0, Ordering::AcqRel))
    }
}

fn watch(classify: impl Fn(&Path) -> u8 + Send + 'static) -> Result<(RecommendedWatcher, Events)> {
    let (send, wake) = async_channel::bounded(1);
    let pending = Arc::new(AtomicU8::new(0));
    let flags = Arc::clone(&pending);
    let watcher = notify::recommended_watcher(move |event: notify::Result<Event>| {
        let mask = match event {
            Ok(e) if matches!(e.kind, EventKind::Access(_)) => 0,
            Ok(e) if !e.need_rescan() && !e.paths.is_empty() =>
                e.paths.iter().fold(0, |acc, p| acc | classify(p)),
            _ => FILES | GIT | TREES,
        };
        if mask != 0 && flags.fetch_or(mask, Ordering::AcqRel) == 0 {
            let _ = send.try_send(());
        }
    })?;
    Ok((watcher, Events { wake, pending }))
}

pub fn observe(root: &Path) -> Result<(RecommendedWatcher, Events)> {
    let dir = PathBuf::from(text(root, &["rev-parse", "--absolute-git-dir"])?);
    let common = PathBuf::from(text(
        root,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )?);
    let root = root.to_path_buf();
    let metadata = root.join(".git");
    let watch_dir = dir.clone();
    let watch_common = common.clone();
    let (mut watcher, recv) = watch(move |path| {
        if let Ok(rel) = path.strip_prefix(&watch_dir) {
            if rel == Path::new("index") || rel == Path::new("HEAD") || rel.as_os_str().is_empty() {
                return GIT;
            }
        }
        if let Ok(rel) = path.strip_prefix(&watch_common) {
            if let Ok(entry) = rel.strip_prefix("worktrees") {
                let mut parts = entry.iter();
                parts.next(); // registered worktree name
                return match (parts.next(), parts.next()) {
                    (None, _) => TREES,
                    (Some(file), None) if file == "HEAD" || file == "locked" || file == "gitdir" => TREES,
                    _ => 0,
                };
            }
            return if rel.starts_with("refs") || rel == Path::new("packed-refs") { GIT } else { 0 };
        }
        if path == metadata { GIT } else if path.starts_with(&metadata) || path.starts_with(&watch_dir) { 0 } else { FILES }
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

/// Observe ordinary files too: the Explorer does not require a Git repository.
pub fn await_repository(folder: &Path) -> Result<(RecommendedWatcher, Events)> {
    let git = folder.join(".git");
    let (mut watcher, recv) = watch(move |path| if path.starts_with(&git) { GIT } else { FILES })?;
    watcher.watch(folder, RecursiveMode::Recursive)?;
    Ok((watcher, recv))
}
