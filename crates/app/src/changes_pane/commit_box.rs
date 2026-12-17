//! Commit box logic (plain data, tested): the draft message and its options,
//! the summary counter, the Commit button's state and label, amend and
//! merge prefill, and the per-repository draft store.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// Summary length after which the counter turns amber.
pub const SUMMARY_SOFT_LIMIT: usize = 50;
/// Summary length after which the counter warns (git log / GitHub truncate).
pub const SUMMARY_HARD_LIMIT: usize = 72;

/// What the user typed and ticked.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CommitDraft {
    pub summary: String,
    pub description: String,
    pub amend: bool,
    pub signoff: bool,
    pub no_verify: bool,
}

impl CommitDraft {
    pub fn message_is_empty(&self) -> bool {
        self.summary.trim().is_empty() && self.description.trim().is_empty()
    }

    /// The full message as git would store it (for comparisons).
    pub fn message(&self) -> String {
        join_message(&self.summary, &self.description)
    }

    fn set_message(&mut self, message: &str) {
        let (s, d) = split_message(message);
        self.summary = s;
        self.description = d;
    }
}

/// Splits a message into its first line and the body (leading blank lines
/// of the body removed, trailing whitespace trimmed).
pub fn split_message(message: &str) -> (String, String) {
    let message = message.trim_start_matches(['\n', '\r']);
    let (first, rest) = match message.split_once('\n') {
        Some((f, r)) => (f, r),
        None => (message, ""),
    };
    let body = rest.trim_start_matches(['\n', '\r']).trim_end();
    (
        first.trim_end_matches('\r').trim().to_string(),
        body.to_string(),
    )
}

/// Summary and body joined like `commit::commit` does (blank line between).
pub fn join_message(summary: &str, description: &str) -> String {
    let s = summary.trim();
    let d = description.trim();
    if d.is_empty() {
        s.to_string()
    } else {
        format!("{s}\n\n{d}")
    }
}

/// How the summary counter is shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CounterLevel {
    /// Up to 50 characters.
    Normal,
    /// 51–72: amber.
    Long,
    /// Over 72: warning.
    TooLong,
}

/// Characters left before the summary passes 72 (negative once over), and
/// the level. The counter counts down from 72 like Adar's.
pub fn summary_remaining(summary: &str) -> (i64, CounterLevel) {
    let n = summary.trim().chars().count();
    let level = if n > SUMMARY_HARD_LIMIT {
        CounterLevel::TooLong
    } else if n > SUMMARY_SOFT_LIMIT {
        CounterLevel::Long
    } else {
        CounterLevel::Normal
    };
    (SUMMARY_HARD_LIMIT as i64 - n as i64, level)
}

/// The hint shown next to the counter (never colour alone).
pub fn counter_hint(level: CounterLevel) -> Option<&'static str> {
    match level {
        CounterLevel::Normal => None,
        CounterLevel::Long => Some("over 50"),
        CounterLevel::TooLong => Some("⚠ over 72: will be cut off"),
    }
}

/// What concludes with this commit, if anything.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Concluding {
    Merge,
    CherryPick,
    Revert,
    /// A rebase stopped for editing / conflicts: committing is allowed.
    Rebase,
}

/// The repository facts the button depends on.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CommitContext {
    pub staged: usize,
    /// Unstaged and untracked files ("Stage all & commit" takes them).
    pub unstaged: usize,
    pub conflicts: usize,
    /// Checked-out branch; `None` when detached.
    pub branch: Option<String>,
    /// Short id of HEAD; `None` when unborn.
    pub head_short: Option<String>,
    pub concluding: Option<Concluding>,
    /// A git operation of this tab is running.
    pub busy: bool,
}

/// The Commit button: enabled, label and why it is disabled.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ButtonState {
    pub enabled: bool,
    pub label: String,
    /// Shown under the button when disabled.
    pub reason: Option<String>,
    /// "Commit and Push" is possible (enabled and on a branch).
    pub can_push: bool,
    /// Nothing is staged: the button stages every change, then commits.
    pub stage_all: bool,
}

fn files(n: usize) -> String {
    if n == 1 {
        "1 file".to_string()
    } else {
        format!("{n} files")
    }
}

pub fn button_state(draft: &CommitDraft, ctx: &CommitContext) -> ButtonState {
    let target = match &ctx.branch {
        Some(b) => format!("to {b}"),
        None => "(detached HEAD)".to_string(),
    };
    let stage_all = !draft.amend
        && ctx.staged == 0
        && ctx.conflicts == 0
        && ctx.unstaged > 0
        && ctx.concluding != Some(Concluding::Merge);
    let label = if stage_all {
        format!("Stage all & commit ({})", files(ctx.unstaged))
    } else if draft.amend {
        let sha = ctx.head_short.as_deref().unwrap_or("HEAD");
        if ctx.staged > 0 {
            format!("Amend {sha} with {}", files(ctx.staged))
        } else {
            format!("Amend {sha}")
        }
    } else if ctx.staged == 0 && ctx.concluding == Some(Concluding::Merge) {
        format!("Commit merge {target}")
    } else {
        format!("Commit {} {target}", files(ctx.staged))
    };
    let reason = if ctx.busy {
        Some("Waiting for the running git operation…".to_string())
    } else if ctx.conflicts > 0 {
        Some(format!(
            "Resolve {} first",
            if ctx.conflicts == 1 {
                "1 conflicted file".to_string()
            } else {
                format!("{} conflicted files", ctx.conflicts)
            }
        ))
    } else if draft.amend && ctx.head_short.is_none() {
        Some("There is no commit to amend yet".to_string())
    } else if !draft.amend
        && !stage_all
        && ctx.staged == 0
        && ctx.concluding != Some(Concluding::Merge)
    {
        Some("Stage changes to commit".to_string())
    } else if draft.summary.trim().is_empty() && stage_all {
        Some("Enter a commit summary, or stage files".to_string())
    } else if draft.summary.trim().is_empty() {
        Some("Enter a summary".to_string())
    } else {
        None
    };
    let enabled = reason.is_none();
    ButtonState {
        enabled,
        label,
        reason,
        can_push: enabled && ctx.branch.is_some(),
        stage_all,
    }
}

/// The draft of one repository plus what was filled in automatically, so
/// automatic fills never clobber what the user typed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DraftState {
    pub draft: CommitDraft,
    /// The message before Amend was ticked (restored on untick).
    pre_amend: Option<String>,
    /// The HEAD message Amend filled in.
    amend_fill: Option<String>,
    /// The merge / cherry-pick message we filled in.
    prefill: Option<String>,
}

impl DraftState {
    /// Ticks or unticks Amend. Ticking fills in HEAD's message (keeping the
    /// current text to restore); unticking restores it unless the amended
    /// message was edited.
    pub fn set_amend(&mut self, on: bool, head_message: Option<&str>) {
        if on == self.draft.amend {
            return;
        }
        self.draft.amend = on;
        if on {
            self.pre_amend = Some(self.draft.message());
            if let Some(m) = head_message {
                self.draft.set_message(m);
                self.amend_fill = Some(self.draft.message());
            }
        } else {
            let untouched = self
                .amend_fill
                .as_deref()
                .is_some_and(|m| m == self.draft.message());
            if untouched && let Some(prev) = self.pre_amend.take() {
                self.draft.set_message(&prev);
            }
            self.pre_amend = None;
            self.amend_fill = None;
        }
    }

    /// Applies the message git prepared for the operation in progress
    /// (`commit::prefill_message`), after every reload. Fills an empty (or
    /// still auto-filled) box; clears our fill when the operation ended and
    /// the user did not edit it.
    pub fn apply_prefill(&mut self, prefill: Option<&str>) {
        let current = self.draft.message();
        let ours = self.prefill.as_deref().is_some_and(|p| p == current);
        match prefill {
            Some(p) => {
                let (s, d) = split_message(p);
                let p = join_message(&s, &d);
                if self.prefill.as_deref() == Some(p.as_str()) {
                    return;
                }
                if (self.draft.message_is_empty() || ours) && !self.draft.amend {
                    self.draft.summary = s;
                    self.draft.description = d;
                }
                self.prefill = Some(p);
            }
            None => {
                if self.prefill.take().is_some() && ours {
                    self.draft.summary.clear();
                    self.draft.description.clear();
                }
            }
        }
    }

    /// After a successful commit: empty message, Amend off; Sign-off and
    /// Skip hooks stay as they were.
    pub fn clear_after_commit(&mut self) {
        self.draft.summary.clear();
        self.draft.description.clear();
        self.draft.amend = false;
        self.pre_amend = None;
        self.amend_fill = None;
        self.prefill = None;
    }
}

/// Drafts of every repository opened in this session, keyed by worktree
/// path, so a draft survives reloads, tab switches and closing / reopening
/// the tab. (A `gpui::Global` wrapper lives in the pane module.)
#[derive(Debug, Default)]
pub struct DraftStore {
    drafts: HashMap<PathBuf, DraftState>,
}

impl DraftStore {
    pub fn get(&self, repo: &Path) -> DraftState {
        self.drafts.get(repo).cloned().unwrap_or_default()
    }

    pub fn put(&mut self, repo: &Path, state: DraftState) {
        if state == DraftState::default() {
            self.drafts.remove(repo);
        } else {
            self.drafts.insert(repo.to_path_buf(), state);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draft(summary: &str, description: &str) -> CommitDraft {
        CommitDraft {
            summary: summary.into(),
            description: description.into(),
            ..Default::default()
        }
    }

    fn ctx(staged: usize) -> CommitContext {
        CommitContext {
            staged,
            branch: Some("main".into()),
            head_short: Some("abc1234".into()),
            ..Default::default()
        }
    }

    #[test]
    fn counter_counts_down_from_72() {
        assert_eq!(summary_remaining(""), (72, CounterLevel::Normal));
        assert_eq!(summary_remaining(&"a".repeat(50)), (22, CounterLevel::Normal));
        assert_eq!(summary_remaining(&"a".repeat(51)).1, CounterLevel::Long);
        assert_eq!(summary_remaining(&"a".repeat(72)), (0, CounterLevel::Long));
        assert_eq!(summary_remaining(&"a".repeat(75)), (-3, CounterLevel::TooLong));
        // Characters, not bytes; surrounding spaces don't count.
        assert_eq!(summary_remaining("  แก้ไข  ").0, 67);
        assert!(counter_hint(CounterLevel::Normal).is_none());
        assert!(counter_hint(CounterLevel::TooLong).unwrap().contains("72"));
    }

    #[test]
    fn split_and_join_messages() {
        assert_eq!(
            split_message("Fix bug\n\n\nBody line\nmore\n\n"),
            ("Fix bug".into(), "Body line\nmore".into())
        );
        assert_eq!(split_message("One line"), ("One line".into(), "".into()));
        assert_eq!(split_message("\nLead\r\nx"), ("Lead".into(), "x".into()));
        assert_eq!(join_message(" s ", ""), "s");
        assert_eq!(join_message("s", "b\n"), "s\n\nb");
    }

    #[test]
    fn button_label_and_state() {
        let d = draft("Fix", "");
        let b = button_state(&d, &ctx(3));
        assert!(b.enabled && b.can_push);
        assert_eq!(b.label, "Commit 3 files to main");
        assert_eq!(button_state(&d, &ctx(1)).label, "Commit 1 file to main");

        let b = button_state(&d, &ctx(0));
        assert!(!b.enabled);
        assert_eq!(b.reason.as_deref(), Some("Stage changes to commit"));

        let b = button_state(&draft("  ", ""), &ctx(2));
        assert_eq!(b.reason.as_deref(), Some("Enter a summary"));

        let mut detached = ctx(2);
        detached.branch = None;
        let b = button_state(&d, &detached);
        assert_eq!(b.label, "Commit 2 files (detached HEAD)");
        assert!(b.enabled && !b.can_push);

        let mut c = ctx(2);
        c.conflicts = 1;
        assert_eq!(
            button_state(&d, &c).reason.as_deref(),
            Some("Resolve 1 conflicted file first")
        );
        c.conflicts = 0;
        c.busy = true;
        assert!(!button_state(&d, &c).enabled);
    }

    #[test]
    fn stage_all_and_commit_when_nothing_is_staged() {
        let mut c = ctx(0);
        c.unstaged = 3;
        let b = button_state(&draft("Fix", ""), &c);
        assert!(b.enabled && b.stage_all && b.can_push);
        assert_eq!(b.label, "Stage all & commit (3 files)");
        c.unstaged = 1;
        assert_eq!(
            button_state(&draft("Fix", ""), &c).label,
            "Stage all & commit (1 file)"
        );

        let b = button_state(&draft("", ""), &c);
        assert!(!b.enabled && b.stage_all);
        assert_eq!(
            b.reason.as_deref(),
            Some("Enter a commit summary, or stage files")
        );

        // Something staged: only the staged files are committed.
        let mut c = ctx(2);
        c.unstaged = 5;
        let b = button_state(&draft("Fix", ""), &c);
        assert!(!b.stage_all);
        assert_eq!(b.label, "Commit 2 files to main");

        // Conflicts, amend and a merge keep their own behaviour.
        let mut c = ctx(0);
        c.unstaged = 2;
        c.conflicts = 1;
        assert!(!button_state(&draft("Fix", ""), &c).stage_all);
        let mut c = ctx(0);
        c.unstaged = 2;
        let mut d = draft("Fix", "");
        d.amend = true;
        assert!(!button_state(&d, &c).stage_all);
        c.concluding = Some(Concluding::Merge);
        assert!(!button_state(&draft("Fix", ""), &c).stage_all);
    }

    #[test]
    fn amend_and_merge_allow_nothing_staged() {
        let mut d = draft("Fix", "");
        d.amend = true;
        let b = button_state(&d, &ctx(0));
        assert!(b.enabled);
        assert_eq!(b.label, "Amend abc1234");
        assert_eq!(
            button_state(&d, &ctx(2)).label,
            "Amend abc1234 with 2 files"
        );
        let mut unborn = ctx(0);
        unborn.head_short = None;
        assert!(!button_state(&d, &unborn).enabled);

        let mut merge = ctx(0);
        merge.concluding = Some(Concluding::Merge);
        let b = button_state(&draft("Merge x", ""), &merge);
        assert!(b.enabled);
        assert_eq!(b.label, "Commit merge to main");
        let mut pick = ctx(0);
        pick.concluding = Some(Concluding::CherryPick);
        assert!(!button_state(&draft("x", ""), &pick).enabled);
    }

    #[test]
    fn amend_fills_and_restores() {
        let mut st = DraftState::default();
        st.draft = draft("WIP typed", "notes");
        st.set_amend(true, Some("Old subject\n\nOld body"));
        assert_eq!(st.draft.summary, "Old subject");
        assert_eq!(st.draft.description, "Old body");
        st.set_amend(false, None);
        assert_eq!(st.draft.summary, "WIP typed");
        assert_eq!(st.draft.description, "notes");

        // Edited while amending: the edit is kept on untick.
        st.set_amend(true, Some("Old subject"));
        st.draft.summary = "Better subject".into();
        st.set_amend(false, None);
        assert_eq!(st.draft.summary, "Better subject");
        assert!(!st.draft.amend);
    }

    #[test]
    fn prefill_fills_empty_box_only_and_clears_when_done() {
        let mut st = DraftState::default();
        st.apply_prefill(Some("Merge branch 'x'\n\nConflicts:\n\ta.txt\n"));
        assert_eq!(st.draft.summary, "Merge branch 'x'");
        assert_eq!(st.draft.description, "Conflicts:\n\ta.txt");
        // Same prefill again: nothing changes, edits survive refreshes.
        st.draft.summary = "Merge x into main".into();
        st.apply_prefill(Some("Merge branch 'x'\n\nConflicts:\n\ta.txt"));
        assert_eq!(st.draft.summary, "Merge x into main");
        // Operation over: an edited message stays.
        st.apply_prefill(None);
        assert_eq!(st.draft.summary, "Merge x into main");

        // Untouched prefill is cleared when the operation ends (aborted).
        let mut st = DraftState::default();
        st.apply_prefill(Some("Revert \"y\""));
        st.apply_prefill(None);
        assert!(st.draft.message_is_empty());

        // A typed message is never replaced.
        let mut st = DraftState::default();
        st.draft.summary = "Mine".into();
        st.apply_prefill(Some("Theirs"));
        assert_eq!(st.draft.summary, "Mine");
    }

    #[test]
    fn clear_after_commit_keeps_options() {
        let mut st = DraftState::default();
        st.draft = draft("x", "y");
        st.draft.signoff = true;
        st.draft.no_verify = true;
        st.set_amend(true, Some("h"));
        st.clear_after_commit();
        assert!(st.draft.message_is_empty());
        assert!(!st.draft.amend);
        assert!(st.draft.signoff && st.draft.no_verify);
    }

    #[test]
    fn draft_store_is_per_repo() {
        let mut store = DraftStore::default();
        let a = Path::new("/r/a");
        let b = Path::new("/r/b");
        let mut st = DraftState::default();
        st.draft.summary = "for a".into();
        store.put(a, st.clone());
        assert_eq!(store.get(a), st);
        assert_eq!(store.get(b), DraftState::default());
        store.put(a, DraftState::default());
        assert!(store.drafts.is_empty());
    }
}
