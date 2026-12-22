//! The worktree board tab: every agent's worktree grouped by status, with
//! review, priority, estimates, cycles, assignees and landing. Shares its
//! data (`.git/fuji/board.json`) and its rules with the fuji app.

use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime};

use git_core::board::{self, BoardEntry, LandMethod, LandOutcome};
use git_core::board_agent::{self, Launcher, ShellKind};
use git_core::board_store::{
    self, Actor, BoardData, LandedRecord, MemberKind, Priority, ReviewMark, Status, Verdict,
};
use git_core::board_view::{self, Ctx, Row, ViewSel};
use git_core::diff::FileDiff;
use ratatui::crossterm::event::{KeyCode, KeyEvent};
use ratatui::text::{Line, Span};

use crate::app::{App, Focus, Nav};
use crate::diff::DiffView;
use crate::jobs::{self, DiffPane, Msg, OpError, OpOk, OpTag};
use crate::load;
use crate::modal::{MenuItem, Modal};
use crate::theme;

/// How often `board.json` is checked for changes (agents report through
/// `fuji mcp`), and how often git is asked again.
const CHECK_EVERY: Duration = Duration::from_secs(3);
const FULL_EVERY: Duration = Duration::from_secs(15);

/// A line of the board list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BoardLine {
    Header {
        status: Status,
        count: usize,
        points: u32,
    },
    Item(usize),
}

/// Where yama can run a started agent (it has no built-in terminal).
const TUI_LAUNCHERS: [Launcher; 3] = [Launcher::Herdr, Launcher::Tmux, Launcher::Custom];

/// Start agent's choices so far.
#[derive(Debug, Clone)]
pub struct StartDraft {
    task: String,
    profile: board_agent::Profile,
    branch: String,
    count: usize,
    launcher: Launcher,
    custom: String,
    main_workdir: PathBuf,
}

/// The status line after Start agent, or why every agent failed.
pub fn start_message(started: &[board_agent::Started]) -> Result<String, String> {
    let ok: Vec<String> = started
        .iter()
        .filter_map(|s| {
            s.outcome
                .as_ref()
                .ok()
                .map(|w| format!("{} ({w})", s.agent))
        })
        .collect();
    let failed: Vec<String> = started
        .iter()
        .filter_map(|s| {
            s.outcome
                .as_ref()
                .err()
                .map(|e| format!("{}: {e}", s.agent))
        })
        .collect();
    match (ok.is_empty(), failed.is_empty()) {
        (_, true) => Ok(format!("Started {}", ok.join(", "))),
        (true, false) => Err(format!(
            "Created the worktrees but couldn't start the agents: {}",
            failed.join("; ")
        )),
        (false, false) => Ok(format!(
            "Started {}; couldn't start {}",
            ok.join(", "),
            failed.join("; ")
        )),
    }
}

/// What a full load brings back.
pub struct Loaded {
    pub base: String,
    pub entries: Vec<BoardEntry>,
    pub data: BoardData,
    pub stamp: Option<SystemTime>,
    pub me: String,
}

pub struct BoardState {
    pub base: String,
    pub me: String,
    pub entries: Vec<BoardEntry>,
    pub data: BoardData,
    pub rows: Vec<Row>,
    pub lines: Vec<BoardLine>,
    pub nav: Nav,
    pub view: ViewSel,
    pub search: String,
    pub loading: bool,
    pub loaded: bool,
    pub error: Option<String>,
    pub diff: DiffView,
    pub diff_gen: u64,
    /// Key and HEAD the diff pane shows.
    diff_key: Option<(String, Option<String>)>,
    /// The selected row's key, kept across reloads.
    selected: Option<String>,
    stamp: Option<SystemTime>,
    last_check: Instant,
    last_full: Instant,
    queued: bool,
}

impl Default for BoardState {
    fn default() -> Self {
        let mut diff = DiffView::default();
        diff.clear("Select a worktree");
        Self {
            base: String::new(),
            me: String::new(),
            entries: Vec::new(),
            data: BoardData::default(),
            rows: Vec::new(),
            lines: Vec::new(),
            nav: Nav::default(),
            view: ViewSel::All,
            search: String::new(),
            loading: false,
            loaded: false,
            error: None,
            diff,
            diff_gen: 0,
            diff_key: None,
            selected: None,
            stamp: None,
            last_check: Instant::now(),
            last_full: Instant::now(),
            queued: false,
        }
    }
}

impl BoardState {
    pub fn ctx(&self) -> Ctx {
        Ctx::new(&self.data, &self.me, board_store::now())
    }

    pub fn selected_row(&self) -> Option<&Row> {
        match self.lines.get(self.nav.cursor)? {
            BoardLine::Item(i) => self.rows.get(*i),
            BoardLine::Header { .. } => None,
        }
    }

    /// Live (not landed) worktrees that are unread.
    pub fn unread(&self) -> usize {
        self.rows
            .iter()
            .filter(|r| r.entry.is_some() && r.unread)
            .count()
    }

    pub fn view_name(&self) -> String {
        match self.view {
            ViewSel::All => "All".into(),
            ViewSel::Inbox => "Inbox".into(),
            ViewSel::Ready => "Ready to land".into(),
            ViewSel::Mine => "My work".into(),
            ViewSel::Cycle => "Current cycle".into(),
            ViewSel::Saved(i) => self
                .data
                .views
                .get(i)
                .map(|v| v.name.clone())
                .unwrap_or_else(|| "View".into()),
        }
    }

    /// Rebuilds rows and lines from entries and data, keeping the
    /// selection on the same worktree.
    fn rebuild(&mut self) {
        self.rows = board_view::rows(&self.entries, &self.data);
        let filter = board_view::filter_for(self.view, &self.search, &self.data.views, &self.ctx());
        let groups = board_view::group(&self.rows, &filter);
        self.lines.clear();
        for (status, idx) in &groups {
            self.lines.push(BoardLine::Header {
                status: *status,
                count: idx.len(),
                points: board_view::points(&self.rows, idx),
            });
            self.lines.extend(idx.iter().map(|&i| BoardLine::Item(i)));
        }
        let pos = self.selected.as_ref().and_then(|k| {
            self.lines
                .iter()
                .position(|l| matches!(l, BoardLine::Item(i) if &self.rows[*i].key == k))
        });
        match pos {
            Some(p) => self.nav.cursor = p,
            None => {
                self.nav.clamp(self.lines.len());
                self.settle(1);
            }
        }
        self.selected = self.selected_row().map(|r| r.key.clone());
    }

    /// Moves the cursor off a header, in direction `step` first.
    fn settle(&mut self, step: isize) {
        let n = self.lines.len();
        if n == 0 {
            self.nav.cursor = 0;
            return;
        }
        let is_item = |i: usize| matches!(self.lines.get(i), Some(BoardLine::Item(_)));
        if is_item(self.nav.cursor) {
            return;
        }
        let mut i = self.nav.cursor as isize;
        while i >= 0 && (i as usize) < n {
            if is_item(i as usize) {
                self.nav.cursor = i as usize;
                return;
            }
            i += step;
        }
        if let Some(j) = (0..n).find(|&j| is_item(j)) {
            self.nav.cursor = j;
        }
    }

    pub fn move_by(&mut self, delta: isize) {
        let n = self.lines.len();
        if n == 0 {
            return;
        }
        self.nav.cursor = (self.nav.cursor as isize + delta).clamp(0, n as isize - 1) as usize;
        self.settle(if delta >= 0 { 1 } else { -1 });
        self.selected = self.selected_row().map(|r| r.key.clone());
    }
}

/// Reads everything the board shows (worker thread).
pub fn load(repo: &git_core::Repo, chosen: Option<String>) -> Result<Loaded, String> {
    let common = repo.common_dir.clone();
    let now = board_store::now();
    let mut data = board_store::load(&common).map_err(jobs::err_text)?;
    if data.needs_roll_over(now) {
        data = board_store::update(&common, |d| d.roll_over(now))
            .map_err(jobs::err_text)?
            .1;
    }
    let stamp = board_store::stamp(&common);
    let me = repo
        .config_get("user.name")
        .ok()
        .flatten()
        .filter(|n| !n.trim().is_empty())
        .unwrap_or_else(|| "You".into());
    let base = match chosen.or_else(|| data.base.clone()) {
        Some(b) => b,
        None => board::default_base(&repo.workdir).map_err(jobs::err_text)?,
    };
    let entries = board::entries(&repo.workdir, &base).map_err(jobs::err_text)?;
    Ok(Loaded {
        base,
        entries,
        data,
        stamp,
        me,
    })
}

impl App {
    pub fn reload_board(&mut self) {
        if self.board.loading {
            self.board.queued = true;
            return;
        }
        self.board.loading = true;
        self.board.last_full = Instant::now();
        self.board.last_check = Instant::now();
        let repo = self.repo.clone();
        let chosen = Some(self.board.base.clone()).filter(|b| !b.is_empty());
        jobs::spawn(&self.tx, move || Msg::Board(load(&repo, chosen)));
    }

    /// Re-reads `board.json` only.
    fn reload_board_data(&mut self) {
        let common = self.repo.common_dir.clone();
        jobs::spawn(&self.tx, move || {
            Msg::BoardData(
                board_store::load(&common)
                    .map(|d| (d, board_store::stamp(&common)))
                    .map_err(jobs::err_text),
            )
        });
    }

    /// From [`App::tick`] while the board is open.
    pub fn board_tick(&mut self) {
        let b = &mut self.board;
        if b.loading || b.last_check.elapsed() < CHECK_EVERY {
            return;
        }
        b.last_check = Instant::now();
        if b.last_full.elapsed() >= FULL_EVERY {
            self.reload_board();
        } else if board_store::stamp(&self.repo.common_dir) != self.board.stamp {
            self.reload_board_data();
        }
    }

    pub fn on_board_loaded(&mut self, result: Result<Loaded, String>) {
        self.board.loading = false;
        self.board.loaded = true;
        match result {
            Ok(l) => {
                self.board.base = l.base;
                self.board.entries = l.entries;
                self.board.data = l.data;
                self.board.stamp = l.stamp;
                self.board.me = l.me;
                self.board.error = None;
                self.board.rebuild();
                self.update_board_diff(false);
            }
            Err(e) => self.board.error = Some(e),
        }
        if std::mem::take(&mut self.board.queued) {
            self.reload_board();
        }
    }

    pub fn on_board_data(&mut self, result: Result<(BoardData, Option<SystemTime>), String>) {
        match result {
            Ok((data, stamp)) => {
                self.board.data = data;
                self.board.stamp = stamp;
                self.board.rebuild();
                self.update_board_diff(false);
            }
            Err(e) => self.toast_warn(format!("board: {e}")),
        }
    }

    /// Applies a change to `board.json` under its lock (an agent may have
    /// written meanwhile) and shows the result. Done right here, not on a
    /// worker, so quick changes land in the order they were typed.
    fn board_mutate(&mut self, f: impl Fn(&mut BoardData) + Send + Sync + 'static) {
        let common = self.repo.common_dir.clone();
        match board_store::update(&common, |d| f(d)) {
            Ok((_, data)) => {
                self.board.data = data;
                self.board.stamp = board_store::stamp(&common);
            }
            Err(e) => {
                self.toast_warn(format!("board: {}", jobs::err_text(e)));
                f(&mut self.board.data);
            }
        }
        self.board.rebuild();
        self.update_board_diff(true);
    }

    pub fn update_board_diff(&mut self, force: bool) {
        let key = self
            .board
            .selected_row()
            .map(|r| (r.key.clone(), r.head().map(str::to_string)));
        let same = key == self.board.diff_key;
        if !force && same {
            return;
        }
        self.board.diff_key = key.clone();
        self.board.diff_gen += 1;
        let Some(row) = self.board.selected_row().cloned() else {
            let text = if self.board.loaded {
                "No worktrees here"
            } else {
                "Loading…"
            };
            self.board.diff.clear(text);
            return;
        };
        let header = crate::ui::board_header(&row, &self.board);
        let Some(entry) = row.entry.clone() else {
            // A landed record: nothing left to diff.
            self.board.diff.clear("");
            self.board.diff.header = header;
            return;
        };
        let (from, to) = match (&entry.merge_base, &entry.worktree.head) {
            (Some(b), Some(h)) => (b.as_str().to_string(), h.clone()),
            _ => {
                self.board.diff.clear("No commits to compare");
                self.board.diff.header = header;
                return;
            }
        };
        self.board.diff.header = header;
        let seq = self.board.diff_gen;
        let repo = self.repo.clone();
        jobs::spawn(&self.tx, move || {
            let result: Result<Vec<FileDiff>, String> =
                git_core::diff::diff_range(&repo, &from, &to, &[], &load::diff_options())
                    .map_err(jobs::err_text);
            Msg::Diff {
                pane: DiffPane::Board,
                seq,
                keep_position: same,
                result,
            }
        });
    }

    // ---------------------------------------------------------------- keys

    pub fn board_key(&mut self, key: KeyEvent) -> bool {
        match key.code {
            KeyCode::Char('/') => {
                let cur = self.board.search.clone();
                self.modal = Some(Modal::input(
                    "Search the board",
                    "words · @name · assignee:me · cycle:current · label:x · p:high · is:unread",
                    cur,
                    |app: &mut App, s: String| {
                        app.board.search = s.trim().to_string();
                        app.board.rebuild();
                        app.update_board_diff(false);
                    },
                ));
            }
            KeyCode::Esc if !self.board.search.is_empty() => {
                self.board.search.clear();
                self.board.rebuild();
                self.update_board_diff(false);
            }
            KeyCode::Char('v') => self.board_view_menu(),
            KeyCode::Char('B') => self.board_base_prompt(),
            KeyCode::Char('Y') => self.board_cycle_menu(),
            KeyCode::Char('n') => self.start_agent_task(),
            _ => {
                let Some(row) = self.board.selected_row().cloned() else {
                    return false;
                };
                match key.code {
                    KeyCode::Enter => {
                        self.board_mark_read(&row);
                        self.focus = Focus::Diff;
                    }
                    KeyCode::Char('o') => match &row.entry {
                        Some(e) if e.worktree.path == self.repo.workdir => {
                            self.toast("Already here")
                        }
                        Some(e) => self.switch_to = Some(e.worktree.path.clone()),
                        None => self.toast_warn("Landed: the worktree is gone"),
                    },
                    KeyCode::Char('u') => self.board_toggle_read(&row),
                    KeyCode::Char('a') => self.board_verdict(&row, Verdict::Approved),
                    KeyCode::Char('r') => self.board_verdict(&row, Verdict::ChangesRequested),
                    KeyCode::Char('!') => self.board_priority_menu(&row),
                    KeyCode::Char('e') => {
                        self.board_set_estimate(&row, board_store::next_estimate(row.estimate))
                    }
                    KeyCode::Char('y') => self.board_toggle_cycle(&row),
                    KeyCode::Char('w') => self.board_assign_prompt(&row),
                    KeyCode::Char('W') => {
                        let me = self.board.me.clone();
                        let who = if row.assignee.as_deref() == Some(me.as_str()) {
                            None
                        } else {
                            Some(me)
                        };
                        self.board_set_assignee(&row, who);
                    }
                    KeyCode::Char('R') => {
                        let meta = self.board.data.item(&row.key);
                        self.clipboard = Some(board_view::review_prompt(
                            &row.key,
                            &self.board.base,
                            meta,
                            row.head(),
                        ));
                        self.toast("Copied the review for the agent");
                    }
                    KeyCode::Char('m') => self.board_land_menu(&row),
                    KeyCode::Char('d') => self.board_remove(&row),
                    _ => return false,
                }
            }
        }
        true
    }

    fn board_mark_read(&mut self, row: &Row) {
        let Some(head) = row.head().map(str::to_string) else {
            return;
        };
        if !row.unread {
            return;
        }
        let key = row.key.clone();
        self.board_mutate(move |d| {
            let it = d.item_mut(&key);
            it.seen_head = Some(head.clone());
            it.seen_report_at = it.agent.as_ref().map(|a| a.at);
        });
    }

    fn board_toggle_read(&mut self, row: &Row) {
        if row.entry.is_none() {
            return;
        }
        let key = row.key.clone();
        let head = row.head().map(str::to_string);
        let make_read = row.unread;
        self.board_mutate(move |d| {
            let it = d.item_mut(&key);
            if make_read {
                it.seen_head = head.clone();
                it.seen_report_at = it.agent.as_ref().map(|a| a.at);
            } else {
                it.seen_head = None;
                it.seen_report_at = None;
            }
        });
    }

    /// Approve or request changes for the current HEAD; the same verdict
    /// again clears it.
    fn board_verdict(&mut self, row: &Row, verdict: Verdict) {
        let Some(head) = row.head().map(str::to_string) else {
            self.toast_warn("Only a live worktree can be reviewed");
            return;
        };
        let key = row.key.clone();
        let clear = self
            .board
            .data
            .item(&key)
            .and_then(|m| m.review.as_ref())
            .is_some_and(|r| r.verdict == verdict && r.head == head);
        self.board_mutate(move |d| {
            let it = d.item_mut(&key);
            if clear {
                it.review = None;
                it.log(Actor::You, "Cleared the review");
            } else {
                it.review = Some(ReviewMark {
                    verdict,
                    head: head.clone(),
                    at: board_store::now(),
                });
                it.log(
                    Actor::You,
                    match verdict {
                        Verdict::Approved => "Approved",
                        Verdict::ChangesRequested => "Requested changes",
                    },
                );
            }
        });
        self.toast(match (clear, verdict) {
            (true, _) => format!("Cleared the review of {}", row.key),
            (false, Verdict::Approved) => format!("Approved {}", row.key),
            (false, Verdict::ChangesRequested) => format!("Changes requested on {}", row.key),
        });
    }

    fn board_priority_menu(&mut self, row: &Row) {
        let keys = ['u', 'h', 'm', 'l', 'n'];
        let items = Priority::ALL
            .iter()
            .zip(keys)
            .map(|(&p, k)| {
                let key = row.key.clone();
                MenuItem::new(k, p.label(), move |app: &mut App| {
                    app.board_mutate(move |d| {
                        let it = d.item_mut(&key);
                        if it.priority != p {
                            it.priority = p;
                            it.log(Actor::You, format!("Priority: {}", p.label()));
                        }
                    })
                })
            })
            .collect();
        self.modal = Some(Modal::menu(format!("Priority of {}", row.key), items));
    }

    fn board_set_estimate(&mut self, row: &Row, e: Option<u8>) {
        let key = row.key.clone();
        self.board_mutate(move |d| {
            let it = d.item_mut(&key);
            if it.estimate != e {
                it.estimate = e;
                it.log(
                    Actor::You,
                    match e {
                        Some(v) => format!("Estimate: {v} pts"),
                        None => "Cleared the estimate".to_string(),
                    },
                );
            }
        });
    }

    /// Into the running cycle (starting one when none runs), or out of it.
    fn board_toggle_cycle(&mut self, row: &Row) {
        let now = board_store::now();
        let current = self.board.data.current_cycle(now).map(|c| c.id);
        let out = current.is_some() && row.cycle == current;
        let key = row.key.clone();
        self.board_mutate(move |d| {
            let it_cycle = d.item(&key).and_then(|m| m.cycle);
            let cur = match d.current_cycle(now) {
                Some(c) => c.id,
                None if out => return,
                None => d.plan_cycle(now, None),
            };
            let target = if out { None } else { Some(cur) };
            if it_cycle == target {
                return;
            }
            let name = d.cycle(cur).map(|c| c.name.clone()).unwrap_or_default();
            let it = d.item_mut(&key);
            it.cycle = target;
            it.log(
                Actor::You,
                if out {
                    "Removed from the cycle".to_string()
                } else {
                    format!("Added to {name}")
                },
            );
        });
    }

    fn board_set_assignee(&mut self, row: &Row, who: Option<String>) {
        let key = row.key.clone();
        self.board_mutate(move |d| {
            let who = who
                .as_deref()
                .map(str::trim)
                .filter(|w| !w.is_empty())
                .map(|w| d.add_member(w, MemberKind::Person));
            let it = d.item_mut(&key);
            if it.assignee != who {
                it.assignee = who.clone();
                it.log(
                    Actor::You,
                    match &who {
                        Some(w) => format!("Assigned to {w}"),
                        None => "Unassigned".to_string(),
                    },
                );
            }
        });
    }

    fn board_assign_prompt(&mut self, row: &Row) {
        let mut known: Vec<String> = vec![self.board.me.clone()];
        for m in &self.board.data.members {
            if !known.iter().any(|k| k.eq_ignore_ascii_case(&m.name)) {
                known.push(m.name.clone());
            }
        }
        let me = self.board.me.clone();
        let target = row.clone();
        self.modal = Some(Modal::input(
            format!("Assign {}", row.key),
            format!(
                "person or agent · me · empty unassigns · known: {}",
                known.join(", ")
            ),
            row.assignee.clone().unwrap_or_default(),
            move |app: &mut App, v: String| {
                let who = match v.trim() {
                    "" => None,
                    w if w.eq_ignore_ascii_case("me") => Some(me.clone()),
                    w => Some(w.to_string()),
                };
                app.board_set_assignee(&target, who);
            },
        ));
    }

    fn board_view_menu(&mut self) {
        let mut items = vec![
            MenuItem::new('a', "All", |app: &mut App| app.board_set_view(ViewSel::All)),
            MenuItem::new('i', "Inbox (changed since you looked)", |app: &mut App| {
                app.board_set_view(ViewSel::Inbox)
            }),
            MenuItem::new('r', "Ready to land", |app: &mut App| {
                app.board_set_view(ViewSel::Ready)
            }),
            MenuItem::new('m', "My work", |app: &mut App| {
                app.board_set_view(ViewSel::Mine)
            }),
            MenuItem::new('c', "Current cycle", |app: &mut App| {
                app.board_set_view(ViewSel::Cycle)
            }),
        ];
        for (i, v) in self.board.data.views.iter().enumerate().take(9) {
            let k = char::from(b'1' + i as u8);
            items.push(MenuItem::new(k, v.name.clone(), move |app: &mut App| {
                app.board_set_view(ViewSel::Saved(i))
            }));
        }
        self.modal = Some(Modal::menu("Board view", items));
    }

    fn board_set_view(&mut self, v: ViewSel) {
        self.board.view = v;
        self.board.rebuild();
        self.update_board_diff(false);
    }

    // ----------------------------------------------------- start agent

    /// Start agent, step 1: the task (the agent's first prompt).
    fn start_agent_task(&mut self) {
        let prefs = board_agent::LaunchPrefs::load();
        let launchers: Vec<Launcher> = TUI_LAUNCHERS
            .into_iter()
            .filter(|l| l.available())
            .collect();
        let launcher = prefs
            .launcher
            .filter(|l| launchers.contains(l))
            .unwrap_or_else(|| Launcher::default_for(false));
        let main_workdir = self
            .worktrees
            .iter()
            .find(|w| w.is_main)
            .map(|w| w.path.clone())
            .unwrap_or_else(|| self.repo.workdir.clone());
        let draft = StartDraft {
            task: String::new(),
            profile: prefs.profiles.first().cloned().unwrap_or_default(),
            branch: String::new(),
            count: 1,
            launcher,
            custom: prefs.custom.clone(),
            main_workdir,
        };
        self.modal = Some(Modal::input(
            "Start agent: the task",
            "the agent's first prompt; Enter goes on",
            "",
            move |app: &mut App, task: String| {
                let task = task.trim().to_string();
                if task.is_empty() {
                    app.toast_warn("Start agent needs a task");
                    return;
                }
                let branch = board_agent::auto_branch(&task, board_store::now());
                app.start_agent_profile(
                    StartDraft {
                        task,
                        branch,
                        ..draft
                    },
                    prefs.profiles,
                );
            },
        ));
    }

    /// Step 2: which agent (skipped when there is one profile).
    fn start_agent_profile(&mut self, draft: StartDraft, profiles: Vec<board_agent::Profile>) {
        if profiles.len() <= 1 {
            return self.start_agent_count(draft);
        }
        let items = profiles
            .into_iter()
            .take(9)
            .enumerate()
            .map(|(i, p)| {
                let key = char::from_digit(i as u32 + 1, 10).unwrap_or('?');
                let label = format!("{} ({})", p.name, p.command);
                let d = StartDraft {
                    profile: p,
                    ..draft.clone()
                };
                MenuItem::new(key, label, move |app: &mut App| app.start_agent_count(d))
            })
            .collect();
        self.modal = Some(Modal::menu("Start agent: which agent", items));
    }

    /// Step 3: how many agents get the task.
    fn start_agent_count(&mut self, draft: StartDraft) {
        let items = (1..=board_agent::MAX_AGENTS)
            .map(|n| {
                let key = char::from_digit(n as u32, 10).unwrap_or('?');
                let label = if n == 1 {
                    "1 agent".to_string()
                } else {
                    format!("{n} agents, one worktree each")
                };
                let d = StartDraft {
                    count: n,
                    ..draft.clone()
                };
                MenuItem::new(key, label, move |app: &mut App| app.start_agent_branch(d))
            })
            .collect();
        self.modal = Some(Modal::menu("Start agent: how many", items));
    }

    /// Step 4: the branch (the suggestion can be edited).
    fn start_agent_branch(&mut self, draft: StartDraft) {
        let hint = if draft.count > 1 {
            "a new branch; -1, -2… are added for each agent"
        } else {
            "a new branch for the agent"
        };
        let initial = draft.branch.clone();
        self.modal = Some(Modal::input(
            "Start agent: branch",
            hint,
            initial,
            move |app: &mut App, branch: String| {
                let branch = branch.trim().to_string();
                if branch.is_empty() {
                    app.toast_warn("Start agent needs a branch name");
                    return;
                }
                app.start_agent_launcher(StartDraft { branch, ..draft });
            },
        ));
    }

    /// Step 5: where it runs. The one already used comes first.
    fn start_agent_launcher(&mut self, draft: StartDraft) {
        let mut launchers: Vec<Launcher> = TUI_LAUNCHERS
            .into_iter()
            .filter(|l| l.available())
            .collect();
        launchers.sort_by_key(|l| *l != draft.launcher);
        let items = launchers
            .into_iter()
            .map(|l| {
                let (key, label) = match l {
                    Launcher::Herdr => (
                        'h',
                        "herdr: a new workspace per agent (herdr must be running)",
                    ),
                    Launcher::Tmux => ('t', "tmux: a new window, or a detached session"),
                    _ => ('c', "custom command…"),
                };
                let d = StartDraft {
                    launcher: l,
                    ..draft.clone()
                };
                MenuItem::new(key, label, move |app: &mut App| {
                    if l == Launcher::Custom {
                        app.start_agent_custom(d)
                    } else {
                        app.start_agent_confirm(d)
                    }
                })
            })
            .collect();
        self.modal = Some(Modal::menu("Start agent: run in", items));
    }

    fn start_agent_custom(&mut self, draft: StartDraft) {
        let initial = draft.custom.clone();
        self.modal = Some(Modal::input(
            "Start agent: custom command",
            "{path} {branch} {name} {command} are filled in",
            initial,
            move |app: &mut App, custom: String| {
                if !custom.contains("{command}") {
                    app.toast_warn("The custom command needs {command}");
                    return;
                }
                app.start_agent_confirm(StartDraft { custom, ..draft });
            },
        ));
    }

    /// Step 6: what will happen, then Start.
    fn start_agent_confirm(&mut self, draft: StartDraft) {
        let plans = board_agent::plans(
            &draft.main_workdir,
            &draft.branch,
            draft.count,
            &draft.profile.command,
        );
        let mcp = board_agent::mcp_program();
        let first = plans.first().cloned();
        let command = first.as_ref().map(|p| {
            let m = mcp
                .as_ref()
                .filter(|_| board_agent::agent_kind(&draft.profile.command).is_some())
                .map(|f| board_agent::Mcp {
                    fuji: f.clone(),
                    config: board_agent::agents_dir(&self.repo.common_dir)
                        .join(format!("{}.mcp.json", p.agent)),
                });
            board_agent::agent_command(
                &draft.profile.command,
                &draft.task,
                &p.agent,
                m.as_ref(),
                ShellKind::native(),
            )
        });
        let mut body = format!(
            "{} × {} in {}, based on {}.\n",
            draft.count,
            draft.profile.name,
            draft.launcher.label(),
            self.board.base
        );
        for p in &plans {
            body += &format!("\n{}  →  {}", p.branch, p.path.display());
        }
        if let Some(c) = &command {
            body += &format!("\n\n$ {c}");
        }
        if board_agent::agent_kind(&draft.profile.command).is_some() {
            body += "\n\nfuji's MCP server is connected, so the agent reports on the board.";
        }
        let req = board_agent::Request {
            repo: self.repo.workdir.clone(),
            task: draft.task.clone(),
            profile: draft.profile.clone(),
            branch: draft.branch.clone(),
            base: self.board.base.clone(),
            count: draft.count,
            launcher: draft.launcher,
            custom: draft.custom.clone(),
            mcp,
            shell: ShellKind::native(),
            me: self.board.me.clone(),
        };
        let first_key = first.map(|p| p.branch);
        self.modal = Some(Modal::confirm(
            "Start agent",
            body,
            "Start",
            move |app: &mut App| {
                if let Some(path) = board_agent::config_path()
                    && let Err(e) = board_agent::remember_launcher(&path, req.launcher, &req.custom)
                {
                    app.toast_warn(format!("Couldn't save the launcher choice: {e}"));
                }
                if let Some(k) = first_key {
                    app.board.selected = Some(k);
                }
                let label = if req.count == 1 {
                    "Start agent".to_string()
                } else {
                    format!("Start {} agents", req.count)
                };
                app.run(label, OpTag::Other, false, move |_ctx| {
                    let started = board_agent::start(&req)?;
                    start_message(&started)
                        .map(OpOk::msg)
                        .map_err(OpError::from)
                })
            },
        ));
    }

    fn board_base_prompt(&mut self) {
        self.modal = Some(Modal::input(
            "Compare worktrees with",
            "a local branch, like main",
            self.board.base.clone(),
            |app: &mut App, v: String| {
                let v = v.trim().to_string();
                if v.is_empty() {
                    return;
                }
                app.board.base = v.clone();
                app.board_mutate(move |d| d.base = Some(v.clone()));
                app.reload_board();
            },
        ));
    }

    fn board_cycle_menu(&mut self) {
        let now = board_store::now();
        let running = self.board.data.current_cycle(now).cloned();
        let days = self
            .board
            .data
            .cycle_days
            .unwrap_or(board_store::DEFAULT_CYCLE_DAYS);
        let mut items = vec![MenuItem::new(
            's',
            if running.is_some() {
                "Plan the next cycle…"
            } else {
                "Start a cycle…"
            },
            move |app: &mut App| {
                app.modal = Some(Modal::input(
                    "Cycle length",
                    "days (1–90)",
                    days.to_string(),
                    move |app: &mut App, v: String| {
                        let Ok(n) = v.trim().parse::<u32>() else {
                            app.toast_warn("Type a number of days");
                            return;
                        };
                        app.board_mutate(move |d| {
                            d.plan_cycle(board_store::now(), Some(n));
                        });
                        app.toast(format!("Planned a {n}-day cycle"));
                    },
                ));
            },
        )];
        if let Some(c) = running {
            items.push(MenuItem::new(
                'e',
                format!("End {} now (unfinished work carries over)", c.name),
                move |app: &mut App| {
                    let left = app
                        .board
                        .rows
                        .iter()
                        .filter(|r| r.cycle == Some(c.id) && r.entry.is_some())
                        .count();
                    app.board_mutate(move |d| {
                        d.end_cycle(board_store::now());
                    });
                    app.toast(format!("Ended {} · {left} carried over", c.name));
                },
            ));
        }
        self.modal = Some(Modal::menu("Cycles", items));
    }

    /// Why `row` can't land right now, if it can't.
    fn board_land_blocker(&self, row: &Row) -> Option<String> {
        let Some(e) = &row.entry else {
            return Some("It has landed already".into());
        };
        if e.worktree.branch.is_none() {
            return Some("The worktree has no branch checked out".into());
        }
        if e.worktree.branch.as_deref() == Some(self.board.base.as_str()) {
            return Some(format!("The worktree is on {} itself", self.board.base));
        }
        if let Some(op) = e.operation {
            return Some(format!("A {op} is in progress there; finish it first"));
        }
        if e.dirty() > 0 {
            return Some(format!(
                "{} uncommitted change(s); commit or discard them first",
                e.dirty()
            ));
        }
        if e.ahead() == 0 {
            return Some(format!(
                "Nothing to land: no commits ahead of {}",
                self.board.base
            ));
        }
        None
    }

    fn board_land_menu(&mut self, row: &Row) {
        if let Some(why) = self.board_land_blocker(row) {
            self.toast_warn(format!("Can't land {}: {why}", row.key));
            return;
        }
        let keys = ['r', 'm', 's'];
        let items = LandMethod::ALL
            .iter()
            .zip(keys)
            .map(|(&m, k)| {
                let r = row.clone();
                MenuItem::new(k, m.label(), move |app: &mut App| {
                    app.board_land_confirm(&r, m)
                })
            })
            .collect();
        let ahead = row.entry.as_ref().map_or(0, BoardEntry::ahead);
        self.modal = Some(Modal::menu(
            format!(
                "Land {} ({ahead} commit{}) on {}",
                row.key,
                if ahead == 1 { "" } else { "s" },
                self.board.base
            ),
            items,
        ));
    }

    /// The second step: land and clean up, or land and keep. Escape
    /// cancels; nothing has changed yet.
    fn board_land_confirm(&mut self, row: &Row, method: LandMethod) {
        let here = row
            .entry
            .as_ref()
            .is_some_and(|e| e.worktree.path == self.repo.workdir);
        let mut items = Vec::new();
        if !here {
            let r = row.clone();
            items.push(MenuItem::new(
                'd',
                format!("Land, then remove the worktree and delete {}", row.key),
                move |app: &mut App| app.board_land(&r, method, true),
            ));
        }
        let r = row.clone();
        items.push(MenuItem::new(
            'k',
            "Land and keep the worktree",
            move |app: &mut App| app.board_land(&r, method, false),
        ));
        self.modal = Some(Modal::menu(
            format!(
                "{} into {}? This changes {}.",
                method.label(),
                self.board.base,
                self.board.base
            ),
            items,
        ));
    }

    fn board_land(&mut self, row: &Row, method: LandMethod, cleanup: bool) {
        let Some(entry) = row.entry.clone() else {
            return;
        };
        let base = self.board.base.clone();
        let key = row.key.clone();
        let title = row.title.clone();
        let commits = entry.ahead();
        let path: PathBuf = entry.worktree.path.clone();
        let common = self.repo.common_dir.clone();
        self.run(
            format!("Land {key} on {base}"),
            OpTag::Other,
            false,
            move |ctx| match board::land(&ctx.repo, &path, &base, method, None)? {
                LandOutcome::Landed { tip } => {
                    let mut note = String::new();
                    let mut gone = false;
                    if cleanup {
                        match board::remove_worktree_and_branch(
                            &ctx.repo,
                            &path,
                            Some(&key),
                            method == LandMethod::Squash,
                        ) {
                            Ok(()) => {
                                gone = true;
                                note = " · removed the worktree and branch".into();
                            }
                            Err(e) => {
                                note = format!(" · couldn't remove it: {}", jobs::err_text(e))
                            }
                        }
                    }
                    let record = LandedRecord {
                        branch: key.clone(),
                        base: base.clone(),
                        method: method.label().to_string(),
                        tip: tip.as_str().to_string(),
                        at: board_store::now(),
                        title,
                        commits,
                        estimate: None,
                        assignee: None,
                        cycle: None,
                        issue: None,
                    };
                    let _ = board_store::record_landed(&common, record, gone);
                    Ok(OpOk::msg(format!(
                        "Landed {key} on {base} at {}{note}",
                        &tip.as_str()[..tip.as_str().len().min(7)]
                    )))
                }
                LandOutcome::Conflicts { paths, during } => Err(OpError::from(format!(
                    "Nothing changed: {key} conflicts with {base} ({during}) in {}",
                    paths.join(", ")
                ))),
            },
        );
    }

    fn board_remove(&mut self, row: &Row) {
        let Some(e) = row.entry.clone() else {
            return;
        };
        if e.worktree.is_main {
            self.toast_warn("The main worktree can't be removed");
            return;
        }
        if e.worktree.path == self.repo.workdir {
            self.toast_warn("That's the worktree open here; open another first");
            return;
        }
        let path = e.worktree.path.clone();
        let branch = e.worktree.branch.clone();
        let dirty = e.dirty();
        let force = dirty > 0 || e.ahead() > 0;
        let mut body = format!("Remove the worktree folder {}", path.display());
        if let Some(b) = &branch {
            body += &format!(" and delete branch {b}");
        }
        body += "?";
        if dirty > 0 {
            body += &format!(" {dirty} uncommitted change(s) are lost.");
        }
        if e.ahead() > 0 {
            body += &format!(
                " {} commit(s) not on {} are lost unless another branch has them.",
                e.ahead(),
                self.board.base
            );
        }
        let common = self.repo.common_dir.clone();
        let key = row.key.clone();
        self.modal = Some(Modal::confirm(
            "Remove worktree and branch",
            body,
            "Remove",
            move |app: &mut App| {
                app.run("Remove worktree", OpTag::Other, false, move |ctx| {
                    board::remove_worktree_and_branch(&ctx.repo, &path, branch.as_deref(), force)?;
                    let _ = board_store::update(&common, |d| {
                        d.items.remove(&key);
                    });
                    Ok(OpOk::msg(format!("Removed {}", path.display())))
                })
            },
        ));
    }
}

/// Shown above the diff: what the work is and where it stands.
pub fn header_lines(row: &Row, b: &BoardState) -> Vec<Line<'static>> {
    let mut out = Vec::new();
    out.push(Line::from(vec![
        Span::styled(format!("{} ", row.status.glyph()), status_style(row.status)),
        Span::styled(row.title.clone(), theme::bold()),
    ]));
    let mut where_ = vec![
        Span::styled(row.key.clone(), theme::local_branch()),
        Span::styled(format!(" → {}", b.base), theme::dim()),
        Span::styled(
            format!("  {}", row.status.label()),
            status_style(row.status),
        ),
    ];
    if let Some(e) = &row.entry {
        where_.push(Span::styled(
            format!(
                "  ↑{} ↓{} · {} file(s) +{} −{}",
                e.ahead(),
                e.behind(),
                e.stat.files,
                e.stat.insertions,
                e.stat.deletions
            ),
            theme::dim(),
        ));
    }
    out.push(Line::from(where_));
    let mut plan = Vec::new();
    plan.push(Span::styled("Assignee ", theme::dim()));
    plan.push(Span::raw(
        row.assignee.clone().unwrap_or_else(|| "–".into()),
    ));
    plan.push(Span::styled("  Estimate ", theme::dim()));
    plan.push(Span::raw(
        row.estimate
            .map(|e| format!("{e} pts"))
            .unwrap_or_else(|| "–".into()),
    ));
    plan.push(Span::styled("  Priority ", theme::dim()));
    plan.push(Span::raw(row.priority.label().to_string()));
    plan.push(Span::styled("  Cycle ", theme::dim()));
    plan.push(Span::raw(
        row.cycle
            .and_then(|c| b.data.cycle(c))
            .map(|c| c.name.clone())
            .unwrap_or_else(|| "–".into()),
    ));
    out.push(Line::from(plan));
    if !row.labels.is_empty() {
        out.push(Line::styled(
            format!("Labels {}", row.labels.join(", ")),
            theme::dim(),
        ));
    }
    if let Some(l) = &row.landed {
        out.push(Line::styled(
            format!("Landed on {} by {} at {}", l.base, l.method, short(&l.tip)),
            theme::dim(),
        ));
        out.push(Line::default());
        return out;
    }
    let meta = b.data.item(&row.key);
    if let Some(a) = meta.and_then(|m| m.agent.as_ref()) {
        let who = if a.agent.is_empty() {
            "Agent".to_string()
        } else {
            a.agent.clone()
        };
        out.push(Line::from(vec![
            Span::styled(format!("{who} · "), theme::accent()),
            Span::styled(board_view::agent_line(a.state).to_string(), theme::accent()),
        ]));
        for l in a.summary.lines().filter(|l| !l.trim().is_empty()).take(6) {
            out.push(Line::raw(format!("  {l}")));
        }
    }
    if let Some(e) = &row.entry {
        if e.dirty() > 0 {
            out.push(Line::styled(
                format!("~{} uncommitted file(s) (not shown below)", e.dirty()),
                theme::warn(),
            ));
        }
        if let Some(op) = e.operation {
            out.push(Line::styled(format!("⚠ {op} in progress"), theme::warn()));
        }
        if let Some(c) = e.conflicts.as_ref().filter(|c| !c.is_empty()) {
            out.push(Line::styled(
                format!("⚠ conflicts with {} in {}", b.base, c.join(", ")),
                theme::removed(),
            ));
        }
        out.push(Line::styled(
            e.worktree.path.display().to_string(),
            theme::faint(),
        ));
    }
    if row.open_comments > 0 {
        out.push(Line::styled(
            format!(
                "{} open line comment(s) · R copies them for the agent",
                row.open_comments
            ),
            theme::dim(),
        ));
    }
    out.push(Line::styled(
        format!("Committed changes since {}:", b.base),
        theme::dim(),
    ));
    out.push(Line::default());
    out
}

/// Colour that goes with a status glyph (the glyph alone tells them
/// apart; no red against green).
pub fn status_style(s: Status) -> ratatui::style::Style {
    match s {
        Status::NeedsInput => theme::warn(),
        Status::Approved => theme::added(),
        Status::InReview => theme::accent(),
        Status::ChangesRequested => theme::removed(),
        Status::InProgress => theme::text(),
        Status::NoChanges | Status::Todo | Status::Landed => theme::dim(),
    }
}

/// Three letters for a priority.
pub fn priority_tag(p: Priority) -> &'static str {
    match p {
        Priority::Urgent => "URG",
        Priority::High => "HI ",
        Priority::Medium => "MED",
        Priority::Low => "LOW",
        Priority::None => "   ",
    }
}

/// An assignee as initials: (AB) a person, [AB] an agent.
pub fn assignee_tag(b: &BoardState, name: Option<&str>) -> String {
    let Some(n) = name else {
        return "    ".into();
    };
    let ini = board_view::initials(n);
    match b.data.member(n).map(|m| m.kind) {
        Some(MemberKind::Agent) => format!("[{ini:<2}]"),
        _ => format!("({ini:<2})"),
    }
}

fn short(s: &str) -> &str {
    &s[..s.len().min(7)]
}

/// The cycle the board is in, for the line above the list.
pub fn cycle_line(b: &BoardState, width: usize) -> Line<'static> {
    let now = board_store::now();
    let Some(c) = b.data.current_cycle(now) else {
        return Line::from(vec![
            Span::styled(" No cycle running", theme::dim()),
            Span::styled("  Y", theme::key()),
            Span::styled(" starts one", theme::dim()),
        ]);
    };
    let stats = board_view::cycle_stats(&b.rows, c.id);
    let (done, total) = stats.progress();
    let label = format!(" {} · {}", c.name, board_view::cycle_dates(c, now));
    let tail = format!("  {done}/{total} {} landed", stats.unit());
    let bar_w = width
        .saturating_sub(label.chars().count() + tail.chars().count() + 2)
        .clamp(0, 24);
    let filled = ((stats.fraction() * bar_w as f32).round() as usize).min(bar_w);
    Line::from(vec![
        Span::styled(label, theme::bold()),
        Span::raw("  "),
        Span::styled("█".repeat(filled), theme::added()),
        Span::styled("░".repeat(bar_w - filled), theme::faint()),
        Span::styled(tail, theme::dim()),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn started(agent: &str, outcome: Result<&str, &str>) -> board_agent::Started {
        board_agent::Started {
            key: format!("agent/{agent}"),
            path: PathBuf::from("/w"),
            agent: agent.into(),
            command: "claude".into(),
            outcome: outcome.map(str::to_string).map_err(str::to_string),
        }
    }

    #[test]
    fn start_message_says_who_started_and_who_did_not() {
        assert_eq!(
            start_message(&[started("a", Ok("herdr pane p1"))]).unwrap(),
            "Started a (herdr pane p1)"
        );
        assert_eq!(
            start_message(&[started("a", Ok("tmux %1")), started("b", Err("no tmux"))]).unwrap(),
            "Started a (tmux %1); couldn't start b: no tmux"
        );
        let err = start_message(&[started("b", Err("no tmux"))]).unwrap_err();
        assert!(
            err.contains("Created the worktrees") && err.contains("b: no tmux"),
            "{err}"
        );
    }
}
