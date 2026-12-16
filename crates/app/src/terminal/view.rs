//! `TerminalView`: one terminal tab (focus, keys, mouse, clipboard) and the
//! `TerminalElement` that paints its grid.
//!
//! Painting: the element asks [`Frame::build`] for styled runs, shapes one
//! string per run and places it at `column × cell width`, so a fallback
//! glyph with a different advance never shifts the rest of the line.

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
    FocusHandle, Focusable, Font, FontStyle, FontWeight, GlobalElementId, Hsla,
    InteractiveElement as _, IntoElement, KeyDownEvent, LayoutId, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, PaintQuad, ParentElement as _, Pixels, Point, Render,
    ScrollEvent, ShapedLine, SharedString, StrikethroughStyle, Style, Styled as _, Task,
    TextAlign, TextRun, UnderlineStyle, Window, div, fill, outline, point, px, relative, size,
};

use super::cells::{Frame, Palette, mix};
use super::keys::{self, KeyMode};
use super::session::{TerminalSession, rgb_from_hsla};
use super::status::TabStatus;
use super::{ClearTerminal, TerminalCopy, TerminalPaste};

/// Space around the grid.
const PADDING: f32 = 4.0;

/// Emitted when what a tab label shows may have changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TerminalViewEvent {
    StatusChanged,
}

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
    palette: Palette,
    layout: Option<GridLayout>,
    selecting: bool,
    scroll_remainder: f32,
    last_status: Option<TabStatus>,
    _wake_task: Task<()>,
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
        font: Font,
        font_size: Pixels,
        option_as_meta: bool,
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
        Self {
            session,
            focus_handle: cx.focus_handle(),
            font,
            font_size,
            option_as_meta,
            palette: Palette::dark(),
            layout: None,
            selecting: false,
            scroll_remainder: 0.0,
            last_status: None,
            _wake_task: wake_task,
        }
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
        )
    }

    /// Forgets the bell (the user looked at the tab).
    pub fn acknowledge(&mut self, cx: &mut Context<Self>) {
        if self.session.bell() {
            self.session.clear_bell();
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
            self.session.with_term(|t| t.selection = None);
            self.session.paste(&text);
            cx.notify();
        }
    }

    fn on_key_down(&mut self, ev: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let mode = self.session.mode();
        let key_mode = KeyMode {
            app_cursor: mode.contains(TermMode::APP_CURSOR),
            option_as_meta: self.option_as_meta,
        };
        if let Some(bytes) = keys::key_to_bytes(&ev.keystroke, key_mode) {
            self.session.with_term(|t| t.selection = None);
            self.session.input(bytes);
            self.acknowledge(cx);
            cx.stop_propagation();
            cx.notify();
        }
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
        self.session.with_term(|t| {
            if t.selection.as_ref().is_some_and(|s| s.is_empty()) {
                t.selection = None;
            }
        });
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
            .child(TerminalElement {
                view: cx.entity(),
            })
            .when_some(exit, |d, exit| {
                let text = if exit.success() {
                    "Process finished. ⌘W closes this tab.".to_string()
                } else {
                    format!(
                        "Process {}. ⌘W closes this tab.",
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
    line_height: Pixels,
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

        let frame = session.with_term(|t| Frame::build(t, &palette, focused));

        let mut rects = Vec::new();
        let mut texts = Vec::new();
        for (i, line) in frame.lines.iter().enumerate() {
            let y = origin.y + px(i as f32 * line_h);
            for run in line {
                let x = origin.x + px(run.col as f32 * cell_w);
                if let Some(bg) = run.style.bg {
                    rects.push(fill(
                        Bounds::new(point(x, y), size(px(run.cells as f32 * cell_w), line_height)),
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
                let shaped = window.text_system().shape_line(
                    SharedString::from(run.text.clone()),
                    font_size,
                    &[text_run],
                    None,
                );
                texts.push((point(x, y), shaped));
            }
        }

        let cursor = frame.cursor.filter(|c| !c.in_runs).map(|c| {
            let x = origin.x + px(c.col as f32 * cell_w);
            let y = origin.y + px(c.line as f32 * line_h);
            let w = px(c.cells as f32 * cell_w);
            let color = to_hsla(c.color);
            match c.shape {
                CursorShape::Beam => fill(Bounds::new(point(x, y), size(px(2.0), line_height)), color),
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
        self.view.update(cx, |v, _| v.layout = Some(layout));

        Prepainted {
            background: to_hsla(frame.background),
            rects,
            texts,
            cursor,
            line_height,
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
            let _ = line.paint(
                origin,
                state.line_height,
                TextAlign::Left,
                None,
                window,
                cx,
            );
        }
        if let Some(cursor) = state.cursor.take() {
            window.paint_quad(cursor);
        }
    }
}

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
