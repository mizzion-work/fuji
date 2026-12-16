//! `Workspace`: the window root. Owns the repository tabs, the persisted
//! [`AppState`], the app-wide askpass server and the theme.
//!
//! Handles File/View/tab actions; Repository/Edit actions are handled by
//! the active [`RepoView`] (deeper key context).

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use futures::StreamExt as _;
use git_core::Repo;
use git_core::remote::NetOptions;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::PopupMenuItem;
use gpui_kit::component::notification::Notification;
use gpui_kit::component::tab::{Tab, TabBar};
use gpui_kit::component::{
    ActiveTheme as _, Sizable as _, Theme, ThemeMode, WindowExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, AppContext as _, Context, Entity, FocusHandle, Focusable, InteractiveElement as _,
    IntoElement, ParentElement as _, PathPromptOptions, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, Task, Window, div, px,
};

use crate::actions::*;
use crate::askpass::{self, AskpassBridge};
use crate::repo_view::{PaneLayout, RepoEvent, RepoView};
use crate::state::{AppState, ThemePref, WindowGeometry};

const SAVE_DEBOUNCE: Duration = Duration::from_millis(500);

struct OpenTab {
    view: Entity<RepoView>,
    /// Workdir, the identity of the tab (no duplicates).
    path: PathBuf,
    _sub: Subscription,
}

pub struct Workspace {
    tabs: Vec<OpenTab>,
    active: usize,
    state: AppState,
    state_path: Option<PathBuf>,
    net: Arc<NetOptions>,
    focus_handle: FocusHandle,
    opening: usize,
    _askpass: AskpassBridge,
    _askpass_task: Task<()>,
    _save_task: Option<Task<()>>,
    _subs: Vec<Subscription>,
}

impl Focusable for Workspace {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

/// Payload of a tab being dragged (for reordering).
#[derive(Clone)]
struct DraggedTab {
    ix: usize,
    label: SharedString,
}

impl Render for DraggedTab {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_3()
            .py_1()
            .rounded_md()
            .text_sm()
            .bg(cx.theme().tab_active)
            .border_1()
            .border_color(cx.theme().border)
            .child(self.label.clone())
    }
}

impl Workspace {
    /// `state` was loaded from `state_path`; `open_now` are paths from the
    /// command line (opened after the restored tabs, the first one active).
    pub fn new(
        state: AppState,
        state_path: Option<PathBuf>,
        open_now: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        crate::state::init_ui_prefs(state.ui.clone(), cx);
        let (bridge, mut prompts, err) = AskpassBridge::start();
        if let Some(err) = err {
            eprintln!("fuji: askpass unavailable: {err}");
        }
        let askpass_task = cx.spawn_in(window, async move |_, cx| {
            while let Some(prompt) = prompts.next().await {
                let Ok(()) = cx.update(|window, cx| askpass::open_prompt(prompt, window, cx))
                else {
                    break;
                };
            }
        });

        let subs = vec![
            cx.observe_window_activation(window, |this, window, cx| {
                if window.is_window_active()
                    && let Some(tab) = this.tabs.get(this.active)
                {
                    tab.view.update(cx, |rv, cx| rv.on_window_activated(cx));
                }
            }),
            cx.observe_window_bounds(window, |this, window, cx| {
                let b = window.window_bounds().get_bounds();
                this.state.window = Some(WindowGeometry {
                    x: f32::from(b.origin.x),
                    y: f32::from(b.origin.y),
                    width: f32::from(b.size.width),
                    height: f32::from(b.size.height),
                });
                this.schedule_save(cx);
            }),
            cx.observe_window_appearance(window, |this, window, cx| {
                if this.state.theme == ThemePref::System {
                    apply_theme(ThemePref::System, window, cx);
                }
            }),
            cx.observe_global::<crate::state::UiPrefsStore>(|this, cx| this.schedule_save(cx)),
            cx.on_app_quit(|this, cx| {
                this.save_now(cx);
                async {}
            }),
        ];

        apply_theme(state.theme, window, cx);

        let mut this = Self {
            tabs: Vec::new(),
            active: 0,
            state,
            state_path,
            net: bridge.net.clone(),
            focus_handle: cx.focus_handle(),
            opening: 0,
            _askpass: bridge,
            _askpass_task: askpass_task,
            _save_task: None,
            _subs: subs,
        };

        // Restore tabs in order, then CLI paths.
        let restore = this.state.open_repos.clone();
        let restore_active = this.state.active_tab;
        let activate = if open_now.is_empty() {
            Some(restore_active)
        } else {
            Some(restore.len())
        };
        let mut paths = restore;
        paths.extend(open_now);
        this.open_paths(paths, activate, window, cx);
        this
    }

    // ------------------------------------------------------------- tabs

    /// The active tab's view.
    #[allow(dead_code)] // shared API for the pane modules
    pub fn active_view(&self) -> Option<&Entity<RepoView>> {
        self.tabs.get(self.active).map(|t| &t.view)
    }

    /// Opens `paths` (in order, in the background). `activate` is an index
    /// into `paths`; reports failures as notifications.
    pub fn open_paths(
        &mut self,
        paths: Vec<PathBuf>,
        activate: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if paths.is_empty() {
            return;
        }
        self.opening += 1;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let opened = cx
                .background_spawn(async move {
                    paths
                        .into_iter()
                        .map(|p| (Repo::open(&p).map_err(|e| e.to_string()), p))
                        .collect::<Vec<_>>()
                })
                .await;
            this.update_in(cx, |this, window, cx| {
                this.opening -= 1;
                let mut target = None;
                for (i, (result, path)) in opened.into_iter().enumerate() {
                    match result {
                        Ok(repo) => {
                            let ix = this.add_tab(repo, window, cx);
                            if activate == Some(i) {
                                target = Some(ix);
                            }
                        }
                        Err(e) => {
                            this.state.open_repos.retain(|p| p != &path);
                            window.push_notification(
                                Notification::error(e)
                                    .title(format!("Can't open {}", path.display())),
                                cx,
                            );
                        }
                    }
                }
                let ix = target
                    .unwrap_or(this.active)
                    .min(this.tabs.len().saturating_sub(1));
                this.activate(ix, window, cx);
            })
            .ok();
        })
        .detach();
    }

    /// Adds a tab (or finds the existing one) and returns its index.
    fn add_tab(&mut self, repo: Repo, window: &mut Window, cx: &mut Context<Self>) -> usize {
        let path = repo.workdir.clone();
        if let Some(ix) = self.tabs.iter().position(|t| same_path(&t.path, &path)) {
            return ix;
        }
        let layout = PaneLayout {
            sidebar_width: self.state.sidebar_width,
            detail_width: self.state.detail_width,
            sidebar_visible: !self.state.sidebar_collapsed,
        };
        let net = self.net.clone();
        let view = cx.new(|cx| RepoView::new(repo, net, layout, window, cx));
        let sub = cx.subscribe_in(
            &view,
            window,
            |this, view, ev: &RepoEvent, window, cx| match ev {
                RepoEvent::OpenRepository(path) => {
                    this.open_paths(vec![path.clone()], Some(0), window, cx)
                }
                RepoEvent::LayoutChanged => {
                    let sizes = view.read(cx).pane_sizes(cx);
                    if let Some(w) = sizes.sidebar {
                        this.state.sidebar_width = w;
                    }
                    if let Some(w) = sizes.detail {
                        this.state.detail_width = w;
                    }
                    this.schedule_save(cx);
                }
                RepoEvent::ModelChanged => cx.notify(), // tab title
                _ => {}
            },
        );
        self.state.push_recent(&path);
        self.tabs.push(OpenTab {
            view,
            path,
            _sub: sub,
        });
        self.tabs.len() - 1
    }

    pub fn activate(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(tab) = self.tabs.get(ix) {
            self.active = ix;
            let handle = tab.view.read(cx).focus_handle(cx);
            window.focus(&handle, cx);
        } else {
            self.active = 0;
            window.focus(&self.focus_handle, cx);
        }
        self.schedule_save(cx);
        cx.notify();
    }

    pub fn close_tab(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if ix >= self.tabs.len() {
            return;
        }
        self.tabs.remove(ix);
        let next = if self.active > ix || self.active >= self.tabs.len() {
            self.active.saturating_sub(1)
        } else {
            self.active
        };
        self.activate(next, window, cx);
    }

    fn close_others(&mut self, keep: usize, window: &mut Window, cx: &mut Context<Self>) {
        if keep < self.tabs.len() {
            let tab = self.tabs.swap_remove(keep);
            self.tabs = vec![tab];
            self.activate(0, window, cx);
        }
    }

    /// Moves tab `from` to position `to`, keeping the active tab active.
    pub fn move_tab(&mut self, from: usize, to: usize, cx: &mut Context<Self>) {
        if from >= self.tabs.len() || to >= self.tabs.len() || from == to {
            return;
        }
        let active_path = self.tabs[self.active].path.clone();
        let tab = self.tabs.remove(from);
        self.tabs.insert(to, tab);
        self.active = self
            .tabs
            .iter()
            .position(|t| t.path == active_path)
            .unwrap_or(0);
        self.schedule_save(cx);
        cx.notify();
    }

    // ------------------------------------------------------------- state

    fn snapshot(&self, cx: &App) -> AppState {
        let mut s = self.state.clone();
        s.ui = crate::state::ui_prefs(cx);
        s.open_repos = self.tabs.iter().map(|t| t.path.clone()).collect();
        s.active_tab = self.active;
        s
    }

    fn schedule_save(&mut self, cx: &mut Context<Self>) {
        if self.state_path.is_none() {
            return;
        }
        self._save_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SAVE_DEBOUNCE).await;
            let Ok(Some((state, path))) = this.update(cx, |this, cx| {
                this.state_path.clone().map(|p| (this.snapshot(cx), p))
            }) else {
                return;
            };
            let result = cx
                .background_spawn(async move { state.save_to(&path) })
                .await;
            if let Err(e) = result {
                eprintln!("fuji: saving state failed: {e}");
            }
        }));
    }

    fn save_now(&mut self, cx: &App) {
        if let Some(path) = &self.state_path
            && let Err(e) = self.snapshot(cx).save_to(path)
        {
            eprintln!("fuji: saving state failed: {e}");
        }
    }

    // ------------------------------------------------------------- actions

    fn open_repository(&mut self, _: &OpenRepository, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Open Repository".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = paths.await;
            this.update_in(cx, |this, window, cx| match result {
                Ok(Ok(Some(paths))) => this.open_paths(paths, Some(0), window, cx),
                Ok(Ok(None)) | Err(_) => {}
                Ok(Err(e)) => window.push_notification(
                    Notification::error(e.to_string()).title("Open Repository"),
                    cx,
                ),
            })
            .ok();
        })
        .detach();
    }

    fn toggle_sidebar(&mut self, _: &ToggleSidebar, _: &mut Window, cx: &mut Context<Self>) {
        self.state.sidebar_collapsed = !self.state.sidebar_collapsed;
        let visible = !self.state.sidebar_collapsed;
        for tab in &self.tabs {
            tab.view
                .update(cx, |rv, cx| rv.set_sidebar_visible(visible, cx));
        }
        self.schedule_save(cx);
    }

    fn toggle_appearance(
        &mut self,
        _: &ToggleAppearance,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.state.theme = self.state.theme.next();
        apply_theme(self.state.theme, window, cx);
        let name = match self.state.theme {
            ThemePref::System => "Appearance: follow system",
            ThemePref::Light => "Appearance: light",
            ThemePref::Dark => "Appearance: dark",
        };
        window.push_notification(Notification::info(name), cx);
        self.schedule_save(cx);
        window.refresh();
    }

    fn step_tab(&mut self, delta: isize, window: &mut Window, cx: &mut Context<Self>) {
        let n = self.tabs.len() as isize;
        if n > 0 {
            let ix = (self.active as isize + delta).rem_euclid(n) as usize;
            self.activate(ix, window, cx);
        }
    }

    // ------------------------------------------------------------- render

    fn render_tabs(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let weak = cx.entity().downgrade();
        let tabs = self.tabs.iter().enumerate().map(|(ix, tab)| {
            let rv = tab.view.read(cx);
            let label: SharedString = rv.title().into();
            let busy = !rv.running_ops().is_empty();
            let close = {
                let weak = weak.clone();
                Button::new(("close-tab", ix))
                    .ghost()
                    .xsmall()
                    .label("×")
                    .on_click(move |_, window, cx| {
                        cx.stop_propagation();
                        weak.update(cx, |this, cx| this.close_tab(ix, window, cx))
                            .ok();
                    })
            };
            let drop_weak = weak.clone();
            Tab::new()
                .label(label.clone())
                .when(busy, |t| t.prefix(div().pl_2().text_xs().child("●")))
                .suffix(close)
                .on_drag(DraggedTab { ix, label }, |d, _, _, cx| {
                    cx.new(|_| d.clone())
                })
                .drag_over::<DraggedTab>(|s, _, _, cx| s.bg(cx.theme().drop_target))
                .on_drop(move |d: &DraggedTab, _, cx| {
                    drop_weak
                        .update(cx, |this, cx| this.move_tab(d.ix, ix, cx))
                        .ok();
                })
        });
        let w_click = weak.clone();
        let w_menu = weak.clone();
        TabBar::new("repo-tabs")
            .children(tabs)
            .selected_index(self.active)
            .on_click(move |ix, window, cx| {
                w_click
                    .update(cx, |this, cx| this.activate(*ix, window, cx))
                    .ok();
            })
            .context_menu(move |ix, menu, _, _| {
                let (a, b) = (w_menu.clone(), w_menu.clone());
                menu.item(
                    PopupMenuItem::new("Close Tab").on_click(move |_, window, cx| {
                        a.update(cx, |this, cx| this.close_tab(ix, window, cx)).ok();
                    }),
                )
                .item(
                    PopupMenuItem::new("Close Other Tabs").on_click(move |_, window, cx| {
                        b.update(cx, |this, cx| this.close_others(ix, window, cx))
                            .ok();
                    }),
                )
            })
            .suffix(
                Button::new("add-tab")
                    .ghost()
                    .small()
                    .label("+")
                    .on_click(|_, window, cx| window.dispatch_action(Box::new(OpenRepository), cx)),
            )
    }

    fn render_empty(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let recent: Vec<PathBuf> = self
            .state
            .recent_repos
            .iter()
            .filter(|p| p.exists())
            .cloned()
            .collect();
        let weak = cx.entity().downgrade();
        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .gap_4()
            .child(
                div()
                    .text_xl()
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                    .child("Fuji"),
            )
            .when(self.opening > 0, |d| {
                d.child(
                    div()
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .child("Opening…"),
                )
            })
            .child(
                Button::new("open-repo")
                    .primary()
                    .label("Open Repository…")
                    .on_click(|_, window, cx| window.dispatch_action(Box::new(OpenRepository), cx)),
            )
            .when(!recent.is_empty(), |d| {
                d.child(
                    v_flex()
                        .w(px(420.))
                        .gap_1()
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child("Recent"),
                        )
                        .children(recent.into_iter().enumerate().map(|(i, path)| {
                            let name = path
                                .file_name()
                                .map(|n| n.to_string_lossy().into_owned())
                                .unwrap_or_default();
                            let weak = weak.clone();
                            let p = path.clone();
                            h_flex()
                                .id(("recent", i))
                                .px_2()
                                .py_1()
                                .gap_2()
                                .rounded_md()
                                .text_sm()
                                .hover(|s| s.bg(theme.list_hover))
                                .child(div().child(name))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .overflow_hidden()
                                        .text_ellipsis()
                                        .whitespace_nowrap()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child(path.display().to_string()),
                                )
                                .on_click(move |_, window, cx| {
                                    weak.update(cx, |this, cx| {
                                        this.open_paths(vec![p.clone()], Some(0), window, cx)
                                    })
                                    .ok();
                                })
                        })),
                )
            })
    }
}

impl Render for Workspace {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = match self.tabs.get(self.active) {
            Some(tab) => v_flex()
                .size_full()
                .child(self.render_tabs(cx))
                .child(div().flex_1().min_h_0().child(tab.view.clone()))
                .into_any_element(),
            None => self.render_empty(cx).into_any_element(),
        };
        div()
            .key_context("Workspace")
            .track_focus(&self.focus_handle)
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .on_action(cx.listener(Self::open_repository))
            .on_action(cx.listener(|this, _: &CloseTab, w, cx| this.close_tab(this.active, w, cx)))
            .on_action(cx.listener(Self::toggle_sidebar))
            .on_action(cx.listener(Self::toggle_appearance))
            .on_action(cx.listener(|this, _: &NextTab, w, cx| this.step_tab(1, w, cx)))
            .on_action(cx.listener(|this, _: &PreviousTab, w, cx| this.step_tab(-1, w, cx)))
            .on_action(cx.listener(|this, _: &ActivateTab1, w, cx| this.activate_nth(0, w, cx)))
            .on_action(cx.listener(|this, _: &ActivateTab2, w, cx| this.activate_nth(1, w, cx)))
            .on_action(cx.listener(|this, _: &ActivateTab3, w, cx| this.activate_nth(2, w, cx)))
            .on_action(cx.listener(|this, _: &ActivateTab4, w, cx| this.activate_nth(3, w, cx)))
            .on_action(cx.listener(|this, _: &ActivateTab5, w, cx| this.activate_nth(4, w, cx)))
            .on_action(cx.listener(|this, _: &ActivateTab6, w, cx| this.activate_nth(5, w, cx)))
            .on_action(cx.listener(|this, _: &ActivateTab7, w, cx| this.activate_nth(6, w, cx)))
            .on_action(cx.listener(|this, _: &ActivateTab8, w, cx| this.activate_nth(7, w, cx)))
            .on_action(cx.listener(|this, _: &ActivateTab9, w, cx| this.activate_last(w, cx)))
            .on_action(
                cx.listener(|_, _: &CommandPalette, w, cx| crate::palette::open_global(w, cx)),
            )
            .child(body)
    }
}

impl Workspace {
    fn activate_nth(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if ix < self.tabs.len() {
            self.activate(ix, window, cx);
        }
    }

    /// ⌘9 goes to the last tab, like browsers.
    fn activate_last(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.tabs.is_empty() {
            self.activate(self.tabs.len() - 1, window, cx);
        }
    }
}

/// Applies a theme preference to the app.
pub fn apply_theme(pref: ThemePref, window: &mut Window, cx: &mut App) {
    match pref {
        ThemePref::System => Theme::sync_system_appearance(Some(window), cx),
        ThemePref::Light => Theme::change(ThemeMode::Light, Some(window), cx),
        ThemePref::Dark => Theme::change(ThemeMode::Dark, Some(window), cx),
    }
}

fn same_path(a: &Path, b: &Path) -> bool {
    a == b || matches!((a.canonicalize(), b.canonicalize()), (Ok(x), Ok(y)) if x == y)
}
