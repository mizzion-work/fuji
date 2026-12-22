//! Worktrees ▸ Clean Up…: every linked worktree with what makes it worth
//! removing (merged, its remote branch deleted, idle, large, folder gone)
//! and what removing it would lose (uncommitted changes, commits that live
//! only here, a lock, agents or Run commands still running in it). The
//! person ticks rows (safe suggestions come ticked), then confirms a list
//! of what goes; the worktrees are removed with their branches.
//!
//! Facts come from `git_core::cleanup`; folder sizes are measured in the
//! background one worktree at a time and fill in while the dialog is open.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::{Rc, Weak};

use git_core::board_store;
use git_core::cleanup::{self, CleanupEntry, Merged, Removal};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Sizable as _, WindowExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, FontWeight, InteractiveElement as _, IntoElement,
    ParentElement as _, SharedString, Styled as _, Window, div, px,
};

use super::WorktreeBoard;
use crate::repo_view::{GitOp, RefreshScope};
use crate::theme;

/// One row of the dialog.
#[derive(Debug, Clone)]
pub(super) struct Item {
    pub entry: CleanupEntry,
    /// Bytes on disk; `None` while measuring.
    pub size: Option<u64>,
    /// Terminals, agents, Run commands and agent chats in it, in any tab.
    pub running: Vec<String>,
    /// Another Fuji tab has this worktree open.
    pub open_elsewhere: bool,
    /// It is this tab's own worktree: can't be removed from here.
    pub this_tab: bool,
    pub checked: bool,
}

impl Item {
    pub fn removable(&self) -> bool {
        !self.this_tab
    }

    /// Ticked when the dialog opens: suggested, loses nothing, nothing
    /// runs there.
    pub fn preselect(&self, now: i64) -> bool {
        self.removable()
            && self.entry.suggested(now)
            && self.entry.is_safe()
            && self.running.is_empty()
            && !self.open_elsewhere
    }

    pub fn is_large(&self) -> bool {
        self.size.is_some_and(|s| s >= cleanup::LARGE_BYTES)
    }

    /// Why it's listed: short chips.
    pub fn reasons(&self, base: &str, now: i64) -> Vec<String> {
        let e = &self.entry;
        let mut out = Vec::new();
        if e.missing {
            out.push("Folder missing".into());
        }
        match e.merged {
            Merged::Yes => out.push(format!("✓ Merged into {base}")),
            Merged::NoCommits => out.push("No commits".into()),
            Merged::No => {}
        }
        if e.upstream_gone {
            out.push("Remote branch deleted".into());
        }
        if let Some(d) = e.idle_days(now)
            && d >= cleanup::IDLE_DAYS
        {
            out.push(format!("Idle {d}d"));
        }
        out
    }

    /// What removing it would lose or disturb, one line each.
    pub fn warnings(&self, base: &str) -> Vec<String> {
        let e = &self.entry;
        let mut out = Vec::new();
        if self.this_tab {
            out.push("Open in this tab: remove it from another tab".into());
            return out;
        }
        let n = e.dirty();
        if n > 0 {
            out.push(format!(
                "{n} uncommitted change{} will be lost",
                if n == 1 { "" } else { "s" }
            ));
        }
        let c = e.unsaved_commits;
        if c > 0 {
            out.push(format!(
                "{c} commit{} not pushed and not on {base} will be lost",
                if c == 1 { "" } else { "s" }
            ));
        }
        if let Some(reason) = &e.worktree.locked {
            out.push(if reason.is_empty() {
                "Locked: it will be unlocked".into()
            } else {
                format!("Locked ({reason}): it will be unlocked")
            });
        }
        for r in &self.running {
            out.push(format!("Still running: {r}"));
        }
        if self.open_elsewhere {
            out.push("Open in another Fuji tab".into());
        }
        out
    }

    fn removal(&self) -> Removal {
        let e = &self.entry;
        Removal {
            path: e.worktree.path.clone(),
            branch: e.worktree.branch.clone(),
            head: e.worktree.head.clone(),
            discard_changes: e.dirty() > 0,
            unlock: e.worktree.locked.is_some(),
            missing: e.missing,
        }
    }
}

/// Suggested first, then idle (longest first), then the rest.
pub(super) fn sort(items: &mut [Item], now: i64) {
    items.sort_by_key(|it| {
        (
            !it.entry.suggested(now),
            !it.entry.is_idle(now),
            std::cmp::Reverse(it.entry.idle_days(now).unwrap_or(0)),
            it.entry.name(),
        )
    });
}

/// The confirm dialog's text: one paragraph per worktree, warnings under it.
pub(super) fn confirm_text(items: &[&Item], base: &str) -> String {
    let mut out = String::from("Deletes each folder and its branch:");
    for it in items {
        let e = &it.entry;
        out += &format!("\n• {} — {}", e.name(), e.worktree.path.display());
        if let Some(s) = it.size {
            out += &format!(" ({})", cleanup::human_size(s));
        }
        for w in it.warnings(base) {
            out += &format!("\n    ⚠ {w}");
        }
    }
    if items.iter().any(|i| !i.running.is_empty()) {
        out += "\n\nRemote branches stay. Stop what still runs first, or it keeps running in a deleted folder.";
    } else {
        out += "\n\nRemote branches stay.";
    }
    out
}

#[derive(Default)]
pub(super) struct State {
    pub loading: bool,
    pub error: Option<String>,
    pub items: Vec<Item>,
    pub base: String,
    pub now: i64,
    pub measuring: bool,
}

impl WorktreeBoard {
    pub(crate) fn open_cleanup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let state = Rc::new(RefCell::new(State {
            loading: true,
            base: self.base_name(),
            now: board_store::now(),
            ..State::default()
        }));
        let workdir = self.workdir(cx);
        let base = self.base_name();
        let weak = Rc::downgrade(&state);
        let pane = cx.entity().downgrade();
        let handle = self.window;
        cx.spawn(async move |_, cx| {
            let wd = workdir.clone();
            let b = base.clone();
            let result = cx
                .background_spawn(async move { cleanup::entries(&wd, &b) })
                .await;
            let paths = cx.update(|cx| {
                let Some(state) = weak.upgrade() else {
                    return Vec::new();
                };
                let mut s = state.borrow_mut();
                s.loading = false;
                match result {
                    Ok(entries) => {
                        s.items = entries
                            .into_iter()
                            .map(|e| item_for(e, &workdir, cx))
                            .collect();
                        let now = s.now;
                        for it in &mut s.items {
                            it.checked = it.preselect(now);
                        }
                        sort(&mut s.items, now);
                        s.measuring = true;
                    }
                    Err(e) => s.error = Some(e.to_string()),
                }
                refresh(handle, cx);
                s.items
                    .iter()
                    .filter(|i| !i.entry.missing)
                    .map(|i| i.entry.worktree.path.clone())
                    .collect::<Vec<PathBuf>>()
            });
            for path in paths {
                if weak.upgrade().is_none() {
                    return;
                }
                let p = path.clone();
                let size = cx
                    .background_spawn(async move { cleanup::disk_usage(&p) })
                    .await;
                let Some(state) = weak.upgrade() else { return };
                if let Some(it) = state
                    .borrow_mut()
                    .items
                    .iter_mut()
                    .find(|i| i.entry.worktree.path == path)
                {
                    it.size = Some(size);
                }
                cx.update(|cx| refresh(handle, cx));
            }
            if let Some(state) = weak.upgrade() {
                state.borrow_mut().measuring = false;
                cx.update(|cx| refresh(handle, cx));
            }
        })
        .detach();
        cleanup_dialog(window, cx, state, pane);
    }

    fn remove_cleanup(&mut self, items: Vec<Item>, window: &mut Window, cx: &mut Context<Self>) {
        let n = items.len();
        let label = if n == 1 {
            format!("Remove worktree {}", items[0].entry.name())
        } else {
            format!("Remove {n} worktrees")
        };
        let common = self.common_dir(cx);
        let task = self.repo_view.update(cx, |rv, cx| {
            rv.run_git_op(
                GitOp::new(label).refresh(RefreshScope::FULL),
                move |ctx| {
                    let mut errors = Vec::new();
                    let mut freed = 0u64;
                    let mut removed = 0usize;
                    for it in items {
                        let key = it.entry.name();
                        match cleanup::remove(&ctx.repo, &it.removal()) {
                            Ok(()) => {
                                removed += 1;
                                freed += it.size.unwrap_or(0);
                                board_store::update(&common, |d| {
                                    d.items.remove(&key);
                                })
                                .ok();
                            }
                            Err(e) => errors.push(format!("{key}: {e}")),
                        }
                    }
                    Ok((removed, freed, errors))
                },
                window,
                cx,
            )
        });
        cx.spawn(async move |this, cx| {
            let (removed, freed, errors) = task.await.unwrap_or_default();
            this.update(cx, |this, cx| {
                if removed > 0 {
                    let what = if removed == 1 {
                        "1 worktree".to_string()
                    } else {
                        format!("{removed} worktrees")
                    };
                    let msg = if freed > 0 {
                        format!(
                            "Removed {what} and their branches; freed {}.",
                            cleanup::human_size(freed)
                        )
                    } else {
                        format!("Removed {what} and their branches.")
                    };
                    this.notify_info(msg, cx);
                }
                if !errors.is_empty() {
                    this.notify_error("Couldn't remove", errors.join("\n"), cx);
                }
                this.marked.clear();
                this.review = false;
                this.reload(cx);
            })
            .ok();
        })
        .detach();
    }
}

fn refresh(handle: gpui_kit::AnyWindowHandle, cx: &mut App) {
    handle.update(cx, |_, window, _| window.refresh()).ok();
}

/// What else Fuji knows about the worktree: what runs in it, where it's
/// open.
fn item_for(entry: CleanupEntry, this_workdir: &std::path::Path, cx: &App) -> Item {
    let canon =
        |p: &std::path::Path| git_core::cli::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    let path = canon(&entry.worktree.path);
    let this_tab = canon(this_workdir) == path;
    let mut running = Vec::new();
    let mut open_elsewhere = false;
    if !entry.missing {
        for r in crate::workspace::open_repos(cx) {
            let rv = r.view.read(cx);
            if canon(&r.path) == path && !this_tab {
                open_elsewhere = true;
            }
            for l in rv.terminal_panel().read(cx).running_labels_in(&path, cx) {
                if !running.contains(&l) {
                    running.push(l);
                }
            }
            let chat = rv.agent_chat().read(cx);
            if chat.is_running() && canon(chat.workdir()).starts_with(&path) {
                let l = format!("Agent chat · {}", chat.agent_name());
                if !running.contains(&l) {
                    running.push(l);
                }
            }
        }
    }
    Item {
        entry,
        size: None,
        running,
        open_elsewhere,
        this_tab,
        checked: false,
    }
}

fn cleanup_dialog(
    window: &mut Window,
    cx: &mut App,
    state: Rc<RefCell<State>>,
    pane: gpui_kit::WeakEntity<WorktreeBoard>,
) {
    window.open_dialog(cx, move |dialog, _window, cx| {
        let s = state.borrow();
        let muted = cx.theme().muted_foreground;
        let warn = theme::modified(cx);
        let base = s.base.clone();
        let now = s.now;
        let picked: Vec<&Item> = s.items.iter().filter(|i| i.checked).collect();
        let n = picked.len();
        let frees: u64 = picked.iter().filter_map(|i| i.size).sum();
        let still_measuring = picked.iter().any(|i| i.size.is_none() && !i.entry.missing);
        let total: u64 = s.items.iter().filter_map(|i| i.size).sum();

        let body: AnyElement = if s.loading {
            div()
                .text_sm()
                .text_color(muted)
                .child("Looking at the worktrees…")
                .into_any_element()
        } else if let Some(e) = &s.error {
            div()
                .text_sm()
                .text_color(warn)
                .child(format!("Couldn't list the worktrees: {e}"))
                .into_any_element()
        } else if s.items.is_empty() {
            div()
                .text_sm()
                .text_color(muted)
                .child("No linked worktrees: nothing to clean up.")
                .into_any_element()
        } else {
            let rows = s
                .items
                .iter()
                .enumerate()
                .map(|(ix, it)| row(ix, it, &base, now, state.clone(), cx));
            div()
                .id("cleanup-rows")
                .max_h(px(420.))
                .overflow_y_scrollbar()
                .child(v_flex().children(rows))
                .into_any_element()
        };

        let select = |id: &'static str, label: &'static str, suggested: bool| {
            let state = state.clone();
            Button::new(id)
                .xsmall()
                .ghost()
                .label(label)
                .on_click(move |_, window, _| {
                    let mut s = state.borrow_mut();
                    let now = s.now;
                    for it in &mut s.items {
                        it.checked = suggested && it.preselect(now);
                    }
                    window.refresh();
                })
        };

        let summary = if s.loading || s.items.is_empty() {
            String::new()
        } else {
            let mut t = format!(
                "{} worktree{}",
                s.items.len(),
                if s.items.len() == 1 { "" } else { "s" }
            );
            if total > 0 {
                t += &format!(", {} on disk", cleanup::human_size(total));
            }
            if s.measuring {
                t += " (measuring…)";
            }
            t
        };

        let remove = {
            let state = state.clone();
            let pane = pane.clone();
            move |window: &mut Window, cx: &mut App| {
                let s = state.borrow();
                let items: Vec<Item> = s
                    .items
                    .iter()
                    .filter(|i| i.checked && i.removable())
                    .cloned()
                    .collect();
                if items.is_empty() {
                    return;
                }
                let refs: Vec<&Item> = items.iter().collect();
                let message = confirm_text(&refs, &s.base);
                drop(s);
                let title = if items.len() == 1 {
                    format!("Remove {}?", items[0].entry.name())
                } else {
                    format!("Remove {} worktrees?", items.len())
                };
                window.close_dialog(cx);
                let pane = pane.clone();
                crate::dialogs::confirm(
                    window,
                    cx,
                    title,
                    message,
                    "Remove",
                    true,
                    move |window, cx| {
                        let items = items.clone();
                        pane.update(cx, |this, cx| this.remove_cleanup(items, window, cx))
                            .ok();
                    },
                );
            }
        };

        let ok_label = if n == 0 {
            "Remove…".to_string()
        } else if frees > 0 {
            format!(
                "Remove {n}… (frees {}{})",
                cleanup::human_size(frees),
                if still_measuring { "+" } else { "" }
            )
        } else {
            format!("Remove {n}…")
        };

        dialog
            .title("Clean up worktrees")
            .w(px(680.))
            .child(
                v_flex()
                    .gap_2()
                    .text_sm()
                    .child(div().text_xs().text_color(muted).child(format!(
                        "Merged, remote branch deleted, idle for {}+ days or {}+ on disk are \
                         listed first. Ones that lose nothing and run nothing are ticked.",
                        cleanup::IDLE_DAYS,
                        cleanup::human_size(cleanup::LARGE_BYTES)
                    )))
                    .child(
                        h_flex()
                            .gap_1()
                            .items_center()
                            .child(select("cleanup-suggested", "Select suggested", true))
                            .child(select("cleanup-none", "Select none", false))
                            .child(div().flex_1())
                            .child(div().text_xs().text_color(muted).child(summary)),
                    )
                    .child(body),
            )
            .footer({
                let remove = Rc::new(remove);
                h_flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("cleanup-cancel")
                            .label("Cancel")
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(
                        Button::new("cleanup-ok")
                            .danger()
                            .label(ok_label)
                            .disabled(n == 0)
                            .on_click(move |_, window, cx| remove(window, cx)),
                    )
            })
    });
}

fn row(
    ix: usize,
    it: &Item,
    base: &str,
    now: i64,
    state: Rc<RefCell<State>>,
    cx: &App,
) -> AnyElement {
    let t = cx.theme();
    let muted = t.muted_foreground;
    let warn = theme::modified(cx);
    let e = &it.entry;
    let mut chips: Vec<AnyElement> = it
        .reasons(base, now)
        .into_iter()
        .map(|r| chip(r, cx))
        .collect();
    match it.size {
        Some(s) => {
            let text = if it.is_large() {
                format!("▲ {}", cleanup::human_size(s))
            } else {
                cleanup::human_size(s)
            };
            chips.push(chip(text, cx));
        }
        None if !e.missing => chips.push(
            div()
                .text_xs()
                .text_color(muted)
                .child("measuring…")
                .into_any_element(),
        ),
        None => {}
    }
    let warnings = it.warnings(base);
    let weak: Weak<RefCell<State>> = Rc::downgrade(&state);
    let checkbox = Checkbox::new(("cleanup-pick", ix))
        .checked(it.checked)
        .disabled(!it.removable())
        .accessibility_label(SharedString::from(format!("Remove {}", e.name())))
        .on_click(move |v: &bool, window, _| {
            if let Some(state) = weak.upgrade()
                && let Some(it) = state.borrow_mut().items.get_mut(ix)
            {
                it.checked = *v;
            }
            window.refresh();
        });
    h_flex()
        .id(("cleanup-row", ix))
        .w_full()
        .gap_2()
        .py_1p5()
        .items_start()
        .border_b_1()
        .border_color(theme::hairline(cx))
        .child(div().pt_0p5().child(checkbox))
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_0p5()
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .flex_wrap()
                        .child(div().font_weight(FontWeight::SEMIBOLD).child(e.name()))
                        .children(chips),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(muted)
                        .truncate()
                        .child(e.worktree.path.display().to_string()),
                )
                .when(!warnings.is_empty(), |d| {
                    d.children(
                        warnings
                            .into_iter()
                            .map(|w| div().text_xs().text_color(warn).child(format!("⚠ {w}"))),
                    )
                }),
        )
        .into_any_element()
}

fn chip(text: impl Into<SharedString>, cx: &App) -> AnyElement {
    div()
        .flex_none()
        .px_1p5()
        .rounded(px(4.))
        .border_1()
        .border_color(theme::hairline(cx))
        .text_xs()
        .text_color(cx.theme().muted_foreground)
        .child(text.into())
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use git_core::worktree::{AheadBehind, Worktree};

    fn entry(name: &str) -> CleanupEntry {
        CleanupEntry {
            worktree: Worktree {
                path: PathBuf::from(format!("/src/{name}")),
                head: Some("a".repeat(40)),
                branch: Some(name.into()),
                is_main: false,
                is_bare: false,
                is_detached: false,
                locked: None,
                prunable: None,
                changed_files: Some(0),
                ahead_behind: Some(AheadBehind {
                    ahead: 0,
                    behind: 0,
                }),
            },
            missing: false,
            merged: Merged::No,
            upstream_gone: false,
            unsaved_commits: 0,
            last_active: 1_000,
        }
    }

    fn item(e: CleanupEntry) -> Item {
        Item {
            entry: e,
            size: None,
            running: Vec::new(),
            open_elsewhere: false,
            this_tab: false,
            checked: false,
        }
    }

    #[test]
    fn preselects_only_safe_suggestions() {
        let now = 1_000 + 30 * 86_400;
        let mut merged = entry("merged");
        merged.merged = Merged::Yes;
        assert!(item(merged.clone()).preselect(now));

        let mut running = item(merged.clone());
        running.running.push("Claude Code · merged".into());
        assert!(!running.preselect(now));
        assert!(running.warnings("main")[0].contains("Still running"));

        let mut dirty = merged.clone();
        dirty.worktree.changed_files = Some(2);
        let d = item(dirty);
        assert!(!d.preselect(now));
        assert_eq!(
            d.warnings("main"),
            vec!["2 uncommitted changes will be lost"]
        );

        let mut gone = entry("pr");
        gone.upstream_gone = true;
        gone.unsaved_commits = 3;
        let g = item(gone);
        assert!(
            !g.preselect(now),
            "squash-merged maybe, but commits only here"
        );
        assert!(g.warnings("main")[0].contains("3 commits not pushed and not on main"));

        let work = item(entry("work"));
        assert!(!work.preselect(now));

        let mut this = item(merged);
        this.this_tab = true;
        assert!(!this.removable() && !this.preselect(now));
    }

    #[test]
    fn reasons_and_order() {
        let now = 1_000 + 10 * 86_400;
        let mut m = entry("b-merged");
        m.merged = Merged::Yes;
        let idle = entry("c-idle");
        let mut fresh = entry("a-fresh");
        fresh.last_active = now;
        let mut items = vec![item(fresh), item(idle), item(m)];
        sort(&mut items, now);
        let names: Vec<String> = items.iter().map(|i| i.entry.name()).collect();
        assert_eq!(names, ["b-merged", "c-idle", "a-fresh"]);
        assert_eq!(
            items[0].reasons("main", now),
            vec!["✓ Merged into main", "Idle 10d"]
        );
        let text = confirm_text(&[&items[0]], "main");
        assert!(text.contains("b-merged — /src/b-merged"));
        assert!(text.ends_with("Remote branches stay."));
    }
}
