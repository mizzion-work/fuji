//! The only place that spawns `git`.

use std::ffi::OsStr;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::error::{Error, Result};

/// Builder for one git invocation.
#[derive(Debug, Clone)]
pub struct Git<'a> {
    dir: &'a Path,
    args: Vec<std::ffi::OsString>,
    envs: Vec<(String, std::ffi::OsString)>,
    stdin: Option<Vec<u8>>,
    /// Reads should not take optional locks (index.lock) so they never block
    /// an agent writing in the same worktree.
    read_only: bool,
}

/// Raw result of a git invocation.
#[derive(Debug, Clone)]
pub struct Output {
    pub stdout: Vec<u8>,
    pub stderr: String,
    pub code: Option<i32>,
}

impl Output {
    pub fn stdout_str(&self) -> String {
        String::from_utf8_lossy(&self.stdout).into_owned()
    }
    pub fn success(&self) -> bool {
        self.code == Some(0)
    }
}

impl<'a> Git<'a> {
    pub fn new(dir: &'a Path) -> Self {
        Self {
            dir,
            args: Vec::new(),
            envs: Vec::new(),
            stdin: None,
            read_only: false,
        }
    }

    /// A read command: sets `GIT_OPTIONAL_LOCKS=0`.
    pub fn read(dir: &'a Path) -> Self {
        Self {
            read_only: true,
            ..Self::new(dir)
        }
    }

    pub fn arg(mut self, a: impl AsRef<OsStr>) -> Self {
        self.args.push(a.as_ref().to_owned());
        self
    }

    pub fn args<I, S>(mut self, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        self.args
            .extend(args.into_iter().map(|a| a.as_ref().to_owned()));
        self
    }

    pub fn env(mut self, k: impl Into<String>, v: impl AsRef<OsStr>) -> Self {
        self.envs.push((k.into(), v.as_ref().to_owned()));
        self
    }

    /// Runs with `PATH` extended by [`crate::tools::search_dirs`], for
    /// commands that start gpg, ssh-keygen, gpgsm or git-lfs.
    pub fn with_tool_path(self) -> Self {
        self.env("PATH", crate::tools::augmented_path())
    }

    pub fn stdin(mut self, data: impl Into<Vec<u8>>) -> Self {
        self.stdin = Some(data.into());
        self
    }

    fn command(&self) -> Command {
        let mut cmd = crate::tools::command("git");
        cmd.arg("-C").arg(self.dir);
        // Stable, parseable output regardless of user config.
        cmd.args(["-c", "core.quotepath=false", "-c", "color.ui=false"]);
        cmd.args(&self.args);
        cmd.env("LC_ALL", "C");
        cmd.env("GIT_TERMINAL_PROMPT", "0");
        cmd.env_remove("GIT_DIR");
        cmd.env_remove("GIT_WORK_TREE");
        cmd.env_remove("GIT_INDEX_FILE");
        if self.read_only {
            cmd.env("GIT_OPTIONAL_LOCKS", "0");
        }
        for (k, v) in &self.envs {
            cmd.env(k, v);
        }
        cmd.stdin(if self.stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        });
        cmd.stdout(Stdio::piped());
        cmd.stderr(Stdio::piped());
        cmd
    }

    fn describe(&self) -> String {
        self.args
            .iter()
            .map(|a| a.to_string_lossy())
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// Runs and returns the raw output whatever the exit code.
    pub fn output(&self) -> Result<Output> {
        let mut child = self.command().spawn()?;
        if let Some(data) = &self.stdin {
            let mut stdin = child.stdin.take().expect("piped stdin");
            let data = data.clone();
            // Write on a thread so a large stdin can't deadlock with stdout.
            let writer = std::thread::spawn(move || {
                let _ = stdin.write_all(&data);
            });
            let out = child.wait_with_output()?;
            let _ = writer.join();
            return Ok(Output {
                stdout: out.stdout,
                stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
                code: out.status.code(),
            });
        }
        let out = child.wait_with_output()?;
        Ok(Output {
            stdout: out.stdout,
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
            code: out.status.code(),
        })
    }

    /// Runs and fails on a non-zero exit code. Returns raw stdout.
    pub fn run_bytes(&self) -> Result<Vec<u8>> {
        let out = self.output()?;
        if !out.success() {
            return Err(Error::Git {
                args: self.describe(),
                code: out.code,
                stderr: out.stderr.trim().to_string(),
                stdout: out.stdout_str(),
            });
        }
        Ok(out.stdout)
    }

    /// Runs and fails on a non-zero exit code. Returns stdout as (lossy) UTF-8.
    pub fn run(&self) -> Result<String> {
        Ok(String::from_utf8_lossy(&self.run_bytes()?).into_owned())
    }

    /// Spawns with piped stdin/stdout and stderr dropped, for batch
    /// commands that the caller feeds and reads at the same time.
    pub fn spawn_with_stdin(&self) -> Result<std::process::Child> {
        let mut cmd = self.command();
        cmd.stdin(Stdio::piped());
        cmd.stderr(Stdio::null());
        Ok(cmd.spawn()?)
    }

    /// Spawns with piped stdout/stderr for streaming (clone/fetch progress).
    pub fn spawn(&self) -> Result<std::process::Child> {
        Ok(self.command().spawn()?)
    }
}

/// Convenience used by older code: `git -C dir args...` as a read.
pub fn git(dir: &Path, args: &[&str]) -> Result<String> {
    Git::read(dir).args(args).run()
}

/// Splits NUL-separated output, dropping the trailing empty field.
pub fn split_nul(s: &str) -> impl Iterator<Item = &str> {
    s.split('\0').filter(|f| !f.is_empty())
}

/// Upper bound on the bytes of path arguments passed on one command line.
/// macOS allows ~1 MiB of argv + environment; stay well below it. Windows
/// allows 32,767 characters for the whole command line.
pub(crate) const MAX_PATH_ARG_BYTES: usize = if cfg!(windows) { 24 * 1024 } else { 96 * 1024 };

/// What one path argument adds to the command line: the path and a space,
/// and on Windows the quotes around a path with spaces.
fn arg_cost(path: &str) -> usize {
    path.len() + if cfg!(windows) { 3 } else { 1 }
}

/// Splits `paths` into consecutive chunks whose combined length stays under
/// [`MAX_PATH_ARG_BYTES`], for subcommands without `--pathspec-from-file`
/// (`clean`, `diff`, `ls-files`). Every chunk holds at least one path; an
/// empty input gives one empty chunk so callers still run once.
pub(crate) fn path_chunks<S: AsRef<str>>(paths: &[S]) -> Vec<&[S]> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut bytes = 0;
    for (i, p) in paths.iter().enumerate() {
        let n = arg_cost(p.as_ref());
        if i > start && bytes + n > MAX_PATH_ARG_BYTES {
            out.push(&paths[start..i]);
            start = i;
            bytes = 0;
        }
        bytes += n;
    }
    out.push(&paths[start..]);
    out
}

/// `std::fs::canonicalize` without the `\\?\` prefix it adds on Windows,
/// which git and most programs don't accept. Elsewhere the same call.
pub fn canonicalize(path: &Path) -> std::io::Result<PathBuf> {
    std::fs::canonicalize(path).map(|p| plain_path(&p))
}

/// `\\?\C:\x` as `C:\x` and `\\?\UNC\host\share` as `\\host\share`
/// on Windows; other paths unchanged.
pub fn plain_path(path: &Path) -> PathBuf {
    let s = path.to_string_lossy();
    if cfg!(windows) {
        if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
            return PathBuf::from(format!(r"\\{rest}"));
        }
        if let Some(rest) = s.strip_prefix(r"\\?\")
            && rest.as_bytes().get(1) == Some(&b':')
        {
            return PathBuf::from(rest);
        }
    }
    path.to_path_buf()
}

/// Paths joined NUL-terminated, for `--pathspec-from-file=- --pathspec-file-nul`.
pub(crate) fn nul_join<S: AsRef<str>>(paths: &[S]) -> Vec<u8> {
    let mut v = Vec::new();
    for p in paths {
        v.extend_from_slice(p.as_ref().as_bytes());
        v.push(0);
    }
    v
}

/// The installed git's version (`2.54.0`), read once per process.
pub fn git_version() -> Option<&'static str> {
    static VERSION: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    VERSION
        .get_or_init(|| {
            let out = crate::tools::command("git").arg("--version").output().ok()?;
            parse_git_version(&String::from_utf8_lossy(&out.stdout))
        })
        .as_deref()
}

/// `git version 2.39.5 (Apple Git-154)` → `2.39.5`.
pub fn parse_git_version(text: &str) -> Option<String> {
    let v = text.trim().strip_prefix("git version ")?;
    let v = v.split_whitespace().next()?;
    (!v.is_empty()).then(|| v.to_string())
}

#[cfg(test)]
mod version_tests {
    #[test]
    fn parses_versions() {
        use super::parse_git_version as p;
        assert_eq!(p("git version 2.54.0\n").as_deref(), Some("2.54.0"));
        assert_eq!(p("git version 2.39.5 (Apple Git-154)").as_deref(), Some("2.39.5"));
        assert_eq!(p("nope"), None);
        assert!(super::git_version().is_some(), "git is installed");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_chunks_respect_limit() {
        let empty: [String; 0] = [];
        assert_eq!(path_chunks(&empty).len(), 1);
        let small = vec!["a".to_string(), "b".to_string()];
        assert_eq!(path_chunks(&small), vec![&small[..]]);
        let big: Vec<String> = (0..10_000)
            .map(|i| format!("some/long/directory/name/file-{i:05}.txt"))
            .collect();
        let chunks = path_chunks(&big);
        assert!(chunks.len() > 1);
        assert_eq!(chunks.iter().map(|c| c.len()).sum::<usize>(), big.len());
        for c in &chunks {
            assert!(!c.is_empty());
            assert!(c.iter().map(|p| p.len() + 1).sum::<usize>() <= MAX_PATH_ARG_BYTES);
        }
        // A single path longer than the limit still gets its own chunk.
        let huge = vec!["x".repeat(MAX_PATH_ARG_BYTES + 5), "y".into()];
        assert_eq!(path_chunks(&huge).len(), 2);
        assert_eq!(nul_join(&small), b"a\0b\0");
    }

    #[test]
    fn plain_paths() {
        let p = |s: &str| plain_path(Path::new(s));
        if cfg!(windows) {
            assert_eq!(p(r"\\?\C:\x\y"), PathBuf::from(r"C:\x\y"));
            assert_eq!(p(r"\\?\UNC\host\share\x"), PathBuf::from(r"\\host\share\x"));
        }
        assert_eq!(p("/tmp/x"), PathBuf::from("/tmp/x"));
        let here = canonicalize(Path::new(".")).unwrap();
        assert!(!here.to_string_lossy().starts_with(r"\\?\"));
    }
}
