//! The resolution of one text file: which side each conflict region takes
//! (or the user's own text), the result text, and unresolved counting.
//! Plain data; the view keeps one [`Resolution`] per open file.

use git_core::conflict::{Choice, ConflictFile, Region, render};

/// How one conflict region is resolved.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Pick {
    /// Not chosen yet: the result keeps the conflict markers.
    #[default]
    Unresolved,
    Ours,
    Theirs,
    /// Ours, then theirs.
    OursThenTheirs,
    /// Theirs, then ours.
    TheirsThenOurs,
    /// The common ancestor's text.
    Base,
    /// Text typed in the result column.
    Custom(String),
}

/// The three versions of one conflict region.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sides<'a> {
    pub ours: &'a str,
    /// `None` when neither the markers nor the stages give a base.
    pub base: Option<&'a str>,
    pub theirs: &'a str,
    pub ours_label: &'a str,
    pub theirs_label: &'a str,
}

/// Does `line` (with or without its line ending) start a conflict marker
/// of the default size? Matches `<<<<<<<`, `|||||||`, `=======`, `>>>>>>>`.
pub fn marker_char(line: &str) -> Option<char> {
    let body = line.trim_end_matches(['\n', '\r']);
    for c in ['<', '|', '=', '>'] {
        let mut chars = body.chars();
        if (0..7).all(|_| chars.next() == Some(c)) {
            match chars.next() {
                None => return Some(c),
                Some(' ') if c != '=' => return Some(c),
                _ => {}
            }
        }
    }
    None
}

/// True when `text` still holds a conflict (an opening or closing marker
/// line). A lone `=======` (e.g. a Markdown heading underline) does not
/// count.
pub fn has_markers(text: &str) -> bool {
    text.split_inclusive('\n')
        .any(|l| matches!(marker_char(l), Some('<' | '>')))
}

/// `a` followed by `b`, adding a line break if `a` does not end with one.
fn join(a: &str, b: &str, eol: &str) -> String {
    let mut s = a.to_string();
    if !s.is_empty() && !s.ends_with('\n') && !b.is_empty() {
        s.push_str(eol);
    }
    s.push_str(b);
    s
}

/// One file's conflict regions and the pick for each conflict.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Resolution {
    regions: Vec<Region>,
    /// Index into `regions` of the n-th conflict.
    conflicts: Vec<usize>,
    picks: Vec<Pick>,
    crlf: bool,
}

impl Resolution {
    pub fn new(file: ConflictFile) -> Self {
        let regions = file.regions;
        let conflicts: Vec<usize> = regions
            .iter()
            .enumerate()
            .filter(|(_, r)| matches!(r, Region::Conflict { .. }))
            .map(|(i, _)| i)
            .collect();
        let crlf = regions.iter().any(|r| match r {
            Region::Common(s) => s.contains("\r\n"),
            Region::Conflict { ours, theirs, .. } => {
                ours.contains("\r\n") || theirs.contains("\r\n")
            }
        });
        Self {
            picks: vec![Pick::Unresolved; conflicts.len()],
            regions,
            conflicts,
            crlf,
        }
    }

    pub fn regions(&self) -> &[Region] {
        &self.regions
    }

    pub fn conflict_count(&self) -> usize {
        self.conflicts.len()
    }

    /// The conflict number of region `region`, if it is a conflict.
    pub fn conflict_of_region(&self, region: usize) -> Option<usize> {
        self.conflicts.iter().position(|r| *r == region)
    }

    /// Region index of conflict `i`.
    pub fn region_of_conflict(&self, i: usize) -> Option<usize> {
        self.conflicts.get(i).copied()
    }

    fn eol(&self) -> &'static str {
        if self.crlf { "\r\n" } else { "\n" }
    }

    pub fn sides(&self, i: usize) -> Option<Sides<'_>> {
        match self.regions.get(*self.conflicts.get(i)?)? {
            Region::Conflict {
                ours,
                base,
                theirs,
                ours_label,
                theirs_label,
            } => Some(Sides {
                ours,
                base: base.as_deref(),
                theirs,
                ours_label,
                theirs_label,
            }),
            Region::Common(_) => None,
        }
    }

    /// Labels after the first conflict's markers, if any.
    pub fn marker_labels(&self) -> Option<(&str, &str)> {
        self.sides(0).map(|s| (s.ours_label, s.theirs_label))
    }

    pub fn pick(&self, i: usize) -> &Pick {
        self.picks.get(i).unwrap_or(&Pick::Unresolved)
    }

    pub fn set_pick(&mut self, i: usize, pick: Pick) {
        if let Some(p) = self.picks.get_mut(i) {
            *p = pick;
        }
    }

    /// Has the user chosen anything yet?
    pub fn is_dirty(&self) -> bool {
        self.picks.iter().any(|p| *p != Pick::Unresolved)
    }

    pub fn is_resolved(&self, i: usize) -> bool {
        match self.pick(i) {
            Pick::Unresolved => false,
            Pick::Custom(s) => !has_markers(s),
            _ => true,
        }
    }

    pub fn unresolved_count(&self) -> usize {
        (0..self.conflict_count())
            .filter(|i| !self.is_resolved(*i))
            .count()
    }

    /// The conflict written back with its markers.
    fn marker_text(&self, i: usize) -> String {
        match self.conflicts.get(i).and_then(|r| self.regions.get(*r)) {
            Some(r) => render(std::slice::from_ref(r), &[]),
            None => String::new(),
        }
    }

    /// The text conflict `i` contributes to the result with `pick`.
    pub fn pick_text(&self, i: usize, pick: &Pick) -> String {
        let Some(s) = self.sides(i) else {
            return String::new();
        };
        let eol = self.eol();
        match pick {
            Pick::Unresolved => self.marker_text(i),
            Pick::Ours => s.ours.to_string(),
            Pick::Theirs => s.theirs.to_string(),
            Pick::OursThenTheirs => join(s.ours, s.theirs, eol),
            Pick::TheirsThenOurs => join(s.theirs, s.ours, eol),
            Pick::Base => s.base.unwrap_or("").to_string(),
            Pick::Custom(t) => t.clone(),
        }
    }

    /// The current text of conflict `i` in the result.
    pub fn current_text(&self, i: usize) -> String {
        self.pick_text(i, self.pick(i))
    }

    /// The whole merged file as it would be written.
    pub fn result_text(&self) -> String {
        let choices: Vec<Choice> = (0..self.conflict_count())
            .map(|i| match self.pick(i) {
                Pick::Ours => Choice::Ours,
                Pick::Theirs => Choice::Theirs,
                Pick::OursThenTheirs => Choice::Both,
                Pick::Base => Choice::Base,
                Pick::Unresolved | Pick::TheirsThenOurs | Pick::Custom(_) => {
                    Choice::Custom(self.current_text(i))
                }
            })
            .collect();
        render(&self.regions, &choices)
    }

    /// Text for conflict `i`'s editor: `\n` line endings, without the final
    /// line break (an editor shows that as an extra empty line).
    pub fn editor_text(&self, i: usize) -> String {
        let t = self.current_text(i).replace("\r\n", "\n");
        t.strip_suffix('\n').map(str::to_string).unwrap_or(t)
    }

    /// The user typed `text` into conflict `i`'s editor. Keeps the pick when
    /// the text is unchanged; otherwise the region becomes `Custom`, with
    /// the file's line endings and a final line break like the sides have.
    /// Returns whether anything changed.
    pub fn apply_editor_text(&mut self, i: usize, text: &str) -> bool {
        if i >= self.conflict_count() || text == self.editor_text(i) {
            return false;
        }
        let s = self.sides(i).expect("conflict exists");
        let sides = [s.ours, s.theirs];
        let trailing =
            sides.iter().any(|t| t.ends_with('\n')) || sides.iter().all(|t| t.is_empty());
        let eol = self.eol();
        let mut custom = text.replace("\r\n", "\n");
        if eol != "\n" {
            custom = custom.replace('\n', eol);
        }
        if !custom.is_empty() && trailing && !custom.ends_with('\n') {
            custom.push_str(eol);
        }
        self.set_pick(i, Pick::Custom(custom));
        true
    }

    /// The conflict to move to from `current` with ⌥↓ (`forward`) / ⌥↑:
    /// the nearest unresolved one in that direction (wrapping around), or
    /// the adjacent conflict when nothing else is unresolved.
    pub fn next_conflict(&self, current: Option<usize>, forward: bool) -> Option<usize> {
        let n = self.conflict_count();
        if n == 0 {
            return None;
        }
        let start = match (current, forward) {
            (Some(c), _) => c.min(n - 1),
            (None, true) => n - 1, // so the first step lands on 0
            (None, false) => 0,    // so the first step lands on n - 1
        };
        let step = |i: usize| {
            if forward {
                (i + 1) % n
            } else {
                (i + n - 1) % n
            }
        };
        let mut i = start;
        let steps = if current.is_some() { n - 1 } else { n };
        for _ in 0..steps {
            i = step(i);
            if !self.is_resolved(i) {
                return Some(i);
            }
        }
        match (current, forward) {
            (None, true) => Some(0),
            (None, false) => Some(n - 1),
            (Some(c), true) => Some((c + 1).min(n - 1)),
            (Some(c), false) => Some(c.saturating_sub(1)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use git_core::conflict::parse_markers;

    const FILE: &str = "a\n<<<<<<< HEAD\nours1\n=======\ntheirs1\n>>>>>>> feature\nb\n<<<<<<< HEAD\nours2\n||||||| base\nbase2\n=======\ntheirs2\n>>>>>>> feature\nc\n";

    fn res() -> Resolution {
        Resolution::new(parse_markers(FILE))
    }

    fn set_all(r: &mut Resolution, pick: Pick) {
        for i in 0..r.conflict_count() {
            r.set_pick(i, pick.clone());
        }
    }

    #[test]
    fn detects_markers() {
        assert_eq!(marker_char("<<<<<<< HEAD\n"), Some('<'));
        assert_eq!(marker_char("<<<<<<<"), Some('<'));
        assert_eq!(marker_char("=======\r\n"), Some('='));
        assert_eq!(marker_char("======= x"), None);
        assert_eq!(marker_char("<<<<<<<< too long"), None);
        assert_eq!(marker_char("<<<<<<"), None);
        assert_eq!(marker_char(">>>>>>> feature"), Some('>'));
        assert!(has_markers(FILE));
        assert!(!has_markers("Title\n=======\ntext\n"));
        assert!(!has_markers("x <<<<<<< y\n"));
    }

    #[test]
    fn unresolved_result_keeps_markers() {
        let r = res();
        assert_eq!(r.conflict_count(), 2);
        assert_eq!(r.unresolved_count(), 2);
        // git-core keeps no label for the `|||||||` line; everything else
        // round-trips byte for byte.
        assert_eq!(r.result_text(), FILE.replace("||||||| base", "|||||||"));
        assert!(!r.is_dirty());
        assert_eq!(r.marker_labels(), Some(("HEAD", "feature")));
    }

    #[test]
    fn applies_choices() {
        let mut r = res();
        r.set_pick(0, Pick::Ours);
        assert_eq!(r.unresolved_count(), 1);
        assert!(has_markers(&r.result_text()));
        r.set_pick(1, Pick::Base);
        assert_eq!(r.result_text(), "a\nours1\nb\nbase2\nc\n");
        r.set_pick(0, Pick::TheirsThenOurs);
        r.set_pick(1, Pick::OursThenTheirs);
        assert_eq!(r.result_text(), "a\ntheirs1\nours1\nb\nours2\ntheirs2\nc\n");
        set_all(&mut r, Pick::Theirs);
        assert_eq!(r.result_text(), "a\ntheirs1\nb\ntheirs2\nc\n");
        assert_eq!(r.unresolved_count(), 0);
        assert!(!has_markers(&r.result_text()));
    }

    #[test]
    fn joins_sides_without_final_newline() {
        let mut r = Resolution::new(parse_markers(
            "x\n<<<<<<< a\nours\n=======\ntheirs\n>>>>>>> b\n",
        ));
        // Simulate sides at EOF without a final newline.
        if let Region::Conflict { ours, theirs, .. } = &mut r.regions[1] {
            *ours = "ours".into();
            *theirs = "theirs".into();
        }
        r.set_pick(0, Pick::OursThenTheirs);
        assert_eq!(r.result_text(), "x\nours\ntheirs");
        // A typed edit keeps the side's missing final newline.
        assert!(r.apply_editor_text(0, "mine"));
        assert_eq!(r.result_text(), "x\nmine");
    }

    #[test]
    fn editor_round_trip() {
        let mut r = res();
        r.set_pick(0, Pick::Ours);
        assert_eq!(r.editor_text(0), "ours1");
        // Unchanged text keeps the pick.
        assert!(!r.apply_editor_text(0, "ours1"));
        assert_eq!(r.pick(0), &Pick::Ours);
        assert!(r.apply_editor_text(0, "ours1\nmore"));
        assert_eq!(r.pick(0), &Pick::Custom("ours1\nmore\n".into()));
        assert!(r.is_resolved(0));
        // Deleting everything resolves to nothing.
        assert!(r.apply_editor_text(0, ""));
        assert_eq!(r.current_text(0), "");
        assert!(r.is_resolved(0));
        // Leaving markers in typed text keeps it unresolved.
        let markers = r.pick_text(1, &Pick::Unresolved);
        assert!(r.apply_editor_text(0, &format!("x\n{markers}")));
        assert!(!r.is_resolved(0));
        // An unresolved region's editor shows the markers.
        assert!(r.editor_text(1).starts_with("<<<<<<< HEAD\nours2"));
        assert!(r.editor_text(1).ends_with(">>>>>>> feature"));
    }

    #[test]
    fn crlf_files_stay_crlf() {
        let text = FILE.replace('\n', "\r\n");
        let mut r = Resolution::new(parse_markers(&text));
        r.set_pick(1, Pick::Ours);
        assert!(r.apply_editor_text(0, "one\ntwo"));
        assert_eq!(r.result_text(), "a\r\none\r\ntwo\r\nb\r\nours2\r\nc\r\n");
        assert_eq!(r.editor_text(0), "one\ntwo");
    }

    #[test]
    fn navigation_prefers_unresolved() {
        let mut r = Resolution::new(parse_markers(&FILE.repeat(2)));
        assert_eq!(r.conflict_count(), 4);
        assert_eq!(r.next_conflict(None, true), Some(0));
        assert_eq!(r.next_conflict(None, false), Some(3));
        r.set_pick(1, Pick::Ours);
        r.set_pick(2, Pick::Ours);
        assert_eq!(r.next_conflict(Some(0), true), Some(3));
        assert_eq!(r.next_conflict(Some(3), true), Some(0)); // wraps
        assert_eq!(r.next_conflict(Some(0), false), Some(3));
        set_all(&mut r, Pick::Theirs);
        // Everything resolved: plain stepping, no wrap.
        assert_eq!(r.next_conflict(Some(1), true), Some(2));
        assert_eq!(r.next_conflict(Some(3), true), Some(3));
        assert_eq!(r.next_conflict(Some(0), false), Some(0));
        assert_eq!(Resolution::default().next_conflict(None, true), None);
    }

    #[test]
    fn maps_regions_and_conflicts() {
        let r = res();
        assert_eq!(r.region_of_conflict(0), Some(1));
        assert_eq!(r.region_of_conflict(1), Some(3));
        assert_eq!(r.conflict_of_region(3), Some(1));
        assert_eq!(r.conflict_of_region(0), None);
        assert_eq!(r.sides(1).unwrap().base, Some("base2\n"));
        assert_eq!(r.sides(0).unwrap().base, None);
    }
}
