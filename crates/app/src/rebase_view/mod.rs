//! CONTRACT: the visual interactive rebase editor.
//!
//! * Entry points: [`open`]`(repo: Entity<RepoView>, base: Oid, window, cx)`
//!   rebases the commits in `base..HEAD` (graph menu "Interactive Rebase from
//!   Here…"); [`open_default`]`(repo, window, cx)` picks the base itself
//!   (merge-base with the upstream when HEAD is ahead of it, else with the
//!   default branch; palette / `InteractiveRebase` action). Both defer to the
//!   next frame, so they are safe to call from inside a `RepoView` update.
//! * Shown as a sheet (92 % of the window). Left: the plan, oldest first like
//!   git (toggle for newest first like the graph). Each row: drag handle,
//!   action selector (P R E S F D, same keys as git), short sha, subject,
//!   pushed badge, author, date. Dropped rows are struck through;
//!   squash/fixup rows are indented with a connector to the commit they meld
//!   into; a squash/fixup with nothing before it is flagged. Reword rows get
//!   an inline message editor; squash groups offer an editable combined
//!   message (or git's default). Right: the selected commit (`DiffView` with
//!   `DiffSource::Commit`).
//! * Keys (list focused): ↑/↓ select, ⌥↑/⌥↓ move, p r e s f d set the
//!   action, Enter edits a reword message, ⌘Enter starts.
//! * Warnings: pushed commits (force-push needed) and uncommitted changes
//!   (stash first via `git_core::stash::save`, popped after).
//! * Start runs [`load::execute`] (→ `git_core::rebase::run`) through
//!   `RepoView::run_git_op_outcome` (undoable). Completed: closes + toast.
//!   Stopped (edit): closes; the status bar shows "Rebase paused at <sha> for
//!   editing" with Continue / Abort. Conflicts: lists the files with a
//!   Resolve button (selects the working copy and opens the conflict tool) and Abort.
//! * Pure logic: [`plan`] (model edits, validation, grouping, messages,
//!   conversion to todo items) and [`load`] (git reads and the run), both
//!   unit-tested; an end-to-end test drives the model then the rebase.

pub mod load;
pub mod plan;

use std::cell::Cell;
use std::collections::HashMap;
use std::sync::Arc;

use git_core::Oid;
use git_core::ops::OpOutcome;
use git_core::rebase::TodoAction;
use gpui_kit::component::button::{Button, ButtonGroup, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{InputEvent, Textarea, TextareaState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::resizable::{ResizableState, h_resizable, resizable_panel};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Selectable as _, Sizable as _, WindowExt as _,
    h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, AppContext as _, ClickEvent, Context, Entity, FocusHandle, FontWeight, Hsla,
    InteractiveElement as _, IntoElement, KeyDownEvent, ParentElement as _, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, Task, Window, div, px, relative,
};
use parking_lot::Mutex;

use crate::commit_details::{now_secs, relative_time};
use crate::diff_view::{DiffSource, DiffView};
use crate::icons::IconName;
use crate::repo_view::{GitOp, RepoView, Selection, op_state_name};
use crate::{theme, ui};
use load::{LoadedRange, StashNote};
use plan::{ACTIONS, RebasePlan, RowRole, SquashGroup, action_from_key, action_key, action_label};

const ROW_HEIGHT: f32 = 34.;

/// Opens the editor for the commits in `base..HEAD`.
pub fn open(repo: Entity<RepoView>, base: Oid, window: &mut Window, cx: &mut App) {
    window.defer(cx, move |window, cx| open_now(repo, Some(base), window, cx));
}

/// Opens the editor with the upstream / default-branch merge-base as base.
pub fn open_default(repo: Entity<RepoView>, window: &mut Window, cx: &mut App) {
    window.defer(cx, move |window, cx| open_now(repo, None, window, cx));
}

fn open_now(repo: Entity<RepoView>, base: Option<Oid>, window: &mut Window, cx: &mut App) {
    if let Some(state) = repo.read(cx).model().op_state.as_ref() {
        window.push_notification(
            Notification::warning(format!(
                "A {} is in progress. Continue or abort it first.",
                op_state_name(Some(state))
            ))
            .title("Interactive Rebase"),
            cx,
        );
        return;
    }
    let view = cx.new(|cx| RebaseEditor::new(repo, base, window, cx));
    let focus = view.read(cx).focus.clone();
    let first = Cell::new(true);
    window.open_sheet(cx, move |sheet, window, cx| {
        if first.replace(false) {
            window.focus(&focus, cx);
        }
        let h = (window.viewport_size().height - px(110.)).max(px(300.));
        let title = view.read(cx).title();
        sheet
            .size(relative(0.92))
            .title(title)
            .child(div().h(h).w_full().child(view.clone()))
    });
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Phase {
    Loading,
    Failed(String),
    Editing,
    Running,
    Conflicts(Vec<String>),
}

/// A row being dragged by its handle.
#[derive(Clone)]
struct DraggedRow {
    row: usize,
    label: SharedString,
}

impl Render for DraggedRow {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_2()
            .py_1()
            .rounded_md()
            .text_sm()
            .bg(cx.theme().popover)
            .text_color(cx.theme().popover_foreground)
            .border_1()
            .border_color(cx.theme().border)
            .child(self.label.clone())
    }
}

pub struct RebaseEditor {
    repo: Entity<RepoView>,
    base: Option<Oid>,
    /// How the base was chosen ("upstream origin/x"), for `open_default`.
    base_reason: Option<String>,
    range: Option<LoadedRange>,
    plan: RebasePlan,
    phase: Phase,
    newest_first: bool,
    selected: Option<Oid>,
    stash_first: bool,
    reword_inputs: HashMap<Oid, Entity<TextareaState>>,
    squash_inputs: HashMap<Oid, Entity<TextareaState>>,
    diff: Entity<DiffView>,
    split: Entity<ResizableState>,
    focus: FocusHandle,
    now: i64,
    _subs: Vec<Subscription>,
    _task: Task<()>,
}

impl RebaseEditor {
    fn new(
        repo: Entity<RepoView>,
        base: Option<Oid>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let diff = cx.new(|cx| DiffView::new(repo.clone(), window, cx));
        let git = repo.read(cx).repo().clone();
        let wanted = base.clone();
        let work = cx.background_spawn(async move {
            let (base, why) = match wanted {
                Some(b) => (b, None),
                None => {
                    let (b, why) = load::default_base(&git)?;
                    (b, Some(why))
                }
            };
            load::load_range(&git, &base).map(|r| (r, why))
        });
        let task = cx.spawn(async move |this, cx| {
            let result = work.await;
            this.update(cx, |this, cx| this.loaded(result, cx)).ok();
        });
        Self {
            repo,
            base,
            base_reason: None,
            range: None,
            plan: RebasePlan::new(Vec::new()),
            phase: Phase::Loading,
            newest_first: false,
            selected: None,
            stash_first: true,
            reword_inputs: HashMap::new(),
            squash_inputs: HashMap::new(),
            diff,
            split: cx.new(|_| ResizableState::default()),
            focus: cx.focus_handle(),
            now: now_secs(),
            _subs: Vec::new(),
            _task: task,
        }
    }

    fn loaded(
        &mut self,
        result: git_core::Result<(LoadedRange, Option<String>)>,
        cx: &mut Context<Self>,
    ) {
        match result {
            Ok((range, why)) if range.commits.is_empty() => {
                self.base = Some(range.base.clone());
                self.base_reason = why;
                self.phase = Phase::Failed(format!(
                    "There are no commits after {} to rebase.",
                    range.base.short()
                ));
                self.range = Some(range);
            }
            Ok((range, why)) => {
                self.base = Some(range.base.clone());
                self.base_reason = why;
                self.plan = RebasePlan::new(range.commits.clone());
                self.range = Some(range);
                self.phase = Phase::Editing;
                let first = plan::display_to_row(0, self.plan.len(), self.newest_first);
                self.select_row(first, cx);
            }
            Err(e) => {
                self.phase = Phase::Failed(match e.stderr() {
                    Some(s) if !s.trim().is_empty() => s.trim().to_string(),
                    _ => e.to_string(),
                })
            }
        }
        cx.notify();
    }

    fn title(&self) -> String {
        let n = self.plan.len();
        match &self.range {
            Some(r) if !self.plan.is_empty() => format!(
                "Interactive Rebase — {n} commit{} of {}",
                if n == 1 { "" } else { "s" },
                r.branch.as_deref().unwrap_or("detached HEAD")
            ),
            _ => "Interactive Rebase".into(),
        }
    }

    // ------------------------------------------------------------- selection

    fn selected_row(&self) -> Option<usize> {
        self.selected.as_ref().and_then(|o| self.plan.index_of(o))
    }

    fn select_row(&mut self, row: usize, cx: &mut Context<Self>) {
        let Some(oid) = self.plan.rows().get(row).map(|r| r.commit.oid.clone()) else {
            return;
        };
        if self.selected.as_ref() != Some(&oid) {
            self.selected = Some(oid.clone());
            self.diff.update(cx, |d, cx| {
                d.set_source(Some(DiffSource::Commit { oid, path: None }), cx)
            });
        }
        cx.notify();
    }

    /// Moves the selection by `delta` display positions.
    fn select_visual(&mut self, delta: isize, cx: &mut Context<Self>) {
        let n = self.plan.len();
        if n == 0 {
            return;
        }
        let cur = self
            .selected_row()
            .map(|r| plan::row_to_display(r, n, self.newest_first) as isize)
            .unwrap_or(-1);
        let next = (cur + delta).clamp(0, n as isize - 1) as usize;
        self.select_row(plan::display_to_row(next, n, self.newest_first), cx);
    }

    // ------------------------------------------------------------- edits

    fn editable(&self) -> bool {
        self.phase == Phase::Editing
    }

    fn set_action(&mut self, row: usize, action: TodoAction, cx: &mut Context<Self>) {
        if !self.editable() {
            return;
        }
        self.plan.set_action(row, action);
        cx.notify();
    }

    fn move_selected_visual(&mut self, delta: isize, cx: &mut Context<Self>) {
        if !self.editable() {
            return;
        }
        if let Some(row) = self.selected_row() {
            self.plan
                .move_by(row, plan::visual_delta(delta, self.newest_first));
            cx.notify();
        }
    }

    fn drop_row(&mut self, from: usize, to: usize, cx: &mut Context<Self>) {
        if !self.editable() {
            return;
        }
        let at = self.plan.move_row(from, to);
        self.select_row(at, cx);
    }

    fn reset(&mut self, cx: &mut Context<Self>) {
        self.plan.reset();
        self.reword_inputs.clear();
        self.squash_inputs.clear();
        cx.notify();
    }

    fn edit_combined_message(&mut self, group: &SquashGroup, custom: bool, cx: &mut Context<Self>) {
        let head_oid = self.plan.rows()[group.head].commit.oid.clone();
        self.squash_inputs.remove(&head_oid);
        let msg = custom.then(|| self.plan.default_combined_message(group));
        self.plan.set_squash_message(group.head, msg);
        cx.notify();
    }

    /// Creates the inline editors the plan currently needs.
    fn ensure_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rows = self.plan.rows().to_vec();
        for r in rows.iter().filter(|r| r.action == TodoAction::Reword) {
            if self.reword_inputs.contains_key(&r.commit.oid) {
                continue;
            }
            let text = r.reword.clone().unwrap_or_else(|| r.commit.message.clone());
            let input = cx.new(|cx| {
                TextareaState::new(window, cx)
                    .auto_grow(2, 12)
                    .default_value(text)
            });
            let oid = r.commit.oid.clone();
            self._subs.push(cx.subscribe_in(
                &input,
                window,
                move |this, state, ev: &InputEvent, _, cx| {
                    if matches!(ev, InputEvent::Change)
                        && let Some(row) = this.plan.index_of(&oid)
                    {
                        let value = state.read(cx).value().to_string();
                        this.plan.set_reword_message(row, value);
                        cx.notify();
                    }
                },
            ));
            self.reword_inputs.insert(r.commit.oid.clone(), input);
        }
        for g in self.plan.groups() {
            let Some(text) = self.plan.squash_message(g.head).cloned() else {
                continue;
            };
            let head_oid = rows[g.head].commit.oid.clone();
            if self.squash_inputs.contains_key(&head_oid) {
                continue;
            }
            let input = cx.new(|cx| {
                TextareaState::new(window, cx)
                    .auto_grow(3, 14)
                    .default_value(text)
            });
            let oid = head_oid.clone();
            self._subs.push(cx.subscribe_in(
                &input,
                window,
                move |this, state, ev: &InputEvent, _, cx| {
                    if matches!(ev, InputEvent::Change)
                        && let Some(head) = this.plan.index_of(&oid)
                    {
                        let value = state.read(cx).value().to_string();
                        this.plan.set_squash_message(head, Some(value));
                        cx.notify();
                    }
                },
            ));
            self.squash_inputs.insert(head_oid, input);
        }
    }

    // ------------------------------------------------------------- keys

    fn on_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if !self.focus.is_focused(window) || !self.editable() {
            return;
        }
        let ks = &ev.keystroke;
        let m = &ks.modifiers;
        match (ks.key.as_str(), m.alt, m.platform || m.control || m.shift) {
            ("up", false, false) => self.select_visual(-1, cx),
            ("down", false, false) => self.select_visual(1, cx),
            ("up", true, false) => self.move_selected_visual(-1, cx),
            ("down", true, false) => self.move_selected_visual(1, cx),
            ("enter", false, true) if crate::ui::secondary_held(m) && !m.shift => {
                self.start(window, cx)
            }
            ("enter", false, false) => {
                let input = self
                    .selected
                    .as_ref()
                    .and_then(|o| self.reword_inputs.get(o))
                    .cloned();
                match input {
                    Some(i) => i.update(cx, |i, cx| i.focus(window, cx)),
                    None => return,
                }
            }
            (key, false, false) => {
                let (Some(action), Some(row)) = (action_from_key(key), self.selected_row()) else {
                    return;
                };
                self.set_action(row, action, cx);
            }
            _ => return,
        }
        cx.stop_propagation();
    }

    // ------------------------------------------------------------- run

    fn start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.editable() || !self.plan.can_start() {
            return;
        }
        let Some(base) = self.base.clone() else {
            return;
        };
        let (items, messages) = self.plan.to_todo();
        let stash = self.stash_first && self.range.as_ref().is_some_and(|r| r.dirty);
        let note = Arc::new(Mutex::new(StashNote::None));
        let note_out = note.clone();
        let label = format!(
            "Interactive rebase onto {} ({})",
            base.short(),
            self.plan.summary()
        );
        self.phase = Phase::Running;
        cx.notify();
        let task = self.repo.update(cx, |rv, cx| {
            rv.run_git_op_outcome(
                GitOp::undoable(label),
                move |ctx| {
                    let (outcome, n) = load::execute(&ctx.repo, &base, &items, &messages, stash)?;
                    *note_out.lock() = n;
                    Ok(outcome)
                },
                window,
                cx,
            )
        });
        self._task = cx.spawn_in(window, async move |this, cx| {
            let outcome = task.await;
            let note = *note.lock();
            this.update_in(cx, |this, window, cx| {
                this.finished(outcome, note, window, cx)
            })
            .ok();
        });
    }

    fn finished(
        &mut self,
        outcome: Option<OpOutcome>,
        note: StashNote,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(text) = note.text() {
            window.push_notification(Notification::info(text).title("Local changes"), cx);
        }
        match outcome {
            // The error was already shown by `run_git_op`.
            None => self.phase = Phase::Editing,
            Some(OpOutcome::Completed) => {
                window.close_sheet(cx);
                window.push_notification(
                    Notification::success(format!("Rebased: {}.", self.plan.summary()))
                        .title("Interactive Rebase"),
                    cx,
                );
            }
            // The status bar now shows the paused rebase with Continue / Abort.
            Some(OpOutcome::Stopped { .. }) => window.close_sheet(cx),
            Some(OpOutcome::Conflicts(paths)) => self.phase = Phase::Conflicts(paths),
        }
        cx.notify();
    }

    fn resolve(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.close_sheet(cx);
        self.repo
            .update(cx, |rv, cx| rv.select(Selection::WorkingCopy, cx));
        crate::conflict_view::open(self.repo.clone(), None, window, cx);
    }

    fn abort(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.close_sheet(cx);
        self.repo
            .update(cx, |rv, cx| rv.abort_operation(window, cx));
    }

    // ------------------------------------------------------------- render

    fn action_color(action: TodoAction, cx: &App) -> Hsla {
        match action {
            TodoAction::Pick => cx.theme().muted_foreground,
            TodoAction::Reword => theme::added(cx),
            TodoAction::Edit => theme::modified(cx),
            TodoAction::Squash | TodoAction::Fixup => theme::conflict(cx),
            TodoAction::Drop => theme::removed(cx),
        }
    }

    fn action_icon(action: TodoAction) -> IconName {
        match action {
            TodoAction::Pick => IconName::Check,
            TodoAction::Reword => IconName::Pencil,
            TodoAction::Edit => IconName::Pause,
            TodoAction::Squash => IconName::Combine,
            TodoAction::Fixup => IconName::Merge,
            TodoAction::Drop => IconName::Trash,
        }
    }

    /// The action chip: icon + word in the action's colour, opening a menu
    /// of all six actions (each with its icon and git's key).
    fn action_picker(&self, row: usize, action: TodoAction, cx: &mut Context<Self>) -> AnyElement {
        let color = Self::action_color(action, cx);
        let this = cx.entity().downgrade();
        let editable = self.editable();
        let colors: Vec<Hsla> = ACTIONS.iter().map(|&a| Self::action_color(a, cx)).collect();
        let muted = cx.theme().muted_foreground;
        Button::new(("rebase-action", row))
            .xsmall()
            .outline()
            .w(px(92.))
            .disabled(!editable)
            .icon(Icon::new(Self::action_icon(action)).text_color(color))
            .label(action_label(action))
            .dropdown_caret(true)
            .tooltip("Action   p r e s f d")
            .dropdown_menu(move |mut menu, _, _| {
                for (i, &a) in ACTIONS.iter().enumerate() {
                    let t = this.clone();
                    let c = colors[i];
                    menu = menu.item(
                        PopupMenuItem::element(move |_, _| {
                            h_flex()
                                .w(px(150.))
                                .gap_2()
                                .child(Icon::new(Self::action_icon(a)).size(px(14.)).text_color(c))
                                .child(div().flex_1().child(action_label(a)))
                                .child(div().text_xs().text_color(muted).child(action_key(a)))
                        })
                        .checked(a == action)
                        .on_click(move |_, window, cx| {
                            t.update(cx, |this, cx| {
                                window.focus(&this.focus, cx);
                                this.select_row(row, cx);
                                this.set_action(row, a, cx);
                            })
                            .ok();
                        }),
                    );
                }
                menu
            })
            .into_any_element()
    }

    fn render_row(&self, row: usize, role: RowRole, cx: &mut Context<Self>) -> AnyElement {
        let r = &self.plan.rows()[row];
        let selector = self.action_picker(row, r.action, cx);
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let selected = self.selected.as_ref() == Some(&r.commit.oid);
        let dropped = r.action == TodoAction::Drop;
        let hover = theme.list_hover;
        let accent = theme::accent(cx);
        let (indent, connector) = match role {
            RowRole::Attached { .. } if self.newest_first => (18., "┌"),
            RowRole::Attached { .. } => (18., "└"),
            RowRole::Orphan => (18., "⚠"),
            _ => (0., ""),
        };
        let editable = self.editable();

        let handle = div()
            .id(("rebase-drag", row))
            .size(px(18.))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded_sm()
            .text_color(muted)
            .when(editable, |d| d.cursor_grab().hover(|s| s.bg(hover)))
            .child(Icon::new(IconName::GripVertical).size(px(14.)))
            .when(editable, |d| {
                d.on_drag(
                    DraggedRow {
                        row,
                        label: format!("{} {}", r.commit.oid.short(), r.commit.subject).into(),
                    },
                    |d, _, _, cx| cx.new(|_| d.clone()),
                )
            });

        let subject = div()
            .flex_1()
            .min_w_0()
            .truncate()
            .when(dropped, |d| d.line_through().text_color(muted))
            .child(r.commit.subject.clone());

        h_flex()
            .id(("rebase-row", row))
            .relative()
            .h(px(ROW_HEIGHT))
            .pl_2()
            .pr(theme::PAD_X)
            .gap_2()
            .text_sm()
            .border_b_1()
            .border_color(theme.border.opacity(0.6))
            .when(selected, |d| d.bg(theme.list_active))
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
            .child(handle)
            .when(indent > 0., |d| {
                d.child(
                    div()
                        .w(px(indent))
                        .flex_none()
                        .text_color(if role == RowRole::Orphan {
                            theme::conflict(cx)
                        } else {
                            muted
                        })
                        .child(connector),
                )
            })
            .child(selector)
            .child(
                div()
                    .flex_none()
                    .font_family(theme.mono_font_family.clone())
                    .text_xs()
                    .text_color(muted)
                    .when(dropped, |d| d.line_through())
                    .child(r.commit.oid.short().to_string()),
            )
            .child(subject)
            .when(r.commit.pushed, |d| {
                d.child(
                    h_flex()
                        .flex_none()
                        .gap_1()
                        .px_1()
                        .rounded(theme::CHIP_RADIUS)
                        .bg(theme::ahead(cx).opacity(0.12))
                        .text_xs()
                        .text_color(theme::ahead(cx))
                        .child(Icon::new(IconName::CloudUpload).size(px(12.)))
                        .child("pushed"),
                )
            })
            .when(role == RowRole::Orphan, |d| {
                d.child(
                    div()
                        .flex_none()
                        .text_xs()
                        .text_color(theme::conflict(cx))
                        .child("⚠ nothing to meld into"),
                )
            })
            .child(
                div()
                    .w(px(110.))
                    .flex_none()
                    .truncate()
                    .text_xs()
                    .text_color(muted)
                    .child(r.commit.author.clone()),
            )
            .child(
                div()
                    .w(px(96.))
                    .flex_none()
                    .whitespace_nowrap()
                    .truncate()
                    .text_right()
                    .text_xs()
                    .text_color(muted)
                    .child(relative_time(r.commit.time, self.now)),
            )
            .when(dropped, |d| d.opacity(0.6))
            .drag_over::<DraggedRow>(|s, _, _, cx| {
                s.border_t_2().border_color(cx.theme().drag_border)
            })
            .on_drop(cx.listener(move |this, d: &DraggedRow, _, cx| this.drop_row(d.row, row, cx)))
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                window.focus(&this.focus, cx);
                this.select_row(row, cx);
            }))
            .into_any_element()
    }

    fn render_reword_editor(&self, row: usize, cx: &mut Context<Self>) -> Option<AnyElement> {
        let r = &self.plan.rows()[row];
        let input = self.reword_inputs.get(&r.commit.oid)?;
        Some(
            v_flex()
                .pl(px(36.))
                .pr(theme::PAD_X)
                .py_2()
                .gap_1()
                .border_b_1()
                .border_color(cx.theme().border)
                .child(
                    div()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(format!("New message for {}", r.commit.oid.short())),
                )
                .child(Textarea::new(input).aria_label("Commit message").small())
                .into_any_element(),
        )
    }

    fn render_squash_editor(&self, group: &SquashGroup, cx: &mut Context<Self>) -> AnyElement {
        let head = &self.plan.rows()[group.head];
        let muted = cx.theme().muted_foreground;
        let custom = self.plan.squash_message(group.head).is_some();
        let input = self.squash_inputs.get(&head.commit.oid).cloned();
        let n = group.members.len() + 1;
        let g = group.clone();
        let toggle = Button::new(("squash-msg", group.head))
            .xsmall()
            .ghost()
            .disabled(!self.editable())
            .label(if custom {
                "Use git's default"
            } else {
                "Edit combined message"
            })
            .on_click(
                cx.listener(move |this, _, _, cx| this.edit_combined_message(&g, !custom, cx)),
            );
        let mut block = v_flex()
            .pl(px(36.))
            .pr(theme::PAD_X)
            .py_2()
            .gap_1()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(
                h_flex()
                    .gap_2()
                    .text_xs()
                    .text_color(muted)
                    .child(format!(
                        "Message of the {n} commits squashed into {}",
                        head.commit.oid.short()
                    ))
                    .child(div().flex_1())
                    .child(toggle),
            );
        block = match (custom, input) {
            (true, Some(input)) => block.child(Textarea::new(&input).aria_label("Commit message").small()),
            _ => block.child(
                div()
                    .text_xs()
                    .text_color(muted)
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .text_ellipsis()
                    .child(format!(
                        "git's default: {}",
                        self.plan
                            .default_combined_message(group)
                            .lines()
                            .filter(|l| !l.trim().is_empty())
                            .collect::<Vec<_>>()
                            .join(" · ")
                    )),
            ),
        };
        block.into_any_element()
    }

    fn render_list(&self, cx: &mut Context<Self>) -> AnyElement {
        let n = self.plan.len();
        let roles = self.plan.roles();
        // The bottom-most displayed row of each group carries its message editor.
        let mut group_bottom: HashMap<usize, SquashGroup> = HashMap::new();
        for g in self.plan.groups() {
            if !g.has_squash(self.plan.rows()) {
                continue;
            }
            let bottom = if self.newest_first {
                g.head
            } else {
                *g.members.last().unwrap_or(&g.head)
            };
            group_bottom.insert(bottom, g);
        }
        let mut children: Vec<AnyElement> = Vec::with_capacity(n * 2);
        for ix in 0..n {
            let row = plan::display_to_row(ix, n, self.newest_first);
            children.push(self.render_row(row, roles[row], cx));
            if self.plan.rows()[row].action == TodoAction::Reword
                && let Some(editor) = self.render_reword_editor(row, cx)
            {
                children.push(editor);
            }
            if let Some(g) = group_bottom.get(&row) {
                children.push(self.render_squash_editor(g, cx));
            }
        }
        div()
            .id("rebase-list")
            .size_full()
            .overflow_y_scroll()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            .children(children)
            .into_any_element()
    }

    fn render_preview(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let Some(r) = self.selected_row().map(|i| &self.plan.rows()[i]) else {
            return div().size_full().into_any_element();
        };
        let row = self.selected_row().unwrap_or(0);
        let group_note = self.plan.group_of(row).map(|g| {
            if g.head == row {
                format!(
                    "{} commit{} will be melded into this one",
                    g.members.len(),
                    if g.members.len() == 1 { "" } else { "s" }
                )
            } else {
                format!(
                    "Will be melded into {}",
                    self.plan.rows()[g.head].commit.oid.short()
                )
            }
        });
        let body = r
            .commit
            .message
            .split_once("\n\n")
            .map(|(_, b)| b.trim().to_string())
            .unwrap_or_default();
        v_flex()
            .size_full()
            .child(
                v_flex()
                    .px(theme::PAD_X)
                    .py_2()
                    .gap_1()
                    .bg(theme::surface_side(cx))
                    .border_b_1()
                    .border_color(theme.border)
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(r.commit.subject.clone()),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(
                                div()
                                    .font_family(theme.mono_font_family.clone())
                                    .child(r.commit.oid.short().to_string()),
                            )
                            .child(r.commit.author.clone())
                            .child(relative_time(r.commit.time, self.now))
                            .when_some(group_note, |d, note| {
                                d.child(div().text_color(theme::conflict(cx)).child(note))
                            }),
                    )
                    .when(!body.is_empty(), |d| {
                        d.child(
                            div()
                                .id("rebase-preview-body")
                                .max_h(px(120.))
                                .overflow_y_scroll()
                                .text_xs()
                                .whitespace_normal()
                                .child(body),
                        )
                    }),
            )
            .child(div().flex_1().min_h_0().child(self.diff.clone()))
            .into_any_element()
    }

    fn banner(text: impl Into<SharedString>, color: Hsla, cx: &App) -> gpui_kit::Div {
        h_flex()
            .min_h(px(32.))
            .px(theme::PAD_X)
            .py_1()
            .gap_2()
            .text_sm()
            .bg(color.opacity(0.08))
            .border_b_1()
            .border_color(theme::hairline(cx))
            .child(
                Icon::new(IconName::TriangleAlert)
                    .size(px(14.))
                    .text_color(color)
                    .flex_none(),
            )
            .child(div().flex_1().min_w_0().child(text.into()))
    }

    fn render_banners(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut out = Vec::new();
        let Some(range) = &self.range else {
            return out;
        };
        let pushed = self.plan.rows().iter().filter(|r| r.commit.pushed).count();
        if pushed > 0 {
            let to = if range.pushed_to.is_empty() {
                String::new()
            } else {
                format!(" (on {})", range.pushed_to.join(", "))
            };
            let rewritten = self.plan.rewritten_pushed();
            let text = if rewritten > 0 {
                format!(
                    "{pushed} of these commits were pushed{to}; this plan rewrites {rewritten} of them, so you'll need to force-push."
                )
            } else {
                format!(
                    "{pushed} of these commits were pushed{to}. Rewriting them means you'll need to force-push."
                )
            };
            out.push(Self::banner(text, theme::modified(cx), cx).into_any_element());
        }
        if range.dirty {
            let checked = self.stash_first;
            out.push(
                Self::banner(
                    "You have uncommitted changes to tracked files; git won't rebase over them.",
                    theme::modified(cx),
                    cx,
                )
                .child(
                    Checkbox::new("rebase-stash")
                        .label("Stash them first and re-apply after")
                        .checked(checked)
                        .on_click(cx.listener(|this, v: &bool, _, cx| {
                            this.stash_first = *v;
                            cx.notify();
                        })),
                )
                .into_any_element(),
            );
        }
        for p in self.plan.problems() {
            out.push(
                Self::banner(p.text(self.plan.rows()), theme::conflict(cx), cx).into_any_element(),
            );
        }
        out
    }

    fn render_toolbar(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let base_text = match (&self.range, &self.base_reason) {
            (Some(r), why) => format!(
                "Onto {} “{}”{}",
                r.base.short(),
                r.base_subject,
                why.as_ref()
                    .map(|w| format!(" — merge-base with {w}"))
                    .unwrap_or_default()
            ),
            _ => String::new(),
        };
        let newest = self.newest_first;
        h_flex()
            .h(theme::HEADER_H)
            .flex_none()
            .px(theme::PAD_X)
            .gap_2()
            .bg(theme::surface_chrome(cx))
            .border_b_1()
            .border_color(theme.border)
            .child(
                Icon::new(IconName::GitCommitHorizontal)
                    .size(px(14.))
                    .text_color(theme.muted_foreground)
                    .flex_none(),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child(base_text),
            )
            .child(
                ButtonGroup::new("rebase-order")
                    .xsmall()
                    .outline()
                    .child(
                        Button::new("oldest")
                            .icon(IconName::ArrowDown)
                            .label("Oldest first")
                            .selected(!newest),
                    )
                    .child(
                        Button::new("newest")
                            .icon(IconName::ArrowUp)
                            .label("Newest first")
                            .selected(newest),
                    )
                    .on_click(cx.listener(|this, ixs: &Vec<usize>, _, cx| {
                        this.newest_first = ixs.first() == Some(&1);
                        cx.notify();
                    })),
            )
            .child(
                Button::new("rebase-reset")
                    .xsmall()
                    .ghost()
                    .icon(IconName::RotateCcw)
                    .label("Reset")
                    .tooltip("Back to the original plan")
                    .disabled(!self.editable() || self.plan.is_unchanged())
                    .on_click(cx.listener(|this, _, _, cx| this.reset(cx))),
            )
            .into_any_element()
    }

    fn render_footer(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let running = self.phase == Phase::Running;
        let can = self.editable() && self.plan.can_start();
        let muted = theme.muted_foreground;
        let hint = |keys: &'static str, what: &'static str| {
            h_flex()
                .gap_1()
                .child(ui::kbd(keys, cx))
                .child(div().text_xs().text_color(muted).child(what))
        };
        h_flex()
            .h(px(52.))
            .flex_none()
            .px(theme::PAD_X)
            .gap_2()
            .bg(theme::surface_chrome(cx))
            .border_t_1()
            .border_color(theme.border)
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_0p5()
                    .child(div().text_sm().truncate().child(self.plan.summary()))
                    .child(
                        h_flex()
                            .gap_3()
                            .overflow_hidden()
                            .child(hint("p r e s f d", "action"))
                            .child(hint("⌥↑ ⌥↓", "move (or drag the handle)"))
                            .child(hint("⌘↩", "start")),
                    ),
            )
            .child(
                Button::new("rebase-cancel")
                    .label("Cancel")
                    .disabled(running)
                    .on_click(|_, window, cx| window.close_sheet(cx)),
            )
            .child(
                Button::new("rebase-start")
                    .primary()
                    .icon(IconName::GitBranch)
                    .label(if running {
                        "Rebasing…"
                    } else {
                        "Start Rebase"
                    })
                    .loading(running)
                    .disabled(!can)
                    .on_click(cx.listener(|this, _, window, cx| this.start(window, cx))),
            )
            .into_any_element()
    }

    fn render_conflicts(&self, paths: &[String], cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let color = theme::conflict(cx);
        let border = theme.border;
        let state = ui::empty_state(
            IconName::GitMergeConflict,
            format!(
                "The rebase stopped with conflicts in {} file{}",
                paths.len(),
                if paths.len() == 1 { "" } else { "s" }
            ),
            Some("Resolve them in the conflict tool, then Continue from the status bar. Or abort to go back to where you were.".into()),
            cx,
        );
        state
            .child(
                v_flex()
                    .id("rebase-conflicts")
                    .w(px(420.))
                    .max_h(px(220.))
                    .mt_2()
                    .py_1()
                    .rounded_md()
                    .border_1()
                    .border_color(border)
                    .overflow_y_scroll()
                    .children(paths.iter().map(|p| {
                        h_flex()
                            .h(theme::ROW_H)
                            .px(theme::PAD_X)
                            .gap_2()
                            .text_sm()
                            .child(
                                div()
                                    .size(px(16.))
                                    .flex_none()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded(theme::CHIP_RADIUS)
                                    .bg(color.opacity(0.16))
                                    .text_xs()
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(color)
                                    .child("U"),
                            )
                            .child(div().min_w_0().truncate().child(p.clone()))
                    })),
            )
            .child(
                h_flex()
                    .pt_2()
                    .gap_2()
                    .child(
                        Button::new("rebase-abort")
                            .danger()
                            .label("Abort Rebase…")
                            .on_click(cx.listener(|this, _, window, cx| this.abort(window, cx))),
                    )
                    .child(
                        Button::new("rebase-resolve")
                            .primary()
                            .icon(IconName::GitMergeConflict)
                            .label("Resolve Conflicts")
                            .on_click(cx.listener(|this, _, window, cx| this.resolve(window, cx))),
                    ),
            )
            .into_any_element()
    }
}

impl Render for RebaseEditor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        match self.phase.clone() {
            Phase::Loading => {
                return div()
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_sm()
                    .text_color(muted)
                    .child("Loading commits…")
                    .into_any_element();
            }
            Phase::Failed(e) => {
                return ui::empty_state(
                    IconName::TriangleAlert,
                    "Can't start an interactive rebase",
                    Some(e.into()),
                    cx,
                )
                .child(
                    Button::new("rebase-close")
                        .label("Close")
                        .on_click(|_, window, cx| window.close_sheet(cx)),
                )
                .into_any_element();
            }
            Phase::Conflicts(paths) => return self.render_conflicts(&paths, cx),
            Phase::Editing | Phase::Running => {}
        }
        self.ensure_inputs(window, cx);
        let banners = self.render_banners(cx);
        let toolbar = self.render_toolbar(cx);
        let list = self.render_list(cx);
        let preview = self.render_preview(cx);
        let footer = self.render_footer(cx);
        v_flex()
            .size_full()
            .children(banners)
            .child(toolbar)
            .child(
                div().flex_1().min_h_0().child(
                    h_resizable("rebase-split")
                        .with_state(&self.split)
                        .child(
                            resizable_panel()
                                .size(px(640.))
                                .size_range(px(420.)..px(1400.))
                                .child(list),
                        )
                        .child(
                            resizable_panel()
                                .size_range(px(260.)..gpui_kit::Pixels::MAX)
                                .child(preview),
                        ),
                ),
            )
            .child(footer)
            .into_any_element()
    }
}
