//! Tab groups for repository tabs: plain data and pure operations.
//!
//! A group is a named, coloured set of tabs. Tabs of one group are always
//! contiguous in the tab bar ([`normalize`] restores that after any change).
//! The workspace keeps a `Vec` of tabs implementing [`Member`] plus one
//! [`GroupSet`]; every operation here takes those two and is unit-tested
//! without a window. Colours are indices into `theme::lane` (colour-blind
//! safe), and the chip always shows the group's name next to the colour.

use crate::theme::LANE_COUNT;

/// Stable id of a group (not persisted; regenerated on load).
pub type GroupId = u64;

/// Human names of the lane colours, in `theme::lane` order.
pub const COLOR_NAMES: [&str; LANE_COUNT] = [
    "Blue", "Orange", "Purple", "Yellow", "Teal", "Pink", "Brown", "Grey",
];

/// One tab group.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TabGroup {
    pub id: GroupId,
    pub name: String,
    /// Index into the lane palette (`theme::lane`).
    pub color: usize,
    /// Shown as a single chip.
    pub collapsed: bool,
}

/// All groups of a window, in creation order.
#[derive(Debug, Clone, Default)]
pub struct GroupSet {
    groups: Vec<TabGroup>,
    next_id: GroupId,
}

impl GroupSet {
    pub fn get(&self, id: GroupId) -> Option<&TabGroup> {
        self.groups.iter().find(|g| g.id == id)
    }

    fn get_mut(&mut self, id: GroupId) -> Option<&mut TabGroup> {
        self.groups.iter_mut().find(|g| g.id == id)
    }

    pub fn iter(&self) -> impl Iterator<Item = &TabGroup> {
        self.groups.iter()
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.groups.len()
    }

    /// Adds a group and returns its id. An empty name becomes "Group N";
    /// `color` defaults to the least used colour.
    pub fn create(&mut self, name: &str, color: Option<usize>, collapsed: bool) -> GroupId {
        self.next_id += 1;
        let id = self.next_id;
        let name = name.trim();
        let name = if name.is_empty() {
            self.default_name()
        } else {
            name.to_string()
        };
        let color = color
            .map(|c| c % LANE_COUNT)
            .unwrap_or_else(|| self.next_color());
        self.groups.push(TabGroup {
            id,
            name,
            color,
            collapsed,
        });
        id
    }

    /// "Group N" with the smallest N not in use.
    pub fn default_name(&self) -> String {
        (1..)
            .map(|n| format!("Group {n}"))
            .find(|n| !self.groups.iter().any(|g| &g.name == n))
            .unwrap_or_default()
    }

    /// The least used colour (lowest index on ties).
    pub fn next_color(&self) -> usize {
        (0..LANE_COUNT)
            .min_by_key(|c| (self.groups.iter().filter(|g| g.color == *c).count(), *c))
            .unwrap_or(0)
    }

    /// Renames a group; blank names are ignored.
    pub fn rename(&mut self, id: GroupId, name: &str) {
        let name = name.trim();
        if let Some(g) = self.get_mut(id)
            && !name.is_empty()
        {
            g.name = name.to_string();
        }
    }

    pub fn set_color(&mut self, id: GroupId, color: usize) {
        if let Some(g) = self.get_mut(id) {
            g.color = color % LANE_COUNT;
        }
    }

    pub fn toggle_collapsed(&mut self, id: GroupId) {
        if let Some(g) = self.get_mut(id) {
            g.collapsed = !g.collapsed;
        }
    }

    pub fn remove(&mut self, id: GroupId) {
        self.groups.retain(|g| g.id != id);
    }
}

/// A tab that can belong to a group.
pub trait Member {
    fn group(&self) -> Option<GroupId>;
    fn set_group(&mut self, group: Option<GroupId>);
}

/// Makes every group's tabs contiguous, keeping relative order: a group's
/// block sits where its first tab is.
pub fn normalize<T: Member>(tabs: &mut Vec<T>) {
    let mut rest: Vec<Option<T>> = std::mem::take(tabs).into_iter().map(Some).collect();
    for i in 0..rest.len() {
        let Some(tab) = rest[i].take() else { continue };
        let group = tab.group();
        tabs.push(tab);
        if let Some(g) = group {
            for slot in rest.iter_mut().skip(i + 1) {
                if slot.as_ref().is_some_and(|t| t.group() == Some(g)) {
                    tabs.extend(slot.take());
                }
            }
        }
    }
}

/// Drops groups without tabs, and clears memberships of unknown groups.
pub fn prune<T: Member>(tabs: &mut [T], groups: &mut GroupSet) {
    for t in tabs.iter_mut() {
        if let Some(g) = t.group()
            && groups.get(g).is_none()
        {
            t.set_group(None);
        }
    }
    groups
        .groups
        .retain(|g| tabs.iter().any(|t| t.group() == Some(g.id)));
}

/// Index just after the last tab of `group` (or `None` if it has none).
fn group_end<T: Member>(tabs: &[T], group: GroupId) -> Option<usize> {
    tabs.iter()
        .rposition(|t| t.group() == Some(group))
        .map(|i| i + 1)
}

/// Moves tab `ix` so it sits at `to` (an index in the list without it).
fn relocate<T>(tabs: &mut Vec<T>, ix: usize, to: usize) -> usize {
    let tab = tabs.remove(ix);
    let to = to.min(tabs.len());
    tabs.insert(to, tab);
    to
}

/// Finds the tab index again after reordering (tabs are identified by `key`).
fn find<T, K: PartialEq>(tabs: &[T], key: &K, f: impl Fn(&T) -> K) -> usize {
    tabs.iter().position(|t| f(t) == *key).unwrap_or(0)
}

/// Puts tab `ix` into a new group (leaving its old one, if any) and returns
/// the new group's id.
pub fn new_group_with_tab<T: Member>(
    tabs: &mut Vec<T>,
    groups: &mut GroupSet,
    ix: usize,
    name: &str,
) -> Option<GroupId> {
    if ix >= tabs.len() {
        return None;
    }
    let old = tabs[ix].group();
    let id = groups.create(name, None, false);
    // Leave the old group's block so both stay contiguous.
    let ix = match old {
        Some(g) => {
            tabs[ix].set_group(None);
            let end = group_end(tabs, g).unwrap_or(ix + 1);
            if end > ix {
                relocate(tabs, ix, end - 1)
            } else {
                ix
            }
        }
        None => ix,
    };
    tabs[ix].set_group(Some(id));
    normalize(tabs);
    prune(tabs, groups);
    Some(id)
}

/// Moves tab `ix` to the end of `group`. Returns the tab's new index.
pub fn move_to_group<T: Member>(
    tabs: &mut Vec<T>,
    groups: &mut GroupSet,
    ix: usize,
    group: GroupId,
) -> usize {
    if ix >= tabs.len() || groups.get(group).is_none() || tabs[ix].group() == Some(group) {
        return ix.min(tabs.len().saturating_sub(1));
    }
    let tab = tabs.remove(ix);
    let to = group_end(tabs, group).unwrap_or(tabs.len());
    tabs.insert(to, tab);
    tabs[to].set_group(Some(group));
    normalize(tabs);
    prune(tabs, groups);
    tabs.iter()
        .rposition(|t| t.group() == Some(group))
        .unwrap_or(to)
}

/// Takes tab `ix` out of its group; it lands just after the group. Empty
/// groups disappear. Returns the tab's new index.
pub fn remove_from_group<T: Member>(tabs: &mut Vec<T>, groups: &mut GroupSet, ix: usize) -> usize {
    let Some(g) = tabs.get(ix).and_then(|t| t.group()) else {
        return ix;
    };
    tabs[ix].set_group(None);
    let end = group_end(tabs, g).unwrap_or(ix + 1);
    let ix = if end > ix {
        relocate(tabs, ix, end - 1)
    } else {
        ix
    };
    prune(tabs, groups);
    ix
}

/// Drag and drop of tab `from` onto tab `to`: the tab takes `to`'s place
/// and joins `to`'s group (or leaves its group when `to` is ungrouped).
/// Returns the tab's new index.
pub fn move_tab<T: Member>(
    tabs: &mut Vec<T>,
    groups: &mut GroupSet,
    from: usize,
    to: usize,
) -> usize {
    if from >= tabs.len() || to >= tabs.len() || from == to {
        return from;
    }
    let target_group = tabs[to].group();
    let ix = relocate(tabs, from, to);
    tabs[ix].set_group(target_group);
    // Normalize with keys so the moved tab can be found again.
    let mut keyed: Vec<Keyed<T>> = std::mem::take(tabs)
        .into_iter()
        .enumerate()
        .map(|(key, tab)| Keyed { key, tab })
        .collect();
    normalize(&mut keyed);
    let new_ix = find(&keyed, &ix, |k| k.key);
    tabs.extend(keyed.into_iter().map(|k| k.tab));
    prune(tabs, groups);
    new_ix
}

/// A tab paired with a key, so it can be found after [`normalize`].
struct Keyed<T> {
    key: usize,
    tab: T,
}

impl<T: Member> Member for Keyed<T> {
    fn group(&self) -> Option<GroupId> {
        self.tab.group()
    }
    fn set_group(&mut self, group: Option<GroupId>) {
        self.tab.set_group(group)
    }
}

/// Indices of the tabs of `group`, highest first (ready for removal).
pub fn group_tab_indices<T: Member>(tabs: &[T], group: GroupId) -> Vec<usize> {
    let mut v: Vec<usize> = tabs
        .iter()
        .enumerate()
        .filter(|(_, t)| t.group() == Some(group))
        .map(|(i, _)| i)
        .collect();
    v.reverse();
    v
}

/// Ungroups every tab of `group` and deletes it.
pub fn ungroup<T: Member>(tabs: &mut [T], groups: &mut GroupSet, group: GroupId) {
    for t in tabs.iter_mut() {
        if t.group() == Some(group) {
            t.set_group(None);
        }
    }
    groups.remove(group);
}

/// One element of the tab bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BarItem {
    /// A group's chip (name + colour), before its tabs.
    Chip(GroupId),
    /// Tab index.
    Tab(usize),
}

/// What the tab bar shows: a chip before each group's tabs; tabs of a
/// collapsed group are hidden, except the active tab.
pub fn bar_items<T: Member>(tabs: &[T], groups: &GroupSet, active: usize) -> Vec<BarItem> {
    let mut items = Vec::with_capacity(tabs.len() + groups.groups.len());
    let mut prev: Option<GroupId> = None;
    for (i, t) in tabs.iter().enumerate() {
        let g = t.group().filter(|g| groups.get(*g).is_some());
        if let Some(g) = g
            && prev != Some(g)
        {
            items.push(BarItem::Chip(g));
        }
        prev = g;
        let hidden = g.and_then(|g| groups.get(g)).is_some_and(|g| g.collapsed) && i != active;
        if !hidden {
            items.push(BarItem::Tab(i));
        }
    }
    items
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, Clone, PartialEq)]
    struct T(&'static str, Option<GroupId>);
    impl Member for T {
        fn group(&self) -> Option<GroupId> {
            self.1
        }
        fn set_group(&mut self, g: Option<GroupId>) {
            self.1 = g;
        }
    }

    fn names(tabs: &[T]) -> Vec<&'static str> {
        tabs.iter().map(|t| t.0).collect()
    }

    fn tabs(n: &[&'static str]) -> Vec<T> {
        n.iter().map(|s| T(s, None)).collect()
    }

    #[test]
    fn create_names_and_colours() {
        let mut g = GroupSet::default();
        let a = g.create("", None, false);
        let b = g.create("  Work ", None, false);
        let c = g.create("", None, false);
        assert_eq!(g.get(a).unwrap().name, "Group 1");
        assert_eq!(g.get(b).unwrap().name, "Work");
        assert_eq!(g.get(c).unwrap().name, "Group 2");
        assert_eq!(
            [a, b, c].map(|id| g.get(id).unwrap().color),
            [0, 1, 2],
            "least used colours first"
        );
        g.rename(a, "  ");
        assert_eq!(g.get(a).unwrap().name, "Group 1", "blank rename ignored");
        g.rename(a, "Infra");
        g.set_color(a, 9);
        assert_eq!(g.get(a).unwrap().color, 9 % LANE_COUNT);
        g.toggle_collapsed(b);
        assert!(g.get(b).unwrap().collapsed);
        g.remove(b);
        assert!(g.get(b).is_none());
        assert_eq!(g.next_color(), 0, "colour 0 is unused");
    }

    #[test]
    fn normalize_makes_groups_contiguous() {
        let mut t = vec![
            T("a", Some(1)),
            T("b", None),
            T("c", Some(2)),
            T("d", Some(1)),
            T("e", Some(2)),
        ];
        normalize(&mut t);
        assert_eq!(names(&t), ["a", "d", "b", "c", "e"]);
    }

    #[test]
    fn new_group_and_move_and_remove() {
        let mut t = tabs(&["a", "b", "c", "d"]);
        let mut g = GroupSet::default();
        let g1 = new_group_with_tab(&mut t, &mut g, 1, "").unwrap();
        assert_eq!(t[1], T("b", Some(g1)));
        // Move d into g1: it lands right after b.
        let ix = move_to_group(&mut t, &mut g, 3, g1);
        assert_eq!(names(&t), ["a", "b", "d", "c"]);
        assert_eq!(ix, 2);
        assert_eq!(t[2].1, Some(g1));
        // Move a into g1: end of the group.
        let ix = move_to_group(&mut t, &mut g, 0, g1);
        assert_eq!(names(&t), ["b", "d", "a", "c"]);
        assert_eq!(ix, 2);
        // Remove b: it goes after the group.
        let ix = remove_from_group(&mut t, &mut g, 0);
        assert_eq!(names(&t), ["d", "a", "b", "c"]);
        assert_eq!(ix, 2);
        assert_eq!(t[2].1, None);
        // New group from a tab inside g1 leaves g1 contiguous.
        let g2 = new_group_with_tab(&mut t, &mut g, 0, "Two").unwrap();
        assert_eq!(names(&t), ["a", "d", "b", "c"]);
        assert_eq!(t[0].1, Some(g1));
        assert_eq!(t[1].1, Some(g2));
        // Removing the last tab of g2 deletes the group.
        remove_from_group(&mut t, &mut g, 1);
        assert!(g.get(g2).is_none());
        assert!(g.get(g1).is_some());
        assert_eq!(g.len(), 1);
    }

    #[test]
    fn moving_into_unknown_group_is_a_no_op() {
        let mut t = tabs(&["a", "b"]);
        let mut g = GroupSet::default();
        assert_eq!(move_to_group(&mut t, &mut g, 1, 42), 1);
        assert_eq!(t, tabs(&["a", "b"]));
    }

    #[test]
    fn drag_reorder_joins_target_group() {
        let mut g = GroupSet::default();
        let g1 = g.create("G", None, false);
        let mut t = vec![
            T("a", None),
            T("b", Some(g1)),
            T("c", Some(g1)),
            T("d", None),
        ];
        // Drop d onto b: d joins g1 at b's place.
        let ix = move_tab(&mut t, &mut g, 3, 1);
        assert_eq!(names(&t), ["a", "d", "b", "c"]);
        assert_eq!(ix, 1);
        assert_eq!(t[1].1, Some(g1));
        // Drop b onto a: b leaves g1.
        let ix = move_tab(&mut t, &mut g, 2, 0);
        assert_eq!(names(&t), ["b", "a", "d", "c"]);
        assert_eq!(ix, 0);
        assert_eq!(t[0].1, None);
        // Plain reorder of ungrouped tabs.
        let ix = move_tab(&mut t, &mut g, 0, 1);
        assert_eq!(names(&t), ["a", "b", "d", "c"]);
        assert_eq!(ix, 1);
        // Dropping a grouped tab onto an ungrouped tab beyond the group.
        let mut t = vec![
            T("x", Some(g1)),
            T("y", Some(g1)),
            T("z", Some(g1)),
            T("w", None),
        ];
        let ix = move_tab(&mut t, &mut g, 0, 3);
        assert_eq!(names(&t), ["y", "z", "w", "x"]);
        assert_eq!(ix, 3);
        assert_eq!(t[3].1, None);
    }

    #[test]
    fn close_group_and_ungroup() {
        let mut g = GroupSet::default();
        let g1 = g.create("G", None, false);
        let mut t = vec![T("a", Some(g1)), T("b", None), T("c", Some(g1))];
        assert_eq!(group_tab_indices(&t, g1), vec![2, 0]);
        ungroup(&mut t, &mut g, g1);
        assert!(t.iter().all(|t| t.1.is_none()));
        assert!(g.get(g1).is_none());
    }

    #[test]
    fn prune_drops_empty_and_unknown() {
        let mut g = GroupSet::default();
        let g1 = g.create("A", None, false);
        let g2 = g.create("B", None, false);
        let mut t = vec![T("a", Some(g1)), T("b", Some(99))];
        prune(&mut t, &mut g);
        assert!(g.get(g2).is_none());
        assert!(g.get(g1).is_some());
        assert_eq!(t[1].1, None);
    }

    #[test]
    fn bar_items_with_collapsed_group() {
        let mut g = GroupSet::default();
        let g1 = g.create("A", None, false);
        let g2 = g.create("B", None, true);
        let t = vec![
            T("a", None),
            T("b", Some(g1)),
            T("c", Some(g1)),
            T("d", Some(g2)),
            T("e", Some(g2)),
            T("f", None),
        ];
        use BarItem::*;
        assert_eq!(
            bar_items(&t, &g, 0),
            vec![Tab(0), Chip(g1), Tab(1), Tab(2), Chip(g2), Tab(5)]
        );
        // The active tab of a collapsed group stays visible.
        assert_eq!(
            bar_items(&t, &g, 4),
            vec![Tab(0), Chip(g1), Tab(1), Tab(2), Chip(g2), Tab(4), Tab(5)]
        );
    }
}
