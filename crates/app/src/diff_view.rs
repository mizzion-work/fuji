//! CONTRACT: `DiffView` renders the diff of one file (or of a whole commit /
//! stash) and is embedded by `ChangesPane` and `CommitDetails`.
//!
//! * Construction: `DiffView::new(repo: Entity<RepoView>, window, cx)`; it
//!   shows nothing until `set_source` is called. Owners create one and keep
//!   it (`cx.new(|cx| DiffView::new(repo.clone(), window, cx))`).
//! * Input: `DiffView::set_source(&mut self, Option<DiffSource>, cx)`, called
//!   by the owner whenever the selected file changes. `source()` returns it.
//! * Loading: on `set_source` and on `RepoEvent::ModelChanged` (the file may
//!   have changed on disk) it reloads in the background with
//!   `git_core::diff::{diff_unstaged, diff_staged, diff_commit, diff_stash}`
//!   (`cx.background_spawn`, result applied with `entity.update`).
//! * Writes (stage/unstage/discard hunks or lines) go through
//!   `RepoView::run_git_op*` with `GitOp::new(..).refresh(RefreshScope::STATUS)`.
//! * Colours: `theme::added`/`removed` (blue/orange) and their `_bg`
//!   variants, always with a `+`/`-` gutter glyph.
//!
//! The current body is a placeholder that only names the source.

use git_core::Oid;
use gpui_kit::component::{ActiveTheme as _, v_flex};
use gpui_kit::{
    Context, Entity, EventEmitter, IntoElement, ParentElement as _, Render, Styled as _,
    Subscription, Window, div,
};

use crate::repo_view::{RepoEvent, RepoView};

/// What a [`DiffView`] shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiffSource {
    /// A working-copy file: staged (index vs HEAD) or unstaged (worktree vs index).
    WorkingCopy { path: String, staged: bool },
    /// A file of a commit against its first parent; `path: None` = whole commit.
    Commit { oid: Oid, path: Option<String> },
    /// A stash entry; `path: None` = whole stash.
    Stash { index: usize, path: Option<String> },
}

/// Which line actions the view offers for a working-copy diff (minimal stub
/// of the shared contract; the real implementation replaces this file).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StagingMode {
    /// Unstaged diff: stage and discard lines/hunks.
    Unstaged,
    /// Staged diff: unstage lines/hunks.
    Staged,
}

/// What the user asked to do with selected lines.
#[allow(dead_code)] // emitted by the real implementation
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineAction {
    Stage,
    Unstage,
    Discard,
}

/// Events a [`DiffView`] emits; the owner runs the git operation.
#[allow(dead_code)] // emitted by the real implementation
#[derive(Debug, Clone)]
pub enum DiffViewEvent {
    LinesAction {
        file: git_core::diff::FileDiff,
        selection: git_core::stage::LineSelection,
        action: LineAction,
    },
}

impl EventEmitter<DiffViewEvent> for DiffView {}

pub struct DiffView {
    #[allow(dead_code)] // used by the real implementation
    repo: Entity<RepoView>,
    source: Option<DiffSource>,
    #[allow(dead_code)] // used by the real implementation
    staging_mode: Option<StagingMode>,
    _subs: Vec<Subscription>,
}

impl DiffView {
    pub fn new(repo: Entity<RepoView>, _window: &mut Window, cx: &mut Context<Self>) -> Self {
        let subs = vec![cx.subscribe(&repo, |_, _, ev: &RepoEvent, cx| {
            if matches!(ev, RepoEvent::ModelChanged) {
                cx.notify();
            }
        })];
        Self {
            repo,
            source: None,
            staging_mode: None,
            _subs: subs,
        }
    }

    #[allow(dead_code)] // shared API for the pane modules
    pub fn source(&self) -> Option<&DiffSource> {
        self.source.as_ref()
    }

    /// Shows `source` (or nothing). No-op when unchanged.
    pub fn set_source(&mut self, source: Option<DiffSource>, cx: &mut Context<Self>) {
        if self.source != source {
            self.source = source;
            cx.notify();
        }
    }
}

impl DiffView {
    /// Which line actions to offer (`None`: read-only).
    pub fn set_staging_mode(&mut self, mode: Option<StagingMode>, cx: &mut Context<Self>) {
        if self.staging_mode != mode {
            self.staging_mode = mode;
            cx.notify();
        }
    }
}

impl Render for DiffView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let text = match &self.source {
            None => "No file selected".to_string(),
            Some(DiffSource::WorkingCopy { path, staged: true }) => {
                format!("Diff (staged): {path}")
            }
            Some(DiffSource::WorkingCopy {
                path,
                staged: false,
            }) => format!("Diff: {path}"),
            Some(DiffSource::Commit { oid, path }) => {
                format!(
                    "Diff of {} {}",
                    oid.short(),
                    path.as_deref().unwrap_or("(all files)")
                )
            }
            Some(DiffSource::Stash { index, path }) => {
                format!(
                    "Diff of stash@{{{index}}} {}",
                    path.as_deref().unwrap_or("(all files)")
                )
            }
        };
        v_flex()
            .size_full()
            .p_3()
            .text_sm()
            .text_color(cx.theme().muted_foreground)
            .child(div().child(text))
    }
}
