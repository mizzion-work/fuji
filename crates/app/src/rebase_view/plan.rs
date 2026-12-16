//! The editable rebase plan: pure, window-free and unit-tested.
//!
//! Rows are kept in *execution* order (oldest first, as git's todo list).
//! The view may display them newest first; [`display_to_row`] and
//! [`visual_delta`] translate.

use std::collections::HashMap;

use git_core::Oid;
use git_core::rebase::{TodoAction, TodoItem};

/// One commit of the range, with what the editor shows about it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanCommit {
    pub oid: Oid,
    pub subject: String,
    /// Full raw message (trailing whitespace trimmed).
    pub message: String,
    pub author: String,
    /// Author time, unix seconds.
    pub time: i64,
    /// Contained in a remote-tracking branch.
    pub pushed: bool,
}

/// One line of the plan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanRow {
    pub commit: PlanCommit,
    pub action: TodoAction,
    /// New message for `Reword` (prefilled with the original message the
    /// first time the row is set to Reword; kept if the action changes back).
    pub reword: Option<String>,
}

/// How a row relates to its neighbours, for drawing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowRole {
    /// Applied on its own (pick / reword / edit), no squash attached.
    Single,
    /// Applied on its own, with squash/fixup rows melded into it.
    GroupHead,
    /// Squash/fixup melded into row `target`.
    Attached { target: usize },
    /// Squash/fixup with no commit before it: invalid.
    Orphan,
    /// Dropped.
    Dropped,
}

/// A commit with squash/fixup rows melded into it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SquashGroup {
    pub head: usize,
    /// Attached rows in execution order.
    pub members: Vec<usize>,
}

impl SquashGroup {
    /// At least one member is a `Squash` (so there is a combined message).
    pub fn has_squash(&self, rows: &[PlanRow]) -> bool {
        self.members
            .iter()
            .any(|&m| rows[m].action == TodoAction::Squash)
    }
}

/// Something that prevents starting the rebase.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Problem {
    /// Squash/fixup without a commit before it.
    NoTarget { row: usize },
    /// Reword with an empty message.
    EmptyReword { row: usize },
    /// A custom combined message that is empty.
    EmptySquashMessage { head: usize },
}

impl Problem {
    pub fn text(&self, rows: &[PlanRow]) -> String {
        let sha = |i: usize| {
            rows.get(i)
                .map(|r| r.commit.oid.short().to_string())
                .unwrap_or_default()
        };
        match self {
            Problem::NoTarget { row } => format!(
                "{} cannot be squashed or fixed up: there is no commit before it",
                sha(*row)
            ),
            Problem::EmptyReword { row } => format!("The new message of {} is empty", sha(*row)),
            Problem::EmptySquashMessage { head } => {
                format!("The combined message for {} is empty", sha(*head))
            }
        }
    }
}

/// The plan being edited.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RebasePlan {
    rows: Vec<PlanRow>,
    original: Vec<Oid>,
    /// Custom combined messages, keyed by the group head's oid. Absent =
    /// git's default combination.
    squash_messages: HashMap<Oid, String>,
}

impl RebasePlan {
    /// A plan picking every commit, oldest first.
    pub fn new(commits: Vec<PlanCommit>) -> Self {
        let original = commits.iter().map(|c| c.oid.clone()).collect();
        let rows = commits
            .into_iter()
            .map(|commit| PlanRow {
                commit,
                action: TodoAction::Pick,
                reword: None,
            })
            .collect();
        Self {
            rows,
            original,
            squash_messages: HashMap::new(),
        }
    }

    pub fn rows(&self) -> &[PlanRow] {
        &self.rows
    }

    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    pub fn index_of(&self, oid: &Oid) -> Option<usize> {
        self.rows.iter().position(|r| &r.commit.oid == oid)
    }

    /// Back to "pick everything in the original order".
    pub fn reset(&mut self) {
        let mut rows = std::mem::take(&mut self.rows);
        rows.sort_by_key(|r| self.original.iter().position(|o| o == &r.commit.oid));
        for r in &mut rows {
            r.action = TodoAction::Pick;
            r.reword = None;
        }
        self.rows = rows;
        self.squash_messages.clear();
    }

    // ------------------------------------------------------------- edits

    /// Sets the action of `row`. Reword prefills its message once.
    pub fn set_action(&mut self, row: usize, action: TodoAction) {
        let Some(r) = self.rows.get_mut(row) else {
            return;
        };
        r.action = action;
        if action == TodoAction::Reword && r.reword.is_none() {
            r.reword = Some(r.commit.message.clone());
        }
    }

    pub fn set_reword_message(&mut self, row: usize, message: impl Into<String>) {
        if let Some(r) = self.rows.get_mut(row) {
            r.reword = Some(message.into());
        }
    }

    /// Moves `from` so that it ends up at index `to`. Returns the new index.
    pub fn move_row(&mut self, from: usize, to: usize) -> usize {
        if from >= self.rows.len() {
            return from;
        }
        let to = to.min(self.rows.len() - 1);
        let row = self.rows.remove(from);
        self.rows.insert(to, row);
        to
    }

    /// Moves `row` by `delta` steps in execution order (negative = earlier),
    /// clamped. Returns the new index.
    pub fn move_by(&mut self, row: usize, delta: isize) -> usize {
        if self.rows.is_empty() {
            return row;
        }
        let to = (row as isize + delta).clamp(0, self.rows.len() as isize - 1) as usize;
        self.move_row(row, to)
    }

    /// Custom combined message of the group headed by `head` (row index).
    pub fn squash_message(&self, head: usize) -> Option<&String> {
        self.rows
            .get(head)
            .and_then(|r| self.squash_messages.get(&r.commit.oid))
    }

    /// Sets (or with `None` clears, back to git's default) the combined
    /// message of the group headed by `head`.
    pub fn set_squash_message(&mut self, head: usize, message: Option<String>) {
        let Some(oid) = self.rows.get(head).map(|r| r.commit.oid.clone()) else {
            return;
        };
        match message {
            Some(m) => self.squash_messages.insert(oid, m),
            None => self.squash_messages.remove(&oid),
        };
    }

    // ------------------------------------------------------------- reading

    /// The role of every row.
    pub fn roles(&self) -> Vec<RowRole> {
        let mut roles = vec![RowRole::Single; self.rows.len()];
        let mut last: Option<usize> = None;
        for (i, r) in self.rows.iter().enumerate() {
            match r.action {
                TodoAction::Drop => roles[i] = RowRole::Dropped,
                TodoAction::Squash | TodoAction::Fixup => match last {
                    Some(t) => {
                        roles[i] = RowRole::Attached { target: t };
                        roles[t] = RowRole::GroupHead;
                    }
                    None => roles[i] = RowRole::Orphan,
                },
                _ => last = Some(i),
            }
        }
        roles
    }

    /// Squash groups (heads with at least one attached row).
    pub fn groups(&self) -> Vec<SquashGroup> {
        let mut groups: Vec<SquashGroup> = Vec::new();
        for (i, role) in self.roles().into_iter().enumerate() {
            if let RowRole::Attached { target } = role {
                match groups.last_mut() {
                    Some(g) if g.head == target => g.members.push(i),
                    _ => groups.push(SquashGroup {
                        head: target,
                        members: vec![i],
                    }),
                }
            }
        }
        groups
    }

    /// The group `row` belongs to (as head or member).
    pub fn group_of(&self, row: usize) -> Option<SquashGroup> {
        self.groups()
            .into_iter()
            .find(|g| g.head == row || g.members.contains(&row))
    }

    /// The message a row contributes: the reworded one when rewording.
    fn effective_message(&self, row: usize) -> &str {
        let r = &self.rows[row];
        match (r.action, &r.reword) {
            (TodoAction::Reword, Some(m)) => m,
            _ => &r.commit.message,
        }
    }

    /// What git would write as the combined message of `group` (comments
    /// stripped): the head's message, then each squash message; fixup
    /// messages are discarded.
    pub fn default_combined_message(&self, group: &SquashGroup) -> String {
        let mut parts = vec![self.effective_message(group.head).trim().to_string()];
        for &m in &group.members {
            if self.rows[m].action == TodoAction::Squash {
                parts.push(self.rows[m].commit.message.trim().to_string());
            }
        }
        parts.retain(|p| !p.is_empty());
        parts.join("\n\n")
    }

    /// Everything that prevents starting.
    pub fn problems(&self) -> Vec<Problem> {
        let mut out = Vec::new();
        for (i, role) in self.roles().into_iter().enumerate() {
            if role == RowRole::Orphan {
                out.push(Problem::NoTarget { row: i });
            }
            let r = &self.rows[i];
            if r.action == TodoAction::Reword && r.reword.as_deref().unwrap_or("").trim().is_empty()
            {
                out.push(Problem::EmptyReword { row: i });
            }
        }
        for g in self.groups() {
            if g.has_squash(&self.rows)
                && self
                    .squash_message(g.head)
                    .is_some_and(|m| m.trim().is_empty())
            {
                out.push(Problem::EmptySquashMessage { head: g.head });
            }
        }
        out
    }

    /// Same order, every row picked: running would change nothing.
    pub fn is_unchanged(&self) -> bool {
        self.rows
            .iter()
            .map(|r| &r.commit.oid)
            .eq(self.original.iter())
            && self.rows.iter().all(|r| {
                r.action == TodoAction::Pick
                    || (r.action == TodoAction::Reword
                        && r.reword.as_deref().map(str::trim) == Some(r.commit.message.trim()))
            })
    }

    pub fn can_start(&self) -> bool {
        !self.rows.is_empty() && !self.is_unchanged() && self.problems().is_empty()
    }

    /// The todo list and messages map for `git_core::rebase::run`.
    pub fn to_todo(&self) -> (Vec<TodoItem>, HashMap<Oid, String>) {
        let items = self
            .rows
            .iter()
            .map(|r| TodoItem {
                action: r.action,
                oid: r.commit.oid.clone(),
                subject: r.commit.subject.clone(),
            })
            .collect();
        let mut messages = HashMap::new();
        for r in &self.rows {
            if r.action == TodoAction::Reword
                && let Some(m) = &r.reword
            {
                messages.insert(r.commit.oid.clone(), m.trim().to_string());
            }
        }
        for g in self.groups() {
            let Some(custom) = self.squash_message(g.head) else {
                continue;
            };
            // The message is applied right after the last squash of the
            // group; later fixups keep it.
            if let Some(&last) = g
                .members
                .iter()
                .rev()
                .find(|&&m| self.rows[m].action == TodoAction::Squash)
            {
                messages.insert(
                    self.rows[last].commit.oid.clone(),
                    custom.trim().to_string(),
                );
            }
        }
        (items, messages)
    }

    /// "3 commits · 1 reworded · 2 squashed · 1 dropped · reordered".
    pub fn summary(&self) -> String {
        let n = self.rows.len();
        let mut parts = vec![format!("{n} commit{}", if n == 1 { "" } else { "s" })];
        let count = |a: TodoAction| self.rows.iter().filter(|r| r.action == a).count();
        for (a, word) in [
            (TodoAction::Reword, "reworded"),
            (TodoAction::Edit, "to edit"),
            (TodoAction::Squash, "squashed"),
            (TodoAction::Fixup, "fixed up"),
            (TodoAction::Drop, "dropped"),
        ] {
            let c = count(a);
            if c > 0 {
                parts.push(format!("{c} {word}"));
            }
        }
        if !self
            .rows
            .iter()
            .map(|r| &r.commit.oid)
            .eq(self.original.iter())
        {
            parts.push("reordered".into());
        }
        parts.join(" · ")
    }

    /// Number of commits that were pushed and would be rewritten. A commit
    /// is rewritten when it, or anything before it, changes.
    pub fn rewritten_pushed(&self) -> usize {
        let first_change = self.rows.iter().enumerate().position(|(i, r)| {
            self.original.get(i) != Some(&r.commit.oid) || r.action != TodoAction::Pick
        });
        let Some(first) = first_change else {
            return 0;
        };
        // Every original commit from the first changed position on is rewritten.
        self.original[first.min(self.original.len())..]
            .iter()
            .filter(|o| {
                self.rows
                    .iter()
                    .any(|r| &r.commit.oid == *o && r.commit.pushed)
            })
            .count()
    }
}

// ---------------------------------------------------------------------------
// Actions, keys and display order

/// Every action in selector order.
pub const ACTIONS: [TodoAction; 6] = [
    TodoAction::Pick,
    TodoAction::Reword,
    TodoAction::Edit,
    TodoAction::Squash,
    TodoAction::Fixup,
    TodoAction::Drop,
];

pub fn action_label(a: TodoAction) -> &'static str {
    match a {
        TodoAction::Pick => "Pick",
        TodoAction::Reword => "Reword",
        TodoAction::Edit => "Edit",
        TodoAction::Squash => "Squash",
        TodoAction::Fixup => "Fixup",
        TodoAction::Drop => "Drop",
    }
}

/// git's one-letter shortcut.
pub fn action_key(a: TodoAction) -> &'static str {
    match a {
        TodoAction::Pick => "p",
        TodoAction::Reword => "r",
        TodoAction::Edit => "e",
        TodoAction::Squash => "s",
        TodoAction::Fixup => "f",
        TodoAction::Drop => "d",
    }
}

pub fn action_from_key(key: &str) -> Option<TodoAction> {
    ACTIONS.into_iter().find(|a| action_key(*a) == key)
}

/// Row index shown at display position `ix`.
pub fn display_to_row(ix: usize, len: usize, newest_first: bool) -> usize {
    if newest_first {
        len.saturating_sub(1).saturating_sub(ix)
    } else {
        ix
    }
}

/// Display position of row `row` (the inverse of [`display_to_row`]).
pub fn row_to_display(row: usize, len: usize, newest_first: bool) -> usize {
    display_to_row(row, len, newest_first)
}

/// Turns a visual move (negative = up on screen) into an execution-order
/// move.
pub fn visual_delta(delta: isize, newest_first: bool) -> isize {
    if newest_first { -delta } else { delta }
}

#[cfg(test)]
pub(crate) fn test_commit(n: usize) -> PlanCommit {
    PlanCommit {
        oid: Oid(format!("{n:0>40}")),
        subject: format!("c{n}"),
        message: format!("c{n}\n\nbody {n}"),
        author: "A".into(),
        time: 0,
        pushed: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use TodoAction::*;

    fn plan(n: usize) -> RebasePlan {
        RebasePlan::new((1..=n).map(test_commit).collect())
    }

    fn subjects(p: &RebasePlan) -> Vec<&str> {
        p.rows().iter().map(|r| r.commit.subject.as_str()).collect()
    }

    #[test]
    fn reorder_by_move_and_drag() {
        let mut p = plan(4);
        assert_eq!(p.move_by(3, -1), 2);
        assert_eq!(subjects(&p), ["c1", "c2", "c4", "c3"]);
        assert_eq!(p.move_by(0, -5), 0, "clamped at the top");
        assert_eq!(p.move_by(3, 9), 3, "clamped at the bottom");
        assert_eq!(p.move_row(0, 3), 3);
        assert_eq!(subjects(&p), ["c2", "c4", "c3", "c1"]);
        assert_eq!(p.move_row(3, 0), 0);
        assert_eq!(subjects(&p), ["c1", "c2", "c4", "c3"]);
        assert!(!p.is_unchanged());
        assert!(p.summary().contains("reordered"));
        p.reset();
        assert_eq!(subjects(&p), ["c1", "c2", "c3", "c4"]);
        assert!(p.is_unchanged());
        assert!(!p.can_start());
    }

    #[test]
    fn action_changes_and_reword_prefill() {
        let mut p = plan(3);
        p.set_action(1, Reword);
        assert_eq!(p.rows()[1].reword.as_deref(), Some("c2\n\nbody 2"));
        // Unchanged reword message is still a no-op plan.
        assert!(p.is_unchanged());
        p.set_reword_message(1, "new title\n\nnew body");
        assert!(p.can_start());
        // Switching away and back keeps the edited message.
        p.set_action(1, Pick);
        p.set_action(1, Reword);
        assert_eq!(p.rows()[1].reword.as_deref(), Some("new title\n\nnew body"));
        p.set_action(2, Drop);
        assert_eq!(p.summary(), "3 commits · 1 reworded · 1 dropped");
        p.set_action(9, Drop); // out of range: ignored
    }

    #[test]
    fn validation_rules() {
        let mut p = plan(3);
        p.set_action(0, Squash);
        assert_eq!(p.problems(), [Problem::NoTarget { row: 0 }]);
        assert_eq!(p.roles()[0], RowRole::Orphan);
        assert!(!p.can_start());
        // A fixup after a dropped first commit has no target either.
        p.set_action(0, Drop);
        p.set_action(1, Fixup);
        assert_eq!(p.problems(), [Problem::NoTarget { row: 1 }]);
        p.set_action(0, Pick);
        assert!(p.problems().is_empty());
        // Empty reword.
        p.set_action(2, Reword);
        p.set_reword_message(2, "  \n ");
        assert_eq!(p.problems(), [Problem::EmptyReword { row: 2 }]);
        assert!(p.problems()[0].text(p.rows()).contains("is empty"));
        p.set_reword_message(2, "ok");
        // Empty custom squash message.
        p.set_action(1, Squash);
        p.set_squash_message(0, Some(" ".into()));
        assert_eq!(p.problems(), [Problem::EmptySquashMessage { head: 0 }]);
        p.set_squash_message(0, None);
        assert!(p.can_start());
    }

    #[test]
    fn squash_grouping_skips_drops() {
        let mut p = plan(5);
        // c1 pick, c2 drop, c3 squash, c4 fixup, c5 pick
        p.set_action(1, Drop);
        p.set_action(2, Squash);
        p.set_action(3, Fixup);
        let roles = p.roles();
        assert_eq!(
            roles,
            [
                RowRole::GroupHead,
                RowRole::Dropped,
                RowRole::Attached { target: 0 },
                RowRole::Attached { target: 0 },
                RowRole::Single
            ]
        );
        let groups = p.groups();
        assert_eq!(
            groups,
            [SquashGroup {
                head: 0,
                members: vec![2, 3]
            }]
        );
        assert_eq!(p.group_of(3), Some(groups[0].clone()));
        assert_eq!(p.group_of(4), None);
        // Two separate groups.
        p.set_action(1, Pick);
        p.set_action(2, Fixup);
        p.set_action(3, Pick);
        p.set_action(4, Squash);
        let g = p.groups();
        assert_eq!(g.len(), 2);
        assert_eq!((g[0].head, g[1].head), (1, 3));
        assert!(!g[0].has_squash(p.rows()));
        assert!(g[1].has_squash(p.rows()));
    }

    #[test]
    fn combined_message_prefill() {
        let mut p = plan(4);
        p.set_action(1, Squash);
        p.set_action(2, Fixup);
        p.set_action(3, Squash);
        let g = &p.groups()[0];
        assert_eq!(
            p.default_combined_message(g),
            "c1\n\nbody 1\n\nc2\n\nbody 2\n\nc4\n\nbody 4"
        );
        // A reworded head contributes its new message.
        p.set_action(0, Reword);
        p.set_reword_message(0, "Head");
        let g = &p.groups()[0];
        assert_eq!(
            p.default_combined_message(g),
            "Head\n\nc2\n\nbody 2\n\nc4\n\nbody 4"
        );
    }

    #[test]
    fn conversion_to_todo_items_and_messages() {
        let mut p = plan(5);
        p.move_row(4, 0); // c5 c1 c2 c3 c4
        p.set_action(0, Reword);
        p.set_reword_message(0, "  Five  \n");
        p.set_action(2, Squash); // c2 into c1
        p.set_action(3, Fixup); // c3 into c1
        p.set_action(4, Drop);
        let head = p.index_of(&test_commit(1).oid).unwrap();
        p.set_squash_message(head, Some("One and two".into()));
        let (items, messages) = p.to_todo();
        let got: Vec<(TodoAction, &str)> = items
            .iter()
            .map(|i| (i.action, i.subject.as_str()))
            .collect();
        assert_eq!(
            got,
            [
                (Reword, "c5"),
                (Pick, "c1"),
                (Squash, "c2"),
                (Fixup, "c3"),
                (Drop, "c4")
            ]
        );
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[&test_commit(5).oid], "Five");
        // Keyed on the last squash of the group, not on the fixup after it.
        assert_eq!(messages[&test_commit(2).oid], "One and two");
        // Without a custom message git's default is used: no entry.
        p.set_squash_message(head, None);
        assert_eq!(p.to_todo().1.len(), 1);
        // A group of fixups only never carries a combined message.
        p.set_action(2, Fixup);
        p.set_squash_message(head, Some("ignored".into()));
        assert_eq!(p.to_todo().1.len(), 1);
    }

    #[test]
    fn keys_and_display_order() {
        assert_eq!(action_from_key("s"), Some(Squash));
        assert_eq!(action_from_key("d"), Some(Drop));
        assert_eq!(action_from_key("x"), None);
        for a in ACTIONS {
            assert_eq!(action_from_key(action_key(a)), Some(a));
        }
        assert_eq!(display_to_row(0, 4, false), 0);
        assert_eq!(display_to_row(0, 4, true), 3);
        assert_eq!(row_to_display(3, 4, true), 0);
        assert_eq!(visual_delta(-1, false), -1);
        assert_eq!(
            visual_delta(-1, true),
            1,
            "up on screen = later in newest-first"
        );
    }

    #[test]
    fn pushed_commits_rewritten() {
        let mut commits: Vec<PlanCommit> = (1..=4).map(test_commit).collect();
        commits[0].pushed = true;
        commits[1].pushed = true;
        let mut p = RebasePlan::new(commits);
        assert_eq!(p.rewritten_pushed(), 0);
        p.set_action(3, Reword);
        p.set_reword_message(3, "x");
        assert_eq!(p.rewritten_pushed(), 0, "only unpushed commits change");
        p.set_action(1, Drop);
        assert_eq!(p.rewritten_pushed(), 1);
        p.set_action(1, Pick);
        p.move_row(1, 0);
        assert_eq!(p.rewritten_pushed(), 2);
    }
}
