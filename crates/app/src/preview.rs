//! Preview: the worktree's dev server beside the live diff.
//!
//! `RepoView` shows this pane as a third column of the agent split
//! (terminal | live diff | preview) and points it at the worktree the live
//! diff shows, with [`PreviewPane::watch`]. The address is
//! `http://localhost:<the worktree's port>` (see `crate::run`), so it
//! follows the selected worktree.
//!
//! The page is drawn by the system's own web view laid over the pane:
//! WKWebView on macOS, WebView2 on Windows (through `wry`). On Linux the
//! WebKitGTK view needs a GTK main loop that GPUI doesn't run, so the pane
//! offers the system browser there instead. A native view sits above
//! everything GPUI draws: menus and dialogs that overlap the pane are
//! hidden behind it while it shows.
//!
//! Hiding: the workspace calls [`begin_frame`] each frame; every web view
//! not painted again in that frame is hidden right after it (tab switched,
//! split closed, preview closed).

use std::cell::RefCell;
use std::net::{SocketAddr, TcpStream};
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use std::time::Duration;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, AppContext as _, Context, Entity, FocusHandle, Focusable, Global, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, Styled as _, Task, Window, canvas, div, px,
};

use crate::icons::IconName;
use crate::repo_view::RepoView;

gpui_kit::actions!(preview, [TogglePreview]);

/// Whether this build can lay a native web view over the pane.
pub const EMBEDS: bool = cfg!(any(target_os = "macos", windows));

/// How often the pane checks that something listens on the port.
const POLL: Duration = Duration::from_millis(1500);

/// Palette entries owned by this module.
pub fn commands() -> Vec<crate::actions::CommandEntry> {
    vec![crate::actions::CommandEntry {
        category: "Run",
        name: "Run: Toggle Preview Beside the Live Diff",
        action: || Box::new(TogglePreview),
    }]
}

/// Handlers `RepoView` adds to its root.
pub fn bind_actions(el: gpui_kit::Div, cx: &mut Context<RepoView>) -> gpui_kit::Div {
    el.on_action(cx.listener(|rv, _: &TogglePreview, window, cx| {
        rv.toggle_preview(window, cx);
    }))
}

// ------------------------------------------------------- native view

/// One embedded web view and what it was last given.
struct Native {
    #[cfg(any(target_os = "macos", windows))]
    view: wry::WebView,
    url: String,
    bounds: Option<gpui_kit::Bounds<gpui_kit::Pixels>>,
    visible: bool,
    /// Painted since the last [`begin_frame`].
    seen: bool,
}

impl Native {
    #[cfg(any(target_os = "macos", windows))]
    fn create(
        url: &str,
        bounds: gpui_kit::Bounds<gpui_kit::Pixels>,
        window: &Window,
    ) -> Result<Self, String> {
        let view = wry::WebViewBuilder::new()
            .with_url(url)
            .with_bounds(rect(bounds))
            .build_as_child(window)
            .map_err(|e| e.to_string())?;
        Ok(Self {
            view,
            url: url.to_string(),
            bounds: Some(bounds),
            visible: true,
            seen: true,
        })
    }

    #[cfg(not(any(target_os = "macos", windows)))]
    fn create(
        _url: &str,
        _bounds: gpui_kit::Bounds<gpui_kit::Pixels>,
        _window: &Window,
    ) -> Result<Self, String> {
        Err("This system's web view can't be placed inside Fuji's window.".into())
    }

    fn place(&mut self, url: &str, bounds: gpui_kit::Bounds<gpui_kit::Pixels>) {
        #[cfg(any(target_os = "macos", windows))]
        {
            if self.url != url {
                let _ = self.view.load_url(url);
            }
            if self.bounds != Some(bounds) {
                let _ = self.view.set_bounds(rect(bounds));
            }
        }
        self.url = url.to_string();
        self.bounds = Some(bounds);
        self.set_visible(true);
    }

    fn set_visible(&mut self, on: bool) {
        if self.visible != on {
            #[cfg(any(target_os = "macos", windows))]
            let _ = self.view.set_visible(on);
            self.visible = on;
        }
    }

    fn reload(&self) {
        #[cfg(any(target_os = "macos", windows))]
        let _ = self.view.reload();
    }
}

#[cfg(any(target_os = "macos", windows))]
fn rect(b: gpui_kit::Bounds<gpui_kit::Pixels>) -> wry::Rect {
    wry::Rect {
        position: wry::dpi::LogicalPosition::new(f32::from(b.origin.x), f32::from(b.origin.y))
            .into(),
        size: wry::dpi::LogicalSize::new(
            f32::from(b.size.width).max(1.),
            f32::from(b.size.height).max(1.),
        )
        .into(),
    }
}

type Slot = Rc<RefCell<Option<Native>>>;

/// Every live web view, to hide the ones not painted in a frame.
#[derive(Default)]
struct Natives(Vec<Weak<RefCell<Option<Native>>>>);

impl Global for Natives {}

/// Called by the workspace as it renders a frame: web views not painted in
/// this frame are hidden once it is drawn.
pub fn begin_frame(window: &mut Window, cx: &mut App) {
    let Some(all) = cx.try_global::<Natives>() else {
        return;
    };
    if all.0.is_empty() {
        return;
    }
    for slot in all.0.iter().filter_map(Weak::upgrade) {
        if let Some(n) = slot.borrow_mut().as_mut() {
            n.seen = false;
        }
    }
    window.defer(cx, |_, cx| {
        let Some(all) = cx.try_global::<Natives>() else {
            return;
        };
        for slot in all.0.iter().filter_map(Weak::upgrade) {
            if let Some(n) = slot.borrow_mut().as_mut()
                && !n.seen
            {
                n.set_visible(false);
            }
        }
    });
    cx.default_global::<Natives>()
        .0
        .retain(|w| w.strong_count() > 0);
}

// ----------------------------------------------------------------- pane

pub struct PreviewPane {
    focus_handle: FocusHandle,
    repo_view: Entity<RepoView>,
    worktree: Option<PathBuf>,
    label: String,
    port: Option<u16>,
    /// Something listens on the port.
    up: bool,
    native: Slot,
    /// Why the page can't be shown inside Fuji (no embedding here, or it
    /// failed).
    no_embed: Option<String>,
    _poll: Option<Task<()>>,
}

impl PreviewPane {
    pub fn new(repo_view: Entity<RepoView>, cx: &mut Context<Self>) -> Self {
        let native: Slot = Rc::new(RefCell::new(None));
        cx.default_global::<Natives>()
            .0
            .push(Rc::downgrade(&native));
        Self {
            focus_handle: cx.focus_handle(),
            repo_view,
            worktree: None,
            label: String::new(),
            port: None,
            up: false,
            native,
            no_embed: (!EMBEDS).then(|| {
                "On Linux the preview opens in your browser: the system web view can't be \
                 placed inside Fuji's window here."
                    .to_string()
            }),
            _poll: None,
        }
    }

    /// The address shown.
    pub fn url(&self) -> Option<String> {
        self.port.map(|p| format!("http://localhost:{p}"))
    }

    /// Shows `worktree` (its port), checking every [`POLL`] that its dev
    /// server answers.
    pub fn watch(
        &mut self,
        worktree: PathBuf,
        label: String,
        port: Option<u16>,
        cx: &mut Context<Self>,
    ) {
        if self.worktree.as_ref() == Some(&worktree) && self.port == port {
            return;
        }
        self.worktree = Some(worktree);
        self.label = label;
        self.port = port;
        self.up = false;
        cx.notify();
        let Some(port) = port else {
            self._poll = None;
            return;
        };
        self._poll = Some(cx.spawn(async move |this, cx| {
            loop {
                let up = cx.background_spawn(async move { listening(port) }).await;
                let Ok(changed) = this.update(cx, |this, cx| {
                    let changed = this.up != up;
                    if changed {
                        this.up = up;
                        cx.notify();
                    }
                    changed
                }) else {
                    break;
                };
                // Came up: the page may have failed to load before.
                if changed && up {
                    this.update(cx, |this, _| this.reload()).ok();
                }
                cx.background_executor().timer(POLL).await;
            }
        }));
    }

    /// Stops checking and hides the page.
    pub fn stop(&mut self, cx: &mut Context<Self>) {
        self._poll = None;
        // The next watch starts checking again.
        self.worktree = None;
        self.up = false;
        if let Some(n) = self.native.borrow_mut().as_mut() {
            n.set_visible(false);
        }
        cx.notify();
    }

    fn reload(&mut self) {
        if let Some(n) = self.native.borrow().as_ref() {
            n.reload();
        }
    }

    fn open_in_browser(&self, cx: &mut App) {
        if let Some(url) = self.url() {
            cx.open_url(&url);
        }
    }

    fn run_dev(&self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(wt) = self.worktree.clone() else {
            return;
        };
        let rv = self.repo_view.clone();
        window.defer(cx, move |window, cx| {
            rv.update(cx, |rv, cx| {
                let first = crate::run::config(rv, cx).usable().next().cloned();
                match first {
                    Some(c) => crate::run::run(rv, wt, &c, window, cx),
                    None => crate::run::edit(window, cx),
                }
            });
        });
    }

    fn render_header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let url = self.url();
        h_flex()
            .flex_none()
            .h(px(32.))
            .px(crate::theme::PAD_X)
            .gap_2()
            .bg(crate::theme::surface_chrome(cx))
            .border_b_1()
            .border_color(crate::theme::hairline(cx))
            .text_xs()
            .child(
                Icon::new(IconName::Globe)
                    .size(px(14.))
                    .text_color(crate::theme::accent(cx)),
            )
            .child(
                div()
                    .flex_none()
                    .font_weight(gpui_kit::FontWeight::MEDIUM)
                    .child("Preview"),
            )
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_color(muted)
                    .child(match &url {
                        Some(u) if self.label.is_empty() => u.clone(),
                        Some(u) => format!("{} · {u}", self.label),
                        None => self.label.clone(),
                    }),
            )
            .when(EMBEDS && self.no_embed.is_none(), |d| {
                d.child(
                    Button::new("preview-reload")
                        .ghost()
                        .xsmall()
                        .icon(Icon::new(IconName::RotateCw))
                        .tooltip("Reload")
                        .disabled(!self.up)
                        .on_click(cx.listener(|this, _, _, _| this.reload())),
                )
            })
            .child(
                Button::new("preview-browser")
                    .ghost()
                    .xsmall()
                    .icon(Icon::new(IconName::ExternalLink))
                    .tooltip("Open in your browser")
                    .disabled(url.is_none())
                    .on_click(cx.listener(|this, _, _, cx| this.open_in_browser(cx))),
            )
            .child(
                Button::new("preview-close")
                    .ghost()
                    .xsmall()
                    .icon(Icon::new(IconName::X))
                    .tooltip("Close the preview")
                    .on_click(|_, window, cx| {
                        window.dispatch_action(Box::new(TogglePreview), cx);
                    }),
            )
    }

    /// The message (and buttons) in place of the page.
    fn render_notice(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let (title, body) = match (&self.port, self.up) {
            (None, _) => ("No port yet".to_string(), String::new()),
            (Some(p), false) => (
                format!("Nothing answers on localhost:{p} yet"),
                format!(
                    "Run the dev server in {} and the page shows here. Its command \
                     gets PORT={p}.",
                    if self.label.is_empty() {
                        "this worktree"
                    } else {
                        &self.label
                    }
                ),
            ),
            (Some(p), true) => (
                format!("localhost:{p} is up"),
                self.no_embed.clone().unwrap_or_default(),
            ),
        };
        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .gap_2()
            .p_4()
            .child(Icon::new(IconName::Globe).size(px(28.)).text_color(muted))
            .child(
                div()
                    .text_sm()
                    .font_weight(gpui_kit::FontWeight::MEDIUM)
                    .child(title),
            )
            .when(!body.is_empty(), |d| {
                d.child(
                    div()
                        .max_w(px(320.))
                        .text_xs()
                        .text_center()
                        .text_color(muted)
                        .child(body),
                )
            })
            .child(
                h_flex()
                    .gap_2()
                    .when(!self.up && self.port.is_some(), |d| {
                        d.child(
                            Button::new("preview-run")
                                .small()
                                .icon(IconName::Play)
                                .label("Run Dev Server")
                                .on_click(
                                    cx.listener(|this, _, window, cx| this.run_dev(window, cx)),
                                ),
                        )
                    })
                    .when(self.port.is_some(), |d| {
                        d.child(
                            Button::new("preview-open")
                                .small()
                                .ghost()
                                .icon(IconName::ExternalLink)
                                .label("Open in Browser")
                                .on_click(cx.listener(|this, _, _, cx| this.open_in_browser(cx))),
                        )
                    }),
            )
    }

    /// The area the web view covers; it follows this element's bounds.
    fn render_page(&self, url: String, cx: &mut Context<Self>) -> impl IntoElement {
        let slot = self.native.clone();
        let weak = cx.entity().downgrade();
        canvas(
            |_, _, _| {},
            move |bounds, _, window, cx| {
                let mut slot = slot.borrow_mut();
                match slot.as_mut() {
                    Some(n) => {
                        n.place(&url, bounds);
                        n.seen = true;
                    }
                    None => match Native::create(&url, bounds, window) {
                        Ok(n) => *slot = Some(n),
                        Err(e) => {
                            weak.update(cx, |this, cx| {
                                this.no_embed = Some(e);
                                cx.notify();
                            })
                            .ok();
                        }
                    },
                }
            },
        )
        .size_full()
    }
}

/// Whether something accepts connections on `port` on this machine.
fn listening(port: u16) -> bool {
    let timeout = Duration::from_millis(300);
    ["127.0.0.1", "::1"].iter().any(|host| {
        host.parse()
            .ok()
            .map(|ip| SocketAddr::new(ip, port))
            .is_some_and(|addr| TcpStream::connect_timeout(&addr, timeout).is_ok())
    })
}

impl Focusable for PreviewPane {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for PreviewPane {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let page = match (self.url(), self.up, &self.no_embed) {
            (Some(url), true, None) => Some(url),
            _ => None,
        };
        if page.is_none()
            && let Some(n) = self.native.borrow_mut().as_mut()
        {
            n.set_visible(false);
        }
        v_flex()
            .id("preview")
            .track_focus(&self.focus_handle)
            .size_full()
            .bg(cx.theme().background)
            .child(self.render_header(cx))
            .child(div().flex_1().min_h_0().map(|d| match page {
                Some(url) => d.child(self.render_page(url, cx)),
                None => d.child(self.render_notice(cx)),
            }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_listening_port_is_found() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        assert!(listening(port));
        // A port in use that doesn't listen: a client's own. Not the port of a
        // dropped listener, which a child another test is spawning can hold
        // open for a moment (40c2d09).
        let client = TcpStream::connect(("127.0.0.1", port)).unwrap();
        assert!(!listening(client.local_addr().unwrap().port()));
    }
}
