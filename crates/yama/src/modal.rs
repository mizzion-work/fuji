//! Dialogs drawn over the tabs: menus, confirmations, text prompts, the
//! commit editor, credential prompts, errors and help.

use crate::app::App;
use crate::input::{LineInput, TextArea};
use crate::jobs::Prompt;

/// Deferred work run when a dialog is accepted.
pub type Then = Box<dyn FnOnce(&mut App)>;
/// Deferred work that takes the text typed into a prompt.
pub type ThenText = Box<dyn FnOnce(&mut App, String)>;

pub struct MenuItem {
    pub key: char,
    pub label: String,
    pub then: Then,
}

impl MenuItem {
    pub fn new(key: char, label: impl Into<String>, then: impl FnOnce(&mut App) + 'static) -> Self {
        Self {
            key,
            label: label.into(),
            then: Box::new(then),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommitField {
    Summary,
    Description,
}

pub struct CommitEditor {
    pub summary: LineInput,
    pub description: TextArea,
    pub amend: bool,
    /// Nothing is staged: the commit will stage everything first.
    pub stage_all: bool,
    pub field: CommitField,
}

pub enum Modal {
    Menu {
        title: String,
        items: Vec<MenuItem>,
        cursor: usize,
    },
    Confirm {
        title: String,
        body: String,
        /// Label of the accept action, e.g. "Delete".
        yes: String,
        then: Then,
    },
    Input {
        title: String,
        hint: String,
        input: LineInput,
        then: ThenText,
    },
    Commit(Box<CommitEditor>),
    Askpass {
        prompt: Prompt,
        input: LineInput,
    },
    Message {
        title: String,
        body: String,
        error: bool,
        scroll: usize,
    },
    Help {
        scroll: usize,
    },
    /// The theme picker: moving previews, enter keeps, esc puts `before`
    /// back.
    Themes {
        entries: Vec<crate::themes::Entry>,
        cursor: usize,
        before: crate::themes::Choice,
    },
}

impl Modal {
    pub fn menu(title: impl Into<String>, items: Vec<MenuItem>) -> Self {
        Modal::Menu {
            title: title.into(),
            items,
            cursor: 0,
        }
    }

    pub fn confirm(
        title: impl Into<String>,
        body: impl Into<String>,
        yes: impl Into<String>,
        then: impl FnOnce(&mut App) + 'static,
    ) -> Self {
        Modal::Confirm {
            title: title.into(),
            body: body.into(),
            yes: yes.into(),
            then: Box::new(then),
        }
    }

    pub fn input(
        title: impl Into<String>,
        hint: impl Into<String>,
        initial: impl Into<String>,
        then: impl FnOnce(&mut App, String) + 'static,
    ) -> Self {
        Modal::Input {
            title: title.into(),
            hint: hint.into(),
            input: LineInput::new(initial),
            then: Box::new(then),
        }
    }

    pub fn error(title: impl Into<String>, body: impl Into<String>) -> Self {
        Modal::Message {
            title: title.into(),
            body: body.into(),
            error: true,
            scroll: 0,
        }
    }

    /// Whether keys go to a text field (so single-letter shortcuts are off).
    pub fn takes_text(&self) -> bool {
        matches!(
            self,
            Modal::Input { .. } | Modal::Commit(_) | Modal::Askpass { .. }
        )
    }
}

/// Every key, grouped, for the help dialog and its test.
pub const HELP: &[(&str, &[(&str, &str)])] = &[
    (
        "Everywhere",
        &[
            ("1-6", "Log · Status · Branches · Stash · Worktrees · Board"),
            ("tab", "switch pane (list ⇄ diff)"),
            ("j k ↑ ↓", "move · g G top/bottom · ctrl-d ctrl-u page"),
            ("f", "fetch all remotes"),
            ("p", "pull (mode from pull.rebase / pull.ff)"),
            ("P", "push current branch (sets upstream if missing)"),
            ("c", "commit · C amend last commit"),
            ("z Z", "undo · redo (shared with the fuji app)"),
            ("O", "merge/rebase in progress: continue · skip · abort"),
            ("T", "pick a theme (Fuji's themes; kept for next time)"),
            ("ctrl-l", "refresh"),
            ("?", "this help · q quit"),
        ],
    ),
    (
        "1 Log",
        &[
            ("enter", "open commit (message + diff)"),
            ("/", "search messages, authors, shas"),
            ("o", "check out commit / branch on it"),
            ("b", "new branch here · t new tag here"),
            ("m", "merge into current · r rebase current onto"),
            ("x", "cherry-pick · v revert"),
            ("X", "reset current branch here (soft / mixed / hard)"),
            ("y", "copy commit sha (OSC 52)"),
        ],
    ),
    (
        "2 Status",
        &[
            ("space / enter", "stage or unstage file"),
            ("a A", "stage all · unstage all"),
            ("d", "discard changes to file"),
            ("s", "stash all changes"),
            ("o t M", "conflict: take ours · theirs · mark resolved"),
        ],
    ),
    (
        "Diff pane (status)",
        &[
            ("space", "stage / unstage hunk or picked lines"),
            ("v", "pick lines (then move, then space)"),
            ("d", "discard hunk or picked lines"),
            ("[ ]", "previous / next hunk · { } file"),
            ("esc", "drop the line pick / back to list"),
        ],
    ),
    (
        "3 Branches",
        &[
            ("enter / o", "check out (remote: new tracking branch)"),
            ("n", "new branch from selected"),
            ("R", "rename · D delete (local, remote or tag)"),
            ("m r", "merge into current · rebase current onto"),
            ("u", "set upstream of selected branch"),
        ],
    ),
    (
        "4 Stash",
        &[
            ("space", "apply · g pop · d drop"),
            ("n", "new stash · b branch from stash"),
        ],
    ),
    (
        "5 Worktrees",
        &[
            ("enter", "open worktree"),
            ("n", "new worktree · d remove · x prune"),
        ],
    ),
    (
        "6 Board (one worktree per agent)",
        &[
            (
                "n",
                "start agents: task → agent → how many → branch → herdr / tmux / custom",
            ),
            ("enter", "review: read the diff (marks it read)"),
            ("a r", "approve · request changes (again clears)"),
            ("R", "copy the review comments for the agent"),
            ("m", "land on the base: rebase · merge · squash"),
            ("d", "remove the worktree and its branch"),
            ("w W", "assign to someone · to me (or unassign)"),
            ("e", "estimate: 1 2 3 5 8 points, then none"),
            ("y Y", "in/out of the current cycle · start or end a cycle"),
            ("!", "priority · u mark read/unread"),
            ("v /", "view: all · inbox · ready · mine · cycle · search"),
            ("o B", "open the worktree here · change the base branch"),
        ],
    ),
];
