//! CONTRACT: used by the commit box (`changes_pane`): its Generate button
//! asks an agent CLI for a commit message and fills Summary and
//! Description with it. Nothing here commits.
//!
//! The agents come from `commit_agents` in `terminal.json` (Claude Code
//! `claude -p`, Codex `codex exec`, Gemini CLI `gemini -p`): each command
//! runs through the login shell in the worktree, reads the prompt on stdin
//! and prints the message on stdout. No API key: the CLI's own sign-in is
//! used.
//!
//! * [`build_prompt`], [`trim_diff`] and [`parse_reply`] are pure and
//!   unit-tested.
//! * [`Generation::start`] runs the agent on threads; dropping it (Cancel,
//!   a new run, closing the tab) stops the whole process group.

use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use futures::channel::oneshot;
use git_core::commit::MessageContext;
use parking_lot::Mutex;

use crate::agent_chat::client::{exec_command, stop_tree};
use crate::terminal::{AgentProfile, shell_argv};

/// Most diff text sent to the agent.
pub const MAX_DIFF_BYTES: usize = 48_000;
/// Most diff text of one file.
pub const MAX_FILE_BYTES: usize = 10_000;
/// Recent subjects shown to copy the repository's style.
pub const RECENT_SUBJECTS: usize = 15;
/// An agent that takes longer than this is stopped.
pub const TIMEOUT: Duration = Duration::from_secs(180);

const BEGIN: &str = "---commit---";
const END: &str = "---end---";

/// Files whose diff says nothing worth reading (generated, minified).
fn is_generated(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    matches!(
        name,
        "Cargo.lock"
            | "package-lock.json"
            | "yarn.lock"
            | "pnpm-lock.yaml"
            | "bun.lockb"
            | "bun.lock"
            | "go.sum"
            | "Gemfile.lock"
            | "poetry.lock"
            | "uv.lock"
            | "composer.lock"
            | "Podfile.lock"
            | "pubspec.lock"
            | "flake.lock"
    ) || name.ends_with(".min.js")
        || name.ends_with(".min.css")
        || name.ends_with(".map")
}

/// The `b/` path of a `diff --git a/x b/x` line.
fn header_path(header: &str) -> &str {
    header
        .rsplit_once(" b/")
        .map(|(_, p)| p)
        .unwrap_or(header)
        .trim()
}

/// Shortens a unified diff to `max_total` bytes: lock files and minified
/// files keep only their header, each file keeps at most `max_file` bytes,
/// and once the total is spent the remaining files keep only their header.
/// Cuts are on line boundaries and say what was left out.
pub fn trim_diff(diff: &str, max_total: usize, max_file: usize) -> String {
    let mut files: Vec<&str> = Vec::new();
    let mut start = 0;
    for (i, _) in diff.match_indices("diff --git ") {
        if i == 0 || diff.as_bytes()[i - 1] == b'\n' {
            if i > start {
                files.push(&diff[start..i]);
            }
            start = i;
        }
    }
    if start < diff.len() {
        files.push(&diff[start..]);
    }
    let mut out = String::new();
    let mut headers_only = 0usize;
    for file in files {
        let header = file.lines().next().unwrap_or("");
        let left = max_total.saturating_sub(out.len());
        if is_generated(header_path(header)) {
            out.push_str(header);
            out.push_str("\n[generated file: diff left out]\n");
            continue;
        }
        if left < 200 {
            // Out of room: name the file only.
            headers_only += 1;
            out.push_str(header);
            out.push('\n');
            continue;
        }
        let cap = max_file.min(left);
        if file.len() <= cap {
            out.push_str(file);
            if !file.ends_with('\n') {
                out.push('\n');
            }
            continue;
        }
        let mut kept = 0usize;
        let mut lines = file.lines();
        for line in lines.by_ref() {
            if kept + line.len() + 1 > cap {
                break;
            }
            out.push_str(line);
            out.push('\n');
            kept += line.len() + 1;
        }
        let rest = lines.count() + 1;
        out.push_str(&format!("[... {rest} more lines of this file left out]\n"));
    }
    if headers_only > 0 {
        out.push_str(&format!(
            "[the diffs of the last {headers_only} files were left out to save space]\n"
        ));
    }
    out
}

/// The instructions and the changes, in one prompt for stdin.
pub fn build_prompt(ctx: &MessageContext, draft: &str, amend: bool) -> String {
    let mut p = String::new();
    p.push_str(
        "Write a git commit message for the change below.\n\
         \n\
         Rules:\n\
         - Match the style of this repository's recent commit subjects listed \
         below: their language, tense, capitalisation, and any prefix \
         (such as \"feat:\", \"fix(ui):\" or \"Area: \"). If there are none, \
         write a short imperative subject in English.\n\
         - The first line is the summary: at most 72 characters (50 or fewer \
         is better), no trailing period.\n\
         - Then a blank line and a short description of what changed and why, \
         wrapped at 72 characters. Leave the description out when the summary \
         says it all.\n\
         - Describe only what the diff shows. Do not invent reasons, issue \
         numbers or trailers.\n\
         - Do not run tools or read files: everything you need is here.\n\
         - Reply with the message only, between a line ---commit--- and a \
         line ---end---, with no other text and no code fences.\n",
    );
    if amend {
        p.push_str(
            "\nThis message replaces the message of the last commit, which is \
             being amended: describe the whole diff below.\n",
        );
    }
    let draft = draft.trim();
    if !draft.is_empty() {
        p.push_str("\nThe author's draft message (keep its intent, improve it):\n");
        p.push_str(draft);
        p.push('\n');
    }
    if let Some(b) = &ctx.branch {
        p.push_str(&format!("\nBranch: {b}\n"));
    }
    if !ctx.recent_subjects.is_empty() {
        p.push_str("\nRecent commit subjects, newest first:\n");
        for s in &ctx.recent_subjects {
            p.push_str("- ");
            p.push_str(s);
            p.push('\n');
        }
    }
    if !ctx.stat.trim().is_empty() {
        p.push_str("\nFiles changed:\n");
        p.push_str(ctx.stat.trim_end());
        p.push('\n');
    }
    if !ctx.untracked.is_empty() {
        p.push_str("\nNew files (contents not shown):\n");
        for f in ctx.untracked.iter().take(100) {
            p.push_str("- ");
            p.push_str(f);
            p.push('\n');
        }
        if ctx.untracked.len() > 100 {
            p.push_str(&format!("- ... and {} more\n", ctx.untracked.len() - 100));
        }
    }
    p.push_str("\nDiff:\n");
    p.push_str(&trim_diff(&ctx.diff, MAX_DIFF_BYTES, MAX_FILE_BYTES));
    p
}

/// Removes terminal escape sequences (colour codes) from agent output.
fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            if chars.peek() == Some(&'[') {
                chars.next();
                for c in chars.by_ref() {
                    if ('@'..='~').contains(&c) {
                        break;
                    }
                }
            }
            continue;
        }
        if c != '\r' {
            out.push(c);
        }
    }
    out
}

/// Takes the summary and description out of what the agent printed: the
/// text between the markers (shells and CLIs can print more, and a CLI that
/// isn't signed in prints its error on stdout too); code fences, quotes and
/// "Summary:" labels go. `None` without the markers or a summary.
pub fn parse_reply(raw: &str) -> Option<(String, String)> {
    let text = strip_ansi(raw);
    let i = text.rfind(BEGIN)?;
    let rest = &text[i + BEGIN.len()..];
    let mut body = rest.split(END).next().unwrap_or(rest).to_string();
    body = body
        .lines()
        .filter(|l| !l.trim_start().starts_with("```"))
        .collect::<Vec<_>>()
        .join("\n");
    let (summary, description) = crate::changes_pane::split_message(&body);
    let mut summary = summary.as_str();
    for label in [
        "Summary:",
        "Subject:",
        "Commit message:",
        "summary:",
        "subject:",
    ] {
        if let Some(s) = summary.strip_prefix(label) {
            summary = s.trim();
        }
    }
    let summary = summary
        .trim_matches(|c| c == '`' || c == '"' || c == '*')
        .trim()
        .to_string();
    let mut description = description;
    for label in ["Description:", "Body:", "description:"] {
        if let Some(d) = description.strip_prefix(label) {
            description = d.trim_start_matches([' ', '\n']).to_string();
        }
    }
    (!summary.is_empty()).then_some((summary, description.trim_end().to_string()))
}

/// The first non-empty line of what an agent printed, shortened.
fn first_line(out: &str) -> String {
    let line = strip_ansi(out)
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty() && *l != BEGIN && *l != END)
        .unwrap_or("")
        .to_string();
    if line.chars().count() > 160 {
        format!("{}…", line.chars().take(160).collect::<String>())
    } else {
        line
    }
}

/// What a failed agent said: its last line on stderr, leaving out what an
/// interactive shell prints without a terminal; else its first line on
/// stdout (Claude Code prints "not signed in" there).
fn failure_detail(stderr: &str, stdout: &str) -> String {
    let noise = |l: &str| {
        l.contains("no job control")
            || l.contains("cannot set terminal process group")
            || l.contains("Inappropriate ioctl")
            || l.contains("can't access tty")
    };
    stderr
        .lines()
        .rev()
        .map(str::trim)
        .find(|l| !l.is_empty() && !noise(l))
        .map(str::to_string)
        .unwrap_or_else(|| first_line(stdout))
}

/// The program a command line starts (its first word, unquoted).
pub fn program_of(command: &str) -> Option<&str> {
    command
        .split_whitespace()
        .next()
        .map(|w| w.trim_matches(['"', '\'']))
        .filter(|w| !w.is_empty())
}

/// Why a generation failed, ready to show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GenError {
    /// No agent CLI from `commit_agents` is installed.
    NoAgent,
    /// The agent's program wasn't found.
    NotInstalled(String),
    /// It exited with an error; what it said last (stderr, else stdout).
    Failed {
        code: Option<i32>,
        detail: String,
    },
    /// It printed no commit message; its first line of output.
    Empty(String),
    TimedOut,
    /// Starting it failed.
    Spawn(String),
}

impl std::fmt::Display for GenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            GenError::NoAgent => write!(
                f,
                "No agent CLI found. Install Claude Code, Codex or Gemini CLI, \
                 or add one under commit_agents in terminal.json."
            ),
            GenError::NotInstalled(p) => write!(
                f,
                "{p} isn't installed or isn't on PATH. Pick another agent with ▾."
            ),
            GenError::Failed { code, detail } => {
                let last = detail.trim();
                match (code, last.is_empty()) {
                    (Some(c), true) => write!(f, "The agent stopped with exit code {c}."),
                    (_, false) => write!(f, "The agent failed: {last}"),
                    (None, true) => write!(f, "The agent stopped."),
                }
            }
            GenError::Empty(said) if said.is_empty() => {
                write!(f, "The agent gave no commit message. Try again.")
            }
            GenError::Empty(said) => write!(f, "The agent gave no commit message: {said}"),
            GenError::TimedOut => write!(
                f,
                "The agent took longer than {} seconds and was stopped.",
                TIMEOUT.as_secs()
            ),
            GenError::Spawn(e) => write!(f, "Couldn't start the agent: {e}"),
        }
    }
}

/// Is `program` on the login shell's PATH? (A GUI app's own PATH lacks what
/// shell rc files add, such as nvm's node.)
pub fn installed(program: &str) -> bool {
    let shell = shell_for_agents();
    let check = if cfg!(windows) {
        format!("where {program}")
    } else {
        format!("command -v {program}")
    };
    let argv = shell_argv(&shell, Some(&check));
    let mut cmd = Command::new(&argv[0]);
    cmd.args(&argv[1..])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    no_window(&mut cmd);
    cmd.status().is_ok_and(|s| s.success())
}

/// The first agent in `agents` whose program is installed.
pub fn first_installed(agents: &[AgentProfile]) -> Option<AgentProfile> {
    agents
        .iter()
        .find(|a| {
            a.command()
                .as_deref()
                .and_then(program_of)
                .is_some_and(installed)
        })
        .cloned()
}

fn shell_for_agents() -> PathBuf {
    // As for the chat agents: cmd hands its stdin to what it runs on
    // Windows, PowerShell doesn't.
    #[cfg(windows)]
    {
        PathBuf::from(std::env::var("ComSpec").unwrap_or_else(|_| "cmd.exe".into()))
    }
    #[cfg(not(windows))]
    {
        crate::terminal::login_shell()
    }
}

fn no_window(cmd: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        cmd.creation_flags(0x0800_0000);
    }
    #[cfg(not(windows))]
    let _ = cmd;
}

/// A running agent. Dropping it stops the agent.
pub struct Generation {
    child: Arc<Mutex<Option<Child>>>,
    cancelled: Arc<AtomicBool>,
}

impl Drop for Generation {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::SeqCst);
        if let Some(mut child) = self.child.lock().take()
            && !matches!(child.try_wait(), Ok(Some(_)))
        {
            stop_tree(&mut child);
            let _ = child.wait();
        }
    }
}

impl Generation {
    /// Runs `command` in `cwd` with `prompt` on stdin. The receiver gets
    /// the parsed message, or why there is none (nothing when cancelled).
    pub fn start(
        command: &str,
        cwd: &Path,
        prompt: String,
    ) -> (Self, oneshot::Receiver<Result<(String, String), GenError>>) {
        Self::start_in(&shell_for_agents(), command, cwd, prompt, TIMEOUT)
    }

    fn start_in(
        shell: &Path,
        command: &str,
        cwd: &Path,
        prompt: String,
        timeout: Duration,
    ) -> (Self, oneshot::Receiver<Result<(String, String), GenError>>) {
        let (tx, rx) = oneshot::channel();
        let child_slot: Arc<Mutex<Option<Child>>> = Arc::new(Mutex::new(None));
        let cancelled = Arc::new(AtomicBool::new(false));
        let this = Self {
            child: child_slot.clone(),
            cancelled: cancelled.clone(),
        };
        let argv = shell_argv(shell, Some(&exec_command(shell, command)));
        let mut cmd = Command::new(&argv[0]);
        cmd.args(&argv[1..])
            .current_dir(cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .env("FUJI_COMMIT_MESSAGE", "1")
            // Plain output: no colours, no spinners.
            .env("NO_COLOR", "1")
            .env("TERM", "dumb");
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt as _;
            cmd.process_group(0);
        }
        no_window(&mut cmd);
        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                let _ = tx.send(Err(GenError::Spawn(e.to_string())));
                return (this, rx);
            }
        };
        let program = program_of(command).unwrap_or(command).to_string();
        let stdin = child.stdin.take();
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        *child_slot.lock() = Some(child);

        if let Some(mut stdin) = stdin {
            std::thread::spawn(move || {
                let _ = stdin.write_all(prompt.as_bytes());
                // Dropping it closes the pipe: the agent sees end of input.
            });
        }
        let read_all = |pipe: Option<Box<dyn std::io::Read + Send>>| {
            std::thread::spawn(move || {
                let mut buf = Vec::new();
                if let Some(mut p) = pipe {
                    let _ = p.read_to_end(&mut buf);
                }
                String::from_utf8_lossy(&buf).into_owned()
            })
        };
        let out = read_all(stdout.map(|p| Box::new(p) as Box<dyn std::io::Read + Send>));
        let err = read_all(stderr.map(|p| Box::new(p) as Box<dyn std::io::Read + Send>));

        std::thread::spawn(move || {
            let started = Instant::now();
            let code = loop {
                if cancelled.load(Ordering::SeqCst) {
                    return;
                }
                {
                    let mut slot = child_slot.lock();
                    let Some(child) = slot.as_mut() else { return };
                    if let Ok(Some(status)) = child.try_wait() {
                        break status.code();
                    }
                    if started.elapsed() > timeout {
                        stop_tree(child);
                        let _ = child.wait();
                        slot.take();
                        drop(slot);
                        let _ = tx.send(Err(GenError::TimedOut));
                        return;
                    }
                }
                std::thread::sleep(Duration::from_millis(100));
            };
            let stdout = out.join().unwrap_or_default();
            let stderr = err.join().unwrap_or_default();
            if cancelled.load(Ordering::SeqCst) {
                return;
            }
            let stderr = strip_ansi(&stderr);
            let result = if code == Some(127)
                || (code != Some(0)
                    && (stderr.contains("command not found")
                        || stderr.contains("not recognized as an internal")))
            {
                Err(GenError::NotInstalled(program))
            } else if code != Some(0) {
                Err(GenError::Failed {
                    code,
                    detail: failure_detail(&stderr, &stdout),
                })
            } else {
                parse_reply(&stdout).ok_or_else(|| GenError::Empty(first_line(&stdout)))
            };
            let _ = tx.send(result);
        });
        (this, rx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx(diff: &str) -> MessageContext {
        MessageContext {
            branch: Some("main".into()),
            stat: " a.rs | 2 +-\n 1 file changed".into(),
            diff: diff.into(),
            untracked: vec![],
            recent_subjects: vec!["Settings: add a font picker".into(), "Fix tabs".into()],
        }
    }

    #[test]
    fn parses_marked_and_plain_replies() {
        let r = parse_reply(
            "Loading rc...\n---commit---\nCommit box: generate the message\n\n\
             Ask an agent CLI.\nNo API key.\n---end---\n",
        )
        .unwrap();
        assert_eq!(r.0, "Commit box: generate the message");
        assert_eq!(r.1, "Ask an agent CLI.\nNo API key.");

        let r = parse_reply("---commit---\n```\nFix crash on empty repo\n```\n").unwrap();
        assert_eq!(r, ("Fix crash on empty repo".into(), String::new()));

        let r =
            parse_reply("---commit---\nSummary: \"Add tour\"\n\nDescription: Walks through it.")
                .unwrap();
        assert_eq!(r, ("Add tour".into(), "Walks through it.".into()));

        let r = parse_reply("\u{1b}[32m---commit---\nfeat: x\u{1b}[0m\r\n---end---").unwrap();
        assert_eq!(r.0, "feat: x");

        assert!(parse_reply("  \n").is_none());
        // Without the markers it is not a message (a CLI's error, say).
        assert!(parse_reply("Authentication error · not signed in").is_none());
        assert_eq!(
            first_line("\n  Authentication error · not signed in\nmore"),
            "Authentication error · not signed in"
        );
        assert!(parse_reply("---commit---\n---end---").is_none());
    }

    #[test]
    fn trims_big_diffs_per_file_and_in_total() {
        let big: String = (0..2000).map(|i| format!("+line {i}\n")).collect();
        let diff = format!(
            "diff --git a/a.rs b/a.rs\n--- a/a.rs\n+++ b/a.rs\n{big}\
             diff --git a/Cargo.lock b/Cargo.lock\n+lock\n\
             diff --git a/b.rs b/b.rs\n+small\n"
        );
        let out = trim_diff(&diff, 48_000, 1_000);
        assert!(out.len() < 1_300, "{}", out.len());
        assert!(out.contains("more lines of this file left out"));
        assert!(out.contains("diff --git a/Cargo.lock b/Cargo.lock\n[generated file"));
        assert!(!out.contains("+lock"));
        assert!(out.ends_with("diff --git a/b.rs b/b.rs\n+small\n"));

        // Out of room: later files keep only their header.
        let out = trim_diff(&diff, 900, 1_000);
        assert!(out.contains("diff --git a/b.rs b/b.rs\n"));
        assert!(!out.contains("+small"));
        assert!(out.contains("last 1 files were left out"));

        // A small diff passes through untouched.
        let small = "diff --git a/x b/x\n+1\n";
        assert_eq!(trim_diff(small, 48_000, 10_000), small);
        // "diff --git " inside a line is not a file boundary.
        let inner = "diff --git a/x b/x\n+echo diff --git a b\n";
        assert_eq!(trim_diff(inner, 48_000, 10_000), inner);
    }

    #[test]
    fn prompt_holds_style_draft_and_diff() {
        let p = build_prompt(&ctx("diff --git a/a.rs b/a.rs\n+x\n"), "", false);
        assert!(p.contains("- Settings: add a font picker\n- Fix tabs\n"));
        assert!(p.contains("Branch: main"));
        assert!(p.contains("---commit---") && p.contains("+x"));
        assert!(!p.contains("draft message") && !p.contains("amended"));
        let p = build_prompt(&ctx(""), "wip fonts", true);
        assert!(p.contains("draft message (keep its intent, improve it):\nwip fonts"));
        assert!(p.contains("being amended"));
        let mut c = ctx("");
        c.untracked = vec!["new.rs".into()];
        assert!(build_prompt(&c, "", false).contains("New files (contents not shown):\n- new.rs"));
    }

    #[test]
    fn program_is_the_first_word() {
        assert_eq!(program_of("claude -p"), Some("claude"));
        assert_eq!(program_of("  \"gemini\" -p x"), Some("gemini"));
        assert_eq!(program_of("  "), None);
    }

    #[test]
    fn error_messages_read_well() {
        let e = GenError::Failed {
            code: Some(1),
            detail: failure_detail("noise\nError: not logged in\n\n", ""),
        };
        assert_eq!(e.to_string(), "The agent failed: Error: not logged in");
        assert_eq!(
            failure_detail(
                "bash: cannot set terminal process group (1): Inappropriate ioctl\n\
                 bash: no job control in this shell\n",
                "\nAuthentication error: not signed in\n"
            ),
            "Authentication error: not signed in"
        );
        let e = GenError::Failed {
            code: Some(2),
            detail: String::new(),
        };
        assert_eq!(e.to_string(), "The agent stopped with exit code 2.");
        assert!(
            GenError::NotInstalled("codex".into())
                .to_string()
                .starts_with("codex isn't")
        );
    }

    #[cfg(unix)]
    fn script(dir: &Path, body: &str) -> String {
        let path = dir.join("agent.sh");
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .unwrap();
        path.display().to_string()
    }

    #[cfg(unix)]
    fn run(cmd: &str, dir: &Path, timeout: Duration) -> Result<(String, String), GenError> {
        let (g, rx) =
            Generation::start_in(Path::new("/bin/sh"), cmd, dir, "the prompt".into(), timeout);
        let r = futures::executor::block_on(rx).expect("a result");
        drop(g);
        r
    }

    /// A fake agent echoes a message built from its stdin.
    #[cfg(unix)]
    #[test]
    fn runs_an_agent_with_the_prompt_on_stdin() {
        let dir = tempfile::tempdir().unwrap();
        let s = script(
            dir.path(),
            "read p; echo 'rc noise'; echo '---commit---'; echo \"Got $p\"; echo; \
             echo body; echo '---end---'",
        );
        let r = run(&s, dir.path(), Duration::from_secs(20)).unwrap();
        assert_eq!(r, ("Got the prompt".into(), "body".into()));

        let s = script(dir.path(), "echo 'Error: please log in' >&2; exit 3");
        assert_eq!(
            run(&s, dir.path(), Duration::from_secs(20))
                .unwrap_err()
                .to_string(),
            "The agent failed: Error: please log in"
        );
        assert_eq!(
            run("no-such-agent-xyz -p", dir.path(), Duration::from_secs(20)).unwrap_err(),
            GenError::NotInstalled("no-such-agent-xyz".into())
        );
        let s = script(dir.path(), "cat >/dev/null; echo '   '");
        assert_eq!(
            run(&s, dir.path(), Duration::from_secs(20)).unwrap_err(),
            GenError::Empty(String::new())
        );
        let s = script(dir.path(), "echo 'Not logged in. Run claude login.'");
        assert_eq!(
            run(&s, dir.path(), Duration::from_secs(20))
                .unwrap_err()
                .to_string(),
            "The agent gave no commit message: Not logged in. Run claude login."
        );
        let s = script(dir.path(), "sleep 30");
        assert_eq!(
            run(&s, dir.path(), Duration::from_millis(300)).unwrap_err(),
            GenError::TimedOut
        );
    }

    /// Dropping the generation stops the agent and sends nothing.
    #[cfg(unix)]
    #[test]
    fn cancel_stops_the_agent() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("still-running");
        let s = script(dir.path(), &format!("sleep 2; touch {}", marker.display()));
        let (g, rx) = Generation::start_in(
            Path::new("/bin/sh"),
            &s,
            dir.path(),
            String::new(),
            Duration::from_secs(20),
        );
        std::thread::sleep(Duration::from_millis(200));
        drop(g);
        assert!(futures::executor::block_on(rx).is_err(), "nothing is sent");
        std::thread::sleep(Duration::from_millis(2500));
        assert!(!marker.exists());
    }
}
