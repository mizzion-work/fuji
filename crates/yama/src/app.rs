//! State and key handling. Drawing is in [`crate::ui`].

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

use git_core::branch::ResetMode;
use git_core::conflict;
use git_core::log::Commit;
use git_core::ops::{MergeMode, MergeOptions, OpOutcome, OpState};
use git_core::refs::HeadState;
use git_core::remote::{FetchOptions, NetOptions, NetworkErrorKind, PullMode, PushOptions};
use git_core::stash::StashEntry;
use git_core::status::{FileState, StatusEntry};
use git_core::worktree::WorktreeTarget;
use git_core::{Oid, Repo, Worktree};
use ratatui::crossterm::event::{
    Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseEventKind,
};

use crate::board::BoardState;
use crate::diff::DiffView;
use crate::graph::{Cell, NodeKind, render_row};
use crate::input::{Edit, LineInput, TextArea};
use crate::jobs::{self, DiffPane, Msg, OpCtx, OpError, OpOk, OpResult, OpTag, Snapshot};
use crate::load;
use crate::modal::{CommitEditor, CommitField, MenuItem, Modal};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Log,
    Status,
    Branches,
    Stash,
    Worktrees,
    Board,
}

impl Tab {
    pub const ALL: [Tab; 6] = [
        Tab::Log,
        Tab::Status,
        Tab::Branches,
        Tab::Stash,
        Tab::Worktrees,
        Tab::Board,
    ];
    pub fn title(self) -> &'static str {
        match self {
            Tab::Log => "Log",
            Tab::Status => "Status",
            Tab::Branches => "Branches",
            Tab::Stash => "Stash",
            Tab::Worktrees => "Worktrees",
            Tab::Board => "Board",
        }
    }
    fn has_diff(self) -> bool {
        !matches!(self, Tab::Worktrees)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Focus {
    List,
    Diff,
}

/// Cursor and scroll of a list.
#[derive(Debug, Clone, Copy, Default)]
pub struct Nav {
    pub cursor: usize,
    pub scroll: usize,
}

impl Nav {
    pub fn clamp(&mut self, len: usize) {
        self.cursor = self.cursor.min(len.saturating_sub(1));
    }
    pub fn scroll_to_cursor(&mut self, height: usize) {
        if height == 0 {
            return;
        }
        if self.cursor < self.scroll {
            self.scroll = self.cursor;
        } else if self.cursor >= self.scroll + height {
            self.scroll = self.cursor + 1 - height;
        }
    }
}

// ------------------------------------------------------------------ status

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    Conflicts,
    Unstaged,
    Staged,
}

impl Section {
    pub fn title(self) -> &'static str {
        match self {
            Section::Conflicts => "Conflicts",
            Section::Unstaged => "Unstaged",
            Section::Staged => "Staged",
        }
    }
}

#[derive(Debug, Clone)]
pub enum StatusRow {
    Header(Section, usize),
    Entry(Section, StatusEntry),
}

/// Letter for a file state (the state is never shown by colour alone).
pub fn state_letter(s: FileState) -> char {
    match s {
        FileState::Unmodified => ' ',
        FileState::Modified => 'M',
        FileState::Added => 'A',
        FileState::Deleted => 'D',
        FileState::Renamed => 'R',
        FileState::Copied => 'C',
        FileState::TypeChanged => 'T',
        FileState::Untracked => '?',
        FileState::Ignored => '!',
    }
}

pub fn status_rows(status: &git_core::status::Status) -> Vec<StatusRow> {
    let mut rows = Vec::new();
    let mut push = |section: Section, entries: Vec<&StatusEntry>| {
        if section != Section::Conflicts || !entries.is_empty() {
            rows.push(StatusRow::Header(section, entries.len()));
        }
        for e in entries {
            rows.push(StatusRow::Entry(section, e.clone()));
        }
    };
    push(Section::Conflicts, status.conflicted());
    push(Section::Unstaged, status.unstaged());
    push(Section::Staged, status.staged());
    rows
}

// ---------------------------------------------------------------- branches

#[derive(Debug, Clone)]
pub enum BranchRow {
    Header(&'static str),
    Local(usize),
    Remote(usize, usize),
    Tag(usize),
}

// --------------------------------------------------------------------- app

pub struct Running {
    pub label: String,
    pub progress: Option<String>,
    pub started: Instant,
}

pub struct Toast {
    pub text: String,
    pub warn: bool,
    pub at: Instant,
}

pub struct LogState {
    pub commits: Vec<Commit>,
    pub cells: Vec<Vec<Cell>>,
    pub nav: Nav,
    pub filter: Option<String>,
    pub seq: u64,
    pub loading: bool,
    pub complete: bool,
    pub details: DiffView,
    pub details_gen: u64,
    pub details_oid: Option<Oid>,
}

pub struct App {
    pub repo: Repo,
    /// System stats for the header (off with `--no-stats`, and in tests).
    pub stats: Option<sysmon::Sampler>,
    pub net: Arc<NetOptions>,
    pub tx: Sender<Msg>,
    /// Bumped when another worktree is opened; older snapshots are dropped.
    epoch: u64,
    pub quit: bool,
    pub tab: Tab,
    pub focus: Focus,
    pub snap: Option<Snapshot>,
    pub load_error: Option<String>,
    snap_loading: bool,
    snap_dirty: bool,
    last_refresh: Instant,

    pub log: LogState,

    pub status_rows: Vec<StatusRow>,
    pub status_nav: Nav,
    pub status_diff: DiffView,
    status_gen: u64,
    status_diff_key: Option<(Section, String)>,

    pub branch_rows: Vec<BranchRow>,
    pub branch_nav: Nav,
    pub branch_info: DiffView,
    branch_gen: u64,
    branch_key: Option<String>,

    pub stash_nav: Nav,
    pub stash_diff: DiffView,
    stash_gen: u64,
    stash_key: Option<Oid>,

    pub worktrees: Vec<Worktree>,
    pub worktree_nav: Nav,
    worktrees_loading: bool,

    pub board: BoardState,

    pub modal: Option<Modal>,
    pub prompts: std::collections::VecDeque<jobs::Prompt>,
    pub running: Option<Running>,
    pub toast: Option<Toast>,
    commit_draft: Option<(String, String)>,
    /// Rows of the list and diff panes at the last draw (for paging).
    pub list_height: usize,
    pub diff_height: usize,
    /// Text for the clipboard (OSC 52), written by the main loop.
    pub clipboard: Option<String>,
    /// A worktree to reopen the app in.
    pub switch_to: Option<PathBuf>,
}

const AUTO_REFRESH: Duration = Duration::from_secs(3);

impl App {
    pub fn new(repo: Repo, net: Arc<NetOptions>, tx: Sender<Msg>) -> Self {
        let mut app = Self {
            repo,
            stats: None,
            net,
            tx,
            epoch: 0,
            quit: false,
            tab: Tab::Log,
            focus: Focus::List,
            snap: None,
            load_error: None,
            snap_loading: false,
            snap_dirty: false,
            last_refresh: Instant::now(),
            log: LogState {
                commits: Vec::new(),
                cells: Vec::new(),
                nav: Nav::default(),
                filter: None,
                seq: 0,
                loading: false,
                complete: false,
                details: DiffView::default(),
                details_gen: 0,
                details_oid: None,
            },
            status_rows: Vec::new(),
            status_nav: Nav::default(),
            status_diff: DiffView::default(),
            status_gen: 0,
            status_diff_key: None,
            branch_rows: Vec::new(),
            branch_nav: Nav::default(),
            branch_info: DiffView::default(),
            branch_gen: 0,
            branch_key: None,
            stash_nav: Nav::default(),
            stash_diff: DiffView::default(),
            stash_gen: 0,
            stash_key: None,
            worktrees: Vec::new(),
            worktree_nav: Nav::default(),
            worktrees_loading: false,
            board: BoardState::default(),
            modal: None,
            prompts: Default::default(),
            running: None,
            toast: None,
            commit_draft: None,
            list_height: 20,
            diff_height: 20,
            clipboard: None,
            switch_to: None,
        };
        app.log.details.clear("Select a commit");
        app.refresh_all();
        app
    }

    /// Switches to another worktree, starting from a clean slate.
    pub fn reopen(&mut self, repo: Repo) {
        self.repo = repo;
        self.epoch += 1;
        self.snap = None;
        self.snap_loading = false;
        self.snap_dirty = false;
        self.load_error = None;
        self.log.commits.clear();
        self.log.cells.clear();
        self.log.nav = Nav::default();
        self.log.filter = None;
        self.log.complete = false;
        self.log.details_oid = None;
        self.log.details.clear("Select a commit");
        self.status_rows.clear();
        self.status_nav = Nav::default();
        self.status_diff_key = None;
        self.branch_rows.clear();
        self.branch_nav = Nav::default();
        self.branch_key = None;
        self.stash_nav = Nav::default();
        self.stash_key = None;
        self.commit_draft = None;
        self.board = BoardState::default();
        self.tab = Tab::Log;
        self.focus = Focus::List;
        self.toast(format!("Opened {}", self.repo.workdir.display()));
        self.refresh_all();
    }

    pub fn repo_name(&self) -> String {
        self.repo
            .workdir
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.repo.workdir.display().to_string())
    }

    pub fn head(&self) -> Option<&HeadState> {
        self.snap.as_ref().map(|s| &s.refs.head)
    }

    pub fn head_branch(&self) -> Option<String> {
        self.head().and_then(|h| h.branch()).map(str::to_string)
    }

    pub fn op_state(&self) -> Option<&OpState> {
        self.snap.as_ref().and_then(|s| s.op.as_ref())
    }

    pub fn stashes(&self) -> &[StashEntry] {
        self.snap
            .as_ref()
            .map(|s| s.stashes.as_slice())
            .unwrap_or(&[])
    }

    // -------------------------------------------------------------- loading

    pub fn refresh_all(&mut self) {
        self.reload_snapshot();
        self.reload_log();
        if self.tab == Tab::Worktrees {
            self.reload_worktrees();
        }
        if self.tab == Tab::Board {
            self.reload_board();
        }
    }

    fn reload_snapshot(&mut self) {
        if self.snap_loading {
            self.snap_dirty = true;
            return;
        }
        self.snap_loading = true;
        self.last_refresh = Instant::now();
        let repo = self.repo.clone();
        let epoch = self.epoch;
        jobs::spawn(&self.tx, move || Msg::Snapshot {
            epoch,
            result: load::snapshot(&repo),
        });
    }

    pub fn reload_log(&mut self) {
        self.log.seq += 1;
        self.log.loading = true;
        let seq = self.log.seq;
        let repo = self.repo.clone();
        let filter = self.log.filter.clone();
        jobs::spawn(&self.tx, move || Msg::Log {
            seq,
            append: false,
            result: load::log(&repo, 0, filter.as_deref()),
        });
    }

    fn load_more_log(&mut self) {
        if self.log.loading || self.log.complete {
            return;
        }
        self.log.loading = true;
        let seq = self.log.seq;
        let skip = self.log.commits.len();
        let repo = self.repo.clone();
        let filter = self.log.filter.clone();
        jobs::spawn(&self.tx, move || Msg::Log {
            seq,
            append: true,
            result: load::log(&repo, skip, filter.as_deref()),
        });
    }

    fn reload_worktrees(&mut self) {
        if self.worktrees_loading {
            return;
        }
        self.worktrees_loading = true;
        let path = self.repo.workdir.clone();
        jobs::spawn(&self.tx, move || {
            Msg::Worktrees(git_core::worktree::list_worktrees(&path).map_err(jobs::err_text))
        });
    }

    /// Called about four times a second.
    pub fn tick(&mut self) {
        if self
            .toast
            .as_ref()
            .is_some_and(|t| t.at.elapsed() > Duration::from_secs(6))
        {
            self.toast = None;
        }
        if self.running.is_none() && self.last_refresh.elapsed() > AUTO_REFRESH {
            self.reload_snapshot();
        }
        if self.tab == Tab::Board && self.running.is_none() {
            self.board_tick();
        }
    }

    pub fn handle_msg(&mut self, msg: Msg) {
        match msg {
            Msg::Input(ev) => self.handle_event(ev),
            Msg::Snapshot { epoch, result } => {
                if epoch != self.epoch {
                    return;
                }
                self.snap_loading = false;
                match result {
                    Ok(s) => {
                        self.load_error = None;
                        let refs_changed = self.snap.as_ref().is_none_or(|old| old.refs != s.refs);
                        let status_changed =
                            self.snap.as_ref().is_none_or(|old| old.status != s.status);
                        self.snap = Some(s);
                        if refs_changed && !self.log.loading {
                            self.reload_log();
                        }
                        self.rebuild_status(status_changed);
                        self.rebuild_branches(refs_changed);
                        self.update_stash_diff(false);
                    }
                    Err(e) => self.load_error = Some(e),
                }
                if self.snap_dirty {
                    self.snap_dirty = false;
                    self.reload_snapshot();
                }
            }
            Msg::Log {
                seq,
                append,
                result,
            } => {
                if seq != self.log.seq {
                    return;
                }
                self.log.loading = false;
                match result {
                    Ok(commits) => {
                        self.log.complete = commits.len() < load::LOG_PAGE;
                        let selected = self
                            .log
                            .commits
                            .get(self.log.nav.cursor)
                            .map(|c| c.oid.clone());
                        if append {
                            self.log.commits.extend(commits);
                        } else {
                            self.log.commits = commits;
                        }
                        self.relayout_log();
                        if !append {
                            if let Some(oid) = selected
                                && let Some(i) = self.log.commits.iter().position(|c| c.oid == oid)
                            {
                                self.log.nav.cursor = i;
                            }
                            self.log.nav.clamp(self.log.commits.len());
                        }
                        self.update_details(false);
                    }
                    Err(e) => self.toast_warn(format!("log: {e}")),
                }
            }
            Msg::Details { seq, result } => {
                if seq != self.log.details_gen {
                    return;
                }
                match result {
                    Ok((d, files)) => {
                        self.log.details.header = crate::ui::commit_header(&d);
                        self.log.details.empty_text = "No changes".into();
                        self.log.details.set(files, false);
                        // Start at the message, not the first change.
                        self.log.details.to_top();
                    }
                    Err(e) => self.log.details.clear(&e),
                }
            }
            Msg::Diff {
                pane,
                seq,
                keep_position,
                result,
            } => {
                let (view, cur) = match pane {
                    DiffPane::Status => (&mut self.status_diff, self.status_gen),
                    DiffPane::Stash => (&mut self.stash_diff, self.stash_gen),
                    DiffPane::Branch => (&mut self.branch_info, self.branch_gen),
                    DiffPane::Board => (&mut self.board.diff, self.board.diff_gen),
                };
                if seq != cur {
                    return;
                }
                match result {
                    Ok(files) => {
                        view.empty_text = "No changes".into();
                        view.set(files, keep_position);
                    }
                    Err(e) => view.clear(&e),
                }
            }
            Msg::Worktrees(r) => {
                self.worktrees_loading = false;
                match r {
                    Ok(w) => {
                        self.worktrees = w;
                        self.worktree_nav.clamp(self.worktrees.len());
                    }
                    Err(e) => self.toast_warn(e),
                }
            }
            Msg::Board(r) => self.on_board_loaded(r),
            Msg::BoardData(r) => self.on_board_data(r),
            Msg::Progress(p) => {
                if let Some(r) = &mut self.running {
                    r.progress = Some(p);
                }
            }
            Msg::OpDone { label, tag, result } => {
                self.running = None;
                self.on_op_done(label, tag, result);
                self.refresh_all();
                self.force_diff_reload();
            }
            Msg::Prompt(p) => {
                self.prompts.push_back(p);
                self.next_prompt();
            }
        }
    }

    fn relayout_log(&mut self) {
        let graph = git_core::graph::layout_commits(&self.log.commits);
        let head_oid = match self.head() {
            Some(HeadState::Branch(b)) => self
                .snap
                .as_ref()
                .and_then(|s| s.refs.branches.iter().find(|x| &x.name == b))
                .map(|x| x.oid.clone()),
            Some(HeadState::Detached(o)) => Some(o.clone()),
            _ => None,
        };
        self.log.cells = graph
            .rows
            .iter()
            .zip(&self.log.commits)
            .map(|(row, c)| {
                let kind = if head_oid.as_ref() == Some(&c.oid) {
                    NodeKind::Head
                } else if c.is_merge() {
                    NodeKind::Merge
                } else {
                    NodeKind::Commit
                };
                render_row(row, kind)
            })
            .collect();
    }

    fn next_prompt(&mut self) {
        if self.modal.is_some() {
            return;
        }
        if let Some(p) = self.prompts.pop_front() {
            let input = match p.request.kind {
                git_core::askpass::AskpassKind::Password
                | git_core::askpass::AskpassKind::Passphrase => LineInput::secret(),
                _ => LineInput::default(),
            };
            self.modal = Some(Modal::Askpass { prompt: p, input });
        }
    }

    // ---------------------------------------------------------- selections

    pub fn selected_commit(&self) -> Option<&Commit> {
        self.log.commits.get(self.log.nav.cursor)
    }

    fn update_details(&mut self, force: bool) {
        let Some(c) = self.selected_commit() else {
            self.log.details.clear("No commits");
            self.log.details_oid = None;
            return;
        };
        if !force && self.log.details_oid.as_ref() == Some(&c.oid) {
            return;
        }
        let oid = c.oid.clone();
        self.log.details_oid = Some(oid.clone());
        self.log.details_gen += 1;
        let seq = self.log.details_gen;
        let repo = self.repo.clone();
        jobs::spawn(&self.tx, move || Msg::Details {
            seq,
            result: load::commit(&repo, oid.as_str()),
        });
    }

    pub fn selected_status(&self) -> Option<(Section, &StatusEntry)> {
        match self.status_rows.get(self.status_nav.cursor)? {
            StatusRow::Entry(s, e) => Some((*s, e)),
            StatusRow::Header(..) => None,
        }
    }

    fn rebuild_status(&mut self, changed: bool) {
        let Some(snap) = &self.snap else { return };
        let old = self.selected_status().map(|(s, e)| (s, e.path.clone()));
        self.status_rows = status_rows(&snap.status);
        // Keep the cursor on the same file, else the same index.
        if let Some((s, p)) = &old
            && let Some(i) = self
                .status_rows
                .iter()
                .position(|r| matches!(r, StatusRow::Entry(rs, e) if rs == s && &e.path == p))
        {
            self.status_nav.cursor = i;
        }
        self.status_nav.clamp(self.status_rows.len());
        if matches!(
            self.status_rows.get(self.status_nav.cursor),
            Some(StatusRow::Header(..))
        ) {
            self.status_move(1);
        }
        self.update_status_diff(changed);
    }

    fn update_status_diff(&mut self, force: bool) {
        let key = self.selected_status().map(|(s, e)| (s, e.path.clone()));
        if !force && key == self.status_diff_key {
            return;
        }
        let keep = key == self.status_diff_key;
        self.status_diff_key = key.clone();
        self.status_gen += 1;
        let Some((section, path)) = key else {
            let clean = self.snap.as_ref().is_some_and(|s| s.status.is_clean());
            self.status_diff.clear(if clean {
                "Working tree clean"
            } else {
                "Select a file"
            });
            return;
        };
        let seq = self.status_gen;
        let repo = self.repo.clone();
        jobs::spawn(&self.tx, move || {
            let paths = [path];
            let opts = load::diff_options();
            let result = match section {
                Section::Staged => git_core::diff::diff_staged(&repo, &paths, &opts),
                Section::Unstaged | Section::Conflicts => {
                    git_core::diff::diff_unstaged(&repo, &paths, &opts)
                }
            };
            Msg::Diff {
                pane: DiffPane::Status,
                seq,
                keep_position: keep,
                result: result.map_err(jobs::err_text),
            }
        });
    }

    fn rebuild_branches(&mut self, changed: bool) {
        let Some(snap) = &self.snap else { return };
        let refs = &snap.refs;
        let mut rows = vec![BranchRow::Header("Local")];
        rows.extend((0..refs.branches.len()).map(BranchRow::Local));
        for (ri, r) in refs.remotes.iter().enumerate() {
            rows.push(BranchRow::Header(Box::leak(
                format!("Remote {}", r.name).into_boxed_str(),
            )));
            rows.extend((0..r.branches.len()).map(|bi| BranchRow::Remote(ri, bi)));
        }
        if !refs.tags.is_empty() {
            rows.push(BranchRow::Header("Tags"));
            rows.extend((0..refs.tags.len()).map(BranchRow::Tag));
        }
        if changed || self.branch_rows.len() != rows.len() {
            self.branch_rows = rows;
        }
        self.branch_nav.clamp(self.branch_rows.len());
        if matches!(
            self.branch_rows.get(self.branch_nav.cursor),
            Some(BranchRow::Header(_))
        ) {
            self.branch_move(1);
        }
        self.update_branch_info(changed);
    }

    /// Full ref name and short name of the selected branch row.
    pub fn selected_ref(&self) -> Option<(BranchRow, String, String)> {
        let refs = &self.snap.as_ref()?.refs;
        let row = self.branch_rows.get(self.branch_nav.cursor)?.clone();
        let (full, short) = match &row {
            BranchRow::Header(_) => return None,
            BranchRow::Local(i) => {
                let b = refs.branches.get(*i)?;
                (b.full_name.clone(), b.name.clone())
            }
            BranchRow::Remote(r, b) => {
                let b = refs.remotes.get(*r)?.branches.get(*b)?;
                (b.full_name.clone(), b.short_name())
            }
            BranchRow::Tag(i) => {
                let t = refs.tags.get(*i)?;
                (t.full_name.clone(), t.name.clone())
            }
        };
        Some((row, full, short))
    }

    fn update_branch_info(&mut self, force: bool) {
        let key = self.selected_ref().map(|(_, f, _)| f);
        if !force && key == self.branch_key {
            return;
        }
        self.branch_key = key.clone();
        self.branch_gen += 1;
        let Some(full) = key else {
            self.branch_info.clear("");
            return;
        };
        // Show what the branch has that HEAD does not.
        let seq = self.branch_gen;
        let repo = self.repo.clone();
        let header = self.branch_header();
        self.branch_info.header = header;
        jobs::spawn(&self.tx, move || {
            let result =
                git_core::diff::diff_range(&repo, "HEAD", &full, &[], &load::diff_options());
            Msg::Diff {
                pane: DiffPane::Branch,
                seq,
                keep_position: false,
                result: result.map_err(jobs::err_text),
            }
        });
    }

    fn branch_header(&self) -> Vec<ratatui::text::Line<'static>> {
        crate::ui::branch_header(self)
    }

    pub fn selected_stash(&self) -> Option<&StashEntry> {
        self.stashes().get(self.stash_nav.cursor)
    }

    fn update_stash_diff(&mut self, force: bool) {
        self.stash_nav.clamp(self.stashes().len());
        let key = self.selected_stash().map(|s| s.oid.clone());
        if !force && key == self.stash_key {
            return;
        }
        self.stash_key = key.clone();
        self.stash_gen += 1;
        let Some(stash) = self.selected_stash() else {
            self.stash_diff.clear("No stashes");
            return;
        };
        let index = stash.index;
        let seq = self.stash_gen;
        let repo = self.repo.clone();
        jobs::spawn(&self.tx, move || Msg::Diff {
            pane: DiffPane::Stash,
            seq,
            keep_position: false,
            result: git_core::diff::diff_stash(&repo, index, &load::diff_options())
                .map_err(jobs::err_text),
        });
    }

    fn force_diff_reload(&mut self) {
        self.update_details(true);
        self.update_status_diff(true);
        self.update_stash_diff(true);
        self.update_branch_info(true);
    }

    // ---------------------------------------------------------- operations

    /// Runs a write on a worker thread. One at a time.
    pub fn run(
        &mut self,
        label: impl Into<String>,
        tag: OpTag,
        undoable: bool,
        f: impl FnOnce(&OpCtx) -> OpResult + Send + 'static,
    ) {
        let label = label.into();
        if let Some(r) = &self.running {
            self.toast_warn(format!("Wait: {} is still running", r.label));
            return;
        }
        self.running = Some(Running {
            label: label.clone(),
            progress: None,
            started: Instant::now(),
        });
        let ctx = OpCtx::new(self.repo.clone(), self.net.clone(), self.tx.clone());
        jobs::spawn(&self.tx, move || {
            let pending = if undoable {
                git_core::undo::Journal::open(&ctx.repo)
                    .and_then(|j| j.begin(&ctx.repo, &label))
                    .ok()
            } else {
                None
            };
            let result = f(&ctx);
            if let Some(p) = pending {
                let _ = p.finish(&ctx.repo);
            }
            Msg::OpDone { label, tag, result }
        });
    }

    fn on_op_done(&mut self, label: String, tag: OpTag, result: OpResult) {
        match result {
            Ok(ok) => {
                if ok.conflicts {
                    self.toast_warn(ok.message);
                    self.tab = Tab::Status;
                    self.focus = Focus::List;
                } else if !ok.message.is_empty() {
                    self.toast(ok.message);
                }
            }
            Err(e) => match (tag, &e.network) {
                (OpTag::Push, Some(NetworkErrorKind::Rejected(reason)))
                    if reason.contains("fast-forward") || reason.contains("fetch first") =>
                {
                    self.push_rejected(e.text.clone())
                }
                (_, Some(NetworkErrorKind::AuthFailed)) => {
                    self.modal = Some(Modal::error(
                        format!("{label}: sign-in failed"),
                        format!(
                            "{}\n\nCheck your SSH key or credential helper, then try again.",
                            e.text
                        ),
                    ))
                }
                _ => self.modal = Some(Modal::error(format!("{label} failed"), e.text)),
            },
        }
    }

    pub fn toast(&mut self, text: impl Into<String>) {
        self.toast = Some(Toast {
            text: text.into(),
            warn: false,
            at: Instant::now(),
        });
    }

    pub fn toast_warn(&mut self, text: impl Into<String>) {
        self.toast = Some(Toast {
            text: text.into(),
            warn: true,
            at: Instant::now(),
        });
    }

    fn outcome(o: OpOutcome, done: &str) -> OpOk {
        match o {
            OpOutcome::Completed => OpOk::msg(done),
            OpOutcome::Conflicts(paths) => OpOk {
                message: format!(
                    "Stopped: conflicts in {} file(s). Fix them, then O to continue",
                    paths.len()
                ),
                conflicts: true,
            },
            OpOutcome::Stopped { reason } => OpOk {
                message: format!("Stopped: {reason}"),
                conflicts: true,
            },
        }
    }

    // ------------------------------------------------------------- network

    pub fn fetch(&mut self) {
        self.run("Fetch", OpTag::Other, false, |ctx| {
            let opts = FetchOptions {
                remote: None,
                prune: true,
                tags: false,
            };
            git_core::remote::fetch(&ctx.repo, &opts, &ctx.net, &mut ctx.progress())?;
            Ok(OpOk::msg("Fetched all remotes"))
        });
    }

    pub fn pull(&mut self) {
        let Some(branch) = self.head_branch() else {
            self.toast_warn("Pull needs a checked-out branch");
            return;
        };
        let has_upstream = self.snap.as_ref().is_some_and(|s| {
            s.refs
                .branches
                .iter()
                .any(|b| b.name == branch && b.upstream.is_some() && !b.upstream_gone)
        });
        if !has_upstream {
            self.toast_warn(format!(
                "{branch} has no upstream. Set one on the Branches tab (u)"
            ));
            return;
        }
        self.run(format!("Pull {branch}"), OpTag::Pull, true, |ctx| {
            let mode = pull_mode(&ctx.repo);
            git_core::remote::pull(&ctx.repo, mode, &ctx.net, &mut ctx.progress())?;
            Ok(OpOk::msg("Pulled"))
        });
    }

    pub fn push(&mut self, force_with_lease: Option<Oid>) {
        let Some(branch) = self.head_branch() else {
            self.toast_warn("Push needs a checked-out branch");
            return;
        };
        let snap_branch = self
            .snap
            .as_ref()
            .and_then(|s| s.refs.branches.iter().find(|b| b.name == branch).cloned());
        let set_upstream = snap_branch
            .as_ref()
            .is_none_or(|b| b.upstream.is_none() || b.upstream_gone);
        let label = if force_with_lease.is_some() {
            format!("Force push {branch}")
        } else {
            format!("Push {branch}")
        };
        self.run(label, OpTag::Push, false, move |ctx| {
            let opts = PushOptions {
                set_upstream,
                force_with_lease,
                ..PushOptions::default()
            };
            git_core::remote::push(&ctx.repo, &opts, &ctx.net, &mut ctx.progress())?;
            Ok(OpOk::msg(if set_upstream {
                format!("Pushed {branch} and set its upstream")
            } else {
                format!("Pushed {branch}")
            }))
        });
    }

    fn push_rejected(&mut self, text: String) {
        let lease = self.snap.as_ref().and_then(|s| {
            let b = s.refs.head_branch()?;
            s.refs.upstream_of(b).map(|r| r.oid.clone())
        });
        let mut items = vec![MenuItem::new(
            'p',
            "Pull first, then push again",
            |app: &mut App| app.pull(),
        )];
        if let Some(oid) = lease {
            items.push(MenuItem::new(
                'f',
                format!(
                    "Force push (with lease: only if the remote is still at {})",
                    oid.short()
                ),
                move |app: &mut App| app.push(Some(oid)),
            ));
        }
        let first = text
            .lines()
            .find(|l| l.contains("rejected"))
            .unwrap_or("")
            .trim()
            .to_string();
        self.modal = Some(Modal::menu(
            format!("Push rejected: the remote has commits you don't have. {first}"),
            items,
        ));
    }

    // ------------------------------------------------------------- commits

    pub fn open_commit(&mut self, amend: bool) {
        let staged = self.snap.as_ref().map_or(0, |s| s.status.staged().len());
        let changed = self.snap.as_ref().is_some_and(|s| !s.status.is_clean());
        if !amend && staged == 0 && !changed {
            self.toast_warn("Nothing to commit");
            return;
        }
        if self
            .snap
            .as_ref()
            .is_some_and(|s| !s.status.conflicted().is_empty())
        {
            self.toast_warn("Resolve the conflicts first (Status tab: o / t / M)");
            return;
        }
        let (summary, description) = if amend {
            let msg = git_core::commit::head_message(&self.repo)
                .ok()
                .flatten()
                .unwrap_or_default();
            split_message(&msg)
        } else if let Some(d) = self.commit_draft.take() {
            d
        } else {
            let msg = git_core::commit::prefill_message(&self.repo)
                .ok()
                .flatten()
                .unwrap_or_default();
            split_message(&msg)
        };
        self.modal = Some(Modal::Commit(Box::new(CommitEditor {
            summary: LineInput::new(summary),
            description: TextArea::new(&description),
            amend,
            stage_all: !amend && staged == 0,
            field: CommitField::Summary,
        })));
    }

    fn submit_commit(&mut self, ed: CommitEditor) {
        let summary = ed.summary.text.trim().to_string();
        if summary.is_empty() {
            self.toast_warn("Write a summary first");
            self.modal = Some(Modal::Commit(Box::new(ed)));
            return;
        }
        let opts = git_core::commit::CommitOptions {
            summary: summary.clone(),
            description: ed.description.text(),
            amend: ed.amend,
            stage_all: ed.stage_all,
            ..Default::default()
        };
        if !ed.amend {
            // Kept until the commit succeeds, so a failing hook loses nothing.
            self.commit_draft = Some((ed.summary.text.clone(), ed.description.text()));
        }
        let label = if ed.amend { "Amend commit" } else { "Commit" };
        self.run(label, OpTag::Other, true, move |ctx| {
            let oid = git_core::commit::commit(&ctx.repo, &opts)?;
            Ok(OpOk::msg(format!("{} {}", oid.short(), summary)))
        });
    }

    // ------------------------------------------------------------- input

    pub fn handle_event(&mut self, ev: Event) {
        match ev {
            Event::Key(k) if k.kind != KeyEventKind::Release => self.handle_key(k),
            Event::Paste(s) => self.handle_paste(&s),
            Event::Mouse(m) => match m.kind {
                MouseEventKind::ScrollDown => self.scroll_wheel(3),
                MouseEventKind::ScrollUp => self.scroll_wheel(-3),
                _ => {}
            },
            Event::FocusGained => {
                // The Fuji app's theme (or the OS appearance) may have changed.
                crate::themes::refresh();
                self.refresh_all();
            }
            _ => {}
        }
    }

    fn handle_paste(&mut self, s: &str) {
        match &mut self.modal {
            Some(Modal::Input { input, .. }) | Some(Modal::Askpass { input, .. }) => {
                input.insert_str(s)
            }
            Some(Modal::Commit(ed)) => match ed.field {
                CommitField::Summary => {
                    let mut lines = s.splitn(2, '\n');
                    ed.summary.insert_str(lines.next().unwrap_or(""));
                    if let Some(rest) = lines.next() {
                        ed.field = CommitField::Description;
                        ed.description.insert_str(rest.trim_start_matches('\n'));
                    }
                }
                CommitField::Description => ed.description.insert_str(s),
            },
            _ => {}
        }
    }

    fn scroll_wheel(&mut self, delta: isize) {
        if self.modal.is_some() {
            return;
        }
        if self.focus == Focus::Diff {
            if let Some(d) = self.current_diff_mut() {
                d.move_by(delta);
            }
        } else {
            self.move_list(delta);
        }
    }

    pub fn current_diff_mut(&mut self) -> Option<&mut DiffView> {
        match self.tab {
            Tab::Log => Some(&mut self.log.details),
            Tab::Status => Some(&mut self.status_diff),
            Tab::Branches => Some(&mut self.branch_info),
            Tab::Stash => Some(&mut self.stash_diff),
            Tab::Worktrees => None,
            Tab::Board => Some(&mut self.board.diff),
        }
    }

    pub fn handle_key(&mut self, key: KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if ctrl
            && key.code == KeyCode::Char('c')
            && self.modal.as_ref().is_none_or(|m| !m.takes_text())
        {
            self.quit = true;
            return;
        }
        if self.modal.is_some() {
            self.handle_modal_key(key);
            if self.modal.is_none() {
                self.next_prompt();
            }
            return;
        }
        if self.focus == Focus::Diff && self.handle_diff_key(key) {
            return;
        }
        if self.focus == Focus::List && self.handle_list_key(key) {
            return;
        }
        self.handle_global_key(key);
    }

    fn handle_global_key(&mut self, key: KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Char('q') => self.quit = true,
            KeyCode::Char('?') => self.modal = Some(Modal::Help { scroll: 0 }),
            KeyCode::Char(c @ '1'..='6') => {
                let t = Tab::ALL[(c as u8 - b'1') as usize];
                self.set_tab(t);
            }
            KeyCode::Tab | KeyCode::BackTab => {
                if self.tab.has_diff() {
                    self.focus = if self.focus == Focus::List {
                        Focus::Diff
                    } else {
                        Focus::List
                    };
                }
            }
            KeyCode::Char('l') if ctrl => {
                self.refresh_all();
                self.force_diff_reload();
            }
            KeyCode::Char('f') => self.fetch(),
            KeyCode::Char('p') => self.pull(),
            KeyCode::Char('P') => self.push(None),
            KeyCode::Char('c') => self.open_commit(false),
            KeyCode::Char('C') => self.open_commit(true),
            KeyCode::Char('z') => self.undo(),
            KeyCode::Char('Z') => self.redo(),
            KeyCode::Char('O') => self.op_menu(),
            KeyCode::Char('T') => self.open_themes(),
            KeyCode::Esc => {
                if self.focus == Focus::Diff {
                    self.focus = Focus::List;
                }
            }
            _ => {}
        }
    }

    pub fn set_tab(&mut self, t: Tab) {
        self.tab = t;
        if !t.has_diff() {
            self.focus = Focus::List;
        }
        if t == Tab::Worktrees {
            self.reload_worktrees();
        }
        if t == Tab::Board {
            self.reload_board();
        }
    }

    fn undo(&mut self) {
        let Some(label) = self.snap.as_ref().and_then(|s| s.undo.clone()) else {
            self.toast_warn("Nothing to undo");
            return;
        };
        self.modal = Some(Modal::confirm(
            "Undo",
            format!(
                "Undo “{label}”? Branches, HEAD and stashes go back to how they were before it."
            ),
            "Undo",
            |app: &mut App| {
                app.run("Undo", OpTag::Other, false, |ctx| {
                    let mut j = git_core::undo::Journal::open(&ctx.repo)?;
                    let l = j.undo(&ctx.repo)?;
                    Ok(OpOk::msg(format!("Undid {l}")))
                })
            },
        ));
    }

    fn redo(&mut self) {
        if self.snap.as_ref().and_then(|s| s.redo.as_ref()).is_none() {
            self.toast_warn("Nothing to redo");
            return;
        }
        self.run("Redo", OpTag::Other, false, |ctx| {
            let mut j = git_core::undo::Journal::open(&ctx.repo)?;
            let l = j.redo(&ctx.repo)?;
            Ok(OpOk::msg(format!("Redid {l}")))
        });
    }

    fn op_menu(&mut self) {
        let Some(state) = self.op_state() else {
            self.toast("No merge, rebase, cherry-pick or revert in progress");
            return;
        };
        let name = crate::ui::op_name(state);
        let mut items = vec![MenuItem::new('c', "Continue", |app: &mut App| {
            app.run("Continue", OpTag::Other, true, |ctx| {
                Ok(App::outcome(
                    git_core::ops::continue_op(&ctx.repo)?,
                    "Continued",
                ))
            })
        })];
        if !matches!(state, OpState::Merge { .. }) {
            items.push(MenuItem::new('s', "Skip this commit", |app: &mut App| {
                app.run("Skip", OpTag::Other, true, |ctx| {
                    Ok(App::outcome(git_core::ops::skip_op(&ctx.repo)?, "Skipped"))
                })
            }));
        }
        items.push(MenuItem::new(
            'a',
            format!("Abort the {name}"),
            |app: &mut App| {
                app.run("Abort", OpTag::Other, false, |ctx| {
                    git_core::ops::abort_op(&ctx.repo)?;
                    Ok(OpOk::msg("Aborted"))
                })
            },
        ));
        self.modal = Some(Modal::menu(
            format!("{} in progress", capitalize(name)),
            items,
        ));
    }

    pub fn list_len(&self) -> usize {
        match self.tab {
            Tab::Log => self.log.commits.len(),
            Tab::Status => self.status_rows.len(),
            Tab::Branches => self.branch_rows.len(),
            Tab::Stash => self.stashes().len(),
            Tab::Worktrees => self.worktrees.len(),
            Tab::Board => self.board.lines.len(),
        }
    }

    pub fn move_list(&mut self, delta: isize) {
        match self.tab {
            Tab::Log => {
                let n = self.log.commits.len();
                if n == 0 {
                    return;
                }
                self.log.nav.cursor =
                    (self.log.nav.cursor as isize + delta).clamp(0, n as isize - 1) as usize;
                if self.log.nav.cursor + 50 > n {
                    self.load_more_log();
                }
                self.update_details(false);
            }
            Tab::Status => {
                self.status_move(delta);
                self.update_status_diff(false);
            }
            Tab::Branches => {
                self.branch_move(delta);
                self.update_branch_info(false);
            }
            Tab::Stash => {
                let n = self.stashes().len();
                if n > 0 {
                    self.stash_nav.cursor =
                        (self.stash_nav.cursor as isize + delta).clamp(0, n as isize - 1) as usize;
                }
                self.update_stash_diff(false);
            }
            Tab::Worktrees => {
                let n = self.worktrees.len();
                if n > 0 {
                    self.worktree_nav.cursor = (self.worktree_nav.cursor as isize + delta)
                        .clamp(0, n as isize - 1)
                        as usize;
                }
            }
            Tab::Board => {
                self.board.move_by(delta);
                self.update_board_diff(false);
            }
        }
    }

    /// Moves over status rows, skipping section headers.
    fn status_move(&mut self, delta: isize) {
        let n = self.status_rows.len();
        let is_entry =
            |i: usize, rows: &[StatusRow]| matches!(rows.get(i), Some(StatusRow::Entry(..)));
        if !(0..n).any(|i| is_entry(i, &self.status_rows)) {
            self.status_nav.cursor = 0;
            return;
        }
        let mut target =
            (self.status_nav.cursor as isize + delta).clamp(0, n as isize - 1) as usize;
        let step: isize = if delta >= 0 { 1 } else { -1 };
        while !is_entry(target, &self.status_rows) {
            let next = target as isize + step;
            if next < 0 || next >= n as isize {
                // Ran off the end: search the other way.
                let back = (0..n)
                    .rev()
                    .find(|&i| is_entry(i, &self.status_rows) && (step > 0 || i >= target));
                let fwd = (0..n).find(|&i| is_entry(i, &self.status_rows));
                target = if step > 0 {
                    back.unwrap_or(0)
                } else {
                    fwd.unwrap_or(0)
                };
                break;
            }
            target = next as usize;
        }
        self.status_nav.cursor = target;
    }

    fn branch_move(&mut self, delta: isize) {
        let n = self.branch_rows.len();
        let is_item = |i: usize, rows: &[BranchRow]| {
            !matches!(rows.get(i), Some(BranchRow::Header(_)) | None)
        };
        if !(0..n).any(|i| is_item(i, &self.branch_rows)) {
            return;
        }
        let step: isize = if delta >= 0 { 1 } else { -1 };
        let mut target = (self.branch_nav.cursor as isize + delta).clamp(0, n as isize - 1);
        while !is_item(target as usize, &self.branch_rows) {
            target += step;
            if target < 0 || target >= n as isize {
                target = (0..n).find(|&i| is_item(i, &self.branch_rows)).unwrap_or(0) as isize;
                break;
            }
        }
        self.branch_nav.cursor = target as usize;
    }

    fn handle_list_key(&mut self, key: KeyEvent) -> bool {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let page = self.list_height.max(2) as isize - 1;
        match key.code {
            KeyCode::Char('j') | KeyCode::Down => self.move_list(1),
            KeyCode::Char('k') | KeyCode::Up => self.move_list(-1),
            KeyCode::Char('d') if ctrl => self.move_list(page / 2),
            KeyCode::Char('u') if ctrl => self.move_list(-page / 2),
            KeyCode::PageDown => self.move_list(page),
            KeyCode::PageUp => self.move_list(-page),
            KeyCode::Char('g') | KeyCode::Home if self.tab != Tab::Stash => {
                self.move_list(-(self.list_len() as isize))
            }
            KeyCode::Home => self.move_list(-(self.list_len() as isize)),
            KeyCode::Char('G') | KeyCode::End => self.move_list(self.list_len() as isize),
            _ => {
                return match self.tab {
                    Tab::Log => self.log_key(key),
                    Tab::Status => self.status_key(key),
                    Tab::Branches => self.branches_key(key),
                    Tab::Stash => self.stash_key(key),
                    Tab::Worktrees => self.worktrees_key(key),
                    Tab::Board => self.board_key(key),
                };
            }
        }
        true
    }

    fn handle_diff_key(&mut self, key: KeyEvent) -> bool {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let page = self.diff_height.max(2) as isize - 1;
        let tab = self.tab;
        let Some(d) = self.current_diff_mut() else {
            return false;
        };
        match key.code {
            KeyCode::Char('j') | KeyCode::Down => d.move_by(1),
            KeyCode::Char('k') | KeyCode::Up => d.move_by(-1),
            KeyCode::Char('d') if ctrl => d.move_by(page / 2),
            KeyCode::Char('u') if ctrl => d.move_by(-page / 2),
            KeyCode::PageDown | KeyCode::Char(' ') if tab != Tab::Status => d.move_by(page),
            KeyCode::PageDown => d.move_by(page),
            KeyCode::PageUp => d.move_by(-page),
            KeyCode::Char('g') | KeyCode::Home => d.to_top(),
            KeyCode::Char('G') | KeyCode::End => d.to_bottom(),
            KeyCode::Char(']') => d.next_hunk(true),
            KeyCode::Char('[') => d.next_hunk(false),
            KeyCode::Char('}') => d.next_file(true),
            KeyCode::Char('{') => d.next_file(false),
            KeyCode::Esc if d.anchor.is_some() => d.anchor = None,
            KeyCode::Char('v') if tab == Tab::Status => {
                d.anchor = if d.anchor.is_some() {
                    None
                } else {
                    Some(d.cursor)
                };
            }
            KeyCode::Char(' ') | KeyCode::Enter if tab == Tab::Status => self.stage_selection(),
            KeyCode::Char('d') if tab == Tab::Status => self.discard_selection(),
            _ => return false,
        }
        true
    }

    // ------------------------------------------------------------------ log

    fn log_key(&mut self, key: KeyEvent) -> bool {
        match key.code {
            KeyCode::Enter => self.focus = Focus::Diff,
            KeyCode::Char('/') => {
                let current = self.log.filter.clone().unwrap_or_default();
                self.modal = Some(Modal::input(
                    "Search commits",
                    "message, author or sha · empty clears",
                    current,
                    |app: &mut App, text: String| {
                        let t = text.trim().to_string();
                        app.log.filter = (!t.is_empty()).then_some(t);
                        app.log.nav = Nav::default();
                        app.log.complete = false;
                        app.reload_log();
                    },
                ));
            }
            KeyCode::Esc if self.log.filter.is_some() => {
                self.log.filter = None;
                self.log.nav = Nav::default();
                self.reload_log();
            }
            KeyCode::Char('y') => {
                if let Some(c) = self.selected_commit() {
                    let sha = c.oid.0.clone();
                    self.toast(format!("Copied {}", &sha[..sha.len().min(12)]));
                    self.clipboard = Some(sha);
                }
            }
            KeyCode::Char('o') => self.checkout_commit_menu(),
            KeyCode::Char('b') => {
                if let Some(c) = self.selected_commit() {
                    let oid = c.oid.clone();
                    self.new_branch_prompt(oid.0.clone(), format!("New branch at {}", oid.short()));
                }
            }
            KeyCode::Char('t') => {
                if let Some(c) = self.selected_commit() {
                    let oid = c.oid.clone();
                    self.modal = Some(Modal::input(
                        format!("New tag at {}", oid.short()),
                        "tag name",
                        "",
                        move |app: &mut App, name: String| {
                            let name = name.trim().to_string();
                            if name.is_empty() {
                                return;
                            }
                            app.run(
                                format!("Create tag {name}"),
                                OpTag::Other,
                                true,
                                move |ctx| {
                                    git_core::branch::create_tag(
                                        &ctx.repo,
                                        &name,
                                        oid.as_str(),
                                        None,
                                    )?;
                                    Ok(OpOk::msg(format!("Tagged {name}")))
                                },
                            );
                        },
                    ));
                }
            }
            KeyCode::Char('m') => {
                if let Some(c) = self.selected_commit() {
                    let target = commit_ref_name(c);
                    self.merge_menu(target);
                }
            }
            KeyCode::Char('r') => {
                if let Some(c) = self.selected_commit() {
                    let target = commit_ref_name(c);
                    self.rebase_confirm(target);
                }
            }
            KeyCode::Char('x') => {
                if let Some(c) = self.selected_commit() {
                    let (oid, subject) = (c.oid.clone(), c.subject.clone());
                    let into = self.head_label();
                    self.modal = Some(Modal::confirm(
                        "Cherry-pick",
                        format!("Copy {} “{}” onto {into}?", oid.short(), subject),
                        "Cherry-pick",
                        move |app: &mut App| {
                            app.run("Cherry-pick", OpTag::Other, true, move |ctx| {
                                Ok(App::outcome(
                                    git_core::branch::cherry_pick(&ctx.repo, &[oid])?,
                                    "Cherry-picked",
                                ))
                            })
                        },
                    ));
                }
            }
            KeyCode::Char('v') => {
                if let Some(c) = self.selected_commit() {
                    let (oid, subject) = (c.oid.clone(), c.subject.clone());
                    self.modal = Some(Modal::confirm(
                        "Revert",
                        format!(
                            "Make a new commit that undoes {} “{}”?",
                            oid.short(),
                            subject
                        ),
                        "Revert",
                        move |app: &mut App| {
                            app.run("Revert", OpTag::Other, true, move |ctx| {
                                Ok(App::outcome(
                                    git_core::branch::revert(&ctx.repo, &[oid])?,
                                    "Reverted",
                                ))
                            })
                        },
                    ));
                }
            }
            KeyCode::Char('X') => self.reset_menu(),
            _ => return false,
        }
        true
    }

    pub fn head_label(&self) -> String {
        match self.head() {
            Some(HeadState::Branch(b)) | Some(HeadState::Unborn(b)) => b.clone(),
            Some(HeadState::Detached(o)) => format!("detached HEAD {}", o.short()),
            None => "HEAD".into(),
        }
    }

    fn checkout_commit_menu(&mut self) {
        let Some(c) = self.selected_commit() else {
            return;
        };
        let oid = c.oid.clone();
        let mut items = Vec::new();
        let mut key = b'1';
        for r in &c.refs {
            if r.kind == git_core::log::RefKind::LocalBranch && key <= b'9' {
                let name = r.name.clone();
                items.push(MenuItem::new(
                    key as char,
                    format!("Branch {name}"),
                    move |app: &mut App| app.checkout_branch(name),
                ));
                key += 1;
            }
        }
        for r in &c.refs {
            if r.kind == git_core::log::RefKind::RemoteBranch && key <= b'9' {
                let name = r.name.clone();
                items.push(MenuItem::new(
                    key as char,
                    format!("New local branch tracking {name}"),
                    move |app: &mut App| app.checkout_remote(name),
                ));
                key += 1;
            }
        }
        let o2 = oid.clone();
        items.push(MenuItem::new(
            'd',
            format!("Detached HEAD at {}", oid.short()),
            move |app: &mut App| {
                app.run(
                    format!("Check out {}", o2.short()),
                    OpTag::Other,
                    true,
                    move |ctx| {
                        git_core::branch::checkout_detached(&ctx.repo, o2.as_str())?;
                        Ok(OpOk::msg(format!("HEAD is now at {}", o2.short())))
                    },
                )
            },
        ));
        if items.len() == 1 {
            let only = items.pop().unwrap();
            (only.then)(self);
        } else {
            self.modal = Some(Modal::menu(format!("Check out {}", oid.short()), items));
        }
    }

    pub fn checkout_branch(&mut self, name: String) {
        self.run(
            format!("Check out {name}"),
            OpTag::Other,
            true,
            move |ctx| {
                git_core::branch::checkout_branch(&ctx.repo, &name)?;
                Ok(OpOk::msg(format!("On {name}")))
            },
        );
    }

    fn checkout_remote(&mut self, remote_branch: String) {
        self.run(
            format!("Check out {remote_branch}"),
            OpTag::Other,
            true,
            move |ctx| {
                let local = git_core::branch::checkout_remote_branch(&ctx.repo, &remote_branch)?;
                Ok(OpOk::msg(format!("On {local}, tracking {remote_branch}")))
            },
        );
    }

    fn new_branch_prompt(&mut self, start: String, title: String) {
        self.modal = Some(Modal::input(
            title,
            "branch name · checked out after",
            "",
            move |app: &mut App, name: String| {
                let name = name.trim().to_string();
                if name.is_empty() {
                    return;
                }
                if let Err(e) = git_core::branch::validate_branch_name(&app.repo, &name) {
                    app.modal = Some(Modal::error("Invalid branch name", jobs::err_text(e)));
                    return;
                }
                app.run(
                    format!("Create branch {name}"),
                    OpTag::Other,
                    true,
                    move |ctx| {
                        git_core::branch::create(&ctx.repo, &name, Some(&start), true)?;
                        Ok(OpOk::msg(format!("On new branch {name}")))
                    },
                );
            },
        ));
    }

    fn merge_menu(&mut self, source: String) {
        let Some(into) = self.head_branch() else {
            self.toast_warn("Check out a branch to merge into");
            return;
        };
        let item = |key: char, label: &str, mode: MergeMode, source: &str| {
            let source = source.to_string();
            MenuItem::new(key, label, move |app: &mut App| {
                app.run(format!("Merge {source}"), OpTag::Other, true, move |ctx| {
                    let opts = MergeOptions {
                        mode,
                        message: None,
                    };
                    Ok(App::outcome(
                        git_core::ops::merge(&ctx.repo, &source, &opts)?,
                        "Merged",
                    ))
                })
            })
        };
        self.modal = Some(Modal::menu(
            format!("Merge {source} into {into}"),
            vec![
                item(
                    'm',
                    "Merge (fast-forward when possible)",
                    MergeMode::Default,
                    &source,
                ),
                item(
                    'n',
                    "Merge commit always (--no-ff)",
                    MergeMode::NoFf,
                    &source,
                ),
                item('f', "Fast-forward only", MergeMode::FfOnly, &source),
                item(
                    's',
                    "Squash (stage changes, commit yourself)",
                    MergeMode::Squash,
                    &source,
                ),
            ],
        ));
    }

    fn rebase_confirm(&mut self, onto: String) {
        let Some(branch) = self.head_branch() else {
            self.toast_warn("Check out a branch to rebase");
            return;
        };
        self.modal = Some(Modal::confirm(
            "Rebase",
            format!(
                "Replay the commits of {branch} on top of {onto}? Commits get new ids; pushed commits will need a force push."
            ),
            "Rebase",
            move |app: &mut App| {
                app.run(
                    format!("Rebase onto {onto}"),
                    OpTag::Other,
                    true,
                    move |ctx| {
                        Ok(App::outcome(
                            git_core::ops::rebase(&ctx.repo, &onto)?,
                            "Rebased",
                        ))
                    },
                )
            },
        ));
    }

    fn reset_menu(&mut self) {
        let Some(c) = self.selected_commit() else {
            return;
        };
        let oid = c.oid.clone();
        let branch = self.head_label();
        let item = |key: char, label: &str, mode: ResetMode, oid: &Oid| {
            let oid = oid.clone();
            MenuItem::new(key, label, move |app: &mut App| {
                let run = move |app: &mut App| {
                    app.run(
                        format!("Reset to {}", oid.short()),
                        OpTag::Other,
                        true,
                        move |ctx| {
                            git_core::branch::reset(&ctx.repo, oid.as_str(), mode)?;
                            Ok(OpOk::msg(format!("Reset to {}", oid.short())))
                        },
                    )
                };
                if mode == ResetMode::Hard {
                    app.modal = Some(Modal::confirm(
                        "Hard reset",
                        "Uncommitted changes in tracked files are lost. Commits stay recoverable with z (undo).",
                        "Reset",
                        run,
                    ));
                } else {
                    run(app);
                }
            })
        };
        self.modal = Some(Modal::menu(
            format!("Reset {branch} to {}", oid.short()),
            vec![
                item('s', "Soft: keep changes staged", ResetMode::Soft, &oid),
                item('m', "Mixed: keep changes unstaged", ResetMode::Mixed, &oid),
                item('h', "Hard: discard changes", ResetMode::Hard, &oid),
            ],
        ));
    }

    // --------------------------------------------------------------- status

    fn status_key(&mut self, key: KeyEvent) -> bool {
        match key.code {
            KeyCode::Char(' ') | KeyCode::Enter => self.toggle_stage_file(),
            KeyCode::Right | KeyCode::Char('l') => self.focus = Focus::Diff,
            KeyCode::Char('a') => self.run("Stage all", OpTag::Other, false, |ctx| {
                git_core::stage::stage_all(&ctx.repo)?;
                Ok(OpOk::default())
            }),
            KeyCode::Char('A') => self.run("Unstage all", OpTag::Other, false, |ctx| {
                git_core::stage::unstage_all(&ctx.repo)?;
                Ok(OpOk::default())
            }),
            KeyCode::Char('d') => self.discard_file(),
            KeyCode::Char('s') => self.stash_prompt(),
            KeyCode::Char('o') | KeyCode::Char('t') | KeyCode::Char('M') => {
                let Some((Section::Conflicts, e)) = self.selected_status() else {
                    self.toast_warn("Select a conflicted file");
                    return true;
                };
                let path = e.path.clone();
                let which = match key.code {
                    KeyCode::Char('o') => 0,
                    KeyCode::Char('t') => 1,
                    _ => 2,
                };
                self.run("Resolve conflict", OpTag::Other, false, move |ctx| {
                    match which {
                        0 => conflict::take_ours(&ctx.repo, &path)?,
                        1 => conflict::take_theirs(&ctx.repo, &path)?,
                        _ => {
                            let left = conflict::mark_resolved_checked(&ctx.repo, std::slice::from_ref(&path))?;
                            if !left.is_empty() {
                                return Err(OpError::from(format!(
                                    "{path} still has conflict markers. Edit it first, or take ours (o) / theirs (t)."
                                )));
                            }
                        }
                    }
                    Ok(OpOk::msg(format!("Resolved {path}")))
                });
            }
            _ => return false,
        }
        true
    }

    fn toggle_stage_file(&mut self) {
        let Some((section, e)) = self.selected_status() else {
            return;
        };
        let mut paths = vec![e.path.clone()];
        if let Some(o) = &e.orig_path {
            paths.push(o.clone());
        }
        match section {
            Section::Staged => self.run("Unstage", OpTag::Other, false, move |ctx| {
                git_core::stage::unstage_paths(&ctx.repo, &paths)?;
                Ok(OpOk::default())
            }),
            Section::Unstaged | Section::Conflicts => {
                self.run("Stage", OpTag::Other, false, move |ctx| {
                    git_core::stage::stage_paths(&ctx.repo, &paths)?;
                    Ok(OpOk::default())
                })
            }
        }
    }

    fn discard_file(&mut self) {
        let Some((section, e)) = self.selected_status() else {
            return;
        };
        if section != Section::Unstaged {
            self.toast_warn("Discard works on unstaged changes. Unstage first (space)");
            return;
        }
        let path = e.path.clone();
        let untracked = e.worktree == FileState::Untracked;
        let body = if untracked {
            format!("Delete the untracked file {path}? This can't be undone.")
        } else {
            format!("Throw away the unstaged changes to {path}? This can't be undone.")
        };
        self.modal = Some(Modal::confirm(
            "Discard",
            body,
            "Discard",
            move |app: &mut App| {
                app.run("Discard", OpTag::Other, false, move |ctx| {
                    let p = [path];
                    if untracked {
                        git_core::stage::delete_untracked(&ctx.repo, &p)?;
                    } else {
                        git_core::stage::discard_paths(&ctx.repo, &p)?;
                    }
                    Ok(OpOk::msg(format!("Discarded {}", p[0])))
                })
            },
        ));
    }

    fn stage_selection(&mut self) {
        let Some((section, _)) = self.selected_status() else {
            return;
        };
        let Some((fi, sel)) = self.status_diff.selection() else {
            self.toast_warn("Move into a hunk first");
            return;
        };
        let file = self.status_diff.files[fi].clone();
        self.status_diff.anchor = None;
        match section {
            Section::Staged => self.run("Unstage lines", OpTag::Other, false, move |ctx| {
                git_core::stage::unstage_lines(&ctx.repo, &file, &sel)?;
                Ok(OpOk::default())
            }),
            Section::Unstaged => self.run("Stage lines", OpTag::Other, false, move |ctx| {
                git_core::stage::stage_lines(&ctx.repo, &file, &sel)?;
                Ok(OpOk::default())
            }),
            Section::Conflicts => self.toast_warn("Resolve the conflict first"),
        }
    }

    fn discard_selection(&mut self) {
        let Some((Section::Unstaged, _)) = self.selected_status() else {
            self.toast_warn("Discard works on unstaged changes");
            return;
        };
        let Some((fi, sel)) = self.status_diff.selection() else {
            return;
        };
        let file = self.status_diff.files[fi].clone();
        self.modal = Some(Modal::confirm(
            "Discard",
            format!(
                "Throw away the picked changes in {}? This can't be undone.",
                file.path()
            ),
            "Discard",
            move |app: &mut App| {
                app.status_diff.anchor = None;
                app.run("Discard lines", OpTag::Other, false, move |ctx| {
                    git_core::stage::discard_lines(&ctx.repo, &file, &sel)?;
                    Ok(OpOk::default())
                })
            },
        ));
    }

    fn stash_prompt(&mut self) {
        if self.snap.as_ref().is_none_or(|s| s.status.is_clean()) {
            self.toast_warn("Nothing to stash");
            return;
        }
        self.modal = Some(Modal::input(
            "Stash all changes (untracked files too)",
            "message (optional)",
            "",
            |app: &mut App, msg: String| {
                app.run("Stash", OpTag::Other, true, move |ctx| {
                    let m = msg.trim();
                    let made = git_core::stash::save(
                        &ctx.repo,
                        (!m.is_empty()).then_some(m),
                        true,
                        false,
                        &[],
                    )?;
                    Ok(OpOk::msg(if made.is_some() {
                        "Stashed"
                    } else {
                        "Nothing to stash"
                    }))
                });
            },
        ));
    }

    // ------------------------------------------------------------- branches

    fn branches_key(&mut self, key: KeyEvent) -> bool {
        let Some((row, full, short)) = self.selected_ref() else {
            return false;
        };
        match key.code {
            KeyCode::Enter | KeyCode::Char('o') => match row {
                BranchRow::Local(_) => self.checkout_branch(short),
                BranchRow::Remote(..) => self.checkout_remote(short),
                BranchRow::Tag(_) => self.run(
                    format!("Check out {short}"),
                    OpTag::Other,
                    true,
                    move |ctx| {
                        git_core::branch::checkout_detached(&ctx.repo, &full)?;
                        Ok(OpOk::msg(format!("HEAD is now at {short}")))
                    },
                ),
                BranchRow::Header(_) => {}
            },
            KeyCode::Right | KeyCode::Char('l') => self.focus = Focus::Diff,
            KeyCode::Char('n') => self.new_branch_prompt(full, format!("New branch from {short}")),
            KeyCode::Char('m') => self.merge_menu(short),
            KeyCode::Char('r') => self.rebase_confirm(short),
            KeyCode::Char('R') => {
                if !matches!(row, BranchRow::Local(_)) {
                    self.toast_warn("Only local branches can be renamed");
                    return true;
                }
                self.modal = Some(Modal::input(
                    format!("Rename {short}"),
                    "new name",
                    short.clone(),
                    move |app: &mut App, new: String| {
                        let new = new.trim().to_string();
                        if new.is_empty() || new == short {
                            return;
                        }
                        app.run(format!("Rename {short}"), OpTag::Other, true, move |ctx| {
                            git_core::branch::rename(&ctx.repo, &short, &new)?;
                            Ok(OpOk::msg(format!("Renamed to {new}")))
                        });
                    },
                ));
            }
            KeyCode::Char('D') => self.delete_ref(row, short),
            KeyCode::Char('u') => {
                let BranchRow::Local(_) = row else {
                    self.toast_warn("Select a local branch");
                    return true;
                };
                let guess = self
                    .snap
                    .as_ref()
                    .and_then(|s| {
                        s.refs
                            .remotes
                            .first()
                            .map(|r| format!("{}/{short}", r.name))
                    })
                    .unwrap_or_default();
                self.modal = Some(Modal::input(
                    format!("Upstream of {short}"),
                    "remote branch, e.g. origin/main · empty removes it",
                    guess,
                    move |app: &mut App, up: String| {
                        let up = up.trim().to_string();
                        app.run("Set upstream", OpTag::Other, false, move |ctx| {
                            if up.is_empty() {
                                git_core::branch::unset_upstream(&ctx.repo, &short)?;
                                Ok(OpOk::msg(format!("{short} has no upstream now")))
                            } else {
                                git_core::branch::set_upstream(&ctx.repo, &short, &up)?;
                                Ok(OpOk::msg(format!("{short} now tracks {up}")))
                            }
                        });
                    },
                ));
            }
            _ => return false,
        }
        true
    }

    fn delete_ref(&mut self, row: BranchRow, short: String) {
        match row {
            BranchRow::Local(i) => {
                if self
                    .snap
                    .as_ref()
                    .is_some_and(|s| s.refs.branches.get(i).is_some_and(|b| b.is_head))
                {
                    self.toast_warn("Can't delete the checked-out branch");
                    return;
                }
                let name = short.clone();
                self.modal = Some(Modal::menu(
                    format!("Delete branch {short}"),
                    vec![
                        MenuItem::new('d', "Delete (only if merged)", {
                            let name = name.clone();
                            move |app: &mut App| app.delete_branch(name, false)
                        }),
                        MenuItem::new(
                            'D',
                            "Force delete (even if not merged; z undoes)",
                            move |app: &mut App| app.delete_branch(name, true),
                        ),
                    ],
                ));
            }
            BranchRow::Remote(r, b) => {
                let Some(rb) = self
                    .snap
                    .as_ref()
                    .and_then(|s| s.refs.remotes.get(r)?.branches.get(b).cloned())
                else {
                    return;
                };
                self.modal = Some(Modal::confirm(
                    "Delete remote branch",
                    format!(
                        "Delete {} on the remote {}? Everyone who uses the remote loses it.",
                        rb.name, rb.remote
                    ),
                    "Delete",
                    move |app: &mut App| {
                        app.run(
                            format!("Delete {}", rb.short_name()),
                            OpTag::Other,
                            false,
                            move |ctx| {
                                let opts = PushOptions {
                                    remote: Some(rb.remote.clone()),
                                    remote_branch: Some(rb.name.clone()),
                                    local_branch: Some(rb.name.clone()),
                                    delete: true,
                                    ..PushOptions::default()
                                };
                                git_core::remote::push(
                                    &ctx.repo,
                                    &opts,
                                    &ctx.net,
                                    &mut ctx.progress(),
                                )?;
                                Ok(OpOk::msg(format!("Deleted {}", rb.short_name())))
                            },
                        )
                    },
                ));
            }
            BranchRow::Tag(_) => {
                self.modal = Some(Modal::confirm(
                    "Delete tag",
                    format!(
                        "Delete the local tag {short}? (Tags already pushed stay on the remote.)"
                    ),
                    "Delete",
                    move |app: &mut App| {
                        app.run(
                            format!("Delete tag {short}"),
                            OpTag::Other,
                            true,
                            move |ctx| {
                                git_core::branch::delete_tag(&ctx.repo, &short)?;
                                Ok(OpOk::msg(format!("Deleted tag {short}")))
                            },
                        )
                    },
                ));
            }
            BranchRow::Header(_) => {}
        }
    }

    fn delete_branch(&mut self, name: String, force: bool) {
        self.run(
            format!("Delete branch {name}"),
            OpTag::Other,
            true,
            move |ctx| {
                git_core::branch::delete(&ctx.repo, &name, force)?;
                Ok(OpOk::msg(format!("Deleted {name}")))
            },
        );
    }

    // ---------------------------------------------------------------- stash

    fn stash_key(&mut self, key: KeyEvent) -> bool {
        if key.code == KeyCode::Char('n') {
            self.stash_prompt();
            return true;
        }
        let Some(s) = self.selected_stash() else {
            return false;
        };
        let (index, msg) = (s.index, s.message.clone());
        match key.code {
            KeyCode::Right | KeyCode::Char('l') | KeyCode::Enter => self.focus = Focus::Diff,
            KeyCode::Char(' ') => self.run("Apply stash", OpTag::Other, false, move |ctx| {
                Ok(App::outcome(
                    git_core::stash::apply(&ctx.repo, index)?,
                    "Applied stash",
                ))
            }),
            KeyCode::Char('g') => self.run("Pop stash", OpTag::Other, true, move |ctx| {
                Ok(App::outcome(
                    git_core::stash::pop(&ctx.repo, index)?,
                    "Popped stash",
                ))
            }),
            KeyCode::Char('d') => {
                self.modal = Some(Modal::confirm(
                    "Drop stash",
                    format!("Drop stash@{{{index}}} “{msg}”? z (undo) can bring it back."),
                    "Drop",
                    move |app: &mut App| {
                        app.run("Drop stash", OpTag::Other, true, move |ctx| {
                            git_core::stash::drop(&ctx.repo, index)?;
                            Ok(OpOk::msg("Dropped stash"))
                        })
                    },
                ));
            }
            KeyCode::Char('b') => {
                self.modal = Some(Modal::input(
                    "Branch from stash",
                    "new branch name",
                    "",
                    move |app: &mut App, name: String| {
                        let name = name.trim().to_string();
                        if name.is_empty() {
                            return;
                        }
                        app.run(
                            format!("Branch {name} from stash"),
                            OpTag::Other,
                            true,
                            move |ctx| {
                                Ok(App::outcome(
                                    git_core::stash::stash_branch(&ctx.repo, index, &name)?,
                                    "Stash applied on new branch",
                                ))
                            },
                        );
                    },
                ));
            }
            _ => return false,
        }
        true
    }

    // ------------------------------------------------------------ worktrees

    fn worktrees_key(&mut self, key: KeyEvent) -> bool {
        match key.code {
            KeyCode::Char('n') => {
                let parent = self
                    .repo
                    .workdir
                    .parent()
                    .map(|p| p.to_path_buf())
                    .unwrap_or_default();
                let suggestion = parent.join(format!("{}-wt", self.repo_name()));
                self.modal = Some(Modal::input(
                    "New worktree: folder",
                    "path of a new folder",
                    suggestion.display().to_string(),
                    |app: &mut App, path: String| {
                        let path = path.trim().to_string();
                        if path.is_empty() {
                            return;
                        }
                        let name = PathBuf::from(&path)
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_default();
                        app.modal = Some(Modal::input(
                            "New worktree: branch",
                            "new branch name, or an existing branch",
                            name,
                            move |app: &mut App, branch: String| {
                                let branch = branch.trim().to_string();
                                if branch.is_empty() {
                                    return;
                                }
                                let exists = app.snap.as_ref().is_some_and(|s| {
                                    s.refs.branches.iter().any(|b| b.name == branch)
                                });
                                let target = if exists {
                                    WorktreeTarget::ExistingBranch(branch.clone())
                                } else {
                                    WorktreeTarget::NewBranch {
                                        name: branch.clone(),
                                        start: None,
                                    }
                                };
                                app.run("New worktree", OpTag::Other, false, move |ctx| {
                                    let wt = git_core::worktree::add_worktree(
                                        &ctx.repo,
                                        std::path::Path::new(&path),
                                        target,
                                    )?;
                                    Ok(OpOk::msg(format!(
                                        "Worktree {} on {branch}",
                                        wt.path.display()
                                    )))
                                });
                            },
                        ));
                    },
                ));
            }
            KeyCode::Char('x') => self.run("Prune worktrees", OpTag::Other, false, |ctx| {
                git_core::worktree::prune_worktrees(&ctx.repo)?;
                Ok(OpOk::msg("Pruned"))
            }),
            _ => {
                let Some(w) = self.worktrees.get(self.worktree_nav.cursor).cloned() else {
                    return false;
                };
                match key.code {
                    KeyCode::Enter => {
                        if w.path == self.repo.workdir {
                            self.toast("Already here");
                        } else {
                            self.switch_to = Some(w.path.clone());
                        }
                    }
                    KeyCode::Char('d') => {
                        if w.is_main {
                            self.toast_warn("The main worktree can't be removed");
                            return true;
                        }
                        let p = w.path.clone();
                        let dirty = w.changed_files.unwrap_or(0) > 0;
                        let body = if dirty {
                            format!(
                                "Remove {}? It has {} changed file(s), which are lost.",
                                p.display(),
                                w.changed_files.unwrap_or(0)
                            )
                        } else {
                            format!(
                                "Remove the worktree folder {}? Its branch stays.",
                                p.display()
                            )
                        };
                        self.modal = Some(Modal::confirm(
                            "Remove worktree",
                            body,
                            "Remove",
                            move |app: &mut App| {
                                app.run("Remove worktree", OpTag::Other, false, move |ctx| {
                                    git_core::worktree::remove_worktree(&ctx.repo, &p, dirty)?;
                                    Ok(OpOk::msg(format!("Removed {}", p.display())))
                                })
                            },
                        ));
                    }
                    _ => return false,
                }
            }
        }
        true
    }

    // ---------------------------------------------------------------- modal

    fn handle_modal_key(&mut self, key: KeyEvent) {
        let Some(modal) = self.modal.take() else {
            return;
        };
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        match modal {
            Modal::Menu {
                title,
                mut items,
                mut cursor,
            } => match key.code {
                KeyCode::Esc | KeyCode::Char('q') => {}
                KeyCode::Down | KeyCode::Char('j') => {
                    cursor = (cursor + 1).min(items.len().saturating_sub(1));
                    self.modal = Some(Modal::Menu {
                        title,
                        items,
                        cursor,
                    });
                }
                KeyCode::Up | KeyCode::Char('k') => {
                    cursor = cursor.saturating_sub(1);
                    self.modal = Some(Modal::Menu {
                        title,
                        items,
                        cursor,
                    });
                }
                KeyCode::Enter => {
                    if cursor < items.len() {
                        let item = items.swap_remove(cursor);
                        (item.then)(self);
                    }
                }
                KeyCode::Char(c) => {
                    if let Some(i) = items.iter().position(|it| it.key == c) {
                        let item = items.swap_remove(i);
                        (item.then)(self);
                    } else {
                        self.modal = Some(Modal::Menu {
                            title,
                            items,
                            cursor,
                        });
                    }
                }
                _ => {
                    self.modal = Some(Modal::Menu {
                        title,
                        items,
                        cursor,
                    })
                }
            },
            Modal::Confirm {
                title,
                body,
                yes,
                then,
            } => match key.code {
                KeyCode::Char('y') | KeyCode::Enter => then(self),
                KeyCode::Esc | KeyCode::Char('n') | KeyCode::Char('q') => {}
                _ => {
                    self.modal = Some(Modal::Confirm {
                        title,
                        body,
                        yes,
                        then,
                    })
                }
            },
            Modal::Input {
                title,
                hint,
                mut input,
                then,
            } => match key.code {
                KeyCode::Esc => {}
                KeyCode::Enter => then(self, input.text.clone()),
                _ => {
                    input.handle(key);
                    self.modal = Some(Modal::Input {
                        title,
                        hint,
                        input,
                        then,
                    });
                }
            },
            Modal::Askpass { prompt, mut input } => match key.code {
                KeyCode::Esc => {
                    let _ = prompt.reply.send(None);
                }
                KeyCode::Enter => {
                    let _ = prompt.reply.send(Some(input.text.clone()));
                }
                _ => {
                    input.handle(key);
                    self.modal = Some(Modal::Askpass { prompt, input });
                }
            },
            Modal::Commit(mut ed) => {
                if key.code == KeyCode::Esc {
                    if !ed.amend {
                        self.commit_draft = Some((ed.summary.text.clone(), ed.description.text()));
                    }
                    return;
                }
                if ctrl && key.code == KeyCode::Char('s') {
                    self.submit_commit(*ed);
                    return;
                }
                match (ed.field, key.code) {
                    (_, KeyCode::Tab) | (_, KeyCode::BackTab) => {
                        ed.field = match ed.field {
                            CommitField::Summary => CommitField::Description,
                            CommitField::Description => CommitField::Summary,
                        };
                    }
                    (CommitField::Summary, KeyCode::Enter)
                    | (CommitField::Summary, KeyCode::Down) => ed.field = CommitField::Description,
                    (CommitField::Description, KeyCode::Up) if ed.description.row == 0 => {
                        ed.field = CommitField::Summary
                    }
                    (CommitField::Summary, _) => {
                        let _ = ed.summary.handle(key) == Edit::Handled;
                    }
                    (CommitField::Description, _) => {
                        ed.description.handle(key);
                    }
                }
                self.modal = Some(Modal::Commit(ed));
            }
            Modal::Message {
                title,
                body,
                error,
                mut scroll,
            } => match key.code {
                KeyCode::Down | KeyCode::Char('j') => {
                    scroll += 1;
                    self.modal = Some(Modal::Message {
                        title,
                        body,
                        error,
                        scroll,
                    });
                }
                KeyCode::Up | KeyCode::Char('k') => {
                    scroll = scroll.saturating_sub(1);
                    self.modal = Some(Modal::Message {
                        title,
                        body,
                        error,
                        scroll,
                    });
                }
                _ => {}
            },
            Modal::Help { mut scroll } => match key.code {
                KeyCode::Down | KeyCode::Char('j') => {
                    scroll += 1;
                    self.modal = Some(Modal::Help { scroll });
                }
                KeyCode::Up | KeyCode::Char('k') => {
                    scroll = scroll.saturating_sub(1);
                    self.modal = Some(Modal::Help { scroll });
                }
                KeyCode::PageDown => {
                    scroll += 10;
                    self.modal = Some(Modal::Help { scroll });
                }
                KeyCode::PageUp => {
                    scroll = scroll.saturating_sub(10);
                    self.modal = Some(Modal::Help { scroll });
                }
                _ => {}
            },
            Modal::Themes {
                entries,
                mut cursor,
                before,
            } => {
                let last = entries.len().saturating_sub(1);
                let moved = match key.code {
                    KeyCode::Down | KeyCode::Char('j') => Some((cursor + 1).min(last)),
                    KeyCode::Up | KeyCode::Char('k') => Some(cursor.saturating_sub(1)),
                    KeyCode::Home | KeyCode::Char('g') => Some(0),
                    KeyCode::End | KeyCode::Char('G') => Some(last),
                    _ => None,
                };
                if let Some(to) = moved {
                    cursor = to;
                    if let Some(e) = entries.get(cursor) {
                        crate::themes::preview(&e.choice);
                    }
                    self.modal = Some(Modal::Themes {
                        entries,
                        cursor,
                        before,
                    });
                    return;
                }
                match key.code {
                    KeyCode::Enter | KeyCode::Char(' ') => {
                        let Some(e) = entries.into_iter().nth(cursor) else {
                            return;
                        };
                        let label = e.label.clone();
                        match crate::themes::choose(e.choice) {
                            Ok(()) => self.toast(format!("Theme: {label}")),
                            Err(err) => {
                                self.toast_warn(format!("Theme: {label}, but can't save it: {err}"))
                            }
                        }
                    }
                    KeyCode::Esc | KeyCode::Char('q') | KeyCode::Char('T') => {
                        crate::themes::preview(&before);
                    }
                    _ => {
                        self.modal = Some(Modal::Themes {
                            entries,
                            cursor,
                            before,
                        })
                    }
                }
            }
        }
    }

    /// T: the theme picker, on the current choice.
    fn open_themes(&mut self) {
        let (entries, cursor) = crate::themes::entries();
        if entries.is_empty() {
            return;
        }
        self.modal = Some(Modal::Themes {
            entries,
            cursor,
            before: crate::themes::current(),
        });
    }
}

/// How `git pull` integrates, from `pull.rebase` / `pull.ff`.
pub fn pull_mode(repo: &Repo) -> PullMode {
    let rebase = repo.config_get("pull.rebase").ok().flatten();
    if matches!(
        rebase.as_deref(),
        Some("true" | "merges" | "interactive" | "i" | "m")
    ) {
        return PullMode::Rebase;
    }
    if repo.config_get("pull.ff").ok().flatten().as_deref() == Some("only") {
        return PullMode::FfOnly;
    }
    PullMode::Merge
}

/// A branch name on the commit (local first), else its sha.
fn commit_ref_name(c: &Commit) -> String {
    use git_core::log::RefKind;
    c.refs
        .iter()
        .find(|r| r.kind == RefKind::LocalBranch)
        .or_else(|| c.refs.iter().find(|r| r.kind == RefKind::RemoteBranch))
        .map(|r| r.name.clone())
        .unwrap_or_else(|| c.oid.0.clone())
}

fn split_message(msg: &str) -> (String, String) {
    let msg = msg.trim_end();
    match msg.split_once('\n') {
        Some((s, rest)) => (
            s.trim().to_string(),
            rest.trim_start_matches(['\n', '\r']).to_string(),
        ),
        None => (msg.trim().to_string(), String::new()),
    }
}

fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().chain(c).collect(),
        None => String::new(),
    }
}
