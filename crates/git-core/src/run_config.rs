//! Run commands and worktree setup, per repository.
//!
//! Each repository (every worktree of one clone) shares one
//! `<common git dir>/fuji/run.json`:
//! * `commands`: named commands (dev, test, build…) that the app runs in any
//!   worktree, in a terminal tab started there;
//! * `setup`: the install step a new worktree gets (`npm install`…);
//! * `copy`: files that git doesn't carry (`.env*`), copied from the main
//!   worktree into each new one ([`add_worktree`](crate::worktree::add_worktree)
//!   does this for every worktree it creates);
//! * `port_start`: where port blocks start.
//!
//! Until the file exists, [`detect`] guesses the commands from the project
//! (package.json, Cargo.toml, go.mod).
//!
//! Ports: each worktree gets its own block of [`PORTS_PER_WORKTREE`] ports
//! ([`port_for`]), kept in `<common git dir>/fuji/ports.json` so a worktree
//! keeps its port, and handed to the command as `PORT` / `FUJI_PORT` and in
//! place of `{port}` (see [`env`] and [`fill`]).

use std::collections::BTreeMap;
use std::net::TcpListener;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::board_agent::ShellKind;
use crate::error::{Error, Result};

/// Ports each worktree gets: `PORT` and the nine after it.
pub const PORTS_PER_WORKTREE: u16 = 10;
/// Where port blocks start unless the config says otherwise.
pub const DEFAULT_PORT_START: u16 = 3000;
/// Copied into new worktrees unless the config says otherwise.
pub const DEFAULT_COPY: &[&str] = &[".env*"];

/// One named command.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct RunCommand {
    pub name: String,
    pub command: String,
}

impl RunCommand {
    pub fn new(name: &str, command: &str) -> Self {
        Self {
            name: name.into(),
            command: command.into(),
        }
    }
}

/// What `run.json` holds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RunConfig {
    pub commands: Vec<RunCommand>,
    /// Runs in each new worktree; empty: nothing.
    pub setup: String,
    /// Paths relative to the worktree; `*` and `?` match within a name.
    pub copy: Vec<String>,
    pub port_start: u16,
}

impl Default for RunConfig {
    fn default() -> Self {
        Self {
            commands: Vec::new(),
            setup: String::new(),
            copy: DEFAULT_COPY.iter().map(|s| s.to_string()).collect(),
            port_start: DEFAULT_PORT_START,
        }
    }
}

impl RunConfig {
    /// Commands with a name and a command line, in order.
    pub fn usable(&self) -> impl Iterator<Item = &RunCommand> {
        self.commands
            .iter()
            .filter(|c| !c.name.trim().is_empty() && !c.command.trim().is_empty())
    }

    /// The setup step, when there is one.
    pub fn setup_command(&self) -> Option<&str> {
        Some(self.setup.trim()).filter(|s| !s.is_empty())
    }

    /// Port blocks never start below 1024 or run past 65535.
    pub fn sanitized(mut self) -> Self {
        let last = u16::MAX - PORTS_PER_WORKTREE;
        self.port_start = self.port_start.clamp(1024, last);
        self.copy.retain(|p| !p.trim().is_empty());
        self
    }
}

/// `<common dir>/fuji/run.json`.
pub fn config_path(common_dir: &Path) -> PathBuf {
    common_dir.join("fuji").join("run.json")
}

fn ports_path(common_dir: &Path) -> PathBuf {
    common_dir.join("fuji").join("ports.json")
}

/// The saved config, if there is one (a broken file reads as none).
pub fn load_saved(common_dir: &Path) -> Option<RunConfig> {
    let text = std::fs::read_to_string(config_path(common_dir)).ok()?;
    serde_json::from_str::<RunConfig>(&text)
        .ok()
        .map(RunConfig::sanitized)
}

/// The saved config, else what [`detect`] finds in `main_workdir`.
pub fn load(common_dir: &Path, main_workdir: &Path) -> RunConfig {
    load_saved(common_dir).unwrap_or_else(|| detect(main_workdir))
}

/// Writes `run.json` (through a temporary file).
pub fn save(common_dir: &Path, config: &RunConfig) -> Result<()> {
    let config = config.clone().sanitized();
    let text = serde_json::to_string_pretty(&config)
        .map_err(|e| Error::Other(format!("run.json: {e}")))?;
    write_atomic(&config_path(common_dir), &text)
}

fn write_atomic(path: &Path, text: &str) -> Result<()> {
    let dir = path
        .parent()
        .ok_or_else(|| Error::Other("no folder".into()))?;
    std::fs::create_dir_all(dir)?;
    let tmp = path.with_extension(format!("tmp{}", std::process::id()));
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

// ------------------------------------------------------------- detection

/// Commands, setup and copy list guessed from the project in `workdir`.
pub fn detect(workdir: &Path) -> RunConfig {
    let mut c = RunConfig::default();
    let has = |name: &str| workdir.join(name).exists();
    if has("package.json") {
        let pm = if has("pnpm-lock.yaml") {
            "pnpm"
        } else if has("yarn.lock") {
            "yarn"
        } else if has("bun.lock") || has("bun.lockb") {
            "bun"
        } else {
            "npm"
        };
        c.setup = format!("{pm} install");
        let scripts = std::fs::read_to_string(workdir.join("package.json"))
            .ok()
            .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
            .and_then(|v| v.get("scripts").cloned())
            .and_then(|s| s.as_object().cloned())
            .unwrap_or_default();
        let script = |n: &str| scripts.get(n).and_then(|v| v.as_str()).map(str::to_string);
        let run = |n: &str| match (pm, n) {
            ("npm", "test") => "npm test".to_string(),
            ("npm", _) => format!("npm run {n}"),
            ("bun", _) => format!("bun run {n}"),
            _ => format!("{pm} {n}"),
        };
        let dev = ["dev", "start", "serve"]
            .into_iter()
            .find_map(|n| script(n).map(|body| (n, body)));
        if let Some((name, body)) = dev {
            let mut cmd = run(name);
            // Vite and friends ignore $PORT; tell them.
            if ["vite", "astro", "svelte-kit", "nuxt"]
                .iter()
                .any(|t| body.contains(t))
                && !body.contains("--port")
            {
                cmd.push_str(if pm == "npm" {
                    " -- --port {port}"
                } else {
                    " --port {port}"
                });
            }
            c.commands.push(RunCommand::new("dev", &cmd));
        }
        for n in ["test", "build"] {
            if script(n).is_some() {
                c.commands.push(RunCommand::new(n, &run(n)));
            }
        }
    } else if has("Cargo.toml") {
        c.commands = vec![
            RunCommand::new("dev", "cargo run"),
            RunCommand::new("test", "cargo test"),
            RunCommand::new("build", "cargo build"),
        ];
    } else if has("go.mod") {
        c.commands = vec![
            RunCommand::new("dev", "go run ."),
            RunCommand::new("test", "go test ./..."),
            RunCommand::new("build", "go build ./..."),
        ];
    }
    c
}

// ------------------------------------------------------------------ copy

/// Whether `name` matches `pattern` (`*` any run, `?` one character).
pub fn glob_match(pattern: &str, name: &str) -> bool {
    fn go(p: &[char], n: &[char]) -> bool {
        match p.first() {
            None => n.is_empty(),
            Some('*') => (0..=n.len()).any(|i| go(&p[1..], &n[i..])),
            Some('?') => !n.is_empty() && go(&p[1..], &n[1..]),
            Some(c) => n.first() == Some(c) && go(&p[1..], &n[1..]),
        }
    }
    let p: Vec<char> = pattern.chars().collect();
    let n: Vec<char> = name.chars().collect();
    go(&p, &n)
}

/// The paths under `root` (relative) that `pattern` names. Patterns are
/// relative, `/`-separated; `..` and absolute patterns name nothing, and
/// `.git` is never matched.
pub fn expand(root: &Path, pattern: &str) -> Vec<PathBuf> {
    let pattern = pattern.trim().replace('\\', "/");
    let parts: Vec<&str> = pattern
        .trim_start_matches("./")
        .split('/')
        .filter(|p| !p.is_empty() && *p != ".")
        .collect();
    if parts.is_empty()
        || pattern.starts_with('/')
        || parts.iter().any(|p| *p == ".." || p.contains(':'))
    {
        return Vec::new();
    }
    let mut found = vec![PathBuf::new()];
    for part in parts {
        let mut next = Vec::new();
        for rel in &found {
            if part.contains(['*', '?']) {
                let Ok(entries) = std::fs::read_dir(root.join(rel)) else {
                    continue;
                };
                let mut names: Vec<String> = entries
                    .flatten()
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .filter(|n| n != ".git" && glob_match(part, n))
                    .collect();
                names.sort();
                next.extend(names.into_iter().map(|n| rel.join(n)));
            } else if part != ".git" {
                let p = rel.join(part);
                if root.join(&p).symlink_metadata().is_ok() {
                    next.push(p);
                }
            }
        }
        found = next;
    }
    found.retain(|p| p.components().all(|c| matches!(c, Component::Normal(_))));
    found
}

/// Copies what `patterns` name from `from` into `to`, keeping anything
/// already there. Returns the paths copied (relative).
pub fn copy_files(from: &Path, to: &Path, patterns: &[String]) -> Result<Vec<PathBuf>> {
    let mut copied = Vec::new();
    for pattern in patterns {
        for rel in expand(from, pattern) {
            if copy_path(&from.join(&rel), &to.join(&rel))? {
                copied.push(rel);
            }
        }
    }
    copied.sort();
    copied.dedup();
    Ok(copied)
}

/// Copies a file or a folder (recursively); false when `dst` exists.
fn copy_path(src: &Path, dst: &Path) -> Result<bool> {
    if dst.symlink_metadata().is_ok() {
        return Ok(false);
    }
    let meta = std::fs::metadata(src)?;
    if let Some(parent) = dst.parent() {
        std::fs::create_dir_all(parent)?;
    }
    if meta.is_dir() {
        std::fs::create_dir_all(dst)?;
        for entry in std::fs::read_dir(src)?.flatten() {
            copy_path(&entry.path(), &dst.join(entry.file_name()))?;
        }
    } else {
        std::fs::copy(src, dst)?;
    }
    Ok(true)
}

/// Copies the config's files from the main worktree into the new worktree
/// `path` of the repository whose shared git dir is `common_dir`.
pub fn prepare_worktree(
    common_dir: &Path,
    main_workdir: &Path,
    path: &Path,
) -> Result<Vec<PathBuf>> {
    if same(main_workdir, path) {
        return Ok(Vec::new());
    }
    let config = load(common_dir, main_workdir);
    copy_files(main_workdir, path, &config.copy)
}

fn same(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}

// ----------------------------------------------------------------- ports

fn key(path: &Path) -> String {
    path.canonicalize()
        .unwrap_or_else(|_| path.to_path_buf())
        .display()
        .to_string()
}

fn free(port: u16) -> bool {
    TcpListener::bind(("127.0.0.1", port)).is_ok()
}

/// The first port of `worktree`'s block: the one it had, or the lowest
/// block from `start` that no other worktree holds and that is free now.
/// Blocks of worktrees that no longer exist are given back.
pub fn port_for(common_dir: &Path, worktree: &Path, start: u16) -> Result<u16> {
    port_for_with(common_dir, worktree, start, free)
}

fn port_for_with(
    common_dir: &Path,
    worktree: &Path,
    start: u16,
    is_free: impl Fn(u16) -> bool,
) -> Result<u16> {
    let path = ports_path(common_dir);
    let mut ports: BTreeMap<String, u16> = std::fs::read_to_string(&path)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default();
    ports.retain(|p, _| Path::new(p).exists());
    let me = key(worktree);
    if let Some(port) = ports.get(&me) {
        return Ok(*port);
    }
    let step = PORTS_PER_WORKTREE as u32;
    let mut base = start.max(1024) as u32;
    let port = loop {
        if base + step > u16::MAX as u32 {
            return Err(Error::Other("no free ports left".into()));
        }
        let p = base as u16;
        let taken = ports
            .values()
            .any(|q| (*q as u32) < base + step && base < *q as u32 + step);
        if !taken && is_free(p) {
            break p;
        }
        base += step;
    };
    ports.insert(me, port);
    let text = serde_json::to_string_pretty(&ports)
        .map_err(|e| Error::Other(format!("ports.json: {e}")))?;
    write_atomic(&path, &text)?;
    Ok(port)
}

// ------------------------------------------------------------- commands

/// `command` with `{port}` replaced by `port`.
pub fn fill(command: &str, port: u16) -> String {
    command.replace("{port}", &port.to_string())
}

/// Environment for a command in `worktree`.
pub fn env(port: u16, worktree: &Path, main_workdir: &Path) -> Vec<(String, String)> {
    let name = worktree
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    vec![
        ("PORT".into(), port.to_string()),
        ("FUJI_PORT".into(), port.to_string()),
        ("FUJI_PORT_COUNT".into(), PORTS_PER_WORKTREE.to_string()),
        ("FUJI_WORKTREE".into(), worktree.display().to_string()),
        ("FUJI_WORKTREE_NAME".into(), name),
        ("FUJI_ROOT".into(), main_workdir.display().to_string()),
    ]
}

/// `first`, then `second` whether or not `first` worked, in `shell`.
pub fn then(shell: ShellKind, first: &str, second: &str) -> String {
    let sep = match shell {
        ShellKind::Cmd => " & ",
        _ => "; ",
    };
    format!("{first}{sep}{second}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn globs() {
        assert!(glob_match(".env*", ".env"));
        assert!(glob_match(".env*", ".env.local"));
        assert!(!glob_match(".env*", "env"));
        assert!(glob_match("*.key", "a.key"));
        assert!(glob_match("a?c", "abc"));
        assert!(!glob_match("a?c", "ac"));
    }

    #[test]
    fn expand_and_copy_keep_existing_files() {
        let from = tempfile::tempdir().unwrap();
        let to = tempfile::tempdir().unwrap();
        let f = from.path();
        std::fs::write(f.join(".env"), "A=1").unwrap();
        std::fs::write(f.join(".env.local"), "B=2").unwrap();
        std::fs::write(f.join("other"), "x").unwrap();
        std::fs::create_dir_all(f.join("config/keys")).unwrap();
        std::fs::write(f.join("config/keys/a.pem"), "k").unwrap();
        std::fs::create_dir_all(f.join(".git")).unwrap();
        std::fs::write(to.path().join(".env.local"), "mine").unwrap();

        assert_eq!(
            expand(f, ".env*"),
            vec![PathBuf::from(".env"), PathBuf::from(".env.local")]
        );
        assert!(expand(f, "../x").is_empty());
        assert!(expand(f, "/etc/passwd").is_empty());
        assert!(expand(f, "*").iter().all(|p| p != Path::new(".git")));

        let copied = copy_files(
            f,
            to.path(),
            &[".env*".into(), "config/keys".into(), "missing".into()],
        )
        .unwrap();
        assert_eq!(
            copied,
            vec![PathBuf::from(".env"), PathBuf::from("config/keys")]
        );
        let read = |p: &str| std::fs::read_to_string(to.path().join(p)).unwrap();
        assert_eq!(read(".env"), "A=1");
        assert_eq!(read(".env.local"), "mine");
        assert_eq!(read("config/keys/a.pem"), "k");
        assert!(!to.path().join("other").exists());
    }

    #[test]
    fn detects_node_rust_and_go() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(
            d.path().join("package.json"),
            r#"{"scripts":{"dev":"vite","build":"vite build","test":"vitest"}}"#,
        )
        .unwrap();
        std::fs::write(d.path().join("pnpm-lock.yaml"), "").unwrap();
        let c = detect(d.path());
        assert_eq!(c.setup, "pnpm install");
        assert_eq!(
            c.commands,
            vec![
                RunCommand::new("dev", "pnpm dev --port {port}"),
                RunCommand::new("test", "pnpm test"),
                RunCommand::new("build", "pnpm build"),
            ]
        );

        let d = tempfile::tempdir().unwrap();
        std::fs::write(
            d.path().join("package.json"),
            r#"{"scripts":{"start":"next start"}}"#,
        )
        .unwrap();
        let c = detect(d.path());
        assert_eq!(c.setup, "npm install");
        assert_eq!(c.commands, vec![RunCommand::new("dev", "npm run start")]);

        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("Cargo.toml"), "").unwrap();
        assert_eq!(
            detect(d.path()).commands[1],
            RunCommand::new("test", "cargo test")
        );
        assert!(detect(d.path()).setup.is_empty());

        let d = tempfile::tempdir().unwrap();
        assert!(detect(d.path()).commands.is_empty());
        assert_eq!(detect(d.path()).copy, vec![".env*".to_string()]);
    }

    #[test]
    fn saved_config_wins_and_round_trips() {
        let common = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        std::fs::write(work.path().join("Cargo.toml"), "").unwrap();
        assert!(load_saved(common.path()).is_none());
        let mut c = load(common.path(), work.path());
        assert_eq!(c.commands.len(), 3);
        c.commands = vec![RunCommand::new("serve", "make serve")];
        c.port_start = 80;
        save(common.path(), &c).unwrap();
        let back = load(common.path(), work.path());
        assert_eq!(back.commands, vec![RunCommand::new("serve", "make serve")]);
        assert_eq!(back.port_start, 1024);
    }

    #[test]
    fn each_worktree_keeps_its_own_port_block() {
        let common = tempfile::tempdir().unwrap();
        let a = tempfile::tempdir().unwrap();
        let b = tempfile::tempdir().unwrap();
        let c = tempfile::tempdir().unwrap();
        let all_free = |_| true;
        let pa = port_for_with(common.path(), a.path(), 4000, all_free).unwrap();
        let pb = port_for_with(common.path(), b.path(), 4000, all_free).unwrap();
        assert_eq!((pa, pb), (4000, 4010));
        // Asked again: the same port.
        assert_eq!(
            port_for_with(common.path(), a.path(), 4000, all_free).unwrap(),
            4000
        );
        // A busy port is skipped.
        let pc = port_for_with(common.path(), c.path(), 4000, |p| p != 4020).unwrap();
        assert_eq!(pc, 4030);
        // A worktree that is gone gives its block back.
        let gone = a.path().to_path_buf();
        drop(a);
        assert!(!gone.exists());
        let d = tempfile::tempdir().unwrap();
        assert_eq!(
            port_for_with(common.path(), d.path(), 4000, all_free).unwrap(),
            4000
        );
    }

    #[test]
    fn fill_env_and_then() {
        assert_eq!(fill("vite --port {port}", 3010), "vite --port 3010");
        let env = env(3010, Path::new("/w/app-feat"), Path::new("/w/app"));
        assert!(env.contains(&("PORT".into(), "3010".into())));
        assert!(env.contains(&("FUJI_WORKTREE_NAME".into(), "app-feat".into())));
        assert_eq!(then(ShellKind::Posix, "npm i", "claude"), "npm i; claude");
        assert_eq!(then(ShellKind::Cmd, "npm i", "claude"), "npm i & claude");
    }
}
