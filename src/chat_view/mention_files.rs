use crate::files::{Kind, kind};
use ignore::{DirEntry, WalkBuilder};
use std::{borrow::Cow, collections::BinaryHeap, fs, path::Path};

const MAX_ENTRIES: usize = 100_000;
const MAX_PATH_BYTES: usize = 16 * 1024 * 1024;
const SKIP_DIRS: &[&str] = &[
    ".git", ".hg", ".svn", "node_modules", "target", "dist", "build", "__pycache__",
    ".venv", ".next", ".cache", ".gradle", ".idea", ".pytest_cache", ".mypy_cache",
];

fn include(entry: &DirEntry) -> bool {
    if entry.depth() == 0 {
        return true;
    }
    let Some(ty) = entry.file_type() else { return false };
    if !ty.is_dir() && !ty.is_file() {
        return false;
    }
    if ty.is_dir() && entry.file_name().to_str().is_some_and(|name| {
        SKIP_DIRS.iter().any(|skip| name.eq_ignore_ascii_case(skip))
    }) {
        return false;
    }
    // Junctions and other Windows reparse points need not report a symlink file type.
    #[cfg(windows)]
    if !entry.metadata().is_ok_and(|meta| matches!(kind(&meta), Kind::File | Kind::Folder)) {
        return false;
    }
    true
}

struct File {
    path: Box<str>,
    lowercase: Option<Box<str>>,
}

impl File {
    fn key(&self) -> &str {
        self.lowercase.as_deref().unwrap_or(&self.path)
    }
}

pub(super) struct ProjectFiles(Vec<File>);

impl ProjectFiles {
    pub(super) fn scan(root: &Path) -> Self {
        let mut files = Vec::new();
        if !fs::symlink_metadata(root).is_ok_and(|meta| kind(&meta) == Kind::Folder) {
            return Self(files);
        }
        let walker = WalkBuilder::new(root)
            .hidden(false)
            .require_git(false)
            .follow_links(false)
            .max_depth(Some(64))
            .sort_by_file_name(|a, b| a.cmp(b))
            .filter_entry(include)
            .build();
        let mut bytes = 0;
        for entry in walker.take(MAX_ENTRIES).flatten() {
            if !entry.file_type().is_some_and(|ty| ty.is_file()) {
                continue;
            }
            let Some(path) = entry.path().strip_prefix(root).ok().and_then(Path::to_str) else {
                continue;
            };
            #[cfg(windows)]
            let path = path.replace('\\', "/");
            let lowercase = if path.bytes().all(|b| b.is_ascii() && !b.is_ascii_uppercase()) {
                None
            } else {
                let folded = path.to_lowercase();
                (folded != path).then(|| folded.into_boxed_str())
            };
            bytes += path.len() + lowercase.as_deref().map_or(0, str::len);
            if bytes > MAX_PATH_BYTES {
                break;
            }
            files.push(File { path: path.into(), lowercase });
        }
        files.sort_unstable_by(|a, b| a.key().cmp(b.key()).then_with(|| a.path.cmp(&b.path)));
        Self(files)
    }

    pub(super) fn search(&self, query: &str, limit: usize) -> Vec<&str> {
        if limit == 0 || query.is_empty() {
            return self.0.iter().take(limit).map(|f| f.path.as_ref()).collect();
        }
        let query = if query.bytes().all(|b| b.is_ascii() && !b.is_ascii_uppercase() && b != b'\\') {
            Cow::Borrowed(query)
        } else {
            let query = query.to_lowercase();
            #[cfg(windows)]
            let query = if query.contains('\\') { query.replace('\\', "/") } else { query };
            Cow::Owned(query)
        };
        let query = query.as_ref();
        let mut best = BinaryHeap::new();
        for (i, file) in self.0.iter().enumerate() {
            let path = file.key();
            let name = path.rsplit('/').next().unwrap_or(path);
            let rank = if path == query || name == query { 0 }
                else if name.starts_with(query) { 1 }
                else if path.starts_with(query) { 2 }
                else if name.contains(query) { 3 }
                else if path.contains(query) { 4 }
                else { continue };
            let score = (rank, path.len(), i);
            if best.len() < limit {
                best.push(score);
            } else if let Some(mut worst) = best.peek_mut() && score < *worst {
                *worst = score;
            }
        }
        best.into_sorted_vec().into_iter().map(|(_, _, i)| self.0[i].path.as_ref()).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use std::os::unix::fs::symlink;
    use tempfile::tempdir;

    #[test]
    fn non_git_tree_honors_ignores_and_keeps_real_hidden_files() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        fs::write(root.join(".gitignore"), "*.tmp\n").unwrap();
        fs::create_dir(root.join("node_modules")).unwrap();
        for name in ["node_modules/dep", "discard.tmp", ".editorconfig", "README"] {
            fs::write(root.join(name), "").unwrap();
        }
        assert_eq!(ProjectFiles::scan(root).search("", 20), [".editorconfig", ".gitignore", "README"]);
        assert!(ProjectFiles::scan(&root.join("missing")).search("", 20).is_empty());
    }

    #[test]
    fn ranked_search_preserves_unicode_spaces_and_relative_paths() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        fs::create_dir(root.join("État notes")).unwrap();
        for name in ["État notes/readme", "État notes/ÉTAT", "État notes/long État", "État final"] {
            fs::write(root.join(name), "").unwrap();
        }
        let files = ProjectFiles::scan(root);
        assert_eq!(files.search("état", 2), ["État notes/ÉTAT", "État final"]);
        assert_eq!(files.search("NOTES/r", 1), ["État notes/readme"]);
        assert!(files.search("état", 0).is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn links_do_not_expose_external_files() {
        let root = tempdir().unwrap();
        let external = tempdir().unwrap();
        fs::write(external.path().join("secret"), "").unwrap();
        symlink(external.path(), root.path().join("folder")).unwrap();
        symlink(external.path().join("secret"), root.path().join("file")).unwrap();
        assert!(ProjectFiles::scan(root.path()).search("", 5).is_empty());
        assert!(ProjectFiles::scan(&root.path().join("folder")).search("", 5).is_empty());
    }
}
