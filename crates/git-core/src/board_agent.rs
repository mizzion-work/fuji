//! Start agent: one action on the worktree board that creates a branch and
//! a worktree for each agent, runs the agent's command there and connects
//! it to `fuji mcp`, so the board covers the work from start to landing.
//!
//! Shared by the app and yama. Where an agent runs:
//!
//! * [`Launcher::Terminal`]: a tab of the app's built-in terminal (the app
//!   opens it; [`start`] only prepares the worktree and the command).
//! * [`Launcher::Herdr`]: a new herdr workspace in the worktree
//!   (`herdr workspace create --cwd … --label …`, then `herdr pane run`).
//! * [`Launcher::Tmux`]: a new tmux window (inside tmux) or a detached
//!   session named after the agent.
//! * [`Launcher::Custom`]: a command line of the user's with `{path}`,
//!   `{branch}`, `{name}` and `{command}` filled in.
//!
//! The MCP server is connected without touching the worktree (an untracked
//! file there would block landing): Claude Code gets `--mcp-config` with a
//! file under `<common dir>/fuji/agents/`, Codex gets `-c mcp_servers.…`.
//! Other agents' commands run as they are; `{prompt}` in a profile's
//! command is replaced by the task.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::board_store::{self, Actor, MemberKind, StartedAgent};
use crate::error::{Error, Result};
use crate::repo::Repo;
use crate::worktree::{self, WorktreeTarget};

/// At most this many agents per Start agent.
pub const MAX_AGENTS: usize = 8;

/// Appended to Claude Code's system prompt when the MCP server is
/// connected, so the agent keeps the board up to date.
pub const BOARD_GUIDE: &str = "You work in a git worktree that is shown on fuji's worktree \
board. Use the fuji MCP tools: call report_status with working when you start, with blocked \
and your question in summary when you need a decision, and with ready_for_review once your \
work is committed. After a review, read get_review_comments and answer each comment with \
reply_to_comment before you continue.";

// ------------------------------------------------------------ launchers

/// Where a started agent runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Launcher {
    /// The app's built-in terminal.
    #[default]
    Terminal,
    Herdr,
    Tmux,
    Custom,
}

impl Launcher {
    pub const ALL: [Launcher; 4] = [
        Launcher::Terminal,
        Launcher::Herdr,
        Launcher::Tmux,
        Launcher::Custom,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Launcher::Terminal => "fuji terminal",
            Launcher::Herdr => "herdr",
            Launcher::Tmux => "tmux",
            Launcher::Custom => "custom command",
        }
    }

    /// The program it needs on `PATH`, if any.
    pub fn program(self) -> Option<&'static str> {
        match self {
            Launcher::Herdr => Some("herdr"),
            Launcher::Tmux => Some("tmux"),
            _ => None,
        }
    }

    /// Whether it can run here: its program is installed (custom and the
    /// built-in terminal always can).
    pub fn available(self) -> bool {
        self.program()
            .is_none_or(|p| crate::tools::find(p).is_some())
    }

    /// The launcher to offer first: herdr when it's installed, else the
    /// built-in terminal (`in_app`) or tmux.
    pub fn default_for(in_app: bool) -> Launcher {
        if Launcher::Herdr.available() {
            Launcher::Herdr
        } else if in_app {
            Launcher::Terminal
        } else {
            Launcher::Tmux
        }
    }
}

/// What the user chose last, kept in `<config>/fuji/terminal.json` next to
/// the agent profiles (`board_launcher`, `custom_launcher`).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct LaunchPrefs {
    #[serde(rename = "board_launcher")]
    pub launcher: Option<Launcher>,
    #[serde(rename = "custom_launcher")]
    pub custom: String,
    /// Agent profiles (`[{"name", "command"}]`), as the app stores them.
    pub profiles: Vec<Profile>,
}

/// An agent profile from `terminal.json`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Profile {
    pub name: String,
    #[serde(default)]
    pub command: String,
}

impl LaunchPrefs {
    /// Reads `terminal.json`; anything missing or broken gives defaults.
    pub fn load() -> LaunchPrefs {
        let mut p = config_path()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|s| serde_json::from_str::<LaunchPrefs>(&s).ok())
            .unwrap_or_default();
        p.profiles
            .retain(|p| !p.name.trim().is_empty() && !p.command.trim().is_empty());
        if p.profiles.is_empty() {
            p.profiles = vec![
                Profile {
                    name: "Claude Code".into(),
                    command: "claude".into(),
                },
                Profile {
                    name: "Codex".into(),
                    command: "codex".into(),
                },
            ];
        }
        p
    }
}

/// Saves the launcher choice into `path` (a `terminal.json`), keeping
/// every other setting in the file as it is.
pub fn remember_launcher(path: &Path, launcher: Launcher, custom: &str) -> std::io::Result<()> {
    let mut v = std::fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
        .filter(serde_json::Value::is_object)
        .unwrap_or_else(|| serde_json::json!({}));
    v["board_launcher"] = serde_json::to_value(launcher).map_err(std::io::Error::other)?;
    v["custom_launcher"] = serde_json::Value::String(custom.trim().to_string());
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let json = serde_json::to_string_pretty(&v).map_err(std::io::Error::other)?;
    std::fs::write(path, json)
}

/// The program agents run as `<program> mcp`: this executable, or the
/// AppImage it was started from (whose mount goes away with the app).
/// Started as the old `fuji-tui` name, it's the `yama` next to it, so new
/// agent configs don't point at a name that goes away.
pub fn mcp_program() -> Option<PathBuf> {
    if let Some(image) = std::env::var_os("APPIMAGE").map(PathBuf::from)
        && image.is_file()
    {
        return Some(image);
    }
    std::env::current_exe().ok().map(|exe| renamed_tui(&exe))
}

/// `…/fuji-tui` (the terminal app's name up to 1.2) becomes `…/yama` when
/// that is next to it; anything else stays.
fn renamed_tui(exe: &Path) -> PathBuf {
    if exe.file_stem().is_some_and(|s| s == "fuji-tui") {
        let yama = exe.with_file_name(if cfg!(windows) { "yama.exe" } else { "yama" });
        if yama.is_file() {
            return yama;
        }
    }
    exe.to_path_buf()
}

/// The per-user config folder (what the app's `dirs::config_dir` gives).
pub fn config_dir() -> Option<PathBuf> {
    let env = |k: &str| {
        std::env::var_os(k)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    if cfg!(windows) {
        env("APPDATA")
    } else if cfg!(target_os = "macos") {
        env("HOME").map(|h| h.join("Library").join("Application Support"))
    } else {
        env("XDG_CONFIG_HOME").or_else(|| env("HOME").map(|h| h.join(".config")))
    }
}

/// `<config>/fuji/terminal.json`.
pub fn config_path() -> Option<PathBuf> {
    config_dir().map(|d| d.join("fuji").join("terminal.json"))
}

// ---------------------------------------------------------------- shells

/// How the shell that runs the agent's command quotes words.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellKind {
    Posix,
    PowerShell,
    Cmd,
}

impl ShellKind {
    /// The kind of shell `program` is (by file name).
    pub fn of(program: &Path) -> ShellKind {
        let name = program
            .file_stem()
            .map(|n| n.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        match name.as_str() {
            "pwsh" | "powershell" => ShellKind::PowerShell,
            "cmd" => ShellKind::Cmd,
            _ => ShellKind::Posix,
        }
    }

    /// This system's usual shell for herdr, tmux and custom launchers.
    pub fn native() -> ShellKind {
        if cfg!(windows) {
            ShellKind::PowerShell
        } else {
            ShellKind::Posix
        }
    }

    /// `s` as one word.
    pub fn quote(self, s: &str) -> String {
        match self {
            ShellKind::Posix => format!("'{}'", s.replace('\'', r"'\''")),
            ShellKind::PowerShell => format!("'{}'", s.replace('\'', "''")),
            // cmd.exe has no way to quote a line break or a quote inside
            // quotes; both become spaces / single quotes.
            ShellKind::Cmd => format!(
                "\"{}\"",
                s.replace(['\r', '\n'], " ")
                    .replace('"', "'")
                    .replace('%', "%%")
            ),
        }
    }
}

// ----------------------------------------------------------------- names

/// The task's first non-empty line, cut to 120 characters.
pub fn task_title(task: &str) -> String {
    let line = task
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("");
    line.chars().take(120).collect()
}

/// `text` as a branch- and name-safe slug: lower-case ASCII letters and
/// digits joined by `-`, at most `max` characters, cut at a `-`.
pub fn slug(text: &str, max: usize) -> String {
    let mut out = String::new();
    for c in text.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
    }
    let mut out = out.trim_end_matches('-').to_string();
    if out.len() > max {
        out.truncate(max);
        if let Some(i) = out.rfind('-').filter(|&i| i >= max / 2) {
            out.truncate(i);
        }
        out = out.trim_end_matches('-').to_string();
    }
    out
}

/// The branch Start agent suggests for a task: `agent/<slug>`. A task with
/// no Latin letters or digits (Thai, say) gets `agent/task-<time>`.
pub fn auto_branch(task: &str, now: i64) -> String {
    let s = slug(&task_title(task), 40);
    if s.is_empty() {
        format!("agent/task-{}", now.rem_euclid(1_000_000))
    } else {
        format!("agent/{s}")
    }
}

/// Folder for a new worktree: next to the main worktree,
/// `<repo>-<branch with / and spaces as ->`.
pub fn new_worktree_path(main_workdir: &Path, branch: &str) -> PathBuf {
    let repo = main_workdir
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "repo".into());
    let slug: String = branch
        .chars()
        .map(|c| {
            if c == '/' || c.is_whitespace() {
                '-'
            } else {
                c
            }
        })
        .collect();
    main_workdir
        .parent()
        .unwrap_or(main_workdir)
        .join(format!("{repo}-{slug}"))
}

/// The program a command starts (first word, without folder or `.exe`).
fn program_name(command: &str) -> String {
    let first = command.split_whitespace().next().unwrap_or("");
    Path::new(first)
        .file_stem()
        .map(|n| n.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default()
}

/// One agent of a Start agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    pub branch: String,
    pub path: PathBuf,
    /// Member name: `<program>-<branch tail>`, e.g. `claude-fix-login-2`.
    pub agent: String,
}

/// Branches, folders and names for `count` agents on `branch` (with `-1`,
/// `-2`… when there is more than one).
pub fn plans(main_workdir: &Path, branch: &str, count: usize, command: &str) -> Vec<Plan> {
    let count = count.clamp(1, MAX_AGENTS);
    let program = match slug(&program_name(command), 16) {
        s if s.is_empty() => "agent".to_string(),
        s => s,
    };
    let tail = slug(branch.rsplit('/').next().unwrap_or(branch), 30);
    (1..=count)
        .map(|i| {
            let branch = if count == 1 {
                branch.to_string()
            } else {
                format!("{branch}-{i}")
            };
            let mut agent = if tail.is_empty() {
                program.clone()
            } else {
                format!("{program}-{tail}")
            };
            if count > 1 {
                agent += &format!("-{i}");
            }
            Plan {
                path: new_worktree_path(main_workdir, &branch),
                branch,
                agent,
            }
        })
        .collect()
}

/// Checks every plan before anything is created: valid, unused branch
/// names and free folders.
pub fn check_plans(repo: &Repo, plans: &[Plan]) -> Result<()> {
    for (i, p) in plans.iter().enumerate() {
        crate::branch::validate_branch_name(repo, &p.branch)?;
        if repo
            .rev_parse(&format!("refs/heads/{}", p.branch))?
            .is_some()
        {
            return Err(Error::Other(format!(
                "a branch named {} already exists; pick another branch name",
                p.branch
            )));
        }
        if p.path.exists() {
            return Err(Error::Other(format!(
                "{} already exists; pick another branch name",
                p.path.display()
            )));
        }
        if plans[..i].iter().any(|q| q.branch == p.branch) {
            return Err(Error::Other(format!("{} is used twice", p.branch)));
        }
    }
    Ok(())
}

// ------------------------------------------------------------------ MCP

/// The agents Start agent knows how to connect to `fuji mcp`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentKind {
    ClaudeCode,
    Codex,
}

/// Which known agent `command` starts.
pub fn agent_kind(command: &str) -> Option<AgentKind> {
    match program_name(command).as_str() {
        "claude" => Some(AgentKind::ClaudeCode),
        "codex" => Some(AgentKind::Codex),
        _ => None,
    }
}

/// Where Start agent keeps per-agent files: `<common dir>/fuji/agents`.
pub fn agents_dir(common_dir: &Path) -> PathBuf {
    common_dir.join("fuji").join("agents")
}

/// Claude Code's `--mcp-config` file for one agent: `fuji mcp`, told the
/// agent's name through `FUJI_AGENT`.
pub fn mcp_json(fuji: &Path, agent: &str) -> String {
    let v = serde_json::json!({
        "mcpServers": {
            "fuji": {
                "type": "stdio",
                "command": fuji.display().to_string(),
                "args": ["mcp"],
                "env": { "FUJI_AGENT": agent },
            }
        }
    });
    serde_json::to_string_pretty(&v).unwrap_or_default()
}

/// A TOML basic string.
fn toml_str(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// How the agent reaches `fuji mcp`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mcp {
    /// The fuji (or yama) program that serves `mcp`.
    pub fuji: PathBuf,
    /// Claude Code's config file ([`mcp_json`]).
    pub config: PathBuf,
}

/// The command line that starts the agent: the profile's command with the
/// MCP options for Claude Code or Codex after the program, and the task as
/// the first prompt (in place of `{prompt}` when the command has it).
pub fn agent_command(
    base: &str,
    prompt: &str,
    agent: &str,
    mcp: Option<&Mcp>,
    shell: ShellKind,
) -> String {
    let base = base.trim();
    let prompt = prompt.trim();
    let q = |s: &str| shell.quote(s);
    let has_placeholder = base.contains("{prompt}");
    let base = if has_placeholder {
        base.replace("{prompt}", &q(prompt))
    } else {
        base.to_string()
    };
    let kind = agent_kind(&base);
    let mut extra: Vec<String> = Vec::new();
    if let Some(m) = mcp {
        match kind {
            Some(AgentKind::ClaudeCode) => {
                extra.push("--mcp-config".into());
                extra.push(q(&m.config.display().to_string()));
                extra.push("--append-system-prompt".into());
                extra.push(q(BOARD_GUIDE));
            }
            Some(AgentKind::Codex) => {
                let fuji = m.fuji.display().to_string();
                for kv in [
                    format!("mcp_servers.fuji.command={}", toml_str(&fuji)),
                    "mcp_servers.fuji.args=[\"mcp\"]".to_string(),
                    format!("mcp_servers.fuji.env={{FUJI_AGENT={}}}", toml_str(agent)),
                ] {
                    extra.push("-c".into());
                    extra.push(q(&kv));
                }
            }
            None => {}
        }
    }
    let (program, rest) = match base.find(char::is_whitespace) {
        Some(i) => (&base[..i], &base[i..]),
        None => (base.as_str(), ""),
    };
    let mut line = program.to_string();
    for e in &extra {
        line.push(' ');
        line.push_str(e);
    }
    line.push_str(rest);
    if !has_placeholder && kind.is_some() && !prompt.is_empty() {
        line.push(' ');
        line.push_str(&q(prompt));
    }
    line
}

// -------------------------------------------------------------- running

/// Runs a launcher program; `Err` carries what it printed.
fn run(program: &Path, args: &[&str]) -> std::result::Result<String, String> {
    let name = program
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let out = crate::tools::command(program)
        .args(args)
        .env("PATH", crate::tools::augmented_path())
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("{name}: {e}"))?;
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    if out.status.success() {
        return Ok(stdout);
    }
    let stderr = String::from_utf8_lossy(&out.stderr);
    let msg = [stderr.trim(), stdout.trim()]
        .into_iter()
        .find(|s| !s.is_empty())
        .unwrap_or("failed")
        .to_string();
    Err(format!("{name} {}: {msg}", args.first().unwrap_or(&"")))
}

/// The pane id in herdr's JSON answer (`.result.root_pane.pane_id`).
pub fn herdr_pane_id(answer: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(answer.trim()).ok()?;
    v.pointer("/result/root_pane/pane_id")
        .and_then(|p| match p {
            serde_json::Value::String(s) => Some(s.clone()),
            serde_json::Value::Number(n) => Some(n.to_string()),
            _ => None,
        })
}

/// `template` with `{path}`, `{branch}`, `{name}` and `{command}` replaced
/// by quoted values.
pub fn fill_template(
    template: &str,
    path: &Path,
    branch: &str,
    name: &str,
    command: &str,
    shell: ShellKind,
) -> String {
    template
        .replace("{path}", &shell.quote(&path.display().to_string()))
        .replace("{branch}", &shell.quote(branch))
        .replace("{name}", &shell.quote(name))
        .replace("{command}", &shell.quote(command))
}

/// Starts `command` in `path` with an external launcher and says where it
/// runs. [`Launcher::Terminal`] is the app's to open.
pub fn launch(
    launcher: Launcher,
    custom: &str,
    path: &Path,
    branch: &str,
    name: &str,
    command: &str,
) -> std::result::Result<String, String> {
    let dir = path.display().to_string();
    match launcher {
        Launcher::Terminal => Err("the built-in terminal is only in the fuji app".into()),
        Launcher::Herdr => {
            let herdr = crate::tools::find("herdr")
                .ok_or("herdr isn't installed (or not on PATH): see herdr.dev")?;
            let answer = run(
                &herdr,
                &["workspace", "create", "--cwd", &dir, "--label", name],
            )
            .map_err(|e| format!("{e}\nIs herdr running? Start it once with `herdr`."))?;
            let pane = herdr_pane_id(&answer)
                .ok_or_else(|| format!("herdr gave no pane id: {}", answer.trim()))?;
            run(&herdr, &["pane", "run", &pane, command])?;
            Ok(format!("herdr workspace {name}"))
        }
        Launcher::Tmux => {
            let tmux = crate::tools::find("tmux").ok_or("tmux isn't installed (or not on PATH)")?;
            let inside = std::env::var_os("TMUX").is_some_and(|v| !v.is_empty());
            let session = name.replace(['.', ':'], "-");
            let pane = if inside {
                run(
                    &tmux,
                    &[
                        "new-window",
                        "-d",
                        "-P",
                        "-F",
                        "#{pane_id}",
                        "-c",
                        &dir,
                        "-n",
                        name,
                    ],
                )?
            } else {
                run(
                    &tmux,
                    &[
                        "new-session",
                        "-d",
                        "-P",
                        "-F",
                        "#{pane_id}",
                        "-s",
                        &session,
                        "-c",
                        &dir,
                    ],
                )?
            };
            let pane = pane.trim().to_string();
            run(&tmux, &["send-keys", "-t", &pane, "-l", command])?;
            run(&tmux, &["send-keys", "-t", &pane, "Enter"])?;
            Ok(if inside {
                format!("tmux window {name}")
            } else {
                format!("tmux session {session} (tmux attach -t {session})")
            })
        }
        Launcher::Custom => {
            let template = custom.trim();
            if template.is_empty() {
                return Err("set the custom command first".into());
            }
            let shell = ShellKind::native();
            let line = fill_template(template, path, branch, name, command, shell);
            let (prog, flag) = if cfg!(windows) {
                ("powershell", "-Command")
            } else {
                ("sh", "-c")
            };
            let mut child = crate::tools::command(prog)
                .arg(flag)
                .arg(&line)
                .current_dir(path)
                .env("PATH", crate::tools::augmented_path())
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::piped())
                .spawn()
                .map_err(|e| format!("{prog}: {e}"))?;
            // Most launchers hand off and exit at once; one that keeps
            // running is left to run.
            let until = Instant::now() + Duration::from_secs(5);
            while Instant::now() < until {
                match child.try_wait() {
                    Ok(Some(status)) if status.success() => return Ok("custom command".into()),
                    Ok(Some(status)) => {
                        let mut err = String::new();
                        if let Some(mut e) = child.stderr.take() {
                            let _ = std::io::Read::read_to_string(&mut e, &mut err);
                        }
                        return Err(format!(
                            "the custom command failed ({status}): {}",
                            err.trim()
                        ));
                    }
                    Ok(None) => std::thread::sleep(Duration::from_millis(100)),
                    Err(e) => return Err(e.to_string()),
                }
            }
            Ok("custom command".into())
        }
    }
}

// --------------------------------------------------------------- start

/// Everything a Start agent needs.
#[derive(Debug, Clone)]
pub struct Request {
    /// Any folder of the repository.
    pub repo: PathBuf,
    pub task: String,
    pub profile: Profile,
    /// Empty: [`auto_branch`].
    pub branch: String,
    /// Empty: the current branch.
    pub base: String,
    pub count: usize,
    pub launcher: Launcher,
    pub custom: String,
    /// The program that serves `mcp`; `None` leaves MCP out.
    pub mcp: Option<PathBuf>,
    /// The shell that runs the agent's command.
    pub shell: ShellKind,
    /// Who starts it (for the activity log).
    pub me: String,
}

/// One started (or failed) agent.
#[derive(Debug, Clone)]
pub struct Started {
    /// The board key (branch).
    pub key: String,
    pub path: PathBuf,
    pub agent: String,
    /// The command line to run in `path`.
    pub command: String,
    /// Where it runs, or why it didn't start. For the built-in terminal
    /// this is `Ok("")`: the app opens the tab.
    pub outcome: std::result::Result<String, String>,
}

/// Creates the worktrees, records them on the board and starts the agents
/// (except in the built-in terminal, which the caller opens). Nothing is
/// created when a branch name or folder is taken; an agent that fails
/// after its worktree exists keeps the worktree and reports why.
pub fn start(req: &Request) -> Result<Vec<Started>> {
    let repo = Repo::open(&req.repo)?;
    let main = worktree::list_worktrees(&repo.workdir)?
        .into_iter()
        .find(|w| w.is_main)
        .map(|w| w.path)
        .unwrap_or_else(|| repo.workdir.clone());
    let now = board_store::now();
    let branch = match req.branch.trim() {
        "" => auto_branch(&req.task, now),
        b => b.to_string(),
    };
    let base = match req.base.trim() {
        "" => None,
        b => Some(b.to_string()),
    };
    if req.profile.command.trim().is_empty() {
        return Err(Error::Other("the agent profile has no command".into()));
    }
    let plans = plans(&main, &branch, req.count, &req.profile.command);
    check_plans(&repo, &plans)?;
    let title = task_title(&req.task);
    let mut out = Vec::new();
    for p in plans {
        if let Err(e) = worktree::add_worktree(
            &repo,
            &p.path,
            WorktreeTarget::NewBranch {
                name: p.branch.clone(),
                start: base.clone(),
            },
        ) {
            out.push(Started {
                key: p.branch,
                path: p.path,
                agent: p.agent,
                command: String::new(),
                outcome: Err(e.to_string()),
            });
            continue;
        }
        let mcp = match &req.mcp {
            Some(fuji) if agent_kind(&req.profile.command).is_some() => {
                let dir = agents_dir(&repo.common_dir);
                let config = dir.join(format!("{}.mcp.json", p.agent));
                std::fs::create_dir_all(&dir)
                    .and_then(|_| std::fs::write(&config, mcp_json(fuji, &p.agent)))
                    .ok()
                    .map(|_| Mcp {
                        fuji: fuji.clone(),
                        config,
                    })
            }
            _ => None,
        };
        let command = agent_command(
            &req.profile.command,
            &req.task,
            &p.agent,
            mcp.as_ref(),
            req.shell,
        );
        let started = StartedAgent {
            agent: p.agent.clone(),
            profile: req.profile.name.clone(),
            launcher: req.launcher.label().to_string(),
            task: title.clone(),
            prompt: req.task.trim().to_string(),
            by: req.me.clone(),
            at: now,
        };
        record_started(&repo.common_dir, &p.branch, started)?;
        let outcome = match req.launcher {
            Launcher::Terminal => Ok(String::new()),
            l => launch(l, &req.custom, &p.path, &p.branch, &p.agent, &command),
        };
        if let Err(e) = &outcome {
            let key = p.branch.clone();
            let line = format!(
                "Couldn't start the agent: {}",
                e.lines().next().unwrap_or("")
            );
            board_store::update(&repo.common_dir, move |d| {
                d.item_mut(&key).log(Actor::You, line.clone())
            })?;
        }
        out.push(Started {
            key: p.branch,
            path: p.path,
            agent: p.agent,
            command,
            outcome,
        });
    }
    Ok(out)
}

/// Puts a started agent on the board: its member, the assignee, the running
/// cycle, the task and a line in the activity log.
pub fn record_started(common_dir: &Path, key: &str, started: StartedAgent) -> Result<()> {
    board_store::update(common_dir, |d| {
        let now = board_store::now();
        let name = d.add_member(&started.agent, MemberKind::Agent);
        let current = d.current_cycle(now).map(|c| c.id);
        let item = d.item_mut(key);
        if item.assignee.is_none() {
            item.assignee = Some(name.clone());
        }
        if item.cycle.is_none() {
            item.cycle = current;
        }
        item.log(
            Actor::You,
            format!(
                "Started {name} ({}) in {}",
                started.profile, started.launcher
            ),
        );
        item.started = Some(started);
    })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TestRepo;

    #[test]
    fn mcp_program_skips_the_old_tui_name() {
        let tmp = tempfile::tempdir().unwrap();
        let ext = if cfg!(windows) { ".exe" } else { "" };
        let old = tmp.path().join(format!("fuji-tui{ext}"));
        let yama = tmp.path().join(format!("yama{ext}"));
        let fuji = tmp.path().join(format!("fuji{ext}"));
        // No yama next to it: the old name stays (it still runs).
        assert_eq!(renamed_tui(&old), old);
        std::fs::write(&yama, "").unwrap();
        assert_eq!(renamed_tui(&old), yama);
        assert_eq!(renamed_tui(&yama), yama);
        assert_eq!(renamed_tui(&fuji), fuji);
    }

    #[test]
    fn slugs_and_branches() {
        assert_eq!(slug("Fix the login page!", 40), "fix-the-login-page");
        assert_eq!(slug("  --A__b  ", 40), "a-b");
        assert_eq!(slug("แก้ปุ่ม login", 40), "login");
        assert_eq!(slug("aaaa-bbbb-cccc", 11), "aaaa-bbbb");
        assert_eq!(task_title("\n  Add dark mode \nmore"), "Add dark mode");
        assert_eq!(
            auto_branch("Add dark mode\nand tests", 5),
            "agent/add-dark-mode"
        );
        assert_eq!(auto_branch("แก้ปุ่ม", 1_234_567), "agent/task-234567");
    }

    #[test]
    fn plans_for_several_agents() {
        let one = plans(Path::new("/src/fuji"), "agent/fix-login", 1, "claude");
        assert_eq!(one.len(), 1);
        assert_eq!(one[0].branch, "agent/fix-login");
        assert_eq!(one[0].path, PathBuf::from("/src/fuji-agent-fix-login"));
        assert_eq!(one[0].agent, "claude-fix-login");
        let three = plans(
            Path::new("/src/fuji"),
            "agent/x",
            3,
            "/usr/bin/codex --full-auto",
        );
        let names: Vec<_> = three.iter().map(|p| p.branch.as_str()).collect();
        assert_eq!(names, ["agent/x-1", "agent/x-2", "agent/x-3"]);
        assert_eq!(three[2].agent, "codex-x-3");
        assert_eq!(three[1].path, PathBuf::from("/src/fuji-agent-x-2"));
        assert_eq!(plans(Path::new("/r"), "b", 99, "aider").len(), MAX_AGENTS);
    }

    #[test]
    fn quoting() {
        assert_eq!(ShellKind::Posix.quote("it's"), r"'it'\''s'");
        assert_eq!(ShellKind::PowerShell.quote("it's"), "'it''s'");
        assert_eq!(ShellKind::Cmd.quote("a\n\"b\" 5%"), "\"a 'b' 5%%\"");
        assert_eq!(
            ShellKind::of(Path::new("C:/x/pwsh.exe")),
            ShellKind::PowerShell
        );
        assert_eq!(ShellKind::of(Path::new("cmd.exe")), ShellKind::Cmd);
        assert_eq!(ShellKind::of(Path::new("/bin/zsh")), ShellKind::Posix);
    }

    #[test]
    fn commands_connect_mcp_and_pass_the_task() {
        let mcp = Mcp {
            fuji: PathBuf::from("/Apps/Fuji.app/Contents/MacOS/fuji"),
            config: PathBuf::from("/r/.git/fuji/agents/claude-x.mcp.json"),
        };
        let c = agent_command(
            "claude",
            "Fix it's bug",
            "claude-x",
            Some(&mcp),
            ShellKind::Posix,
        );
        assert!(
            c.starts_with("claude --mcp-config '/r/.git/fuji/agents/claude-x.mcp.json' --append-system-prompt '"),
            "{c}"
        );
        assert!(c.ends_with(r" 'Fix it'\''s bug'"), "{c}");

        let c = agent_command(
            "codex --full-auto",
            "Go",
            "codex-x",
            Some(&mcp),
            ShellKind::Posix,
        );
        assert_eq!(
            c,
            "codex -c 'mcp_servers.fuji.command=\"/Apps/Fuji.app/Contents/MacOS/fuji\"' \
             -c 'mcp_servers.fuji.args=[\"mcp\"]' -c 'mcp_servers.fuji.env={FUJI_AGENT=\"codex-x\"}' \
             --full-auto 'Go'"
        );

        // Without MCP, and for an agent fuji doesn't know.
        assert_eq!(
            agent_command("claude", "", "a", None, ShellKind::Posix),
            "claude"
        );
        assert_eq!(
            agent_command("aider --yes", "Do X", "a", Some(&mcp), ShellKind::Posix),
            "aider --yes"
        );
        assert_eq!(
            agent_command(
                "aider --message {prompt}",
                "Do X",
                "a",
                None,
                ShellKind::Posix
            ),
            "aider --message 'Do X'"
        );
        assert_eq!(
            agent_command(
                "claude {prompt} --verbose",
                "Hi",
                "a",
                None,
                ShellKind::PowerShell
            ),
            "claude 'Hi' --verbose"
        );
    }

    #[test]
    fn mcp_config_names_the_agent() {
        let v: serde_json::Value =
            serde_json::from_str(&mcp_json(Path::new("/bin/fuji"), "claude-a")).unwrap();
        assert_eq!(v["mcpServers"]["fuji"]["command"], "/bin/fuji");
        assert_eq!(v["mcpServers"]["fuji"]["args"][0], "mcp");
        assert_eq!(v["mcpServers"]["fuji"]["env"]["FUJI_AGENT"], "claude-a");
    }

    #[test]
    fn herdr_answers_and_templates() {
        let a = r#"{"id":"1","result":{"workspace":{"workspace_id":"w3"},"tab":{"tab_id":"w3:t1"},"root_pane":{"pane_id":"w3:p1"}}}"#;
        assert_eq!(herdr_pane_id(a).as_deref(), Some("w3:p1"));
        assert_eq!(herdr_pane_id("{\"error\":{}}"), None);
        assert_eq!(herdr_pane_id("not json"), None);
        assert_eq!(
            fill_template(
                "wezterm cli spawn --cwd {path} -- sh -c {command}",
                Path::new("/w/x"),
                "agent/x",
                "claude-x",
                "claude 'hi'",
                ShellKind::Posix
            ),
            r"wezterm cli spawn --cwd '/w/x' -- sh -c 'claude '\''hi'\'''"
        );
    }

    #[test]
    fn remembering_the_launcher_keeps_other_settings() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("fuji").join("terminal.json");
        remember_launcher(&path, Launcher::Tmux, " x {path} ").unwrap();
        std::fs::write(
            &path,
            r#"{"font_size": 13.0, "board_launcher": "tmux", "profiles": []}"#,
        )
        .unwrap();
        remember_launcher(&path, Launcher::Herdr, "").unwrap();
        let v: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(v["font_size"], 13.0);
        assert_eq!(v["board_launcher"], "herdr");
        assert_eq!(v["custom_launcher"], "");
    }

    #[test]
    fn prefs_read_the_terminal_file_shape() {
        let p: LaunchPrefs = serde_json::from_str(
            r#"{"profiles":[{"name":"Claude Code","command":"claude"}],"option_as_meta":true,
                "board_launcher":"herdr","custom_launcher":"x {command}"}"#,
        )
        .unwrap();
        assert_eq!(p.launcher, Some(Launcher::Herdr));
        assert_eq!(p.custom, "x {command}");
        assert_eq!(p.profiles[0].command, "claude");
    }

    #[cfg(unix)]
    #[test]
    fn start_creates_worktrees_and_records_them() {
        let t = TestRepo::new();
        t.commit("init", &[("a.txt", "a")]);
        let req = Request {
            repo: t.path().to_path_buf(),
            task: "Add a README\nwith install steps".into(),
            profile: Profile {
                name: "Claude Code".into(),
                command: "claude".into(),
            },
            branch: String::new(),
            base: "main".into(),
            count: 2,
            launcher: Launcher::Custom,
            custom: "true {path} {command}".into(),
            mcp: Some(PathBuf::from("/bin/fuji")),
            shell: ShellKind::Posix,
            me: "Tester".into(),
        };
        let started = start(&req).unwrap();
        assert_eq!(started.len(), 2);
        for s in &started {
            assert!(s.outcome.is_ok(), "{:?}", s.outcome);
            assert!(s.path.is_dir());
            assert!(s.command.contains("--mcp-config"), "{}", s.command);
        }
        assert_eq!(started[0].key, "agent/add-a-readme-1");
        assert_eq!(started[1].agent, "claude-add-a-readme-2");
        let data = board_store::load(&t.repo.common_dir).unwrap();
        let item = data.item("agent/add-a-readme-1").unwrap();
        assert_eq!(item.assignee.as_deref(), Some("claude-add-a-readme-1"));
        let s = item.started.as_ref().unwrap();
        assert_eq!(s.task, "Add a README");
        assert_eq!(s.prompt, "Add a README\nwith install steps");
        assert!(
            item.activity
                .last()
                .unwrap()
                .text
                .contains("custom command")
        );
        assert!(data.member("claude-add-a-readme-2").is_some());
        // The MCP config lives outside the worktree, so it stays clean.
        assert!(
            agents_dir(&t.repo.common_dir)
                .join("claude-add-a-readme-1.mcp.json")
                .is_file()
        );
        let status = crate::board::entries(t.path(), "main").unwrap();
        let e = status
            .iter()
            .find(|e| e.name() == "agent/add-a-readme-1")
            .unwrap();
        assert_eq!(e.dirty(), 0);
        assert_eq!(
            board_store::derive_status(e, data.item("agent/add-a-readme-1")),
            board_store::Status::InProgress
        );
        assert_eq!(
            crate::board_view::title_for(e, data.item("agent/add-a-readme-1")),
            "Add a README"
        );

        // The same branch again: nothing is created.
        let err = start(&Request {
            count: 1,
            branch: "agent/add-a-readme-1".into(),
            ..req.clone()
        })
        .unwrap_err();
        assert!(err.to_string().contains("already exists"), "{err}");

        // A launcher that fails keeps the worktree and says why.
        let failed = start(&Request {
            count: 1,
            branch: "agent/other".into(),
            custom: "echo nope >&2; exit 3".into(),
            ..req
        })
        .unwrap();
        let err = failed[0].outcome.as_ref().unwrap_err();
        assert!(err.contains("nope"), "{err}");
        assert!(failed[0].path.is_dir());
        for s in started.iter().chain(&failed) {
            let _ = std::fs::remove_dir_all(&s.path);
        }
    }
}
