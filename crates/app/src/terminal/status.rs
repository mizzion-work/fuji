//! Tab status (running / idle / bell / exited) and its label.
//!
//! Colour-blind safe: every status has its own glyph and word, so the colour
//! is only a hint. Running is blue, bell gold, a failed exit orange, the rest
//! muted (never red vs green).

use std::time::{Duration, Instant};

/// Output within this window counts as "running".
pub const RUNNING_WINDOW: Duration = Duration::from_secs(2);

/// How a child process ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExitInfo {
    pub code: u32,
    /// Signal name when it was killed by one.
    pub signal: Option<String>,
}

impl ExitInfo {
    pub fn success(&self) -> bool {
        self.code == 0 && self.signal.is_none()
    }
}

/// What the tab's agent last said about itself (see `agent_events`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AgentState {
    /// Nothing said, or working again.
    #[default]
    Quiet,
    /// Waiting for an answer or a permission.
    NeedsYou,
    /// Finished its turn and nobody has looked yet.
    Done,
}

/// What a tab shows next to its name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TabStatus {
    /// Printed something in the last [`RUNNING_WINDOW`].
    Running,
    /// Quiet.
    Idle,
    /// Rang the bell since the tab was last looked at.
    Bell,
    /// Its agent waits for you.
    NeedsYou,
    /// Its agent finished and the tab was not looked at since.
    Done,
    /// The process ended.
    Exited(ExitInfo),
}

impl TabStatus {
    /// Exited wins over needs-you, needs-you over bell, bell over done,
    /// done over running, running over idle.
    pub fn compute(
        now: Instant,
        last_output: Option<Instant>,
        bell: bool,
        exit: Option<&ExitInfo>,
        agent: AgentState,
    ) -> Self {
        if let Some(exit) = exit {
            return TabStatus::Exited(exit.clone());
        }
        if agent == AgentState::NeedsYou {
            return TabStatus::NeedsYou;
        }
        if bell {
            return TabStatus::Bell;
        }
        if agent == AgentState::Done {
            return TabStatus::Done;
        }
        match last_output {
            Some(t) if now.saturating_duration_since(t) < RUNNING_WINDOW => TabStatus::Running,
            _ => TabStatus::Idle,
        }
    }

    pub fn glyph(&self) -> &'static str {
        match self {
            TabStatus::Running => "▶",
            TabStatus::Idle => "◦",
            TabStatus::Bell => "♪",
            TabStatus::NeedsYou => "?",
            TabStatus::Done => "✓",
            TabStatus::Exited(_) => "■",
        }
    }

    /// The word shown with the glyph ("exited 1", "exited SIGHUP").
    pub fn word(&self) -> String {
        match self {
            TabStatus::Running => "running".into(),
            TabStatus::Idle => "idle".into(),
            TabStatus::Bell => "bell".into(),
            TabStatus::NeedsYou => "needs you".into(),
            TabStatus::Done => "done".into(),
            TabStatus::Exited(e) => match &e.signal {
                Some(sig) => format!("exited {sig}"),
                None => format!("exited {}", e.code),
            },
        }
    }

    /// Glyph and word together.
    pub fn label(&self) -> String {
        format!("{} {}", self.glyph(), self.word())
    }
}

/// "just now", "12s", "4m", "2h" since the last output.
pub fn ago(now: Instant, then: Option<Instant>) -> String {
    let Some(then) = then else {
        return "no output".into();
    };
    let s = now.saturating_duration_since(then).as_secs();
    match s {
        0..=1 => "just now".into(),
        2..=59 => format!("{s}s ago"),
        60..=3599 => format!("{}m ago", s / 60),
        _ => format!("{}h ago", s / 3600),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_priorities_and_running_window() {
        let t0 = Instant::now();
        let later = t0 + Duration::from_millis(500);
        let much_later = t0 + Duration::from_secs(5);
        assert_eq!(
            TabStatus::compute(t0, None, false, None, AgentState::Quiet),
            TabStatus::Idle
        );
        assert_eq!(
            TabStatus::compute(later, Some(t0), false, None, AgentState::Quiet),
            TabStatus::Running
        );
        assert_eq!(
            TabStatus::compute(much_later, Some(t0), false, None, AgentState::Quiet),
            TabStatus::Idle
        );
        assert_eq!(
            TabStatus::compute(later, Some(t0), true, None, AgentState::Quiet),
            TabStatus::Bell
        );
        assert_eq!(
            TabStatus::compute(later, Some(t0), true, None, AgentState::NeedsYou),
            TabStatus::NeedsYou
        );
        assert_eq!(
            TabStatus::compute(later, Some(t0), true, None, AgentState::Done),
            TabStatus::Bell
        );
        assert_eq!(
            TabStatus::compute(later, Some(t0), false, None, AgentState::Done),
            TabStatus::Done
        );
        let exit = ExitInfo {
            code: 2,
            signal: None,
        };
        let s = TabStatus::compute(later, Some(t0), true, Some(&exit), AgentState::NeedsYou);
        assert_eq!(s, TabStatus::Exited(exit.clone()));
        assert_eq!(s.label(), "■ exited 2");
        assert!(!exit.success());
    }

    #[test]
    fn every_status_has_glyph_and_word() {
        let all = [
            TabStatus::Running,
            TabStatus::Idle,
            TabStatus::Bell,
            TabStatus::NeedsYou,
            TabStatus::Done,
            TabStatus::Exited(ExitInfo {
                code: 0,
                signal: Some("SIGHUP".into()),
            }),
        ];
        let glyphs: Vec<_> = all.iter().map(|s| s.glyph()).collect();
        for (i, s) in all.iter().enumerate() {
            assert!(!s.word().is_empty());
            assert!(!glyphs[..i].contains(&s.glyph()), "glyphs must differ");
        }
        assert_eq!(all[5].word(), "exited SIGHUP");
    }

    #[test]
    fn ago_formats() {
        let t0 = Instant::now();
        assert_eq!(ago(t0, None), "no output");
        assert_eq!(ago(t0 + Duration::from_secs(1), Some(t0)), "just now");
        assert_eq!(ago(t0 + Duration::from_secs(12), Some(t0)), "12s ago");
        assert_eq!(ago(t0 + Duration::from_secs(250), Some(t0)), "4m ago");
        assert_eq!(ago(t0 + Duration::from_secs(7300), Some(t0)), "2h ago");
    }
}
