//! The popover's content: one repository at a glance.
//!
//! Header (repository, its tab group, a switcher over every open tab,
//! Fetch), the checked-out branch with Pull/Push, the uncommitted changes
//! and the latest commits as a short graph, then when it last fetched and
//! a button that brings Fuji to the front. Clicking a row opens that row
//! in Fuji.

use std::path::{Path, PathBuf};

use git_core::Repo;
use git_core::log::{Commit, RefKind};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnimationExt as _,
    AnyElement, App, Context, EntityId, FocusHandle, Focusable, Hsla, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, SharedString, StatefulInteractiveElement as _,
    Styled as _, Subscription, Window, canvas, div, px,
};

use super::DismissPopover;
use super::layout::{self, BranchCard, Chip};
use crate::actions::{Fetch, Pull, Push};
use crate::graph_pane::paint::{self, Colors, NodeStyle, RowGraph, WcLink};
use crate::icons::IconName;
use crate::repo_view::Selection;
use crate::theme;
use crate::toolbar::ToolbarState;
use crate::ui::GraphChipFill;
use crate::workspace::{self, OpenRepo};

/// Lanes drawn at most; wider graphs are clipped on the right.
const MAX_LANES: usize = 5;

pub struct MenuBarPopover {
    focus: FocusHandle,
    /// The tab picked in the switcher (else the front tab).
    selected: Option<PathBuf>,
    /// The repository view being watched, and the watch.
    watching: Option<(EntityId, Vec<Subscription>)>,
    _subs: Vec<Subscription>,
}

impl MenuBarPopover {
    pub fn new(selected: Option<PathBuf>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        // Clicking anywhere else closes it, like a menu.
        let activation = cx.observe_window_activation(window, |_, window, cx| {
            if !window.is_window_active() {
                super::close(window, cx);
            }
        });
        Self {
            focus,
            selected,
            watching: None,
            _subs: vec![activation],
        }
    }

    /// The tab shown: the picked one while it is open, else the front tab.
    fn current(&self, repos: &[OpenRepo]) -> Option<OpenRepo> {
        self.selected
            .as_ref()
            .and_then(|p| repos.iter().find(|r| &r.path == p))
            .or_else(|| repos.iter().find(|r| r.front))
            .or_else(|| repos.first())
            .cloned()
    }

    /// Re-renders when the shown repository changes.
    fn watch(&mut self, repo: &OpenRepo, cx: &mut Context<Self>) {
        let id = repo.view.entity_id();
        if self.watching.as_ref().is_some_and(|(w, _)| *w == id) {
            return;
        }
        let subs = vec![
            cx.observe(&repo.view, |_, _, cx| cx.notify()),
            cx.subscribe(&repo.view, |_, _, _: &crate::repo_view::RepoEvent, cx| {
                cx.notify()
            }),
        ];
        self.watching = Some((id, subs));
    }

    fn pick(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        super::remember_selected(path.clone(), cx);
        self.selected = Some(path);
        cx.notify();
    }
}

impl Focusable for MenuBarPopover {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for MenuBarPopover {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let repos = workspace::open_repos(cx);
        let current = self.current(&repos);
        if let Some(repo) = &current {
            self.watch(repo, cx);
        }
        let theme = cx.theme();
        let (bg, fg, muted) = (theme.background, theme.foreground, theme.muted_foreground);
        let body = match &current {
            Some(repo) => v_flex()
                .size_full()
                .child(header(repo, &repos, cx))
                .child(branch_card(repo, cx))
                .child(graph_rows(repo, window, cx))
                .child(footer(Some(repo), cx)),
            None => v_flex()
                .size_full()
                .child(
                    v_flex()
                        .flex_1()
                        .items_center()
                        .justify_center()
                        .gap_2()
                        .text_color(muted)
                        .child(Icon::new(IconName::FolderGit2).size(px(28.)))
                        .child("No repository open"),
                )
                .child(footer(None, cx)),
        };
        div()
            .id("menubar-popover")
            .key_context("MenuBarPopover")
            .track_focus(&self.focus)
            .on_action(cx.listener(|_, _: &DismissPopover, window, cx| super::close(window, cx)))
            .size_full()
            .bg(bg.opacity(0.92))
            .text_color(fg)
            .text_sm()
            // Drops in from the menu bar: a short fade and a few points of
            // slide, so the popover arrives instead of just being there.
            .child(
                div().relative().size_full().child(body).with_animation(
                    "menubar-popover-in",
                    crate::motion::animation(crate::motion::TOGGLE, crate::motion::GROW_CURVE),
                    |el, t| el.opacity(t).top(px(-6. * (1. - t))),
                ),
            )
    }
}

// ---------------------------------------------------------------------------
// Header

fn header(repo: &OpenRepo, repos: &[OpenRepo], cx: &mut Context<MenuBarPopover>) -> AnyElement {
    let theme = cx.theme();
    let accent = theme::accent(cx);
    let view = repo.view.read(cx);
    let name = view.model().display_name();
    let state = ToolbarState::of(view);
    let sub_line = match &repo.group {
        Some((group, color)) => h_flex()
            .gap_1p5()
            .items_center()
            .child(
                div()
                    .size(px(8.))
                    .rounded_full()
                    .bg(theme::lane(*color, cx)),
            )
            .child(div().truncate().child(group.clone())),
        None => h_flex().child(div().truncate().child(tilde(parent_of(&repo.path)))),
    };

    // Every open tab, grouped ones named with their group.
    let entries: Vec<(PathBuf, String, bool)> = repos
        .iter()
        .map(|r| {
            let n = r.view.read(cx).model().display_name();
            let label = match &r.group {
                Some((g, _)) => format!("{n}  ·  {g}"),
                None => n,
            };
            (r.path.clone(), label, r.path == repo.path)
        })
        .collect();
    let this = cx.entity().downgrade();
    let switcher = Button::new("mb-switch")
        .ghost()
        .small()
        .icon(Icon::new(IconName::ChevronsUpDown).text_color(theme.muted_foreground))
        .disabled(entries.len() < 2)
        .tooltip("Switch repository")
        .dropdown_menu(move |mut menu, _, _| {
            for (path, label, checked) in &entries {
                let this = this.clone();
                let path = path.clone();
                menu = menu.item(
                    PopupMenuItem::new(label.clone())
                        .checked(*checked)
                        .on_click(move |_, _, cx| {
                            this.update(cx, |p, cx| p.pick(path.clone(), cx)).ok();
                        }),
                );
            }
            menu
        });

    let fetch_repo = repo.clone();
    let fetch = Button::new("mb-fetch")
        .ghost()
        .small()
        .icon(Icon::new(IconName::RefreshCw).text_color(theme.muted_foreground))
        .loading(state.fetching)
        .disabled(!state.can_fetch())
        .tooltip("Fetch")
        .on_click(move |_, _, cx| run(&fetch_repo, Op::Fetch, cx));

    h_flex()
        .flex_none()
        .h(px(60.))
        .px_3()
        .gap_2p5()
        .items_center()
        .child(
            div()
                .flex_none()
                .size(px(34.))
                .rounded(px(8.))
                .bg(accent.opacity(0.14))
                .flex()
                .items_center()
                .justify_center()
                .child(
                    Icon::new(IconName::FolderGit2)
                        .size(px(18.))
                        .text_color(accent),
                ),
        )
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .truncate()
                        .text_base()
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .child(name),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(sub_line),
                ),
        )
        .child(switcher)
        .child(fetch)
        .into_any_element()
}

// ---------------------------------------------------------------------------
// Branch

fn branch_card(repo: &OpenRepo, cx: &mut Context<MenuBarPopover>) -> AnyElement {
    let theme = cx.theme();
    let view = repo.view.read(cx);
    let state = ToolbarState::of(view);
    let card = view
        .model()
        .refs
        .as_ref()
        .map(|r| BranchCard::new(&r.head, r.head_branch()));
    let muted = theme.muted_foreground;

    let (ahead, behind) = (theme::ahead(cx), theme::behind(cx));
    let counts = card.as_ref().and_then(|c| c.counts).map(|ab| {
        // Arrows and colours both say which way (never colour alone).
        h_flex()
            .flex_none()
            .gap_1p5()
            .text_xs()
            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
            .child(div().text_color(behind).child(format!("↓{}", ab.behind)))
            .child(div().text_color(ahead).child(format!("↑{}", ab.ahead)))
    });

    let pull_repo = repo.clone();
    let pull = Button::new("mb-pull")
        .outline()
        .small()
        .icon(Icon::new(IconName::ArrowDownToLine))
        .label("Pull")
        .loading(state.pulling)
        .disabled(!state.can_pull())
        .tooltip(state.pull_tooltip())
        .when(state.behind > 0, |b| {
            b.child(count(format!("↓{}", state.behind), behind))
        })
        .on_click(move |_, _, cx| run(&pull_repo, Op::Pull, cx));
    let push_repo = repo.clone();
    let push = Button::new("mb-push")
        .outline()
        .small()
        .icon(Icon::new(IconName::ArrowUpFromLine))
        .label("Push")
        .loading(state.pushing)
        .disabled(!state.can_push())
        .tooltip(state.push_tooltip())
        .when(state.ahead > 0, |b| {
            b.child(count(format!("↑{}", state.ahead), ahead))
        })
        .on_click(move |_, _, cx| run(&push_repo, Op::Push, cx));

    let (name, upstream) = match &card {
        Some(c) => (c.name.clone(), c.upstream.clone()),
        None => ("Loading…".into(), String::new()),
    };
    v_flex()
        .flex_none()
        .mx_3()
        .mb_2()
        .p_2p5()
        .gap_1p5()
        .rounded(px(8.))
        .border_1()
        .border_color(theme::hairline(cx))
        .bg(theme::surface_raised(cx))
        .child(
            h_flex()
                .gap_1p5()
                .items_center()
                .child(
                    Icon::new(IconName::GitBranch)
                        .size(px(14.))
                        .text_color(muted),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .child(name),
                )
                .child(pull)
                .child(push),
        )
        .child(
            h_flex()
                .gap_1p5()
                .items_center()
                .text_xs()
                .text_color(muted)
                .child(Icon::new(IconName::Cloud).size(px(12.)))
                .child(div().flex_1().min_w_0().truncate().child(upstream))
                .children(counts),
        )
        .into_any_element()
}

fn count(text: String, color: Hsla) -> impl IntoElement {
    div()
        .px_1()
        .rounded(theme::CHIP_RADIUS)
        .bg(color.opacity(0.14))
        .text_xs()
        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
        .text_color(color)
        .child(text)
}

#[derive(Clone, Copy)]
enum Op {
    Fetch,
    Pull,
    Push,
}

/// Runs Fetch/Pull/Push on `repo` the way its toolbar does (progress,
/// errors and sign-in prompts show in its window).
fn run(repo: &OpenRepo, op: Op, cx: &mut App) {
    let view = repo.view.clone();
    repo.window
        .update(cx, |_, window, cx| {
            view.update(cx, |v, cx| match op {
                Op::Fetch => v.fetch(&Fetch, window, cx),
                Op::Pull => v.pull(&Pull, window, cx),
                Op::Push => v.push(&Push, window, cx),
            })
        })
        .ok();
}

// ---------------------------------------------------------------------------
// Uncommitted changes and recent commits

fn graph_rows(
    repo: &OpenRepo,
    window: &mut Window,
    cx: &mut Context<MenuBarPopover>,
) -> AnyElement {
    let _ = window;
    let theme = cx.theme();
    let muted = theme.muted_foreground;
    let view = repo.view.read(cx);
    let model = view.model();
    let colors = Colors {
        lanes: std::array::from_fn(|i| theme::lane(i, cx)),
        background: theme.background,
        working_copy: theme::modified(cx),
    };
    let wip = !model.status.is_clean() || model.op_state.is_some();
    let n = model.commits.len().min(layout::COMMIT_ROWS);
    let commits = &model.commits[..n];
    let rows = &model.graph.rows[..n.min(model.graph.rows.len())];
    let head_oid = model.head_oid();
    let head_row = head_oid
        .as_ref()
        .and_then(|h| commits.iter().position(|c| &c.oid == h));
    let lanes = rows
        .iter()
        .map(|r| r.width)
        .max()
        .unwrap_or(1)
        .clamp(1, MAX_LANES);
    let graph_w = paint::graph_width(lanes);
    let now = now();

    let mut list = v_flex().flex_1().min_h_0().overflow_hidden().py_1();
    if wip {
        let lane = head_row.and_then(|r| rows.get(r)).map_or(0, |r| r.lane);
        let rg = RowGraph {
            segments: Vec::new(),
            node_lane: lane,
            node_color: 0,
            node: NodeStyle::WorkingCopy,
            wc_link: if head_row == Some(0) {
                WcLink::Down
            } else {
                WcLink::None
            },
            ref_link: false,
            root: false,
            draw: 1.,
            node_scale: 1.,
        };
        let files = model.status.entries.len();
        let pending = theme::modified(cx);
        let open = repo.clone();
        list = list.child(
            row_base("mb-wip", cx)
                .child(graph_cell(graph_w, rg, &colors))
                .child(
                    div()
                        .flex_none()
                        .italic()
                        .text_color(muted)
                        .child("Uncommitted changes"),
                )
                .child(div().flex_1())
                .child(
                    h_flex()
                        .flex_none()
                        .h(px(18.))
                        .px_1p5()
                        .items_center()
                        .rounded(px(9.))
                        .border_1()
                        .border_dashed()
                        .border_color(pending.opacity(0.7))
                        .text_xs()
                        .child(layout::files_label(files)),
                )
                .on_click(move |_, window, cx| {
                    open.view
                        .update(cx, |v, cx| v.select(Selection::WorkingCopy, cx));
                    workspace::show_repo(&open, cx);
                    super::close(window, cx);
                }),
        );
    }
    for (i, c) in commits.iter().enumerate() {
        let Some(gr) = rows.get(i) else { break };
        let style = if c.refs.iter().any(|r| r.kind == RefKind::Stash) {
            NodeStyle::Stash
        } else if head_row == Some(i) {
            NodeStyle::Head
        } else if c.is_merge() {
            NodeStyle::Merge
        } else {
            NodeStyle::Commit
        };
        let mut rg = RowGraph::from_row(gr, style);
        if wip && i == 0 && head_row == Some(0) {
            rg.wc_link = WcLink::Up;
        }
        let lane = theme::lane(gr.color, cx);
        list = list.child(commit_row(i, repo, c, rg, graph_w, &colors, lane, now, cx));
    }
    if commits.is_empty() && !wip {
        list = list.child(
            div()
                .px_3()
                .py_2()
                .text_color(muted)
                .child(if view.is_loading() {
                    "Loading…"
                } else {
                    "No commits yet"
                }),
        );
    }
    list.into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn commit_row(
    i: usize,
    repo: &OpenRepo,
    c: &Commit,
    rg: RowGraph,
    graph_w: f32,
    colors: &Colors,
    lane: Hsla,
    now: i64,
    cx: &App,
) -> AnyElement {
    let muted = cx.theme().muted_foreground;
    let open = repo.clone();
    let oid = c.oid.clone();
    row_base(("mb-commit", i), cx)
        .child(graph_cell(graph_w, rg, colors))
        .children(
            layout::chips(&c.refs, 2)
                .into_iter()
                .map(|chip| ref_chip(chip, lane, cx)),
        )
        .child(div().flex_1().min_w_0().truncate().child(c.subject.clone()))
        .child(
            div()
                .flex_none()
                .text_xs()
                .text_color(muted)
                .child(layout::compact_age(now, c.committer.time)),
        )
        .on_click(move |_, window, cx| {
            open.view.update(cx, |v, cx| v.reveal(oid.clone(), cx));
            workspace::show_repo(&open, cx);
            super::close(window, cx);
        })
        .into_any_element()
}

fn row_base(id: impl Into<gpui_kit::ElementId>, cx: &App) -> gpui_kit::Stateful<gpui_kit::Div> {
    let hover = cx.theme().list_hover;
    h_flex()
        .id(id)
        .flex_none()
        .h(px(layout::ROW_H))
        .pl_1()
        .pr_3()
        .gap_1p5()
        .items_center()
        .overflow_hidden()
        .cursor_pointer()
        .hover(move |s| s.bg(hover))
}

fn graph_cell(width: f32, rg: RowGraph, colors: &Colors) -> AnyElement {
    let colors = colors.clone();
    div()
        .w(px(width))
        .h_full()
        .flex_none()
        .child(
            canvas(
                |_, _, _| (),
                move |bounds, (), window, cx| paint::paint_row(bounds, &rg, &colors, window, cx),
            )
            .size_full(),
        )
        .into_any_element()
}

fn ref_chip(chip: Chip, lane: Hsla, cx: &App) -> AnyElement {
    use crate::ui::graph_ref_chip as chip_el;
    let el = match chip {
        Chip::Branch {
            name,
            current: true,
        } => chip_el(
            IconName::GitBranch,
            name,
            lane,
            GraphChipFill::Solid,
            false,
            cx,
        ),
        Chip::Branch { name, .. } => chip_el(
            IconName::GitBranch,
            name,
            lane,
            GraphChipFill::Lane,
            false,
            cx,
        ),
        Chip::Remote(name) => chip_el(IconName::Cloud, name, lane, GraphChipFill::Lane, true, cx),
        Chip::Tag(name) => chip_el(IconName::Tag, name, lane, GraphChipFill::Neutral, false, cx),
        Chip::More(n) => {
            return div()
                .flex_none()
                .px_1()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(format!("+{n}"))
                .into_any_element();
        }
    };
    el.max_w(px(110.)).into_any_element()
}

// ---------------------------------------------------------------------------
// Footer

fn footer(repo: Option<&OpenRepo>, cx: &mut Context<MenuBarPopover>) -> AnyElement {
    let theme = cx.theme();
    let muted = theme.muted_foreground;
    let left: AnyElement = match repo {
        Some(repo) => {
            let view = repo.view.read(cx);
            match view.running_ops().first() {
                Some(op) => {
                    let text: SharedString = match &op.progress {
                        Some(p) => format!("{} · {p}", op.label).into(),
                        None => format!("{}…", op.label).into(),
                    };
                    h_flex()
                        .gap_1p5()
                        .items_center()
                        .min_w_0()
                        .child(Spinner::new().small())
                        .child(div().truncate().child(text))
                        .into_any_element()
                }
                None => {
                    let now = now();
                    div()
                        .truncate()
                        .child(layout::fetched_label(now, last_fetch(view.repo())))
                        .into_any_element()
                }
            }
        }
        None => div().into_any_element(),
    };
    let target = repo.cloned();
    let open = Button::new("mb-open")
        .ghost()
        .small()
        .icon(Icon::new(IconName::ExternalLink))
        .label("Open Fuji")
        .on_click(move |_, window, cx| {
            match &target {
                Some(r) => workspace::show_repo(r, cx),
                None => {
                    workspace::open_in_primary(Vec::new(), cx);
                    cx.activate(true);
                }
            }
            super::close(window, cx);
        });
    // Closing the window only hides Fuji: here is where it really quits.
    let quit = Button::new("mb-quit")
        .ghost()
        .small()
        .label("Quit")
        .tooltip("Quit Fuji (asks first if agents or terminals are still running)")
        .on_click(|_, window, cx| {
            super::close(window, cx);
            cx.dispatch_action(&crate::actions::Quit);
        });
    h_flex()
        .flex_none()
        .h(px(40.))
        .px_3()
        .gap_2()
        .items_center()
        .border_t_1()
        .border_color(theme::hairline(cx))
        .text_xs()
        .text_color(muted)
        .child(div().flex_1().min_w_0().child(left))
        .child(open)
        .child(quit)
        .into_any_element()
}

/// When the repository last fetched: `FETCH_HEAD`'s modification time
/// (git writes it on every fetch and pull, from any tool).
fn last_fetch(repo: &Repo) -> Option<i64> {
    [&repo.git_dir, &repo.common_dir]
        .into_iter()
        .filter_map(|dir| {
            std::fs::metadata(dir.join("FETCH_HEAD"))
                .ok()?
                .modified()
                .ok()
        })
        .filter_map(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
        .max()
}

fn parent_of(path: &Path) -> &Path {
    path.parent().unwrap_or(path)
}

/// `/Users/mee/code` → `~/code`.
fn tilde(path: &Path) -> String {
    if let Some(home) = dirs::home_dir()
        && let Ok(rest) = path.strip_prefix(&home)
    {
        return if rest.as_os_str().is_empty() {
            "~".into()
        } else {
            format!("~/{}", rest.display())
        };
    }
    path.display().to_string()
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}
