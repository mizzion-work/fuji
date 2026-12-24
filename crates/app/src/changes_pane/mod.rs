//! CONTRACT: `ChangesPane` is the right-hand detail pane when the selection
//! is the working copy (`Selection::WorkingCopy` or a
//! `Selection::File { origin: FileOrigin::WorkingCopy { .. }, .. }`):
//! staged / unstaged / conflicted file lists, the diff of the selected file
//! and the commit message box.
//!
//! * Construction: `ChangesPane::new(repo: Entity<RepoView>, window, cx)`,
//!   called while `RepoView` is still being built: do not read `repo` in
//!   `new`. It owns a [`DiffView`] created in `new`.
//! * Data: `repo.read(cx).model().status` (`git_core::status::Status`:
//!   `staged()`, `unstaged()`, `conflicted()`, `untracked()`), `op_state`
//!   (merge/rebase in progress), `current_branch()`.
//! * Events: `RepoEvent::ModelChanged` (lists changed),
//!   `RepoEvent::SelectionChanged` (selected file changed → update the
//!   `DiffView` source).
//! * Selection: `RepoView::select(sel.with_file(path, staged).unwrap())` to
//!   select a file, `sel.without_file()` to go back to the list.
//! * Writes (stage, unstage, discard, commit, amend, resolve conflicts) go
//!   through `RepoView::run_git_op*`; stage/unstage use
//!   `GitOp::new(..).refresh(RefreshScope::STATUS)`, commit uses
//!   `GitOp::undoable(..)` (default full refresh).
//! * Colours: status letters via `theme::file_state(state, cx)` plus
//!   `theme::file_state_glyph(state)` (A/M/D/R/U), never colour alone.
//!
//! Layout, top to bottom: a toolbar (list/tree, sort), the file lists
//! (Conflicts, Unstaged, Staged; each with its own scroll area), a splitter,
//! the [`DiffView`] of the single selected file, and the commit box.
//!
//! Plain, tested logic lives in the submodules: `lists` (sections, sorting,
//! tree rows, ignore patterns), `selection` (multi-select), `commit_box`
//! (draft, counter, button state, amend / merge prefill, per-repo drafts),
//! `menu` (context menu contents) and `ops` (git writes, open / reveal).
//!
//! Keys (context `ChangesList`, the lists only, so text fields keep theirs):
//! ↑/↓ move, ⇧↑/⇧↓ extend, Space/Enter stage or unstage, ⌘A select all,
//! ⌘⌫ discard, ⌘↩ commit. ⌘↩ in the summary or description commits too.

mod commit_box;
pub(crate) use commit_box::split_message;
mod lists;
mod menu;
mod ops;
mod selection;

use std::collections::HashSet;
use std::path::PathBuf;

use git_core::commit::CommitOptions;
use git_core::ops::OpState;
use gpui_kit::component::button::{Button, ButtonGroup, ButtonVariants as _, DropdownButton};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, ResizableState, Selectable as _, Sizable as _,
    h_flex, resizable_panel, v_flex, v_resizable,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, AppContext as _, ClickEvent, Context, Entity, FocusHandle, Focusable,
    FontWeight, Global, Hsla, InteractiveElement as _, IntoElement, KeyBinding, MouseButton,
    MouseDownEvent, ParentElement as _, Render, ScrollStrategy, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, Task, UniformListScrollHandle,
    WeakEntity, Window, div, px, uniform_list,
    TestSupportExt as _,
};

use crate::actions::{Confirm, SelectNext, SelectPrevious};
use crate::diff_view::{DiffSource, DiffView, DiffViewEvent, StagingMode};
use crate::icons::IconName;
use crate::repo_view::{FileOrigin, GitOp, RepoEvent, RepoView, Selection, push_branch};
use crate::theme;
use commit_box::{
    ButtonState, CommitContext, Concluding, CounterLevel, DraftState, DraftStore, button_state,
    counter_hint, summary_remaining,
};
use lists::{FileItem, Row, RowKind, Section, SortMode, ViewMode};
use menu::{MenuCmd, MenuEntry};
use selection::{ClickMods, FlatRow, ListSelection};

const ROW_HEIGHT: f32 = 26.;
const HEADER_HEIGHT: f32 = 28.;
const INDENT: f32 = 14.;
const KEY_CONTEXT: &str = "ChangesList";

gpui_kit::actions!(
    changes_pane,
    [
        ExtendSelectionUp,
        ExtendSelectionDown,
        ToggleStage,
        SelectAllFiles,
        DiscardSelected,
        CommitStaged,
    ]
);

/// Marks that the pane's key bindings are registered (once per app).
struct KeysBound;
impl Global for KeysBound {}

/// Commit drafts of every repository opened this session.
#[derive(Default)]
struct Drafts(DraftStore);
impl Global for Drafts {}

/// Who git will record as the author of the next commit.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Identity {
    name: Option<String>,
    email: Option<String>,
}

/// The "Committing as" line.
#[derive(Debug, Clone, PartialEq, Eq)]
enum IdentityLine {
    Complete { name: String, email: String },
    /// What git config lacks (git refuses to commit without it).
    Missing(String),
}

fn identity_line(id: &Identity) -> IdentityLine {
    match (&id.name, &id.email) {
        (Some(n), Some(e)) => IdentityLine::Complete {
            name: n.clone(),
            email: e.clone(),
        },
        (None, Some(_)) => IdentityLine::Missing("No user.name in git config".into()),
        (Some(_), None) => IdentityLine::Missing("No user.email in git config".into()),
        (None, None) => {
            IdentityLine::Missing("No user.name or user.email in git config".into())
        }
    }
}

fn ensure_keys(cx: &mut App) {
    if cx.has_global::<KeysBound>() {
        return;
    }
    cx.set_global(KeysBound);
    cx.bind_keys(key_bindings());
}

/// Shortcuts of the changes list.
pub(crate) fn key_bindings() -> Vec<KeyBinding> {
    let c = Some(KEY_CONTEXT);
    vec![
        KeyBinding::new("up", SelectPrevious, c),
        KeyBinding::new("down", SelectNext, c),
        KeyBinding::new("shift-up", ExtendSelectionUp, c),
        KeyBinding::new("shift-down", ExtendSelectionDown, c),
        KeyBinding::new("space", ToggleStage, c),
        KeyBinding::new("enter", Confirm, c),
        KeyBinding::new(crate::ui::sk("secondary-a"), SelectAllFiles, c),
        KeyBinding::new(crate::ui::sk("secondary-backspace"), DiscardSelected, c),
        KeyBinding::new(crate::ui::sk("secondary-enter"), CommitStaged, c),
    ]
}

fn ix(s: Section) -> usize {
    match s {
        Section::Conflicts => 0,
        Section::Unstaged => 1,
        Section::Staged => 2,
    }
}

/// Files being dragged from one list to the other (also the drag preview).
#[derive(Clone)]
struct DraggedFiles {
    from: Section,
    paths: Vec<String>,
}

impl Render for DraggedFiles {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let text = match self.paths.as_slice() {
            [one] => lists::file_name(one).to_string(),
            many => format!("{} files", many.len()),
        };
        div()
            .px_2()
            .py_1()
            .rounded_md()
            .text_sm()
            .bg(cx.theme().popover)
            .text_color(cx.theme().popover_foreground)
            .border_1()
            .border_color(cx.theme().border)
            .child(text)
    }
}

pub struct ChangesPane {
    repo: Entity<RepoView>,
    diff: Entity<DiffView>,
    workdir: Option<PathBuf>,
    items: [Vec<FileItem>; 3],
    rows: [Vec<Row>; 3],
    view: ViewMode,
    sort: SortMode,
    collapsed: HashSet<String>,
    collapsed_sections: HashSet<Section>,
    selection: ListSelection,
    /// The repo selection we set last (to tell our own changes from others).
    pushed: Option<Selection>,
    list_focus: FocusHandle,
    scrolls: [UniformListScrollHandle; 3],
    split: Entity<ResizableState>,
    /// The whole pane and the lists/diff split, as last laid out.
    pane_size: crate::ui::Measured,
    split_size: crate::ui::Measured,
    summary: Entity<InputState>,
    description: Entity<TextareaState>,
    draft: DraftState,
    _prefill_task: Option<Task<()>>,
    _amend_task: Option<Task<()>>,
    /// `user.name` / `user.email` from git config, for "Committing as".
    identity: Option<Identity>,
    _identity_task: Option<Task<()>>,
    /// The Generate button (an agent CLI writes the message).
    ai: AiState,
    _subs: Vec<Subscription>,
}

/// The Generate button's state.
#[derive(Default)]
struct AiState {
    /// The agent at work (its name) and the process; dropping it stops it.
    running: Option<(String, crate::commit_ai::Generation)>,
    task: Option<Task<()>>,
    /// Why the last run gave no message.
    error: Option<String>,
    /// The message before the generated one (Restore), and the generated
    /// one with the agent's name (Restore goes away once it is edited).
    restore: Option<(String, String)>,
    filled: Option<(String, String)>,
}

impl Focusable for ChangesPane {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.list_focus.clone()
    }
}

impl ChangesPane {
    /// True while one of this pane's text fields holds input-method
    /// composition (preedit) text, so a key handler around it leaves Esc alone.
    pub(crate) fn composing(&self, cx: &gpui_kit::App) -> bool {
        self.summary.read(cx).is_composing() || self.description.read(cx).is_composing()
    }

    pub fn new(repo: Entity<RepoView>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        ensure_keys(cx);
        let diff = cx.new(|cx| DiffView::new(repo.clone(), window, cx).with_host_controls());
        let summary = cx.new(|cx| InputState::new(window, cx).placeholder("Summary (required)"));
        let description = cx.new(|cx| {
            TextareaState::new(window, cx)
                .placeholder("Description")
                .auto_grow(3, 10)
        });
        let subs = vec![
            cx.subscribe_in(
                &repo,
                window,
                |this, _, ev: &RepoEvent, window, cx| match ev {
                    RepoEvent::ModelChanged => this.on_model_changed(window, cx),
                    RepoEvent::SelectionChanged => this.on_selection_changed(cx),
                    RepoEvent::OperationsChanged => cx.notify(),
                    _ => {}
                },
            ),
            cx.subscribe_in(&diff, window, |this, _, ev: &DiffViewEvent, window, cx| {
                this.on_diff_event(ev, window, cx)
            }),
            // Settings ▸ Diff sets list/tree and the order too.
            cx.observe_global::<crate::state::UiPrefsStore>(|this, cx| {
                let (view, sort) = layout_from_prefs(&crate::state::ui_prefs(cx).changes);
                if (view, sort) != (this.view, this.sort) {
                    this.view = view;
                    this.sort = sort;
                    this.relayout(cx);
                }
            }),
            cx.subscribe_in(
                &summary,
                window,
                |this, state, ev: &InputEvent, window, cx| match ev {
                    InputEvent::Change => {
                        this.draft.draft.summary = state.read(cx).value().to_string();
                        this.save_draft(cx);
                        cx.notify();
                    }
                    InputEvent::PressEnter {
                        secondary: true, ..
                    } => this.commit(false, window, cx),
                    InputEvent::PressEnter { .. } => {
                        this.description.update(cx, |d, cx| d.focus(window, cx))
                    }
                    _ => {}
                },
            ),
            cx.subscribe_in(
                &description,
                window,
                |this, state, ev: &InputEvent, window, cx| match ev {
                    InputEvent::Change => {
                        this.draft.draft.description = state.read(cx).value().to_string();
                        this.save_draft(cx);
                        cx.notify();
                    }
                    InputEvent::PressEnter {
                        secondary: true, ..
                    } => this.commit(false, window, cx),
                    _ => {}
                },
            ),
        ];
        Self {
            repo,
            diff,
            workdir: None,
            items: Default::default(),
            rows: Default::default(),
            view: layout_from_prefs(&crate::state::ui_prefs(cx).changes).0,
            sort: layout_from_prefs(&crate::state::ui_prefs(cx).changes).1,
            collapsed: HashSet::new(),
            collapsed_sections: HashSet::new(),
            selection: ListSelection::default(),
            pushed: None,
            list_focus: cx.focus_handle(),
            scrolls: Default::default(),
            split: cx.new(|_| ResizableState::default()),
            pane_size: Default::default(),
            split_size: Default::default(),
            summary,
            description,
            draft: DraftState::default(),
            _prefill_task: None,
            _amend_task: None,
            identity: None,
            _identity_task: None,
            ai: AiState::default(),
            _subs: subs,
        }
    }

    // ------------------------------------------------------------- model

    fn on_model_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.workdir.is_none() {
            let workdir = self.repo.read(cx).repo().workdir.clone();
            self.draft = cx.default_global::<Drafts>().0.get(&workdir);
            self.workdir = Some(workdir);
            self.push_draft_to_inputs(window, cx);
        }
        let old = self.flat();
        {
            let status = &self.repo.read(cx).model().status;
            for s in Section::ALL {
                self.items[ix(s)] = lists::section_items(status, s);
            }
        }
        self.rebuild_rows();
        let new = self.flat();
        self.selection.revalidate(&old, &new, true);
        self.sync_selection(cx);
        self.load_prefill(window, cx);
        self.load_identity(cx);
        cx.notify();
    }

    /// Reads who commits (git config) in the background; refreshed with
    /// every reload so a changed config shows up.
    fn load_identity(&mut self, cx: &mut Context<Self>) {
        if self._identity_task.is_some() {
            return;
        }
        let repo = self.repo.read(cx).repo().clone();
        let work = cx.background_spawn(async move {
            let get = |k: &str| repo.config_get(k).ok().flatten().filter(|v| !v.is_empty());
            Identity {
                name: get("user.name"),
                email: get("user.email"),
            }
        });
        self._identity_task = Some(cx.spawn(async move |this, cx| {
            let identity = work.await;
            this.update(cx, |this, cx| {
                this._identity_task = None;
                if this.identity.as_ref() != Some(&identity) {
                    this.identity = Some(identity);
                    cx.notify();
                }
            })
            .ok();
        }));
    }

    fn rebuild_rows(&mut self) {
        for s in Section::ALL {
            self.rows[ix(s)] =
                lists::build_rows(s, &self.items[ix(s)], self.sort, self.view, &self.collapsed);
        }
    }

    /// Rebuilds after a view change (sort, view mode, folder toggles):
    /// rows that disappeared are deselected, nothing else moves.
    fn relayout(&mut self, cx: &mut Context<Self>) {
        let old = self.flat();
        self.rebuild_rows();
        let new = self.flat();
        self.selection.revalidate(&old, &new, false);
        self.sync_selection(cx);
        cx.notify();
    }

    fn section_visible(&self, s: Section) -> bool {
        s != Section::Conflicts || !self.items[ix(s)].is_empty()
    }

    /// Every navigable row, top to bottom.
    fn flat(&self) -> Vec<FlatRow> {
        Section::ALL
            .into_iter()
            .filter(|s| self.section_visible(*s) && !self.collapsed_sections.contains(s))
            .flat_map(|s| self.rows[ix(s)].iter().map(move |r| (s, r.key.clone())))
            .collect()
    }

    fn keys(&self, s: Section) -> Vec<String> {
        self.rows[ix(s)].iter().map(|r| r.key.clone()).collect()
    }

    fn selected_rows(&self) -> Vec<Row> {
        let Some(s) = self.selection.section() else {
            return Vec::new();
        };
        self.rows[ix(s)]
            .iter()
            .filter(|r| self.selection.contains(&r.key))
            .cloned()
            .collect()
    }

    /// The pane's diff (also shown in the centre when expanded).
    pub(crate) fn diff(&self) -> &Entity<DiffView> {
        &self.diff
    }

    /// One file is selected, so the diff shows something.
    pub(crate) fn has_diff(&self) -> bool {
        self.single_selected_file().is_some()
    }

    /// The selected file's side, in a few words.
    pub(crate) fn context_label(&self) -> (String, String) {
        let side = match self.single_selected_file() {
            Some((Section::Staged, _)) => "Staged",
            Some((Section::Conflicts, _)) => "Conflict",
            Some(_) => "Unstaged",
            None => "",
        };
        ("Working copy".into(), side.into())
    }

    /// What a popped-out diff window shows: the selected file.
    pub(crate) fn snapshot(&self) -> Option<crate::diff_focus::Snapshot> {
        use git_core::log::ChangeStatus;
        use git_core::status::FileState;
        let (section, f) = self.single_selected_file()?;
        let status = match f.state {
            FileState::Added | FileState::Untracked => ChangeStatus::Added,
            FileState::Deleted => ChangeStatus::Deleted,
            FileState::Renamed => ChangeStatus::Renamed(100),
            FileState::Copied => ChangeStatus::Copied(100),
            FileState::TypeChanged => ChangeStatus::TypeChanged,
            _ => ChangeStatus::Modified,
        };
        let (id, subject) = self.context_label();
        Some(crate::diff_focus::Snapshot {
            context_id: id,
            context_subject: subject,
            files: vec![crate::commit_details::FileEntry {
                path: f.path.clone(),
                old_path: f.orig_path.clone(),
                status,
                additions: 0,
                deletions: 0,
                binary: false,
                untracked: f.is_untracked(),
            }],
            sources: vec![DiffSource::WorkingCopy {
                path: f.path.clone(),
                staged: section.is_staged(),
            }],
            whole: None,
            selected: Some(0),
        })
    }

    fn single_selected_file(&self) -> Option<(Section, FileItem)> {
        let s = self.selection.section()?;
        let key = self.selection.single()?;
        let row = self.rows[ix(s)].iter().find(|r| r.key == key)?;
        row.file().map(|f| (s, f.clone()))
    }

    // ------------------------------------------------------------- selection

    /// Pushes the local selection to the repo selection and the diff view.
    fn sync_selection(&mut self, cx: &mut Context<Self>) {
        let single = self.single_selected_file();
        let (source, mode) = match &single {
            Some((s, f)) => (
                Some(DiffSource::WorkingCopy {
                    path: f.path.clone(),
                    staged: s.is_staged(),
                }),
                match s {
                    Section::Unstaged => Some(StagingMode::Unstaged),
                    Section::Staged => Some(StagingMode::Staged),
                    Section::Conflicts => None,
                },
            ),
            None => (None, None),
        };
        self.diff.update(cx, |d, cx| {
            d.set_staging_mode(mode, cx);
            d.set_source(source, cx);
        });
        // Only steer the shared selection while the working copy is shown.
        if !self.repo.read(cx).selection().is_working_copy() {
            return;
        }
        let wanted = match single {
            Some((s, f)) => Selection::File {
                origin: FileOrigin::WorkingCopy {
                    staged: s.is_staged(),
                },
                path: f.path,
            },
            None => Selection::WorkingCopy,
        };
        self.pushed = Some(wanted.clone());
        if self.repo.read(cx).selection() != &wanted {
            self.repo.update(cx, |rv, cx| rv.select(wanted, cx));
        }
    }

    /// Someone else changed the repo selection: follow it.
    fn on_selection_changed(&mut self, cx: &mut Context<Self>) {
        let sel = self.repo.read(cx).selection().clone();
        if self.pushed.as_ref() == Some(&sel) {
            return;
        }
        match sel.file() {
            Some((FileOrigin::WorkingCopy { staged }, path)) => {
                let conflicted = self.items[ix(Section::Conflicts)]
                    .iter()
                    .any(|i| i.path == path);
                let section = if conflicted {
                    Section::Conflicts
                } else if *staged {
                    Section::Staged
                } else {
                    Section::Unstaged
                };
                self.selection.select_only(section, &section.file_key(path));
                self.scroll_to_focus();
            }
            _ if sel == Selection::WorkingCopy => self.selection.clear(),
            _ => return,
        }
        self.sync_selection(cx);
        cx.notify();
    }

    fn scroll_to_focus(&self) {
        let (Some(s), Some(key)) = (self.selection.section(), self.selection.focus()) else {
            return;
        };
        if let Some(i) = self.rows[ix(s)].iter().position(|r| r.key == key) {
            self.scrolls[ix(s)].scroll_to_item(i, ScrollStrategy::Nearest);
        }
    }

    fn click_row(
        &mut self,
        section: Section,
        row_ix: usize,
        ev: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(row) = self.rows[ix(section)].get(row_ix).cloned() else {
            return;
        };
        window.focus(&self.list_focus, cx);
        let m = ev.modifiers();
        let mods = ClickMods {
            toggle: m.secondary(cx),
            range: m.shift,
        };
        if ev.click_count() >= 2 && !mods.toggle && !mods.range {
            match &row.kind {
                RowKind::Folder { .. } => self.toggle_folder(&row.key, cx),
                RowKind::File(f) if section == Section::Conflicts => {
                    self.selection.select_only(section, &row.key);
                    let repo = self.repo.clone();
                    crate::conflict_view::open(repo, Some(f.path.clone()), window, cx);
                }
                RowKind::File(_) => {
                    let cmd = menu::toggle_cmd(section, row.paths(), &self.items[ix(section)]);
                    self.run_cmd(cmd, window, cx);
                }
            }
            return;
        }
        let keys = self.keys(section);
        self.selection.click(section, &row.key, &keys, mods);
        self.sync_selection(cx);
        cx.notify();
    }

    fn right_click(&mut self, section: Section, row_ix: usize, cx: &mut Context<Self>) {
        let Some(key) = self.rows[ix(section)].get(row_ix).map(|r| r.key.clone()) else {
            return;
        };
        if !self.selection.contains(&key) {
            self.selection.select_only(section, &key);
            self.sync_selection(cx);
            cx.notify();
        }
    }

    fn step(&mut self, delta: isize, extend: bool, cx: &mut Context<Self>) {
        if self.selection.step(&self.flat(), delta, extend) {
            self.scroll_to_focus();
            self.sync_selection(cx);
            cx.notify();
        }
    }

    fn select_all(&mut self, cx: &mut Context<Self>) {
        let s = self.selection.section().unwrap_or(Section::Unstaged);
        let keys = self.keys(s);
        self.selection.select_all(s, &keys);
        self.sync_selection(cx);
        cx.notify();
    }

    fn toggle_folder(&mut self, key: &str, cx: &mut Context<Self>) {
        if !self.collapsed.remove(key) {
            self.collapsed.insert(key.to_string());
        }
        self.relayout(cx);
    }

    fn toggle_section(&mut self, s: Section, cx: &mut Context<Self>) {
        if !self.collapsed_sections.remove(&s) {
            self.collapsed_sections.insert(s);
            if self.selection.section() == Some(s) {
                self.selection.clear();
                self.sync_selection(cx);
            }
        }
        cx.notify();
    }

    fn set_view(&mut self, view: ViewMode, cx: &mut Context<Self>) {
        if self.view != view {
            self.view = view;
            self.remember_layout(cx);
            self.relayout(cx);
        }
    }

    fn set_sort(&mut self, sort: SortMode, cx: &mut Context<Self>) {
        if self.sort != sort {
            self.sort = sort;
            self.remember_layout(cx);
            self.relayout(cx);
        }
    }

    /// Persists list/tree and the sort order (`state::UiPrefs::changes`).
    fn remember_layout(&self, cx: &mut Context<Self>) {
        let prefs = layout_to_prefs(self.view, self.sort);
        crate::state::update_ui_prefs(cx, |p| p.changes = prefs);
    }

    // ------------------------------------------------------------- actions

    /// Space / Enter: stage the selected unstaged files, unstage the staged
    /// ones, mark conflicts resolved.
    fn toggle_stage_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(s) = self.selection.section() else {
            return;
        };
        if self.selection.is_empty() {
            return;
        }
        let paths = menu::row_paths(&self.selected_rows());
        if paths.is_empty() {
            return;
        }
        let cmd = menu::toggle_cmd(s, paths, &self.items[ix(s)]);
        self.run_cmd(cmd, window, cx);
    }

    fn discard_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.selection.section() != Some(Section::Unstaged) {
            return;
        }
        let paths = menu::row_paths(&self.selected_rows());
        let (tracked, untracked) =
            menu::split_untracked(&paths, &self.items[ix(Section::Unstaged)]);
        self.run_cmd(MenuCmd::Discard { tracked, untracked }, window, cx);
    }

    fn drop_files(
        &mut self,
        to: Section,
        d: &DraggedFiles,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let cmd = match (d.from, to) {
            (Section::Unstaged, Section::Staged) => MenuCmd::Stage(d.paths.clone()),
            (Section::Conflicts, Section::Staged) => MenuCmd::MarkResolved(d.paths.clone()),
            (Section::Staged, Section::Unstaged) => menu::toggle_cmd(
                Section::Staged,
                d.paths.clone(),
                &self.items[ix(Section::Staged)],
            ),
            _ => return,
        };
        self.run_cmd(cmd, window, cx);
    }

    fn run_cmd(&mut self, cmd: MenuCmd, window: &mut Window, cx: &mut Context<Self>) {
        let workdir = self.repo.read(cx).repo().workdir.clone();
        match cmd {
            MenuCmd::Stage(p) => self.repo.update(cx, |rv, cx| ops::stage(rv, p, window, cx)),
            MenuCmd::Unstage(p) => self
                .repo
                .update(cx, |rv, cx| ops::unstage(rv, p, window, cx)),
            MenuCmd::StageAll => self
                .repo
                .update(cx, |rv, cx| ops::stage_all(rv, window, cx)),
            MenuCmd::UnstageAll => self
                .repo
                .update(cx, |rv, cx| ops::unstage_all(rv, window, cx)),
            MenuCmd::MarkResolved(p) => self
                .repo
                .update(cx, |rv, cx| ops::mark_resolved(rv, p, window, cx)),
            MenuCmd::Resolve(path) => {
                let key = Section::Conflicts.file_key(&path);
                self.selection.select_only(Section::Conflicts, &key);
                self.sync_selection(cx);
                crate::conflict_view::open(self.repo.clone(), Some(path), window, cx);
            }
            MenuCmd::Discard { tracked, untracked } => self.repo.update(cx, |rv, cx| {
                ops::discard(rv, tracked, untracked, window, cx)
            }),
            MenuCmd::Ignore(pattern, target) => self
                .repo
                .update(cx, |rv, cx| ops::ignore(rv, pattern, target, window, cx)),
            MenuCmd::Open(p) => crate::integrations::open_in_editor(workdir.join(p), window, cx),
            MenuCmd::OpenInEditor(p) => {
                crate::editor::open_file(&self.repo, p.into(), None, window, cx)
            }
            MenuCmd::Reveal(p) => {
                ops::open_path(ops::OpenKind::Reveal, workdir.join(p), window, cx)
            }
            MenuCmd::CopyPaths(p) => ops::copy_text(p.join("\n"), cx),
            MenuCmd::CopyFullPaths(p) => ops::copy_text(
                p.iter()
                    .map(|p| workdir.join(p).display().to_string())
                    .collect::<Vec<_>>()
                    .join("\n"),
                cx,
            ),
        }
        cx.notify();
    }

    fn on_diff_event(&mut self, ev: &DiffViewEvent, window: &mut Window, cx: &mut Context<Self>) {
        match ev {
            DiffViewEvent::LinesAction {
                file,
                selection,
                action,
            } => {
                let (file, selection, action) = (file.clone(), selection.clone(), *action);
                self.repo.update(cx, |rv, cx| {
                    ops::line_action(rv, file, selection, action, window, cx)
                });
            }
            DiffViewEvent::Loaded | DiffViewEvent::Comment(_) => {}
        }
    }

    fn context_menu(
        &self,
        pane: WeakEntity<Self>,
        section: Section,
        row_ix: usize,
        menu: PopupMenu,
    ) -> PopupMenu {
        let Some(row) = self.rows[ix(section)].get(row_ix) else {
            return menu;
        };
        let rows = if self.selection.contains(&row.key) {
            self.selected_rows()
        } else {
            vec![row.clone()]
        };
        let entries = menu::menu_entries(section, &rows, &self.items[ix(section)]);
        fill_menu(pane, entries, menu)
    }

    fn header_menu(&self, pane: WeakEntity<Self>, s: Section, menu: PopupMenu) -> PopupMenu {
        let entries = menu::header_menu_entries(s, &self.items[ix(s)]);
        fill_menu(pane, entries, menu)
    }

    // ------------------------------------------------------------- commit

    fn save_draft(&self, cx: &mut Context<Self>) {
        if let Some(w) = &self.workdir {
            cx.default_global::<Drafts>().0.put(w, self.draft.clone());
        }
    }

    fn push_draft_to_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (s, d) = (
            self.draft.draft.summary.clone(),
            self.draft.draft.description.clone(),
        );
        self.summary.update(cx, |i, cx| {
            if i.value().as_ref() != s {
                i.set_value(s, window, cx)
            }
        });
        self.description.update(cx, |i, cx| {
            if i.value().as_ref() != d {
                i.set_value(d, window, cx)
            }
        });
        cx.notify();
    }

    /// Loads git's prepared message (merge, cherry-pick, revert, squash) in
    /// the background and fills an empty box with it.
    fn load_prefill(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let repo = self.repo.read(cx).repo().clone();
        let work =
            cx.background_spawn(
                async move { git_core::commit::prefill_message(&repo).ok().flatten() },
            );
        self._prefill_task = Some(cx.spawn_in(window, async move |this, cx| {
            let prefill = work.await;
            this.update_in(cx, |this, window, cx| {
                let before = this.draft.clone();
                this.draft.apply_prefill(prefill.as_deref());
                if this.draft != before {
                    this.save_draft(cx);
                    this.push_draft_to_inputs(window, cx);
                }
            })
            .ok();
        }));
    }

    fn set_amend(&mut self, on: bool, window: &mut Window, cx: &mut Context<Self>) {
        if !on {
            self.draft.set_amend(false, None);
            self.save_draft(cx);
            self.push_draft_to_inputs(window, cx);
            return;
        }
        let repo = self.repo.read(cx).repo().clone();
        let work = cx
            .background_spawn(async move { git_core::commit::head_message(&repo).ok().flatten() });
        self._amend_task = Some(cx.spawn_in(window, async move |this, cx| {
            let message = work.await;
            this.update_in(cx, |this, window, cx| {
                this.draft.set_amend(true, message.as_deref());
                this.save_draft(cx);
                this.push_draft_to_inputs(window, cx);
            })
            .ok();
        }));
    }

    fn commit_context(&self, cx: &App) -> CommitContext {
        let rv = self.repo.read(cx);
        let model = rv.model();
        CommitContext {
            staged: self.items[ix(Section::Staged)].len(),
            unstaged: self.items[ix(Section::Unstaged)].len(),
            conflicts: self.items[ix(Section::Conflicts)].len(),
            branch: model.current_branch().map(str::to_string),
            head_short: model.head_oid().map(|o| o.short().to_string()),
            concluding: match &model.op_state {
                Some(OpState::Merge { .. }) => Some(Concluding::Merge),
                Some(OpState::CherryPick { .. }) => Some(Concluding::CherryPick),
                Some(OpState::Revert { .. }) => Some(Concluding::Revert),
                Some(OpState::Rebase(_)) => Some(Concluding::Rebase),
                _ => None,
            },
            busy: !rv.running_ops().is_empty(),
        }
    }

    fn commit(&mut self, push: bool, window: &mut Window, cx: &mut Context<Self>) {
        let ctx = self.commit_context(cx);
        let state = button_state(&self.draft.draft, &ctx);
        if !state.enabled || (push && !state.can_push) {
            return;
        }
        let d = &self.draft.draft;
        let opts = CommitOptions {
            summary: d.summary.trim().to_string(),
            description: d.description.clone(),
            amend: d.amend,
            signoff: d.signoff,
            no_verify: d.no_verify,
            ..Default::default()
        };
        let stage_all = state.stage_all;
        let label = if d.amend {
            "Amend commit".to_string()
        } else if stage_all {
            format!("Stage all and commit {}", opts.summary)
        } else {
            format!("Commit {}", opts.summary)
        };
        let pane = cx.entity().downgrade();
        let branch = ctx.branch.clone();
        self.repo.update(cx, |rv, cx| {
            rv.run_git_op_then(
                GitOp::undoable(label),
                move |c| {
                    if stage_all {
                        git_core::stage::stage_all(&c.repo)?;
                    }
                    Ok(git_core::commit::commit(&c.repo, &opts)?)
                },
                move |rv, _oid, window, cx| {
                    pane.update(cx, |p, cx| p.after_commit(window, cx)).ok();
                    if push && let Some(b) = branch {
                        push_branch(rv, b, window, cx);
                    }
                },
                window,
                cx,
            )
            .detach();
        });
    }

    fn after_commit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.ai = AiState::default();
        self.draft.clear_after_commit();
        self.save_draft(cx);
        self.push_draft_to_inputs(window, cx);
    }

    // ------------------------------------------------------- generate

    /// What a generated message describes, mirroring the Commit button:
    /// the amended commit, every change ("Stage all & commit"), or what is
    /// staged. `None` when there is nothing to describe.
    fn message_scope(&self, cx: &App) -> Option<git_core::commit::MessageScope> {
        use git_core::commit::MessageScope;
        let ctx = self.commit_context(cx);
        let state = button_state(&self.draft.draft, &ctx);
        if self.draft.draft.amend {
            ctx.head_short.is_some().then_some(MessageScope::Amend)
        } else if state.stage_all {
            Some(MessageScope::All)
        } else if ctx.staged > 0 {
            Some(MessageScope::Staged)
        } else {
            None
        }
    }

    /// Asks the commit agent (picked with ▾, else the first one installed)
    /// for a message and fills Summary and Description with it. Never
    /// commits.
    fn generate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.ai.running.is_some() || self.ai.task.is_some() {
            return;
        }
        let Some(scope) = self.message_scope(cx) else {
            self.ai.error = Some("Nothing to describe yet: change or stage some files.".into());
            cx.notify();
            return;
        };
        let cfg = crate::terminal::terminal_config(cx);
        let picked = cfg.commit_agent_picked();
        let agents = cfg.commit_agents.clone();
        let repo = self.repo.read(cx).repo().clone();
        let workdir = repo.workdir.clone();
        // The author's own words guide the agent; a message we generated
        // ourselves does not.
        let current = self.draft.draft.message();
        let draft = match &self.ai.filled {
            Some((m, _)) if *m == current => String::new(),
            _ if self.draft.draft.amend => String::new(),
            _ => current,
        };
        let amend = scope == git_core::commit::MessageScope::Amend;
        self.ai.error = None;
        let work = cx.background_spawn(async move {
            let agent = picked.or_else(|| crate::commit_ai::first_installed(&agents));
            let context =
                git_core::commit::message_context(&repo, scope, crate::commit_ai::RECENT_SUBJECTS);
            (agent, context)
        });
        self.ai.running = None;
        self.ai.task = Some(cx.spawn_in(window, async move |this, cx| {
            let (agent, context) = work.await;
            let started = this.update_in(cx, |this, _window, cx| {
                let fail = |this: &mut Self, msg: String, cx: &mut Context<Self>| {
                    this.ai.task = None;
                    this.ai.error = Some(msg);
                    cx.notify();
                    None
                };
                let Some(agent) = agent else {
                    return fail(this, crate::commit_ai::GenError::NoAgent.to_string(), cx);
                };
                let context = match context {
                    Ok(c) if !c.is_empty() => c,
                    Ok(_) => return fail(this, "There are no changes to describe.".into(), cx),
                    Err(e) => return fail(this, format!("Couldn't read the changes: {e}"), cx),
                };
                if crate::terminal::terminal_config(cx).commit_agent.is_empty() {
                    // Remember the one found, so ▾ shows what is used.
                    let name = agent.name.clone();
                    crate::terminal::update_terminal_config(cx, |c| c.commit_agent = name);
                }
                let prompt = crate::commit_ai::build_prompt(&context, &draft, amend);
                let command = agent.command().unwrap_or_default();
                let (generation, rx) =
                    crate::commit_ai::Generation::start(&command, &workdir, prompt);
                this.ai.running = Some((agent.name.clone(), generation));
                cx.notify();
                Some((agent.name, rx))
            });
            let Ok(Some((name, rx))) = started else {
                return;
            };
            // Cancelled: the sender is gone and nothing changes.
            let Ok(result) = rx.await else { return };
            this.update_in(cx, |this, window, cx| {
                this.ai.running = None;
                this.ai.task = None;
                match result {
                    Ok((summary, description)) => {
                        let before = (
                            this.draft.draft.summary.clone(),
                            this.draft.draft.description.clone(),
                        );
                        this.draft.draft.summary = summary;
                        this.draft.draft.description = description;
                        this.ai.restore = (!before.0.trim().is_empty()
                            || !before.1.trim().is_empty())
                        .then_some(before);
                        this.ai.filled = Some((this.draft.draft.message(), name));
                        this.save_draft(cx);
                        this.push_draft_to_inputs(window, cx);
                        this.summary.update(cx, |i, cx| i.focus(window, cx));
                    }
                    Err(e) => this.ai.error = Some(e.to_string()),
                }
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    fn cancel_generate(&mut self, cx: &mut Context<Self>) {
        // Dropping the generation stops the agent's process group.
        self.ai.running = None;
        self.ai.task = None;
        cx.notify();
    }

    /// Puts back the message the last generation replaced.
    fn restore_message(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((s, d)) = self.ai.restore.take() {
            self.draft.draft.summary = s;
            self.draft.draft.description = d;
            self.ai.filled = None;
            self.save_draft(cx);
            self.push_draft_to_inputs(window, cx);
        }
    }

    /// The Generate button (or the agent at work with Cancel) and a line
    /// under the message: the error, or which agent wrote it with Restore.
    fn render_generate(&self, cx: &mut Context<Self>) -> (AnyElement, Option<AnyElement>) {
        let muted = cx.theme().muted_foreground;
        let cfg = crate::terminal::terminal_config(cx);
        let current = cfg.commit_agent_picked().map(|a| a.name);
        let scope = self.message_scope(cx);
        if self.ai.task.is_some() {
            let who = self
                .ai
                .running
                .as_ref()
                .map(|(n, _)| format!("{n} is writing…"))
                .unwrap_or_else(|| "Reading the changes…".into());
            let button = h_flex()
                .ml_auto()
                .gap_1p5()
                .items_center()
                .child(gpui_kit::component::spinner::Spinner::new().xsmall())
                .child(div().text_xs().text_color(muted).child(who))
                .child(
                    Button::new("ai-cancel")
                        .ghost()
                        .xsmall()
                        .label("Cancel")
                        .on_click(cx.listener(|this, _, _, cx| this.cancel_generate(cx))),
                )
                .into_any_element();
            return (button, None);
        }
        let tip = match (&current, scope) {
            (_, None) => "Change or stage files first".to_string(),
            (Some(n), Some(_)) => format!("Write the summary and description with {n}"),
            (None, Some(_)) => "Write the summary and description with your agent CLI".into(),
        };
        let pane = cx.entity().downgrade();
        let agents = cfg.commit_agents.clone();
        let button = DropdownButton::new("ai-generate")
            .ghost()
            .xsmall()
            .ml_auto()
            .button(
                Button::new("ai-generate-run")
                    .ghost()
                    .xsmall()
                    .icon(Icon::new(IconName::Sparkles))
                    .label("Generate")
                    .disabled(scope.is_none())
                    .tooltip(tip)
                    .on_click(cx.listener(|this, _, window, cx| this.generate(window, cx))),
            )
            .menu_accessibility_label("Choose the agent that writes the message")
            .dropdown_menu(move |mut menu, _, _| {
                menu = menu.label("Write the message with");
                for agent in &agents {
                    let name = agent.name.clone();
                    let pane = pane.clone();
                    menu = menu.item(
                        PopupMenuItem::new(agent.name.clone())
                            .checked(current.as_deref() == Some(agent.name.as_str()))
                            .on_click(move |_, window, cx| {
                                let name = name.clone();
                                crate::terminal::update_terminal_config(cx, |c| {
                                    c.commit_agent = name
                                });
                                pane.update(cx, |p, cx| {
                                    p.ai.error = None;
                                    p.generate(window, cx)
                                })
                                .ok();
                            }),
                    );
                }
                menu
            })
            .into_any_element();
        let line = if let Some(err) = &self.ai.error {
            Some(
                div()
                    .text_xs()
                    .text_color(theme::removed(cx))
                    .child(format!("⚠ {err}"))
                    .into_any_element(),
            )
        } else if let Some((msg, name)) = &self.ai.filled
            && *msg == self.draft.draft.message()
        {
            Some(
                h_flex()
                    .gap_1()
                    .items_center()
                    .text_xs()
                    .text_color(muted)
                    .child(
                        div()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(format!("Written by {name}. Check it before you commit.")),
                    )
                    .when(self.ai.restore.is_some(), |d| {
                        d.child(
                            Button::new("ai-restore")
                                .link()
                                .xsmall()
                                .label("Restore mine")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.restore_message(window, cx)
                                })),
                        )
                    })
                    .into_any_element(),
            )
        } else {
            None
        };
        (button, line)
    }

    // ------------------------------------------------------------- render

    fn render_toolbar(&self, cx: &mut Context<Self>) -> AnyElement {
        let total: usize = Section::ALL.iter().map(|s| self.items[ix(*s)].len()).sum();
        let sort = self.sort;
        let pane = cx.entity().downgrade();
        crate::ui::pane_header("Working Copy", cx)
            .child(crate::ui::chip(
                if total == 1 {
                    "1 change".to_string()
                } else {
                    format!("{total} changes")
                },
                cx,
            ))
            .child(div().flex_1())
            .child(
                ButtonGroup::new("changes-view")
                    .ghost()
                    .xsmall()
                    .child(
                        Button::new("view-list")
                            .icon(Icon::new(IconName::List))
                            .selected(self.view == ViewMode::List)
                            .tooltip("Flat list")
                            .on_click(
                                cx.listener(|this, _, _, cx| this.set_view(ViewMode::List, cx)),
                            ),
                    )
                    .child(
                        Button::new("view-tree")
                            .icon(Icon::new(IconName::ListTree))
                            .selected(self.view == ViewMode::Tree)
                            .tooltip("Group by folder")
                            .on_click(
                                cx.listener(|this, _, _, cx| this.set_view(ViewMode::Tree, cx)),
                            ),
                    ),
            )
            .child(
                Button::new("sort")
                    .icon(Icon::new(IconName::ArrowUpDown))
                    .ghost()
                    .xsmall()
                    .tooltip(SharedString::from(format!("Sort: {}", sort.label())))
                    .dropdown_menu(move |menu, _, _| {
                        let mut menu = menu;
                        for mode in SortMode::ALL {
                            let pane = pane.clone();
                            menu = menu.item(
                                PopupMenuItem::new(mode.label())
                                    .checked(sort == mode)
                                    .on_click(move |_, _, cx| {
                                        pane.update(cx, |p, cx| p.set_sort(mode, cx)).ok();
                                    }),
                            );
                        }
                        menu
                    }),
            )
            .into_any_element()
    }

    fn render_header(&self, s: Section, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let count = self.items[ix(s)].len();
        let collapsed = self.collapsed_sections.contains(&s);
        let muted = theme.muted_foreground;
        let title_color = if s == Section::Conflicts {
            theme::conflict(cx)
        } else {
            theme.foreground
        };
        let hover = theme.list_hover;
        let mut row = h_flex()
            .id(SharedString::from(format!("header-{}", s.title())))
            .h(px(HEADER_HEIGHT))
            .flex_none()
            .pl(px(6.))
            .pr(px(6.))
            .gap_1p5()
            .border_b_1()
            .border_color(theme::hairline(cx))
            .hover(move |st| st.bg(hover))
            .child(
                div()
                    .w(px(14.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        Icon::new(if collapsed {
                            IconName::ChevronRight
                        } else {
                            IconName::ChevronDown
                        })
                        .size(px(12.))
                        .text_color(muted),
                    ),
            )
            .when(s == Section::Conflicts, |d| {
                d.child(status_badge("U", theme::conflict(cx)))
            })
            .child(
                div()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(title_color)
                    .child(s.title()),
            )
            .child(crate::ui::chip(count.to_string(), cx))
            .child(div().flex_1())
            .on_click(cx.listener(move |this, _, _, cx| this.toggle_section(s, cx)));
        match s {
            Section::Unstaged => {
                row = row.child(
                    Button::new("stage-all")
                        .icon(Icon::new(IconName::Plus))
                        .label("Stage All")
                        .ghost()
                        .xsmall()
                        .disabled(count == 0)
                        .tooltip("Stage every unstaged file")
                        .on_click(cx.listener(|this, _, window, cx| {
                            cx.stop_propagation();
                            this.repo
                                .update(cx, |rv, cx| ops::stage_all(rv, window, cx));
                        })),
                );
            }
            Section::Staged => {
                row = row.child(
                    Button::new("unstage-all")
                        .icon(Icon::new(IconName::Minus))
                        .label("Unstage All")
                        .ghost()
                        .xsmall()
                        .disabled(count == 0)
                        .tooltip("Move every staged file back to unstaged")
                        .on_click(cx.listener(|this, _, window, cx| {
                            cx.stop_propagation();
                            this.repo
                                .update(cx, |rv, cx| ops::unstage_all(rv, window, cx));
                        })),
                );
            }
            Section::Conflicts => {
                row = row.child(
                    div()
                        .text_xs()
                        .text_color(muted)
                        .child("double-click to resolve"),
                );
            }
        }
        let pane = cx.entity().downgrade();
        row.context_menu(move |menu, _, cx| match pane.upgrade() {
            Some(p) => p.read(cx).header_menu(pane.clone(), s, menu),
            None => menu,
        })
        .into_any_element()
    }

    fn render_row(
        &self,
        s: Section,
        row_ix: usize,
        focused: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let row = &self.rows[ix(s)][row_ix];
        let selected = self.selection.contains(&row.key);
        let fade = {
            let active = cx.theme().list_active;
            let bg = if focused { active } else { active.opacity(0.6) };
            let hover = cx.theme().list_hover;
            crate::motion::fade(
                SharedString::from(format!("ch-bg-{}", row.key)),
                selected.then_some(bg),
                (!selected).then_some(hover),
                window,
                cx,
            )
        };
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let accent = theme::accent(cx);

        let base = h_flex()
            .id(SharedString::from(row.key.clone()))
            .role(gpui_kit::Role::TreeItem)
            .aria_label(row.a11y_label())
            .aria_level(row.depth + 1)
            .aria_selected(selected)
            .when_some(
                match &row.kind {
                    RowKind::Folder { expanded, .. } => Some(*expanded),
                    RowKind::File(_) => None,
                },
                |d, open| d.aria_expanded(open),
            );
        let mut el = fade
            .apply(base)
            .relative()
            .h(px(ROW_HEIGHT))
            .w_full()
            .gap_1p5()
            .pl(px(6. + row.depth as f32 * INDENT))
            .pr(theme::PAD_X)
            .text_sm()
            .when(selected, |d| {
                d.child(
                    div()
                        .absolute()
                        .left_0()
                        .top_0()
                        .bottom_0()
                        .w(px(2.))
                        .when(focused, |d| d.bg(accent))
                        .when(!focused, |d| d.bg(accent.opacity(0.5))),
                )
            });

        let mut tooltip: Option<SharedString> = None;
        match &row.kind {
            RowKind::Folder {
                name,
                expanded,
                files,
                ..
            } => {
                let key = row.key.clone();
                el = el
                    .child(
                        div()
                            .id(SharedString::from(format!("chev-{}", row.key)))
                            .w(px(14.))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                Icon::new(if *expanded {
                                    IconName::ChevronDown
                                } else {
                                    IconName::ChevronRight
                                })
                                .size(px(12.))
                                .text_color(muted),
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.toggle_folder(&key, cx);
                            })),
                    )
                    .child(
                        Icon::new(if *expanded {
                            IconName::FolderOpen
                        } else {
                            IconName::Folder
                        })
                        .size(px(14.))
                        .text_color(muted),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(format!("{name}/")),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(muted)
                            .child(files.len().to_string()),
                    );
            }
            RowKind::File(f) => {
                let color = if f.conflict.is_some() {
                    theme::conflict(cx)
                } else {
                    theme::file_state(f.state, cx)
                };
                tooltip = Some(format!("{} — {}", f.describe(), f.path).into());
                let show_dir = self.view == ViewMode::List && !f.dir().is_empty();
                el = el
                    .child(status_badge(f.letter(), color))
                    .when_some(f.rename_from(), |d, from| {
                        d.child(
                            div()
                                .flex_none()
                                .max_w(px(160.))
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .text_color(muted)
                                .child(format!("{from} →")),
                        )
                    })
                    .child(
                        div()
                            .flex_none()
                            .max_w_full()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .font_weight(FontWeight::MEDIUM)
                            .when(f.state == git_core::status::FileState::Deleted, |d| {
                                d.line_through()
                            })
                            .child(f.name().to_string()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_xs()
                            .text_color(muted)
                            .when(show_dir, |d| d.child(f.dir().to_string())),
                    )
                    .when(f.submodule, |d| {
                        d.child(div().text_xs().text_color(muted).child("submodule"))
                    });
            }
        }

        // Dragging a selected row drags the whole selection.
        let paths = if selected {
            menu::row_paths(&self.selected_rows())
        } else {
            row.paths()
        };
        let drag = DraggedFiles { from: s, paths };
        let pane = cx.entity().downgrade();
        el.when_some(tooltip, |d, t| {
            d.tooltip(move |window, cx| {
                gpui_kit::component::tooltip::Tooltip::new(t.clone()).build(window, cx)
            })
        })
        .on_click(cx.listener(move |this, ev: &ClickEvent, window, cx| {
            this.click_row(s, row_ix, ev, window, cx)
        }))
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |this, _: &MouseDownEvent, _, cx| this.right_click(s, row_ix, cx)),
        )
        .on_drag(drag, |d, _, _, cx| cx.new(|_| d.clone()))
        .test_support()
        .context_menu(move |menu, _, cx| match pane.upgrade() {
            Some(p) => p.read(cx).context_menu(pane.clone(), s, row_ix, menu),
            None => menu,
        })
        .into_any_element()
    }

    fn render_section(&self, s: Section, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let count = self.rows[ix(s)].len();
        let collapsed = self.collapsed_sections.contains(&s);
        let empty_text = match s {
            Section::Unstaged => "No unstaged changes",
            Section::Staged => "Nothing staged. Drag files here or press Space.",
            Section::Conflicts => "",
        };
        let accepts = move |from: Section| {
            matches!(
                (from, s),
                (Section::Unstaged, Section::Staged)
                    | (Section::Conflicts, Section::Staged)
                    | (Section::Staged, Section::Unstaged)
            )
        };
        let drop_bg = theme.drop_target;
        let body: Option<AnyElement> = if collapsed {
            None
        } else if count == 0 {
            Some(
                div()
                    .h(px(ROW_HEIGHT + 8.))
                    .flex_none()
                    .pl(px(26.))
                    .pr(theme::PAD_X)
                    .flex()
                    .items_center()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(empty_text)
                    .into_any_element(),
            )
        } else {
            let list = uniform_list(
                SharedString::from(format!("rows-{}", s.title())),
                count,
                cx.processor(move |this, range: std::ops::Range<usize>, window, cx| {
                    let focused = this.list_focus.contains_focused(window, cx);
                    range
                        .map(|i| this.render_row(s, i, focused, window, cx))
                        .collect::<Vec<_>>()
                }),
            )
            .size_full()
            .track_scroll(&self.scrolls[ix(s)]);
            let list_label = match s {
                Section::Conflicts => "Conflicted files",
                Section::Unstaged => "Unstaged changes",
                Section::Staged => "Staged changes",
            };
            let wrap = div()
                .id(SharedString::from(format!("list-{}", s.title())))
                .role(gpui_kit::Role::Tree)
                .aria_label(list_label);
            Some(match s {
                Section::Conflicts => wrap
                    .flex_none()
                    .h(px(count.min(5) as f32 * ROW_HEIGHT))
                    .child(list)
                    .into_any_element(),
                _ => wrap
                    .flex_1()
                    .min_h(px(ROW_HEIGHT * 2.))
                    .child(list)
                    .into_any_element(),
            })
        };
        let grows = !collapsed && count > 0 && s != Section::Conflicts;
        v_flex()
            .id(SharedString::from(format!("section-{}", s.title())))
            .when(grows, |d| {
                d.flex_1().min_h(px(HEADER_HEIGHT + ROW_HEIGHT * 2.))
            })
            .when(!grows, |d| d.flex_none())
            .child(self.render_header(s, cx))
            .children(body)
            .drag_over::<DraggedFiles>(move |style, d, _, _| {
                if accepts(d.from) {
                    style.bg(drop_bg)
                } else {
                    style
                }
            })
            .on_drop(cx.listener(move |this, d: &DraggedFiles, window, cx| {
                if accepts(d.from) {
                    this.drop_files(s, d, window, cx);
                }
            }))
            .into_any_element()
    }

    fn render_lists(&self, cx: &mut Context<Self>) -> AnyElement {
        let sections: Vec<AnyElement> = Section::ALL
            .into_iter()
            .filter(|s| self.section_visible(*s))
            .map(|s| self.render_section(s, cx))
            .collect();
        v_flex()
            .key_context(KEY_CONTEXT)
            .track_focus(&self.list_focus)
            .size_full()
            .on_action(cx.listener(|this, _: &SelectPrevious, _, cx| this.step(-1, false, cx)))
            .on_action(cx.listener(|this, _: &SelectNext, _, cx| this.step(1, false, cx)))
            .on_action(cx.listener(|this, _: &ExtendSelectionUp, _, cx| this.step(-1, true, cx)))
            .on_action(cx.listener(|this, _: &ExtendSelectionDown, _, cx| this.step(1, true, cx)))
            .on_action(cx.listener(|this, _: &ToggleStage, window, cx| {
                this.toggle_stage_selected(window, cx)
            }))
            .on_action(
                cx.listener(|this, _: &Confirm, window, cx| this.toggle_stage_selected(window, cx)),
            )
            .on_action(cx.listener(|this, _: &SelectAllFiles, _, cx| this.select_all(cx)))
            .on_action(cx.listener(|this, _: &DiscardSelected, window, cx| {
                this.discard_selected(window, cx)
            }))
            .on_action(
                cx.listener(|this, _: &CommitStaged, window, cx| this.commit(false, window, cx)),
            )
            .children(sections)
            .into_any_element()
    }

    fn render_diff(&self, cx: &mut Context<Self>) -> AnyElement {
        if self.single_selected_file().is_some() {
            return self.diff.clone().into_any_element();
        }
        let (icon, title, hint): (IconName, String, &str) = match self.selection.len() {
            0 => (
                IconName::FileDiff,
                "Select a file to see its changes".into(),
                "Pick one in the lists above.",
            ),
            1 => (
                IconName::Folder,
                "Folder selected".into(),
                "Space stages or unstages its files.",
            ),
            n => (
                IconName::Files,
                format!("{n} items selected"),
                "Space stages or unstages them.",
            ),
        };
        crate::ui::empty_state(icon, title, Some(hint.into()), cx).into_any_element()
    }

    /// "Committing as <name> <email>", or what is missing from git config.
    fn render_identity(&self, id: Identity, cx: &App) -> AnyElement {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let row = h_flex()
            .id("committing-as")
            .justify_center()
            .gap_1()
            .min_w_0()
            .text_xs()
            .text_color(muted)
            .child(Icon::new(IconName::UserRound).size(px(12.)).flex_none());
        match identity_line(&id) {
            IdentityLine::Complete { name, email } => row
                .child(div().flex_none().child("Committing as"))
                .child(
                    div()
                        .flex_none()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child(name),
                )
                .child(div().min_w_0().truncate().child(email))
                .into_any_element(),
            IdentityLine::Missing(text) => row
                .text_color(theme::conflict(cx))
                .child(div().min_w_0().truncate().child(format!("⚠ {text}")))
                .tooltip(|window, cx| {
                    Tooltip::new("Set it with: git config --global user.name \"Your Name\"")
                        .build(window, cx)
                })
                .into_any_element(),
        }
    }

    fn render_commit_box(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let ctx = self.commit_context(cx);
        let state: ButtonState = button_state(&self.draft.draft, &ctx);
        let (generate, generate_line) = self.render_generate(cx);
        let draft = &self.draft.draft;
        let (count, level) = summary_remaining(&draft.summary);
        let counter_color: Hsla = match level {
            CounterLevel::Normal => muted,
            CounterLevel::Long => theme::modified(cx),
            CounterLevel::TooLong => theme::removed(cx),
        };
        let amend_note = draft.amend.then(|| {
            let model = self.repo.read(cx).model();
            match model.head_oid() {
                Some(oid) => {
                    let subject = model
                        .commit(&oid)
                        .map(|c| c.subject.clone())
                        .unwrap_or_default();
                    format!("Amending {}  {subject}", oid.short())
                }
                None => "Nothing to amend yet".to_string(),
            }
        });
        let concluding_note = match ctx.concluding {
            Some(Concluding::Merge) => Some("Concluding a merge"),
            Some(Concluding::CherryPick) => Some("Concluding a cherry-pick"),
            Some(Concluding::Revert) => Some("Concluding a revert"),
            Some(Concluding::Rebase) => {
                Some("Rebase in progress: commit, then Continue the rebase")
            }
            None => None,
        };
        let can_push = state.can_push;
        let commit_button = Button::new("commit")
            .primary()
            .flex_1()
            .icon(Icon::new(IconName::Check))
            .label(state.label.clone())
            .disabled(!state.enabled)
            .tooltip(if state.stage_all {
                crate::ui::keys("Stage every change, then commit (⌘↩)")
            } else {
                crate::ui::keys("Commit (⌘↩)")
            })
            .on_click(cx.listener(|this, _, window, cx| this.commit(false, window, cx)));
        let pane = cx.entity().downgrade();
        let commit = DropdownButton::new("commit-dropdown")
            .w_full()
            .button(commit_button)
            .disabled(!state.enabled)
            .dropdown_menu(move |menu, _, _| {
                let pane = pane.clone();
                menu.item(
                    PopupMenuItem::new("Commit and Push")
                        .disabled(!can_push)
                        .on_click(move |_, window, cx| {
                            pane.update(cx, |p, cx| p.commit(true, window, cx)).ok();
                        }),
                )
            });
        let note = |text: String, color: Hsla| {
            div()
                .text_xs()
                .text_color(color)
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .child(text)
        };

        v_flex()
            .flex_none()
            .px(theme::PAD_X)
            .pt_2p5()
            .pb(theme::PAD_X)
            .gap_2()
            .border_t_1()
            .border_color(theme::hairline(cx))
            .bg(theme::surface_side(cx))
            .child(
                Input::new(&self.summary).aria_label("Commit summary").small().suffix(
                    div()
                        .flex_none()
                        .text_xs()
                        .text_color(counter_color)
                        .when(level != CounterLevel::Normal, |d| {
                            d.font_weight(FontWeight::SEMIBOLD)
                        })
                        .child(count.to_string()),
                ),
            )
            .when_some(counter_hint(level), |d, hint| {
                d.child(note(format!("Summary {hint} characters"), counter_color))
            })
            .child(Textarea::new(&self.description).aria_label("Commit description").small())
            .when_some(generate_line, |d, line| d.child(line))
            .child(
                h_flex()
                    .gap_4()
                    .flex_wrap()
                    .items_center()
                    .text_sm()
                    .child(
                        Checkbox::new("amend")
                            .small()
                            .label("Amend")
                            .checked(draft.amend)
                            .on_click(cx.listener(|this, checked: &bool, window, cx| {
                                this.set_amend(*checked, window, cx)
                            })),
                    )
                    .child(
                        Checkbox::new("signoff")
                            .small()
                            .label("Sign-off")
                            .checked(draft.signoff)
                            .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                this.draft.draft.signoff = *checked;
                                this.save_draft(cx);
                                cx.notify();
                            })),
                    )
                    .child(
                        Checkbox::new("no-verify")
                            .small()
                            .label("Skip hooks")
                            .checked(draft.no_verify)
                            .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                this.draft.draft.no_verify = *checked;
                                this.save_draft(cx);
                                cx.notify();
                            })),
                    )
                    .child(generate),
            )
            .when_some(amend_note, |d, text| {
                d.child(note(text, theme::modified(cx)))
            })
            .when_some(concluding_note, |d, text| {
                d.child(note(text.to_string(), theme::conflict(cx)))
            })
            .child(commit)
            .when_some(state.reason, |d, reason| {
                d.child(
                    div()
                        .text_xs()
                        .text_color(muted)
                        .text_center()
                        .child(reason),
                )
            })
            .when_some(self.identity.clone(), |d, id| {
                d.child(self.render_identity(id, cx))
            })
            .into_any_element()
    }
}

/// The boxed status letter (colour plus letter, never colour alone).
fn status_badge(letter: &'static str, color: Hsla) -> impl IntoElement {
    div()
        .size(px(16.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(3.))
        .border_1()
        .border_color(color.opacity(0.7))
        .bg(color.opacity(0.12))
        .text_color(color)
        .text_xs()
        .font_weight(FontWeight::BOLD)
        .child(letter)
}

/// Height under which the changes pane scrolls as a whole.
const PANE_FULL_H: f32 = 640.;
/// Shortest the file lists and the diff get.
const LISTS_MIN_H: f32 = 90.;
const DIFF_MIN_H: f32 = 120.;

impl Render for ChangesPane {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let lists = self.render_lists(cx);
        let diff = self.render_diff(cx);
        let commit_box = self.render_commit_box(cx);
        let this = cx.entity().downgrade();
        // A pane shorter than this (a small window, a drawer) scrolls as a
        // whole, so the lists, the diff and the commit box keep usable
        // heights instead of piling on top of each other.
        let (_, pane_h) = self.pane_size.get();
        let short = pane_h > 0. && pane_h < PANE_FULL_H;
        // The file lists never push the diff below its minimum.
        let (_, split_h) = self.split_size.get();
        let lists_max = if split_h <= 0. {
            2000.
        } else if short {
            // Squeezed: the diff gets most of what there is.
            (split_h * 0.4).min(split_h - DIFF_MIN_H).max(LISTS_MIN_H)
        } else {
            (split_h - DIFF_MIN_H).max(LISTS_MIN_H)
        };
        // While the diff is in the centre, the lists get the room.
        let expanded = self.repo.read(cx).diff_expanded();
        let content = v_flex()
            .w_full()
            .map(|d| if short { d.h(px(PANE_FULL_H)) } else { d.h_full() })
            .child(self.render_toolbar(cx))
            .map(|d| {
                if expanded {
                    return d
                        .child(div().flex_1().min_h_0().child(lists))
                        .child(crate::diff_focus::shown_in_center_bar(
                            self.repo.clone(),
                            cx,
                        ));
                }
                d.child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .relative()
                        .child(
                            v_resizable("changes-split")
                                .with_state(&self.split)
                                .child(
                                    resizable_panel()
                                        .size(px(240.))
                                        .size_range(px(LISTS_MIN_H)..px(lists_max))
                                        .child(lists),
                                )
                                .child(
                                    resizable_panel()
                                        .size_range(px(DIFF_MIN_H)..gpui_kit::Pixels::MAX)
                                        .child(diff),
                                ),
                        )
                        .child(crate::ui::measure(&self.split_size, this.clone())),
                )
            })
            .child(commit_box);
        div()
            .id("changes-pane")
            .size_full()
            .relative()
            .bg(theme::surface_side(cx))
            .when(short, |d| d.overflow_y_scroll())
            .child(crate::ui::measure(&self.pane_size, this))
            .child(content)
            .test_support()
    }
}

/// Adds `entries` to `menu`; a click runs [`ChangesPane::run_cmd`].
fn fill_menu(pane: WeakEntity<ChangesPane>, entries: Vec<MenuEntry>, menu: PopupMenu) -> PopupMenu {
    let mut menu = menu;
    for e in entries {
        menu = match e {
            MenuEntry::Separator => menu.separator(),
            MenuEntry::Item {
                label,
                enabled,
                danger,
                cmd,
            } => {
                let pane = pane.clone();
                let mut item =
                    PopupMenuItem::new(label)
                        .disabled(!enabled)
                        .on_click(move |_, window, cx| {
                            let cmd = cmd.clone();
                            pane.update(cx, |p, cx| p.run_cmd(cmd, window, cx)).ok();
                        });
                if danger {
                    item = item.danger();
                }
                menu.item(item)
            }
        };
    }
    menu
}

/// List/tree and sort order from the persisted preferences.
fn layout_from_prefs(p: &crate::state::ChangesPrefs) -> (ViewMode, SortMode) {
    use crate::state::ChangesSortPref as S;
    let view = if p.tree {
        ViewMode::Tree
    } else {
        ViewMode::List
    };
    let sort = match p.sort {
        S::Path => SortMode::Path,
        S::Name => SortMode::Name,
        S::Status => SortMode::Status,
    };
    (view, sort)
}

fn layout_to_prefs(view: ViewMode, sort: SortMode) -> crate::state::ChangesPrefs {
    use crate::state::ChangesSortPref as S;
    crate::state::ChangesPrefs {
        tree: view == ViewMode::Tree,
        sort: match sort {
            SortMode::Path => S::Path,
            SortMode::Name => S::Name,
            SortMode::Status => S::Status,
        },
    }
}

#[cfg(test)]
mod layout_prefs_tests {
    use super::*;

    #[test]
    fn layout_round_trips_through_prefs() {
        assert_eq!(
            layout_from_prefs(&Default::default()),
            (ViewMode::default(), SortMode::default())
        );
        for view in [ViewMode::List, ViewMode::Tree] {
            for sort in SortMode::ALL {
                assert_eq!(
                    layout_from_prefs(&layout_to_prefs(view, sort)),
                    (view, sort)
                );
            }
        }
    }
}

#[cfg(test)]
mod identity_tests {
    use super::*;

    fn id(name: Option<&str>, email: Option<&str>) -> Identity {
        Identity {
            name: name.map(str::to_string),
            email: email.map(str::to_string),
        }
    }

    #[test]
    fn committing_as_line() {
        assert_eq!(
            identity_line(&id(Some("mee"), Some("mee@example.com"))),
            IdentityLine::Complete {
                name: "mee".into(),
                email: "mee@example.com".into()
            }
        );
        assert_eq!(
            identity_line(&id(None, Some("e"))),
            IdentityLine::Missing("No user.name in git config".into())
        );
        assert_eq!(
            identity_line(&id(Some("n"), None)),
            IdentityLine::Missing("No user.email in git config".into())
        );
        assert!(matches!(identity_line(&id(None, None)), IdentityLine::Missing(t) if t.contains("user.name or user.email")));
    }
}
