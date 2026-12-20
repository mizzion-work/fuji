//! Picking a repository tab's terminals, agents and agent chat back up
//! after the tab (or Fuji) was closed.
//!
//! When a repository tab closes (or Fuji quits), the workspace keeps a
//! [`RepoSession`] for it in `state.json`: each terminal tab's folder and
//! launcher, the agent's conversation id when its hooks reported one
//! (Claude Code), the terminal and agent split layout, and the agent
//! chat's agent, worktree and ACP session. When the repository opens again
//! its tab shows a bar offering to resume them.
//!
//! What comes back:
//! * shells: a fresh login shell in the same folder (not the scrollback or
//!   a program that was running in it);
//! * agents with a known resume (`terminal::agent_events::resume_command`):
//!   Claude Code by its conversation id (else `--continue`), Codex
//!   (`resume --last`) and Gemini CLI (`--resume`);
//! * other launchers: started again, fresh;
//! * the agent chat: its ACP session through `session/load` when the agent
//!   offers it, else a new chat.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// How many repositories' sessions `state.json` keeps.
pub const MAX_SAVED: usize = 24;

/// One terminal tab, as it was.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SavedTerminal {
    /// Its label ("Shell", "Claude Code").
    pub name: String,
    pub cwd: PathBuf,
    /// The launcher command it was started with; `None` for a shell.
    pub launcher: Option<String>,
    /// The agent's conversation id, when it reported one.
    pub agent_session: Option<String>,
    /// An agent typed into this shell (`claude`), not started from a
    /// launcher: the shell comes back with its resume command typed in.
    pub foreground: Option<String>,
}

impl SavedTerminal {
    pub fn is_agent(&self) -> bool {
        self.launcher.is_some() || self.foreground.is_some()
    }

    /// The agent's name for the resume bar: the launcher's, or the typed
    /// agent's ("Claude Code").
    pub fn agent_label(&self) -> String {
        match (&self.launcher, &self.foreground) {
            (None, Some(program)) => crate::terminal::agent_label(program).to_string(),
            _ => self.name.clone(),
        }
    }
}

/// The agent chat, as it was.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SavedChat {
    /// Agent name (a `chat_agents` entry).
    pub agent: String,
    /// Its command then (used when that agent is no longer configured).
    pub command: String,
    pub workdir: PathBuf,
    /// The ACP session, for `session/load`.
    pub session: Option<String>,
    /// The split showed the chat (else the terminal).
    pub shown: bool,
}

/// A repository tab's terminals and agents when it closed.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct RepoSession {
    pub terminals: Vec<SavedTerminal>,
    /// The terminal tab that was in front.
    pub active: usize,
    pub terminal_visible: bool,
    pub agent_split: bool,
    pub chat: Option<SavedChat>,
    /// Seconds since the Unix epoch (oldest are dropped past [`MAX_SAVED`]).
    pub saved_at: u64,
}

impl RepoSession {
    /// Nothing to resume.
    pub fn is_empty(&self) -> bool {
        self.terminals.is_empty() && self.chat.is_none()
    }

    /// What it holds, for the resume bar: `Claude Code, Codex and 2
    /// terminals` / `the agent chat (Claude Code)`.
    pub fn summary(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        // Agents by name, each once with a count when it ran in several tabs.
        let mut agents: Vec<(String, usize)> = Vec::new();
        for t in self.terminals.iter().filter(|t| t.is_agent()) {
            let label = t.agent_label();
            match agents.iter_mut().find(|(n, _)| *n == label) {
                Some((_, n)) => *n += 1,
                None => agents.push((label, 1)),
            }
        }
        for (name, n) in agents {
            parts.push(if n == 1 {
                name
            } else {
                format!("{n}× {name}")
            });
        }
        let shells = self.terminals.iter().filter(|t| !t.is_agent()).count();
        match shells {
            0 => {}
            1 => parts.push("1 terminal".into()),
            n => parts.push(format!("{n} terminals")),
        }
        if let Some(chat) = &self.chat {
            parts.push(if chat.agent.is_empty() {
                "the agent chat".into()
            } else {
                format!("the agent chat ({})", chat.agent)
            });
        }
        join_and(&parts)
    }
}

/// `a`, `a and b`, `a, b and c`.
pub fn join_and(parts: &[String]) -> String {
    match parts {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

/// Seconds since the Unix epoch.
pub fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Records `session` for `repo` (or forgets it when empty) and keeps the
/// newest [`MAX_SAVED`].
pub fn record(map: &mut BTreeMap<PathBuf, RepoSession>, repo: &Path, session: RepoSession) {
    if session.is_empty() {
        map.remove(repo);
        return;
    }
    map.insert(repo.to_path_buf(), session);
    while map.len() > MAX_SAVED {
        let Some(oldest) = map
            .iter()
            .min_by_key(|(_, s)| s.saved_at)
            .map(|(p, _)| p.clone())
        else {
            break;
        };
        map.remove(&oldest);
    }
}

/// Where a saved terminal starts again: its folder, or the repository's
/// when that folder is gone (a removed worktree).
pub fn start_dir(saved: &Path, repo: &Path) -> PathBuf {
    if saved.is_dir() {
        saved.to_path_buf()
    } else {
        repo.to_path_buf()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn term(name: &str, launcher: Option<&str>) -> SavedTerminal {
        SavedTerminal {
            name: name.into(),
            cwd: "/r".into(),
            launcher: launcher.map(str::to_string),
            agent_session: None,
            foreground: None,
        }
    }

    #[test]
    fn summaries() {
        let mut s = RepoSession::default();
        assert!(s.is_empty());
        assert_eq!(s.summary(), "");
        s.terminals = vec![
            term("Claude Code", Some("claude")),
            term("Shell", None),
            term("Claude Code", Some("claude")),
            term("Codex", Some("codex")),
            term("Shell", None),
        ];
        assert_eq!(s.summary(), "2× Claude Code, Codex and 2 terminals");
        s.terminals.truncate(2);
        assert_eq!(s.summary(), "Claude Code and 1 terminal");
        // An agent typed into a shell counts as that agent.
        s.terminals[1].foreground = Some("codex".into());
        assert_eq!(s.summary(), "Claude Code and Codex");
        s.terminals[1].foreground = None;
        s.chat = Some(SavedChat {
            agent: "Codex".into(),
            ..Default::default()
        });
        assert_eq!(
            s.summary(),
            "Claude Code, 1 terminal and the agent chat (Codex)"
        );
        assert!(!s.is_empty());
    }

    #[test]
    fn record_keeps_the_newest() {
        let mut map = BTreeMap::new();
        for i in 0..(MAX_SAVED as u64 + 3) {
            let s = RepoSession {
                terminals: vec![term("Shell", None)],
                saved_at: 100 + i,
                ..Default::default()
            };
            record(&mut map, Path::new(&format!("/repo{i}")), s);
        }
        assert_eq!(map.len(), MAX_SAVED);
        assert!(!map.contains_key(Path::new("/repo0")));
        assert!(map.contains_key(Path::new(&format!("/repo{}", MAX_SAVED + 2))));
        // An empty session forgets the repository.
        record(&mut map, Path::new("/repo5"), RepoSession::default());
        assert!(!map.contains_key(Path::new("/repo5")));
    }

    #[test]
    fn round_trips_through_json() {
        let s = RepoSession {
            terminals: vec![SavedTerminal {
                agent_session: Some("abc".into()),
                ..term("Claude Code", Some("claude"))
            }],
            active: 0,
            terminal_visible: true,
            agent_split: true,
            chat: Some(SavedChat {
                agent: "Claude Code".into(),
                command: "npx x".into(),
                workdir: "/r".into(),
                session: Some("s".into()),
                shown: true,
            }),
            saved_at: 5,
        };
        let mut map = BTreeMap::new();
        map.insert(PathBuf::from("/r"), s.clone());
        let text = serde_json::to_string(&map).unwrap();
        let back: BTreeMap<PathBuf, RepoSession> = serde_json::from_str(&text).unwrap();
        assert_eq!(back[Path::new("/r")], s);
    }

    #[test]
    fn missing_folders_fall_back_to_the_repository() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(start_dir(dir.path(), Path::new("/r")), dir.path());
        assert_eq!(
            start_dir(&dir.path().join("gone"), Path::new("/r")),
            PathBuf::from("/r")
        );
    }
}
