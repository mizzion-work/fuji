//! Finding the repositories inside a folder ("Open Folder" opens each as a
//! tab of one group).

use std::path::{Path, PathBuf};

/// Folders never descended into while scanning.
const SKIP: [&str; 6] = [
    "node_modules",
    "target",
    ".build",
    "Pods",
    "vendor",
    "DerivedData",
];

/// True when `dir` is the top of a working tree: it holds `.git` (a folder,
/// or a file for linked worktrees and submodules).
pub fn is_repo_root(dir: &Path) -> bool {
    let dot = dir.join(".git");
    dot.is_dir() || dot.is_file()
}

/// The repositories under `dir`, sorted by path: every folder up to
/// `max_depth` levels down that is a repository root. A repository's own
/// subfolders are not searched (nested repos are its submodules), hidden
/// folders and build output (`node_modules`, `target`, ...) are skipped, and
/// symlinks are not followed. `dir` itself is not included.
pub fn find_repositories(dir: &Path, max_depth: usize) -> Vec<PathBuf> {
    let mut out = Vec::new();
    walk(dir, max_depth, &mut out);
    out.sort();
    out
}

fn walk(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    if depth == 0 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if !kind.is_dir() {
            continue; // files and symlinks
        }
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with('.') || SKIP.contains(&name.as_ref()) {
            continue;
        }
        let path = entry.path();
        if is_repo_root(&path) {
            out.push(path);
        } else {
            walk(&path, depth - 1, out);
        }
    }
}

/// A group name for a folder: its last component (`~/work/hope` → `hope`).
pub fn folder_label(dir: &Path) -> String {
    dir.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| dir.display().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TestRepo;

    #[test]
    fn finds_repos_two_levels_down() {
        let root = tempfile::tempdir().unwrap();
        let mk = |rel: &str| {
            let p = root.path().join(rel);
            std::fs::create_dir_all(p.join(".git")).unwrap();
            p
        };
        let a = mk("a");
        let b = mk("group/b");
        mk("group/b/nested"); // inside a repo: not listed
        mk("x/y/too-deep");
        mk(".hidden/r");
        mk("node_modules/pkg");
        std::fs::create_dir_all(root.path().join("plain/dir")).unwrap();
        // A linked worktree has a `.git` file.
        let wt = root.path().join("wt");
        std::fs::create_dir_all(&wt).unwrap();
        std::fs::write(wt.join(".git"), "gitdir: /elsewhere\n").unwrap();

        let found = find_repositories(root.path(), 2);
        assert_eq!(found, vec![a, b, wt]);
        assert!(!is_repo_root(root.path()));
        assert_eq!(find_repositories(&root.path().join("missing"), 2), Vec::<PathBuf>::new());
    }

    #[test]
    fn real_repo_is_a_root() {
        let t = TestRepo::new();
        assert!(is_repo_root(t.path()));
        assert_eq!(folder_label(Path::new("/w/hope")), "hope");
        assert_eq!(folder_label(Path::new("/")), "/");
    }
}
