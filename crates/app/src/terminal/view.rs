//! `TerminalView`: one terminal tab (focus, keys, mouse, clipboard) and the
//! `TerminalElement` that paints its grid.
//!
//! Painting: the element asks [`Frame::build`] for styled runs, shapes one
//! string per run and places it at `column × cell width`, with base glyphs
//! snapped to cells (combining marks stay stacked on their base), so a
//! fallback glyph with a different advance never shifts the rest of the line.
//!
//! Text input: the element registers a [`TerminalInputHandler`] during
//! paint, so the platform input system (IME, dead keys, press-and-hold,
//! Thai layouts) delivers text to the view. Which keys the key handler
//! sends itself is decided by [`ime::route_key`] (rule in `ime.rs`);
//! preedit text is drawn at the cursor, underlined, and sent only when
//! committed.

use std::ops::Range;
use std::sync::Arc;
use std::time::{Duration, Instant};

use alacritty_terminal::grid::Scroll;
use alacritty_terminal::index::{Column, Line, Point as GridPoint, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::term::TermMode;
use alacritty_terminal::vte::ansi::{CursorShape, Rgb};
use futures::StreamExt as _;
use futures::channel::mpsc;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, Bounds, ClipboardItem, Context, CursorStyle, Element, ElementId, Entity, EventEmitter,
    ExternalPaths, FocusHandle, Focusable, Font, FontStyle, FontWeight, GlobalElementId, Hsla,
    InputHandler, InteractiveElement as _, IntoElement, KeyDownEvent, LayoutId, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, PaintQuad, ParentElement as _, Pixels, Point,
    Render, ScrollEvent, ShapedLine, SharedString, StrikethroughStyle, Style, Styled as _, Task,
    TextAlign, TextRun, UTF16Selection, UnderlineStyle, Window, div, fill, outline, point, px,
    relative, size,
};

use super::agent_events::AgentSignal;
use super::cells::{Frame, Palette, mix};
use super::ime::{self, Edit, ImeState, KeyRoute};
use super::keys::KeyMode;
use super::session::{TerminalSession, rgb_from_hsla};
use super::status::{AgentState, TabStatus};
use super::{ClearTerminal, TerminalCopy, TerminalPaste};

/// Space around the grid.
const PADDING: f32 = 4.0;

/// Emitted when what a tab label shows may have changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TerminalViewEvent {
    StatusChanged,
}

/// Look and behaviour taken from the terminal settings.
#[derive(Debug, Clone, PartialEq)]
pub struct ViewOptions {
    pub font: Font,
    pub font_size: Pixels,
    pub option_as_meta: bool,
    pub copy_on_select: bool,
    pub cursor_blink: bool,
}

/// How long the cursor stays on (and off) while blinking.
const BLINK: Duration = Duration::from_millis(530);

/// Cell geometry of the last painted frame (for mouse hit-testing).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GridLayout {
    pub origin: Point<Pixels>,
    pub cell_width: f32,
    pub line_height: f32,
    pub cols: usize,
    pub rows: usize,
}

/// Viewport cell under a pixel offset from the grid origin, and which half
/// of the cell it is in.
pub fn cell_at(x: f32, y: f32, layout: &GridLayout) -> (usize, usize, Side) {
    let max_col = layout.cols.saturating_sub(1);
    let max_row = layout.rows.saturating_sub(1);
    let fx = (x / layout.cell_width).max(0.0);
    let col = (fx.floor() as usize).min(max_col);
    let row = ((y / layout.line_height).max(0.0).floor() as usize).min(max_row);
    let side = if x < 0.0 {
        Side::Left
    } else if fx.floor() as usize > max_col || fx.fract() >= 0.5 {
        Side::Right
    } else {
        Side::Left
    };
    (row, col, side)
}

pub struct TerminalView {
    session: Arc<TerminalSession>,
    focus_handle: FocusHandle,
    font: Font,
    font_size: Pixels,
    option_as_meta: bool,
    copy_on_select: bool,
    cursor_blink: bool,
    /// Blink phase: the cursor is drawn while true.
    blink_on: bool,
    last_blink_reset: Instant,
    agent: AgentState,
    palette: Palette,
    layout: Option<GridLayout>,
    /// Viewport (line, column) of the terminal cursor in the last frame.
    caret: Option<(usize, usize)>,
    /// IME composition and recently committed text.
    ime: ImeState,
    selecting: bool,
    scroll_remainder: f32,
    last_status: Option<TabStatus>,
    _wake_task: Task<()>,
    _blink_task: Task<()>,
}

impl EventEmitter<TerminalViewEvent> for TerminalView {}

impl Focusable for TerminalView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

/// Creates a wake channel to pass to [`TerminalSession::spawn`].
pub fn wake_channel() -> (Arc<dyn Fn() + Send + Sync>, mpsc::UnboundedReceiver<()>) {
    let (tx, rx) = mpsc::unbounded::<()>();
    (
        Arc::new(move || {
            let _ = tx.unbounded_send(());
        }),
        rx,
    )
}

impl TerminalView {
    pub fn new(
        session: Arc<TerminalSession>,
        mut wake: mpsc::UnboundedReceiver<()>,
        options: ViewOptions,
        cx: &mut Context<Self>,
    ) -> Self {
        let wake_task = cx.spawn(async move |this, cx| {
            while wake.next().await.is_some() {
                // About one frame: lets bursts of output coalesce.
                cx.background_executor()
                    .timer(Duration::from_millis(8))
                    .await;
                while wake.try_recv().is_ok() {}
                if this.update(cx, |v, cx| v.on_wake(cx)).is_err() {
                    break;
                }
            }
        });
        let blink_task = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(BLINK).await;
                if this.update(cx, |v, cx| v.blink(cx)).is_err() {
                    break;
                }
            }
        });
        Self {
            session,
            focus_handle: cx.focus_handle(),
            font: options.font,
            font_size: options.font_size,
            option_as_meta: options.option_as_meta,
            copy_on_select: options.copy_on_select,
            cursor_blink: options.cursor_blink,
            blink_on: true,
            last_blink_reset: Instant::now(),
            agent: AgentState::Quiet,
            palette: Palette::dark(),
            layout: None,
            caret: None,
            ime: ImeState::default(),
            selecting: false,
            scroll_remainder: 0.0,
            last_status: None,
            _wake_task: wake_task,
            _blink_task: blink_task,
        }
    }

    /// New settings for an open tab (font, keys, cursor, selection).
    pub fn set_options(&mut self, options: ViewOptions, cx: &mut Context<Self>) {
        self.font = options.font;
        self.font_size = options.font_size;
        self.option_as_meta = options.option_as_meta;
        self.copy_on_select = options.copy_on_select;
        self.cursor_blink = options.cursor_blink;
        self.blink_on = true;
        cx.notify();
    }

    fn blink(&mut self, cx: &mut Context<Self>) {
        // Only the focused, idle cursor blinks; typing shows it steadily.
        let blinking = self.cursor_blink
            && self.session.with_term(|t| t.cursor_style().blinking)
            && self.last_blink_reset.elapsed() >= BLINK;
        let next = !blinking || !self.blink_on;
        if next != self.blink_on {
            self.blink_on = next;
            cx.notify();
        }
    }

    fn reset_blink(&mut self) {
        self.blink_on = true;
        self.last_blink_reset = Instant::now();
    }

    /// Takes what the agent said since the last call and updates the
    /// tab's state; returns the signals for notifications.
    pub fn poll_agent(&mut self, cx: &mut Context<Self>) -> Vec<AgentSignal> {
        let signals = self.session.take_agent_signals();
        for signal in &signals {
            self.agent = match signal {
                AgentSignal::Working => AgentState::Quiet,
                AgentSignal::NeedsYou(_) => AgentState::NeedsYou,
                AgentSignal::Finished(_) => AgentState::Done,
            };
        }
        if !signals.is_empty() {
            self.emit_if_changed(cx);
        }
        signals
    }

    /// True while a program other than an idle shell runs in the tab.
    pub fn has_running_program(&self) -> bool {
        self.session.has_running_program()
    }

    pub fn session(&self) -> &Arc<TerminalSession> {
        &self.session
    }

    /// Status for the tab label.
    pub fn status(&self) -> TabStatus {
        let s = &self.session;
        TabStatus::compute(
            Instant::now(),
            s.last_output(),
            s.bell(),
            s.exit().as_ref(),
            self.agent,
        )
    }

    /// Forgets the bell and a finished agent's "done" (the user looked at
    /// the tab). "Needs you" stays until they type.
    pub fn acknowledge(&mut self, cx: &mut Context<Self>) {
        let mut changed = false;
        if self.session.bell() {
            self.session.clear_bell();
            changed = true;
        }
        if self.agent == AgentState::Done {
            self.agent = AgentState::Quiet;
            changed = true;
        }
        if changed {
            self.emit_if_changed(cx);
        }
    }

    fn emit_if_changed(&mut self, cx: &mut Context<Self>) {
        let status = self.status();
        if self.last_status.as_ref() != Some(&status) {
            self.last_status = Some(status);
            cx.emit(TerminalViewEvent::StatusChanged);
        }
    }

    fn on_wake(&mut self, cx: &mut Context<Self>) {
        self.session.take_dirty();
        if let Some(text) = self.session.take_clipboard() {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
        self.emit_if_changed(cx);
        cx.notify();
    }

    /// Clears scrollback and screen (⌘K).
    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.ime.reset();
        self.session.clear();
        cx.notify();
    }

    fn copy(&mut self, _: &TerminalCopy, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = self.session.with_term(|t| t.selection_to_string())
            && !text.is_empty()
        {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    fn paste(&mut self, _: &TerminalPaste, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|c| c.text()) {
            self.paste_text(&text, cx);
        }
    }

    /// A real paste (⌘V or the platform's paste): bracketed when the
    /// application asked for it.
    fn paste_text(&mut self, text: &str, cx: &mut Context<Self>) {
        self.ime.reset();
        self.session.with_term(|t| t.selection = None);
        self.session.paste(text);
        cx.notify();
    }

    /// Files dropped from Finder or the desktop: their quoted paths are
    /// pasted, as a normal terminal does, so an agent can attach an image.
    fn on_file_drop(&mut self, paths: &ExternalPaths, window: &mut Window, cx: &mut Context<Self>) {
        if paths.paths().is_empty() {
            return;
        }
        window.focus(&self.focus_handle, cx);
        self.acknowledge(cx);
        let text = super::keys::dropped_paths_text(paths.paths(), cfg!(windows));
        self.paste_text(&text, cx);
    }

    /// Keys the terminal sends itself; printable text is left to the input
    /// handler (see `ime.rs` for the rule).
    fn on_key_down(&mut self, ev: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let mode = self.session.mode();
        let key_mode = KeyMode {
            app_cursor: mode.contains(TermMode::APP_CURSOR),
            option_as_meta: self.option_as_meta,
        };
        match ime::route_key(&ev.keystroke, key_mode) {
            KeyRoute::Pty(bytes) => {
                // The IME can no longer edit what was typed before.
                self.ime.reset();
                self.send_input(bytes, cx);
                cx.stop_propagation();
            }
            KeyRoute::Text | KeyRoute::Ignore => {}
        }
    }

    fn send_input(&mut self, bytes: Vec<u8>, cx: &mut Context<Self>) {
        if bytes.is_empty() {
            return;
        }
        self.session.with_term(|t| t.selection = None);
        self.session.input(bytes);
        if self.agent == AgentState::NeedsYou {
            self.agent = AgentState::Quiet;
        }
        self.acknowledge(cx);
        self.emit_if_changed(cx);
        self.reset_blink();
        cx.notify();
    }

    fn apply_edit(&mut self, edit: Edit, cx: &mut Context<Self>) {
        if !edit.is_empty() {
            self.send_input(edit.bytes(), cx);
        }
        // The preedit changed even when nothing was sent.
        cx.notify();
    }

    /// `replace_text_in_range`: committed text goes to the PTY.
    fn commit_text(&mut self, range: Option<Range<usize>>, text: &str, cx: &mut Context<Self>) {
        let edit = self.ime.commit(range, text);
        self.apply_edit(edit, cx);
    }

    /// `replace_and_mark_text_in_range`: preedit, drawn but not sent.
    fn mark_text(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selected: Option<Range<usize>>,
        cx: &mut Context<Self>,
    ) {
        let edit = self.ime.mark(range, text, selected);
        self.apply_edit(edit, cx);
    }

    fn unmark_text(&mut self, cx: &mut Context<Self>) {
        let edit = self.ime.unmark();
        self.apply_edit(edit, cx);
    }

    /// Window rect of the cell at UTF-16 offset `start` of the IME
    /// document (the cursor cell for the preedit's start), for the
    /// candidate window.
    fn ime_bounds(&self, range: Range<usize>) -> Option<Bounds<Pixels>> {
        let layout = self.layout?;
        let (line, col) = self.caret?;
        let max_col = layout.cols.saturating_sub(1) as isize;
        let col = (col as isize + self.ime.cell_offset(range.start)).clamp(0, max_col);
        Some(Bounds::new(
            point(
                layout.origin.x + px(col as f32 * layout.cell_width),
                layout.origin.y + px(line as f32 * layout.line_height),
            ),
            size(px(layout.cell_width), px(layout.line_height)),
        ))
    }

    /// Grid point under a window position.
    fn grid_point(&self, pos: Point<Pixels>) -> Option<(GridPoint, Side)> {
        let layout = self.layout?;
        let x = f32::from(pos.x - layout.origin.x);
        let y = f32::from(pos.y - layout.origin.y);
        let (row, col, side) = cell_at(x, y, &layout);
        let offset = self.session.with_term(|t| t.grid().display_offset()) as i32;
        Some((GridPoint::new(Line(row as i32 - offset), Column(col)), side))
    }

    fn on_mouse_down(&mut self, ev: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus_handle, cx);
        self.ime.reset();
        self.acknowledge(cx);
        let Some((point, side)) = self.grid_point(ev.position) else {
            return;
        };
        let ty = match ev.click_count {
            2 => SelectionType::Semantic,
            n if n >= 3 => SelectionType::Lines,
            _ => SelectionType::Simple,
        };
        self.session.with_term(|t| {
            if ev.modifiers.shift
                && let Some(sel) = t.selection.as_mut()
            {
                sel.update(point, side);
            } else {
                t.selection = Some(Selection::new(ty, point, side));
            }
        });
        self.selecting = true;
        cx.notify();
    }

    fn on_mouse_move(&mut self, ev: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if !self.selecting || ev.pressed_button != Some(MouseButton::Left) {
            return;
        }
        if let Some((point, side)) = self.grid_point(ev.position) {
            self.session.with_term(|t| {
                if let Some(sel) = t.selection.as_mut() {
                    sel.update(point, side);
                }
            });
            cx.notify();
        }
    }

    fn on_mouse_up(&mut self, _: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        if !self.selecting {
            return;
        }
        self.selecting = false;
        let copied = self.session.with_term(|t| {
            if t.selection.as_ref().is_some_and(|s| s.is_empty()) {
                t.selection = None;
            }
            t.selection.as_ref().and_then(|_| t.selection_to_string())
        });
        if self.copy_on_select
            && let Some(text) = copied.filter(|t| !t.is_empty())
        {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
        cx.notify();
    }

    fn on_scroll(&mut self, ev: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        let line_height = self.layout.map(|l| l.line_height).unwrap_or(16.0);
        let dy = f32::from(ev.delta.pixel_delta(px(line_height)).y) / line_height;
        let total = self.scroll_remainder + dy;
        let lines = total.trunc() as i32;
        self.scroll_remainder = total - lines as f32;
        if lines == 0 {
            return;
        }
        let mode = self.session.mode();
        if mode.contains(TermMode::ALT_SCREEN) && mode.contains(TermMode::ALTERNATE_SCROLL) {
            // Full-screen programs scroll with arrow keys.
            let seq: &[u8] = match (lines > 0, mode.contains(TermMode::APP_CURSOR)) {
                (true, true) => b"\x1bOA",
                (true, false) => b"\x1b[A",
                (false, true) => b"\x1bOB",
                (false, false) => b"\x1b[B",
            };
            let bytes = seq.repeat(lines.unsigned_abs() as usize);
            self.ime.reset();
            self.session.input(bytes);
        } else {
            self.session.scroll(Scroll::Delta(lines));
        }
        cx.stop_propagation();
        cx.notify();
    }

    /// The theme's colours as a terminal palette.
    fn palette_from_theme(cx: &App) -> Palette {
        let theme = cx.theme();
        let fg = rgb_from_hsla(theme.foreground);
        let bg = rgb_from_hsla(theme.background);
        let cursor = rgb_from_hsla(crate::theme::added(cx));
        let selection = mix(bg, cursor, if theme.is_dark() { 0.35 } else { 0.25 });
        Palette::new(theme.is_dark(), fg, bg, cursor, selection)
    }
}

impl Render for TerminalView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = Self::palette_from_theme(cx);
        if palette != self.palette {
            self.palette = palette;
            self.session.set_palette(palette);
        }
        let exit = self.session.exit();
        let muted = cx.theme().muted_foreground;
        let on_phone = exit.is_none() && self.session.on_phone();
        div()
            .id("terminal-view")
            .key_context("Terminal")
            .track_focus(&self.focus_handle)
            .size_full()
            .relative()
            .cursor(CursorStyle::IBeam)
            .bg(cx.theme().background)
            .on_key_down(cx.listener(Self::on_key_down))
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(|this, _: &ClearTerminal, _, cx| this.clear(cx)))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_scroll(cx.listener(Self::on_scroll))
            .on_drop(cx.listener(Self::on_file_drop))
            .child(TerminalElement { view: cx.entity() })
            .when(on_phone, |d| {
                d.child(
                    div()
                        .absolute()
                        .top_1()
                        .right_2()
                        .px_2()
                        .py_0p5()
                        .rounded_sm()
                        .text_xs()
                        .bg(cx.theme().secondary)
                        .text_color(muted)
                        .child("Open on your phone, at its size"),
                )
            })
            .when_some(exit, |d, exit| {
                let text = if exit.success() {
                    format!("Process finished. {CLOSE_TAB} closes this tab.")
                } else {
                    format!(
                        "Process {}. {CLOSE_TAB} closes this tab.",
                        TabStatus::Exited(exit).word()
                    )
                };
                d.child(
                    div()
                        .absolute()
                        .bottom_1()
                        .right_2()
                        .px_2()
                        .py_0p5()
                        .rounded_sm()
                        .text_xs()
                        .bg(cx.theme().secondary)
                        .text_color(muted)
                        .child(text),
                )
            })
    }
}

fn to_hsla(c: Rgb) -> Hsla {
    gpui_kit::rgb(((c.r as u32) << 16) | ((c.g as u32) << 8) | c.b as u32).into()
}

/// Paints a [`TerminalView`]'s grid; resizes the session to fit.
struct TerminalElement {
    view: Entity<TerminalView>,
}

struct Prepainted {
    background: Hsla,
    rects: Vec<PaintQuad>,
    texts: Vec<(Point<Pixels>, ShapedLine)>,
    cursor: Option<PaintQuad>,
    preedit: Option<Preedit>,
    line_height: Pixels,
    focus_handle: FocusHandle,
}

/// IME preedit text drawn over the grid at the cursor.
struct Preedit {
    origin: Point<Pixels>,
    background: PaintQuad,
    text: ShapedLine,
    caret: PaintQuad,
}

impl Element for TerminalElement {
    type RequestLayoutState = ();
    type PrepaintState = Prepainted;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui_kit::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = relative(1.).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui_kit::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let view = self.view.read(cx);
        let session = view.session.clone();
        let focused = view.focus_handle.is_focused(window);
        let font = view.font.clone();
        let font_size = view.font_size;
        let palette = view.palette;
        // The blink's "off" phase draws no cursor at all.
        let cursor_hidden = focused && !view.blink_on;
        let focus_handle = view.focus_handle.clone();
        let marked = view
            .ime
            .marked_text()
            .map(|t| (t.to_string(), view.ime.marked_caret_byte()));

        let ts = window.text_system();
        let font_id = ts.resolve_font(&font);
        let cell_width = ts
            .advance(font_id, font_size, 'm')
            .map(|s| s.width)
            .unwrap_or(font_size * 0.6);
        let cell_w = f32::from(cell_width).max(1.0);
        let line_h = (f32::from(font_size) * 1.3).round().max(1.0);
        let line_height = px(line_h);

        let origin = bounds.origin + point(px(PADDING), px(PADDING));
        let avail_w = (f32::from(bounds.size.width) - 2.0 * PADDING).max(0.0);
        let avail_h = (f32::from(bounds.size.height) - 2.0 * PADDING).max(0.0);
        let cols = ((avail_w / cell_w).floor() as u16).max(2);
        let rows = ((avail_h / line_h).floor() as u16).max(1);
        session.resize(cols, rows, cell_w.round() as u16, line_h as u16);

        let frame = session.with_term(|t| Frame::build(t, &palette, focused && !cursor_hidden));

        let mut rects = Vec::new();
        let mut texts = Vec::new();
        for (i, line) in frame.lines.iter().enumerate() {
            let y = origin.y + px(i as f32 * line_h);
            for run in line {
                let x = origin.x + px(run.col as f32 * cell_w);
                if let Some(bg) = run.style.bg {
                    rects.push(fill(
                        Bounds::new(
                            point(x, y),
                            size(px(run.cells as f32 * cell_w), line_height),
                        ),
                        to_hsla(bg),
                    ));
                }
                if run.is_blank() {
                    continue;
                }
                let color = to_hsla(run.style.fg);
                let mut run_font = font.clone();
                if run.style.bold {
                    run_font.weight = FontWeight::BOLD;
                }
                if run.style.italic {
                    run_font.style = FontStyle::Italic;
                }
                let text_run = TextRun {
                    len: run.text.len(),
                    font: run_font,
                    color,
                    background_color: None,
                    underline: run.style.underline.then_some(UnderlineStyle {
                        color: Some(color),
                        thickness: px(1.0),
                        wavy: false,
                    }),
                    strikethrough: run.style.strike.then_some(StrikethroughStyle {
                        color: Some(color),
                        thickness: px(1.0),
                    }),
                };
                // Snap base glyphs to cells: a fallback font (Thai, symbols)
                // with another advance stays on the grid, and combining
                // marks stay on their base.
                let shaped = window.text_system().shape_line(
                    SharedString::from(run.text.clone()),
                    font_size,
                    &[text_run],
                    Some(cell_width),
                );
                texts.push((point(x, y), shaped));
            }
        }

        let preedit = marked
            .zip(frame.caret)
            .map(|((text, caret_byte), (line, col))| {
                let x = origin.x + px(col as f32 * cell_w);
                let y = origin.y + px(line as f32 * line_h);
                let fg = to_hsla(palette.foreground);
                let run = TextRun {
                    len: text.len(),
                    font: font.clone(),
                    color: fg,
                    background_color: None,
                    underline: Some(UnderlineStyle {
                        color: Some(fg),
                        thickness: px(1.0),
                        wavy: false,
                    }),
                    strikethrough: None,
                };
                // Natural advances: preedit may hold wide (CJK) characters.
                let shaped = window.text_system().shape_line(
                    SharedString::from(text),
                    font_size,
                    &[run],
                    None,
                );
                let width = shaped.width().max(cell_width);
                let caret_x = x + shaped.x_for_index(caret_byte);
                Preedit {
                    origin: point(x, y),
                    background: fill(
                        Bounds::new(point(x, y), size(width + px(2.0), line_height)),
                        to_hsla(frame.background),
                    ),
                    text: shaped,
                    caret: fill(
                        Bounds::new(point(caret_x, y), size(px(2.0), line_height)),
                        to_hsla(palette.cursor),
                    ),
                }
            });

        let cursor = frame
            .cursor
            .filter(|c| !c.in_runs && !cursor_hidden)
            .map(|c| {
                let x = origin.x + px(c.col as f32 * cell_w);
                let y = origin.y + px(c.line as f32 * line_h);
                let w = px(c.cells as f32 * cell_w);
                let color = to_hsla(c.color);
                match c.shape {
                    CursorShape::Beam => {
                        fill(Bounds::new(point(x, y), size(px(2.0), line_height)), color)
                    }
                    CursorShape::Underline => fill(
                        Bounds::new(point(x, y + line_height - px(2.0)), size(w, px(2.0))),
                        color,
                    ),
                    _ => outline(
                        Bounds::new(point(x, y), size(w, line_height)),
                        color,
                        gpui_kit::BorderStyle::Solid,
                    ),
                }
            });

        let layout = GridLayout {
            origin,
            cell_width: cell_w,
            line_height: line_h,
            cols: frame.cols,
            rows: frame.rows,
        };
        let caret = frame.caret;
        self.view.update(cx, |v, _| {
            v.layout = Some(layout);
            v.caret = caret;
        });

        Prepainted {
            background: to_hsla(frame.background),
            rects,
            texts,
            // The preedit draws its own caret.
            cursor: if preedit.is_some() { None } else { cursor },
            preedit,
            line_height,
            focus_handle,
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui_kit::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        state: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        window.paint_quad(fill(bounds, state.background));
        for rect in state.rects.drain(..) {
            window.paint_quad(rect);
        }
        for (origin, line) in state.texts.drain(..) {
            let _ = line.paint(origin, state.line_height, TextAlign::Left, None, window, cx);
        }
        if let Some(cursor) = state.cursor.take() {
            window.paint_quad(cursor);
        }
        if let Some(p) = state.preedit.take() {
            window.paint_quad(p.background);
            let _ = p.text.paint(
                p.origin,
                state.line_height,
                TextAlign::Left,
                None,
                window,
                cx,
            );
            window.paint_quad(p.caret);
        }
        window.handle_input(
            &state.focus_handle,
            TerminalInputHandler {
                view: self.view.clone(),
                bounds,
            },
            cx,
        );
    }
}

/// The platform text input protocol for a [`TerminalView`] (the IME
/// "document" is [`ImeState`]). Unlike `ElementInputHandler` it does not
/// ask for printable keys before key bindings, so Option-as-Meta keeps
/// working while an input method is active.
struct TerminalInputHandler {
    view: Entity<TerminalView>,
    bounds: Bounds<Pixels>,
}

impl InputHandler for TerminalInputHandler {
    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _: &mut Window,
        cx: &mut App,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.view.read(cx).ime.selected_range(),
            reversed: false,
        })
    }

    fn marked_text_range(&mut self, _: &mut Window, cx: &mut App) -> Option<Range<usize>> {
        self.view.read(cx).ime.marked_range()
    }

    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        adjusted_range: &mut Option<Range<usize>>,
        _: &mut Window,
        cx: &mut App,
    ) -> Option<String> {
        let (text, actual) = self.view.read(cx).ime.text_for_range(range_utf16);
        *adjusted_range = Some(actual);
        Some(text)
    }

    fn replace_text_in_range(
        &mut self,
        replacement_range: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut App,
    ) {
        self.view
            .update(cx, |v, cx| v.commit_text(replacement_range, text, cx));
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut App,
    ) {
        self.view.update(cx, |v, cx| {
            v.mark_text(range_utf16, new_text, new_selected_range, cx)
        });
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut App) {
        self.view.update(cx, |v, cx| v.unmark_text(cx));
    }

    fn paste(&mut self, item: ClipboardItem, _: &mut Window, cx: &mut App) {
        if let Some(text) = item.text() {
            self.view.update(cx, |v, cx| v.paste_text(&text, cx));
        }
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        _: &mut Window,
        cx: &mut App,
    ) -> Option<Bounds<Pixels>> {
        self.view.read(cx).ime_bounds(range_utf16)
    }

    fn character_index_for_point(
        &mut self,
        _point: Point<Pixels>,
        _: &mut Window,
        _: &mut App,
    ) -> Option<usize> {
        None
    }

    fn element_bounds(&mut self, _: &mut Window, _: &mut App) -> Option<Bounds<Pixels>> {
        Some(self.bounds)
    }

    fn text_length_utf16(&mut self, _: &mut Window, cx: &mut App) -> Option<usize> {
        Some(self.view.read(cx).ime.len_utf16())
    }

    fn accepts_text_input(&mut self, _: &mut Window, _: &mut App) -> bool {
        true
    }
}

/// The terminal's Close Tab shortcut, as written in its exit line.
const CLOSE_TAB: &str = if cfg!(target_os = "macos") {
    "⌘W"
} else {
    "Ctrl+Shift+W"
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mouse_positions_map_to_cells() {
        let layout = GridLayout {
            origin: point(px(0.), px(0.)),
            cell_width: 8.0,
            line_height: 16.0,
            cols: 80,
            rows: 24,
        };
        assert_eq!(cell_at(0.0, 0.0, &layout), (0, 0, Side::Left));
        assert_eq!(cell_at(13.0, 17.0, &layout), (1, 1, Side::Right));
        assert_eq!(cell_at(9.0, 31.9, &layout), (1, 1, Side::Left));
        // Outside the grid clamps to its edges.
        assert_eq!(cell_at(-5.0, -5.0, &layout), (0, 0, Side::Left));
        assert_eq!(cell_at(10_000.0, 10_000.0, &layout), (23, 79, Side::Right));
    }
}
