//! CONTRACT: the merge conflict resolution tool.
//!
//! * Entry point: [`open`]`(repo: Entity<RepoView>, path: Option<String>,
//!   window, cx)`. Called from the changes pane (double-click a conflicted
//!   file, context menu "Resolve…"), the status bar's "Resolve Conflicts"
//!   button and the `ResolveConflicts` command (palette / Repository menu).
//!   With no conflicts and no session it only shows a notice.
//! * Shown as a sheet over the repository tab, 96 % of the window wide:
//!   three (or four) aligned columns need the whole width, which the
//!   right-hand detail pane can't give; a sheet keeps the graph, selection
//!   and scroll position of the tab underneath untouched, and is how the
//!   other full-size tools (file history, blame) open. Closing it (Esc or
//!   ×) loses nothing: one [`ConflictView`] per repository tab is kept in a
//!   global until the operation finishes, so reopening restores every
//!   choice made so far.
//! * Data: `git_core::conflict` (stages, markers, take ours/theirs, mark
//!   resolved) through [`data`]; the file list comes from
//!   `RepoModel::status` and follows `RepoEvent::ModelChanged`. Every write
//!   goes through `RepoView::run_git_op_then` (`RefreshScope::STATUS`);
//!   Continue uses `run_git_op_outcome` with `ops::continue_op`.
//! * Sides are named by branch ([`labels::side_labels`]); during a rebase
//!   git's "ours" is the upstream, which the column tooltips explain.
//!   Colours: ours blue, theirs orange, unresolved conflicts purple — each
//!   always next to a text label.
//!
//! Layout: file list (kind, ✓ when resolved) | header with navigation
//! (⌥↓ / ⌥↑, "2 of 5 unresolved"), Base toggle and whole-file actions |
//! columns `[Base] | Ours | Result | Theirs`, one row per region of the file:
//! conflicts padded to the same height in every column with per-region
//! buttons and an editable result, unchanged text dimmed and folded. A
//! banner offers Continue / Abort once everything is resolved.
//!
//! Plain, tested logic: [`resolution`] (choices → result text, unresolved
//! counting, navigation, marker detection), [`layout`] (alignment, folding,
//! line numbers), [`labels`] (branch names for merge / rebase /
//! cherry-pick / revert), [`session`] (file list) and [`data`] (loading
//! and writing, with temp-repo tests).

mod data;
mod labels;
mod layout;
mod resolution;
mod session;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;

use git_core::Repo;
use git_core::conflict::{ConflictKind, Region};
use git_core::ops::{OpOutcome, OpState};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{InputEvent, Textarea, TextareaState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Selectable as _, Sizable as _, WindowExt as _,
    h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, AppContext as _, ClickEvent, Context, Entity, FocusHandle, Focusable,
    FontWeight, Global, Hsla, InteractiveElement as _, IntoElement, KeyBinding, ParentElement as _,
    Render, ScrollHandle, SharedString, StatefulInteractiveElement as _, Styled as _, Subscription,
    Task, WeakEntity, Window, div, px, relative,
};

use crate::dialogs;
use crate::icons::IconName;
use crate::repo_view::{GitOp, RefreshScope, RepoEvent, RepoView, op_state_name};
use crate::{theme, ui};
use data::{Content, FileData};
use labels::{Keeper, LabelFacts, SideLabels};
use layout::{Block, Segment};
use resolution::{Pick, Resolution, has_markers, marker_char};
use session::FileEntry;

const KEY_CONTEXT: &str = "ConflictView";
const LINE_H: f32 = 20.;
const GUTTER_W: f32 = 44.;
const CELL_BAR_H: f32 = 30.;
const LIST_W: f32 = 270.;

gpui_kit::actions!(conflict_view, [NextConflict, PreviousConflict]);

struct KeysBound;
impl Global for KeysBound {}

fn ensure_keys(cx: &mut App) {
    if cx.has_global::<KeysBound>() {
        return;
    }
    cx.set_global(KeysBound);
    let c = Some(KEY_CONTEXT);
    cx.bind_keys([
        KeyBinding::new("alt-down", NextConflict, c),
        KeyBinding::new("alt-up", PreviousConflict, c),
    ]);
}

/// One resolution session per repository tab.
#[derive(Default)]
struct Sessions(Vec<(WeakEntity<RepoView>, Entity<ConflictView>)>);
impl Global for Sessions {}

fn session_for(repo: &Entity<RepoView>, cx: &mut App) -> Option<Entity<ConflictView>> {
    let sessions = &mut cx.default_global::<Sessions>().0;
    sessions.retain(|(r, _)| r.upgrade().is_some());
    let weak = repo.downgrade();
    sessions
        .iter()
        .find(|(r, _)| *r == weak)
        .map(|(_, v)| v.clone())
}

fn end_session(repo: &WeakEntity<RepoView>, cx: &mut App) {
    if cx.has_global::<Sessions>() {
        cx.global_mut::<Sessions>().0.retain(|(r, _)| r != repo);
    }
}

/// Opens the conflict tool for `repo`, on `path` when given.
pub fn open(repo: Entity<RepoView>, path: Option<String>, window: &mut Window, cx: &mut App) {
    // Deferred: callers (the repository's own action handlers) may be inside
    // a `RepoView` update, and opening reads the repository model.
    window.defer(cx, move |window, cx| open_now(repo, path, window, cx));
}

fn open_now(repo: Entity<RepoView>, path: Option<String>, window: &mut Window, cx: &mut App) {
    ensure_keys(cx);
    let model = repo.read(cx).model();
    let conflicted = !model.status.conflicted().is_empty();
    let waiting = model
        .op_state
        .as_ref()
        .is_some_and(|s| !matches!(s, OpState::Bisect));
    let existing = session_for(&repo, cx);
    let view = match existing {
        Some(v) => v,
        None if conflicted => {
            let v = cx.new(|cx| ConflictView::new(repo.clone(), window, cx));
            cx.default_global::<Sessions>()
                .0
                .push((repo.downgrade(), v.clone()));
            v
        }
        None => {
            let text = if waiting {
                "There are no conflicted files. Continue or abort the operation from the status bar."
            } else {
                "There are no conflicted files."
            };
            window.push_notification(Notification::info(text), cx);
            return;
        }
    };
    view.update(cx, |v, cx| {
        v.sync(window, cx);
        match path {
            Some(p) => v.select_path(&p, window, cx),
            None if v.selected.is_none() => v.select_next_file(window, cx),
            None => {}
        }
    });
    let focus = view.read(cx).focus.clone();
    let first = std::cell::Cell::new(true);
    window.open_sheet(cx, move |sheet, window, cx| {
        if first.replace(false) {
            window.focus(&focus, cx);
        }
        let h = (window.viewport_size().height - px(110.)).max(px(300.));
        let title = view.read(cx).title();
        sheet
            .size(relative(0.96))
            .overlay_closable(false)
            .title(title)
            .child(div().h(h).w_full().child(view.clone()))
    });
}

/// The files git hands a merge tool (`fuji mergetool`): the view works on
/// them alone, without a repository tab.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergeFiles {
    /// Shown as the file's name (git's `$MERGED`, relative to the
    /// repository root).
    pub display: String,
    /// None when the file has no common ancestor.
    pub base: Option<PathBuf>,
    pub local: PathBuf,
    pub remote: PathBuf,
    /// Where the result goes.
    pub merged: PathBuf,
    /// Names for the sides given on the command line.
    pub local_label: Option<String>,
    pub remote_label: Option<String>,
}

/// Ends a standalone session with a process exit code: 0 = resolved,
/// 1 = closed without resolving.
pub type Finish = Rc<dyn Fn(i32, &mut Window, &mut App)>;

struct Standalone {
    files: MergeFiles,
    facts: data::MergeFacts,
    finish: Finish,
}

/// Where the selected file is.
enum FileState {
    /// Nothing selected, or a resolved file (nothing to load).
    Idle,
    Loading,
    Failed(String),
    Loaded(FileData),
}

/// The conflict tool of one repository tab.
pub struct ConflictView {
    repo: WeakEntity<RepoView>,
    /// Set for `fuji mergetool`: one file, no repository tab.
    standalone: Option<Standalone>,
    git: Repo,
    focus: FocusHandle,
    files: Vec<FileEntry>,
    selected: Option<usize>,
    state: FileState,
    /// Files the user switched away from with unsaved choices, by path.
    cache: HashMap<String, FileData>,
    labels: SideLabels,
    op: Option<OpState>,
    op_key: Option<String>,
    show_base: bool,
    /// Current conflict of the selected file.
    current: Option<usize>,
    /// Common regions the user unfolded.
    expanded: HashSet<usize>,
    /// Unresolved conflicts whose result is shown as an editor.
    editing: HashSet<usize>,
    editors: Vec<Entity<TextareaState>>,
    editor_subs: Vec<Subscription>,
    scroll: ScrollHandle,
    list_scroll: ScrollHandle,
    _subs: Vec<Subscription>,
    _load: Option<Task<()>>,
}

impl Focusable for ConflictView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

/// Colours used while rendering, read once per frame.
#[derive(Clone, Copy)]
struct Colors {
    ours: Hsla,
    theirs: Hsla,
    conflict: Hsla,
    ours_bg: Hsla,
    theirs_bg: Hsla,
    conflict_bg: Hsla,
    base_bg: Hsla,
    filler: Hsla,
    fg: Hsla,
    muted: Hsla,
    border: Hsla,
    active: Hsla,
    hover: Hsla,
    panel: Hsla,
}

impl Colors {
    fn new(cx: &App) -> Self {
        let t = cx.theme();
        let dark = theme::is_dark(cx);
        let tint = if dark { 0.16 } else { 0.10 };
        let ours = theme::added(cx);
        let theirs = theme::removed(cx);
        let conflict = theme::conflict(cx);
        Self {
            ours,
            theirs,
            conflict,
            ours_bg: ours.opacity(tint),
            theirs_bg: theirs.opacity(tint),
            conflict_bg: conflict.opacity(tint),
            base_bg: t.muted_foreground.opacity(tint * 0.8),
            filler: t.muted_foreground.opacity(if dark { 0.07 } else { 0.05 }),
            fg: t.foreground,
            muted: t.muted_foreground,
            border: t.border,
            active: t.list_active,
            hover: t.list_hover,
            panel: t.muted.opacity(0.5),
        }
    }
}

/// Which column a cell belongs to.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Col {
    Base,
    Ours,
    Result,
    Theirs,
}

impl ConflictView {
    fn new(repo: Entity<RepoView>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let git = repo.read(cx).repo().clone();
        let subs = vec![
            cx.subscribe_in(&repo, window, |this, _, ev: &RepoEvent, window, cx| {
                if *ev == RepoEvent::ModelChanged {
                    this.sync(window, cx);
                }
            }),
        ];
        Self::build(repo.downgrade(), git, subs, None, cx)
    }

    /// The tool for one file git hands over (`fuji mergetool`). Call
    /// [`ConflictView::start`] once it is in a window.
    pub fn standalone(files: MergeFiles, finish: Finish, cx: &mut Context<Self>) -> Self {
        ensure_keys(cx);
        let dir = files
            .merged
            .parent()
            .map(std::path::Path::to_path_buf)
            .unwrap_or_else(std::env::temp_dir);
        let kind = if files.base.is_some() {
            ConflictKind::BothModified
        } else {
            ConflictKind::BothAdded
        };
        let entry = FileEntry {
            path: files.display.clone(),
            kind,
            resolved: false,
        };
        let mut v = Self::build(
            WeakEntity::new_invalid(),
            data::scratch_repo(&dir),
            Vec::new(),
            Some(Standalone {
                files,
                facts: data::MergeFacts::default(),
                finish,
            }),
            cx,
        );
        v.files = vec![entry];
        v.selected = Some(0);
        v
    }

    /// Loads the file of a standalone view.
    pub fn start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.load_selected(false, window, cx);
    }

    fn build(
        repo: WeakEntity<RepoView>,
        git: Repo,
        subs: Vec<Subscription>,
        standalone: Option<Standalone>,
        cx: &mut Context<Self>,
    ) -> Self {
        let labels = labels::side_labels(&LabelFacts {
            op: None,
            head_branch: None,
            branch_at: &|_: &git_core::Oid| None,
            markers: None,
        });
        Self {
            repo,
            standalone,
            git,
            focus: cx.focus_handle(),
            files: Vec::new(),
            selected: None,
            state: FileState::Idle,
            cache: HashMap::new(),
            labels,
            op: None,
            op_key: None,
            show_base: false,
            current: None,
            expanded: HashSet::new(),
            editing: HashSet::new(),
            editors: Vec::new(),
            editor_subs: Vec::new(),
            scroll: ScrollHandle::new(),
            list_scroll: ScrollHandle::new(),
            _subs: subs,
            _load: None,
        }
    }

    // ------------------------------------------------------------ state

    fn selected_entry(&self) -> Option<&FileEntry> {
        self.selected.and_then(|i| self.files.get(i))
    }

    fn loaded(&self) -> Option<&FileData> {
        match &self.state {
            FileState::Loaded(d) => Some(d),
            _ => None,
        }
    }

    fn resolution(&self) -> Option<&Resolution> {
        match self.loaded().map(|d| &d.content) {
            Some(Content::Text(r)) => Some(r),
            _ => None,
        }
    }

    fn resolution_mut(&mut self) -> Option<&mut Resolution> {
        match &mut self.state {
            FileState::Loaded(FileData {
                content: Content::Text(r),
                ..
            }) => Some(r),
            _ => None,
        }
    }

    fn is_dirty(&self) -> bool {
        self.resolution().is_some_and(Resolution::is_dirty)
    }

    fn all_resolved(&self) -> bool {
        self.files.iter().all(|f| f.resolved)
    }

    /// Sheet title: "Resolve Conflicts — merging feature into main".
    fn title(&self) -> String {
        let (o, t) = (&self.labels.ours.name, &self.labels.theirs.name);
        match self.labels.op {
            Some("merge") => format!("Resolve Conflicts — merging {t} into {o}"),
            Some("rebase") => format!("Resolve Conflicts — rebasing {t} onto {o}"),
            Some("cherry-pick") => format!("Resolve Conflicts — cherry-picking {t} onto {o}"),
            Some("revert") => format!("Resolve Conflicts — reverting on {o}"),
            _ => "Resolve Conflicts".into(),
        }
    }

    /// Re-reads the conflicted paths and operation from the model.
    fn sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(rv) = self.repo.upgrade() else {
            return;
        };
        let model = rv.read(cx).model();
        let current: Vec<(String, ConflictKind)> = model
            .status
            .conflicted()
            .iter()
            .filter_map(|e| Some((e.path.clone(), data::map_kind(e.conflict?))))
            .collect();
        let op = model.op_state.clone();
        let key = session::op_key(op.as_ref());
        let had_op = self.op_key.is_some();
        let reset = key != self.op_key && !current.is_empty() && !self.files.is_empty();
        self.op_key = key;
        self.op = op;
        let prev_path = self.selected_entry().map(|e| e.path.clone());
        self.files = session::merge_file_list(&self.files, &current, reset);
        if reset {
            self.cache.clear();
            self.clear_file();
        }
        self.relabel(cx);

        // The operation finished or was aborted: nothing left to do here.
        if had_op && self.op.is_none() && current.is_empty() {
            self.close(window, cx);
            return;
        }

        match prev_path.and_then(|p| self.files.iter().position(|f| f.path == p)) {
            Some(ix) if reset => self.select_file(ix, window, cx),
            Some(ix) => {
                self.selected = Some(ix);
                if self.files[ix].resolved {
                    self.clear_file();
                } else if !self.is_dirty() {
                    // Quietly pick up outside edits (external editor).
                    self.load_selected(true, window, cx);
                }
            }
            None => self.select_next_file(window, cx),
        }
        cx.notify();
    }

    fn relabel(&mut self, cx: &App) {
        if let Some(s) = &self.standalone {
            let refs = s.facts.refs.as_ref();
            let branch_at = |o: &git_core::Oid| refs.and_then(|r| data::branch_at(r, o));
            let markers = self.resolution().and_then(Resolution::marker_labels);
            let mut l = labels::side_labels(&LabelFacts {
                op: s.facts.op.as_ref(),
                head_branch: refs.and_then(|r| r.head.branch()),
                branch_at: &branch_at,
                markers,
            });
            if s.facts.op.is_none() {
                let side = |name: &str| labels::SideLabel {
                    name: name.to_string(),
                    note: None,
                };
                let plain = refs.is_none() && markers.is_none();
                match &s.files.local_label {
                    Some(n) => l.ours = side(n),
                    None if plain => l.ours = side("Local"),
                    None => {}
                }
                match &s.files.remote_label {
                    Some(n) => l.theirs = side(n),
                    None if plain => l.theirs = side("Remote"),
                    None => {}
                }
            }
            self.labels = l;
            return;
        }
        let Some(rv) = self.repo.upgrade() else {
            return;
        };
        let model = rv.read(cx).model();
        let refs = model.refs.as_ref();
        let branch_at = |o: &git_core::Oid| refs.and_then(|r| data::branch_at(r, o));
        let markers = self.resolution().and_then(Resolution::marker_labels);
        self.labels = labels::side_labels(&LabelFacts {
            op: self.op.as_ref(),
            head_branch: model.current_branch(),
            branch_at: &branch_at,
            markers,
        });
    }

    fn clear_file(&mut self) {
        self.state = FileState::Idle;
        self.current = None;
        self.expanded.clear();
        self.editing.clear();
        self.editors.clear();
        self.editor_subs.clear();
    }

    /// Keeps unsaved choices of the file being left.
    fn stash_current(&mut self) {
        if self.is_dirty()
            && let FileState::Loaded(d) = std::mem::replace(&mut self.state, FileState::Idle)
        {
            self.cache.insert(d.path.clone(), d);
        }
    }

    fn select_path(&mut self, path: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(ix) = self.files.iter().position(|f| f.path == path)
            && (self.selected != Some(ix) || matches!(self.state, FileState::Idle))
        {
            self.select_file(ix, window, cx);
        }
    }

    fn select_next_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match session::next_unresolved(&self.files, self.selected) {
            Some(ix) => self.select_file(ix, window, cx),
            None if !self.files.is_empty() && self.selected.is_none() => {
                self.select_file(0, window, cx)
            }
            None => {}
        }
    }

    fn select_file(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if ix >= self.files.len() {
            return;
        }
        self.stash_current();
        self.clear_file();
        self._load = None;
        self.selected = Some(ix);
        self.list_scroll.scroll_to_item(ix);
        if !self.files[ix].resolved {
            self.load_selected(false, window, cx);
        }
        cx.notify();
    }

    /// Loads the selected file. `quiet` keeps what is shown while loading
    /// and only replaces it when the worktree file changed.
    fn load_selected(&mut self, quiet: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(entry) = self.selected_entry().cloned() else {
            return;
        };
        if !quiet || !matches!(self.state, FileState::Loaded(_)) {
            self.state = FileState::Loading;
        }
        let git = self.git.clone();
        let (path, kind) = (entry.path.clone(), entry.kind);
        let files = self.standalone.as_ref().map(|s| s.files.clone());
        let task = cx.background_spawn(async move {
            match files {
                Some(f) => {
                    let d = data::load_merge_files(&f)?;
                    Ok((d, Some(data::merge_facts(&f.merged))))
                }
                None => data::load_file(&git, &path, kind).map(|d| (d, None)),
            }
        });
        self._load = Some(cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |this, window, cx| {
                // Another file was selected, or this one got resolved meanwhile.
                if this
                    .selected_entry()
                    .is_none_or(|e| e.resolved || e.path != entry.path)
                {
                    return;
                }
                match result {
                    Ok((mut d, facts)) => {
                        if let (Some(s), Some(f)) = (this.standalone.as_mut(), facts) {
                            s.facts = f;
                        }
                        if let Some(cur) = this.loaded()
                            && cur.path == d.path
                            && cur.worktree == d.worktree
                            && cur.content_kind() == d.content_kind()
                        {
                            return; // unchanged on disk
                        }
                        if let Some(cached) = this.cache.remove(&d.path)
                            && cached.worktree == d.worktree
                        {
                            d = cached;
                        }
                        this.install(d, window, cx);
                    }
                    Err(e) => {
                        this.state = FileState::Failed(match e.stderr() {
                            Some(s) if !s.trim().is_empty() => s.trim().to_string(),
                            _ => e.to_string(),
                        });
                    }
                }
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    fn install(&mut self, d: FileData, window: &mut Window, cx: &mut Context<Self>) {
        self.clear_file();
        self.state = FileState::Loaded(d);
        self.relabel(cx);
        self.build_editors(window, cx);
        self.current = self.resolution().and_then(|r| r.next_conflict(None, true));
        if let Some(region) = self
            .current
            .and_then(|c| self.resolution()?.region_of_conflict(c))
        {
            self.scroll.scroll_to_item(region);
        }
    }

    fn build_editors(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.editors.clear();
        self.editor_subs.clear();
        let texts: Vec<String> = match self.resolution() {
            Some(r) => (0..r.conflict_count()).map(|i| r.editor_text(i)).collect(),
            None => return,
        };
        for (i, text) in texts.into_iter().enumerate() {
            let editor = cx.new(|cx| {
                TextareaState::new(window, cx)
                    .auto_grow(1, 4000)
                    .soft_wrap(false)
                    .default_value(text)
            });
            let sub = cx.subscribe_in(
                &editor,
                window,
                move |this, state, ev: &InputEvent, _, cx| {
                    if matches!(ev, InputEvent::Change) {
                        let value = state.read(cx).value().to_string();
                        this.on_edit(i, &value, cx);
                    }
                },
            );
            self.editors.push(editor);
            self.editor_subs.push(sub);
        }
    }

    // ------------------------------------------------------------ choices

    fn on_edit(&mut self, i: usize, text: &str, cx: &mut Context<Self>) {
        if let Some(r) = self.resolution_mut()
            && r.apply_editor_text(i, text)
        {
            self.current = Some(i);
            cx.notify();
        }
    }

    /// Writes conflict `i`'s current text into its editor.
    fn refresh_editor(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(text) = self.resolution().map(|r| r.editor_text(i)) else {
            return;
        };
        if let Some(e) = self.editors.get(i) {
            e.update(cx, |e, cx| {
                if e.value().as_ref() != text {
                    e.set_value(text, window, cx);
                }
            });
        }
    }

    fn pick(&mut self, i: usize, pick: Pick, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(r) = self.resolution_mut() {
            r.set_pick(i, pick);
        }
        self.editing.remove(&i);
        self.current = Some(i);
        self.refresh_editor(i, window, cx);
        cx.notify();
    }

    /// Resolves every still unresolved conflict of the file with `pick`.
    fn pick_remaining(&mut self, pick: Pick, window: &mut Window, cx: &mut Context<Self>) {
        let Some(r) = self.resolution_mut() else {
            return;
        };
        let todo: Vec<usize> = (0..r.conflict_count())
            .filter(|i| !r.is_resolved(*i))
            .collect();
        for i in &todo {
            r.set_pick(*i, pick.clone());
        }
        for i in todo {
            self.editing.remove(&i);
            self.refresh_editor(i, window, cx);
        }
        cx.notify();
    }

    fn start_editing(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.editing.insert(i);
        self.current = Some(i);
        self.refresh_editor(i, window, cx);
        if let Some(e) = self.editors.get(i) {
            e.update(cx, |e, cx| e.focus(window, cx));
        }
        cx.notify();
    }

    fn navigate(&mut self, forward: bool, _: &mut Window, cx: &mut Context<Self>) {
        let Some(r) = self.resolution() else {
            return;
        };
        let Some(next) = r.next_conflict(self.current, forward) else {
            return;
        };
        if let Some(region) = r.region_of_conflict(next) {
            self.scroll.scroll_to_item(region);
        }
        self.current = Some(next);
        cx.notify();
    }

    // ------------------------------------------------------------ git writes

    /// Runs a write on the selected file; afterwards the file counts as
    /// resolved (unless `resolves` is false) and the next one is selected.
    fn run_file_op(
        &mut self,
        label: String,
        resolves: bool,
        f: impl FnOnce(&Repo, &str) -> git_core::Result<()> + Send + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (Some(rv), Some(path)) = (
            self.repo.upgrade(),
            self.selected_entry().map(|e| e.path.clone()),
        ) else {
            return;
        };
        let this = cx.entity().downgrade();
        let p = path.clone();
        rv.update(cx, |rv, cx| {
            rv.run_git_op_then(
                GitOp::new(label).refresh(RefreshScope::STATUS),
                move |ctx| Ok(f(&ctx.repo, &p)?),
                move |_, (), window, cx| {
                    this.update(cx, |v, cx| v.after_file_op(&path, resolves, window, cx))
                        .ok();
                },
                window,
                cx,
            )
            .detach();
        });
    }

    fn after_file_op(
        &mut self,
        path: &str,
        resolved: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.cache.remove(path);
        let Some(ix) = self.files.iter().position(|f| f.path == path) else {
            return;
        };
        self.files[ix].resolved = resolved;
        if self.selected == Some(ix) {
            if resolved {
                self.clear_file();
                match session::next_unresolved(&self.files, Some(ix)) {
                    Some(next) => self.select_file(next, window, cx),
                    None => self.selected = Some(ix),
                }
            } else {
                self.clear_file();
                self.load_selected(false, window, cx);
            }
        }
        cx.notify();
    }

    fn save(&mut self, stage: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(text) = self.resolution().map(Resolution::result_text) else {
            return;
        };
        if self.standalone.is_some() {
            self.standalone_write(text.into_bytes(), stage, window, cx);
            return;
        }
        let path = self
            .selected_entry()
            .map(|e| e.path.clone())
            .unwrap_or_default();
        let label = if stage {
            format!("Resolve {path}")
        } else {
            format!("Save {path}")
        };
        self.run_file_op(
            label,
            stage,
            move |repo, p| data::save(repo, p, &text, stage),
            window,
            cx,
        );
    }

    fn mark_resolved(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(entry) = self.selected_entry().cloned() else {
            return;
        };
        match self.resolution() {
            Some(r) => {
                let text = r.result_text();
                if !has_markers(&text) {
                    self.save(true, window, cx);
                    return;
                }
                let n = r.unresolved_count();
                let this = cx.entity().downgrade();
                let message = if n > 0 {
                    format!(
                        "{n} conflict{} in {} {} not resolved. The file would be staged with conflict markers in it.",
                        if n == 1 { "" } else { "s" },
                        entry.path,
                        if n == 1 { "is" } else { "are" },
                    )
                } else {
                    format!(
                        "{} still contains conflict markers. It would be staged with them.",
                        entry.path
                    )
                };
                dialogs::confirm(
                    window,
                    cx,
                    "Conflict markers remain",
                    message,
                    "Mark Resolved Anyway",
                    true,
                    move |window, cx| {
                        this.update(cx, |v, cx| v.save(true, window, cx)).ok();
                    },
                );
            }
            None if self.standalone.is_some() => self.finish(0, window, cx),
            None => self.run_file_op(
                format!("Mark {} resolved", entry.path),
                true,
                git_core::conflict::mark_resolved,
                window,
                cx,
            ),
        }
    }

    /// Whole-file "take ours/theirs" (git checkout --ours/--theirs + add).
    fn take_file(&mut self, ours: bool, window: &mut Window, cx: &mut Context<Self>) {
        let side = if ours {
            &self.labels.ours.name
        } else {
            &self.labels.theirs.name
        };
        let path = self
            .selected_entry()
            .map(|e| e.path.clone())
            .unwrap_or_default();
        let label = format!("Take {side}'s {path}");
        let run = move |v: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
            if let Some(s) = &v.standalone {
                let from = if ours {
                    &s.files.local
                } else {
                    &s.files.remote
                };
                match std::fs::read(from) {
                    Ok(bytes) => v.standalone_write(bytes, true, window, cx),
                    Err(e) => {
                        let msg = format!("Couldn't read {}: {e}", from.display());
                        v.notify_error(msg, window, cx)
                    }
                }
                return;
            }
            v.run_file_op(
                label.clone(),
                true,
                move |repo, p| {
                    if ours {
                        git_core::conflict::take_ours(repo, p)
                    } else {
                        git_core::conflict::take_theirs(repo, p)
                    }
                },
                window,
                cx,
            )
        };
        if self.is_dirty() {
            let this = cx.entity().downgrade();
            dialogs::confirm(
                window,
                cx,
                format!("Use {side}'s whole file?"),
                "This replaces the file with that side's version and drops the choices you made for its conflicts.",
                "Use File",
                false,
                move |window, cx| {
                    this.update(cx, |v, cx| run(v, window, cx)).ok();
                },
            );
        } else {
            run(self, window, cx);
        }
    }

    fn keep_or_delete(&mut self, keep: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(entry) = self.selected_entry().cloned() else {
            return;
        };
        let keeper = labels::presence_conflict(entry.kind, &self.labels)
            .map(|(_, k)| k)
            .unwrap_or(Keeper::Neither);
        if keep {
            self.run_file_op(
                format!("Keep {}", entry.path),
                true,
                move |repo, p| data::keep_file(repo, p, keeper),
                window,
                cx,
            );
        } else {
            self.run_file_op(
                format!("Delete {}", entry.path),
                true,
                data::delete_file,
                window,
                cx,
            );
        }
    }

    fn reset_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.standalone.is_some() {
            return;
        }
        let Some(entry) = self.selected_entry().cloned() else {
            return;
        };
        let run = move |v: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
            v.run_file_op(
                format!("Reset {} to conflicted", entry.path),
                false,
                data::reset_conflict,
                window,
                cx,
            )
        };
        if self.is_dirty() || self.selected_entry().is_some_and(|e| e.resolved) {
            let this = cx.entity().downgrade();
            dialogs::confirm(
                window,
                cx,
                "Reset to the conflicted state?",
                "The file goes back to how git first wrote it, with conflict markers. Your resolution of this file is lost.",
                "Reset",
                true,
                move |window, cx| {
                    this.update(cx, |v, cx| run(v, window, cx)).ok();
                },
            );
        } else {
            run(self, window, cx);
        }
    }

    fn open_external(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.standalone.is_some() {
            return;
        }
        let Some(entry) = self.selected_entry().cloned() else {
            return;
        };
        let full = self.git.workdir.join(&entry.path);
        if self.is_dirty() {
            // Write the choices made so far, so the editor shows them.
            let text = self
                .resolution()
                .map(Resolution::result_text)
                .unwrap_or_default();
            let this = cx.entity().downgrade();
            let Some(rv) = self.repo.upgrade() else {
                return;
            };
            let p = entry.path.clone();
            rv.update(cx, |rv, cx| {
                rv.run_git_op_then(
                    GitOp::new(format!("Save {}", entry.path)).refresh(RefreshScope::STATUS),
                    move |ctx| Ok(data::save(&ctx.repo, &p, &text, false)?),
                    move |_, (), window, cx| {
                        this.update(cx, |v, cx| {
                            v.after_file_op(&entry.path, false, window, cx);
                            launch_editor(full, window, cx);
                        })
                        .ok();
                    },
                    window,
                    cx,
                )
                .detach();
            });
        } else {
            launch_editor(full, window, cx);
        }
    }

    fn continue_op(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(rv) = self.repo.upgrade() else {
            return;
        };
        let name = op_state_name(self.op.as_ref());
        let task = rv.update(cx, |rv, cx| {
            rv.run_git_op_outcome(
                GitOp::new(format!("Continue {name}")),
                |ctx| Ok(git_core::ops::continue_op(&ctx.repo)?),
                window,
                cx,
            )
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Some(OpOutcome::Completed) = task.await {
                this.update_in(cx, |this, window, cx| {
                    window.push_notification(
                        Notification::success(format!("The {name} is complete.")),
                        cx,
                    );
                    this.close(window, cx);
                })
                .ok();
            }
        })
        .detach();
    }

    fn abort_op(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(rv) = self.repo.upgrade() {
            rv.update(cx, |rv, cx| rv.abort_operation(window, cx));
        }
    }

    /// Standalone: writes `bytes` to the merged file; with `done`, ends the
    /// session as resolved, else reloads the file.
    fn standalone_write(
        &mut self,
        bytes: Vec<u8>,
        done: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(s) = &self.standalone else {
            return;
        };
        let merged = s.files.merged.clone();
        let display = s.files.display.clone();
        match std::fs::write(&merged, &bytes) {
            Ok(()) if done => self.finish(0, window, cx),
            Ok(()) => self.after_file_op(&display, false, window, cx),
            Err(e) => {
                let msg = format!("Couldn't write {}: {e}", merged.display());
                self.notify_error(msg, window, cx)
            }
        }
    }

    fn notify_error(&mut self, msg: String, window: &mut Window, cx: &mut Context<Self>) {
        window.push_notification(Notification::error(msg), cx);
        cx.notify();
    }

    /// Standalone: ends the process (see [`Finish`]).
    fn finish(&mut self, code: i32, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(s) = &self.standalone {
            let finish = s.finish.clone();
            finish(code, window, cx);
        }
    }

    /// Ends the session and closes the sheet if it shows this view.
    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.standalone.is_some() {
            self.finish(1, window, cx);
            return;
        }
        end_session(&self.repo, cx);
        if window.has_active_sheet(cx) && self.focus.is_rendered(window) {
            window.close_sheet(cx);
        }
    }
}

impl FileData {
    /// Coarse kind of content, to notice when a reload changes it.
    fn content_kind(&self) -> u8 {
        match self.content {
            Content::Text(_) => 0,
            Content::Binary { .. } => 1,
            Content::Presence => 2,
        }
    }
}

/// Opens `path` in the default text editor.
fn launch_editor(path: PathBuf, window: &mut Window, cx: &mut App) {
    crate::integrations::open_in_editor(path, window, cx);
}

// ---------------------------------------------------------------- rendering

fn short(name: &str) -> String {
    const MAX: usize = 22;
    if name.chars().count() <= MAX {
        name.to_string()
    } else {
        let s: String = name.chars().take(MAX - 1).collect();
        format!("{s}…")
    }
}

/// One line of a column: gutter number + text, or an empty filler row.
fn line_row(
    num: Option<usize>,
    text: Option<&str>,
    color: Hsla,
    bg: Option<Hsla>,
    c: &Colors,
) -> AnyElement {
    let filler = text.is_none();
    h_flex()
        .h(px(LINE_H))
        .w_full()
        .min_w_0()
        .when_some(bg.filter(|_| !filler), |d, bg| d.bg(bg))
        .when(filler, |d| d.bg(c.filler))
        .child(
            div()
                .w(px(GUTTER_W))
                .flex_none()
                .flex()
                .justify_end()
                .pr_2()
                .text_xs()
                .text_color(c.muted.opacity(0.7))
                .when_some(num.filter(|_| !filler), |d, n| d.child(n.to_string())),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_color(color)
                .when_some(text, |d, t| d.child(t.replace('\t', "    "))),
        )
        .into_any_element()
}

/// "2 of 5 unresolved" as a chip: purple with a conflict glyph while
/// anything is left, muted with a check once done.
fn conflict_count_chip(text: String, open: bool, c: &Colors) -> AnyElement {
    let color = if open { c.conflict } else { c.muted };
    h_flex()
        .flex_none()
        .h(px(20.))
        .px_1p5()
        .gap_1()
        .rounded(theme::CHIP_RADIUS)
        .bg(color.opacity(if open { 0.14 } else { 0.10 }))
        .text_xs()
        .text_color(color)
        .child(
            Icon::new(if open {
                IconName::GitMergeConflict
            } else {
                IconName::Check
            })
            .size(px(12.)),
        )
        .child(text)
        .into_any_element()
}

/// A column header: coloured icon + branch name + git's term, with a
/// tooltip explaining the term.
fn column_header(
    id: &'static str,
    icon: IconName,
    color: Hsla,
    title: String,
    term: &'static str,
    tooltip: Option<String>,
    c: &Colors,
) -> AnyElement {
    h_flex()
        .id(id)
        .flex_1()
        .min_w_0()
        .h(px(34.))
        .px(theme::PAD_X)
        .gap_2()
        .relative()
        .border_l_1()
        .border_color(c.border)
        .child(
            div()
                .absolute()
                .top_0()
                .left_0()
                .right_0()
                .h(px(2.))
                .bg(color.opacity(0.8)),
        )
        .child(Icon::new(icon).size(px(14.)).text_color(color).flex_none())
        .child(
            div()
                .min_w_0()
                .truncate()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(c.fg)
                .child(title),
        )
        .child(
            div()
                .flex_none()
                .px_1()
                .rounded(theme::CHIP_RADIUS)
                .bg(color.opacity(0.14))
                .text_xs()
                .text_color(color)
                .child(term),
        )
        .when_some(tooltip, |d, tip| {
            d.tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
        })
        .into_any_element()
}

impl ConflictView {
    fn columns(&self) -> Vec<Col> {
        let mut cols = Vec::with_capacity(4);
        if self.show_base {
            cols.push(Col::Base);
        }
        cols.extend([Col::Ours, Col::Result, Col::Theirs]);
        cols
    }

    fn render_file_list(&self, c: &Colors, cx: &mut Context<Self>) -> AnyElement {
        let unresolved = self.files.iter().filter(|f| !f.resolved).count();
        let accent = theme::accent(cx);
        let rows =
            self.files.iter().enumerate().map(|(ix, f)| {
                let selected = self.selected == Some(ix);
                let (dir, name) = match f.path.rsplit_once('/') {
                    Some((d, n)) => (Some(d.to_string()), n.to_string()),
                    None => (None, f.path.clone()),
                };
                let kind = if f.resolved {
                    "resolved".to_string()
                } else {
                    labels::kind_text_named(f.kind, &self.labels)
                };
                let hover = c.hover;
                let glyph = if f.resolved {
                    div()
                        .size(px(16.))
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(Icon::new(IconName::Check).size(px(13.)).text_color(c.muted))
                } else {
                    div()
                        .size(px(16.))
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(theme::CHIP_RADIUS)
                        .bg(c.conflict.opacity(0.16))
                        .text_xs()
                        .font_weight(FontWeight::BOLD)
                        .text_color(c.conflict)
                        .child("U")
                };
                h_flex()
                    .id(("conflict-file", ix))
                    .relative()
                    .w_full()
                    .h(px(40.))
                    .px(theme::PAD_X)
                    .gap_2()
                    .when(selected, |d| d.bg(c.active))
                    .when(!selected, |d| d.hover(move |s| s.bg(hover)))
                    .when(selected, |d| {
                        d.child(
                            div()
                                .absolute()
                                .left_0()
                                .top_0()
                                .bottom_0()
                                .w(px(2.))
                                .bg(accent),
                        )
                    })
                    .child(glyph)
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .text_sm()
                                    .truncate()
                                    .when(f.resolved, |d| d.text_color(c.muted))
                                    .child(name),
                            )
                            .child(div().text_xs().text_color(c.muted).truncate().child(
                                match dir {
                                    Some(d) => format!("{kind} · {d}"),
                                    None => kind,
                                },
                            )),
                    )
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        window.focus(&this.focus, cx);
                        this.select_file(ix, window, cx);
                    }))
            });
        v_flex()
            .size_full()
            .bg(theme::surface_side(cx))
            .border_r_1()
            .border_color(c.border)
            .child(
                h_flex()
                    .h(theme::HEADER_H)
                    .px(theme::PAD_X)
                    .flex_none()
                    .gap_2()
                    .border_b_1()
                    .border_color(c.border)
                    .child(
                        div()
                            .flex_1()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Conflicted files"),
                    )
                    .child(conflict_count_chip(
                        session::counter_text(unresolved, self.files.len()),
                        unresolved > 0,
                        c,
                    )),
            )
            .child(
                v_flex()
                    .id("conflict-files")
                    .flex_1()
                    .min_h_0()
                    .py_1()
                    .overflow_y_scroll()
                    .track_scroll(&self.list_scroll)
                    .children(rows),
            )
            .into_any_element()
    }

    fn render_header(&self, c: &Colors, cx: &mut Context<Self>) -> AnyElement {
        let Some(entry) = self.selected_entry() else {
            return div().into_any_element();
        };
        let res = self.resolution();
        let (ours, theirs) = (
            short(&self.labels.ours.name),
            short(&self.labels.theirs.name),
        );
        let (dir, name) = match entry.path.rsplit_once('/') {
            Some((d, n)) => (Some(format!("{d}/")), n.to_string()),
            None => (None, entry.path.clone()),
        };
        let mut bar = h_flex()
            .flex_none()
            .h(px(48.))
            .px(theme::PAD_X)
            .gap_2()
            .bg(theme::surface_chrome(cx))
            .border_b_1()
            .border_color(c.border)
            .child(
                Icon::new(if entry.resolved {
                    IconName::CircleCheck
                } else {
                    IconName::GitMergeConflict
                })
                .size(px(16.))
                .text_color(if entry.resolved { c.muted } else { c.conflict })
                .flex_none(),
            )
            .child(
                v_flex()
                    .min_w_0()
                    .flex_1()
                    .child(
                        h_flex()
                            .min_w_0()
                            .text_sm()
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .when_some(dir, |d, dir| {
                                d.child(div().min_w_0().truncate().text_color(c.muted).child(dir))
                            })
                            .child(
                                div()
                                    .flex_none()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(name),
                            ),
                    )
                    .child(div().text_xs().text_color(c.muted).truncate().child(
                        if entry.resolved {
                            "resolved".to_string()
                        } else {
                            labels::kind_text(entry.kind).to_string()
                        },
                    )),
            );

        if let Some(r) = res
            && r.conflict_count() > 0
        {
            let unresolved = r.unresolved_count();
            let pos = self
                .current
                .map(|i| format!("Conflict {} of {}", i + 1, r.conflict_count()))
                .unwrap_or_else(|| {
                    let n = r.conflict_count();
                    format!("{n} conflict{}", if n == 1 { "" } else { "s" })
                });
            bar = bar
                .child(
                    h_flex()
                        .flex_none()
                        .gap_0p5()
                        .px_1()
                        .h(px(28.))
                        .rounded_md()
                        .border_1()
                        .border_color(c.border)
                        .bg(cx.theme().background)
                        .child(
                            Button::new("conflict-prev")
                                .xsmall()
                                .ghost()
                                .icon(IconName::ChevronUp)
                                .tooltip(crate::ui::keys("Previous conflict   ⌥↑"))
                                .on_click(
                                    cx.listener(|this, _, w, cx| this.navigate(false, w, cx)),
                                ),
                        )
                        .child(
                            div()
                                .px_1()
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .whitespace_nowrap()
                                .child(pos),
                        )
                        .child(
                            Button::new("conflict-next")
                                .xsmall()
                                .ghost()
                                .icon(IconName::ChevronDown)
                                .tooltip(crate::ui::keys("Next conflict   ⌥↓"))
                                .on_click(cx.listener(|this, _, w, cx| this.navigate(true, w, cx))),
                        ),
                )
                .child(conflict_count_chip(
                    session::counter_text(unresolved, r.conflict_count()),
                    unresolved > 0,
                    c,
                ))
                .child(div().w(px(1.)).h(px(18.)).mx_1().bg(c.border))
                .child({
                    let b = Button::new("conflict-base")
                        .small()
                        .icon(IconName::GitCommitHorizontal)
                        .label("Base")
                        .selected(self.show_base)
                        .tooltip("Show the common ancestor as a fourth column")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.show_base = !this.show_base;
                            cx.notify();
                        }));
                    if self.show_base {
                        b.outline()
                    } else {
                        b.ghost()
                    }
                });
        }

        let loaded = self.loaded().is_some();
        let presence = matches!(self.loaded().map(|d| &d.content), Some(Content::Presence));
        if loaded && !presence {
            bar = bar
                .child(
                    Button::new("conflict-take-ours-file")
                        .small()
                        .ghost()
                        .icon(Icon::new(IconName::FileText).text_color(c.ours))
                        .label(format!("Use {ours}'s File"))
                        .tooltip(format!(
                            "Resolve the whole file with {}'s version, dropping {}'s changes to it (git checkout --ours)",
                            self.labels.ours.name, self.labels.theirs.name
                        ))
                        .on_click(cx.listener(|this, _, w, cx| this.take_file(true, w, cx))),
                )
                .child(
                    Button::new("conflict-take-theirs-file")
                        .small()
                        .ghost()
                        .icon(Icon::new(IconName::FileText).text_color(c.theirs))
                        .label(format!("Use {theirs}'s File"))
                        .tooltip(format!(
                            "Resolve the whole file with {}'s version, dropping {}'s changes to it (git checkout --theirs)",
                            self.labels.theirs.name, self.labels.ours.name
                        ))
                        .on_click(cx.listener(|this, _, w, cx| this.take_file(false, w, cx))),
                );
        }

        let this = cx.entity().downgrade();
        let is_text = res.is_some();
        let has_unresolved = res.is_some_and(|r| r.unresolved_count() > 0);
        let (ours_name, theirs_name) = (
            self.labels.ours.name.clone(),
            self.labels.theirs.name.clone(),
        );
        let resolved = entry.resolved;
        let standalone = self.standalone.is_some();
        bar = bar.child(
            Button::new("conflict-more")
                .small()
                .ghost()
                .icon(IconName::Ellipsis)
                .tooltip("More actions")
                .dropdown_menu(move |menu, _, _| {
                    let (t1, t2, t3, t4, t5) = (
                        this.clone(),
                        this.clone(),
                        this.clone(),
                        this.clone(),
                        this.clone(),
                    );
                    let menu = menu
                        .item(
                            PopupMenuItem::new(format!(
                                "Resolve Remaining Conflicts with {ours_name}"
                            ))
                            .disabled(!has_unresolved)
                            .on_click(move |_, w, cx| {
                                t1.update(cx, |v, cx| v.pick_remaining(Pick::Ours, w, cx))
                                    .ok();
                            }),
                        )
                        .item(
                            PopupMenuItem::new(format!(
                                "Resolve Remaining Conflicts with {theirs_name}"
                            ))
                            .disabled(!has_unresolved)
                            .on_click(move |_, w, cx| {
                                t2.update(cx, |v, cx| v.pick_remaining(Pick::Theirs, w, cx))
                                    .ok();
                            }),
                        )
                        .separator()
                        .item(
                            PopupMenuItem::new(if standalone {
                                "Save Without Finishing"
                            } else {
                                "Save Without Marking Resolved"
                            })
                            .disabled(!is_text)
                            .on_click(move |_, w, cx| {
                                t3.update(cx, |v, cx| v.save(false, w, cx)).ok();
                            }),
                        );
                    if standalone {
                        return menu;
                    }
                    menu.item(PopupMenuItem::new("Open in External Editor").on_click(
                        move |_, w, cx| {
                            t4.update(cx, |v, cx| v.open_external(w, cx)).ok();
                        },
                    ))
                    .separator()
                    .item(
                        PopupMenuItem::new("Reset to Conflicted State").on_click(
                            move |_, w, cx| {
                                t5.update(cx, |v, cx| v.reset_file(w, cx)).ok();
                            },
                        ),
                    )
                }),
        );
        if !resolved && loaded && !presence {
            bar = bar.child(
                Button::new("conflict-mark-resolved")
                    .small()
                    .primary()
                    .icon(IconName::Check)
                    .label("Mark Resolved")
                    .tooltip(if standalone {
                        "Write the result to the file and close (git mergetool goes on)"
                    } else {
                        "Write the result and stage it (git add)"
                    })
                    .on_click(cx.listener(|this, _, w, cx| this.mark_resolved(w, cx))),
            );
        }
        bar.into_any_element()
    }

    fn render_column_headers(&self, c: &Colors) -> AnyElement {
        let l = &self.labels;
        let mut row = h_flex()
            .flex_none()
            .border_b_1()
            .border_color(c.border)
            .bg(c.panel)
            .text_sm();
        for col in self.columns() {
            row = row.child(match col {
                Col::Base => column_header(
                    "col-base",
                    IconName::GitCommitHorizontal,
                    c.muted,
                    "Base".into(),
                    "common ancestor",
                    Some("The version both sides started from (index stage 1).".into()),
                    c,
                ),
                Col::Ours => column_header(
                    "col-ours",
                    IconName::GitBranch,
                    c.ours,
                    l.ours.title(),
                    "ours",
                    Some(l.ours_tooltip.clone()),
                    c,
                ),
                Col::Result => column_header(
                    "col-result",
                    IconName::Pencil,
                    c.conflict,
                    "Result".into(),
                    "editable",
                    Some("What is written to the file. Pick a side per conflict or type your own text.".into()),
                    c,
                ),
                Col::Theirs => column_header(
                    "col-theirs",
                    IconName::GitBranch,
                    c.theirs,
                    l.theirs.title(),
                    "theirs",
                    Some(l.theirs_tooltip.clone()),
                    c,
                ),
            });
        }
        row.into_any_element()
    }

    fn render_common(
        &self,
        r: &Resolution,
        region: usize,
        at: (bool, bool),
        num: layout::Numbering,
        c: &Colors,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let text = match r.regions().get(region) {
            Some(Region::Common(s)) => s.as_str(),
            _ => "",
        };
        let lines = layout::split_lines(text);
        let segments = layout::common_segments(
            lines.len(),
            at.0,
            at.1,
            self.expanded.contains(&region),
            layout::CONTEXT,
        );
        let mut block = v_flex().id(("common", region)).w_full();
        for seg in segments {
            match seg {
                Segment::Lines { first, count } => {
                    let mut row = h_flex().w_full().items_start();
                    for col in self.columns() {
                        let start = match col {
                            Col::Base => num.base,
                            Col::Ours => num.ours,
                            Col::Result => num.result,
                            Col::Theirs => num.theirs,
                        };
                        let cell = v_flex()
                            .flex_1()
                            .min_w_0()
                            .border_l_1()
                            .border_color(c.border)
                            .children((first..first + count).map(|k| {
                                line_row(Some(start + k), Some(lines[k]), c.muted, None, c)
                            }));
                        row = row.child(cell);
                    }
                    block = block.child(row);
                }
                Segment::Fold { count, .. } => {
                    let hover = c.hover;
                    block = block.child(
                        h_flex()
                            .id(("fold", region))
                            .w_full()
                            .h(px(LINE_H + 2.))
                            .justify_center()
                            .bg(c.filler)
                            .hover(move |s| s.bg(hover))
                            .gap_1()
                            .text_xs()
                            .text_color(c.muted)
                            .font_family(cx.theme().font_family.clone())
                            .child(Icon::new(IconName::ChevronsUpDown).size(px(12.)))
                            .child(format!(
                                "{count} unchanged line{} · click to show",
                                if count == 1 { "" } else { "s" }
                            ))
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.expanded.insert(region);
                                cx.notify();
                            })),
                    );
                }
            }
        }
        block.into_any_element()
    }

    fn render_side_cell(
        &self,
        r: &Resolution,
        i: usize,
        col: Col,
        start: usize,
        height: usize,
        c: &Colors,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let s = r.sides(i).expect("conflict");
        let pick = r.pick(i);
        let (text, bg) = match col {
            Col::Ours => (s.ours, c.ours_bg),
            Col::Theirs => (s.theirs, c.theirs_bg),
            _ => (s.base.unwrap_or(""), c.base_bg),
        };
        let used = match col {
            Col::Ours => matches!(
                pick,
                Pick::Ours | Pick::OursThenTheirs | Pick::TheirsThenOurs
            ),
            Col::Theirs => matches!(
                pick,
                Pick::Theirs | Pick::OursThenTheirs | Pick::TheirsThenOurs
            ),
            _ => matches!(pick, Pick::Base),
        };
        let in_result = |color: Hsla| {
            h_flex()
                .gap_1()
                .text_xs()
                .text_color(color)
                .child(Icon::new(IconName::Check).size(px(12.)))
                .child("In result")
        };
        let bar = h_flex()
            .h(px(CELL_BAR_H))
            .px_2()
            .gap_2()
            .font_family(cx.theme().font_family.clone())
            .when(col == Col::Theirs, |d| d.justify_end());
        let bar = match col {
            Col::Ours => bar
                .child(
                    Button::new(("take-ours", i))
                        .xsmall()
                        .outline()
                        .label(format!("Take {}", short(&self.labels.ours.name)))
                        .icon(IconName::ArrowRight)
                        .tooltip(format!(
                            "Use {}'s side for this conflict (git: ours)",
                            self.labels.ours.name
                        ))
                        .on_click(
                            cx.listener(move |this, _, w, cx| this.pick(i, Pick::Ours, w, cx)),
                        ),
                )
                .when(used, |d| d.child(in_result(c.ours))),
            Col::Theirs => bar.when(used, |d| d.child(in_result(c.theirs))).child(
                Button::new(("take-theirs", i))
                    .xsmall()
                    .outline()
                    .icon(IconName::ArrowLeft)
                    .label(format!("Take {}", short(&self.labels.theirs.name)))
                    .tooltip(format!(
                        "Use {}'s side for this conflict (git: theirs)",
                        self.labels.theirs.name
                    ))
                    .on_click(cx.listener(move |this, _, w, cx| this.pick(i, Pick::Theirs, w, cx))),
            ),
            _ => bar
                .child(
                    Button::new(("take-base", i))
                        .xsmall()
                        .outline()
                        .label("Take Base")
                        .icon(IconName::ArrowRight)
                        .disabled(s.base.is_none())
                        .tooltip("Use the common ancestor's text for this conflict")
                        .on_click(
                            cx.listener(move |this, _, w, cx| this.pick(i, Pick::Base, w, cx)),
                        ),
                )
                .when(used, |d| d.child(in_result(c.muted))),
        };
        let lines = if col == Col::Base && s.base.is_none() {
            vec![None; height]
        } else {
            layout::padded(text, height)
        };
        v_flex()
            .flex_1()
            .min_w_0()
            .border_l_1()
            .border_color(c.border)
            .child(bar)
            .children(
                lines
                    .into_iter()
                    .enumerate()
                    .map(|(k, line)| line_row(Some(start + k), line, c.fg, Some(bg), c)),
            )
            .when(col == Col::Base && s.base.is_none(), |d| {
                d.child(
                    div()
                        .px_2()
                        .text_xs()
                        .text_color(c.muted)
                        .child("No common ancestor (added on both sides)."),
                )
            })
            .into_any_element()
    }

    fn render_result_cell(
        &self,
        r: &Resolution,
        i: usize,
        start: usize,
        height: usize,
        c: &Colors,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let pick = r.pick(i).clone();
        let resolved = r.is_resolved(i);
        let (status, status_color, status_icon) = match &pick {
            Pick::Unresolved => (
                "Unresolved".to_string(),
                c.conflict,
                IconName::GitMergeConflict,
            ),
            _ if !resolved => (
                "Markers left".to_string(),
                c.conflict,
                IconName::TriangleAlert,
            ),
            Pick::Ours => (short(&self.labels.ours.name), c.ours, IconName::Check),
            Pick::Theirs => (short(&self.labels.theirs.name), c.theirs, IconName::Check),
            Pick::OursThenTheirs => ("Both, ours first".into(), c.fg, IconName::Check),
            Pick::TheirsThenOurs => ("Both, theirs first".into(), c.fg, IconName::Check),
            Pick::Base => ("Base".into(), c.muted, IconName::Check),
            Pick::Custom(_) => ("Edited".into(), c.fg, IconName::Pencil),
        };
        let this = cx.entity().downgrade();
        let (ours_name, theirs_name) = (
            short(&self.labels.ours.name),
            short(&self.labels.theirs.name),
        );
        let editing = pick != Pick::Unresolved || self.editing.contains(&i);
        let bar = h_flex()
            .h(px(CELL_BAR_H))
            .px_2()
            .gap_1()
            .font_family(cx.theme().font_family.clone())
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_1()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(status_color)
                    .child(Icon::new(status_icon).size(px(13.)).flex_none())
                    .child(div().min_w_0().truncate().child(status)),
            )
            .child(
                Button::new(("take-both", i))
                    .xsmall()
                    .ghost()
                    .icon(IconName::Combine)
                    .label("Both")
                    .dropdown_caret(true)
                    .tooltip("Keep both sides")
                    .dropdown_menu(move |menu, _, _| {
                        let (a, b) = (this.clone(), this.clone());
                        menu.item(
                            PopupMenuItem::new(format!("{ours_name} first, then {theirs_name}"))
                                .on_click(move |_, w, cx| {
                                    a.update(cx, |v, cx| v.pick(i, Pick::OursThenTheirs, w, cx))
                                        .ok();
                                }),
                        )
                        .item(
                            PopupMenuItem::new(format!("{theirs_name} first, then {ours_name}"))
                                .on_click(move |_, w, cx| {
                                    b.update(cx, |v, cx| v.pick(i, Pick::TheirsThenOurs, w, cx))
                                        .ok();
                                }),
                        )
                    }),
            )
            .when(
                !self.show_base && r.sides(i).is_some_and(|s| s.base.is_some()),
                |d| {
                    d.child(
                        Button::new(("take-base-r", i))
                            .xsmall()
                            .ghost()
                            .label("Base")
                            .tooltip("Use the common ancestor's text")
                            .on_click(
                                cx.listener(move |this, _, w, cx| this.pick(i, Pick::Base, w, cx)),
                            ),
                    )
                },
            )
            .when(!editing, |d| {
                d.child(
                    Button::new(("edit", i))
                        .xsmall()
                        .ghost()
                        .icon(IconName::Pencil)
                        .label("Edit")
                        .tooltip("Type the result yourself")
                        .on_click(cx.listener(move |this, _, w, cx| this.start_editing(i, w, cx))),
                )
            })
            .when(pick != Pick::Unresolved, |d| {
                d.child(
                    Button::new(("unpick", i))
                        .xsmall()
                        .ghost()
                        .icon(IconName::Undo2)
                        .label("Undo")
                        .tooltip("Back to unresolved")
                        .on_click(
                            cx.listener(move |this, _, w, cx| {
                                this.pick(i, Pick::Unresolved, w, cx)
                            }),
                        ),
                )
            });

        let body: AnyElement = match (editing, self.editors.get(i)) {
            (true, Some(editor)) => div()
                .w_full()
                .min_h(px(height as f32 * LINE_H))
                .pl(px(GUTTER_W - 8.))
                .child(
                    Textarea::new(editor).aria_label("Resolved text")
                        .small()
                        .appearance(false)
                        .bordered(false)
                        .font_family(cx.theme().mono_font_family.clone())
                        .w_full(),
                )
                .into_any_element(),
            _ => {
                // Unresolved: the markers as they are in the file, purple,
                // with each side tinted.
                let text = r.pick_text(i, &Pick::Unresolved);
                let mut section = Col::Ours;
                let rows: Vec<AnyElement> = layout::padded(&text, height)
                    .into_iter()
                    .enumerate()
                    .map(|(k, line)| {
                        let m = line.and_then(marker_char);
                        let (color, bg) = match m {
                            Some(ch) => {
                                section = match ch {
                                    '|' => Col::Base,
                                    '=' => Col::Theirs,
                                    _ => Col::Ours,
                                };
                                (c.conflict, Some(c.conflict_bg))
                            }
                            None => match section {
                                Col::Ours => (c.fg, Some(c.ours_bg)),
                                Col::Theirs => (c.fg, Some(c.theirs_bg)),
                                _ => (c.muted, Some(c.base_bg)),
                            },
                        };
                        line_row(Some(start + k), line, color, bg, c)
                    })
                    .collect();
                v_flex()
                    .id(("markers", i))
                    .w_full()
                    .cursor_text()
                    .children(rows)
                    .on_click(cx.listener(move |this, ev: &ClickEvent, w, cx| {
                        if ev.click_count() >= 2 {
                            this.start_editing(i, w, cx);
                        } else {
                            this.current = Some(i);
                            cx.notify();
                        }
                    }))
                    .into_any_element()
            }
        };
        v_flex()
            .flex_1()
            .min_w_0()
            .border_l_1()
            .border_r_1()
            .border_color(c.border)
            .when(!resolved, |d| d.bg(c.conflict_bg.opacity(0.35)))
            .child(bar)
            .child(body)
            .into_any_element()
    }

    fn render_conflict(
        &self,
        r: &Resolution,
        region: usize,
        i: usize,
        num: layout::Numbering,
        c: &Colors,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let rows = layout::conflict_rows(r, i, self.show_base);
        let current = self.current == Some(i);
        let resolved = r.is_resolved(i);
        let edge = if resolved { c.border } else { c.conflict };
        let mut row = h_flex().w_full().items_stretch();
        for col in self.columns() {
            row = row.child(match col {
                Col::Result => self.render_result_cell(r, i, num.result, rows.height, c, cx),
                Col::Ours => self.render_side_cell(r, i, col, num.ours, rows.height, c, cx),
                Col::Theirs => self.render_side_cell(r, i, col, num.theirs, rows.height, c, cx),
                Col::Base => self.render_side_cell(r, i, col, num.base, rows.height, c, cx),
            });
        }
        v_flex()
            .id(("conflict", region))
            .w_full()
            .my_1()
            .border_y_1()
            .border_color(edge)
            .when(current, |d| d.border_y_2().border_color(c.conflict))
            .child(row)
            .into_any_element()
    }

    fn render_regions(&self, r: &Resolution, c: &Colors, cx: &mut Context<Self>) -> AnyElement {
        if r.conflict_count() == 0 {
            return self.render_message(
                IconName::FileText,
                "No conflict markers are left in this file.",
                Some("It was edited outside the conflict tool. Mark it resolved to stage it as it is now."),
                vec![
                    Button::new("no-markers-mark")
                        .small()
                        .primary()
                        .label("Mark Resolved")
                        .on_click(cx.listener(|this, _, w, cx| this.mark_resolved(w, cx)))
                        .into_any_element(),
                ],
                cx,
            );
        }
        let numbering = layout::numbering(r);
        let blocks: Vec<AnyElement> = layout::blocks(r)
            .into_iter()
            .map(|b| match b {
                Block::Common {
                    region,
                    at_start,
                    at_end,
                } => self.render_common(r, region, (at_start, at_end), numbering[region], c, cx),
                Block::Conflict { region, conflict } => {
                    self.render_conflict(r, region, conflict, numbering[region], c, cx)
                }
            })
            .collect();
        v_flex()
            .size_full()
            .child(self.render_column_headers(c))
            .child(
                v_flex()
                    .id("conflict-regions")
                    .font_family(cx.theme().mono_font_family.clone())
                    .text_sm()
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .children(blocks),
            )
            .into_any_element()
    }

    fn render_message(
        &self,
        icon: IconName,
        title: &str,
        detail: Option<&str>,
        buttons: Vec<AnyElement>,
        cx: &App,
    ) -> AnyElement {
        ui::empty_state(
            icon,
            title.to_string(),
            detail.map(|d| SharedString::from(d.to_string())),
            cx,
        )
        .when(!buttons.is_empty(), |d| {
            d.child(h_flex().pt_2().gap_2().children(buttons))
        })
        .into_any_element()
    }

    fn render_body(&self, c: &Colors, cx: &mut Context<Self>) -> AnyElement {
        let Some(entry) = self.selected_entry() else {
            return self.render_message(
                IconName::GitMergeConflict,
                "Select a file to resolve",
                None,
                Vec::new(),
                cx,
            );
        };
        if entry.resolved {
            return self.render_message(
                IconName::CircleCheck,
                &format!("{} is resolved", entry.path),
                Some("Its resolution is staged. Reset it to see the conflict again."),
                vec![
                    Button::new("resolved-reset")
                        .small()
                        .label("Reset to Conflicted State")
                        .on_click(cx.listener(|this, _, w, cx| this.reset_file(w, cx)))
                        .into_any_element(),
                ],
                cx,
            );
        }
        match &self.state {
            FileState::Idle | FileState::Loading => {
                self.render_message(IconName::LoaderCircle, "Loading…", None, Vec::new(), cx)
            }
            FileState::Failed(e) => self.render_message(
                IconName::TriangleAlert,
                "Could not read the conflict",
                Some(e),
                Vec::new(),
                cx,
            ),
            FileState::Loaded(d) => match &d.content {
                Content::Text(r) => self.render_regions(r, c, cx),
                Content::Binary { ours, theirs } => {
                    let size = |s: &Option<usize>| match s {
                        Some(n) => format!("{n} bytes"),
                        None => "deleted".into(),
                    };
                    let (o, t) = (
                        short(&self.labels.ours.name),
                        short(&self.labels.theirs.name),
                    );
                    self.render_message(
                        IconName::File,
                        "Binary file: choose a whole version",
                        Some(&format!(
                            "This file is not text, so it can only be resolved as a whole. {} has {}, {} has {}.",
                            self.labels.ours.title(),
                            size(ours),
                            self.labels.theirs.title(),
                            size(theirs)
                        )),
                        vec![
                            Button::new("bin-ours")
                                .small()
                                .label(format!("Use {o}'s Version"))
                                .on_click(cx.listener(|this, _, w, cx| this.take_file(true, w, cx)))
                                .into_any_element(),
                            Button::new("bin-theirs")
                                .small()
                                .label(format!("Use {t}'s Version"))
                                .on_click(cx.listener(|this, _, w, cx| this.take_file(false, w, cx)))
                                .into_any_element(),
                            Button::new("bin-as-is")
                                .small()
                                .ghost()
                                .label("Mark Resolved As Is")
                                .tooltip("Stage the file currently in the working tree")
                                .on_click(cx.listener(|this, _, w, cx| this.mark_resolved(w, cx)))
                                .into_any_element(),
                        ],
                        cx,
                    )
                }
                Content::Presence => {
                    let (text, keeper) = labels::presence_conflict(d.kind, &self.labels)
                        .unwrap_or_else(|| (String::new(), Keeper::Neither));
                    let mut buttons = Vec::new();
                    if keeper != Keeper::Neither {
                        buttons.push(
                            Button::new("presence-keep")
                                .small()
                                .primary()
                                .label("Keep File")
                                .tooltip("Keep the modified version and stage it")
                                .on_click(
                                    cx.listener(|this, _, w, cx| this.keep_or_delete(true, w, cx)),
                                )
                                .into_any_element(),
                        );
                    }
                    buttons.push(
                        Button::new("presence-delete")
                            .small()
                            .when(keeper == Keeper::Neither, |b| b.primary())
                            .label("Delete File")
                            .tooltip("Delete the file and stage the deletion")
                            .on_click(
                                cx.listener(|this, _, w, cx| this.keep_or_delete(false, w, cx)),
                            )
                            .into_any_element(),
                    );
                    self.render_message(
                        IconName::FileX,
                        &text,
                        Some(match keeper {
                            Keeper::Neither => "Delete the file to accept the deletion.",
                            _ => "Keep the file to keep the modified version, or delete it to accept the deletion.",
                        }),
                        buttons,
                        cx,
                    )
                }
            },
        }
    }

    fn render_banner(&self, c: &Colors, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.files.is_empty() || !self.all_resolved() {
            return None;
        }
        let name = self.labels.op;
        let bar = h_flex()
            .flex_none()
            .h(px(48.))
            .px(theme::PAD_X)
            .gap_2()
            .border_t_1()
            .border_color(c.border)
            .bg(theme::surface_chrome(cx))
            .child(
                Icon::new(IconName::CircleCheck)
                    .size(px(16.))
                    .text_color(theme::accent(cx))
                    .flex_none(),
            )
            .child(
                div()
                    .flex_1()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(match name {
                        Some(op) => format!("All conflicts resolved. Continue the {op} to finish."),
                        None => "All conflicts resolved".into(),
                    }),
            );
        let bar = match name {
            Some(op) => bar
                .child(
                    Button::new("banner-abort")
                        .small()
                        .ghost()
                        .label(format!("Abort {op}"))
                        .on_click(cx.listener(|this, _, w, cx| this.abort_op(w, cx))),
                )
                .child(
                    Button::new("banner-continue")
                        .small()
                        .primary()
                        .label(format!("Continue {op}"))
                        .on_click(cx.listener(|this, _, w, cx| this.continue_op(w, cx))),
                ),
            None => bar.child(
                Button::new("banner-close")
                    .small()
                    .primary()
                    .label("Close")
                    .on_click(cx.listener(|this, _, w, cx| this.close(w, cx))),
            ),
        };
        Some(bar.into_any_element())
    }
}

impl Render for ConflictView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = Colors::new(cx);
        let list = self.render_file_list(&c, cx);
        let header = self.render_header(&c, cx);
        let body = self.render_body(&c, cx);
        let banner = self.render_banner(&c, cx);
        h_flex()
            .key_context(KEY_CONTEXT)
            .track_focus(&self.focus)
            .size_full()
            .items_stretch()
            .border_1()
            .border_color(c.border)
            .rounded_md()
            .overflow_hidden()
            .on_action(cx.listener(|this, _: &NextConflict, w, cx| this.navigate(true, w, cx)))
            .on_action(cx.listener(|this, _: &PreviousConflict, w, cx| this.navigate(false, w, cx)))
            .when(self.standalone.is_none(), |d| {
                d.child(div().w(px(LIST_W)).flex_none().h_full().child(list))
            })
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .child(header)
                    .child(div().flex_1().min_h_0().child(body))
                    .children(banner),
            )
    }
}
