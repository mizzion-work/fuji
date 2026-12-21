//! An agent needs the user or finished its turn: in a terminal tab
//! (`terminal::agent_events`) or in the agent chat (ACP permission requests
//! and turn ends).
//!
//! The terminal panel and the chat report what the user isn't looking at;
//! `RepoView` passes it on as `RepoEvent::AgentAlert`, and the workspace
//! notifies (toast, system notification, paired phones) with a click that
//! shows that agent. The tab, the repository tab and the board card show
//! the same state until the user looks.

use std::path::{Path, PathBuf};

use crate::state::GeneralPrefs;

/// What happened.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum AlertKind {
    /// It finished its turn.
    Finished,
    /// It asks a question or for a permission (outranks `Finished`).
    NeedsYou,
}

impl AlertKind {
    /// A glyph and a word: never colour alone.
    pub fn glyph(self) -> &'static str {
        match self {
            Self::NeedsYou => "?",
            Self::Finished => "✓",
        }
    }

    pub fn word(self) -> &'static str {
        match self {
            Self::NeedsYou => "needs you",
            Self::Finished => "done",
        }
    }

    /// Whether Settings ▸ Terminal ▸ Notifications wants this one.
    pub fn wanted(self, general: &GeneralPrefs) -> bool {
        match self {
            Self::NeedsYou => general.notify_agent_needs_you,
            Self::Finished => general.notify_agent_finished,
        }
    }
}

/// Which agent of a repository tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AgentTarget {
    /// The terminal tab with this id.
    Terminal(u64),
    /// The agent chat pane.
    Chat,
}

/// One thing to tell the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentAlert {
    pub kind: AlertKind,
    pub target: AgentTarget,
    /// The agent's name ("Claude Code").
    pub agent: String,
    /// The worktree it works in.
    pub worktree: PathBuf,
    /// Where, for people: the worktree's branch or folder.
    pub place: String,
    /// What it said, when it said something.
    pub text: Option<String>,
}

/// An agent's state as the tabs and board cards show it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentAttention {
    pub kind: AlertKind,
    pub target: AgentTarget,
    pub worktree: PathBuf,
}

/// The state a repository tab shows: "needs you" over "done".
pub fn strongest(all: &[AgentAttention]) -> Option<AlertKind> {
    all.iter().map(|a| a.kind).max()
}

/// The attention for a board card on `worktree`: the strongest of the
/// agents working in it (or below it), leaving out those in another of
/// `worktrees` nested inside it.
pub fn for_worktree<'a>(
    all: &'a [AgentAttention],
    worktree: &Path,
    worktrees: &[&Path],
) -> Option<&'a AgentAttention> {
    let home = |a: &AgentAttention| {
        worktrees
            .iter()
            .copied()
            .filter(|w| a.worktree.starts_with(w))
            .max_by_key(|w| w.components().count())
    };
    all.iter()
        .filter(|a| a.worktree.starts_with(worktree))
        .filter(|a| home(a).is_none_or(|w| w == worktree))
        .max_by_key(|a| a.kind)
}

/// Longest text a notification carries.
const MAX_TEXT: usize = 200;

impl AgentAlert {
    pub fn title(&self) -> String {
        match self.kind {
            AlertKind::NeedsYou => format!("{} needs you", self.agent),
            AlertKind::Finished => format!("{} finished", self.agent),
        }
    }

    /// `repo · place` (`repo` is the repository's folder name).
    pub fn location(&self, repo: &str) -> String {
        if self.place.is_empty() || self.place == repo {
            repo.to_string()
        } else {
            format!("{repo} · {}", self.place)
        }
    }

    /// `repo · place: what it said`.
    pub fn body(&self, repo: &str) -> String {
        let place = self.location(repo);
        match self.short_text() {
            Some(t) => format!("{place}: {t}"),
            None => place,
        }
    }

    /// What it said, on one line and not too long.
    pub fn short_text(&self) -> Option<String> {
        let t = self
            .text
            .as_deref()?
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        if t.is_empty() {
            return None;
        }
        Some(if t.chars().count() > MAX_TEXT {
            let cut: String = t.chars().take(MAX_TEXT - 1).collect();
            format!("{cut}…")
        } else {
            t
        })
    }

    /// A later notification about the same agent replaces this one.
    pub fn key(&self, repo: &Path) -> String {
        let who = match self.target {
            AgentTarget::Terminal(id) => format!("terminal-{id}"),
            AgentTarget::Chat => "chat".to_string(),
        };
        format!("agent:{}:{who}", repo.display())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn alert(kind: AlertKind, text: Option<&str>) -> AgentAlert {
        AgentAlert {
            kind,
            target: AgentTarget::Terminal(3),
            agent: "Claude Code".into(),
            worktree: "/r/wt".into(),
            place: "agent/fix".into(),
            text: text.map(str::to_string),
        }
    }

    #[test]
    fn words() {
        let a = alert(
            AlertKind::NeedsYou,
            Some("  Allow   Bash\n(rm -rf target)? "),
        );
        assert_eq!(a.title(), "Claude Code needs you");
        assert_eq!(
            a.body("fuji"),
            "fuji · agent/fix: Allow Bash (rm -rf target)?"
        );
        let b = alert(AlertKind::Finished, None);
        assert_eq!(b.title(), "Claude Code finished");
        assert_eq!(b.body("fuji"), "fuji · agent/fix");
        let mut c = alert(AlertKind::Finished, Some(""));
        c.place = "fuji".into();
        assert_eq!(c.body("fuji"), "fuji");
        let long = alert(AlertKind::NeedsYou, Some(&"x".repeat(500)));
        assert_eq!(long.short_text().unwrap().chars().count(), MAX_TEXT);
    }

    #[test]
    fn keys_per_agent() {
        let a = alert(AlertKind::NeedsYou, None);
        let mut b = alert(AlertKind::Finished, None);
        assert_eq!(a.key(Path::new("/r")), b.key(Path::new("/r")));
        b.target = AgentTarget::Chat;
        assert_ne!(a.key(Path::new("/r")), b.key(Path::new("/r")));
    }

    #[test]
    fn strongest_and_cards() {
        let at = |kind, wt: &str, id| AgentAttention {
            kind,
            target: AgentTarget::Terminal(id),
            worktree: wt.into(),
        };
        let all = vec![
            at(AlertKind::Finished, "/r/a", 1),
            at(AlertKind::NeedsYou, "/r/b/sub", 2),
            at(AlertKind::Finished, "/r/b", 3),
        ];
        assert_eq!(strongest(&all), Some(AlertKind::NeedsYou));
        assert_eq!(strongest(&[]), None);
        let wts = [Path::new("/r"), Path::new("/r/a"), Path::new("/r/b")];
        let b = for_worktree(&all, Path::new("/r/b"), &wts).unwrap();
        assert_eq!(b.target, AgentTarget::Terminal(2));
        let a = for_worktree(&all, Path::new("/r/a"), &wts).unwrap();
        assert_eq!(a.kind, AlertKind::Finished);
        assert!(for_worktree(&all, Path::new("/r/c"), &wts).is_none());
        // The main worktree doesn't take the agents of worktrees inside it.
        assert!(for_worktree(&all, Path::new("/r"), &wts).is_none());
    }
}
