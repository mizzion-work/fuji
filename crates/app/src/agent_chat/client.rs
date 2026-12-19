//! The agent process behind the chat: started through the login shell in
//! the worktree (so `npx`, `gemini`, ... are on PATH as in a terminal),
//! with pipes for stdin, stdout and stderr.
//!
//! Two reader threads turn stdout lines into [`ProcEvent::Message`]s and
//! keep the last lines of stderr for error messages; when stdout closes the
//! process is reaped and [`ProcEvent::Exited`] follows. Dropping
//! [`AgentProcess`] closes stdin and stops the whole process group (the
//! shell, `npx` and the node process it starts).

use std::collections::VecDeque;
use std::io::{BufRead as _, BufReader, Write as _};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::Arc;

use futures::channel::mpsc;
use parking_lot::Mutex;

use super::acp::{self, Incoming};

/// Lines of stderr kept to explain a failure.
const STDERR_LINES: usize = 12;

/// Something from the agent process.
#[derive(Debug)]
pub enum ProcEvent {
    Message(Incoming),
    /// It exited; with the last lines it wrote to stderr.
    Exited {
        code: Option<i32>,
        stderr: String,
    },
}

pub struct AgentProcess {
    stdin: Arc<Mutex<Option<ChildStdin>>>,
    child: Arc<Mutex<Child>>,
    next_id: u64,
}

impl AgentProcess {
    /// Starts `command` in `cwd` through the login shell.
    pub fn spawn(
        command: &str,
        cwd: &Path,
    ) -> std::io::Result<(Self, mpsc::UnboundedReceiver<ProcEvent>)> {
        // Windows has no login shell to set PATH up, and PowerShell doesn't
        // hand its stdin to the programs it runs: cmd does.
        #[cfg(windows)]
        let shell =
            std::path::PathBuf::from(std::env::var("ComSpec").unwrap_or_else(|_| "cmd.exe".into()));
        #[cfg(not(windows))]
        let shell = crate::terminal::login_shell();
        Self::spawn_in(&shell, command, cwd)
    }

    fn spawn_in(
        shell: &Path,
        command: &str,
        cwd: &Path,
    ) -> std::io::Result<(Self, mpsc::UnboundedReceiver<ProcEvent>)> {
        let argv = crate::terminal::shell_argv(shell, Some(&exec_command(shell, command)));
        let mut cmd = Command::new(&argv[0]);
        cmd.args(&argv[1..])
            .current_dir(cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .env("FUJI_AGENT_CHAT", "1");
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt as _;
            // Its own group, so stopping it stops what it started.
            cmd.process_group(0);
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt as _;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        let mut child = cmd.spawn()?;
        let stdin = child.stdin.take();
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let child = Arc::new(Mutex::new(child));
        let (tx, rx) = mpsc::unbounded();

        let tail = Arc::new(Mutex::new(VecDeque::<String>::new()));
        if let Some(stderr) = stderr {
            let tail = tail.clone();
            std::thread::Builder::new()
                .name("fuji-agent-stderr".into())
                .spawn(move || {
                    for line in BufReader::new(stderr).lines() {
                        let Ok(line) = line else { break };
                        let mut tail = tail.lock();
                        if tail.len() == STDERR_LINES {
                            tail.pop_front();
                        }
                        tail.push_back(line);
                    }
                })?;
        }
        {
            let child = child.clone();
            std::thread::Builder::new()
                .name("fuji-agent-stdout".into())
                .spawn(move || {
                    if let Some(stdout) = stdout {
                        let mut reader = BufReader::new(stdout);
                        let mut line = String::new();
                        loop {
                            line.clear();
                            match reader.read_line(&mut line) {
                                Ok(0) | Err(_) => break,
                                Ok(_) => {
                                    if let Some(msg) = acp::parse_line(&line)
                                        && tx.unbounded_send(ProcEvent::Message(msg)).is_err()
                                    {
                                        return;
                                    }
                                }
                            }
                        }
                    }
                    let code = wait(&child);
                    // Give stderr a moment to drain its last lines.
                    std::thread::sleep(std::time::Duration::from_millis(50));
                    let stderr = tail.lock().iter().cloned().collect::<Vec<_>>().join("\n");
                    let _ = tx.unbounded_send(ProcEvent::Exited { code, stderr });
                })?;
        }
        Ok((
            Self {
                stdin: Arc::new(Mutex::new(stdin)),
                child,
                next_id: 1,
            },
            rx,
        ))
    }

    /// Sends a request; returns its id.
    pub fn request(&mut self, method: &str, params: serde_json::Value) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        self.send(acp::request(id, method, params));
        id
    }

    pub fn notify(&self, method: &str, params: serde_json::Value) {
        self.send(acp::notification(method, params));
    }

    /// Writes one message (a line). A closed pipe is ignored: the exit
    /// event explains it.
    pub fn send(&self, line: String) {
        let mut stdin = self.stdin.lock();
        if let Some(pipe) = stdin.as_mut()
            && (pipe.write_all(line.as_bytes()).is_err()
                || pipe.write_all(b"\n").is_err()
                || pipe.flush().is_err())
        {
            *stdin = None;
        }
    }
}

impl Drop for AgentProcess {
    fn drop(&mut self) {
        // Closing stdin ends a well-behaved agent; stop the rest.
        self.stdin.lock().take();
        let mut child = self.child.lock();
        if matches!(child.try_wait(), Ok(Some(_))) {
            return;
        }
        stop_tree(&mut child);
    }
}

/// Stops a child started in its own process group (unix) or with its
/// child processes (Windows), then kills it outright.
pub(crate) fn stop_tree(child: &mut Child) {
    let pid = child.id();
    #[cfg(unix)]
    {
        let _ = Command::new("kill")
            .args(["-TERM", "--", &format!("-{pid}")])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        let _ = Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .creation_flags(0x0800_0000)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    let _ = child.kill();
}

/// Waits for the child without holding the lock while it runs.
fn wait(child: &Arc<Mutex<Child>>) -> Option<i32> {
    loop {
        if let Ok(Some(status)) = child.lock().try_wait() {
            return status.code();
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

/// `exec command` for POSIX shells, so the agent replaces the shell (one
/// process less, signals reach it); other shells run it as is.
pub(crate) fn exec_command(shell: &Path, command: &str) -> String {
    let name = shell
        .file_stem()
        .map(|n| n.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    match name.as_str() {
        "zsh" | "bash" | "sh" | "dash" | "ksh" | "fish" => format!("exec {command}"),
        _ => command.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exec_only_for_posix_shells() {
        assert_eq!(
            exec_command(Path::new("/bin/zsh"), "gemini --acp"),
            "exec gemini --acp"
        );
        assert_eq!(exec_command(Path::new("/usr/bin/fish"), "x"), "exec x");
        assert_eq!(exec_command(Path::new("C:/Windows/cmd.exe"), "x"), "x");
        assert_eq!(exec_command(Path::new("C:/pwsh.exe"), "x"), "x");
    }

    /// A fake agent (a shell script) answers `initialize`; noise before
    /// it is skipped and the exit is reported with stderr.
    #[cfg(unix)]
    #[test]
    fn talks_to_a_process_and_reports_its_exit() {
        use futures::StreamExt as _;
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("agent.sh");
        std::fs::write(
            &script,
            "#!/bin/sh\necho 'hello from rc'\nread line\n\
             echo '{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"protocolVersion\":1}}'\n\
             echo 'bye' >&2\n",
        )
        .unwrap();
        std::fs::set_permissions(&script, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .unwrap();
        let (mut proc, mut rx) = AgentProcess::spawn_in(
            Path::new("/bin/sh"),
            &script.display().to_string(),
            dir.path(),
        )
        .unwrap();
        let id = proc.request("initialize", acp::initialize_params());
        assert_eq!(id, 1);
        futures::executor::block_on(async {
            match rx.next().await {
                Some(ProcEvent::Message(Incoming::Response {
                    id: 1,
                    result: Ok(_),
                })) => {}
                other => panic!("unexpected {other:?}"),
            }
            match rx.next().await {
                Some(ProcEvent::Exited { code, stderr }) => {
                    assert_eq!(code, Some(0));
                    assert_eq!(stderr, "bye");
                }
                other => panic!("unexpected {other:?}"),
            }
        });
    }
}
