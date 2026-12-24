//! CONTRACT: `DiffView` renders the diff of one file (or of a whole commit /
//! stash) and is embedded by `ChangesPane` and `CommitDetails`.
//!
//! * Construction: `DiffView::new(repo: Entity<RepoView>, window, cx)`; it
//!   shows nothing until `set_source` is called. Owners create one and keep
//!   it (`cx.new(|cx| DiffView::new(repo.clone(), window, cx))`).
//! * Input: `DiffView::set_source(&mut self, Option<DiffSource>, cx)`, called
//!   by the owner whenever the selected file changes. `source()` returns it.
//! * Loading: on `set_source` and on `RepoEvent::ModelChanged` (working-copy
//!   and stash sources; commits are immutable) it reloads in the background
//!   with `git_core::diff::{diff_unstaged, diff_staged, diff_commit,
//!   diff_stash, read_blob}`. When the reloaded content is identical, scroll
//!   position and selection are kept; when it changed for the same source,
//!   the scroll position is kept and the selection cleared.
//! * Staging (working-copy owner only):
//!   `set_staging_mode(Some(StagingMode::Unstaged | Staged), cx)` shows hunk
//!   buttons and lets the user select changed lines (click / shift-click /
//!   ⌘-click / drag). The view never runs git for this: it emits
//!   [`DiffViewEvent::LinesAction`] with the rendered `FileDiff` (see
//!   [`DiffView::current_file`]) and a `LineSelection` whose (hunk, line)
//!   pairs index exactly that `FileDiff`; hunk buttons send
//!   `LineSelection::whole_hunk(i)`. The owner subscribes
//!   (`cx.subscribe(&diff, |this, _, ev: &DiffViewEvent, cx| ..)`) and runs
//!   `git_core::stage::{stage_lines, unstage_lines, discard_lines}` through
//!   `RepoView::run_git_op*` with `GitOp::new(..).refresh(RefreshScope::STATUS)`.
//!   Staging controls are hidden while "ignore whitespace" is on (such diffs
//!   can't be applied) and for multi-file diffs.
//! * Colours: `theme::added`/`removed` (blue/orange) and their `_bg`
//!   variants, always with a `+`/`-` gutter glyph.
//! * Keys (when focused): `]` / ⌥↓ next hunk, `[` / ⌥↑ previous hunk,
//!   ⌘C copy selected lines (no `+`/`-`), ⌘A select all, Esc clear selection.
//!
//! * Line annotations (pull request review): `set_line_annotations` shows a
//!   label at the end of given lines, `selected_line` tells which file line
//!   the selection's head is on, and `reveal_line` scrolls to and selects a
//!   line. See [`lines`].
//!
//! Pure logic lives in `rows` (row building, selection mapping, copy text,
//! hunk navigation), `lines` (line references) and `load` (background
//! loading); all are unit-tested.

pub mod comment;
mod edit;
pub mod lines;
pub mod load;
pub mod rows;

use std::ops::Range;
use std::sync::Arc;

use git_core::Oid;
use git_core::diff::{DiffOptions, FileDiff, LineKind};
use git_core::stage::LineSelection;
use gpui_kit::component::button::{Button, ButtonGroup, ButtonVariants as _};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::scroll::Scrollbar;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Selectable as _, Sizable as _, WindowExt as _,
    h_flex, input, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, AnyWindowHandle, App, AppContext as _, ClipboardItem, Context, Entity,
    EventEmitter, FocusHandle, Focusable, FontWeight, HighlightStyle, Hsla, Image, ImageFormat,
    InteractiveElement as _, IntoElement, KeyDownEvent, ListAlignment,
    ListHorizontalSizingBehavior, ListOffset, ListState, MouseButton, MouseDownEvent,
    MouseMoveEvent, ObjectFit, ParentElement as _, Pixels, Render, ScrollStrategy, SharedString,
    StatefulInteractiveElement as _, Styled as _, StyledImage as _, StyledText, Subscription, Task,
    UniformListScrollHandle, Window, div, img, list, px, uniform_list,
};

use crate::icons::IconName;
use crate::repo_view::{RepoEvent, RepoView, error_text};
use crate::{theme, ui};
use lines::{Annotations, LineRef, LineSide};
use rows::{ContextLines, DiffPrefs, Layout, Row, RowSelection, Side};

/// What a [`DiffView`] shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiffSource {
    /// A working-copy file: staged (index vs HEAD) or unstaged (worktree vs index).
    WorkingCopy { path: String, staged: bool },
    /// A file of a commit against its first parent; `path: None` = whole commit.
    Commit { oid: Oid, path: Option<String> },
    /// A stash entry; `path: None` = whole stash.
    Stash { index: usize, path: Option<String> },
    /// The combined changes of several commits: `from` (exclusive; `None` =
    /// the empty tree, for ranges that start at a root commit) to `to`.
    /// `path: None` = every file.
    Range {
        from: Option<Oid>,
        to: Oid,
        path: Option<String>,
    },
    /// Two files or two directories outside any repository
    /// (`fuji difftool`); only for a view made with [`DiffView::standalone`].
    Paths(git_core::no_index::Sides),
    /// Everything the worktree at `workdir` changed since its HEAD (staged,
    /// unstaged and untracked together): the agent split's live diff. Any
    /// worktree of the repository, not only the tab's own; the owner calls
    /// [`DiffView::refresh`] when its files change. `path: None` = every file.
    Live {
        workdir: std::path::PathBuf,
        path: Option<String>,
    },
}

/// Which side of the working copy the staging controls act on.
#[allow(dead_code)] // constructed by the changes pane
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StagingMode {
    /// Worktree vs index: "Stage" and "Discard".
    Unstaged,
    /// Index vs HEAD: "Unstage".
    Staged,
}

/// What the owner should do with the selected lines.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineAction {
    Stage,
    Unstage,
    Discard,
}

/// Events a [`DiffView`] emits.
#[allow(dead_code)] // read by the owner panes
#[derive(Debug, Clone)]
pub enum DiffViewEvent {
    /// Run `action` on `selection` of `file` (the exact `FileDiff` rendered).
    LinesAction {
        file: FileDiff,
        selection: LineSelection,
        action: LineAction,
    },
    /// A load finished and its content differs from what was shown (the
    /// live diff marks the files that changed).
    Loaded,
    /// Comment on these lines for the agent (the comment bar's button; see
    /// [`DiffView::set_comments`]).
    Comment(comment::CommentTarget),
}

/// Row height (and line height) of the diff body.
const ROW_H: Pixels = px(20.);
/// Approximate advance of one monospace character at `FONT_SIZE`.
const CHAR_W: f32 = 7.3;
const FONT_SIZE: Pixels = px(12.);

/// Diff settings from the persisted preferences (`state::UiPrefs::diff`),
/// shared by every diff view.
fn prefs_from_state(p: &crate::state::DiffViewPrefs) -> DiffPrefs {
    use crate::state::{DiffContextPref as C, DiffLayoutPref as L};
    DiffPrefs {
        layout: match p.layout {
            L::Unified => Layout::Unified,
            L::Split => Layout::Split,
        },
        wrap: p.wrap,
        ignore_whitespace: p.ignore_whitespace,
        context: match p.context {
            C::Three => ContextLines::Three,
            C::Ten => ContextLines::Ten,
            C::All => ContextLines::WholeFile,
        },
        syntax: p.syntax,
    }
}

fn prefs_to_state(p: DiffPrefs) -> crate::state::DiffViewPrefs {
    use crate::state::{DiffContextPref as C, DiffLayoutPref as L};
    crate::state::DiffViewPrefs {
        layout: match p.layout {
            Layout::Unified => L::Unified,
            Layout::Split => L::Split,
        },
        ignore_whitespace: p.ignore_whitespace,
        context: match p.context {
            ContextLines::Three => C::Three,
            ContextLines::Ten => C::Ten,
            ContextLines::WholeFile => C::All,
        },
        wrap: p.wrap,
        syntax: p.syntax,
    }
}

/// Image comparison style.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ImageMode {
    SideBySide,
    /// New image over the old one with this opacity (percent).
    Onion(u8),
}

/// Decoded side of a binary file.
#[derive(Clone)]
struct BinSide {
    size: Option<u64>,
    image: Option<Arc<Image>>,
}

impl PartialEq for BinSide {
    fn eq(&self, other: &Self) -> bool {
        self.size == other.size
            && match (&self.image, &other.image) {
                (Some(a), Some(b)) => a.bytes == b.bytes,
                (None, None) => true,
                _ => false,
            }
    }
}

#[derive(Clone, PartialEq)]
struct BinInfo {
    old: BinSide,
    new: BinSide,
}

/// Everything derived from one load.
struct Content {
    files: Vec<FileDiff>,
    binary: Vec<Option<BinInfo>>,
    rows: Vec<Row>,
    hunk_rows: Vec<usize>,
    digits: usize,
    longest: usize,
}

impl Content {
    fn new(files: Vec<FileDiff>, binary: Vec<Option<BinInfo>>, layout: Layout) -> Self {
        let rows = rows::build_rows(&files, layout);
        Self {
            hunk_rows: rows::hunk_rows(&rows),
            digits: rows::line_number_digits(&files),
            longest: rows::longest_row(&files, &rows),
            rows,
            files,
            binary,
        }
    }

    fn rebuild(&mut self, layout: Layout) {
        self.rows = rows::build_rows(&self.files, layout);
        self.hunk_rows = rows::hunk_rows(&self.rows);
        self.longest = rows::longest_row(&self.files, &self.rows);
    }
}

enum LoadState {
    Idle,
    Loading,
    Error(SharedString),
}

pub struct DiffView {
    /// None for a standalone view (`fuji difftool`).
    repo: Option<Entity<RepoView>>,
    window: AnyWindowHandle,
    source: Option<DiffSource>,
    prefs: DiffPrefs,
    /// Reload without `max_bytes` ("Show anyway").
    show_large: bool,
    /// Syntax mode is on but `difft` was not found (line diff shown).
    syntax_missing: bool,
    staging: Option<StagingMode>,
    /// The view as last laid out, and whether that is too narrow for two
    /// columns: Split then shows as Unified (the preference is kept).
    size: crate::ui::Measured,
    narrow: bool,
    /// Expand / Pop out buttons in the header (the details panels' diffs).
    host_controls: bool,
    /// The comment bar under the diff (the live diff: comments go to the
    /// worktree's agent).
    comments: bool,
    content: Option<Content>,
    state: LoadState,
    generation: u64,
    /// The next applied load is for a new source (scroll to top).
    pending_fresh: bool,
    selection: Option<RowSelection>,
    dragging: bool,
    hunk_cursor: Option<usize>,
    image_mode: ImageMode,
    annotations: Annotations,
    scroll: UniformListScrollHandle,
    list_state: ListState,
    focus_handle: FocusHandle,
    _load_task: Option<Task<()>>,
    _subs: Vec<Subscription>,
}

impl EventEmitter<DiffViewEvent> for DiffView {}

impl Focusable for DiffView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl DiffView {
    pub fn new(repo: Entity<RepoView>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::build(Some(repo), window, cx)
    }

    /// A view with no repository, for [`DiffSource::Paths`].
    pub fn standalone(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::build(None, window, cx)
    }

    fn build(repo: Option<Entity<RepoView>>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut subs = vec![
            // Settings ▸ Diff writes the same preferences as the toolbar.
            cx.observe_global::<crate::state::UiPrefsStore>(|this, cx| {
                let prefs = prefs_from_state(&crate::state::ui_prefs(cx).diff);
                this.update_prefs(cx, |p| *p = prefs);
            }),
        ];
        if let Some(repo) = &repo {
            subs.push(cx.subscribe(repo, |this, _, ev: &RepoEvent, cx| {
                if matches!(ev, RepoEvent::ModelChanged)
                    && matches!(
                        this.source,
                        Some(DiffSource::WorkingCopy { .. } | DiffSource::Stash { .. })
                    )
                {
                    this.reload(false, cx);
                }
            }));
        }
        Self {
            repo,
            window: window.window_handle(),
            source: None,
            prefs: prefs_from_state(&crate::state::ui_prefs(cx).diff),
            show_large: false,
            syntax_missing: false,
            staging: None,
            size: Default::default(),
            narrow: false,
            host_controls: false,
            comments: false,
            content: None,
            state: LoadState::Idle,
            generation: 0,
            pending_fresh: false,
            selection: None,
            dragging: false,
            hunk_cursor: None,
            image_mode: ImageMode::SideBySide,
            annotations: Annotations::default(),
            scroll: UniformListScrollHandle::new(),
            list_state: ListState::new(0, ListAlignment::Top, px(400.)),
            focus_handle: cx.focus_handle(),
            _load_task: None,
            _subs: subs,
        }
    }

    /// Shows the Expand and Pop out buttons (a details panel's diff).
    pub fn with_host_controls(mut self) -> Self {
        self.host_controls = true;
        self
    }

    #[allow(dead_code)] // shared API for the pane modules
    pub fn source(&self) -> Option<&DiffSource> {
        self.source.as_ref()
    }

    /// Shows `source` (or nothing). No-op when unchanged.
    pub fn set_source(&mut self, source: Option<DiffSource>, cx: &mut Context<Self>) {
        if self.source == source {
            return;
        }
        self.source = source;
        self.show_large = false;
        self.content = None;
        self.selection = None;
        self.hunk_cursor = None;
        self.reload(true, cx);
        cx.notify();
    }

    /// Shows the comment bar: select lines, then Comment (or Enter) emits
    /// [`DiffViewEvent::Comment`]. Off while staging controls are on.
    pub fn set_comments(&mut self, on: bool, cx: &mut Context<Self>) {
        if self.comments != on {
            self.comments = on;
            cx.notify();
        }
    }

    /// The lines the selection covers, for a comment.
    pub fn comment_target(&self) -> Option<comment::CommentTarget> {
        let (c, sel) = (self.content.as_ref()?, self.selection.as_ref()?);
        comment::target(&c.files, &c.rows, sel)
    }

    fn start_comment(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.comments || self.staging.is_some() {
            return false;
        }
        let Some(t) = self.comment_target() else {
            return false;
        };
        cx.emit(DiffViewEvent::Comment(t));
        true
    }

    /// Turns the staging controls on (`Some`) or off.
    #[allow(dead_code)] // shared API for the changes pane
    pub fn set_staging_mode(&mut self, mode: Option<StagingMode>, cx: &mut Context<Self>) {
        if self.staging != mode {
            self.staging = mode;
            self.selection = None;
            cx.notify();
        }
    }

    /// Every file of the loaded diff (empty while loading).
    #[allow(dead_code)] // shared API for the pane modules
    pub fn files(&self) -> &[FileDiff] {
        self.content.as_ref().map_or(&[], |c| &c.files)
    }

    /// The rendered file: the only file, or (multi-file diffs) the file of
    /// the selection, if any.
    #[allow(dead_code)] // shared API for the pane modules
    pub fn current_file(&self) -> Option<&FileDiff> {
        let c = self.content.as_ref()?;
        if c.files.len() == 1 {
            return c.files.first();
        }
        let sel = self.selection.as_ref()?;
        c.files.get(c.rows.get(sel.anchor)?.file())
    }

    // -------------------------------------------------------- annotations

    /// Shows `label` at the end of each given line (replaces the previous set).
    #[allow(dead_code)] // shared API for the pane modules
    pub fn set_line_annotations(
        &mut self,
        items: Vec<(LineRef, SharedString)>,
        cx: &mut Context<Self>,
    ) {
        let annotations = Annotations::new(items);
        if annotations != self.annotations {
            self.annotations = annotations;
            cx.notify();
        }
    }

    /// The file line under the selection's head row, if it is a line.
    #[allow(dead_code)] // shared API for the pane modules
    pub fn selected_line(&self) -> Option<LineRef> {
        let (c, sel) = (self.content.as_ref()?, self.selection.as_ref()?);
        lines::row_line(&c.files, &c.rows, sel.head, sel.side)
    }

    /// Scrolls to `target` and selects it. False when the diff doesn't show it.
    #[allow(dead_code)] // shared API for the pane modules
    pub fn reveal_line(&mut self, target: &LineRef, cx: &mut Context<Self>) -> bool {
        let Some(c) = &self.content else { return false };
        let Some(row) = lines::find_row(&c.files, &c.rows, target) else {
            return false;
        };
        let side = match (self.layout(), target.side) {
            (Layout::Unified, _) => Side::Both,
            (Layout::Split, LineSide::Old) => Side::Old,
            (Layout::Split, LineSide::New) => Side::New,
        };
        self.selection = Some(RowSelection::single(row, side));
        self.scroll_to_row(row.saturating_sub(3));
        cx.notify();
        true
    }

    // ------------------------------------------------------------ loading

    fn diff_options(&self) -> DiffOptions {
        DiffOptions {
            context: self.prefs.context.value(),
            ignore_whitespace: self.prefs.ignore_whitespace,
            detect_renames: true,
            max_bytes: (!self.show_large).then_some(load::DEFAULT_MAX_BYTES),
        }
    }

    /// Starts a background load. `fresh`: a new source (scroll to top).
    fn reload(&mut self, fresh: bool, cx: &mut Context<Self>) {
        let Some(source) = self.source.clone() else {
            self._load_task = None;
            self.state = LoadState::Idle;
            return;
        };
        self.generation += 1;
        self.pending_fresh |= fresh;
        let generation = self.generation;
        if self.content.is_none() {
            self.state = LoadState::Loading;
        }
        let live_dir = match &source {
            DiffSource::Live { workdir, .. } => Some(workdir.clone()),
            _ => None,
        };
        // A live diff opens its own worktree (and may be set from inside a
        // `RepoView` update, where the tab can't be read).
        let repo = match live_dir {
            Some(_) => None,
            None => self.repo.as_ref().map(|r| r.read(cx).repo().clone()),
        };
        let opts = self.diff_options();
        let syntax = self.prefs.syntax.then_some(self.prefs.context.value());
        let window = self.window;
        self._load_task = Some(cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    // A live diff reads its own worktree, which may not be
                    // the tab's.
                    let repo = match live_dir {
                        Some(dir) => Some(git_core::Repo::open(&dir)?),
                        None => repo,
                    };
                    let (l, missing) = match (&source, &repo) {
                        (DiffSource::Paths(sides), _) => {
                            let mut l = load::load_paths(sides, &opts)?;
                            let missing = syntax.is_some_and(|context| {
                                load::apply_syntax_paths(sides, &mut l.files, context)
                                    == load::SyntaxOutcome::Missing
                            });
                            (l, missing)
                        }
                        (_, Some(repo)) => {
                            let mut l = load::load(repo, &source, &opts)?;
                            let missing = match syntax {
                                Some(context) => {
                                    load::apply_syntax(repo, &source, &mut l.files, context)?
                                        == load::SyntaxOutcome::Missing
                                }
                                None => false,
                            };
                            (l, missing)
                        }
                        (_, None) => {
                            return Err(git_core::Error::Other("no repository".into()));
                        }
                    };
                    let binary = l.binary.into_iter().map(|b| b.map(decode)).collect();
                    Ok::<_, git_core::Error>((l.files, binary, missing))
                })
                .await;
            this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                match result {
                    Ok((files, binary, missing)) => {
                        this.syntax_missing = missing;
                        let fresh = std::mem::take(&mut this.pending_fresh);
                        if this.apply(files, binary, fresh) {
                            cx.emit(DiffViewEvent::Loaded);
                        }
                    }
                    Err(e) => {
                        let msg = error_text(&anyhow::Error::from(e));
                        let repeated =
                            matches!(&this.state, LoadState::Error(m) if m.as_ref() == msg);
                        this.pending_fresh = false;
                        if repeated {
                            return;
                        }
                        this.state = LoadState::Error(msg.clone().into());
                        window
                            .update(cx, |_, window, cx| {
                                window.push_notification(
                                    Notification::error(msg).title("Couldn't load diff"),
                                    cx,
                                )
                            })
                            .ok();
                    }
                }
                cx.notify();
            })
            .ok();
        }));
    }

    /// Shows a finished load; false when it is what was already shown.
    fn apply(&mut self, files: Vec<FileDiff>, binary: Vec<Option<BinInfo>>, fresh: bool) -> bool {
        self.state = LoadState::Idle;
        if let Some(c) = &self.content
            && c.files == files
            && c.binary == binary
        {
            return false; // unchanged: keep scroll and selection
        }
        let top = self.top_row();
        let content = Content::new(files, binary, self.layout());
        let count = content.rows.len();
        self.content = Some(content);
        self.selection = None;
        self.dragging = false;
        self.hunk_cursor = None;
        self.list_state.reset(count);
        if fresh {
            self.scroll.scroll_to_item(0, ScrollStrategy::Top);
        } else {
            let top = top.min(count.saturating_sub(1));
            self.list_state.scroll_to(ListOffset {
                item_ix: top,
                offset_in_item: px(0.),
            });
        }
        true
    }

    /// Loads the source again (the live diff, when its worktree's files
    /// change). Scroll position is kept; nothing happens when the content
    /// is the same.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        self.reload(false, cx);
    }

    /// Scrolls a multi-file diff so `path`'s header is at the top. False
    /// when the loaded diff has no such file.
    pub fn scroll_to_file(&mut self, path: &str, cx: &mut Context<Self>) -> bool {
        let Some(c) = &self.content else { return false };
        let Some(file) = c
            .files
            .iter()
            .position(|f| f.new_path == path || f.old_path == path)
        else {
            return false;
        };
        let Some(row) = c.rows.iter().position(|r| r.file() == file) else {
            return false;
        };
        self.scroll_to_row(row);
        cx.notify();
        true
    }

    // ----------------------------------------------------------- settings

    fn update_prefs(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut DiffPrefs)) {
        let before = self.prefs;
        f(&mut self.prefs);
        if before == self.prefs {
            return;
        }
        let stored = prefs_to_state(self.prefs);
        crate::state::update_ui_prefs(cx, |p| p.diff = stored);
        if before.context != self.prefs.context
            || before.ignore_whitespace != self.prefs.ignore_whitespace
            || before.syntax != self.prefs.syntax
        {
            self.reload(false, cx);
        }
        let was = self.effective(before.layout);
        if was != self.layout() || before.wrap != self.prefs.wrap {
            self.relayout(was);
        }
        cx.notify();
    }

    /// The layout drawn: the preference, except Unified when narrow.
    fn layout(&self) -> Layout {
        self.effective(self.prefs.layout)
    }

    fn effective(&self, pref: Layout) -> Layout {
        if self.narrow { Layout::Unified } else { pref }
    }

    /// Rebuilds the rows after the drawn layout or wrapping changed,
    /// keeping roughly the same place.
    fn relayout(&mut self, before: Layout) {
        let top = self.top_row();
        let layout = self.layout();
        if let Some(c) = &mut self.content {
            if before != layout {
                // Keep roughly the same place: map the top row through its hunk.
                let anchor = c
                    .rows
                    .get(top)
                    .and_then(|r| r.hunk().map(|h| (r.file(), h)));
                c.rebuild(layout);
                let new_top = anchor
                    .and_then(|(f, h)| {
                        c.rows
                            .iter()
                            .position(|r| matches!(*r, Row::Hunk { file, hunk } if file == f && hunk == h))
                    })
                    .unwrap_or(0);
                self.selection = None;
                self.hunk_cursor = None;
                self.list_state.reset(c.rows.len());
                self.scroll_to_row(new_top);
            } else {
                self.list_state.reset(c.rows.len());
                self.scroll_to_row(top);
            }
        }
    }

    fn show_anyway(&mut self, cx: &mut Context<Self>) {
        self.show_large = true;
        self.reload(false, cx);
        cx.notify();
    }

    // --------------------------------------------------------- navigation

    fn top_row(&self) -> usize {
        if self.prefs.wrap {
            self.list_state.logical_scroll_top().item_ix
        } else {
            let state = self.scroll.0.borrow();
            match &state.deferred_scroll_to_item {
                Some(d) => d.item_index,
                None => (-state.base_handle.offset().y / ROW_H).max(0.) as usize,
            }
        }
    }

    fn visible_rows(&self) -> usize {
        let h = if self.prefs.wrap {
            self.list_state.viewport_bounds().size.height
        } else {
            self.scroll.0.borrow().base_handle.bounds().size.height
        };
        ((h / ROW_H) as usize).max(1)
    }

    fn scroll_to_row(&mut self, row: usize) {
        if self.prefs.wrap {
            self.list_state.scroll_to(ListOffset {
                item_ix: row,
                offset_in_item: px(0.),
            });
        } else {
            self.scroll.scroll_to_item(row, ScrollStrategy::Top);
        }
    }

    // ------------------------------------------------------------- edit

    /// The working-copy file and line (1-based) that Edit opens: the
    /// selected row's, else the current or first hunk's.
    fn edit_target(&self, cx: &App) -> Option<(std::path::PathBuf, u32)> {
        let c = self.content.as_ref()?;
        let workdir = match self.source.as_ref()? {
            DiffSource::Live { workdir, .. } => workdir.clone(),
            DiffSource::Paths(_) => return None,
            _ => self.repo.as_ref()?.read(cx).repo().workdir.clone(),
        };
        let (file, line) = edit::target(
            &c.files,
            &c.rows,
            self.selection.as_ref().map(|s| s.head),
            self.hunk_cursor,
            c.hunk_rows.first().copied(),
        )?;
        let path = workdir.join(&c.files.get(file)?.new_path);
        path.is_file().then_some((path, line))
    }

    /// Opens the file in Fuji's editor (Files) at the line.
    fn edit_here(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let (Some(repo), Some((path, line))) = (self.repo.clone(), self.edit_target(cx)) {
            // After this update: leaving the agent split updates the live
            // diff, which holds this view.
            window.defer(cx, move |window, cx| {
                crate::editor::open_path(&repo, path, Some(line), window, cx);
            });
        }
    }

    /// Opens the file in the external editor (Settings ▸ Integrations) at
    /// the line.
    fn edit_outside(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((path, line)) = self.edit_target(cx) {
            crate::integrations::open_in_editor_at(path, Some(line), window, cx);
        }
    }

    /// Edit (in Fuji) and Open in the external editor, for the header.
    fn render_edit_buttons(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (_, line) = self.edit_target(cx)?;
        let editor = crate::integrations::editor_name(cx);
        Some(
            h_flex()
                .flex_none()
                .gap_0p5()
                .when(self.repo.is_some(), |d| {
                    d.child(
                        Button::new("diff-edit")
                            .xsmall()
                            .ghost()
                            .icon(IconName::Pencil)
                            .tooltip(format!("Edit at line {line}   E  or double-click a line"))
                            .on_click(cx.listener(|this, _, window, cx| this.edit_here(window, cx))),
                    )
                })
                .child(
                    Button::new("diff-open-editor")
                        .xsmall()
                        .ghost()
                        .icon(IconName::ExternalLink)
                        .tooltip(crate::ui::keys(&format!("Open in {editor} at line {line}   ⇧E")))
                        .on_click(
                            cx.listener(|this, _, window, cx| this.edit_outside(window, cx)),
                        ),
                )
                .child(separator(cx))
                .into_any_element(),
        )
    }

    fn goto_hunk(&mut self, forward: bool, cx: &mut Context<Self>) {
        let Some(c) = &self.content else { return };
        let top = self.top_row();
        // The last hunk we jumped to counts while it is on screen (the list
        // can't always scroll it to the top).
        let from = self
            .hunk_cursor
            .filter(|&h| h >= top && h < top + self.visible_rows())
            .unwrap_or(top);
        let target = if forward {
            rows::next_hunk(&c.hunk_rows, Some(from))
        } else {
            rows::prev_hunk(&c.hunk_rows, from)
        };
        if let Some(t) = target {
            self.hunk_cursor = Some(t);
            self.scroll_to_row(t);
            cx.notify();
        }
    }

    // ---------------------------------------------------------- selection

    fn on_row_down(
        &mut self,
        ix: usize,
        side: Side,
        ev: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus_handle, cx);
        let m = ev.modifiers;
        if ev.click_count == 2 && !m.shift && !m.platform && !m.control {
            // Double-click: edit the file at this line.
            self.selection = Some(RowSelection::single(ix, side));
            self.dragging = false;
            self.edit_here(window, cx);
            cx.stop_propagation();
            return;
        }
        match &mut self.selection {
            Some(sel) if ev.modifiers.shift => sel.extend_to(ix),
            Some(sel) if ev.modifiers.platform || ev.modifiers.control => sel.toggle(ix),
            _ => {
                self.selection = Some(RowSelection::single(ix, side));
                self.dragging = true;
            }
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn on_row_move(&mut self, ix: usize, ev: &MouseMoveEvent, cx: &mut Context<Self>) {
        if !self.dragging {
            return;
        }
        if ev.pressed_button != Some(MouseButton::Left) {
            self.dragging = false;
            return;
        }
        if let Some(sel) = &mut self.selection
            && sel.head != ix
        {
            sel.extend_to(ix);
            cx.notify();
        }
    }

    fn copy(&mut self, cx: &mut Context<Self>) {
        let (Some(c), Some(sel)) = (&self.content, &self.selection) else {
            return;
        };
        let text = rows::copy_text(&c.files, &c.rows, sel);
        if !text.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    fn select_all(&mut self, cx: &mut Context<Self>) {
        if let Some(c) = &self.content
            && !c.rows.is_empty()
        {
            let side = match self.layout() {
                Layout::Unified => Side::Both,
                Layout::Split => Side::New,
            };
            let mut sel = RowSelection::single(0, side);
            sel.extend_to(c.rows.len() - 1);
            self.selection = Some(sel);
            cx.notify();
        }
    }

    fn on_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let k = &ev.keystroke;
        let m = k.modifiers;
        let plain = !m.platform && !m.control && !m.alt && !m.shift;
        match k.key.as_str() {
            "]" if plain => self.goto_hunk(true, cx),
            "[" if plain => self.goto_hunk(false, cx),
            "down" if m.alt && !m.platform => self.goto_hunk(true, cx),
            "up" if m.alt && !m.platform => self.goto_hunk(false, cx),
            "c" if m.platform && !m.shift && !m.alt => self.copy(cx),
            "a" if m.platform && !m.shift && !m.alt => self.select_all(cx),
            "enter" if plain && self.start_comment(cx) => {}
            "e" if plain => self.edit_here(window, cx),
            "e" if m.shift && !m.platform && !m.control && !m.alt => self.edit_outside(window, cx),
            "escape" if self.selection.is_some() => {
                self.selection = None;
                cx.notify();
            }
            _ => return,
        }
        cx.stop_propagation();
    }

    // ------------------------------------------------------------ staging

    /// The syntax diff is on screen (Syntax mode with difft installed).
    fn syntax_shown(&self) -> bool {
        self.prefs.syntax && !self.syntax_missing
    }

    /// Staging controls apply (single file, whitespace not ignored, line diff).
    fn staging_active(&self) -> Option<StagingMode> {
        let c = self.content.as_ref()?;
        (c.files.len() == 1
            && !self.prefs.ignore_whitespace
            && !self.syntax_shown()
            && matches!(self.source, Some(DiffSource::WorkingCopy { .. })))
        .then_some(self.staging?)
    }

    fn selected_lines(&self) -> LineSelection {
        match (&self.content, &self.selection) {
            (Some(c), Some(sel)) if self.staging_active().is_some() => {
                rows::line_selection(&c.files, &c.rows, sel, 0)
            }
            _ => LineSelection::new(),
        }
    }

    fn emit_action(
        &mut self,
        selection: LineSelection,
        action: LineAction,
        cx: &mut Context<Self>,
    ) {
        let Some(file) = self.content.as_ref().and_then(|c| c.files.first()).cloned() else {
            return;
        };
        if selection.is_empty() {
            return;
        }
        self.selection = None;
        cx.emit(DiffViewEvent::LinesAction {
            file,
            selection,
            action,
        });
        cx.notify();
    }
}

/// Builds the UI side of a binary file (decodes nothing; gpui decodes lazily).
fn decode(b: load::BinaryInfo) -> BinInfo {
    let side = |s: load::BlobSide, fmt: Option<ImageFormat>| BinSide {
        size: s.size,
        image: s
            .image
            .zip(fmt)
            .map(|(bytes, f)| Arc::new(Image::from_bytes(f, bytes))),
    };
    // The format is only known from the path; the caller kept bytes only for images.
    let fmt = |s: &load::BlobSide| s.image.as_ref().and_then(|b| sniff_format(b));
    let (fo, fn_) = (fmt(&b.old), fmt(&b.new));
    BinInfo {
        old: side(b.old, fo),
        new: side(b.new, fn_),
    }
}

/// Image format from the file's magic bytes (falls back to SVG for text).
fn sniff_format(b: &[u8]) -> Option<ImageFormat> {
    Some(if b.starts_with(b"\x89PNG") {
        ImageFormat::Png
    } else if b.starts_with(&[0xff, 0xd8, 0xff]) {
        ImageFormat::Jpeg
    } else if b.starts_with(b"GIF8") {
        ImageFormat::Gif
    } else if b.len() > 12 && &b[0..4] == b"RIFF" && &b[8..12] == b"WEBP" {
        ImageFormat::Webp
    } else if b.starts_with(b"BM") {
        ImageFormat::Bmp
    } else if b.starts_with(b"II*\0") || b.starts_with(b"MM\0*") {
        ImageFormat::Tiff
    } else if b.starts_with(&[0, 0, 1, 0]) {
        ImageFormat::Ico
    } else if std::str::from_utf8(&b[..b.len().min(4096)]).is_ok_and(|s| s.contains("<svg")) {
        ImageFormat::Svg
    } else {
        return None;
    })
}

// ---------------------------------------------------------------- render

struct Colors {
    added: Hsla,
    removed: Hsla,
    added_bg: Hsla,
    removed_bg: Hsla,
    added_word: Hsla,
    removed_word: Hsla,
    muted: Hsla,
    muted_bg: Hsla,
    selection: Hsla,
    marker: Hsla,
    hunk_bg: Hsla,
    hunk_line: Hsla,
    empty_bg: Hsla,
    gutter_added: Hsla,
    gutter_removed: Hsla,
    gutter_line: Hsla,
}

impl Colors {
    fn new(cx: &App) -> Self {
        let t = cx.theme();
        let dark = theme::is_dark(cx);
        Self {
            added: theme::added(cx),
            removed: theme::removed(cx),
            added_bg: theme::added_bg(cx),
            removed_bg: theme::removed_bg(cx),
            added_word: theme::added(cx).opacity(if dark { 0.42 } else { 0.30 }),
            removed_word: theme::removed(cx).opacity(if dark { 0.42 } else { 0.30 }),
            muted: t.muted_foreground,
            muted_bg: t.muted,
            selection: t.primary.opacity(if dark { 0.34 } else { 0.22 }),
            marker: t.primary,
            hunk_bg: t.primary.opacity(if dark { 0.08 } else { 0.05 }),
            hunk_line: t.border.opacity(0.7),
            empty_bg: t.foreground.opacity(if dark { 0.04 } else { 0.035 }),
            gutter_added: theme::added(cx).opacity(if dark { 0.26 } else { 0.18 }),
            gutter_removed: theme::removed(cx).opacity(if dark { 0.26 } else { 0.18 }),
            gutter_line: t.border.opacity(0.8),
        }
    }

    fn line_bg(&self, kind: LineKind) -> Option<Hsla> {
        match kind {
            LineKind::Added => Some(self.added_bg),
            LineKind::Removed => Some(self.removed_bg),
            LineKind::Context => None,
        }
    }

    /// The line-number gutter of a changed line is tinted a step stronger.
    fn gutter_bg(&self, kind: LineKind) -> Option<Hsla> {
        match kind {
            LineKind::Added => Some(self.gutter_added),
            LineKind::Removed => Some(self.gutter_removed),
            LineKind::Context => None,
        }
    }
}

impl DiffView {
    /// Horizontal offset and width of the visible part of a unified,
    /// unwrapped diff (rows there can be wider than the viewport).
    fn sticky_frame(&self) -> Option<(Pixels, Pixels)> {
        if self.prefs.wrap || self.layout() != Layout::Unified {
            return None;
        }
        let state = self.scroll.0.borrow();
        let w = state.base_handle.bounds().size.width;
        (w > px(0.)).then(|| (-state.base_handle.offset().x, w))
    }

    fn num_w(&self) -> Pixels {
        let digits = self.content.as_ref().map_or(3, |c| c.digits).max(3);
        px(digits as f32 * CHAR_W + 10.)
    }

    fn text_element(&self, text: &str, intra: &[Range<usize>], word_bg: Hsla) -> StyledText {
        let (s, ranges) = rows::display_text(text, intra, rows::MAX_DISPLAY_CHARS);
        let hl = ranges.into_iter().map(|r| {
            (
                r,
                HighlightStyle {
                    background_color: Some(word_bg),
                    ..Default::default()
                },
            )
        });
        StyledText::new(s).with_highlights(hl)
    }

    /// Number + glyph + text cell for one line (`None` = empty side).
    fn line_cell(
        &self,
        file: usize,
        hunk: usize,
        line: Option<usize>,
        side: Side,
        selected: bool,
        col: &Colors,
    ) -> gpui_kit::Div {
        let unified = side == Side::Both;
        let wrap = self.prefs.wrap;
        let num_w = self.num_w();
        let c = self.content.as_ref().expect("content");
        let Some(l) = line.and_then(|i| c.files[file].hunks[hunk].lines.get(i)) else {
            return h_flex().flex_1().min_w_0().h_full().bg(col.empty_bg);
        };
        let (glyph, glyph_color, word_bg) = match l.kind {
            LineKind::Added => ("+", col.added, col.added_word),
            LineKind::Removed => ("-", col.removed, col.removed_word),
            LineKind::Context => (" ", col.muted, col.muted_bg),
        };
        let num = |n: Option<u32>| {
            div()
                .flex_none()
                .w(num_w)
                .pr_2()
                .text_right()
                .text_color(col.muted.opacity(0.8))
                .child(n.map(|n| n.to_string()).unwrap_or_default())
        };
        let staging_mark =
            selected && (self.staging_active().is_none() || l.kind != LineKind::Context);
        let gutter_bg = col.gutter_bg(l.kind);
        let gutter = h_flex()
            .flex_none()
            .h(ROW_H)
            .when_some(gutter_bg, |d, bg| d.bg(bg))
            .border_r_1()
            .border_color(col.gutter_line)
            .child(
                div()
                    .flex_none()
                    .w(px(3.))
                    .h_full()
                    .when(staging_mark, |d| d.bg(col.marker)),
            );
        let gutter = if unified {
            gutter.child(num(l.old_no)).child(num(l.new_no))
        } else {
            // The left column shows old numbers, the right one new numbers.
            gutter.child(num(if side == Side::New {
                l.new_no
            } else {
                l.old_no
            }))
        };
        let cell = h_flex()
            .items_start()
            .when(!unified, |d| d.flex_1().min_w_0().overflow_hidden())
            .when(unified, |d| d.flex_1())
            .when_some(col.line_bg(l.kind), |d, bg| d.bg(bg))
            .when(selected, |d| d.bg(col.selection))
            .child(gutter);
        let only = match side {
            Side::Both => None,
            Side::Old => Some(LineSide::Old),
            Side::New => Some(LineSide::New),
        };
        let note = self.annotations.for_line(&c.files[file], l, only).cloned();
        cell.child(
            div()
                .flex_none()
                .w(px(16.))
                .pl_1()
                .text_color(glyph_color)
                .font_weight(FontWeight::BOLD)
                .child(glyph),
        )
        .child(
            div()
                .pr_4()
                .when(wrap, |d| d.flex_1().min_w_0().whitespace_normal())
                .when(!wrap, |d| d.whitespace_nowrap())
                .child(self.text_element(&l.text, &l.intra, word_bg)),
        )
        .when_some(note, |d, note| {
            d.child(
                div()
                    .flex_none()
                    .mr_2()
                    .px_1()
                    .rounded_sm()
                    .border_1()
                    .border_color(col.marker)
                    .text_color(col.marker)
                    .whitespace_nowrap()
                    .child(note),
            )
        })
    }

    fn render_row(&self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let col = Colors::new(cx);
        let Some(c) = &self.content else {
            return div().into_any_element();
        };
        let Some(row) = c.rows.get(ix).copied() else {
            return div().into_any_element();
        };
        let selected = self.selection.as_ref().is_some_and(|s| s.contains(ix));
        let base = h_flex()
            .id(("diff-row", ix))
            .w_full()
            .when(self.prefs.wrap, |d| d.min_h(ROW_H).items_start())
            .when(!self.prefs.wrap, |d| d.h(ROW_H));
        match row {
            Row::File { file } => {
                let f = &c.files[file];
                let (a, r) = f.stats();
                let color = change_color(f, cx);
                base.px(theme::PAD_X)
                    .gap_2()
                    .bg(theme::surface_raised(cx))
                    .border_t_1()
                    .border_color(theme::hairline(cx))
                    .font_family(cx.theme().font_family.clone())
                    .text_xs()
                    .child(
                        div()
                            .flex_none()
                            .w(px(14.))
                            .font_weight(FontWeight::BOLD)
                            .text_color(color)
                            .child(rows::change_letter(f.change)),
                    )
                    .child(
                        div()
                            .whitespace_nowrap()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(rows::display_path(f)),
                    )
                    .child(stats_element(a, r, &col))
                    .into_any_element()
            }
            Row::Notice { file } => {
                let f = &c.files[file];
                base.pl(self.num_w() * 2.0 + px(20.))
                    .gap_2()
                    .text_color(col.muted)
                    .font_family(cx.theme().font_family.clone())
                    .text_xs()
                    .child(rows::notice_text(f))
                    .when(f.too_large, |d| {
                        d.child(
                            Button::new(("show-anyway", ix))
                                .xsmall()
                                .ghost()
                                .h(px(18.))
                                .label("Show anyway")
                                .on_click(cx.listener(|this, _, _, cx| this.show_anyway(cx))),
                        )
                    })
                    .into_any_element()
            }
            Row::Hunk { file, hunk } => {
                let h = &c.files[file].hunks[hunk];
                let current = self.hunk_cursor == Some(ix);
                let inner = h_flex()
                    .h_full()
                    .gap_2()
                    .pl(px(3.) + px(8.))
                    .pr_1()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(col.muted)
                            .child(rows::hunk_header_text(h)),
                    )
                    .when_some(self.staging_active(), |d, mode| {
                        d.child(self.hunk_buttons(ix, hunk, mode, cx))
                    });
                let base = base
                    .relative()
                    .bg(col.hunk_bg)
                    .border_t_1()
                    .border_color(col.hunk_line)
                    .child(
                        div()
                            .absolute()
                            .left_0()
                            .top_0()
                            .bottom_0()
                            .w(px(3.))
                            .when(current, |d| d.bg(col.marker)),
                    );
                match self.sticky_frame() {
                    // Keep the header text and buttons in view while the
                    // unified diff is scrolled sideways.
                    Some((x, w)) => base
                        .child(inner.absolute().top_0().left(x).w(w))
                        .into_any_element(),
                    None => base.child(inner.w_full()).into_any_element(),
                }
            }
            Row::Line { file, hunk, line } => base
                .child(self.line_cell(file, hunk, Some(line), Side::Both, selected, &col))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, ev, window, cx| {
                        this.on_row_down(ix, Side::Both, ev, window, cx)
                    }),
                )
                .on_mouse_move(cx.listener(move |this, ev, _, cx| this.on_row_move(ix, ev, cx)))
                .into_any_element(),
            Row::Split {
                file,
                hunk,
                left,
                right,
            } => {
                let side = self.selection.as_ref().map(|s| s.side);
                let left_sel = selected && side != Some(Side::New);
                let right_sel = selected && side != Some(Side::Old);
                base.child(
                    self.line_cell(file, hunk, left, Side::Old, left_sel, &col)
                        .id(("diff-left", ix))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, ev, window, cx| {
                                this.on_row_down(ix, Side::Old, ev, window, cx)
                            }),
                        ),
                )
                .child(div().flex_none().w(px(1.)).h_full().bg(cx.theme().border))
                .child(
                    self.line_cell(file, hunk, right, Side::New, right_sel, &col)
                        .id(("diff-right", ix))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, ev, window, cx| {
                                this.on_row_down(ix, Side::New, ev, window, cx)
                            }),
                        ),
                )
                .on_mouse_move(cx.listener(move |this, ev, _, cx| this.on_row_move(ix, ev, cx)))
                .into_any_element()
            }
            Row::NoNewline { left, right, .. } => {
                let marker = |show: bool| {
                    div()
                        .flex_1()
                        .min_w_0()
                        .pl(self.num_w() + px(20.))
                        .text_color(col.muted)
                        .italic()
                        .whitespace_nowrap()
                        .when(show, |d| d.child("\\ No newline at end of file"))
                };
                match self.layout() {
                    Layout::Unified => base
                        .child(
                            div()
                                .pl(self.num_w() * 2.0 + px(20.))
                                .text_color(col.muted)
                                .italic()
                                .whitespace_nowrap()
                                .child("\\ No newline at end of file"),
                        )
                        .into_any_element(),
                    Layout::Split => base
                        .child(marker(left))
                        .child(div().flex_none().w(px(1.)).h_full().bg(cx.theme().border))
                        .child(marker(right))
                        .into_any_element(),
                }
            }
        }
    }

    fn hunk_buttons(
        &self,
        ix: usize,
        hunk: usize,
        mode: StagingMode,
        cx: &mut Context<Self>,
    ) -> gpui_kit::Div {
        let btn = |id: &'static str,
                   icon: IconName,
                   label: &'static str,
                   action: LineAction,
                   cx: &mut Context<Self>| {
            Button::new((id, ix))
                .xsmall()
                .ghost()
                .icon(icon)
                .label(label)
                .h(px(18.))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.emit_action(LineSelection::whole_hunk(hunk), action, cx)
                }))
        };
        let row = h_flex()
            .gap_1()
            .flex_none()
            .font_family(cx.theme().font_family.clone());
        match mode {
            StagingMode::Unstaged => row
                .child(btn(
                    "discard-hunk",
                    IconName::Undo2,
                    "Discard hunk",
                    LineAction::Discard,
                    cx,
                ))
                .child(btn(
                    "stage-hunk",
                    IconName::Plus,
                    "Stage hunk",
                    LineAction::Stage,
                    cx,
                )),
            StagingMode::Staged => row.child(btn(
                "unstage-hunk",
                IconName::Minus,
                "Unstage hunk",
                LineAction::Unstage,
                cx,
            )),
        }
    }

    fn render_header(&self, cx: &mut Context<Self>) -> AnyElement {
        let col = Colors::new(cx);
        let muted = col.muted;
        // ---- title row: status chip, path (dir muted, name semibold), counts
        let mut title_row = h_flex()
            .h(theme::HEADER_H)
            .flex_none()
            .px(theme::PAD_X)
            .gap_2()
            .text_sm()
            .min_w_0();
        let stats = match &self.content {
            Some(c) if c.files.len() == 1 => {
                let f = &c.files[0];
                let color = change_color(f, cx);
                title_row = title_row
                    .child(status_chip(
                        rows::change_letter(f.change),
                        rows::change_label(f.change),
                        color,
                    ))
                    .child(path_label(f, muted));
                Some(f.stats())
            }
            Some(c) => {
                let (a, r) = c.files.iter().fold((0, 0), |(a, r), f| {
                    let (x, y) = f.stats();
                    (a + x, r + y)
                });
                let n = c.files.len();
                title_row = title_row
                    .child(
                        Icon::new(IconName::Files)
                            .size(px(14.))
                            .text_color(muted)
                            .flex_none(),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(format!("{n} file{} changed", plural(n))),
                    );
                Some((a, r))
            }
            None => {
                title_row = title_row.child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_color(muted)
                        .child(source_title(self.source.as_ref())),
                );
                None
            }
        };
        let has_hunks = self
            .content
            .as_ref()
            .is_some_and(|c| !c.hunk_rows.is_empty());
        title_row = title_row
            .when_some(stats, |d, (a, r)| d.child(stats_element(a, r, &col)))
            .children(self.render_edit_buttons(cx))
            .child(
                h_flex()
                    .flex_none()
                    .gap_0p5()
                    .child(
                        Button::new("prev-hunk")
                            .xsmall()
                            .ghost()
                            .icon(IconName::ChevronUp)
                            .tooltip(crate::ui::keys("Previous hunk   [  or  ⌥↑"))
                            .disabled(!has_hunks)
                            .on_click(cx.listener(|this, _, _, cx| this.goto_hunk(false, cx))),
                    )
                    .child(
                        Button::new("next-hunk")
                            .xsmall()
                            .ghost()
                            .icon(IconName::ChevronDown)
                            .tooltip(crate::ui::keys("Next hunk   ]  or  ⌥↓"))
                            .disabled(!has_hunks)
                            .on_click(cx.listener(|this, _, _, cx| this.goto_hunk(true, cx))),
                    ),
            )
            .children(self.render_host_controls(cx));

        // ---- toolbar row: layout, whitespace, wrap, context
        let prefs = self.prefs;
        let layout = ButtonGroup::new("diff-layout")
            .xsmall()
            .outline()
            .child(
                Button::new("unified")
                    .icon(IconName::Rows2)
                    .tooltip("Unified")
                    .selected(prefs.layout == Layout::Unified),
            )
            .child(
                Button::new("split")
                    .icon(IconName::Columns2)
                    .tooltip(if self.narrow {
                        "Split (shown as Unified until the view is wider)"
                    } else {
                        "Split"
                    })
                    .selected(prefs.layout == Layout::Split),
            )
            .on_click(cx.listener(|this, ixs: &Vec<usize>, _, cx| {
                let layout = if ixs.first() == Some(&1) {
                    Layout::Split
                } else {
                    Layout::Unified
                };
                this.update_prefs(cx, |p| p.layout = layout)
            }));
        let mode = ButtonGroup::new("diff-mode")
            .xsmall()
            .outline()
            .child(
                Button::new("mode-lines")
                    .label("Lines")
                    .tooltip("Line diff")
                    .selected(!prefs.syntax),
            )
            .child(
                Button::new("mode-syntax")
                    .label("Syntax")
                    .tooltip("Syntax-aware diff (difftastic)")
                    .selected(prefs.syntax),
            )
            .on_click(cx.listener(|this, ixs: &Vec<usize>, _, cx| {
                let syntax = ixs.first() == Some(&1);
                this.update_prefs(cx, |p| p.syntax = syntax)
            }));
        let missing = (prefs.syntax && self.syntax_missing).then(|| {
            div()
                .id("difft-missing")
                .flex_none()
                .text_xs()
                .text_color(cx.theme().warning)
                .child("difftastic not installed")
                .tooltip(|window, cx| {
                    gpui_kit::component::tooltip::Tooltip::new(
                        "Install it with: brew install difftastic",
                    )
                    .build(window, cx)
                })
        });
        let context = ButtonGroup::new("diff-context")
            .xsmall()
            .outline()
            .children(ContextLines::ALL.into_iter().map(|cl| {
                Button::new(("context", cl as usize))
                    .label(cl.label())
                    .selected(prefs.context == cl)
            }))
            .on_click(cx.listener(|this, ixs: &Vec<usize>, _, cx| {
                if let Some(&cl) = ixs.first().and_then(|i| ContextLines::ALL.get(*i)) {
                    this.update_prefs(cx, |p| p.context = cl)
                }
            }));
        // Narrow: the toggles drop their words (tooltips keep them).
        let words = |l: &'static str| (!self.narrow).then_some(l);
        let toolbar = h_flex()
            .h(px(32.))
            .flex_none()
            .overflow_hidden()
            .px(theme::PAD_X)
            .gap_1()
            .child(layout)
            .child(separator(cx))
            .child(mode)
            .children(missing)
            .child(separator(cx))
            .child(
                toggle_button(
                    "ignore-ws",
                    IconName::Space,
                    words("Ignore whitespace"),
                    prefs.ignore_whitespace,
                )
                .tooltip("Ignore whitespace changes (turns off line staging)")
                .on_click(cx.listener(|this, _, _, cx| {
                    this.update_prefs(cx, |p| p.ignore_whitespace = !p.ignore_whitespace)
                })),
            )
            .child(
                toggle_button("wrap", IconName::TextWrap, words("Wrap"), prefs.wrap)
                    .tooltip("Wrap long lines")
                    .on_click(
                        cx.listener(|this, _, _, cx| this.update_prefs(cx, |p| p.wrap = !p.wrap)),
                    ),
            )
            .child(div().flex_1())
            .when(!self.narrow, |d| {
                d.child(
                    div()
                        .flex_none()
                        .text_xs()
                        .text_color(muted)
                        .mr_1()
                        .child("Context"),
                )
            })
            .child(context);

        v_flex()
            .flex_none()
            .bg(theme::surface_side(cx))
            .border_b_1()
            .border_color(theme::hairline(cx))
            .child(title_row)
            .child(toolbar)
            .into_any_element()
    }

    /// Expand (into the centre pane, or back) and Pop out (own window).
    fn render_host_controls(&self, cx: &App) -> Option<AnyElement> {
        let repo = self.repo.clone().filter(|_| self.host_controls)?;
        let expanded = repo.read(cx).diff_expanded();
        let (r1, r2) = (repo.clone(), repo);
        Some(
            h_flex()
                .flex_none()
                .gap_0p5()
                .child(separator(cx))
                .child(
                    Button::new("diff-expand")
                        .xsmall()
                        .ghost()
                        .icon(if expanded {
                            IconName::Minimize2
                        } else {
                            IconName::Maximize2
                        })
                        .tooltip(if expanded {
                            crate::ui::keys("Back to the details panel   ⇧⌘↩  or  Esc")
                        } else {
                            crate::ui::keys("Expand into the center   ⇧⌘↩")
                        })
                        .on_click(move |_, window, cx| {
                            r1.update(cx, |rv, cx| rv.toggle_diff_expanded(window, cx));
                        }),
                )
                .child(
                    Button::new("diff-pop-out")
                        .xsmall()
                        .ghost()
                        .icon(IconName::PictureInPicture2)
                        .tooltip(crate::ui::keys("Open in a new window   ⌥⌘↩"))
                        .on_click(move |_, _, cx| {
                            r2.update(cx, |rv, cx| rv.pop_out_diff(cx));
                        }),
                )
                .into_any_element(),
        )
    }

    /// The muted strip under the diff for line staging: how to select
    /// lines, or what to do with the selected ones.
    fn render_staging_bar(&self, col: &Colors, cx: &mut Context<Self>) -> Option<AnyElement> {
        let mode = self.staging?;
        let single = self.content.as_ref().is_some_and(|c| c.files.len() == 1);
        if !single || self.render_single_notice_applies() {
            return None;
        }
        let (side, line) = (theme::surface_side(cx), theme::hairline(cx));
        let new_bar = || {
            h_flex()
                .h(px(32.))
                .flex_none()
                .px(theme::PAD_X)
                .gap_2()
                .text_xs()
                .text_color(col.muted)
                .bg(side)
                .border_t_1()
                .border_color(line)
        };
        let bar = new_bar();
        let hint = |text: &'static str| {
            new_bar()
                .child(
                    Icon::new(IconName::Info)
                        .size(px(13.))
                        .text_color(col.muted)
                        .flex_none(),
                )
                .child(div().flex_1().min_w_0().truncate().child(text))
                .into_any_element()
        };
        if self.syntax_shown() {
            return Some(hint(
                "Line staging is off in Syntax mode. Switch to Lines to stage lines.",
            ));
        }
        if self.prefs.ignore_whitespace {
            return Some(hint("Line staging is off while whitespace is ignored."));
        }
        let sel = self.selected_lines();
        let n = sel.lines.len();
        if n == 0 {
            return Some(hint(
                "Click, shift-click or drag lines to select them for staging.",
            ));
        }
        let btn = |id: &'static str,
                   icon: IconName,
                   label: String,
                   action: LineAction,
                   sel: LineSelection,
                   cx: &mut Context<Self>| {
            Button::new(id).xsmall().icon(icon).label(label).on_click(
                cx.listener(move |this, _, _, cx| this.emit_action(sel.clone(), action, cx)),
            )
        };
        let bar = bar
            .child(
                div()
                    .w(px(3.))
                    .h(px(14.))
                    .flex_none()
                    .rounded_sm()
                    .bg(col.marker),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(cx.theme().foreground)
                    .child(format!("{n} line{} selected", plural(n))),
            )
            .child(div().flex_none().child("Esc clears"));
        let bar = match mode {
            StagingMode::Unstaged => bar
                .child(
                    btn(
                        "discard-lines",
                        IconName::Undo2,
                        "Discard".into(),
                        LineAction::Discard,
                        sel.clone(),
                        cx,
                    )
                    .ghost(),
                )
                .child(
                    btn(
                        "stage-lines",
                        IconName::Plus,
                        format!("Stage {n} line{}", plural(n)),
                        LineAction::Stage,
                        sel,
                        cx,
                    )
                    .primary(),
                ),
            StagingMode::Staged => bar.child(
                btn(
                    "unstage-lines",
                    IconName::Minus,
                    format!("Unstage {n} line{}", plural(n)),
                    LineAction::Unstage,
                    sel,
                    cx,
                )
                .primary(),
            ),
        };
        Some(bar.into_any_element())
    }

    /// The muted strip under a commentable diff: how to start a comment,
    /// or the Comment button for the selected lines.
    fn render_comment_bar(&self, col: &Colors, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.comments || self.staging.is_some() || self.content.is_none() {
            return None;
        }
        let bar = h_flex()
            .h(px(32.))
            .flex_none()
            .px(theme::PAD_X)
            .gap_2()
            .text_xs()
            .text_color(col.muted)
            .bg(theme::surface_side(cx))
            .border_t_1()
            .border_color(theme::hairline(cx));
        let Some(t) = self.comment_target() else {
            return Some(
                bar.child(
                    Icon::new(IconName::MessageSquare)
                        .size(px(13.))
                        .text_color(col.muted)
                        .flex_none(),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .child("Select lines, then comment: the agent working here gets it."),
                )
                .into_any_element(),
            );
        };
        let n = t.line_count();
        Some(
            bar.child(
                div()
                    .w(px(3.))
                    .h(px(14.))
                    .flex_none()
                    .rounded_sm()
                    .bg(col.marker),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(cx.theme().foreground)
                    .child(format!("{n} line{} · {}", plural(n), t.location())),
            )
            .child(div().flex_none().child("Esc clears"))
            .child(
                Button::new("comment-lines")
                    .xsmall()
                    .primary()
                    .icon(IconName::MessageSquare)
                    .label("Comment…")
                    .tooltip("Comment on these lines for the agent (Enter)")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.start_comment(cx);
                    })),
            )
            .into_any_element(),
        )
    }

    /// True when the single file is shown as a notice (binary, too large…)
    /// rather than as lines.
    fn render_single_notice_applies(&self) -> bool {
        self.content
            .as_ref()
            .is_some_and(|c| c.files.len() == 1 && rows::shows_notice(&c.files[0]))
    }

    /// Body for a single file shown without hunks (binary, image, too
    /// large, submodule, rename/mode only). None = use the row list.
    fn render_single_notice(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let c = self.content.as_ref()?;
        if c.files.len() != 1 || !rows::shows_notice(&c.files[0]) {
            return None;
        }
        let f = &c.files[0];
        let col = Colors::new(cx);
        if f.too_large {
            return Some(
                ui::empty_state(
                    IconName::FileText,
                    "Large file",
                    Some(
                        format!(
                            "This file is larger than {} and isn't shown, to keep fuji responsive.",
                            rows::human_size(load::DEFAULT_MAX_BYTES)
                        )
                        .into(),
                    ),
                    cx,
                )
                .child(
                    Button::new("show-anyway")
                        .small()
                        .outline()
                        .label("Show anyway")
                        .on_click(cx.listener(|this, _, _, cx| this.show_anyway(cx))),
                )
                .into_any_element(),
            );
        }
        let info = c.binary.first().cloned().flatten();
        if let Some(info) = info
            .as_ref()
            .filter(|i| i.old.image.is_some() || i.new.image.is_some())
        {
            return Some(self.render_images(info, &col, cx));
        }
        let icon = if f.binary {
            IconName::File
        } else if f.is_submodule {
            IconName::FolderGit2
        } else {
            IconName::FileText
        };
        let title = if f.binary {
            "Binary file"
        } else if f.is_submodule {
            "Submodule"
        } else {
            "No content changes"
        };
        let mut state = ui::empty_state(icon, title, Some(rows::notice_text(f).into()), cx);
        if let Some(info) = info {
            let size = |s: Option<u64>| s.map_or("—".to_string(), rows::human_size);
            state = state.child(
                h_flex()
                    .gap_3()
                    .text_xs()
                    .font_family(cx.theme().mono_font_family.clone())
                    .child(
                        div()
                            .text_color(col.removed)
                            .child(format!("− old {}", size(info.old.size))),
                    )
                    .child(div().text_color(col.muted).child("→"))
                    .child(
                        div()
                            .text_color(col.added)
                            .child(format!("+ new {}", size(info.new.size))),
                    ),
            );
        }
        Some(state.into_any_element())
    }

    fn render_images(&self, info: &BinInfo, col: &Colors, cx: &mut Context<Self>) -> AnyElement {
        let mode = self.image_mode;
        let size = |s: Option<u64>| s.map_or("none".to_string(), rows::human_size);
        let pane = |label: String, color: Hsla, image: Option<Arc<Image>>| {
            v_flex()
                .flex_1()
                .min_w_0()
                .h_full()
                .gap_1()
                .child(div().text_xs().text_color(color).child(label))
                .child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .rounded_md()
                        .border_1()
                        .border_color(color.opacity(0.5))
                        .bg(col.empty_bg)
                        .p_2()
                        .when_some(image, |d, im| {
                            d.child(img(im).size_full().object_fit(ObjectFit::Contain))
                        }),
                )
        };
        let modes = h_flex()
            .gap_2()
            .child(
                ButtonGroup::new("img-mode")
                    .xsmall()
                    .outline()
                    .disabled(info.old.image.is_none() || info.new.image.is_none())
                    .child(
                        Button::new("img-side")
                            .icon(IconName::Columns2)
                            .label("Side by side")
                            .selected(mode == ImageMode::SideBySide),
                    )
                    .child(
                        Button::new("img-onion")
                            .icon(IconName::Layers)
                            .label("Onion skin")
                            .selected(matches!(mode, ImageMode::Onion(_))),
                    )
                    .on_click(cx.listener(|this, ixs: &Vec<usize>, _, cx| {
                        this.image_mode = if ixs.first() == Some(&1) {
                            ImageMode::Onion(50)
                        } else {
                            ImageMode::SideBySide
                        };
                        cx.notify()
                    })),
            )
            .when(matches!(mode, ImageMode::Onion(_)), |d| {
                d.child(div().text_xs().text_color(col.muted).child("New on top"))
                    .child(
                        ButtonGroup::new("onion-opacity")
                            .xsmall()
                            .outline()
                            .children([0u8, 25, 50, 75, 100].map(|p| {
                                Button::new(("onion", p as usize))
                                    .label(format!("{p}%"))
                                    .selected(mode == ImageMode::Onion(p))
                            }))
                            .on_click(cx.listener(|this, ixs: &Vec<usize>, _, cx| {
                                if let Some(&i) = ixs.first() {
                                    this.image_mode =
                                        ImageMode::Onion([0u8, 25, 50, 75, 100][i.min(4)]);
                                    cx.notify()
                                }
                            })),
                    )
            });
        let body = match mode {
            ImageMode::SideBySide => h_flex()
                .flex_1()
                .min_h_0()
                .gap_3()
                .child(pane(
                    format!("- Old ({})", size(info.old.size)),
                    col.removed,
                    info.old.image.clone(),
                ))
                .child(pane(
                    format!("+ New ({})", size(info.new.size)),
                    col.added,
                    info.new.image.clone(),
                ))
                .into_any_element(),
            ImageMode::Onion(p) => div()
                .flex_1()
                .min_h_0()
                .relative()
                .rounded_md()
                .bg(col.empty_bg)
                .when_some(info.old.image.clone(), |d, im| {
                    d.child(
                        img(im)
                            .absolute()
                            .inset_0()
                            .size_full()
                            .object_fit(ObjectFit::Contain),
                    )
                })
                .when_some(info.new.image.clone(), |d, im| {
                    d.child(
                        img(im)
                            .absolute()
                            .inset_0()
                            .size_full()
                            .object_fit(ObjectFit::Contain)
                            .opacity(p as f32 / 100.0),
                    )
                })
                .into_any_element(),
        };
        v_flex()
            .size_full()
            .p_3()
            .gap_2()
            .child(modes)
            .child(body)
            .into_any_element()
    }

    fn render_body(&self, cx: &mut Context<Self>) -> AnyElement {
        if self.source.is_none() {
            return ui::empty_state(
                IconName::FileDiff,
                "No file selected",
                Some("Select a file to see its changes.".into()),
                cx,
            )
            .into_any_element();
        }
        let Some(c) = &self.content else {
            return match &self.state {
                LoadState::Error(e) => ui::empty_state(
                    IconName::TriangleAlert,
                    "Couldn't load the diff",
                    Some(e.clone()),
                    cx,
                )
                .into_any_element(),
                _ => div()
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child("Loading…")
                    .into_any_element(),
            };
        };
        if c.files.is_empty() {
            return ui::empty_state(
                IconName::Check,
                "No changes",
                Some(if self.prefs.ignore_whitespace {
                    "Only whitespace differs, and whitespace is ignored.".into()
                } else {
                    "There is nothing to compare.".into()
                }),
                cx,
            )
            .into_any_element();
        }
        if let Some(el) = self.render_single_notice(cx) {
            return el;
        }
        let count = c.rows.len();
        let mono = cx.theme().mono_font_family.clone();
        let list_el = if self.prefs.wrap {
            list(
                self.list_state.clone(),
                cx.processor(|this, ix: usize, _, cx| this.render_row(ix, cx)),
            )
            .size_full()
            .into_any_element()
        } else {
            let horizontal = match self.layout() {
                Layout::Unified => ListHorizontalSizingBehavior::Unconstrained,
                Layout::Split => ListHorizontalSizingBehavior::FitList,
            };
            uniform_list(
                "diff-rows",
                count,
                cx.processor(|this, range: Range<usize>, _, cx| {
                    range.map(|ix| this.render_row(ix, cx)).collect::<Vec<_>>()
                }),
            )
            .with_horizontal_sizing_behavior(horizontal)
            .with_width_from_item(Some(c.longest))
            .track_scroll(&self.scroll)
            .size_full()
            .into_any_element()
        };
        let scrollbar = if self.prefs.wrap {
            Scrollbar::vertical(&self.list_state).into_any_element()
        } else if self.layout() == Layout::Unified {
            Scrollbar::new(&self.scroll).into_any_element()
        } else {
            Scrollbar::vertical(&self.scroll).into_any_element()
        };
        div()
            .relative()
            .flex_1()
            .min_h_0()
            .w_full()
            .font_family(mono)
            .text_size(FONT_SIZE)
            .line_height(ROW_H)
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, _| this.dragging = false),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _, _, _| this.dragging = false),
            )
            .child(list_el)
            .child(div().absolute().inset_0().child(scrollbar))
            .into_any_element()
    }
}

impl Render for DiffView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (w, _) = self.size.get();
        let narrow = w > 0. && w < SPLIT_MIN_W;
        if narrow != self.narrow {
            let was = self.layout();
            self.narrow = narrow;
            if was != self.layout() {
                self.relayout(was);
            }
        }
        let header = self.source.is_some().then(|| self.render_header(cx));
        let body = self.render_body(cx);
        let col = Colors::new(cx);
        let footer = self
            .render_staging_bar(&col, cx)
            .or_else(|| self.render_comment_bar(&col, cx));
        v_flex()
            .id("diff-view")
            .key_context("DiffView")
            .track_focus(&self.focus_handle)
            .size_full()
            .min_h_0()
            .relative()
            .bg(cx.theme().background)
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                this.on_key(ev, window, cx)
            }))
            .on_action(cx.listener(|this, _: &input::Copy, _, cx| this.copy(cx)))
            .on_action(cx.listener(|this, _: &input::SelectAll, _, cx| this.select_all(cx)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| window.focus(&this.focus_handle, cx)),
            )
            .child(crate::ui::measure(&self.size, cx.entity().downgrade()))
            .children(header)
            .child(body)
            .children(footer)
    }
}

/// Narrower than this, Split diffs show as Unified (two columns of code
/// under ~280px each are unreadable).
const SPLIT_MIN_W: f32 = 560.;

fn plural(n: usize) -> &'static str {
    if n == 1 { "" } else { "s" }
}

fn separator(cx: &App) -> impl IntoElement {
    div()
        .flex_none()
        .w(px(1.))
        .h(px(16.))
        .mx_1()
        .bg(theme::hairline(cx))
}

/// A two-state toolbar button. Off: a plain ghost button. On: filled and
/// outlined (a shape change, not only a colour one).
fn toggle_button(
    id: &'static str,
    icon: IconName,
    label: Option<&'static str>,
    on: bool,
) -> Button {
    let b = Button::new(id).xsmall().icon(icon).selected(on);
    let b = match label {
        Some(l) => b.label(l),
        None => b,
    };
    if on { b.outline() } else { b.ghost() }
}

/// Letter + word chip for a change kind ("M Modified"), tinted with its
/// colour; the letter keeps it readable without colour.
pub(crate) fn status_chip(
    letter: &'static str,
    word: impl Into<SharedString>,
    color: Hsla,
) -> impl IntoElement {
    h_flex()
        .flex_none()
        .h(px(18.))
        .px_1p5()
        .gap_1()
        .rounded(theme::CHIP_RADIUS)
        .bg(color.opacity(0.14))
        .text_xs()
        .text_color(color)
        .child(div().font_weight(FontWeight::BOLD).child(letter))
        .child(div().font_weight(FontWeight::MEDIUM).child(word.into()))
}

/// `dir/` muted + file name semibold, truncated from the end. Renames show
/// the old path muted after an arrow.
fn path_label(f: &FileDiff, muted: Hsla) -> impl IntoElement {
    let (dir, name) = split_path(f.path());
    let old = matches!(
        f.change,
        git_core::diff::ChangeKind::Renamed { .. } | git_core::diff::ChangeKind::Copied { .. }
    )
    .then(|| f.old_path.clone())
    .filter(|o| o != f.path());
    h_flex()
        .flex_1()
        .min_w_0()
        .overflow_hidden()
        .whitespace_nowrap()
        .when_some(dir, |d, dir| {
            d.child(div().min_w_0().truncate().text_color(muted).child(dir))
        })
        .child(
            div()
                .flex_none()
                .font_weight(FontWeight::SEMIBOLD)
                .child(name),
        )
        .when_some(old, |d, old| {
            d.child(
                div()
                    .min_w_0()
                    .truncate()
                    .pl_2()
                    .text_xs()
                    .text_color(muted)
                    .child(format!("← {old}")),
            )
        })
}

/// Splits `a/b/c.rs` into `(Some("a/b/"), "c.rs")`.
fn split_path(path: &str) -> (Option<String>, String) {
    match path.rsplit_once('/') {
        Some((dir, name)) => (Some(format!("{dir}/")), name.to_string()),
        None => (None, path.to_string()),
    }
}

fn stats_element(added: usize, removed: usize, col: &Colors) -> impl IntoElement {
    h_flex()
        .flex_none()
        .gap_2()
        .text_xs()
        .font_weight(FontWeight::NORMAL)
        .child(div().text_color(col.added).child(format!("+{added}")))
        .child(div().text_color(col.removed).child(format!("−{removed}")))
}

fn change_color(f: &FileDiff, cx: &App) -> Hsla {
    use git_core::diff::ChangeKind as K;
    match f.change {
        K::Added => theme::added(cx),
        K::Deleted => theme::removed(cx),
        K::Modified | K::TypeChanged => theme::modified(cx),
        K::Renamed { .. } | K::Copied { .. } => theme::renamed(cx),
    }
}

fn source_title(source: Option<&DiffSource>) -> String {
    match source {
        None => String::new(),
        Some(DiffSource::WorkingCopy { path, .. }) => path.clone(),
        Some(DiffSource::Commit { oid, path }) => {
            path.clone().unwrap_or_else(|| oid.short().to_string())
        }
        Some(DiffSource::Stash { index, path }) => {
            path.clone().unwrap_or_else(|| format!("stash@{{{index}}}"))
        }
        Some(DiffSource::Range { from, to, path }) => path.clone().unwrap_or_else(|| match from {
            Some(f) => format!("{}..{}", f.short(), to.short()),
            None => format!("root..{}", to.short()),
        }),
        Some(DiffSource::Paths(sides)) => {
            if sides.is_dir_diff() {
                format!("{} → {}", sides.left.display(), sides.right.display())
            } else {
                sides.display_name()
            }
        }
        Some(DiffSource::Live { workdir, path }) => path.clone().unwrap_or_else(|| {
            let name = workdir.file_name().map(|n| n.to_string_lossy().to_string());
            format!("{} · since HEAD", name.unwrap_or_default())
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sniffs_image_formats() {
        assert_eq!(
            sniff_format(b"\x89PNG\r\n\x1a\n...."),
            Some(ImageFormat::Png)
        );
        assert_eq!(sniff_format(b"GIF89a..."), Some(ImageFormat::Gif));
        assert_eq!(
            sniff_format(b"RIFF\0\0\0\0WEBPVP8 "),
            Some(ImageFormat::Webp)
        );
        assert_eq!(
            sniff_format(b"<?xml?><svg xmlns=''></svg>"),
            Some(ImageFormat::Svg)
        );
        assert_eq!(sniff_format(b"\0garbage"), None);
    }

    #[test]
    fn prefs_round_trip_through_state() {
        assert_eq!(prefs_from_state(&Default::default()), DiffPrefs::default());
        for layout in [Layout::Unified, Layout::Split] {
            for context in [
                ContextLines::Three,
                ContextLines::Ten,
                ContextLines::WholeFile,
            ] {
                let p = DiffPrefs {
                    layout,
                    wrap: true,
                    ignore_whitespace: true,
                    context,
                    syntax: layout == Layout::Split,
                };
                assert_eq!(prefs_from_state(&prefs_to_state(p)), p);
            }
        }
    }

    #[test]
    fn bin_side_equality_compares_bytes() {
        let a = BinSide {
            size: Some(3),
            image: Some(Arc::new(Image::from_bytes(ImageFormat::Png, vec![1, 2, 3]))),
        };
        let b = BinSide {
            size: Some(3),
            image: Some(Arc::new(Image::from_bytes(ImageFormat::Png, vec![1, 2, 3]))),
        };
        assert!(a == b);
        let c = BinSide {
            size: Some(3),
            image: None,
        };
        assert!(a != c);
    }
}
