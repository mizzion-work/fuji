//! git-tool v0 skeleton: one window that lists the worktrees of a repository.
//!
//! Run: `cargo run -p git-tool -- /path/to/repo` (defaults to the current dir).
//! Colours avoid red/green pairs on purpose; state is always shown as text too.

use std::path::PathBuf;

use git_core::Worktree;
use gpui::{
    App, Bounds, ClickEvent, Context, Hsla, KeyBinding, Menu, MenuItem, PathPromptOptions,
    SharedString, Task, Window, WindowBounds, WindowOptions, actions, div, prelude::*, px,
    size, uniform_list,
};
use gpui_platform::application;

actions!(git_tool, [Quit, Refresh, OpenRepo]);

mod theme {
    use gpui::{Hsla, rgb};
    pub fn bg() -> Hsla { rgb(0x1e1f22).into() }
    pub fn panel() -> Hsla { rgb(0x26282c).into() }
    pub fn border() -> Hsla { rgb(0x3a3d42).into() }
    pub fn text() -> Hsla { rgb(0xe6e6e6).into() }
    pub fn muted() -> Hsla { rgb(0x9a9ea6).into() }
    pub fn selected() -> Hsla { rgb(0x2d4f7c).into() } // blue
    pub fn hover() -> Hsla { rgb(0x30333a).into() }
    pub fn changed() -> Hsla { rgb(0xe0a040).into() } // amber
    pub fn locked() -> Hsla { rgb(0x7aa2f7).into() } // light blue
}

struct GitTool {
    repo: Option<PathBuf>,
    worktrees: Vec<Worktree>,
    selected: Option<usize>,
    error: Option<SharedString>,
    loading: bool,
    _load: Option<Task<()>>,
}

impl GitTool {
    fn new(repo: Option<PathBuf>, cx: &mut Context<Self>) -> Self {
        let mut this = Self {
            repo,
            worktrees: Vec::new(),
            selected: None,
            error: None,
            loading: false,
            _load: None,
        };
        this.reload(cx);
        this
    }

    /// Reads the worktree list on a background thread, then updates the view.
    fn reload(&mut self, cx: &mut Context<Self>) {
        let Some(repo) = self.repo.clone() else { return };
        self.loading = true;
        cx.notify();
        self._load = Some(cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move { git_core::list_worktrees(&repo) })
                .await;
            this.update(cx, |this, cx| {
                this.loading = false;
                match result {
                    Ok(list) => {
                        // Keep the same worktree selected across refreshes.
                        let prev = this
                            .selected
                            .and_then(|i| this.worktrees.get(i))
                            .map(|w| w.path.clone());
                        this.selected = prev
                            .and_then(|p| list.iter().position(|w| w.path == p))
                            .or(if list.is_empty() { None } else { Some(0) });
                        this.worktrees = list;
                        this.error = None;
                    }
                    Err(err) => {
                        this.worktrees.clear();
                        this.selected = None;
                        this.error = Some(format!("{err:#}").into());
                    }
                }
                cx.notify();
            })
            .ok();
        }));
    }

    fn open_repo(&mut self, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Open Repository".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(mut paths))) = paths.await {
                if let Some(path) = paths.pop() {
                    this.update(cx, |this, cx| {
                        this.repo = Some(path);
                        this.selected = None;
                        this.reload(cx);
                    })
                    .ok();
                }
            }
        })
        .detach();
    }

    fn render_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let title: SharedString = match &self.repo {
            Some(p) => p.display().to_string().into(),
            None => "No repository open".into(),
        };
        div()
            .flex()
            .items_center()
            .gap_2()
            .px_3()
            .h(px(40.))
            .border_b_1()
            .border_color(theme::border())
            .bg(theme::panel())
            .child(div().flex_1().text_sm().text_color(theme::muted()).child(title))
            .when(self.loading, |el| {
                el.child(div().text_xs().text_color(theme::muted()).child("loading…"))
            })
            .child(button("open", "Open…").on_click(cx.listener(
                |this, _: &ClickEvent, _, cx| this.open_repo(cx),
            )))
            .child(button("refresh", "Refresh").on_click(cx.listener(
                |this, _: &ClickEvent, _, cx| this.reload(cx),
            )))
    }

    fn render_list(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let count = self.worktrees.len();
        div()
            .flex()
            .flex_col()
            .w(px(320.))
            .h_full()
            .border_r_1()
            .border_color(theme::border())
            .child(
                div()
                    .px_3()
                    .py_2()
                    .text_xs()
                    .text_color(theme::muted())
                    .child(format!("WORKTREES ({count})")),
            )
            .child(
                uniform_list(
                    "worktrees",
                    count,
                    cx.processor(|this, range: std::ops::Range<usize>, _window, cx| {
                        range
                            .map(|ix| this.render_row(ix, cx).into_any_element())
                            .collect::<Vec<_>>()
                    }),
                )
                .flex_1(),
            )
    }

    fn render_row(&self, ix: usize, cx: &mut Context<Self>) -> impl IntoElement {
        let wt = &self.worktrees[ix];
        let is_selected = self.selected == Some(ix);
        let branch = wt.branch.clone().unwrap_or_else(|| {
            if wt.is_bare { "(bare)".into() } else { format!("(detached {})", wt.short_head()) }
        });
        let mut tags: Vec<(String, Hsla)> = Vec::new();
        if wt.is_main {
            tags.push(("main".into(), theme::muted()));
        }
        if let Some(n) = wt.changed_files.filter(|n| *n > 0) {
            tags.push((format!("{n} changed"), theme::changed()));
        }
        if wt.locked.is_some() {
            tags.push(("locked".into(), theme::locked()));
        }
        if wt.prunable.is_some() {
            tags.push(("missing".into(), theme::changed()));
        }

        div()
            .id(ix)
            .flex()
            .flex_col()
            .gap_0p5()
            .px_3()
            .py_1p5()
            .cursor_pointer()
            .when(is_selected, |el| el.bg(theme::selected()))
            .when(!is_selected, |el| el.hover(|s| s.bg(theme::hover())))
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.selected = Some(ix);
                cx.notify();
            }))
            .child(div().text_sm().text_color(theme::text()).child(wt.display_name()))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .text_xs()
                    .child(div().text_color(theme::muted()).child(branch))
                    .children(
                        tags.into_iter()
                            .map(|(label, color)| div().text_color(color).child(label)),
                    ),
            )
    }

    fn render_detail(&self) -> impl IntoElement {
        let body = match (&self.error, self.selected.and_then(|i| self.worktrees.get(i))) {
            (Some(err), _) => div().text_color(theme::changed()).child(err.clone()),
            (None, Some(wt)) => div()
                .flex()
                .flex_col()
                .gap_1()
                .text_sm()
                .child(div().text_color(theme::text()).child(wt.path.display().to_string()))
                .child(detail_line("Branch", wt.branch.clone().unwrap_or("-".into())))
                .child(detail_line("HEAD", wt.short_head().to_string()))
                .child(detail_line(
                    "Changes",
                    wt.changed_files.map(|n| n.to_string()).unwrap_or("-".into()),
                ))
                .when_some(wt.locked.clone(), |el, r| el.child(detail_line("Locked", r)))
                .child(
                    div()
                        .pt_4()
                        .text_color(theme::muted())
                        .child("Diff and commit list go here next."),
                ),
            (None, None) => div()
                .text_color(theme::muted())
                .child("Open a repository to see its worktrees."),
        };
        div().flex_1().p_4().child(body)
    }
}

impl Render for GitTool {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .size_full()
            .bg(theme::bg())
            .text_color(theme::text())
            .on_action(cx.listener(|this, _: &Refresh, _, cx| this.reload(cx)))
            .on_action(cx.listener(|this, _: &OpenRepo, _, cx| this.open_repo(cx)))
            .child(self.render_toolbar(cx))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .child(self.render_list(cx))
                    .child(self.render_detail()),
            )
    }
}

fn button(id: &'static str, label: &'static str) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .px_2()
        .py_0p5()
        .rounded_md()
        .border_1()
        .border_color(theme::border())
        .text_sm()
        .cursor_pointer()
        .hover(|s| s.bg(theme::hover()))
        .child(label)
}

fn detail_line(label: &'static str, value: String) -> impl IntoElement {
    div()
        .flex()
        .gap_2()
        .child(div().w(px(80.)).text_color(theme::muted()).child(label))
        .child(value)
}

fn main() {
    let repo = std::env::args_os()
        .nth(1)
        .map(PathBuf::from)
        .or_else(|| std::env::current_dir().ok());

    application().run(move |cx: &mut App| {
        cx.on_action(|_: &Quit, cx| cx.quit());
        cx.bind_keys([
            KeyBinding::new("cmd-q", Quit, None),
            KeyBinding::new("cmd-r", Refresh, None),
            KeyBinding::new("cmd-o", OpenRepo, None),
        ]);
        cx.set_menus([Menu::new("git-tool").items([
            MenuItem::action("Open Repository…", OpenRepo),
            MenuItem::action("Refresh", Refresh),
            MenuItem::separator(),
            MenuItem::action("Quit git-tool", Quit),
        ])]);

        let bounds = Bounds::centered(None, size(px(1100.), px(720.)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..Default::default()
            },
            move |_, cx| cx.new(|cx| GitTool::new(repo, cx)),
        )
        .detach_and_log_err(cx);
        cx.activate(true);
    });
}
