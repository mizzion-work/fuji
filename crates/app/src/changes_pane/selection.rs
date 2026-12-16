//! Multi-selection of the working-copy file lists (plain data, tested).
//!
//! The selection lives in one section at a time (selecting in Staged clears
//! Unstaged). Keys are row keys from `lists::Row::key`. Click semantics
//! follow Finder: plain click selects one row, ⌘-click toggles, ⇧-click
//! selects the range from the anchor, ⌘⇧-click adds that range.

use super::lists::Section;

/// Modifier keys of a click.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ClickMods {
    /// ⌘ (Ctrl elsewhere): toggle one row.
    pub toggle: bool,
    /// ⇧: extend from the anchor.
    pub range: bool,
}

/// The selected rows.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ListSelection {
    section: Option<Section>,
    keys: Vec<String>,
    anchor: Option<String>,
    focus: Option<String>,
}

/// A visible row, for navigation: its section and key, in display order.
pub type FlatRow = (Section, String);

impl ListSelection {
    pub fn section(&self) -> Option<Section> {
        self.section
    }

    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }

    pub fn len(&self) -> usize {
        self.keys.len()
    }

    pub fn contains(&self, key: &str) -> bool {
        self.keys.iter().any(|k| k == key)
    }

    /// The row moved to last (keyboard cursor).
    pub fn focus(&self) -> Option<&str> {
        self.focus.as_deref()
    }

    /// The selected keys, in the order of `rows` (the section's rows).
    #[cfg(test)]
    pub fn ordered<'a>(&self, rows: &'a [String]) -> Vec<&'a String> {
        rows.iter().filter(|k| self.contains(k)).collect()
    }

    /// The only selected key, if exactly one.
    pub fn single(&self) -> Option<&str> {
        match self.keys.as_slice() {
            [one] => Some(one),
            _ => None,
        }
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// Selects exactly `key`.
    pub fn select_only(&mut self, section: Section, key: &str) {
        self.section = Some(section);
        self.keys = vec![key.to_string()];
        self.anchor = Some(key.to_string());
        self.focus = Some(key.to_string());
    }

    /// Selects every row of `section` (`rows` in display order).
    pub fn select_all(&mut self, section: Section, rows: &[String]) {
        if rows.is_empty() {
            return;
        }
        self.section = Some(section);
        self.keys = rows.to_vec();
        self.anchor = rows.first().cloned();
        self.focus = rows.last().cloned();
    }

    /// A click on `key` of `section`; `rows` are that section's keys in
    /// display order.
    pub fn click(&mut self, section: Section, key: &str, rows: &[String], mods: ClickMods) {
        let same_section = self.section == Some(section);
        if mods.range
            && same_section
            && let Some(anchor) = self.anchor.clone()
            && let Some(range) = range_between(rows, &anchor, key)
        {
            if mods.toggle {
                for k in range {
                    if !self.contains(&k) {
                        self.keys.push(k);
                    }
                }
            } else {
                self.keys = range;
            }
            self.focus = Some(key.to_string());
            return;
        }
        if mods.toggle && same_section {
            if let Some(pos) = self.keys.iter().position(|k| k == key) {
                self.keys.remove(pos);
                if self.keys.is_empty() {
                    self.clear();
                    return;
                }
            } else {
                self.keys.push(key.to_string());
            }
            self.anchor = Some(key.to_string());
            self.focus = Some(key.to_string());
            return;
        }
        self.select_only(section, key);
    }

    /// Moves the cursor by `delta` rows through `flat` (all sections). With
    /// `extend`, grows the range from the anchor while staying in the
    /// anchor's section. Returns whether anything changed.
    pub fn step(&mut self, flat: &[FlatRow], delta: isize, extend: bool) -> bool {
        if flat.is_empty() {
            return false;
        }
        let current = self
            .focus
            .as_deref()
            .and_then(|f| flat.iter().position(|(_, k)| k == f));
        let next = match current {
            Some(i) => (i as isize + delta).clamp(0, flat.len() as isize - 1) as usize,
            None if delta < 0 => flat.len() - 1,
            None => 0,
        };
        if current == Some(next) {
            return false;
        }
        let (section, key) = flat[next].clone();
        if extend
            && self.section == Some(section)
            && let Some(anchor) = self.anchor.clone()
        {
            let rows: Vec<String> = flat
                .iter()
                .filter(|(s, _)| *s == section)
                .map(|(_, k)| k.clone())
                .collect();
            if let Some(range) = range_between(&rows, &anchor, &key) {
                self.keys = range;
                self.focus = Some(key);
                return true;
            }
        }
        if extend && self.section.is_some() && self.section != Some(section) {
            // Don't extend across sections.
            return false;
        }
        self.select_only(section, &key);
        true
    }

    /// Re-applies the selection to freshly built rows. Keys that are gone
    /// are dropped. With `follow`, when everything selected vanished (e.g.
    /// it was just staged), the row now at the cursor's old position in the
    /// same section is selected, so the user can keep going.
    pub fn revalidate(&mut self, old: &[FlatRow], new: &[FlatRow], follow: bool) {
        let Some(section) = self.section else {
            return;
        };
        let alive = |k: &str| new.iter().any(|(s, n)| *s == section && n == k);
        let before = self.keys.clone();
        self.keys.retain(|k| alive(k));
        if !self.keys.is_empty() {
            if !self.focus.as_deref().is_some_and(alive) {
                self.focus = self.keys.first().cloned();
            }
            if !self.anchor.as_deref().is_some_and(alive) {
                self.anchor = self.focus.clone();
            }
            return;
        }
        if before.is_empty() || !follow {
            self.clear();
            return;
        }
        // Old position of the first selected row within its section.
        let old_rows: Vec<&String> = old
            .iter()
            .filter(|(s, _)| *s == section)
            .map(|(_, k)| k)
            .collect();
        let pos = old_rows
            .iter()
            .position(|k| before.contains(k))
            .unwrap_or(0);
        let new_rows: Vec<&String> = new
            .iter()
            .filter(|(s, _)| *s == section)
            .map(|(_, k)| k)
            .collect();
        match new_rows.get(pos.min(new_rows.len().saturating_sub(1))) {
            Some(k) if !new_rows.is_empty() => {
                let k = (*k).clone();
                self.select_only(section, &k);
            }
            _ => self.clear(),
        }
    }
}

/// Keys from `a` to `b` inclusive (either order), `None` if either is missing.
fn range_between(rows: &[String], a: &str, b: &str) -> Option<Vec<String>> {
    let i = rows.iter().position(|k| k == a)?;
    let j = rows.iter().position(|k| k == b)?;
    let (lo, hi) = if i <= j { (i, j) } else { (j, i) };
    Some(rows[lo..=hi].to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(n: &[&str]) -> Vec<String> {
        n.iter().map(|s| s.to_string()).collect()
    }

    fn flat(u: &[&str], s: &[&str]) -> Vec<FlatRow> {
        u.iter()
            .map(|k| (Section::Unstaged, k.to_string()))
            .chain(s.iter().map(|k| (Section::Staged, k.to_string())))
            .collect()
    }

    fn sel(s: &ListSelection, rows: &[String]) -> Vec<String> {
        s.ordered(rows).into_iter().cloned().collect()
    }

    const PLAIN: ClickMods = ClickMods {
        toggle: false,
        range: false,
    };
    const CMD: ClickMods = ClickMods {
        toggle: true,
        range: false,
    };
    const SHIFT: ClickMods = ClickMods {
        toggle: false,
        range: true,
    };
    const CMD_SHIFT: ClickMods = ClickMods {
        toggle: true,
        range: true,
    };

    #[test]
    fn click_toggle_and_ranges() {
        let rows = keys(&["a", "b", "c", "d", "e"]);
        let mut s = ListSelection::default();
        s.click(Section::Unstaged, "b", &rows, PLAIN);
        assert_eq!(s.single(), Some("b"));
        s.click(Section::Unstaged, "d", &rows, SHIFT);
        assert_eq!(sel(&s, &rows), keys(&["b", "c", "d"]));
        // Shift again from the same anchor shrinks / flips the range.
        s.click(Section::Unstaged, "a", &rows, SHIFT);
        assert_eq!(sel(&s, &rows), keys(&["a", "b"]));
        // ⌘ toggles one and moves the anchor.
        s.click(Section::Unstaged, "e", &rows, CMD);
        assert_eq!(sel(&s, &rows), keys(&["a", "b", "e"]));
        s.click(Section::Unstaged, "a", &rows, CMD);
        assert_eq!(sel(&s, &rows), keys(&["b", "e"]));
        // ⌘⇧ adds the range from the anchor (a) to c.
        s.click(Section::Unstaged, "c", &rows, CMD_SHIFT);
        assert_eq!(sel(&s, &rows), keys(&["a", "b", "c", "e"]));
        assert_eq!(s.focus(), Some("c"));
        // Toggling the last one off clears everything.
        let mut t = ListSelection::default();
        t.click(Section::Staged, "a", &rows, PLAIN);
        t.click(Section::Staged, "a", &rows, CMD);
        assert!(t.is_empty());
        assert_eq!(t.section(), None);
    }

    #[test]
    fn clicking_another_section_starts_over() {
        let rows = keys(&["a", "b"]);
        let mut s = ListSelection::default();
        s.click(Section::Unstaged, "a", &rows, PLAIN);
        s.click(Section::Staged, "b", &rows, SHIFT);
        assert_eq!(s.section(), Some(Section::Staged));
        assert_eq!(s.single(), Some("b"));
        s.click(Section::Unstaged, "a", &rows, CMD);
        assert_eq!(s.section(), Some(Section::Unstaged));
        assert_eq!(s.len(), 1);
    }

    #[test]
    fn select_all_selects_the_section() {
        let rows = keys(&["a", "b", "c"]);
        let mut s = ListSelection::default();
        s.select_all(Section::Staged, &rows);
        assert_eq!(s.len(), 3);
        assert_eq!(s.focus(), Some("c"));
        s.select_all(Section::Staged, &[]);
        assert_eq!(s.len(), 3);
    }

    #[test]
    fn arrow_keys_cross_sections_but_shift_does_not() {
        let f = flat(&["u1", "u2"], &["s1"]);
        let mut s = ListSelection::default();
        assert!(s.step(&f, 1, false));
        assert_eq!(s.single(), Some("u1"));
        s.step(&f, 1, false);
        s.step(&f, 1, false);
        assert_eq!(s.single(), Some("s1"));
        assert_eq!(s.section(), Some(Section::Staged));
        assert!(!s.step(&f, 1, false), "clamped at the end");
        s.step(&f, -2, false);
        assert_eq!(s.single(), Some("u1"));
        assert!(s.step(&f, 1, true));
        assert_eq!(s.len(), 2);
        assert!(!s.step(&f, 1, true), "shift stops at the section end");
        assert_eq!(s.len(), 2);
        // Up from nothing starts at the bottom.
        let mut t = ListSelection::default();
        t.step(&f, -1, false);
        assert_eq!(t.single(), Some("s1"));
    }

    #[test]
    fn revalidate_follows_to_the_next_row_after_staging() {
        let old = flat(&["a", "b", "c"], &[]);
        let mut s = ListSelection::default();
        s.click(Section::Unstaged, "b", &keys(&["a", "b", "c"]), PLAIN);
        // b was staged: it left the unstaged list.
        let new = flat(&["a", "c"], &["b"]);
        s.revalidate(&old, &new, true);
        assert_eq!(s.section(), Some(Section::Unstaged));
        assert_eq!(s.single(), Some("c"));
        // Staging the last one selects the one above.
        let old = new;
        let new = flat(&["a"], &["b", "c"]);
        s.revalidate(&old, &new, true);
        assert_eq!(s.single(), Some("a"));
        // And when the section empties, nothing is selected.
        let old = new;
        let new = flat(&[], &["a", "b", "c"]);
        s.revalidate(&old, &new, true);
        assert!(s.is_empty());
    }

    #[test]
    fn revalidate_keeps_survivors_and_can_skip_following() {
        let rows = keys(&["a", "b", "c"]);
        let old = flat(&["a", "b", "c"], &[]);
        let mut s = ListSelection::default();
        s.click(Section::Unstaged, "a", &rows, PLAIN);
        s.click(Section::Unstaged, "c", &rows, CMD);
        s.revalidate(&old, &flat(&["a", "b"], &[]), true);
        assert_eq!(s.single(), Some("a"));
        assert_eq!(s.focus(), Some("a"));
        let mut t = ListSelection::default();
        t.click(Section::Unstaged, "b", &rows, PLAIN);
        t.revalidate(&old, &flat(&["a", "c"], &[]), false);
        assert!(t.is_empty());
    }
}
