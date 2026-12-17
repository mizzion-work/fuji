//! Repository model and selection: plain Rust, no GPUI, unit-tested.
//!
//! [`RepoModel`] is everything a repository tab shows. It is loaded on a
//! background thread in pieces ([`Loaded`], chosen by a [`RefreshScope`]) and
//! applied on the UI thread by `RepoView`. [`Selection`] is the one selection
//! shared by every pane of a tab.

use std::collections::HashMap;
use std::path::Path;

use git_core::graph::Graph;
use git_core::log::{Commit, LogOptions};
use git_core::ops::OpState;
use git_core::refs::{HeadState, RefsSnapshot};
use git_core::status::{Status, StatusOptions};
use git_core::{Oid, Repo, Worktree};

/// Default number of commits loaded for the graph (more via `load_more`).
pub const DEFAULT_COMMIT_LIMIT: usize = 2000;

// ---------------------------------------------------------------------------
// Selection

/// Where a selected file lives.
#[allow(dead_code)] // shared API for the pane modules
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileOrigin {
    /// A working-copy file, in the staged (index) or unstaged list.
    WorkingCopy { staged: bool },
    /// A file changed by a commit.
    Commit(Oid),
    /// A file changed by a stash entry.
    Stash { index: usize, oid: Oid },
}

/// What the user has selected in a repository tab.
///
/// The centre pane highlights it, the detail pane shows it (see
/// [`Selection::detail`]). Change it only through `RepoView::select`, which
/// emits `RepoEvent::SelectionChanged`.
#[allow(dead_code)] // shared API for the pane modules
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Selection {
    /// Nothing selected.
    #[default]
    None,
    /// The uncommitted changes ("Working Copy" row of the graph).
    WorkingCopy,
    /// One commit.
    Commit(Oid),
    /// Several commits (graph multi-select); the first is the focused one.
    Commits(Vec<Oid>),
    /// A stash entry (its stash commit is `oid`).
    Stash { index: usize, oid: Oid },
    /// One file inside the working copy, a commit or a stash.
    File { origin: FileOrigin, path: String },
}

/// What the detail (right) pane should show for a selection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DetailKind {
    /// Placeholder.
    Empty,
    /// `changes_pane` (staging area), optionally focused on a file.
    Changes { file: Option<(String, bool)> },
    /// `commit_details` for a commit or stash, optionally focused on a file.
    Commit { oid: Oid, file: Option<String> },
    /// Several commits selected: a summary.
    MultipleCommits(Vec<Oid>),
}

impl Selection {
    /// Which detail view to show.
    pub fn detail(&self) -> DetailKind {
        match self {
            Selection::None => DetailKind::Empty,
            Selection::WorkingCopy => DetailKind::Changes { file: None },
            Selection::Commit(oid) | Selection::Stash { oid, .. } => DetailKind::Commit {
                oid: oid.clone(),
                file: None,
            },
            Selection::Commits(oids) if oids.len() == 1 => DetailKind::Commit {
                oid: oids[0].clone(),
                file: None,
            },
            Selection::Commits(oids) if oids.is_empty() => DetailKind::Empty,
            Selection::Commits(oids) => DetailKind::MultipleCommits(oids.clone()),
            Selection::File { origin, path } => match origin {
                FileOrigin::WorkingCopy { staged } => DetailKind::Changes {
                    file: Some((path.clone(), *staged)),
                },
                FileOrigin::Commit(oid) | FileOrigin::Stash { oid, .. } => DetailKind::Commit {
                    oid: oid.clone(),
                    file: Some(path.clone()),
                },
            },
        }
    }

    /// The commit the selection is about (focused commit, the commit or
    /// stash of a selected file). `None` for the working copy.
    pub fn commit(&self) -> Option<&Oid> {
        match self {
            Selection::Commit(oid) | Selection::Stash { oid, .. } => Some(oid),
            Selection::Commits(oids) => oids.first(),
            Selection::File {
                origin: FileOrigin::Commit(oid) | FileOrigin::Stash { oid, .. },
                ..
            } => Some(oid),
            _ => None,
        }
    }

    /// True for the working copy or a working-copy file.
    pub fn is_working_copy(&self) -> bool {
        matches!(
            self,
            Selection::WorkingCopy
                | Selection::File {
                    origin: FileOrigin::WorkingCopy { .. },
                    ..
                }
        )
    }

    /// The selected file, if any.
    pub fn file(&self) -> Option<(&FileOrigin, &str)> {
        match self {
            Selection::File { origin, path } => Some((origin, path.as_str())),
            _ => None,
        }
    }

    /// Selects `path` within the current context (the commit/stash/working
    /// copy). `staged` only matters for the working copy. Returns `None` when
    /// there is no context to hold a file (nothing or several commits).
    #[allow(dead_code)] // shared API for the pane modules
    pub fn with_file(&self, path: impl Into<String>, staged: bool) -> Option<Selection> {
        let origin = match self {
            Selection::WorkingCopy => FileOrigin::WorkingCopy { staged },
            Selection::Commit(oid) => FileOrigin::Commit(oid.clone()),
            Selection::Commits(oids) if oids.len() == 1 => FileOrigin::Commit(oids[0].clone()),
            Selection::Stash { index, oid } => FileOrigin::Stash {
                index: *index,
                oid: oid.clone(),
            },
            Selection::File { origin, .. } => match origin {
                FileOrigin::WorkingCopy { .. } => FileOrigin::WorkingCopy { staged },
                other => other.clone(),
            },
            Selection::None | Selection::Commits(_) => return None,
        };
        Some(Selection::File {
            origin,
            path: path.into(),
        })
    }

    /// Leaves a selected file for its context; other selections are kept.
    #[allow(dead_code)] // shared API for the pane modules
    pub fn without_file(&self) -> Selection {
        match self {
            Selection::File { origin, .. } => match origin {
                FileOrigin::WorkingCopy { .. } => Selection::WorkingCopy,
                FileOrigin::Commit(oid) => Selection::Commit(oid.clone()),
                FileOrigin::Stash { index, oid } => Selection::Stash {
                    index: *index,
                    oid: oid.clone(),
                },
            },
            other => other.clone(),
        }
    }

    /// Fixes the selection after a reload: stashes are re-found by oid
    /// (indices shift), vanished stashes and working-copy files fall back to
    /// the working copy. Commits are kept (they may be past the loaded page).
    pub fn validated(self, model: &RepoModel) -> Selection {
        let find_stash = |index: usize, oid: &Oid| -> Option<usize> {
            let stashes = &model.refs.as_ref()?.stashes;
            if stashes.get(index).is_some_and(|s| &s.oid == oid) {
                return Some(index);
            }
            stashes.iter().find(|s| &s.oid == oid).map(|s| s.index)
        };
        match self {
            Selection::Stash { index, oid } => match find_stash(index, &oid) {
                Some(index) => Selection::Stash { index, oid },
                None => Selection::WorkingCopy,
            },
            Selection::File {
                origin: FileOrigin::Stash { index, oid },
                path,
            } => match find_stash(index, &oid) {
                Some(index) => Selection::File {
                    origin: FileOrigin::Stash { index, oid },
                    path,
                },
                None => Selection::WorkingCopy,
            },
            Selection::File {
                origin: FileOrigin::WorkingCopy { staged },
                path,
            } => {
                let still_there = model.status.entries.iter().any(|e| {
                    e.path == path
                        && if staged {
                            e.is_staged()
                        } else {
                            e.is_unstaged() || e.conflict.is_some()
                        }
                });
                if still_there {
                    Selection::File {
                        origin: FileOrigin::WorkingCopy { staged },
                        path,
                    }
                } else {
                    Selection::WorkingCopy
                }
            }
            other => other,
        }
    }

    /// What to select when a tab first loads: the working copy when dirty,
    /// otherwise the HEAD commit.
    pub fn initial(model: &RepoModel) -> Selection {
        if !model.status.is_clean() || model.op_state.is_some() {
            return Selection::WorkingCopy;
        }
        match model.head_oid() {
            Some(oid) => Selection::Commit(oid),
            None => Selection::WorkingCopy,
        }
    }
}

// ---------------------------------------------------------------------------
// Loading

/// Which parts of the model to reload.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RefreshScope {
    /// `git status`.
    pub status: bool,
    /// Branches, tags, stashes, submodules, op state, undo labels.
    pub refs: bool,
    /// The commit list and its graph layout.
    pub commits: bool,
    /// The worktree list (with change counts).
    pub worktrees: bool,
}

impl RefreshScope {
    pub const NONE: Self = Self {
        status: false,
        refs: false,
        commits: false,
        worktrees: false,
    };
    pub const FULL: Self = Self {
        status: true,
        refs: true,
        commits: true,
        worktrees: true,
    };
    /// Working tree / index changed.
    pub const STATUS: Self = Self {
        status: true,
        ..Self::NONE
    };
    /// Refs moved: refs, commits and status (HEAD may have moved too).
    pub const REFS: Self = Self {
        status: true,
        refs: true,
        commits: true,
        worktrees: false,
    };

    /// Union of two scopes.
    pub fn merge(self, other: Self) -> Self {
        Self {
            status: self.status || other.status,
            refs: self.refs || other.refs,
            commits: self.commits || other.commits,
            worktrees: self.worktrees || other.worktrees,
        }
    }

    pub fn is_empty(&self) -> bool {
        *self == Self::NONE
    }
}

/// Undo/redo availability, read from the journal.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UndoInfo {
    pub undo_label: Option<String>,
    pub redo_label: Option<String>,
}

/// Freshly loaded parts of a model; `None` = not part of the scope.
#[derive(Debug, Clone, Default)]
pub struct Loaded {
    pub status: Option<Status>,
    pub refs: Option<RefsSnapshot>,
    pub commits: Option<(Vec<Commit>, Graph)>,
    pub worktrees: Option<Vec<Worktree>>,
    /// Always reloaded (cheap file checks).
    pub op_state: Option<OpState>,
    /// Always reloaded.
    pub undo: UndoInfo,
    /// Branches hidden from the graph (with refs or commits).
    pub hidden_refs: Option<Vec<String>>,
}

/// Loads the parts in `scope` (blocking: call from a background thread).
/// Errors in optional parts (worktrees, undo labels) are swallowed.
pub fn load(repo: &Repo, scope: RefreshScope, commit_limit: usize) -> git_core::Result<Loaded> {
    let mut out = Loaded::default();
    if scope.status {
        out.status = Some(git_core::status::status(repo, &StatusOptions::default())?);
    }
    if scope.refs {
        out.refs = Some(git_core::refs::list_refs(repo)?);
    }
    if scope.refs || scope.commits {
        out.hidden_refs = Some(git_core::hidden::hidden_refs(repo).unwrap_or_default());
    }
    if scope.commits {
        let opts = LogOptions {
            hide_refs: out.hidden_refs.clone().unwrap_or_default(),
            include_stashes: true,
            limit: Some(commit_limit),
            ..Default::default()
        };
        let commits = git_core::log::log(repo, &opts)?;
        let graph = git_core::graph::layout_commits(&commits);
        out.commits = Some((commits, graph));
    }
    if scope.worktrees {
        out.worktrees = git_core::list_worktrees(&repo.workdir).ok();
    }
    out.op_state = git_core::ops::operation_state(repo)?;
    if let Ok(journal) = git_core::undo::Journal::open(repo) {
        out.undo = UndoInfo {
            undo_label: journal.undo_label().map(str::to_string),
            redo_label: journal.redo_label().map(str::to_string),
        };
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// Model

/// Everything one repository tab shows.
#[derive(Debug, Clone)]
pub struct RepoModel {
    pub repo: Repo,
    /// `None` until the first load finished.
    pub refs: Option<RefsSnapshot>,
    pub status: Status,
    pub worktrees: Vec<Worktree>,
    pub op_state: Option<OpState>,
    /// Commits for the graph, children before parents (includes stashes).
    pub commits: Vec<Commit>,
    /// Lane layout, one row per entry of `commits`.
    pub graph: Graph,
    /// How many commits were asked for; `commits.len() < commit_limit`
    /// means the whole history is loaded.
    pub commit_limit: usize,
    pub undo: UndoInfo,
    /// Ref globs hidden from the graph (`git_core::hidden`).
    pub hidden_refs: Vec<String>,
    pub selection: Selection,
    /// Bumped on every applied load; panes can compare to skip work.
    pub generation: u64,
    commit_rows: HashMap<Oid, usize>,
}

impl RepoModel {
    /// An empty model for `repo` (nothing loaded yet).
    pub fn empty(repo: Repo) -> Self {
        Self {
            repo,
            refs: None,
            status: Status::default(),
            worktrees: Vec::new(),
            op_state: None,
            commits: Vec::new(),
            graph: Graph::default(),
            commit_limit: DEFAULT_COMMIT_LIMIT,
            undo: UndoInfo::default(),
            hidden_refs: Vec::new(),
            selection: Selection::None,
            generation: 0,
            commit_rows: HashMap::new(),
        }
    }

    /// Opens `path` and loads everything (blocking).
    #[allow(dead_code)] // shared API for the pane modules
    pub fn open(path: &Path) -> git_core::Result<Self> {
        let repo = Repo::open(path)?;
        let mut model = Self::empty(repo);
        let loaded = load(&model.repo, RefreshScope::FULL, model.commit_limit)?;
        model.apply(loaded);
        model.selection = Selection::initial(&model);
        Ok(model)
    }

    /// Applies loaded parts and re-validates the selection.
    pub fn apply(&mut self, loaded: Loaded) {
        if let Some(status) = loaded.status {
            self.status = status;
        }
        if let Some(refs) = loaded.refs {
            self.refs = Some(refs);
        }
        if let Some((commits, graph)) = loaded.commits {
            self.commit_rows = commits
                .iter()
                .enumerate()
                .map(|(i, c)| (c.oid.clone(), i))
                .collect();
            self.commits = commits;
            self.graph = graph;
        }
        if let Some(worktrees) = loaded.worktrees {
            self.worktrees = worktrees;
        }
        if let Some(hidden) = loaded.hidden_refs {
            self.hidden_refs = hidden;
        }
        self.op_state = loaded.op_state;
        self.undo = loaded.undo;
        self.generation += 1;
        let sel = std::mem::take(&mut self.selection);
        self.selection = sel.validated(self);
    }

    /// Row of `oid` in `commits`, if loaded.
    pub fn commit_row(&self, oid: &Oid) -> Option<usize> {
        self.commit_rows.get(oid).copied()
    }

    /// The loaded commit with this id.
    pub fn commit(&self, oid: &Oid) -> Option<&Commit> {
        self.commit_row(oid).map(|i| &self.commits[i])
    }

    /// HEAD's commit id (None when unborn).
    pub fn head_oid(&self) -> Option<Oid> {
        match &self.refs.as_ref()?.head {
            HeadState::Detached(oid) => Some(oid.clone()),
            HeadState::Branch(name) => self
                .refs
                .as_ref()?
                .branches
                .iter()
                .find(|b| &b.name == name)
                .map(|b| b.oid.clone()),
            HeadState::Unborn(_) => None,
        }
    }

    /// Name of the checked-out branch (None when detached).
    pub fn current_branch(&self) -> Option<&str> {
        self.refs.as_ref().and_then(|r| r.head.branch())
    }

    /// Short label for the tab: the workdir's folder name.
    pub fn display_name(&self) -> String {
        self.repo
            .workdir
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.repo.workdir.display().to_string())
    }

    /// Whether the full history is loaded.
    pub fn history_complete(&self) -> bool {
        self.commits.len() < self.commit_limit
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TestRepo;

    #[test]
    fn loads_a_temp_repo() {
        let t = TestRepo::new();
        let first = t.commit("first", &[("a.txt", "1")]);
        let second = t.commit("second", &[("a.txt", "2")]);
        t.git(&["branch", "feature/x", &first]);
        t.git(&["tag", "v1", &first]);
        t.write("b.txt", "untracked");

        let m = RepoModel::open(t.path()).unwrap();
        assert_eq!(m.commits.len(), 2);
        assert_eq!(m.graph.rows.len(), 2);
        assert_eq!(m.head_oid(), Some(Oid(second.clone())));
        assert_eq!(m.current_branch(), Some("main"));
        let refs = m.refs.as_ref().unwrap();
        assert_eq!(refs.branches.len(), 2);
        assert_eq!(refs.tags.len(), 1);
        assert_eq!(m.status.untracked().len(), 1);
        assert_eq!(m.worktrees.len(), 1);
        assert!(m.op_state.is_none());
        assert_eq!(m.commit_row(&Oid(first)), Some(1));
        // Dirty tree: the working copy is selected first.
        assert_eq!(m.selection, Selection::WorkingCopy);
        assert!(m.history_complete());
    }

    #[test]
    fn clean_repo_selects_head_and_unborn_repo_loads() {
        let t = TestRepo::new();
        let m = RepoModel::open(t.path()).unwrap();
        assert!(m.commits.is_empty());
        assert_eq!(m.head_oid(), None);
        assert_eq!(m.selection, Selection::WorkingCopy);

        let head = t.commit("first", &[("a", "1")]);
        let m = RepoModel::open(t.path()).unwrap();
        assert_eq!(m.selection, Selection::Commit(Oid(head)));
    }

    #[test]
    fn partial_refresh_keeps_other_parts() {
        let t = TestRepo::new();
        t.commit("first", &[("a", "1")]);
        let mut m = RepoModel::open(t.path()).unwrap();
        let gen0 = m.generation;
        t.write("a", "changed");
        let loaded = load(&m.repo, RefreshScope::STATUS, m.commit_limit).unwrap();
        assert!(loaded.refs.is_none() && loaded.commits.is_none());
        m.apply(loaded);
        assert_eq!(m.commits.len(), 1);
        assert_eq!(m.status.unstaged().len(), 1);
        assert!(m.generation > gen0);
    }

    #[test]
    fn undo_labels_are_loaded() {
        let t = TestRepo::new();
        t.commit("first", &[("a", "1")]);
        let journal = git_core::undo::Journal::open(&t.repo).unwrap();
        let pending = journal.begin(&t.repo, "Create branch x").unwrap();
        t.git(&["branch", "x"]);
        assert!(pending.finish(&t.repo).unwrap());
        let m = RepoModel::open(t.path()).unwrap();
        assert_eq!(m.undo.undo_label.as_deref(), Some("Create branch x"));
        assert_eq!(m.undo.redo_label, None);
    }

    #[test]
    fn scope_merge() {
        assert_eq!(
            RefreshScope::STATUS.merge(RefreshScope::REFS),
            RefreshScope::REFS
        );
        assert!(RefreshScope::NONE.is_empty());
        assert_eq!(
            RefreshScope::NONE.merge(RefreshScope::FULL),
            RefreshScope::FULL
        );
    }

    fn oid(s: &str) -> Oid {
        Oid(s.repeat(40 / s.len()))
    }

    #[test]
    fn selection_details_and_files() {
        let c = oid("a");
        assert_eq!(Selection::None.detail(), DetailKind::Empty);
        assert_eq!(
            Selection::WorkingCopy.detail(),
            DetailKind::Changes { file: None }
        );
        assert_eq!(
            Selection::Commit(c.clone()).detail(),
            DetailKind::Commit {
                oid: c.clone(),
                file: None
            }
        );

        let f = Selection::Commit(c.clone())
            .with_file("src/x.rs", false)
            .unwrap();
        assert_eq!(
            f.detail(),
            DetailKind::Commit {
                oid: c.clone(),
                file: Some("src/x.rs".into())
            }
        );
        assert_eq!(f.commit(), Some(&c));
        assert_eq!(f.without_file(), Selection::Commit(c.clone()));

        let w = Selection::WorkingCopy.with_file("a", true).unwrap();
        assert!(w.is_working_copy());
        assert_eq!(
            w.detail(),
            DetailKind::Changes {
                file: Some(("a".into(), true))
            }
        );
        // Switching files inside the working copy keeps the context.
        let w2 = w.with_file("b", false).unwrap();
        assert_eq!(
            w2.file().map(|(o, p)| (o.clone(), p)),
            Some((FileOrigin::WorkingCopy { staged: false }, "b"))
        );
        assert_eq!(w2.without_file(), Selection::WorkingCopy);

        let s = Selection::Stash {
            index: 2,
            oid: c.clone(),
        };
        assert_eq!(s.with_file("p", false).unwrap().without_file(), s);
        assert!(Selection::None.with_file("p", false).is_none());

        let many = Selection::Commits(vec![c.clone(), oid("b")]);
        assert!(matches!(many.detail(), DetailKind::MultipleCommits(v) if v.len() == 2));
        assert_eq!(many.commit(), Some(&c));
        assert!(many.with_file("p", false).is_none());
        assert_eq!(
            Selection::Commits(vec![c.clone()]).detail(),
            DetailKind::Commit { oid: c, file: None }
        );
    }

    #[test]
    fn selection_survives_reload() {
        let t = TestRepo::new();
        t.commit("first", &[("a", "1")]);
        t.write("a", "2");
        t.git(&["stash", "push", "-q", "-m", "one"]);
        t.write("a", "3");
        t.git(&["stash", "push", "-q", "-m", "two"]);
        let m = RepoModel::open(t.path()).unwrap();
        let stashes = m.refs.as_ref().unwrap().stashes.clone();
        assert_eq!(stashes.len(), 2);
        let older = stashes[1].clone();

        // The older stash moves to index 0 after the newer one is dropped.
        t.git(&["stash", "drop", "-q", "stash@{0}"]);
        let mut m2 = m.clone();
        m2.selection = Selection::Stash {
            index: 1,
            oid: older.oid.clone(),
        };
        m2.apply(load(&m2.repo, RefreshScope::FULL, 100).unwrap());
        assert_eq!(
            m2.selection,
            Selection::Stash {
                index: 0,
                oid: older.oid.clone()
            }
        );

        // Dropped entirely: back to the working copy.
        t.git(&["stash", "drop", "-q", "stash@{0}"]);
        m2.apply(load(&m2.repo, RefreshScope::FULL, 100).unwrap());
        assert_eq!(m2.selection, Selection::WorkingCopy);

        // A working-copy file that is no longer changed falls back too.
        t.write("a", "dirty");
        m2.apply(load(&m2.repo, RefreshScope::STATUS, 100).unwrap());
        m2.selection = Selection::WorkingCopy.with_file("a", false).unwrap();
        m2.apply(load(&m2.repo, RefreshScope::STATUS, 100).unwrap());
        assert!(matches!(m2.selection, Selection::File { .. }));
        t.git(&["checkout", "--", "a"]);
        m2.apply(load(&m2.repo, RefreshScope::STATUS, 100).unwrap());
        assert_eq!(m2.selection, Selection::WorkingCopy);
    }
}
