//! The in-app tour: a short walk through what Fuji can do, one card at a
//! time. Each card dims the window around the part it talks about and, for
//! the views, shows them for real (Files, Pull Requests, the worktree
//! board, the terminal, the live diff split). Closing the tour puts the
//! repository tab back the way it was.
//!
//! Started from Help ▸ Take the Tour, the command palette, the Welcome
//! screen, and once on its own the first time a repository opens
//! (`AppState::tour_seen`).
//!
//! Parts of the window mark themselves with [`anchor`] / [`anchored`]. While
//! a tour runs they record their bounds during prepaint; the overlay, drawn
//! after the window body, reads them in the same frame to paint the
//! spotlight, and places the card one frame late (like `ui::measure`).
//! A part that isn't on screen (a hidden sidebar, a window too narrow) just
//! gives a centred card with the whole window dimmed.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Action, AnyElement, App, BorderStyle, Bounds, Context, Div, FocusHandle, Global,
    InteractiveElement as _, IntoElement, KeyBinding, MouseButton, ParentElement as _, Pixels,
    SharedString, Styled as _, WeakEntity, Window, WindowId, canvas, div, fill, hsla, point, px,
    quad, size,
    TestSupportExt as _,
};

use crate::actions::{InstallCommand, OpenSettings};
use crate::repo_view::{CenterMode, RepoView};
use crate::workspace::Workspace;

gpui_kit::actions!(tour, [StartTour, TourNext, TourBack, TourClose]);

/// Keys while the tour card has focus.
pub fn key_bindings() -> Vec<KeyBinding> {
    vec![
        KeyBinding::new("right", TourNext, Some("Tour")),
        KeyBinding::new("enter", TourNext, Some("Tour")),
        KeyBinding::new("left", TourBack, Some("Tour")),
        KeyBinding::new("escape", TourClose, Some("Tour")),
    ]
}

// ---- Steps ---------------------------------------------------------------

/// A part of the window a step points at.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Anchor {
    Tabs,
    Sidebar,
    Center,
    Detail,
    Terminal,
    /// The whole area under the toolbar (the live diff split).
    Body,
    /// Repository and branch pickers, Fetch / Pull / Push, branch, stash,
    /// undo.
    Actions,
    Views,
    Palette,
    Settings,
    StatusBar,
}

/// How a step shows the repository tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Staged {
    pub center: CenterMode,
    pub terminal: bool,
    /// Terminal beside the live diff (⇧⌘D).
    pub split: bool,
}

const GRAPH: Option<Staged> = Some(Staged {
    center: CenterMode::Graph,
    terminal: false,
    split: false,
});

const fn view(center: CenterMode) -> Option<Staged> {
    Some(Staged {
        center,
        terminal: false,
        split: false,
    })
}

/// One card of the tour.
pub struct Step {
    pub title: &'static str,
    pub body: &'static str,
    /// Shortcuts written the macOS way (`ui::keys` rewrites them elsewhere)
    /// and what they do.
    pub keys: &'static [(&'static str, &'static str)],
    pub anchor: Option<Anchor>,
    /// How the tab looks for this step; `None` keeps it as it was before
    /// the tour.
    pub stage: Option<Staged>,
    /// A button that tries the feature now.
    pub button: Option<(&'static str, fn() -> Box<dyn Action>)>,
}

pub const STEPS: &[Step] = &[
    Step {
        title: "Welcome to Fuji",
        body: "A one-minute look at what Fuji can do. The tour moves around this window \
               to show each part, and it changes nothing in your repository.",
        keys: &[("→", "next"), ("←", "back"), ("Esc", "close")],
        anchor: None,
        stage: None,
        button: None,
    },
    Step {
        title: "Tabs and groups",
        body: "Each repository opens in its own tab. Drag tabs together to make a group, \
               or use Open Folder… to open every repository in a folder as one group.",
        keys: &[("⌘1…9", "go to a tab")],
        anchor: Some(Anchor::Tabs),
        stage: GRAPH,
        button: None,
    },
    Step {
        title: "Branches, tags and more",
        body: "Branches (as folders), remotes, tags, stashes, worktrees and submodules. \
               Double-click to check out, use + on a section to create one, or drag a \
               branch onto another to merge, rebase or push.",
        keys: &[("⌘N", "new in the selected section")],
        anchor: Some(Anchor::Sidebar),
        stage: GRAPH,
        button: None,
    },
    Step {
        title: "The commit graph",
        body: "Every commit and where branches meet. Click a commit to see it, ⌘-click to \
               pick several, right-click to cherry-pick, revert, reset, tag or start an \
               interactive rebase. The top row is your uncommitted work.",
        keys: &[("⌥⌘1", "graph")],
        anchor: Some(Anchor::Center),
        stage: GRAPH,
        button: None,
    },
    Step {
        title: "Details, diff and commit",
        body: "What you picked, with its diff. On the uncommitted row you stage, unstage \
               and commit here. Diffs can be unified or split, with whole files or \
               difftastic's syntax-aware view.",
        keys: &[
            ("⇧⌘↩", "expand the diff"),
            ("⌥⌘↩", "diff in its own window"),
        ],
        anchor: Some(Anchor::Detail),
        stage: GRAPH,
        button: None,
    },
    Step {
        title: "Branch, sync and undo",
        body: "Switch repository or branch from the pickers. Pull and Push show what's \
               waiting (↓ to pull, ↑ to push), and Fuji fetches in the background. Undo \
               takes back commits, checkouts, merges, rebases and deleted branches.",
        keys: &[("⇧⌘L", "pull"), ("⇧⌘U", "push"), ("⌘Z", "undo")],
        anchor: Some(Anchor::Actions),
        stage: GRAPH,
        button: None,
    },
    Step {
        title: "Four views",
        body: "The middle of the window switches between the graph, your files, pull \
               requests and the worktree board.",
        keys: &[("⌥⌘1…4", "switch view")],
        anchor: Some(Anchor::Views),
        stage: GRAPH,
        button: None,
    },
    Step {
        title: "Files",
        body: "Browse the working tree, edit with syntax colours and preview Markdown \
               side by side. Each file shows its git status letter.",
        keys: &[("⌘P", "Quick Open"), ("⌘S", "save")],
        anchor: Some(Anchor::Center),
        stage: view(CenterMode::Files),
        button: None,
    },
    Step {
        title: "Pull requests",
        body: "GitHub, GitLab, Bitbucket and Azure DevOps. Read the conversation, review \
               the files changed with comments, check out, merge, or create a pull \
               request for your branch.",
        keys: &[("⌥⌘3", "pull requests")],
        anchor: Some(Anchor::Center),
        stage: view(CenterMode::PullRequests),
        button: None,
    },
    Step {
        title: "The worktree board",
        body: "One worktree per agent, on one board. See what each one changed, approve \
               or ask for changes, and land it on its base. Start Agent makes the branch \
               and worktree and launches your agent in Fuji's terminal, herdr or tmux. \
               Agents read and update the board through fuji mcp.",
        keys: &[("⌥⌘4", "worktrees")],
        anchor: Some(Anchor::Center),
        stage: view(CenterMode::Worktrees),
        button: None,
    },
    Step {
        title: "Terminal",
        body: "A terminal in your repository, with tabs for shells and your agent \
               profiles.",
        keys: &[("⌃`", "show or hide"), ("⌃⇧`", "new terminal")],
        anchor: Some(Anchor::Terminal),
        stage: Some(Staged {
            center: CenterMode::Graph,
            terminal: true,
            split: false,
        }),
        button: None,
    },
    Step {
        title: "Terminal and live diff",
        body: "Put the terminal beside a live diff of its worktree, so you can watch an \
               agent's changes as they happen.",
        keys: &[("⇧⌘D", "terminal and live diff")],
        anchor: Some(Anchor::Body),
        stage: Some(Staged {
            center: CenterMode::Graph,
            terminal: true,
            split: true,
        }),
        button: None,
    },
    Step {
        title: "Command palette",
        body: "Every command in Fuji is in the palette, with its shortcut.",
        keys: &[("⌘K", "command palette")],
        anchor: Some(Anchor::Palette),
        stage: GRAPH,
        button: None,
    },
    Step {
        title: "Status bar",
        body: "The current branch, what's running, when Fuji last fetched, and Continue, \
               Skip or Abort when a merge or rebase stops for you.",
        keys: &[],
        anchor: Some(Anchor::StatusBar),
        stage: GRAPH,
        button: None,
    },
    Step {
        title: "Make it yours",
        body: "Settings has 14 themes plus your own, fonts, Islands panes, Pixel style, \
               your difftool and mergetool, signature checks, and phone access to the \
               board.",
        keys: &[("⌘,", "settings")],
        anchor: Some(Anchor::Settings),
        stage: GRAPH,
        button: Some(("Open Settings", || Box::new(OpenSettings))),
    },
    Step {
        title: "That's Fuji",
        body: "Fuji also comes to your shell: fuji opens a repository, and yama is Fuji in \
               the terminal. Run this tour again from Help ▸ Take the Tour or the command \
               palette.",
        keys: &[],
        anchor: None,
        stage: None,
        button: Some(("Install Command Line Tools…", || Box::new(InstallCommand))),
    },
];

// ---- Anchors -------------------------------------------------------------

/// Tours running in any window; anchors record bounds only while one runs.
#[derive(Default)]
struct Running(usize);

impl Global for Running {}

thread_local! {
    /// Bounds the anchors recorded this frame, per window.
    static ANCHORS: RefCell<HashMap<(WindowId, Anchor), Bounds<Pixels>>> =
        RefCell::new(HashMap::new());
}

/// An invisible layer over its (relative) parent that tells a running tour
/// where `which` is.
pub fn anchor(which: Anchor) -> impl IntoElement {
    canvas(
        move |bounds, window, cx| {
            if cx.try_global::<Running>().is_some_and(|r| r.0 > 0) {
                let id = window.window_handle().window_id();
                ANCHORS.with(|a| a.borrow_mut().insert((id, which), bounds));
            }
        },
        |_, _, _, _| {},
    )
    .absolute()
    .inset_0()
}

/// `el` marked as `which` for the tour.
pub fn anchored(which: Anchor, el: impl IntoElement) -> Div {
    h_flex().relative().child(el).child(anchor(which))
}

// ---- Placement -----------------------------------------------------------

/// A rectangle in window pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    fn of(b: Bounds<Pixels>) -> Self {
        Self {
            x: f32::from(b.origin.x),
            y: f32::from(b.origin.y),
            w: f32::from(b.size.width),
            h: f32::from(b.size.height),
        }
    }

    fn right(&self) -> f32 {
        self.x + self.w
    }

    fn bottom(&self) -> f32 {
        self.y + self.h
    }

    /// Grown by `pad` on every side, kept inside `win`.
    fn padded(&self, pad: f32, win: (f32, f32)) -> Self {
        let x = (self.x - pad).max(0.);
        let y = (self.y - pad).max(0.);
        let r = (self.right() + pad).min(win.0);
        let b = (self.bottom() + pad).min(win.1);
        Self {
            x,
            y,
            w: (r - x).max(0.),
            h: (b - y).max(0.),
        }
    }

    fn close_to(&self, other: &Self) -> bool {
        (self.x - other.x).abs() < 0.5
            && (self.y - other.y).abs() < 0.5
            && (self.w - other.w).abs() < 0.5
            && (self.h - other.h).abs() < 0.5
    }
}

/// Room between the card, the spotlight and the window edge.
const GAP: f32 = 14.;
/// The spotlight's margin around the part it shows.
const PAD: f32 = 4.;
pub const CARD_W: f32 = 360.;

/// Where the card goes (its top-left corner): below the part, else above,
/// else to its right, else to its left, else inside it near the bottom (a
/// big pane); centred when there is no part. Always inside the window.
pub fn place(target: Option<Rect>, card: (f32, f32), win: (f32, f32)) -> (f32, f32) {
    let (cw, ch) = card;
    let (ww, wh) = win;
    let clamp_x = |x: f32| x.min(ww - cw - GAP).max(GAP);
    let clamp_y = |y: f32| y.min(wh - ch - GAP).max(GAP);
    let Some(t) = target else {
        return (clamp_x((ww - cw) / 2.), clamp_y((wh - ch) / 2.));
    };
    let t = t.padded(PAD, win);
    let mid_x = t.x + t.w / 2. - cw / 2.;
    let mid_y = t.y + t.h / 2. - ch / 2.;
    if t.bottom() + GAP + ch <= wh - GAP {
        (clamp_x(mid_x), t.bottom() + GAP)
    } else if t.y - GAP - ch >= GAP {
        (clamp_x(mid_x), t.y - GAP - ch)
    } else if t.right() + GAP + cw <= ww - GAP {
        (t.right() + GAP, clamp_y(mid_y))
    } else if t.x - GAP - cw >= GAP {
        (t.x - GAP - cw, clamp_y(mid_y))
    } else {
        (clamp_x(mid_x), clamp_y(t.bottom() - ch - 2. * GAP))
    }
}

// ---- Running a tour ------------------------------------------------------

/// A tour in one window, owned by its [`Workspace`].
pub struct Tour {
    step: usize,
    focus: FocusHandle,
    /// The repository tab the tour shows things in.
    view: Option<WeakEntity<RepoView>>,
    /// How that tab looked before the tour.
    before: Option<Staged>,
    /// The spotlight drawn last frame.
    target: std::rc::Rc<Cell<Option<Rect>>>,
    /// The card's size, measured last frame.
    card: crate::ui::Measured,
}

/// A step's words, with the Mac's ⌘-click said the way this platform says it.
fn body(step: &Step) -> String {
    if cfg!(target_os = "macos") {
        step.body.to_string()
    } else {
        step.body.replace("⌘-click", "Ctrl-click")
    }
}

/// Starts the tour (again from the first card if one is running).
pub fn start(ws: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    if ws.tour.is_some() {
        go(ws, 0, window, cx);
        return;
    }
    let view = ws.active_view().cloned();
    let before = view.as_ref().map(|v| {
        let v = v.read(cx);
        Staged {
            center: v.center_mode(),
            terminal: v.terminal_visible(),
            split: v.agent_split(),
        }
    });
    cx.default_global::<Running>().0 += 1;
    ws.tour = Some(Tour {
        step: 0,
        focus: cx.focus_handle(),
        view: view.map(|v| v.downgrade()),
        before,
        target: Default::default(),
        card: Default::default(),
    });
    go(ws, 0, window, cx);
}

/// Shows step `ix`.
pub fn go(ws: &mut Workspace, ix: usize, window: &mut Window, cx: &mut Context<Workspace>) {
    let Some(tour) = ws.tour.as_mut() else {
        return;
    };
    tour.step = ix.min(STEPS.len() - 1);
    let step = &STEPS[tour.step];
    if let Some(stage) = step.stage.or(tour.before) {
        apply(tour.view.as_ref(), stage, window, cx);
    }
    window.focus(&tour.focus, cx);
    crate::a11y::announce(
        format!(
            "Tour, {} of {}: {}. {}",
            tour.step + 1,
            STEPS.len(),
            step.title,
            body(step)
        ),
        cx,
    );
    cx.notify();
}

/// Closes the tour and puts the tab back.
pub fn close(ws: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    let Some(tour) = ws.tour.take() else {
        return;
    };
    if let Some(r) = cx.try_global::<Running>().map(|r| r.0)
        && r > 0
    {
        cx.global_mut::<Running>().0 = r - 1;
    }
    let id = window.window_handle().window_id();
    ANCHORS.with(|a| a.borrow_mut().retain(|(w, _), _| *w != id));
    if let Some(before) = tour.before {
        apply(tour.view.as_ref(), before, window, cx);
    }
    if let Some(view) = tour.view.and_then(|v| v.upgrade()) {
        let handle = gpui_kit::Focusable::focus_handle(view.read(cx), cx);
        window.focus(&handle, cx);
    }
    ws.tour_finished(window, cx);
    cx.notify();
}

fn apply(view: Option<&WeakEntity<RepoView>>, s: Staged, window: &mut Window, cx: &mut App) {
    let Some(view) = view.and_then(|v| v.upgrade()) else {
        return;
    };
    view.update(cx, |v, cx| {
        if v.agent_split() && !s.split {
            v.set_agent_split(false, window, cx);
        }
        v.set_center_mode(s.center, cx);
        if s.split {
            v.set_agent_split(true, window, cx);
        } else {
            v.set_terminal_visible(s.terminal, cx);
        }
    });
}

// ---- Drawing -------------------------------------------------------------

/// The overlay: the dimmed window with the spotlight, and the card.
pub fn render(tour: &Tour, window: &mut Window, cx: &mut Context<Workspace>) -> AnyElement {
    let ix = tour.step;
    let step = &STEPS[ix];
    let last = ix + 1 == STEPS.len();
    // Keys belong to the card while it shows: a pane that grabs focus on
    // its own (the terminal's first shell does) gives it back next frame.
    // A dialog the tour opened (Settings) keeps it until it closes.
    if !window.has_active_dialog(cx) && !tour.focus.contains_focused(window, cx) {
        let focus = tour.focus.clone();
        window.defer(cx, move |window, cx| window.focus(&focus, cx));
    }
    let theme = cx.theme();
    let accent = crate::theme::accent(cx);
    let dark = crate::theme::is_dark(cx);
    let weak = cx.entity().downgrade();
    let viewport = window.viewport_size();
    let win = (f32::from(viewport.width), f32::from(viewport.height));
    let (_, card_h) = tour.card.get();
    let card = (CARD_W, if card_h > 0. { card_h } else { 240. });
    let (x, y) = place(tour.target.get(), card, win);

    // Reads this frame's anchors (they were prepainted before this layer),
    // then paints the dim and the ring.
    let spotlight = {
        let id = window.window_handle().window_id();
        let target = tour.target.clone();
        let weak = weak.clone();
        let wanted = step.anchor;
        canvas(
            move |_, _, cx| {
                let found = ANCHORS.with(|a| {
                    let mut a = a.borrow_mut();
                    let found = wanted.and_then(|w| a.get(&(id, w)).copied());
                    a.retain(|(w, _), _| *w != id);
                    found
                });
                let rect = found.map(Rect::of).filter(|r| r.w >= 8. && r.h >= 8.);
                let same = match (target.get(), rect) {
                    (Some(a), Some(b)) => a.close_to(&b),
                    (None, None) => true,
                    _ => false,
                };
                if !same {
                    target.set(rect);
                    cx.defer(move |cx| {
                        weak.update(cx, |_, cx| cx.notify()).ok();
                    });
                }
                rect
            },
            move |bounds, rect, window, _| {
                let dim = hsla(0., 0., 0., if dark { 0.55 } else { 0.4 });
                let win = (f32::from(bounds.size.width), f32::from(bounds.size.height));
                let Some(r) = rect else {
                    window.paint_quad(fill(bounds, dim));
                    return;
                };
                let h = r.padded(PAD, win);
                let rects = [
                    (0., 0., win.0, h.y),
                    (0., h.bottom(), win.0, win.1 - h.bottom()),
                    (0., h.y, h.x, h.h),
                    (h.right(), h.y, win.0 - h.right(), h.h),
                ];
                let ox = bounds.origin.x;
                let oy = bounds.origin.y;
                for (x, y, w, hh) in rects {
                    if w > 0. && hh > 0. {
                        window.paint_quad(fill(
                            Bounds::new(point(ox + px(x), oy + px(y)), size(px(w), px(hh))),
                            dim,
                        ));
                    }
                }
                window.paint_quad(quad(
                    Bounds::new(point(ox + px(h.x), oy + px(h.y)), size(px(h.w), px(h.h))),
                    px(6.),
                    hsla(0., 0., 0., 0.),
                    px(2.),
                    accent,
                    BorderStyle::Solid,
                ));
            },
        )
        .absolute()
        .inset_0()
    };

    let keys = h_flex()
        .flex_wrap()
        .gap_x_3()
        .gap_y_1()
        .children(step.keys.iter().map(|(k, what)| {
            h_flex()
                .gap_1p5()
                .items_center()
                .child(crate::ui::kbd(crate::ui::keys(k), cx))
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(*what),
                )
        }));

    // Progress: the current step is a longer pill, not only a colour.
    let dots = h_flex()
        .gap_1()
        .items_center()
        .children((0..STEPS.len()).map(|i| {
            div()
                .h(px(6.))
                .w(px(if i == ix { 16. } else { 6. }))
                .rounded_full()
                .bg(if i <= ix {
                    accent
                } else {
                    crate::theme::hairline(cx)
                })
        }));

    let next_label = if ix == 0 {
        "Start"
    } else if last {
        "Done"
    } else {
        "Next"
    };

    let card_el = v_flex()
        .id("tour-card")
        .key_context("Tour")
        .track_focus(&tour.focus)
        .absolute()
        .left(px(x))
        .top(px(y))
        .w(px(CARD_W))
        .p_4()
        .gap_3()
        .rounded_lg()
        .border_1()
        .border_color(crate::theme::hairline(cx))
        .bg(theme.popover)
        .text_color(theme.popover_foreground)
        .shadow_lg()
        .on_action(cx.listener(|ws, _: &TourNext, w, cx| next(ws, w, cx)))
        .on_action(cx.listener(|ws, _: &TourBack, w, cx| back(ws, w, cx)))
        .on_action(cx.listener(|ws, _: &TourClose, w, cx| close(ws, w, cx)))
        .child(crate::ui::measure(&tour.card, weak.clone()))
        .when((ix == 0 || last) && crate::pixel::art_on(cx), |d| {
            d.child(
                div()
                    .flex()
                    .justify_center()
                    .child(crate::pixel::art(160, 32, 2., ix as u32, cx)),
            )
        })
        .child(
            h_flex()
                .items_center()
                .child(
                    div()
                        .flex_1()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(SharedString::from(format!("{} of {}", ix + 1, STEPS.len()))),
                )
                .child(
                    Button::new("tour-close")
                        .ghost()
                        .xsmall()
                        .icon(crate::icons::IconName::X)
                        .tooltip("Close the tour (Esc)")
                        .on_click(cx.listener(|ws, _, w, cx| close(ws, w, cx))),
                ),
        )
        .child(
            v_flex()
                .gap_1()
                .child(
                    div()
                        .text_base()
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .child(step.title),
                )
                .child(div().text_sm().child(body(step))),
        )
        .when(!step.keys.is_empty(), |d| d.child(keys))
        .when_some(step.button, |d, (label, action)| {
            d.child(
                h_flex().child(
                    Button::new("tour-try")
                        .outline()
                        .small()
                        .label(label)
                        .on_click(move |_, window, cx| window.dispatch_action(action(), cx)),
                ),
            )
        })
        .child(
            h_flex()
                .items_center()
                .gap_2()
                .child(div().flex_1().child(dots))
                .when(ix > 0, |d| {
                    d.child(
                        Button::new("tour-back")
                            .ghost()
                            .small()
                            .label("Back")
                            .on_click(cx.listener(|ws, _, w, cx| back(ws, w, cx))),
                    )
                })
                .child(
                    Button::new("tour-next")
                        .primary()
                        .small()
                        .label(next_label)
                        .on_click(cx.listener(|ws, _, w, cx| next(ws, w, cx))),
                ),
        )
        .test_support();

    let focus = tour.focus.clone();
    div()
        .id("tour")
        .absolute()
        .inset_0()
        .occlude()
        // A click on the dimmed window keeps the keys on the card.
        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
            window.focus(&focus, cx);
        })
        .child(spotlight)
        .child(card_el)
        .into_any_element()
}

fn next(ws: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    match ws.tour.as_ref().map(|t| t.step) {
        Some(ix) if ix + 1 < STEPS.len() => go(ws, ix + 1, window, cx),
        Some(_) => close(ws, window, cx),
        None => {}
    }
}

fn back(ws: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    if let Some(ix) = ws.tour.as_ref().map(|t| t.step)
        && ix > 0
    {
        go(ws, ix - 1, window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WIN: (f32, f32) = (1600., 1000.);
    const CARD: (f32, f32) = (360., 220.);

    fn r(x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect { x, y, w, h }
    }

    #[test]
    fn no_part_centres_the_card() {
        assert_eq!(place(None, CARD, WIN), (620., 390.));
    }

    #[test]
    fn a_strip_at_the_top_gets_the_card_below() {
        // The tab bar.
        let (x, y) = place(Some(r(0., 0., 1600., 34.)), CARD, WIN);
        assert_eq!(y, 34. + PAD + GAP);
        assert_eq!(x, 620.);
    }

    #[test]
    fn a_strip_at_the_bottom_gets_the_card_above() {
        // The status bar.
        let (_, y) = place(Some(r(0., 970., 1600., 30.)), CARD, WIN);
        assert_eq!(y, 970. - PAD - GAP - 220.);
    }

    #[test]
    fn a_tall_left_pane_gets_the_card_on_its_right() {
        // The sidebar.
        let (x, y) = place(Some(r(0., 80., 260., 890.)), CARD, WIN);
        assert_eq!(x, 260. + PAD + GAP);
        assert!(y >= GAP && y + 220. <= 1000. - GAP);
    }

    #[test]
    fn a_tall_right_pane_gets_the_card_on_its_left() {
        // The details panel.
        let (x, _) = place(Some(r(1180., 80., 420., 890.)), CARD, WIN);
        assert_eq!(x, 1180. - PAD - GAP - 360.);
    }

    #[test]
    fn a_big_pane_gets_the_card_inside_it() {
        let t = r(0., 80., 1600., 890.);
        let (x, y) = place(Some(t), CARD, WIN);
        assert!(x >= GAP && x + 360. <= 1600. - GAP);
        assert!(y >= 80. && y + 220. <= 970.);
    }

    #[test]
    fn the_card_stays_in_a_small_window() {
        let win = (500., 300.);
        for t in [
            None,
            Some(r(0., 0., 500., 30.)),
            Some(r(480., 10., 20., 20.)),
            Some(r(0., 0., 500., 300.)),
        ] {
            let (x, y) = place(t, CARD, win);
            assert!(x >= 0. && y >= 0., "{t:?}");
            assert!(x <= 500. - GAP && y <= 300. - GAP, "{t:?}");
        }
    }

    #[test]
    fn every_step_has_words_and_parseable_keys() {
        assert!(STEPS.len() >= 10);
        assert!(STEPS.first().unwrap().anchor.is_none());
        assert!(STEPS.last().unwrap().stage.is_none());
        for s in STEPS {
            assert!(!s.title.is_empty() && !s.body.is_empty());
            assert!(!s.body.contains("  "), "{}", s.title);
            for (k, what) in s.keys {
                assert!(!k.is_empty() && !what.is_empty());
            }
        }
        for b in key_bindings() {
            let _ = b;
        }
    }
}
