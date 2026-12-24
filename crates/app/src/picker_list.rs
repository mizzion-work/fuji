//! The filterable list inside the toolbar's repository and branch pickers.
//!
//! A search field on top (focused when the picker opens), then the items in
//! their sections. Typing filters by fuzzy match ([`filter_items`], unit
//! tested: the palette's [`fuzzy_score`] on the name, then on the detail);
//! ↑/↓ move the highlight, Enter picks it, Esc closes. The current item is
//! marked with a check and the word "current", so it doesn't rely on
//! colour.
//!
//! Commands at the end (Open Repository…, New Branch…) are always listed,
//! whatever the filter, so they can be reached from the keyboard too.

use std::rc::Rc;

use gpui_kit::component::input::{Input, InputEvent, InputState, MoveDown, MoveUp};
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, AppContext as _, ClickEvent, Context, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, ScrollHandle, SharedString, StatefulInteractiveElement as _,
    Styled as _, Subscription, Window, div, px,
    TestSupportExt as _,
};

use crate::icons::IconName;
use crate::palette::fuzzy_score;

/// What happens when an item is picked. The picker is closed first.
pub type OnPick = Rc<dyn Fn(&mut Window, &mut App)>;

/// One row of a picker.
#[derive(Clone)]
pub struct PickerItem {
    /// Section it's listed under (`Local`, `origin`, `Recent`…). Items of a
    /// section must be next to each other.
    pub section: SharedString,
    pub icon: IconName,
    pub label: SharedString,
    /// Muted text after the name (a folder, a remote), also matched.
    pub detail: Option<SharedString>,
    /// The repository / branch already shown.
    pub current: bool,
    pub disabled: bool,
    /// A command that stays listed whatever the filter.
    pub command: bool,
    pub on_pick: OnPick,
}

impl PickerItem {
    pub fn new(
        section: impl Into<SharedString>,
        icon: IconName,
        label: impl Into<SharedString>,
        on_pick: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            section: section.into(),
            icon,
            label: label.into(),
            detail: None,
            current: false,
            disabled: false,
            command: false,
            on_pick: Rc::new(on_pick),
        }
    }

    pub fn detail(mut self, detail: impl Into<SharedString>) -> Self {
        self.detail = Some(detail.into());
        self
    }

    pub fn current(mut self, current: bool) -> Self {
        self.current = current;
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn command(mut self) -> Self {
        self.command = true;
        self
    }
}

/// The plain parts of an item that filtering looks at.
#[derive(Debug, Clone, Copy)]
pub struct Filterable<'a> {
    pub section: &'a str,
    pub label: &'a str,
    pub detail: Option<&'a str>,
    pub command: bool,
}

/// Indices of the items to show for `query`, in display order.
///
/// An empty query lists everything as given. Otherwise items that match
/// keep their sections in the order given and are ranked by score inside
/// each section; commands follow, all of them.
pub fn filter_items(query: &str, items: &[Filterable<'_>]) -> Vec<usize> {
    if query.trim().is_empty() {
        return (0..items.len()).collect();
    }
    // Section order as first seen.
    let mut sections: Vec<&str> = Vec::new();
    for it in items.iter().filter(|i| !i.command) {
        if !sections.contains(&it.section) {
            sections.push(it.section);
        }
    }
    let mut scored: Vec<(usize, i64, usize)> = items
        .iter()
        .enumerate()
        .filter(|(_, it)| !it.command)
        .filter_map(|(ix, it)| {
            let by_label = fuzzy_score(query, it.label);
            let by_detail = it
                .detail
                .and_then(|d| fuzzy_score(query, &format!("{} {d}", it.label)))
                .map(|s| s - 2);
            let score = by_label.max(by_detail)?;
            let section = sections.iter().position(|s| *s == it.section).unwrap_or(0);
            Some((section, score, ix))
        })
        .collect();
    scored.sort_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1)).then(a.2.cmp(&b.2)));
    scored
        .into_iter()
        .map(|(_, _, ix)| ix)
        .chain(
            items
                .iter()
                .enumerate()
                .filter(|(_, it)| it.command)
                .map(|(ix, _)| ix),
        )
        .collect()
}

/// The first row to highlight: the first pickable match, preferring one
/// that isn't the current item when a filter is typed.
pub fn first_selectable(
    order: &[usize],
    items: &[Filterable<'_>],
    current: &[bool],
    disabled: &[bool],
    filtered: bool,
) -> usize {
    let pickable = |row: &usize| !disabled[order[*row]] && !items[order[*row]].command;
    let rows = 0..order.len();
    if filtered {
        if let Some(r) = rows.clone().find(|r| pickable(r) && !current[order[*r]]) {
            return r;
        }
    }
    rows.clone()
        .find(|r| pickable(r))
        .or_else(|| rows.clone().find(|r| !disabled[order[*r]]))
        .unwrap_or(0)
}

/// Max height of the list before it scrolls.
const LIST_MAX_H: f32 = 380.;
const ROW_H: f32 = 30.;

pub struct PickerList {
    pub input: Entity<InputState>,
    items: Vec<PickerItem>,
    order: Vec<usize>,
    selected: usize,
    scroll: ScrollHandle,
    close: OnPick,
    width: f32,
    _subs: Vec<Subscription>,
}

impl PickerList {
    /// `close` hides the picker (it is called before an item's action).
    pub fn new(
        placeholder: &'static str,
        items: Vec<PickerItem>,
        width: f32,
        close: OnPick,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let subs = vec![cx.subscribe_in(
            &input,
            window,
            |this, state, ev: &InputEvent, window, cx| match ev {
                InputEvent::Change => {
                    let q = state.read(cx).value().to_string();
                    this.refilter(&q);
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => this.pick(this.selected, window, cx),
                _ => {}
            },
        )];
        let mut list = Self {
            input,
            items,
            order: Vec::new(),
            selected: 0,
            scroll: ScrollHandle::new(),
            close,
            width,
            _subs: subs,
        };
        list.refilter("");
        list
    }

    fn refilter(&mut self, query: &str) {
        let f: Vec<Filterable<'_>> = self
            .items
            .iter()
            .map(|i| Filterable {
                section: &i.section,
                label: &i.label,
                detail: i.detail.as_deref(),
                command: i.command,
            })
            .collect();
        self.order = filter_items(query, &f);
        let current: Vec<bool> = self.items.iter().map(|i| i.current).collect();
        let disabled: Vec<bool> = self.items.iter().map(|i| i.disabled).collect();
        self.selected = first_selectable(
            &self.order,
            &f,
            &current,
            &disabled,
            !query.trim().is_empty(),
        );
        self.scroll.scroll_to_item(0);
    }

    fn pick(&mut self, row: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(item) = self.order.get(row).map(|&ix| &self.items[ix]) else {
            return;
        };
        if item.disabled {
            return;
        }
        let on_pick = item.on_pick.clone();
        let close = self.close.clone();
        // After this event: closing drops this entity.
        window.defer(cx, move |window, cx| {
            close(window, cx);
            on_pick(window, cx);
        });
    }

    fn step(&mut self, delta: isize, cx: &mut Context<Self>) {
        let n = self.order.len() as isize;
        if n == 0 {
            return;
        }
        let mut row = self.selected as isize;
        for _ in 0..n {
            row = (row + delta).rem_euclid(n);
            if !self.items[self.order[row as usize]].disabled {
                break;
            }
        }
        self.selected = row as usize;
        // The scroll container's children are headers and rows.
        if let Some(child) = self.child_index(self.selected) {
            self.scroll.scroll_to_item(child);
        }
        cx.notify();
    }

    /// The scroll container's child that shows `row` (section headers are
    /// children too).
    fn child_index(&self, row: usize) -> Option<usize> {
        let mut child = 0;
        let mut last: Option<(&str, bool)> = None;
        for (r, &ix) in self.order.iter().enumerate() {
            let it = &self.items[ix];
            let key = (it.section.as_ref(), it.command);
            if last != Some(key) {
                child += 1; // header or separator
                last = Some(key);
            }
            if r == row {
                return Some(child);
            }
            child += 1;
        }
        None
    }
}

impl Render for PickerList {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let accent = crate::theme::accent(cx);
        let hairline = crate::theme::hairline(cx);

        let mut children: Vec<gpui_kit::AnyElement> = Vec::new();
        let mut last: Option<(SharedString, bool)> = None;
        let matched = self
            .order
            .iter()
            .filter(|&&ix| !self.items[ix].command)
            .count();
        for (row, &ix) in self.order.iter().enumerate() {
            let it = &self.items[ix];
            let key = (it.section.clone(), it.command);
            if last.as_ref() != Some(&key) {
                children.push(if it.command {
                    div()
                        .h(px(9.))
                        .flex()
                        .items_center()
                        .child(div().h(px(1.)).w_full().bg(hairline))
                        .into_any_element()
                } else {
                    div()
                        .px_2()
                        .pt_2()
                        .pb_1()
                        .text_xs()
                        .font_weight(gpui_kit::FontWeight::MEDIUM)
                        .text_color(muted)
                        .child(it.section.clone())
                        .into_any_element()
                });
                last = Some(key);
            }
            let selected = row == self.selected;
            let disabled = it.disabled;
            children.push(
                h_flex()
                    .id(("picker-row", ix))
                    .role(gpui_kit::Role::ListItem)
                    .aria_label(it.label.clone())
                    .aria_selected(selected)
                    .relative()
                    .h(px(ROW_H))
                    .flex_none()
                    .px_2()
                    .gap_2()
                    .items_center()
                    .rounded(px(5.))
                    .text_sm()
                    .when(selected && !disabled, |d| {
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
                    .when(!selected && !disabled, |d| {
                        d.hover(|s| s.bg(theme.list_hover))
                    })
                    .when(disabled, |d| d.opacity(0.5))
                    // The current item: a check and the word, not just colour.
                    .child(div().w(px(14.)).flex_none().when(it.current, |d| {
                        d.child(Icon::new(IconName::Check).size(px(14.)).text_color(accent))
                    }))
                    .child(
                        Icon::new(it.icon)
                            .size(px(14.))
                            .text_color(muted)
                            .flex_none(),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .flex_shrink(1.)
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .text_color(theme.foreground)
                            .when(it.current, |d| d.font_weight(gpui_kit::FontWeight::MEDIUM))
                            .child(it.label.clone()),
                    )
                    .when_some(it.detail.clone(), |d, detail| {
                        d.child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .overflow_hidden()
                                .text_ellipsis()
                                .whitespace_nowrap()
                                .text_xs()
                                .text_color(muted)
                                .child(detail),
                        )
                    })
                    .when(it.detail.is_none(), |d| d.child(div().flex_1()))
                    .when(it.current, |d| {
                        d.child(
                            div()
                                .flex_none()
                                .text_xs()
                                .text_color(muted)
                                .child("current"),
                        )
                    })
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.pick(row, window, cx)
                    }))
                    .test_support()
                    .into_any_element(),
            );
        }
        let empty = matched == 0 && !self.items.iter().all(|i| i.command);

        v_flex()
            .w(px(self.width))
            .overflow_hidden()
            .capture_action(cx.listener(|this, _: &MoveDown, _, cx| {
                // While an input method composes, ↑/↓ pick its candidates.
                if this.input.read(cx).is_composing() {
                    return;
                }
                this.step(1, cx);
                cx.stop_propagation();
            }))
            .capture_action(cx.listener(|this, _: &MoveUp, _, cx| {
                if this.input.read(cx).is_composing() {
                    return;
                }
                this.step(-1, cx);
                cx.stop_propagation();
            }))
            // Esc closes the picker even while the field has text.
            .capture_key_down(
                cx.listener(|this, ev: &gpui_kit::KeyDownEvent, window, cx| {
                    // Esc while an input method composes cancels the
                    // composition, not the picker.
                    if ev.keystroke.key == "escape" && !this.input.read(cx).is_composing() {
                        let close = this.close.clone();
                        window.defer(cx, move |window, cx| close(window, cx));
                        cx.stop_propagation();
                    }
                }),
            )
            .child(
                div().p_1().child(
                    Input::new(&self.input).appearance(false).small().prefix(
                        Icon::new(IconName::Search)
                            .size(px(14.))
                            .text_color(muted)
                            .mr_1(),
                    ),
                ),
            )
            .child(div().h(px(1.)).bg(hairline))
            .when(empty, |d| {
                d.child(
                    div()
                        .px_3()
                        .py_2()
                        .text_sm()
                        .text_color(muted)
                        .child("No matches"),
                )
            })
            .child(
                v_flex()
                    .id("picker-rows")
                    .p_1()
                    .max_h(px(LIST_MAX_H))
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .children(children),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn f<'a>(
        section: &'a str,
        label: &'a str,
        detail: Option<&'a str>,
        command: bool,
    ) -> Filterable<'a> {
        Filterable {
            section,
            label,
            detail,
            command,
        }
    }

    fn items() -> Vec<Filterable<'static>> {
        vec![
            f("Local", "main", None, false),
            f("Local", "feature/theme-switch", None, false),
            f("Local", "fix/toolbar", None, false),
            f("origin", "main", Some("origin"), false),
            f("origin", "feature/theme", Some("origin"), false),
            f("", "New Branch…", None, true),
        ]
    }

    #[test]
    fn empty_query_lists_everything() {
        assert_eq!(filter_items("", &items()), vec![0, 1, 2, 3, 4, 5]);
        assert_eq!(filter_items("  ", &items()), vec![0, 1, 2, 3, 4, 5]);
    }

    #[test]
    fn filters_by_fuzzy_name_keeping_sections_and_commands() {
        let order = filter_items("theme", &items());
        assert_eq!(
            order,
            vec![1, 4, 5],
            "local first, then origin, then the command"
        );
        let order = filter_items("ftb", &items());
        assert_eq!(order, vec![2, 5]);
        // Nothing matches: only the command stays.
        assert_eq!(filter_items("zzz", &items()), vec![5]);
    }

    #[test]
    fn ranks_better_matches_first_within_a_section() {
        let its = vec![
            f("Local", "release/main-old", None, false),
            f("Local", "main", None, false),
        ];
        assert_eq!(filter_items("main", &its), vec![1, 0]);
    }

    #[test]
    fn detail_matches_too() {
        let its = vec![
            f("Recent", "app", Some("~/work"), false),
            f("Recent", "lib", Some("~/play"), false),
        ];
        assert_eq!(filter_items("work", &its), vec![0]);
    }

    #[test]
    fn highlight_skips_the_current_item_when_filtering() {
        let its = items();
        let current = [true, false, false, false, false, false];
        let disabled = [false; 6];
        let order = filter_items("main", &its);
        assert_eq!(order, vec![0, 3, 5]);
        assert_eq!(first_selectable(&order, &its, &current, &disabled, true), 1);
        let all = filter_items("", &its);
        assert_eq!(first_selectable(&all, &its, &current, &disabled, false), 0);
    }
}
