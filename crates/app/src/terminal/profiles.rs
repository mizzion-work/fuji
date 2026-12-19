//! Terminal settings and agent profiles, stored in
//! `<config dir>/fuji/terminal.json` (separate from `state.json`).
//!
//! Edit the file to add profiles (`{"name": "Aider", "command": "aider"}`);
//! an empty command means "the login shell". Unknown or broken files fall
//! back to the defaults; missing fields take their default.

use std::path::{Path, PathBuf};

use gpui_kit::{App, Global};
use serde::{Deserialize, Serialize};

/// Shape of the terminal cursor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CursorStylePref {
    #[default]
    Block,
    Bar,
    Underline,
}

/// Font sizes offered in Settings ▸ Terminal (0 = the theme's size).
pub const FONT_SIZES: [f32; 8] = [0.0, 11.0, 12.0, 13.0, 14.0, 15.0, 16.0, 18.0];
/// Scrollback choices in Settings ▸ Terminal.
pub const SCROLLBACK_CHOICES: [usize; 4] = [1_000, 10_000, 50_000, 100_000];

/// One way to start an agent (or a plain shell).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentProfile {
    pub name: String,
    /// Run inside the login shell; empty = just the shell.
    #[serde(default)]
    pub command: String,
}

impl AgentProfile {
    pub fn new(name: &str, command: &str) -> Self {
        Self {
            name: name.into(),
            command: command.into(),
        }
    }

    /// The command to run, `None` for a plain shell.
    pub fn command(&self) -> Option<String> {
        let c = self.command.trim();
        (!c.is_empty()).then(|| c.to_string())
    }
}

/// Everything in `terminal.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TerminalConfig {
    pub profiles: Vec<AgentProfile>,
    /// ⌥ sends ESC + key (Meta) instead of composing characters.
    pub option_as_meta: bool,
    /// Empty = the theme's monospace font.
    pub font_family: String,
    /// 0 = the theme's monospace size.
    pub font_size: f32,
    /// Lines kept above the screen.
    pub scrollback: usize,
    pub cursor: CursorStylePref,
    pub cursor_blink: bool,
    /// Copy the selection to the clipboard when the mouse is released.
    pub copy_on_select: bool,
    /// Ask before closing a tab whose program is still running.
    pub confirm_close_running: bool,
    /// Start Claude Code with fuji's hooks and Codex with its notify
    /// program, so a tab knows when its agent works, asks or finishes.
    pub agent_hooks: bool,
    /// Where the board's Start agent ran agents last (`None`: herdr when
    /// it's installed, else this terminal).
    pub board_launcher: Option<git_core::board_agent::Launcher>,
    /// The command line for Start agent's custom launcher.
    pub custom_launcher: String,
    /// Agents the chat pane can start: each command speaks the Agent
    /// Client Protocol on stdio.
    pub chat_agents: Vec<AgentProfile>,
    /// The chat agent picked last (its name).
    pub chat_agent: String,
    /// Agents the commit box's Generate button can ask for a commit
    /// message: each command reads the prompt on stdin and prints the
    /// answer on stdout.
    pub commit_agents: Vec<AgentProfile>,
    /// The commit agent picked last (its name); empty = the first one
    /// that is installed.
    pub commit_agent: String,
}

impl Default for TerminalConfig {
    fn default() -> Self {
        Self {
            profiles: default_profiles(),
            option_as_meta: true,
            font_family: String::new(),
            font_size: 0.0,
            scrollback: 10_000,
            cursor: CursorStylePref::Block,
            cursor_blink: true,
            copy_on_select: false,
            confirm_close_running: true,
            agent_hooks: true,
            board_launcher: None,
            custom_launcher: String::new(),
            chat_agents: default_chat_agents(),
            chat_agent: String::new(),
            commit_agents: default_commit_agents(),
            commit_agent: String::new(),
        }
    }
}

/// Claude Code, Codex and a plain shell.
pub fn default_profiles() -> Vec<AgentProfile> {
    vec![
        AgentProfile::new("Claude Code", "claude"),
        AgentProfile::new("Codex", "codex"),
        AgentProfile::new("Shell", ""),
    ]
}

/// Agents with an Agent Client Protocol mode, for the chat pane. Claude
/// Code and Codex speak it through adapters fetched by `npx`; Gemini CLI
/// has it built in.
pub fn default_chat_agents() -> Vec<AgentProfile> {
    vec![
        AgentProfile::new(
            "Claude Code",
            "npx -y @agentclientprotocol/claude-agent-acp",
        ),
        AgentProfile::new("Codex", "npx -y @agentclientprotocol/codex-acp"),
        AgentProfile::new("Gemini CLI", "gemini --acp"),
    ]
}

/// Agent CLIs in their one-shot (headless) mode, for generating commit
/// messages: no API key, they use the sign-in the CLI already has.
pub fn default_commit_agents() -> Vec<AgentProfile> {
    vec![
        AgentProfile::new("Claude Code", "claude -p"),
        AgentProfile::new("Codex", "codex exec --sandbox read-only -"),
        AgentProfile::new("Gemini CLI", "gemini -p \"Follow the instructions above.\""),
    ]
}

/// `<config dir>/fuji/terminal.json`.
pub fn config_path() -> Option<PathBuf> {
    dirs::config_dir().map(|d| d.join("fuji").join("terminal.json"))
}

impl TerminalConfig {
    /// Reads `path`; a missing or unreadable file gives the defaults, and an
    /// empty profile list gets the default profiles back.
    pub fn load_from(path: &Path) -> Self {
        let mut cfg = std::fs::read_to_string(path)
            .ok()
            .and_then(|s| serde_json::from_str::<TerminalConfig>(&s).ok())
            .unwrap_or_default();
        cfg.profiles.retain(|p| !p.name.trim().is_empty());
        if cfg.profiles.is_empty() {
            cfg.profiles = default_profiles();
        }
        cfg.chat_agents
            .retain(|p| !p.name.trim().is_empty() && p.command().is_some());
        if cfg.chat_agents.is_empty() {
            cfg.chat_agents = default_chat_agents();
        }
        cfg.commit_agents
            .retain(|p| !p.name.trim().is_empty() && p.command().is_some());
        if cfg.commit_agents.is_empty() {
            cfg.commit_agents = default_commit_agents();
        }
        if cfg.scrollback == 0 {
            cfg.scrollback = TerminalConfig::default().scrollback;
        }
        cfg
    }

    /// The chat agent picked last, else the first one.
    pub fn chat_agent(&self) -> AgentProfile {
        self.chat_agents
            .iter()
            .find(|p| p.name == self.chat_agent)
            .or(self.chat_agents.first())
            .cloned()
            .unwrap_or_else(|| default_chat_agents().remove(0))
    }

    /// The commit agent picked by name, if it is still listed.
    pub fn commit_agent_picked(&self) -> Option<AgentProfile> {
        self.commit_agents
            .iter()
            .find(|p| p.name == self.commit_agent)
            .cloned()
    }

    /// Launch profiles other than the plain shell (the ones Settings edits).
    pub fn launchers(&self) -> impl Iterator<Item = (usize, &AgentProfile)> {
        self.profiles
            .iter()
            .enumerate()
            .filter(|(_, p)| p.command().is_some())
    }

    /// Adds a launcher; empty names or commands are refused.
    pub fn add_launcher(&mut self, name: &str, command: &str) -> bool {
        let (name, command) = (name.trim(), command.trim());
        if name.is_empty() || command.is_empty() {
            return false;
        }
        let at = self
            .profiles
            .iter()
            .position(|p| p.command().is_none())
            .unwrap_or(self.profiles.len());
        self.profiles.insert(at, AgentProfile::new(name, command));
        true
    }

    /// Removes profile `index` unless it is the plain shell.
    pub fn remove_launcher(&mut self, index: usize) {
        if self
            .profiles
            .get(index)
            .is_some_and(|p| p.command().is_some())
        {
            self.profiles.remove(index);
        }
        if !self.profiles.iter().any(|p| p.command().is_none()) {
            self.profiles.push(AgentProfile::new("Shell", ""));
        }
    }

    /// Writes `path` (creating its folder).
    pub fn save_to(&self, path: &Path) -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let json = serde_json::to_string_pretty(self).map_err(std::io::Error::other)?;
        std::fs::write(path, json)
    }

    /// The user's settings; writes the defaults once so they can be edited.
    pub fn load() -> Self {
        let Some(path) = config_path() else {
            return Self::default();
        };
        let cfg = Self::load_from(&path);
        if !path.exists() {
            let _ = cfg.save_to(&path);
        }
        cfg
    }

    /// Display name for a tab running `command`: the matching profile's
    /// name, else the command's first word, else "Shell".
    pub fn name_for(&self, command: Option<&str>) -> String {
        let Some(cmd) = command.map(str::trim).filter(|c| !c.is_empty()) else {
            return "Shell".into();
        };
        if let Some(p) = self.profiles.iter().find(|p| p.command.trim() == cmd) {
            return p.name.clone();
        }
        cmd.split_whitespace().next().unwrap_or(cmd).to_string()
    }
}

/// Runtime home of the terminal settings: every panel reads it, Settings
/// changes it and it is saved to `terminal.json` on each change.
#[derive(Debug, Default)]
pub struct TerminalConfigStore {
    config: TerminalConfig,
    /// `None` in tests: changes are not written.
    path: Option<PathBuf>,
}

impl Global for TerminalConfigStore {}

/// Loads `terminal.json` into the global once.
pub fn init_terminal_config(cx: &mut App) {
    if cx.has_global::<TerminalConfigStore>() {
        return;
    }
    cx.set_global(TerminalConfigStore {
        config: TerminalConfig::load(),
        path: config_path(),
    });
}

/// The current terminal settings.
pub fn terminal_config(cx: &App) -> TerminalConfig {
    cx.try_global::<TerminalConfigStore>()
        .map(|s| s.config.clone())
        .unwrap_or_default()
}

/// Changes the terminal settings and saves them when something changed.
pub fn update_terminal_config(cx: &mut App, f: impl FnOnce(&mut TerminalConfig)) {
    if !cx.has_global::<TerminalConfigStore>() {
        cx.set_global(TerminalConfigStore::default());
    }
    let store = cx.global_mut::<TerminalConfigStore>();
    let before = store.config.clone();
    f(&mut store.config);
    if store.config.scrollback == 0 {
        store.config.scrollback = TerminalConfig::default().scrollback;
    }
    if store.config != before
        && let Some(path) = store.path.clone()
    {
        let _ = store.config.save_to(&path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_when_missing_or_broken() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("fuji").join("terminal.json");
        let cfg = TerminalConfig::load_from(&path);
        assert_eq!(cfg, TerminalConfig::default());
        let names: Vec<_> = cfg.profiles.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["Claude Code", "Codex", "Shell"]);
        assert_eq!(cfg.profiles[0].command(), Some("claude".into()));
        assert_eq!(cfg.profiles[2].command(), None);

        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "{ not json").unwrap();
        assert_eq!(TerminalConfig::load_from(&path), TerminalConfig::default());
        std::fs::write(&path, r#"{"profiles": [], "option_as_meta": false}"#).unwrap();
        let cfg = TerminalConfig::load_from(&path);
        assert_eq!(cfg.profiles, default_profiles());
        assert!(!cfg.option_as_meta);
        assert_eq!(cfg.chat_agents, default_chat_agents());
    }

    #[test]
    fn chat_agents_fill_in_and_pick() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("terminal.json");
        // An older file without chat agents, or one with only blanks.
        std::fs::write(&path, r#"{"chat_agents": [{"name": "x", "command": " "}]}"#).unwrap();
        let mut cfg = TerminalConfig::load_from(&path);
        assert_eq!(cfg.chat_agents, default_chat_agents());
        assert_eq!(cfg.chat_agent().name, "Claude Code");
        cfg.chat_agent = "Gemini CLI".into();
        assert_eq!(cfg.chat_agent().command(), Some("gemini --acp".into()));
        cfg.chat_agent = "Gone".into();
        assert_eq!(cfg.chat_agent().name, "Claude Code");
    }

    #[test]
    fn commit_agents_fill_in_and_pick() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("terminal.json");
        std::fs::write(
            &path,
            r#"{"commit_agents": [{"name": "x", "command": ""}]}"#,
        )
        .unwrap();
        let mut cfg = TerminalConfig::load_from(&path);
        assert_eq!(cfg.commit_agents, default_commit_agents());
        assert!(cfg.commit_agent_picked().is_none());
        cfg.commit_agent = "Codex".into();
        assert_eq!(cfg.commit_agent_picked().unwrap().name, "Codex");
        std::fs::write(
            &path,
            r#"{"commit_agents": [{"name": "Aider", "command": "aider --message-file -"}]}"#,
        )
        .unwrap();
        let cfg = TerminalConfig::load_from(&path);
        assert_eq!(cfg.commit_agents.len(), 1);
        assert_eq!(cfg.commit_agents[0].name, "Aider");
    }

    #[test]
    fn round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested").join("terminal.json");
        let mut cfg = TerminalConfig::default();
        cfg.profiles.push(AgentProfile::new("Aider", "aider --yes"));
        cfg.option_as_meta = false;
        cfg.font_size = 13.0;
        cfg.save_to(&path).unwrap();
        assert_eq!(TerminalConfig::load_from(&path), cfg);
        assert_eq!(cfg.name_for(Some("aider --yes")), "Aider");
        assert_eq!(cfg.name_for(Some("claude")), "Claude Code");
        assert_eq!(cfg.name_for(Some("htop -d 5")), "htop");
        assert_eq!(cfg.name_for(None), "Shell");
        assert_eq!(cfg.name_for(Some("  ")), "Shell");
    }

    #[test]
    fn launchers_add_and_remove() {
        let mut cfg = TerminalConfig::default();
        let names = |c: &TerminalConfig| {
            c.launchers()
                .map(|(_, p)| p.name.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(names(&cfg), ["Claude Code", "Codex"]);
        assert!(!cfg.add_launcher(" ", "x"));
        assert!(!cfg.add_launcher("Aider", " "));
        assert!(cfg.add_launcher("Aider", " aider "));
        assert_eq!(names(&cfg), ["Claude Code", "Codex", "Aider"]);
        assert_eq!(cfg.profiles.last().unwrap().name, "Shell");
        cfg.remove_launcher(0);
        assert_eq!(names(&cfg), ["Codex", "Aider"]);
        let shell = cfg.profiles.len() - 1;
        cfg.remove_launcher(shell);
        assert_eq!(cfg.profiles.len(), 3);
        // Old files without the new fields keep their defaults.
        let old: TerminalConfig = serde_json::from_str(r#"{"scrollback": 500}"#).unwrap();
        assert!(old.confirm_close_running && old.agent_hooks && old.cursor_blink);
        assert!(!old.copy_on_select);
        assert_eq!(old.cursor, CursorStylePref::Block);
    }
}
