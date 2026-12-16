//! Terminal settings and agent profiles, stored in
//! `<config dir>/fuji/terminal.json` (separate from `state.json`).
//!
//! Edit the file to add profiles (`{"name": "Aider", "command": "aider"}`);
//! an empty command means "the login shell". Unknown or broken files fall
//! back to the defaults; missing fields take their default.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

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
}

impl Default for TerminalConfig {
    fn default() -> Self {
        Self {
            profiles: default_profiles(),
            option_as_meta: true,
            font_family: String::new(),
            font_size: 0.0,
            scrollback: 10_000,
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
        if cfg.scrollback == 0 {
            cfg.scrollback = TerminalConfig::default().scrollback;
        }
        cfg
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
}
