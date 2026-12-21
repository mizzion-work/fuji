//! `FilesPane`: file tree on the left, editor tabs on the right.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::component::button::{Button, ButtonGroup, ButtonVariants as _};
use gpui_kit::component::input::{Editor, EditorState, Input, InputEvent, InputState, Position};
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenuItem};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::text::TextView;
use gpui_kit::component::{
    ActiveTheme as _, Icon, ResizableState, Selectable as _, Sizable as _, WindowExt as _, h_flex,
    h_resizable, resizable_panel, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, AppContext as _, ClickEvent, ClipboardItem, Context, Entity, EventEmitter,
    FocusHandle, Focusable, FontWeight, Hsla, ImageSource, InteractiveElement as _, IntoElement,
    MouseButton, MouseDownEvent, ObjectFit, ParentElement as _, Render, ScrollStrategy,
    SharedString, StatefulInteractiveElement as _, Styled as _, StyledImage as _, Subscription,
    Task, UniformListScrollHandle, WeakEntity, Window, div, img, px, uniform_list,
};

use super::document::{self, DiskChange, Loaded, Stamp};
use super::files::{self, FileTree, Mark, MarkColor, RowKind, StatusMarks, TreeRow};
use super::markdown::{self, LinkTarget, MdMode};
use super::unsaved::SaveFailure;
use super::{
    CollapseTreeItem, EDITOR_CONTEXT, ExpandTreeItem, PANE_CONTEXT, TREE_CONTEXT, quick_open,
};
use crate::actions::{Confirm, SelectNext, SelectPrevious};
use crate::icons::IconName;
use crate::repo_view::{RepoEvent, RepoView};
use crate::theme;

const INDENT: f32 = 14.;
/// Left padding of the tree rows (before the first chevron column).
const TREE_PAD: f32 = 6.;
const PREVIEW_DEBOUNCE: Duration = Duration::from_millis(250);

/// Why a tab shows no editor.
#[derive(Clone)]
enum Content {
    Loading,
    Text(TextDoc),
    Image(PathBuf),
    Notice(SharedString),
}

/// An open text file.
#[derive(Clone)]
struct TextDoc {
    state: Entity<EditorState>,
    /// The text last loaded from or saved to disk.
    known: Arc<String>,
    stamp: Option<Stamp>,
    dirty: bool,
    /// Set while the file changed (or vanished) on disk under unsaved edits.
    disk: Option<DiskNotice>,
    markdown: Option<MdView>,
    saving: bool,
}

#[derive(Clone)]
enum DiskNotice {
    Changed(Arc<String>),
    Deleted,
}

#[derive(Clone)]
struct MdView {
    mode: MdMode,
    preview: SharedString,
}

struct Tab {
    id: u64,
    /// Repo-relative path.
    path: String,
    content: Content,
    pending_line: Option<u32>,
    /// Focus the editor once loaded (not when opened from the tree, so ↑/↓
    /// keep browsing).
    focus_on_load: bool,
    _subs: Vec<Subscription>,
    _preview_task: Option<Task<()>>,
}

impl Tab {
    fn name(&self) -> &str {
        self.path.rsplit('/').next().unwrap_or(&self.path)
    }

    fn doc(&self) -> Option<&TextDoc> {
        match &self.content {
            Content::Text(d) => Some(d),
            _ => None,
        }
    }

    fn doc_mut(&mut self) -> Option<&mut TextDoc> {
        match &mut self.content {
            Content::Text(d) => Some(d),
            _ => None,
        }
    }

    fn is_dirty(&self) -> bool {
        self.doc().is_some_and(|d| d.dirty)
    }
}

/// Events of [`FilesPane`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FilesEvent {
    /// The number of tabs with unsaved changes changed (see
    /// [`FilesPane::dirty_count`]).
    DirtyChanged,
}

pub struct FilesPane {
    repo_view: Entity<RepoView>,
    focus_handle: FocusHandle,
    tree_focus: FocusHandle,
    split: Entity<ResizableState>,

    // --- tree
    /// `None` until the first listing finished.
    files: Option<Arc<Vec<String>>>,
    tree: FileTree,
    rows: Vec<TreeRow>,
    expanded: HashSet<String>,
    selected: Option<String>,
    marks: StatusMarks,
    filter: Entity<InputState>,
    tree_scroll: UniformListScrollHandle,
    listing_requested: bool,
    listing_error: Option<SharedString>,
    _listing_task: Option<Task<()>>,

    // --- tabs
    tabs: Vec<Tab>,
    active: Option<usize>,
    next_tab_id: u64,
    /// Dirty tab count last announced with [`FilesEvent::DirtyChanged`].
    announced_dirty: usize,
    _disk_task: Option<Task<()>>,
    _subs: Vec<Subscription>,
}

impl FilesPane {
    pub fn new(repo_view: Entity<RepoView>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder("Filter files"));
        let subs = vec![
            cx.subscribe_in(&repo_view, window, |this, _, ev: &RepoEvent, window, cx| {
                if *ev == RepoEvent::ModelChanged {
                    this.on_model_changed(window, cx);
                }
            }),
            cx.subscribe_in(
                &filter,
                window,
                |this, _, ev: &InputEvent, window, cx| match ev {
                    InputEvent::Change => this.rebuild_rows(cx),
                    InputEvent::PressEnter { .. } => {
                        // Open the first matching file and move to the tree.
                        if let Some(row) = this.rows.iter().find(|r| !r.is_dir()).cloned() {
                            this.selected = Some(row.path.clone());
                            this.open(row.path, None, window, cx);
                        }
                    }
                    _ => {}
                },
            ),
        ];
        Self {
            repo_view,
            focus_handle: cx.focus_handle(),
            tree_focus: cx.focus_handle(),
            split: cx.new(|_| ResizableState::default()),
            files: None,
            tree: FileTree::default(),
            rows: Vec::new(),
            expanded: HashSet::new(),
            selected: None,
            marks: StatusMarks::default(),
            filter,
            tree_scroll: UniformListScrollHandle::new(),
            listing_requested: false,
            listing_error: None,
            _listing_task: None,
            tabs: Vec::new(),
            active: None,
            next_tab_id: 1,
            announced_dirty: 0,
            _disk_task: None,
            _subs: subs,
        }
    }

    fn workdir(&self, cx: &App) -> PathBuf {
        self.repo_view.read(cx).repo().workdir.clone()
    }

    fn notify_error(&self, msg: impl Into<SharedString>, window: &mut Window, cx: &mut App) {
        window.push_notification(Notification::error(msg.into()), cx);
    }

    // ------------------------------------------------------ unsaved files

    /// Repo-relative paths of the open tabs with unsaved changes, in tab
    /// order.
    pub fn dirty_files(&self) -> Vec<PathBuf> {
        self.tabs
            .iter()
            .filter(|t| t.is_dirty())
            .map(|t| PathBuf::from(&t.path))
            .collect()
    }

    /// Number of tabs with unsaved changes.
    pub fn dirty_count(&self) -> usize {
        self.tabs.iter().filter(|t| t.is_dirty()).count()
    }

    /// Emits [`FilesEvent::DirtyChanged`] when the dirty count changed.
    fn note_dirty(&mut self, cx: &mut Context<Self>) {
        let n = self.dirty_count();
        if n != self.announced_dirty {
            self.announced_dirty = n;
            cx.emit(FilesEvent::DirtyChanged);
        }
    }

    // ------------------------------------------------------------- listing

    fn on_model_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.marks = files::status_marks(&self.repo_view.read(cx).model().status);
        if self.listing_requested {
            self.reload_listing(cx);
        }
        self.check_disk(window, cx);
        cx.notify();
    }

    fn reload_listing(&mut self, cx: &mut Context<Self>) {
        self.listing_requested = true;
        let repo = self.repo_view.read(cx).repo().clone();
        self._listing_task = Some(cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move { files::list_files(&repo) })
                .await;
            this.update(cx, |this, cx| this.apply_listing(result, cx))
                .ok();
        }));
    }

    fn apply_listing(&mut self, result: git_core::Result<Vec<String>>, cx: &mut Context<Self>) {
        match result {
            Ok(list) => {
                if self.files.as_deref() != Some(&list) {
                    self.tree = FileTree::new(&list);
                    self.files = Some(Arc::new(list));
                    self.rebuild_rows(cx);
                }
                self.listing_error = None;
            }
            Err(e) => {
                self.listing_error =
                    Some(crate::repo_view::error_text(&anyhow::Error::new(e)).into());
                self.files.get_or_insert_with(Default::default);
            }
        }
        cx.notify();
    }

    fn rebuild_rows(&mut self, cx: &mut Context<Self>) {
        let filter = self.filter.read(cx).value().to_string();
        self.rows = self.tree.rows(&self.expanded, &filter);
        cx.notify();
    }

    fn selected_index(&self) -> Option<usize> {
        let sel = self.selected.as_ref()?;
        self.rows.iter().position(|r| &r.path == sel)
    }

    fn select_index(&mut self, ix: usize, cx: &mut Context<Self>) {
        if let Some(row) = self.rows.get(ix) {
            self.selected = Some(row.path.clone());
            self.tree_scroll.scroll_to_item(ix, ScrollStrategy::Top);
            cx.notify();
        }
    }

    fn step(&mut self, delta: isize, cx: &mut Context<Self>) {
        if self.rows.is_empty() {
            return;
        }
        let ix = match self.selected_index() {
            Some(i) => (i as isize + delta).clamp(0, self.rows.len() as isize - 1) as usize,
            None => 0,
        };
        self.select_index(ix, cx);
    }

    fn set_expanded(&mut self, path: &str, open: bool, cx: &mut Context<Self>) {
        if open {
            self.expanded.insert(path.to_string());
        } else {
            self.expanded.remove(path);
        }
        self.rebuild_rows(cx);
    }

    fn activate_row(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.rows.get(ix).cloned() else {
            return;
        };
        self.selected = Some(row.path.clone());
        match row.kind {
            RowKind::Dir { expanded } => self.set_expanded(&row.path, !expanded, cx),
            RowKind::File => self.open(row.path, None, window, cx),
        }
    }

    fn expand_or_descend(&mut self, cx: &mut Context<Self>) {
        let Some(ix) = self.selected_index() else {
            return;
        };
        let row = self.rows[ix].clone();
        match row.kind {
            RowKind::Dir { expanded: false } => self.set_expanded(&row.path, true, cx),
            RowKind::Dir { expanded: true } => self.step(1, cx),
            RowKind::File => {}
        }
    }

    fn collapse_or_ascend(&mut self, cx: &mut Context<Self>) {
        let Some(ix) = self.selected_index() else {
            return;
        };
        let row = self.rows[ix].clone();
        if let RowKind::Dir { expanded: true } = row.kind
            && self.filter.read(cx).value().trim().is_empty()
        {
            self.set_expanded(&row.path, false, cx);
            return;
        }
        let parent = files::parent(&row.path).to_string();
        if let Some(pix) = self.rows.iter().position(|r| r.path == parent) {
            self.select_index(pix, cx);
        }
    }

    /// Opens the folders above `path` and selects it in the tree.
    fn reveal_in_tree(&mut self, path: &str, cx: &mut Context<Self>) {
        self.expanded.extend(files::ancestors(path));
        self.selected = Some(path.to_string());
        self.rebuild_rows(cx);
        if let Some(ix) = self.selected_index() {
            self.tree_scroll.scroll_to_item(ix, ScrollStrategy::Center);
        }
    }

    // ---------------------------------------------------------------- tabs

    /// Opens (or activates) the tab for repo-relative `path`; `line` is 1-based.
    pub fn open(
        &mut self,
        path: String,
        line: Option<u32>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.listing_requested {
            self.reload_listing(cx);
        }
        let focus_editor = !self.tree_focus.contains_focused(window, cx);
        if let Some(ix) = self.tabs.iter().position(|t| t.path == path) {
            self.active = Some(ix);
            if let Some(line) = line {
                self.tabs[ix].pending_line = Some(line);
            }
            self.apply_pending_line(ix, window, cx);
            if focus_editor && let Some(doc) = self.tabs[ix].doc() {
                let state = doc.state.clone();
                state.update(cx, |s, cx| s.focus(window, cx));
            }
            self.reveal_in_tree(&path, cx);
            cx.notify();
            return;
        }
        let id = self.next_tab_id;
        self.next_tab_id += 1;
        self.tabs.push(Tab {
            id,
            path: path.clone(),
            content: Content::Loading,
            pending_line: line,
            focus_on_load: focus_editor,
            _subs: Vec::new(),
            _preview_task: None,
        });
        self.active = Some(self.tabs.len() - 1);
        self.reveal_in_tree(&path, cx);
        cx.notify();

        let abs = self.workdir(cx).join(&path);
        cx.spawn_in(window, async move |this, cx| {
            let load_path = abs.clone();
            let loaded = cx
                .background_spawn(async move { document::load(&load_path) })
                .await;
            this.update_in(cx, |this, window, cx| {
                this.finish_load(id, abs, loaded, window, cx)
            })
            .ok();
        })
        .detach();
    }

    fn tab_index(&self, id: u64) -> Option<usize> {
        self.tabs.iter().position(|t| t.id == id)
    }

    fn finish_load(
        &mut self,
        id: u64,
        abs: PathBuf,
        loaded: Loaded,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ix) = self.tab_index(id) else {
            return;
        };
        let content = match loaded {
            Loaded::Text { text, stamp } => {
                let doc = self.make_doc(id, &abs, text, Some(stamp), window, cx);
                Content::Text(doc)
            }
            Loaded::Image => Content::Image(abs),
            Loaded::TooLarge(n) => Content::Notice(
                format!(
                    "This file is too large to open here ({}).",
                    document::human_size(n)
                )
                .into(),
            ),
            Loaded::Binary => Content::Notice(
                "This file is binary or not UTF-8 text, so it can't be edited here.".into(),
            ),
            Loaded::Error(e) => Content::Notice(format!("Can't open this file: {e}").into()),
        };
        self.tabs[ix].content = content;
        let focus = std::mem::take(&mut self.tabs[ix].focus_on_load);
        if focus
            && self.active == Some(ix)
            && let Some(doc) = self.tabs[ix].doc()
        {
            let state = doc.state.clone();
            state.update(cx, |s, cx| s.focus(window, cx));
        }
        self.apply_pending_line(ix, window, cx);
        cx.notify();
    }

    fn make_doc(
        &mut self,
        id: u64,
        abs: &Path,
        text: String,
        stamp: Option<Stamp>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> TextDoc {
        let language = document::language_for(abs);
        let initial = text.clone();
        let state = cx.new(|cx| {
            EditorState::new(window, cx)
                .language(language)
                .line_number(true)
                // ⌘F find, ⌘⇧F (Ctrl+H) find and replace.
                .searchable(true)
                .default_value(initial)
        });
        let sub = cx.subscribe_in(&state, window, move |this, _, ev: &InputEvent, _, cx| {
            if matches!(ev, InputEvent::Change) {
                this.on_edit(id, cx);
            }
        });
        if let Some(ix) = self.tab_index(id) {
            self.tabs[ix]._subs = vec![sub];
        }
        let markdown = document::is_markdown(abs).then(|| MdView {
            mode: MdMode::default(),
            preview: text.clone().into(),
        });
        TextDoc {
            state,
            known: Arc::new(text),
            stamp,
            dirty: false,
            disk: None,
            markdown,
            saving: false,
        }
    }

    fn apply_pending_line(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let tab = &mut self.tabs[ix];
        let Content::Text(doc) = &tab.content else {
            return;
        };
        let Some(line) = tab.pending_line.take() else {
            return;
        };
        let state = doc.state.clone();
        state.update(cx, |s, cx| {
            s.set_cursor_position(
                Position {
                    line: line.saturating_sub(1),
                    character: 0,
                },
                window,
                cx,
            )
        });
    }

    fn on_edit(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(ix) = self.tab_index(id) else {
            return;
        };
        let Some(doc) = self.tabs[ix].doc_mut() else {
            return;
        };
        let value = doc.state.read(cx).value();
        let dirty = value.as_ref() != doc.known.as_str();
        let wants_preview = doc
            .markdown
            .as_ref()
            .is_some_and(|m| m.mode.shows_preview());
        let is_markdown = doc.markdown.is_some();
        if doc.dirty != dirty {
            doc.dirty = dirty;
            cx.notify();
            self.note_dirty(cx);
        }
        if is_markdown && wants_preview {
            self.tabs[ix]._preview_task = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(PREVIEW_DEBOUNCE).await;
                this.update(cx, |this, cx| this.refresh_preview(id, cx))
                    .ok();
            }));
        }
    }

    fn refresh_preview(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(ix) = self.tab_index(id) else {
            return;
        };
        let Some(doc) = self.tabs[ix].doc_mut() else {
            return;
        };
        let value = doc.state.read(cx).value();
        if let Some(md) = doc.markdown.as_mut() {
            md.preview = value;
            cx.notify();
        }
    }

    fn set_md_mode(&mut self, ix: usize, mode: MdMode, cx: &mut Context<Self>) {
        let id = self.tabs[ix].id;
        if let Some(md) = self.tabs[ix].doc_mut().and_then(|d| d.markdown.as_mut()) {
            md.mode = mode;
        }
        self.refresh_preview(id, cx);
    }

    /// Cycles Edit → Split → Preview for the active Markdown tab.
    pub fn toggle_markdown(&mut self, cx: &mut Context<Self>) {
        let Some(ix) = self.active else { return };
        let mode = match self.tabs[ix].doc().and_then(|d| d.markdown.as_ref()) {
            Some(md) => md.mode.next(),
            None => return,
        };
        self.set_md_mode(ix, mode, cx);
    }

    pub fn save_active(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(ix) = self.active {
            self.save(ix, None, window, cx);
        }
    }

    /// Saves every tab with unsaved changes (all files written in the
    /// background, one after another). The task yields the files that could
    /// not be written; it shows no error itself.
    pub fn save_all(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<Vec<SaveFailure>> {
        let workdir = self.workdir(cx);
        let mut jobs = Vec::new();
        for tab in &mut self.tabs {
            let (id, path) = (tab.id, tab.path.clone());
            if let Some(doc) = tab.doc_mut()
                && doc.dirty
            {
                doc.saving = true;
                let text = doc.state.read(cx).value().to_string();
                jobs.push((id, path, text));
            }
        }
        if jobs.is_empty() {
            return Task::ready(Vec::new());
        }
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let (saved, failures) = cx
                .background_spawn(async move { super::unsaved::write_all(&workdir, jobs) })
                .await;
            this.update(cx, |this, cx| {
                for (id, text, stamp) in saved {
                    let Some(ix) = this.tab_index(id) else {
                        continue;
                    };
                    let Some(doc) = this.tabs[ix].doc_mut() else {
                        continue;
                    };
                    doc.saving = false;
                    doc.known = Arc::new(text);
                    doc.stamp = Some(stamp);
                    doc.disk = None;
                    let now = doc.state.read(cx).value();
                    doc.dirty = now.as_ref() != doc.known.as_str();
                }
                for (id, _) in &failures {
                    if let Some(ix) = this.tab_index(*id)
                        && let Some(doc) = this.tabs[ix].doc_mut()
                    {
                        doc.saving = false;
                    }
                }
                this.note_dirty(cx);
                cx.notify();
            })
            .ok();
            failures.into_iter().map(|(_, f)| f).collect()
        })
    }

    /// ⌘⌥S: [`Self::save_all`], with an error notification for failures.
    pub fn save_all_and_report(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let task = self.save_all(window, cx);
        cx.spawn_in(window, async move |this, cx| {
            let failures = task.await;
            if failures.is_empty() {
                return;
            }
            this.update_in(cx, |this, window, cx| {
                this.notify_error(super::unsaved::failure_text(&failures), window, cx)
            })
            .ok();
        })
        .detach();
    }

    /// Writes tab `ix` to disk; `then` runs on success (e.g. closing it).
    fn save(
        &mut self,
        ix: usize,
        then: Option<Box<dyn FnOnce(&mut Self, &mut Window, &mut Context<Self>)>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let abs = self.workdir(cx).join(&self.tabs[ix].path);
        let id = self.tabs[ix].id;
        let Some(doc) = self.tabs[ix].doc_mut() else {
            return;
        };
        if doc.saving {
            return;
        }
        doc.saving = true;
        let text = doc.state.read(cx).value().to_string();
        cx.spawn_in(window, async move |this, cx| {
            let written = text.clone();
            let result = cx
                .background_spawn(async move { document::save_atomic(&abs, written.as_bytes()) })
                .await;
            this.update_in(cx, |this, window, cx| {
                let Some(ix) = this.tab_index(id) else { return };
                let name = this.tabs[ix].path.clone();
                let Some(doc) = this.tabs[ix].doc_mut() else {
                    return;
                };
                doc.saving = false;
                match result {
                    Ok(stamp) => {
                        doc.known = Arc::new(text);
                        doc.stamp = Some(stamp);
                        doc.disk = None;
                        let now = doc.state.read(cx).value();
                        doc.dirty = now.as_ref() != doc.known.as_str();
                        this.note_dirty(cx);
                        if let Some(then) = then {
                            then(this, window, cx);
                        }
                    }
                    Err(e) => this.notify_error(format!("Couldn't save {name}: {e}"), window, cx),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    pub fn close_active(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(ix) = self.active {
            self.request_close(ix, window, cx);
        }
    }

    /// Closes tab `ix`, asking first when it has unsaved changes.
    fn request_close(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(ix) else { return };
        if !tab.is_dirty() {
            self.close_tab(ix, window, cx);
            return;
        }
        let id = tab.id;
        let name: SharedString = tab.name().to_string().into();
        let pane = cx.entity().downgrade();
        ask_unsaved(name, pane, id, window, cx);
    }

    fn close_tab(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if ix >= self.tabs.len() {
            return;
        }
        self.tabs.remove(ix);
        self.note_dirty(cx);
        self.active = match self.active {
            _ if self.tabs.is_empty() => None,
            Some(a) if a > ix => Some(a - 1),
            Some(a) if a == ix => Some(ix.min(self.tabs.len() - 1)),
            other => other,
        };
        if let Some(a) = self.active {
            if let Some(doc) = self.tabs[a].doc() {
                let state = doc.state.clone();
                state.update(cx, |s, cx| s.focus(window, cx));
            }
        } else {
            window.focus(&self.tree_focus, cx);
        }
        cx.notify();
    }

    fn close_others(&mut self, keep: usize, window: &mut Window, cx: &mut Context<Self>) {
        let keep_id = self.tabs[keep].id;
        let ids: Vec<u64> = self
            .tabs
            .iter()
            .filter(|t| t.id != keep_id)
            .map(|t| t.id)
            .collect();
        for id in ids {
            if let Some(ix) = self.tab_index(id) {
                self.request_close(ix, window, cx);
            }
        }
        if let Some(ix) = self.tab_index(keep_id) {
            self.active = Some(ix);
        }
    }

    fn activate(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if ix < self.tabs.len() {
            self.active = Some(ix);
            let path = self.tabs[ix].path.clone();
            self.reveal_in_tree(&path, cx);
            if let Some(doc) = self.tabs[ix].doc() {
                let state = doc.state.clone();
                state.update(cx, |s, cx| s.focus(window, cx));
            }
            cx.notify();
        }
    }

    pub fn reveal_active(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let path = match (self.active, &self.selected) {
            (Some(ix), _) => self.tabs[ix].path.clone(),
            (None, Some(sel)) => sel.clone(),
            (None, None) => return,
        };
        let abs = self.workdir(cx).join(path);
        cx.reveal_path(&abs);
    }

    pub fn quick_open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let pane = cx.entity().downgrade();
        if let Some(files) = self.files.clone() {
            window.defer(cx, move |window, cx| {
                quick_open::show(pane, files, window, cx)
            });
            return;
        }
        // First use: list the files, then show the finder.
        self.listing_requested = true;
        let repo = self.repo_view.read(cx).repo().clone();
        cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_spawn(async move { files::list_files(&repo) })
                .await;
            this.update_in(cx, |this, window, cx| {
                this.apply_listing(result, cx);
                let files = this.files.clone().unwrap_or_default();
                quick_open::show(pane, files, window, cx);
            })
            .ok();
        })
        .detach();
    }

    // ----------------------------------------------------- disk changes

    /// Re-reads open files whose size or mtime changed and reloads, warns or
    /// leaves them, see [`document::disk_change`].
    fn check_disk(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let workdir = self.workdir(cx);
        let mut jobs = Vec::new();
        for tab in &self.tabs {
            if let Content::Text(doc) = &tab.content {
                jobs.push((tab.id, workdir.join(&tab.path), doc.stamp));
            }
        }
        if jobs.is_empty() {
            return;
        }
        self._disk_task = Some(cx.spawn_in(_window, async move |this, cx| {
            let results = cx
                .background_spawn(async move {
                    jobs.into_iter()
                        .filter_map(|(id, abs, stamp)| {
                            let now = Stamp::of(&abs);
                            if now.is_some() && now == stamp {
                                return None;
                            }
                            Some((id, document::read_text(&abs)))
                        })
                        .collect::<Vec<_>>()
                })
                .await;
            this.update_in(cx, |this, window, cx| {
                for (id, disk) in results {
                    this.apply_disk(id, disk, window, cx);
                }
                this.note_dirty(cx);
                cx.notify();
            })
            .ok();
        }));
    }

    fn apply_disk(
        &mut self,
        id: u64,
        disk: Option<(String, Stamp)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ix) = self.tab_index(id) else { return };
        let Some(doc) = self.tabs[ix].doc_mut() else {
            return;
        };
        if doc.saving {
            return;
        }
        let stamp = disk.as_ref().map(|(_, s)| *s);
        match document::disk_change(
            &doc.known,
            doc.dirty,
            disk.as_ref().map(|(t, _)| t.as_str()),
        ) {
            DiskChange::Unchanged => {
                doc.stamp = stamp;
                doc.disk = None;
            }
            DiskChange::Reload(text) => {
                doc.stamp = stamp;
                Self::replace_text(doc, text, window, cx);
                self.refresh_preview(id, cx);
            }
            DiskChange::Conflict(text) => {
                doc.stamp = stamp;
                doc.disk = Some(DiskNotice::Changed(Arc::new(text)));
            }
            DiskChange::Deleted => {
                doc.stamp = None;
                doc.disk = Some(DiskNotice::Deleted);
            }
        }
    }

    fn replace_text(doc: &mut TextDoc, text: String, window: &mut Window, cx: &mut App) {
        let state = doc.state.clone();
        let cursor = state.read(cx).cursor_position();
        let value = text.clone();
        state.update(cx, |s, cx| {
            s.set_value(value, window, cx);
        });
        // Keep the caret on the same line when it still exists.
        let lines = text.lines().count() as u32;
        if cursor.line > 0 && cursor.line < lines.max(1) {
            let window_focus = state.read(cx).focus_handle(cx).is_focused(window);
            if window_focus {
                state.update(cx, |s, cx| {
                    s.set_cursor_position(
                        Position {
                            line: cursor.line,
                            character: 0,
                        },
                        window,
                        cx,
                    )
                });
            }
        }
        doc.known = Arc::new(text);
        doc.dirty = false;
        doc.disk = None;
    }

    fn reload_from_disk(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let id = self.tabs[ix].id;
        let Some(doc) = self.tabs[ix].doc_mut() else {
            return;
        };
        if let Some(DiskNotice::Changed(text)) = doc.disk.take() {
            Self::replace_text(doc, text.as_ref().clone(), window, cx);
            self.refresh_preview(id, cx);
        }
        self.note_dirty(cx);
        cx.notify();
    }

    fn keep_mine(&mut self, ix: usize, cx: &mut Context<Self>) {
        if let Some(doc) = self.tabs[ix].doc_mut() {
            // What is on disk now becomes the base, so the editor stays dirty
            // and the next save overwrites it.
            match doc.disk.take() {
                Some(DiskNotice::Changed(text)) => doc.known = text,
                Some(DiskNotice::Deleted) => doc.known = Arc::new(String::new()),
                None => {}
            }
            doc.dirty = true;
        }
        self.note_dirty(cx);
        cx.notify();
    }

    fn open_link(
        &mut self,
        doc_path: &str,
        href: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match markdown::resolve_link(doc_path, href) {
            LinkTarget::External(url) => cx.open_url(&url),
            LinkTarget::RepoFile { path, line } => {
                let abs = self.workdir(cx).join(&path);
                if abs.is_dir() {
                    self.reveal_in_tree(&path, cx);
                    self.expanded.insert(path);
                    self.rebuild_rows(cx);
                } else if abs.exists() {
                    self.open(path, line, window, cx);
                } else {
                    self.notify_error(format!("{path} doesn't exist."), window, cx);
                }
            }
            LinkTarget::Anchor | LinkTarget::Invalid => {}
        }
    }
}

/// "Save changes to X?" with Save / Don't Save / Cancel.
fn ask_unsaved(
    name: SharedString,
    pane: WeakEntity<FilesPane>,
    id: u64,
    window: &mut Window,
    cx: &mut Context<FilesPane>,
) {
    window.open_dialog(cx, move |dialog, _, _| {
        let (p1, p2) = (pane.clone(), pane.clone());
        dialog
            .title(SharedString::from(format!("Save changes to {name}?")))
            .w(px(440.))
            .child(
                div()
                    .text_sm()
                    .child("Your changes will be lost if you close without saving."),
            )
            .footer(
                h_flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("cancel")
                            .label("Cancel")
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(Button::new("discard").label("Don't Save").on_click(
                        move |_, window, cx| {
                            window.close_dialog(cx);
                            p1.update(cx, |p, cx| {
                                if let Some(ix) = p.tab_index(id) {
                                    p.close_tab(ix, window, cx);
                                }
                            })
                            .ok();
                        },
                    ))
                    .child(Button::new("save").primary().label("Save").on_click(
                        move |_, window, cx| {
                            window.close_dialog(cx);
                            p2.update(cx, |p, cx| {
                                if let Some(ix) = p.tab_index(id) {
                                    p.save(
                                        ix,
                                        Some(Box::new(move |p, window, cx| {
                                            if let Some(ix) = p.tab_index(id) {
                                                p.close_tab(ix, window, cx);
                                            }
                                        })),
                                        window,
                                        cx,
                                    );
                                }
                            })
                            .ok();
                        },
                    )),
            )
    });
}

fn mark_color(mark: Mark, cx: &App) -> Hsla {
    match mark.color {
        MarkColor::Added => theme::added(cx),
        MarkColor::Modified => theme::modified(cx),
        MarkColor::Deleted => theme::removed(cx),
        MarkColor::Renamed => theme::renamed(cx),
        MarkColor::Conflict => theme::conflict(cx),
        MarkColor::Untracked => theme::neutral(cx),
    }
}

impl EventEmitter<FilesEvent> for FilesPane {}

impl Focusable for FilesPane {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

// ---------------------------------------------------------------- render

impl FilesPane {
    fn render_row(&self, ix: usize, focused: bool, cx: &mut Context<Self>) -> AnyElement {
        let row = &self.rows[ix];
        let theme = cx.theme();
        let selected = self.selected.as_deref() == Some(row.path.as_str());
        let muted = theme.muted_foreground;
        let bg = if focused {
            theme.list_active
        } else {
            theme.list_active.opacity(0.6)
        };
        let hover = theme.list_hover;
        let accent = theme::accent(cx);
        let guide = theme::hairline(cx);
        // Indent guides: one hairline per ancestor level, through the
        // middle of that level's chevron column.
        let guides = (0..row.depth).map(move |d| {
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .left(px(TREE_PAD + d as f32 * INDENT + 7.))
                .w(px(1.))
                .bg(guide)
        });
        let slot = |w: f32| {
            div()
                .w(px(w))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
        };
        let mut el = h_flex()
            .id(SharedString::from(format!("file-row-{}", row.path)))
            .relative()
            .h(theme::ROW_H)
            .w_full()
            .gap_1()
            .pl(px(TREE_PAD + row.depth as f32 * INDENT))
            .pr(px(8.))
            .text_sm()
            .children(guides)
            .when(selected, |d| {
                d.bg(bg).child(
                    div()
                        .absolute()
                        .left_0()
                        .top_0()
                        .bottom_0()
                        .w(px(2.))
                        .when(focused, |d| d.bg(accent))
                        .when(!focused, |d| d.bg(accent.opacity(0.5))),
                )
            })
            .when(!selected, |d| d.hover(move |s| s.bg(hover)));
        match row.kind {
            RowKind::Dir { expanded } => {
                let changed = self.marks.dirs.contains(&row.path);
                el = el
                    .child(
                        slot(14.).child(
                            Icon::new(if expanded {
                                IconName::ChevronDown
                            } else {
                                IconName::ChevronRight
                            })
                            .size(px(12.))
                            .text_color(muted),
                        ),
                    )
                    .child(
                        slot(16.).child(
                            Icon::new(if expanded {
                                IconName::FolderOpen
                            } else {
                                IconName::Folder
                            })
                            .size(px(14.))
                            .text_color(muted),
                        ),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(row.name.clone()),
                    )
                    .child(slot(14.).when(changed, |d| {
                        // A dot (not just a colour) for "something changed inside".
                        d.child(div().size(px(6.)).rounded_full().bg(theme::modified(cx)))
                    }));
            }
            RowKind::File => {
                let mark = self.marks.files.get(&row.path).copied();
                let open = self.tabs.iter().any(|t| t.path == row.path);
                el = el
                    .child(slot(14.))
                    .child(
                        slot(16.).child(
                            Icon::new(files::file_icon(&row.name))
                                .size(px(14.))
                                .text_color(muted),
                        ),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .when(open, |d| d.font_weight(FontWeight::MEDIUM))
                            .when(mark.is_some_and(|m| m.color == MarkColor::Deleted), |d| {
                                d.line_through()
                            })
                            .child(row.name.clone()),
                    )
                    .child(slot(14.).when_some(mark, |d, m| {
                        d.text_xs()
                            .font_weight(FontWeight::BOLD)
                            .text_color(mark_color(m, cx))
                            .child(m.letter)
                    }))
                    .when_some(mark, |d, m| {
                        d.tooltip(move |window, cx| {
                            gpui_kit::component::tooltip::Tooltip::new(m.label()).build(window, cx)
                        })
                    });
            }
        }
        let path = row.path.clone();
        let is_dir = row.is_dir();
        let pane = cx.entity().downgrade();
        el.on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
            window.focus(&this.tree_focus, cx);
            this.activate_row(ix, window, cx);
        }))
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |this, _: &MouseDownEvent, _, cx| {
                if let Some(r) = this.rows.get(ix) {
                    this.selected = Some(r.path.clone());
                    cx.notify();
                }
            }),
        )
        .context_menu(move |menu, _, cx| {
            let workdir = match pane.upgrade() {
                Some(p) => p.read(cx).workdir(cx),
                None => return menu,
            };
            let abs = workdir.join(&path);
            let (p_open, rel, abs2) = (pane.clone(), path.clone(), abs.clone());
            let rel2 = path.clone();
            let menu = if is_dir {
                menu
            } else {
                menu.item(PopupMenuItem::new("Open").on_click(move |_, window, cx| {
                    let rel = rel.clone();
                    p_open
                        .update(cx, |p, cx| p.open(rel, None, window, cx))
                        .ok();
                }))
                .separator()
            };
            menu.item(PopupMenuItem::new("Copy Path").on_click(move |_, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(abs2.display().to_string()))
            }))
            .item(
                PopupMenuItem::new("Copy Relative Path").on_click(move |_, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(rel2.clone()))
                }),
            )
            .separator()
            .item(PopupMenuItem::new(reveal_label()).on_click(move |_, _, cx| cx.reveal_path(&abs)))
        })
        .into_any_element()
    }

    fn render_tree(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let count = self.rows.len();
        let body: AnyElement = if self.files.is_none() {
            empty_text("Loading files…", cx)
        } else if let Some(err) = &self.listing_error {
            empty_text(err.clone(), cx)
        } else if count == 0 {
            empty_text(
                if self.tree.len() == 0 {
                    "No files"
                } else {
                    "No matching files"
                },
                cx,
            )
        } else {
            let focused = self.tree_focus.contains_focused(window, cx);
            uniform_list(
                "file-tree",
                count,
                cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                    range
                        .map(|i| this.render_row(i, focused, cx))
                        .collect::<Vec<_>>()
                }),
            )
            .size_full()
            .track_scroll(&self.tree_scroll)
            .into_any_element()
        };
        let muted = theme.muted_foreground;
        v_flex()
            .size_full()
            .bg(theme::surface_side(cx))
            .child(
                h_flex()
                    .flex_none()
                    .h(theme::HEADER_H)
                    .px_2()
                    .border_b_1()
                    .border_color(theme::hairline(cx))
                    .child(
                        Input::new(&self.filter).aria_label("Filter files")
                            .small()
                            .cleanable(true)
                            .prefix(Icon::new(IconName::Search).size(px(14.)).text_color(muted)),
                    ),
            )
            .child(
                div()
                    .id("file-tree-list")
                    .key_context(TREE_CONTEXT)
                    .track_focus(&self.tree_focus)
                    .flex_1()
                    .min_h_0()
                    .on_action(cx.listener(|this, _: &SelectPrevious, _, cx| this.step(-1, cx)))
                    .on_action(cx.listener(|this, _: &SelectNext, _, cx| this.step(1, cx)))
                    .on_action(cx.listener(|this, _: &Confirm, window, cx| {
                        if let Some(ix) = this.selected_index() {
                            this.activate_row(ix, window, cx);
                        }
                    }))
                    .on_action(
                        cx.listener(|this, _: &ExpandTreeItem, _, cx| this.expand_or_descend(cx)),
                    )
                    .on_action(
                        cx.listener(|this, _: &CollapseTreeItem, _, cx| {
                            this.collapse_or_ascend(cx)
                        }),
                    )
                    .child(body),
            )
            .into_any_element()
    }

    fn render_tabs(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let accent = theme::accent(cx);
        let hairline = theme::hairline(cx);
        let tabs = self.tabs.iter().enumerate().map(|(ix, tab)| {
            let active = self.active == Some(ix);
            let dirty = tab.is_dirty();
            let fg = if active {
                theme.foreground
            } else {
                theme.muted_foreground
            };
            let path: SharedString = tab.path.clone().into();
            let pane = cx.entity().downgrade();
            let close_hover = theme.secondary_hover;
            h_flex()
                .id(("editor-tab", tab.id))
                .relative()
                .flex_none()
                .h_full()
                .max_w(px(220.))
                .pl(theme::PAD_X)
                .pr_1p5()
                .gap_1p5()
                .border_r_1()
                .border_color(hairline)
                .text_sm()
                .text_color(fg)
                .cursor_pointer()
                .when(active, |d| {
                    d.bg(theme.background).child(
                        div()
                            .absolute()
                            .left_0()
                            .right_0()
                            .top_0()
                            .h(px(2.))
                            .bg(accent),
                    )
                })
                .when(!active, |d| d.hover(|s| s.bg(theme.list_hover)))
                .child(
                    Icon::new(files::file_icon(tab.name()))
                        .size(px(14.))
                        .text_color(if active {
                            accent
                        } else {
                            theme.muted_foreground
                        }),
                )
                .child(
                    div()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(tab.name().to_string()),
                )
                .child(
                    div()
                        .id(("editor-tab-close", tab.id))
                        .size(px(18.))
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded_sm()
                        .hover(move |s| s.bg(close_hover))
                        // A filled dot for unsaved changes, × otherwise.
                        .child(if dirty {
                            div().size(px(8.)).rounded_full().bg(fg).into_any_element()
                        } else {
                            Icon::new(IconName::Close)
                                .size(px(12.))
                                .text_color(theme.muted_foreground)
                                .into_any_element()
                        })
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.request_close(ix, window, cx);
                        })),
                )
                .tooltip(move |window, cx| {
                    gpui_kit::component::tooltip::Tooltip::new(path.clone()).build(window, cx)
                })
                .on_click(cx.listener(move |this, _, window, cx| this.activate(ix, window, cx)))
                .on_mouse_down(
                    MouseButton::Middle,
                    cx.listener(move |this, _: &MouseDownEvent, window, cx| {
                        this.request_close(ix, window, cx)
                    }),
                )
                .context_menu(move |menu, _, _| {
                    let (a, b, c) = (pane.clone(), pane.clone(), pane.clone());
                    menu.item(PopupMenuItem::new("Close").on_click(move |_, window, cx| {
                        a.update(cx, |p, cx| p.request_close(ix, window, cx)).ok();
                    }))
                    .item(
                        PopupMenuItem::new("Close Others").on_click(move |_, window, cx| {
                            b.update(cx, |p, cx| p.close_others(ix, window, cx)).ok();
                        }),
                    )
                    .separator()
                    .item(
                        PopupMenuItem::new(reveal_label()).on_click(move |_, window, cx| {
                            c.update(cx, |p, cx| {
                                p.active = Some(ix);
                                p.reveal_active(window, cx)
                            })
                            .ok();
                        }),
                    )
                })
        });
        h_flex()
            .id("editor-tabs")
            .flex_none()
            .h(theme::HEADER_H)
            .w_full()
            .overflow_x_scroll()
            .bg(theme::surface_chrome(cx))
            .border_b_1()
            .border_color(hairline)
            .children(tabs)
            .into_any_element()
    }

    /// The strip under the tabs: the file's folder path, and for Markdown
    /// the Edit / Preview / Split switch.
    fn render_path_bar(
        &self,
        ix: usize,
        mode: Option<MdMode>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let tab = &self.tabs[ix];
        let dir = files::parent(&tab.path);
        let crumbs: Vec<String> = dir
            .split('/')
            .filter(|p| !p.is_empty())
            .map(str::to_string)
            .chain(std::iter::once(tab.name().to_string()))
            .collect();
        let last = crumbs.len().saturating_sub(1);
        let muted = theme.muted_foreground;
        let fg = theme.foreground;
        h_flex()
            .flex_none()
            .h(px(30.))
            .pl(theme::PAD_X)
            .pr_2()
            .gap_1()
            .border_b_1()
            .border_color(theme::hairline(cx))
            .bg(theme.background)
            .text_xs()
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_1()
                    .overflow_hidden()
                    .children(crumbs.into_iter().enumerate().flat_map(move |(i, part)| {
                        let sep = (i > 0).then(|| {
                            Icon::new(IconName::ChevronRight)
                                .size(px(10.))
                                .text_color(muted)
                                .into_any_element()
                        });
                        let text = div()
                            .flex_none()
                            .whitespace_nowrap()
                            .text_color(if i == last { fg } else { muted })
                            .child(part)
                            .into_any_element();
                        sep.into_iter().chain(std::iter::once(text))
                    })),
            )
            .when_some(mode, |d, mode| d.child(self.render_md_switch(ix, mode, cx)))
            .when(tab.doc().is_some(), |d| d.child(self.render_doc_buttons(cx)))
            .into_any_element()
    }

    /// Find / replace and Open in the external editor at the cursor's line.
    fn render_doc_buttons(&self, cx: &mut Context<Self>) -> AnyElement {
        let editor = crate::integrations::editor_name(cx);
        h_flex()
            .flex_none()
            .gap_0p5()
            .child(
                Button::new("editor-find")
                    .xsmall()
                    .ghost()
                    .icon(IconName::Search)
                    .tooltip(crate::ui::keys("Find and replace   ⌘F  ⇧⌘F"))
                    .on_click(cx.listener(|this, _, window, cx| this.find_in_active(window, cx))),
            )
            .child(
                Button::new("editor-open-outside")
                    .xsmall()
                    .ghost()
                    .icon(IconName::ExternalLink)
                    .tooltip(format!("Open in {editor} at this line"))
                    .on_click(cx.listener(|this, _, window, cx| this.open_active_outside(window, cx))),
            )
            .into_any_element()
    }

    /// Opens the editor's search bar.
    fn find_in_active(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(state) = self
            .active
            .and_then(|ix| self.tabs.get(ix))
            .and_then(|t| t.doc())
            .map(|d| d.state.clone())
        else {
            return;
        };
        state.update(cx, |s, cx| s.focus(window, cx));
        window.dispatch_action(Box::new(gpui_kit::component::input::Search), cx);
    }

    /// Opens the active file in the external editor at the cursor's line.
    fn open_active_outside(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.active.and_then(|ix| self.tabs.get(ix)) else {
            return;
        };
        let line = tab
            .doc()
            .map(|d| d.state.read(cx).cursor_position().line + 1);
        let abs = self.workdir(cx).join(&tab.path);
        crate::integrations::open_in_editor_at(abs, line, window, cx);
    }

    fn render_md_switch(&self, ix: usize, mode: MdMode, cx: &mut Context<Self>) -> AnyElement {
        ButtonGroup::new(("md-mode", ix))
            .ghost()
            .xsmall()
            .children(MdMode::ALL.into_iter().map(|m| {
                Button::new(m.label())
                    .icon(Icon::new(match m {
                        MdMode::Edit => IconName::FileCode,
                        MdMode::Preview => IconName::Eye,
                        MdMode::Split => IconName::Columns2,
                    }))
                    .label(m.label())
                    .selected(m == mode)
                    .on_click(cx.listener(move |this, _, _, cx| this.set_md_mode(ix, m, cx)))
            }))
            .into_any_element()
    }

    fn render_disk_bar(
        &self,
        ix: usize,
        notice: &DiskNotice,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (text, primary): (&str, &str) = match notice {
            DiskNotice::Changed(_) => ("Changed on disk", "Reload"),
            DiskNotice::Deleted => ("Deleted on disk", "Close"),
        };
        let deleted = matches!(notice, DiskNotice::Deleted);
        h_flex()
            .flex_none()
            .gap_2()
            .h(px(34.))
            .px(theme::PAD_X)
            .border_b_1()
            .border_color(theme::hairline(cx))
            .bg(theme::modified(cx).opacity(0.12))
            .text_sm()
            .child(
                Icon::new(IconName::TriangleAlert)
                    .size(px(14.))
                    .text_color(theme::modified(cx)),
            )
            .child(div().flex_1().child(text))
            .child(
                Button::new("disk-primary")
                    .xsmall()
                    .primary()
                    .label(primary)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if deleted {
                            this.close_tab(ix, window, cx);
                        } else {
                            this.reload_from_disk(ix, window, cx);
                        }
                    })),
            )
            .child(
                Button::new("disk-keep")
                    .xsmall()
                    .ghost()
                    .label("Keep mine")
                    .on_click(cx.listener(move |this, _, _, cx| this.keep_mine(ix, cx))),
            )
            .into_any_element()
    }

    fn render_content(&self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let tab = &self.tabs[ix];
        match &tab.content {
            Content::Loading => empty_text("Loading…", cx),
            Content::Notice(text) => empty_text(text.clone(), cx),
            Content::Image(path) => div()
                .size_full()
                .p_4()
                .flex()
                .items_center()
                .justify_center()
                .child(
                    img(ImageSource::from(path.clone()))
                        .max_w_full()
                        .max_h_full()
                        .object_fit(ObjectFit::Contain),
                )
                .into_any_element(),
            Content::Text(doc) => {
                let border = theme::hairline(cx);
                let editor = div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .child(Editor::new(&doc.state).size_full().bordered(false))
                    .into_any_element();
                let Some(md) = &doc.markdown else {
                    return v_flex()
                        .size_full()
                        .child(self.render_path_bar(ix, None, cx))
                        .when_some(doc.disk.as_ref(), |d, n| {
                            d.child(self.render_disk_bar(ix, n, cx))
                        })
                        .child(editor)
                        .into_any_element();
                };
                let preview = self.render_preview(tab, md, cx);
                let mode = md.mode;
                let body = h_flex()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .when(mode.shows_editor(), |d| d.child(editor))
                    .when(mode == MdMode::Split, |d| {
                        d.child(div().w(px(1.)).h_full().flex_none().bg(border))
                    })
                    .when(mode.shows_preview(), |d| d.child(preview));
                v_flex()
                    .size_full()
                    .child(self.render_path_bar(ix, Some(mode), cx))
                    .when_some(doc.disk.as_ref(), |d, n| {
                        d.child(self.render_disk_bar(ix, n, cx))
                    })
                    .child(body)
                    .into_any_element()
            }
        }
    }

    fn render_preview(&self, tab: &Tab, md: &MdView, cx: &mut Context<Self>) -> AnyElement {
        let workdir = self.workdir(cx);
        let doc_path = tab.path.clone();
        let doc_path2 = tab.path.clone();
        let pane = cx.entity().downgrade();
        let view = TextView::markdown(("md-preview", tab.id), md.preview.clone())
            .selectable(true)
            .scrollable(true)
            .size_full()
            .image_source(move |uri| {
                match markdown::resolve_image(&workdir, &doc_path, uri.as_ref()) {
                    Some(path) => ImageSource::from(path),
                    None => ImageSource::from(uri.clone()),
                }
            })
            .on_link_click(move |href, _, window, cx| {
                let href = href.to_string();
                let doc = doc_path2.clone();
                if let Some(pane) = pane.upgrade() {
                    pane.update(cx, |p, cx| p.open_link(&doc, &href, window, cx));
                }
            });
        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .pl(px(28.))
            .pr(px(20.))
            .pt_4()
            // A comfortable reading width on wide windows.
            .child(div().size_full().max_w(px(860.)).child(view))
            .into_any_element()
    }

    fn render_editor_area(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let body = match self.active {
            Some(ix) if ix < self.tabs.len() => self.render_content(ix, cx),
            _ => {
                let muted = cx.theme().muted_foreground;
                crate::ui::empty_state(IconName::Files, "No file open", None, cx)
                    .child(
                        h_flex()
                            .gap_1()
                            .text_xs()
                            .text_color(muted)
                            .child("Pick a file in the tree, or press")
                            .child(crate::ui::kbd("⌘P", cx))
                            .child("to find one."),
                    )
                    .into_any_element()
            }
        };
        v_flex()
            .key_context(EDITOR_CONTEXT)
            .size_full()
            .when(!self.tabs.is_empty(), |d| d.child(self.render_tabs(cx)))
            .child(div().flex_1().min_h_0().child(body))
            .into_any_element()
    }
}

fn empty_text(text: impl Into<SharedString>, cx: &App) -> AnyElement {
    div()
        .size_full()
        .p_4()
        .flex()
        .items_center()
        .justify_center()
        .text_sm()
        .text_align(gpui_kit::TextAlign::Center)
        .text_color(cx.theme().muted_foreground)
        .child(text.into())
        .into_any_element()
}

/// Menu label for revealing a file on this platform.
fn reveal_label() -> &'static str {
    if cfg!(target_os = "macos") {
        "Reveal in Finder"
    } else if cfg!(target_os = "windows") {
        "Show in Explorer"
    } else {
        "Show in File Manager"
    }
}

impl Render for FilesPane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.listing_requested {
            self.marks = files::status_marks(&self.repo_view.read(cx).model().status);
            self.reload_listing(cx);
        }
        let tree = self.render_tree(window, cx);
        let editor = self.render_editor_area(cx);
        div()
            .key_context(PANE_CONTEXT)
            .track_focus(&self.focus_handle)
            .size_full()
            .child(
                h_resizable("files-split")
                    .with_state(&self.split)
                    .child(
                        resizable_panel()
                            .size(px(260.))
                            .size_range(px(140.)..px(640.))
                            .child(tree),
                    )
                    .child(resizable_panel().child(editor)),
            )
    }
}
