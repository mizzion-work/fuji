//! GUI-only logic of the worktree board: CI summary, diff line text and
//! ages. The rest is in `git_core::board_view`.

use forge::{Check, ChecksState};
use git_core::board_store;
use git_core::diff::FileDiff;

// Rows, views, search and grouping live in git-core so fuji-tui shares them.
pub use git_core::board_view::*;

use crate::diff_view::lines::{LineRef, LineSide};

/// CI of a branch head.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Ci {
    /// No forge connection, or not asked yet.
    #[default]
    Unknown,
    Loading,
    /// The head isn't on the remote (no upstream, or the forge doesn't
    /// know the commit).
    NotPushed,
    /// Pushed, no checks ran.
    None,
    Pending,
    Passing,
    Failing,
    Neutral,
}

impl Ci {
    /// Glyph shown before the word: never colour alone.
    pub fn glyph(self) -> &'static str {
        match self {
            Ci::Passing => "✓",
            Ci::Failing => "✕",
            Ci::Pending => "●",
            Ci::Neutral | Ci::None => "–",
            Ci::NotPushed => "↑",
            Ci::Unknown | Ci::Loading => "",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Ci::Unknown => "",
            Ci::Loading => "Checking CI…",
            Ci::NotPushed => "Not pushed",
            Ci::None => "No checks",
            Ci::Pending => "CI running",
            Ci::Passing => "CI passed",
            Ci::Failing => "CI failed",
            Ci::Neutral => "CI skipped",
        }
    }

    /// Worth asking the forge again on the next poll.
    pub fn stale(self) -> bool {
        matches!(self, Ci::Pending | Ci::Unknown)
    }
}

pub fn ci_from_checks(checks: &[Check]) -> Ci {
    match forge::summarize_checks(checks.iter().map(|c| &c.state)) {
        None => Ci::None,
        Some(ChecksState::Success) => Ci::Passing,
        Some(ChecksState::Failure) => Ci::Failing,
        Some(ChecksState::Pending) => Ci::Pending,
        Some(ChecksState::Neutral) => Ci::Neutral,
    }
}

/// The text of the diff line `r` points at.
pub fn line_text(files: &[FileDiff], r: &LineRef) -> Option<String> {
    for f in files {
        let path = match r.side {
            LineSide::Old => &f.old_path,
            LineSide::New => &f.new_path,
        };
        if path != &r.path {
            continue;
        }
        for h in &f.hunks {
            for l in &h.lines {
                let n = match r.side {
                    LineSide::Old => l.old_no,
                    LineSide::New => l.new_no,
                };
                if n == Some(r.line) {
                    return Some(l.text.trim_end_matches('\r').to_string());
                }
            }
        }
    }
    None
}

pub fn to_store_side(s: LineSide) -> board_store::Side {
    match s {
        LineSide::Old => board_store::Side::Old,
        LineSide::New => board_store::Side::New,
    }
}

pub fn from_store_side(s: board_store::Side) -> LineSide {
    match s {
        board_store::Side::Old => LineSide::Old,
        board_store::Side::New => LineSide::New,
    }
}

/// "5m", "3h", "2d" since `then` (unix seconds).
pub fn age(then: i64, now: i64) -> String {
    if then <= 0 {
        return String::new();
    }
    let t = chrono::DateTime::from_timestamp(then, 0).unwrap_or_default();
    let n = chrono::DateTime::from_timestamp(now, 0).unwrap_or_default();
    crate::pr::logic::age_text(t, n)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ci_summary() {
        let c = |s| Check {
            name: "x".into(),
            state: s,
            url: None,
            description: None,
        };
        assert_eq!(ci_from_checks(&[]), Ci::None);
        assert_eq!(
            ci_from_checks(&[c(ChecksState::Success), c(ChecksState::Pending)]),
            Ci::Pending
        );
        assert_eq!(
            ci_from_checks(&[c(ChecksState::Success), c(ChecksState::Failure)]),
            Ci::Failing
        );
    }
}
