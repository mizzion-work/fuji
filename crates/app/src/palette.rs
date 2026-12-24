//! CONTRACT: the command palette (⌘K / ⌘⇧P): a modal list of every command
//! with a fuzzy filter.
//!
//! * Entry point: `palette::open(repo: Entity<RepoView>, window, cx)`, called
//!   by `RepoView` on the `CommandPalette` action (the `Workspace` handles the
//!   action itself when no repository is open and passes no repo: see
//!   [`open_global`]).
//! * Commands come from `actions::all_commands()` (`CommandEntry { category,
//!   name, action }`); adding an action there makes it appear here. Running
//!   one closes the dialog, focuses the repository tab and dispatches the
//!   action, so it reaches the same handler as its menu item / shortcut.
//! * Matching is the pure [`filter_commands`] (unit tested): case-insensitive
//!   subsequence match, ranked by contiguity and word starts.
//! * `PalettePane` is the entity shown inside the dialog; other agents may
//!   extend it (branches, files, recent repos) but must keep `open`,
//!   `open_global` and `filter_commands`.

use std::rc::Rc;

use gpui_kit::component::input::{Input, InputEvent, InputState, MoveDown, MoveUp};
use gpui_kit::component::kbd::Kbd;
use gpui_kit::component::{ActiveTheme as _, Icon, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, AppContext as _, ClickEvent, Context, Entity, FocusHandle, Focusable as _,
    InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, Window, div, px,
    TestSupportExt as _,
};

use crate::actions::{CommandEntry, all_commands};
use crate::icons::IconName;
use crate::repo_view::RepoView;

/// Max rows shown at once.
const MAX_ROWS: usize = 14;

/// Score of `query` against `text`, `None` if `query` is not a subsequence.
/// Higher is better.
pub fn fuzzy_score(query: &str, text: &str) -> Option<i64> {
    let q: Vec<char> = query
        .to_lowercase()
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    if q.is_empty() {
        return Some(0);
    }
    let t: Vec<char> = text.to_lowercase().chars().collect();
    // From every place it can start: "worktrees" in "Show Worktrees" is the
    // word, not the `w` of "Show" and the rest.
    let best = (0..t.len())
        .filter(|&start| t[start] == q[0])
        .filter_map(|start| score_from(start, &q, &t))
        .max()?;
    Some(best * 100 - t.len() as i64)
}

/// Score of `q` in `t` taking the first match of each letter from `start` on.
fn score_from(start: usize, q: &[char], t: &[char]) -> Option<i64> {
    let mut score = 0i64;
    let mut qi = 0;
    let mut prev: Option<usize> = None;
    for (ti, &c) in t.iter().enumerate().skip(start) {
        if qi < q.len() && c == q[qi] {
            score += 1;
            if prev == Some(ti.wrapping_sub(1)) {
                score += 5; // contiguous
            }
            if ti == 0 || !t[ti - 1].is_alphanumeric() {
                score += 8; // word start
            }
            prev = Some(ti);
            qi += 1;
        }
    }
    (qi == q.len()).then_some(score)
}

/// Indices into `entries` matching `query`, best first. An empty query keeps
/// the original order.
pub fn filter_commands(query: &str, entries: &[CommandEntry]) -> Vec<usize> {
    let mut hits: Vec<(i64, usize)> = entries
        .iter()
        .enumerate()
        .filter_map(|(i, e)| {
            let by_name = fuzzy_score(query, e.name);
            let by_full = fuzzy_score(query, &format!("{} {}", e.category, e.name)).map(|s| s - 1);
            by_name.max(by_full).map(|s| (s, i))
        })
        .collect();
    if !query.trim().is_empty() {
        hits.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    }
    hits.into_iter().map(|(_, i)| i).collect()
}

/// Opens the palette for a repository tab. Safe to call from inside a
/// `RepoView` update (the dialog opens on the next effect cycle).
pub fn open(repo: Entity<RepoView>, window: &mut Window, cx: &mut App) {
    window.defer(cx, move |window, cx| {
        let target = repo.read(cx).focus_handle(cx);
        show(Some(target), window, cx);
    });
}

/// Opens the palette with no repository (actions go to the focused element).
pub fn open_global(window: &mut Window, cx: &mut App) {
    show(None, window, cx);
}

fn show(target: Option<FocusHandle>, window: &mut Window, cx: &mut App) {
    if window.has_active_dialog(cx) {
        return;
    }
    let pane = cx.new(|cx| PalettePane::new(target, window, cx));
    let input = pane.read(cx).input.clone();
    input.update(cx, |s, cx| s.focus(window, cx));
    window.open_dialog(cx, move |dialog, _, _| {
        dialog
            .w(px(600.))
            .p_0()
            .margin_top(px(96.))
            .close_button(false)
            // Enter runs the command, which closes this dialog itself. The
            // default would then close the dialog the command opened.
            .on_ok(|_, _, _| false)
            .child(pane.clone())
    });
}

/// The dialog body.
pub struct PalettePane {
    input: Entity<InputState>,
    commands: Rc<Vec<CommandEntry>>,
    matches: Vec<usize>,
    selected: usize,
    target: Option<FocusHandle>,
    _subs: Vec<Subscription>,
}

impl PalettePane {
    fn new(target: Option<FocusHandle>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Type a command"));
        let commands = Rc::new(all_commands());
        let matches = filter_commands("", &commands);
        let subs = vec![cx.subscribe_in(
            &input,
            window,
            |this, state, ev: &InputEvent, window, cx| match ev {
                InputEvent::Change => {
                    let q = state.read(cx).value().to_string();
                    this.matches = filter_commands(&q, &this.commands);
                    this.selected = 0;
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => {
                    if let Some(&ix) = this.matches.get(this.selected) {
                        this.run(ix, window, cx);
                    }
                }
                _ => {}
            },
        )];
        Self {
            input,
            commands,
            matches,
            selected: 0,
            target,
            _subs: subs,
        }
    }

    fn run(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let action = (self.commands[ix].action)();
        window.close_dialog(cx);
        if let Some(target) = &self.target {
            window.focus(target, cx);
        }
        window.dispatch_action(action, cx);
    }
}

impl PalettePane {
    /// Moves the highlighted row by `delta`, wrapping at the ends.
    fn step(&mut self, delta: isize, cx: &mut Context<Self>) {
        let n = self.matches.len().min(MAX_ROWS);
        if n > 0 {
            self.selected = (self.selected as isize + delta).rem_euclid(n as isize) as usize;
            cx.notify();
        }
    }
}

impl Render for PalettePane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let accent = crate::theme::accent(cx);
        let rows =
            self.matches
                .iter()
                .take(MAX_ROWS)
                .enumerate()
                .map(|(row, &ix)| {
                    let entry = &self.commands[ix];
                    let action = (entry.action)();
                    let kbd = match &self.target {
                        Some(t) => Kbd::binding_for_action_in(&*action, t, window),
                        None => Kbd::binding_for_action(&*action, None, window),
                    };
                    let selected = row == self.selected;
                    h_flex()
                        .id(("palette-row", ix))
                        .role(gpui_kit::Role::ListItem)
                        .aria_label(entry.name)
                        .aria_selected(selected)
                        .relative()
                        .h(px(32.))
                        .px_3()
                        .gap_3()
                        .items_center()
                        .rounded(px(6.))
                        .text_sm()
                        .when(selected, |d| {
                            d.bg(theme.list_active).child(
                                div()
                                    .absolute()
                                    .left_0()
                                    .top(px(7.))
                                    .bottom(px(7.))
                                    .w(px(2.))
                                    .rounded_full()
                                    .bg(accent),
                            )
                        })
                        .when(!selected, |d| d.hover(|s| s.bg(theme.list_hover)))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .text_ellipsis()
                                .whitespace_nowrap()
                                .text_color(theme.foreground)
                                .child(entry.name),
                        )
                        .child(
                            div()
                                .flex_none()
                                .text_xs()
                                .text_color(muted)
                                .child(entry.category),
                        )
                        .child(
                            div()
                                .flex_none()
                                .w(px(112.))
                                .flex()
                                .justify_end()
                                .when_some(kbd, |d, k| d.child(k)),
                        )
                        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                            this.run(ix, window, cx)
                        }))
                        .test_support()
                });
        let empty = self.matches.is_empty();
        let count = self.matches.len();
        let hint = |keys: &'static str, what: &'static str| {
            h_flex()
                .gap_1()
                .items_center()
                .child(crate::ui::kbd(keys, cx))
                .child(div().child(what))
        };
        v_flex()
            .overflow_hidden()
            .capture_action(cx.listener(|this, _: &MoveDown, _, cx| {
                if this.input.read(cx).is_composing() {
                    return;
                }
                this.step(1, cx);
                cx.stop_propagation();
            }))
            .capture_action(cx.listener(|this, _: &MoveUp, _, cx| {
                // While an input method composes, ↑/↓ pick its candidates.
                if this.input.read(cx).is_composing() {
                    return;
                }
                this.step(-1, cx);
                cx.stop_propagation();
            }))
            .child(
                div().p_2().child(
                    Input::new(&self.input).aria_label("Command")
                        .appearance(false)
                        .prefix(
                            Icon::new(IconName::Search)
                                .size(px(16.))
                                .text_color(muted)
                                .mr_1(),
                        )
                        .cleanable(true),
                ),
            )
            .child(div().h(px(1.)).bg(crate::theme::hairline(cx)))
            .child(v_flex().p_1p5().gap_px().children(rows).when(empty, |d| {
                d.child(div().h(px(120.)).child(crate::ui::empty_state_plain(
                    IconName::Search,
                    "No matching commands",
                    None,
                    cx,
                )))
            }))
            .child(
                h_flex()
                    .h(px(32.))
                    .px_3()
                    .gap_4()
                    .items_center()
                    .border_t_1()
                    .border_color(crate::theme::hairline(cx))
                    .bg(crate::theme::surface_side(cx))
                    .text_xs()
                    .text_color(muted)
                    .child(hint("↑↓", "Navigate"))
                    .child(hint("↵", "Run"))
                    .child(hint("esc", "Close"))
                    .child(div().flex_1())
                    .child(div().child(SharedString::from(match count {
                        1 => "1 command".to_string(),
                        n => format!("{n} commands"),
                    }))),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(q: &str) -> Vec<&'static str> {
        let cmds = all_commands();
        filter_commands(q, &cmds)
            .into_iter()
            .map(|i| cmds[i].name)
            .collect()
    }

    #[test]
    fn empty_query_lists_everything_in_order() {
        let cmds = all_commands();
        assert_eq!(
            filter_commands("", &cmds),
            (0..cmds.len()).collect::<Vec<_>>()
        );
    }

    #[test]
    fn subsequence_and_ranking() {
        assert_eq!(names("push")[0], "Push");
        assert_eq!(names("pll")[0], "Pull");
        assert_eq!(names("nb")[0], "New Branch…");
        assert!(
            names("repo fetch").contains(&"Fetch"),
            "category prefix matches"
        );
        assert!(names("zzz").is_empty());
        // A letter of an earlier word doesn't break up the word typed.
        assert_eq!(names("worktrees")[0], "Show Worktrees");
    }

    #[test]
    fn scores_prefer_word_starts() {
        assert!(fuzzy_score("ts", "Toggle Sidebar") > fuzzy_score("ts", "Next Tab"));
        assert_eq!(fuzzy_score("x", "Fetch"), None);
    }
}
