//! Finding helper programs (gpg, gpgsm, ssh-keygen, git-lfs, difft).
//!
//! Apps started from the macOS Finder get a short `PATH` without Homebrew,
//! MacPorts, Nix or Cargo. git looks up `gpg`, `ssh-keygen` and `git-lfs`
//! on `PATH`, so commands that need them run with [`augmented_path`].

use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// `PATH` followed by the usual install locations, without duplicates.
pub fn search_dirs() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect())
        .unwrap_or_default();
    let mut extra: Vec<PathBuf> = [
        "/opt/homebrew/bin",
        "/usr/local/bin",
        "/opt/local/bin",
        "/usr/local/MacGPG2/bin",
        "/usr/bin",
        "/bin",
    ]
    .iter()
    .map(PathBuf::from)
    .collect();
    if let Some(home) = std::env::var_os("HOME") {
        let home = PathBuf::from(home);
        extra.push(home.join(".cargo/bin"));
        extra.push(home.join(".nix-profile/bin"));
        extra.push(home.join(".local/bin"));
    }
    extra.push(PathBuf::from("/run/current-system/sw/bin"));
    for d in extra {
        if !dirs.contains(&d) {
            dirs.push(d);
        }
    }
    dirs
}

/// `PATH` for child processes: the current one plus [`search_dirs`].
pub fn augmented_path() -> OsString {
    std::env::join_paths(search_dirs())
        .unwrap_or_else(|_| std::env::var_os("PATH").unwrap_or_default())
}

/// Resolves a program name (or an absolute / `~/` path) to an executable.
pub fn find(program: &str) -> Option<PathBuf> {
    let program = program.trim();
    if program.is_empty() {
        return None;
    }
    let expanded = match program.strip_prefix("~/") {
        Some(rest) => std::env::var_os("HOME").map(|h| PathBuf::from(h).join(rest))?,
        None => PathBuf::from(program),
    };
    if expanded.components().count() > 1 {
        return is_executable(&expanded).then_some(expanded);
    }
    search_dirs()
        .into_iter()
        .map(|d| d.join(program))
        .find(|p| is_executable(p))
}

pub(crate) fn is_executable(p: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    {
        p.is_file()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_programs_on_path_and_absolute() {
        let sh = find("sh").expect("sh is on every unix");
        assert!(sh.is_absolute());
        assert_eq!(find(sh.to_str().unwrap()), Some(sh));
        assert_eq!(find("definitely-not-a-program-fuji"), None);
        assert_eq!(find("  "), None);
        assert_eq!(find("/nonexistent/dir/gpg"), None);
    }

    #[test]
    fn search_dirs_keep_path_first_without_duplicates() {
        let dirs = search_dirs();
        let mut seen = std::collections::HashSet::new();
        assert!(dirs.iter().all(|d| seen.insert(d.clone())));
        assert!(dirs.contains(&PathBuf::from("/opt/homebrew/bin")));
        assert!(!augmented_path().is_empty());
    }
}
