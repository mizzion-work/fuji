//! The only place that spawns `git`.

use std::ffi::OsStr;
use std::io::Write;
use std::path::Path;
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

    pub fn stdin(mut self, data: impl Into<Vec<u8>>) -> Self {
        self.stdin = Some(data.into());
        self
    }

    fn command(&self) -> Command {
        let mut cmd = Command::new("git");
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
