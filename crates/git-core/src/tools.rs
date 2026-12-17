//! Finding helper programs (gpg, gpgsm, ssh-keygen, git-lfs, difft).
//!
//! Apps started from the macOS Finder get a short `PATH` without Homebrew,
//! MacPorts, Nix or Cargo. git looks up `gpg`, `ssh-keygen` and `git-lfs`
//! on `PATH`, so commands that need them run with [`augmented_path`]. On
//! Windows the tools that come with Git for Windows are added the same way.
//!
//! [`command`] is how Fuji starts every helper program: on Windows it keeps
//! console programs (git, gpg) from flashing a console window over Fuji.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::Command;

/// A `Command` for `program` that opens no console window on Windows.
/// Elsewhere it is `Command::new`.
pub fn command(program: impl AsRef<OsStr>) -> Command {
    #[allow(unused_mut)]
    let mut cmd = Command::new(program);
    no_console_window(&mut cmd);
    cmd
}

/// Keeps `cmd` from opening a console window (Windows' `CREATE_NO_WINDOW`).
pub fn no_console_window(cmd: &mut Command) -> &mut Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

/// Install locations to look in after `PATH`, for this system.
fn extra_dirs() -> Vec<PathBuf> {
    let mut extra: Vec<PathBuf> = Vec::new();
    if cfg!(windows) {
        // Git for Windows ships gpg, ssh-keygen and git-lfs.
        let roots = [
            std::env::var_os("ProgramFiles"),
            std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("Programs").into()),
        ];
        for root in roots.into_iter().flatten() {
            let git = PathBuf::from(root).join("Git");
            extra.push(git.join("cmd"));
            extra.push(git.join("mingw64").join("bin"));
            extra.push(git.join("usr").join("bin"));
        }
        if let Some(home) = std::env::var_os("USERPROFILE") {
            extra.push(PathBuf::from(home).join(".cargo").join("bin"));
        }
        return extra;
    }
    extra.extend(
        [
            "/opt/homebrew/bin",
            "/usr/local/bin",
            "/opt/local/bin",
            "/usr/local/MacGPG2/bin",
            "/usr/bin",
            "/bin",
        ]
        .iter()
        .map(PathBuf::from),
    );
    if let Some(home) = std::env::var_os("HOME") {
        let home = PathBuf::from(home);
        extra.push(home.join(".cargo/bin"));
        extra.push(home.join(".nix-profile/bin"));
        extra.push(home.join(".local/bin"));
    }
    extra.push(PathBuf::from("/run/current-system/sw/bin"));
    extra
}

/// File names `program` may have on disk: itself, and on Windows with each
/// `PATHEXT` extension (`gpg` → `gpg.exe`).
fn candidates(program: &str) -> Vec<String> {
    let mut names = vec![program.to_string()];
    if cfg!(windows) && Path::new(program).extension().is_none() {
        let exts = std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into());
        for ext in exts.split(';').filter(|e| !e.is_empty()) {
            names.push(format!("{program}{}", ext.to_ascii_lowercase()));
        }
    }
    names
}

/// `PATH` followed by the usual install locations, without duplicates.
pub fn search_dirs() -> Vec<PathBuf> {
    let path: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect())
        .unwrap_or_default();
    let mut dirs: Vec<PathBuf> = Vec::new();
    for d in path.into_iter().chain(extra_dirs()) {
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
        Some(rest) => dirs_home().map(|h| h.join(rest))?,
        None => PathBuf::from(program),
    };
    if expanded.components().count() > 1 {
        let s = expanded.to_string_lossy().into_owned();
        return candidates(&s)
            .into_iter()
            .map(PathBuf::from)
            .find(|p| is_executable(p));
    }
    let names = candidates(program);
    search_dirs()
        .into_iter()
        .flat_map(|d| names.iter().map(move |n| d.join(n)).collect::<Vec<_>>())
        .find(|p| is_executable(p))
}

/// The home directory (`HOME`, or `USERPROFILE` on Windows).
fn dirs_home() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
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
        let sh = find(if cfg!(windows) { "git" } else { "sh" }).expect("on every test machine");
        assert!(sh.is_absolute());
        assert_eq!(find(sh.to_str().unwrap()), Some(sh));
        assert_eq!(find("definitely-not-a-program-fuji"), None);
        assert_eq!(find("  "), None);
        assert_eq!(find("/nonexistent/dir/gpg"), None);
        assert_eq!(candidates("gpg")[0], "gpg");
        if cfg!(windows) {
            assert!(candidates("gpg").contains(&"gpg.exe".to_string()));
            assert_eq!(candidates("gpg.exe").len(), 1);
        } else {
            assert_eq!(candidates("gpg").len(), 1);
        }
    }

    #[test]
    fn search_dirs_keep_path_first_without_duplicates() {
        let dirs = search_dirs();
        let mut seen = std::collections::HashSet::new();
        assert!(dirs.iter().all(|d| seen.insert(d.clone())));
        if cfg!(unix) {
            assert!(dirs.contains(&PathBuf::from("/opt/homebrew/bin")));
        }
        assert!(!augmented_path().is_empty());
    }
}
