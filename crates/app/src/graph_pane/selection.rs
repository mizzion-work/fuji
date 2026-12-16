//! Multi-selection in the commit list: plain click, ⌘-click (toggle),
//! ⇧-click (range), ↑/↓ and ⇧↑/⇧↓. Works on commit indices of the shown
//! list; pure and unit-tested.

use git_core::Oid;
use git_core::log::Commit;

use super::rows::commit_stash_index;
use crate::model::Selection;

/// How a row was clicked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClickMode {
    /// Select only this row.
    Replace,
    /// ⌘-click: add or remove this row.
    Toggle,
    /// ⇧-click: select from the anchor to this row.
    Range,
}

/// Selected commit indices. `rows[0]` is the focused one (it is what the
/// detail pane shows and where ↑/↓ continue from); `anchor` is where a ⇧
/// range starts.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MultiSelect {
    pub rows: Vec<usize>,
    pub anchor: Option<usize>,
}

impl MultiSelect {
    pub fn single(row: usize) -> Self {
        Self {
            rows: vec![row],
            anchor: Some(row),
        }
    }

    pub fn focused(&self) -> Option<usize> {
        self.rows.first().copied()
    }

    pub fn contains(&self, row: usize) -> bool {
        self.rows.contains(&row)
    }

    /// The selection after clicking `row`.
    pub fn click(&self, row: usize, mode: ClickMode) -> Self {
        match mode {
            ClickMode::Replace => Self::single(row),
            ClickMode::Toggle => {
                if self.contains(row) {
                    let rows: Vec<usize> =
                        self.rows.iter().copied().filter(|r| *r != row).collect();
                    let anchor = rows.first().copied();
                    Self { rows, anchor }
                } else {
                    let mut rows = Vec::with_capacity(self.rows.len() + 1);
                    rows.push(row);
                    rows.extend(self.rows.iter().copied());
                    Self {
                        rows,
                        anchor: Some(row),
                    }
                }
            }
            ClickMode::Range => {
                let Some(anchor) = self.anchor.or(self.focused()) else {
                    return Self::single(row);
                };
                let (lo, hi) = (anchor.min(row), anchor.max(row));
                let mut rows = Vec::with_capacity(hi - lo + 1);
                rows.push(row);
                rows.extend((lo..=hi).filter(|r| *r != row));
                Self {
                    rows,
                    anchor: Some(anchor),
                }
            }
        }
    }

    /// Selected rows oldest first (largest index first): the order to
    /// cherry-pick or revert them in.
    pub fn oldest_first(&self) -> Vec<usize> {
        let mut v = self.rows.clone();
        v.sort_unstable_by(|a, b| b.cmp(a));
        v
    }
}

/// The row ↑/↓ (`delta` −1/+1) moves to from `focused` within `0..count`
/// (`count > 0`); the first row when nothing is focused.
pub fn step_row(focused: Option<usize>, delta: isize, count: usize) -> usize {
    match focused {
        Some(f) => (f as isize + delta).clamp(0, count as isize - 1) as usize,
        None => 0,
    }
}

/// Commits highlighted for a model selection, focused first (a selected
/// file highlights its commit). Empty for the working copy.
pub fn selected_commits(sel: &Selection) -> Vec<&Oid> {
    match sel {
        Selection::Commits(oids) => oids.iter().collect(),
        other => other.commit().into_iter().collect(),
    }
}

/// The model selection for selected commit indices of `commits`: one stash
/// entry → `Stash`, one commit → `Commit`, several → `Commits`.
pub fn to_selection(ms: &MultiSelect, commits: &[Commit]) -> Selection {
    let oids: Vec<Oid> = ms
        .rows
        .iter()
        .filter_map(|&i| commits.get(i))
        .map(|c| c.oid.clone())
        .collect();
    match oids.len() {
        0 => Selection::None,
        1 => {
            let c = &commits[ms.rows[0]];
            match commit_stash_index(&c.refs) {
                Some(index) => Selection::Stash {
                    index,
                    oid: c.oid.clone(),
                },
                None => Selection::Commit(c.oid.clone()),
            }
        }
        _ => Selection::Commits(oids),
    }
}

/// Builds the current [`MultiSelect`] (commit indices) from the model's
/// selection and the pane's ⇧-anchor, using `find` to locate commits.
pub fn from_selection(
    sel: &Selection,
    anchor: Option<&Oid>,
    find: impl Fn(&Oid) -> Option<usize>,
) -> MultiSelect {
    let rows: Vec<usize> = selected_commits(sel)
        .into_iter()
        .filter_map(&find)
        .collect();
    let anchor = anchor
        .and_then(&find)
        .filter(|a| rows.contains(a))
        .or(rows.first().copied());
    MultiSelect { rows, anchor }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_and_toggle_clicks() {
        let s = MultiSelect::default().click(3, ClickMode::Replace);
        assert_eq!(s, MultiSelect::single(3));
        let s = s.click(5, ClickMode::Toggle);
        assert_eq!(s.rows, [5, 3]);
        assert_eq!(s.focused(), Some(5));
        let s = s.click(5, ClickMode::Toggle);
        assert_eq!(s.rows, [3]);
        assert_eq!(s.anchor, Some(3));
        let s = s.click(3, ClickMode::Toggle);
        assert!(s.rows.is_empty());
        assert_eq!(s.anchor, None);
        assert_eq!(s.click(1, ClickMode::Replace).rows, [1]);
    }

    #[test]
    fn range_clicks_keep_the_anchor() {
        let s = MultiSelect::single(4).click(7, ClickMode::Range);
        assert_eq!(s.rows, [7, 4, 5, 6]);
        assert_eq!(s.anchor, Some(4));
        let s = s.click(2, ClickMode::Range);
        assert_eq!(s.rows, [2, 3, 4]);
        assert_eq!(s.oldest_first(), [4, 3, 2]);
        // No anchor: a range click selects one row.
        assert_eq!(MultiSelect::default().click(2, ClickMode::Range).rows, [2]);
    }

    #[test]
    fn keyboard_steps() {
        assert_eq!(step_row(None, 1, 5), 0);
        assert_eq!(step_row(Some(0), -1, 5), 0);
        assert_eq!(step_row(Some(4), 1, 5), 4);
        assert_eq!(step_row(Some(2), 1, 5), 3);
        // ⇧↓ twice from 2 extends a range anchored at 2.
        let s = MultiSelect::single(2);
        let s = s.click(step_row(s.focused(), 1, 5), ClickMode::Range);
        let s = s.click(step_row(s.focused(), 1, 5), ClickMode::Range);
        assert_eq!(s.rows, [4, 2, 3]);
        assert_eq!(s.anchor, Some(2));
    }

    fn commit(id: &str, stash: Option<&str>) -> Commit {
        let sig = git_core::Signature {
            name: "n".into(),
            email: "e".into(),
            time: 0,
        };
        Commit {
            oid: Oid(id.into()),
            parents: vec![],
            author: sig.clone(),
            committer: sig,
            subject: id.into(),
            refs: stash
                .map(|s| git_core::log::RefLabel {
                    kind: git_core::log::RefKind::Stash,
                    name: s.into(),
                    full_name: s.into(),
                    is_head: false,
                })
                .into_iter()
                .collect(),
        }
    }

    #[test]
    fn maps_to_and_from_model_selection() {
        let commits = vec![
            commit("a", None),
            commit("s", Some("stash@{1}")),
            commit("b", None),
        ];
        let o = |s: &str| Oid(s.into());
        assert_eq!(
            to_selection(&MultiSelect::single(0), &commits),
            Selection::Commit(o("a"))
        );
        assert_eq!(
            to_selection(&MultiSelect::single(1), &commits),
            Selection::Stash {
                index: 1,
                oid: o("s")
            }
        );
        let ms = MultiSelect::single(2).click(0, ClickMode::Toggle);
        let sel = to_selection(&ms, &commits);
        assert_eq!(sel, Selection::Commits(vec![o("a"), o("b")]));
        assert_eq!(
            to_selection(&MultiSelect::default(), &commits),
            Selection::None
        );

        let find = |oid: &Oid| commits.iter().position(|c| &c.oid == oid);
        let back = from_selection(&sel, Some(&o("b")), find);
        assert_eq!(back.rows, [0, 2]);
        assert_eq!(back.anchor, Some(2));
        // Unknown anchor falls back to the focused row; missing commits drop.
        let back = from_selection(
            &Selection::Commits(vec![o("zz"), o("b")]),
            Some(&o("q")),
            find,
        );
        assert_eq!(back, MultiSelect::single(2));
        assert!(
            from_selection(&Selection::WorkingCopy, None, find)
                .rows
                .is_empty()
        );
        let file = Selection::Commit(o("a")).with_file("x", false).unwrap();
        assert_eq!(selected_commits(&file), [&o("a")]);
    }
}
