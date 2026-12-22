//! Bottom status bar of a repository tab: branch, ahead/behind, operation in
//! progress (Continue / Skip / Abort), running git operations, background
//! fetch state ("Fetched 3 min ago" / "⚠ fetch failed" with the error on
//! hover; before this session, `FETCH_HEAD`'s age), undo hint; on the right
//! the zoom level and the Fuji and git versions. The repository's path
//! opens the bar.

use git_core::ops::OpState;
use git_core::refs::HeadState;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, h_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Context, Div, Hsla, InteractiveElement as _, IntoElement, ParentElement as _, SharedString,
    StatefulInteractiveElement as _, Styled as _, Window, div, px,
};

use crate::background_fetch::FetchBadge;
use crate::icons::IconName;
use crate::repo_view::{RepoView, op_state_name};
use crate::theme;

/// Text describing the operation in progress ("Rebasing 2/5 onto 1a2b3c4").
pub fn op_state_text(state: &OpState) -> String {
    match state {
        OpState::Rebase(r) => {
            let mut s = String::from("Rebasing");
            if let Some(b) = &r.head_name {
                s.push(' ');
                s.push_str(b);
            }
            if r.total > 0 {
                s.push_str(&format!(" {}/{}", r.step, r.total));
            }
            if let Some(onto) = &r.onto {
                s.push_str(&format!(" onto {}", onto.short()));
            }
            s
        }
        OpState::Merge { head } => match head {
            Some(h) => format!("Merging {}", h.short()),
            None => "Merging".into(),
        },
        OpState::CherryPick { head } => match head {
            Some(h) => format!("Cherry-picking {}", h.short()),
            None => "Cherry-picking".into(),
        },
        OpState::Revert { head } => match head {
            Some(h) => format!("Reverting {}", h.short()),
            None => "Reverting".into(),
        },
        OpState::Bisect => "Bisecting".into(),
    }
}

/// "Rebase paused at 1a2b3c4 for editing" when an interactive rebase
/// stopped at a commit without conflicts (an `edit` stop).
pub fn paused_text(state: &OpState, conflicts: usize) -> Option<String> {
    match state {
        OpState::Rebase(r) if r.interactive && conflicts == 0 => r
            .stopped_at
            .as_ref()
            .map(|oid| format!("Rebase paused at {} for editing", oid.short())),
        _ => None,
    }
}

/// Height of the status bar.
pub const STATUS_BAR_H: gpui_kit::Pixels = px(26.);

/// An icon + text item of the status bar.
fn item(icon: IconName, text: impl Into<SharedString>, color: Hsla, icon_color: Hsla) -> Div {
    h_flex()
        .flex_none()
        .gap_1()
        .items_center()
        .text_color(color)
        .child(Icon::new(icon).size(px(12.)).text_color(icon_color))
        .child(div().whitespace_nowrap().child(text.into()))
}

pub fn render(
    view: &RepoView,
    _window: &mut Window,
    cx: &mut Context<RepoView>,
) -> impl IntoElement {
    let model = view.model();
    let muted = cx.theme().muted_foreground;
    let fg = cx.theme().foreground;
    let head = match model.refs.as_ref().map(|r| &r.head) {
        Some(HeadState::Branch(b)) => item(IconName::GitBranch, b.clone(), fg, muted),
        Some(HeadState::Detached(oid)) => item(
            IconName::GitCommitHorizontal,
            format!("detached at {}", oid.short()),
            fg,
            muted,
        ),
        Some(HeadState::Unborn(b)) => item(
            IconName::GitBranch,
            format!("{b} (no commits yet)"),
            fg,
            muted,
        ),
        None => item(IconName::GitBranch, "Loading…", muted, muted),
    };
    let ab = model
        .refs
        .as_ref()
        .and_then(|r| r.head_branch())
        .and_then(|b| b.ahead_behind);
    let conflicts = model.status.conflicted().len();
    let changes = model.status.entries.len();
    // Narrow windows: drop the versions, then shorten labels, so the
    // repository's own state keeps its room.
    let w = view.body_width();
    let compact = w > 0. && w < COMPACT_BELOW;
    let tight = w > 0. && w < TIGHT_BELOW;

    let mut bar = h_flex()
        .h(STATUS_BAR_H)
        .px(theme::PAD_X)
        .map(|d| if tight { d.gap_3() } else { d.gap_4() })
        .flex_none()
        .items_center()
        .overflow_hidden()
        .border_t_1()
        .border_color(theme::hairline(cx))
        .bg(cx.theme().status_bar)
        .text_xs()
        .text_color(muted)
        .child(repo_path_item(&model.repo.workdir, muted, fg))
        .child(head)
        .when_some(ab.filter(|ab| ab.ahead > 0 || ab.behind > 0), |el, ab| {
            el.child(
                h_flex()
                    .flex_none()
                    .gap_2()
                    .when(ab.ahead > 0, |d| {
                        d.child(
                            div()
                                .text_color(theme::ahead(cx))
                                .child(if tight {
                                    format!("↑{}", ab.ahead)
                                } else {
                                    format!("↑{} ahead", ab.ahead)
                                }),
                        )
                    })
                    .when(ab.behind > 0, |d| {
                        d.child(
                            div()
                                .text_color(theme::behind(cx))
                                .child(if tight {
                                    format!("↓{}", ab.behind)
                                } else {
                                    format!("↓{} behind", ab.behind)
                                }),
                        )
                    }),
            )
        })
        .when(changes > 0, |el| {
            el.child(item(
                IconName::FileDiff,
                if tight { changes.to_string() } else { format!("{changes} changed") },
                muted,
                muted,
            ))
        });

    if let Some(state) = &model.op_state {
        let name = op_state_name(Some(state));
        bar = bar.child(
            h_flex()
                .flex_shrink(1.)
                .min_w_0()
                .gap_1()
                .items_center()
                .child(item(
                    IconName::GitMergeConflict,
                    paused_text(state, conflicts).unwrap_or_else(|| op_state_text(state)),
                    theme::conflict(cx),
                    theme::conflict(cx),
                ))
                .when(conflicts > 0 && !compact, |el| {
                    el.child(
                        div()
                            .flex_none()
                            .whitespace_nowrap()
                            .text_color(theme::conflict(cx))
                            .child(format!("· {conflicts} conflicted")),
                    )
                })
                .when(conflicts > 0, |el| {
                    el.child(
                        Button::new("op-resolve")
                            .xsmall()
                            .primary()
                            .label(if compact { "Resolve" } else { "Resolve Conflicts" })
                            .on_click(cx.listener(|_, _, w, cx| {
                                crate::conflict_view::open(cx.entity(), None, w, cx)
                            })),
                    )
                })
                .when(!matches!(state, OpState::Bisect), |el| {
                    el.child(
                        Button::new("op-continue")
                            .xsmall()
                            .when(conflicts == 0, |b| b.primary())
                            .label("Continue")
                            .on_click(cx.listener(|this, _, w, cx| this.continue_operation(w, cx))),
                    )
                })
                .when(
                    matches!(state, OpState::Rebase(_) | OpState::CherryPick { .. }),
                    |el| {
                        el.child(
                            Button::new("op-skip")
                                .xsmall()
                                .label("Skip")
                                .on_click(cx.listener(|this, _, w, cx| this.skip_operation(w, cx))),
                        )
                    },
                )
                .child(
                    Button::new("op-abort")
                        .xsmall()
                        .danger()
                        .label(if compact { "Abort".to_string() } else { format!("Abort {name}") })
                        .on_click(cx.listener(|this, _, w, cx| this.abort_operation(w, cx))),
                ),
        );
    }

    if model.op_state.is_none() && conflicts > 0 {
        // Conflicts left by a stash apply / pop or `checkout -m`.
        bar = bar.child(
            h_flex()
                .flex_none()
                .gap_1()
                .items_center()
                .child(item(
                    IconName::GitMergeConflict,
                    format!("{conflicts} conflicted"),
                    theme::conflict(cx),
                    theme::conflict(cx),
                ))
                .child(
                    Button::new("op-resolve")
                        .xsmall()
                        .primary()
                        .label("Resolve Conflicts")
                        .on_click(cx.listener(|_, _, w, cx| {
                            crate::conflict_view::open(cx.entity(), None, w, cx)
                        })),
                ),
        );
    }

    bar = bar.child(div().flex_1().min_w_0());

    if let Some(err) = view.load_error() {
        let tip: SharedString = err.clone();
        bar = bar.child(
            div()
                .id("load-error")
                .role(gpui_kit::Role::Label)
                .aria_label(format!("Error: {err}"))
                .min_w_0()
                .overflow_hidden()
                .child(item(
                    IconName::TriangleAlert,
                    err.clone(),
                    theme::removed(cx),
                    theme::removed(cx),
                ))
                .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx)),
        );
    }
    for op in view.running_ops() {
        let text = match &op.progress {
            Some(p) => format!("{} — {p}", op.label),
            None => format!("{}…", op.label),
        };
        bar = bar.child(
            h_flex()
                .flex_none()
                .gap_1()
                .items_center()
                .text_color(fg)
                .child(Spinner::new().xsmall().color(theme::accent(cx)))
                .child(div().whitespace_nowrap().child(text)),
        );
    }
    if view.is_loading() && view.running_ops().is_empty() {
        bar = bar.child(
            h_flex()
                .flex_none()
                .gap_1()
                .items_center()
                .child(Spinner::new().xsmall().color(muted))
                .child(div().child("Refreshing")),
        );
    }
    if view.background_fetch.running && view.running_ops().is_empty() {
        bar = bar.child(
            h_flex()
                .flex_none()
                .gap_1()
                .items_center()
                .child(Spinner::new().xsmall().color(muted))
                .child(div().child("Fetching…")),
        );
    } else {
        match view.background_fetch.badge(std::time::Instant::now()) {
            Some(FetchBadge::Fetched(text)) => {
                if !tight {
                    bar = bar.child(item(IconName::CloudDownload, text, muted, muted));
                }
            }
            Some(FetchBadge::Failed { text, error }) => {
                let tip: SharedString = format!("Background fetch failed:\n{error}").into();
                bar = bar.child(
                    div()
                        .id("fetch-failed")
                        .role(gpui_kit::Role::Label)
                        .aria_label(tip.clone())
                        .child(item(
                            IconName::TriangleAlert,
                            text.trim_start_matches('⚠').trim_start().to_string(),
                            theme::modified(cx),
                            theme::modified(cx),
                        ))
                        .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx)),
                );
            }
            None => {
                // Nothing fetched in this session: when the last fetch ran.
                if let Some(text) = fetch_head_age(&model.repo).filter(|_| !tight) {
                    bar = bar.child(item(IconName::CloudDownload, text, muted, muted));
                }
            }
        }
    }
    if let Some(label) = &model.undo.undo_label {
        bar = bar.child(
            h_flex()
                .flex_none()
                .gap_1()
                .items_center()
                .child(crate::ui::kbd("⌘Z", cx))
                .child(
                    div()
                        .max_w(px(if compact { 140. } else { 260. }))
                        .overflow_hidden()
                        .text_ellipsis()
                        .whitespace_nowrap()
                        .child(format!("undoes “{label}”")),
                ),
        );
    }
    view.usage_item
        .update(cx, |item, cx| item.set_tight(tight, cx));
    bar = bar.child(view.usage_item.clone());
    view.stats_item
        .update(cx, |item, cx| item.set_tight(tight, cx));
    bar = bar.child(view.stats_item.clone());
    let zoomed = crate::zoom::current(cx) != 100;
    bar.when(zoomed || !tight, |b| b.child(zoom_item(cx)))
        .when(!compact, |b| b.child(versions_item(muted)))
}

/// Body width under which the versions go and labels shorten.
const COMPACT_BELOW: f32 = 1000.;
const TIGHT_BELOW: f32 = 760.;

/// The repository's folder, `~`-shortened, with the full path on hover.
fn repo_path_item(workdir: &std::path::Path, muted: Hsla, fg: Hsla) -> impl IntoElement {
    let full: SharedString = workdir.display().to_string().into();
    let text = crate::pickers::tilde(workdir, crate::pickers::home_dir().as_deref());
    div()
        .id("repo-path")
        .role(gpui_kit::Role::Label)
        .aria_label(format!("Repository folder {full}"))
        .flex_shrink(1.)
        .min_w(px(60.))
        .max_w(px(320.))
        .overflow_hidden()
        .child(
            h_flex()
                .gap_1()
                .items_center()
                .child(Icon::new(IconName::Folder).size(px(12.)).text_color(muted))
                .child(
                    div()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_color(fg)
                        .child(text),
                ),
        )
        .tooltip(move |window, cx| Tooltip::new(full.clone()).build(window, cx))
}

/// "Fetched 4 min ago" from `FETCH_HEAD`'s time, for fetches made before
/// this session (by fuji or anything else).
fn fetch_head_age(repo: &git_core::Repo) -> Option<String> {
    let modified = [repo.git_path("FETCH_HEAD"), repo.common_dir.join("FETCH_HEAD")]
        .iter()
        .find_map(|p| std::fs::metadata(p).and_then(|m| m.modified()).ok())?;
    let age = std::time::SystemTime::now()
        .duration_since(modified)
        .unwrap_or_default();
    let now = std::time::Instant::now();
    let then = now.checked_sub(age)?;
    Some(format!(
        "Fetched {}",
        crate::background_fetch::ago(now, then)
    ))
}

/// The zoom level; click for Actual Size.
fn zoom_item(cx: &mut Context<RepoView>) -> impl IntoElement {
    let pct = crate::zoom::current(cx);
    let hover = cx.theme().list_hover;
    div()
        .id("zoom-level")
        .role(gpui_kit::Role::Button)
        .aria_label(format!("Zoom {pct}%, press for actual size"))
        .flex_none()
        .px_1()
        .rounded(theme::CHIP_RADIUS)
        .hover(move |s| s.bg(hover))
        .child(format!("{pct}%"))
        .tooltip(|window, cx| {
            Tooltip::new(crate::ui::keys("Zoom (⌘= / ⌘-), click for Actual Size")).build(window, cx)
        })
        .on_click(|_, window, cx| {
            window.dispatch_action(Box::new(crate::actions::ResetZoom), cx)
        })
}

/// "Fuji 0.1.0 · git 2.39.5".
fn versions_item(muted: Hsla) -> impl IntoElement {
    let mut text = format!("Fuji {}", env!("CARGO_PKG_VERSION"));
    if let Some(v) = git_core::cli::git_version() {
        text.push_str(&format!(" · git {v}"));
    }
    div()
        .flex_none()
        .whitespace_nowrap()
        .text_color(muted.opacity(0.8))
        .child(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use git_core::Oid;
    use git_core::ops::RebaseState;

    #[test]
    fn describes_operations() {
        let r = OpState::Rebase(RebaseState {
            interactive: false,
            step: 2,
            total: 5,
            head_name: Some("feature".into()),
            onto: Some(Oid("1234567890".into())),
            stopped_at: None,
        });
        assert_eq!(op_state_text(&r), "Rebasing feature 2/5 onto 1234567");
        assert_eq!(op_state_text(&OpState::Merge { head: None }), "Merging");
        assert_eq!(op_state_text(&OpState::Bisect), "Bisecting");
        assert_eq!(paused_text(&r, 0), None, "not interactive");
        let paused = OpState::Rebase(RebaseState {
            interactive: true,
            step: 2,
            total: 5,
            head_name: Some("feature".into()),
            onto: None,
            stopped_at: Some(Oid("abcdef0123".into())),
        });
        assert_eq!(
            paused_text(&paused, 0).as_deref(),
            Some("Rebase paused at abcdef0 for editing")
        );
        assert_eq!(
            paused_text(&paused, 1),
            None,
            "conflicts are not an edit stop"
        );
    }
}
