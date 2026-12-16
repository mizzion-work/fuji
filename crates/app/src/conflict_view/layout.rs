//! How the regions of a conflicted file line up across the Ours | Result |
//! Theirs (| Base) columns: one block per region, conflict rows padded to
//! the same height in every column, long common stretches folded, and the
//! line number each region starts at on each side.

use super::resolution::Resolution;
use git_core::conflict::Region;

/// Unchanged lines kept visible around a fold.
pub const CONTEXT: usize = 3;

/// The lines of `text` without line endings (`""` has none).
pub fn split_lines(text: &str) -> Vec<&str> {
    text.split_inclusive('\n')
        .map(|l| l.trim_end_matches('\n').trim_end_matches('\r'))
        .collect()
}

pub fn line_count(text: &str) -> usize {
    text.split_inclusive('\n').count()
}

/// One row of the aligned view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Block {
    /// Text both sides agree on, shown dimmed in every column.
    Common {
        region: usize,
        /// First region of the file (only trailing context matters).
        at_start: bool,
        /// Last region of the file (only leading context matters).
        at_end: bool,
    },
    /// Conflict number `conflict` (region `region`).
    Conflict { region: usize, conflict: usize },
}

/// One block per region, in file order.
pub fn blocks(res: &Resolution) -> Vec<Block> {
    let n = res.regions().len();
    res.regions()
        .iter()
        .enumerate()
        .map(|(i, r)| match r {
            Region::Common(_) => Block::Common {
                region: i,
                at_start: i == 0,
                at_end: i + 1 == n,
            },
            Region::Conflict { .. } => Block::Conflict {
                region: i,
                conflict: res.conflict_of_region(i).unwrap_or(0),
            },
        })
        .collect()
}

/// Part of a common block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Segment {
    /// Show `count` lines starting at line `first` of the block.
    Lines { first: usize, count: usize },
    /// `count` lines starting at `first` are folded away.
    Fold { first: usize, count: usize },
}

/// Which lines of a common block of `lines` lines to show: `context`
/// lines next to each neighbouring conflict, the rest folded (unless
/// `expanded`, or the fold would hide fewer than two lines).
pub fn common_segments(
    lines: usize,
    at_start: bool,
    at_end: bool,
    expanded: bool,
    context: usize,
) -> Vec<Segment> {
    let head = if at_start { 0 } else { context };
    let tail = if at_end { 0 } else { context };
    if expanded || lines < head + tail + 2 {
        return if lines == 0 {
            Vec::new()
        } else {
            vec![Segment::Lines {
                first: 0,
                count: lines,
            }]
        };
    }
    let mut out = Vec::new();
    if head > 0 {
        out.push(Segment::Lines {
            first: 0,
            count: head,
        });
    }
    out.push(Segment::Fold {
        first: head,
        count: lines - head - tail,
    });
    if tail > 0 {
        out.push(Segment::Lines {
            first: lines - tail,
            count: tail,
        });
    }
    out
}

/// Line counts of one conflict on each side and the common row height.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConflictRows {
    pub ours: usize,
    pub base: usize,
    pub theirs: usize,
    pub result: usize,
    /// Rows every column of this conflict is padded to (at least 1).
    pub height: usize,
}

/// Row counts for conflict `i`; the base only counts when it is shown.
pub fn conflict_rows(res: &Resolution, i: usize, show_base: bool) -> ConflictRows {
    let Some(s) = res.sides(i) else {
        return ConflictRows {
            ours: 0,
            base: 0,
            theirs: 0,
            result: 0,
            height: 1,
        };
    };
    let ours = line_count(s.ours);
    let theirs = line_count(s.theirs);
    let base = s.base.map(line_count).unwrap_or(0);
    let result = line_count(&res.current_text(i));
    let shown_base = if show_base { base } else { 0 };
    ConflictRows {
        ours,
        base,
        theirs,
        result,
        height: ours.max(theirs).max(result).max(shown_base).max(1),
    }
}

/// The lines of `text` padded with filler rows (`None`) up to `height`.
pub fn padded(text: &str, height: usize) -> Vec<Option<&str>> {
    let mut v: Vec<Option<&str>> = split_lines(text).into_iter().map(Some).collect();
    if v.len() < height {
        v.resize(height, None);
    }
    v
}

/// 1-based line number at which a region starts in each version.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Numbering {
    pub ours: usize,
    pub theirs: usize,
    pub base: usize,
    pub result: usize,
}

/// Start line of every region on each side (one entry per region).
pub fn numbering(res: &Resolution) -> Vec<Numbering> {
    let mut at = Numbering {
        ours: 1,
        theirs: 1,
        base: 1,
        result: 1,
    };
    let mut out = Vec::with_capacity(res.regions().len());
    let mut conflict = 0;
    for r in res.regions() {
        out.push(at);
        match r {
            Region::Common(s) => {
                let n = line_count(s);
                at.ours += n;
                at.theirs += n;
                at.base += n;
                at.result += n;
            }
            Region::Conflict {
                ours, base, theirs, ..
            } => {
                at.ours += line_count(ours);
                at.theirs += line_count(theirs);
                at.base += base.as_deref().map(line_count).unwrap_or(0);
                at.result += line_count(&res.pick_text(conflict, res.pick(conflict)));
                conflict += 1;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::conflict_view::resolution::Pick;
    use git_core::conflict::parse_markers;

    const FILE: &str = "1\n2\n3\n4\n5\n6\n7\n8\n9\n10\n<<<<<<< HEAD\no1\no2\no3\n||||||| base\nb1\n=======\nt1\n>>>>>>> feature\n11\n12\n";

    #[test]
    fn splits_lines() {
        assert_eq!(split_lines(""), Vec::<&str>::new());
        assert_eq!(split_lines("a\r\nb"), vec!["a", "b"]);
        assert_eq!(line_count("a\nb\n"), 2);
        assert_eq!(line_count("a\nb"), 2);
        assert_eq!(line_count(""), 0);
    }

    #[test]
    fn builds_blocks_in_file_order() {
        let r = Resolution::new(parse_markers(FILE));
        assert_eq!(
            blocks(&r),
            vec![
                Block::Common {
                    region: 0,
                    at_start: true,
                    at_end: false
                },
                Block::Conflict {
                    region: 1,
                    conflict: 0
                },
                Block::Common {
                    region: 2,
                    at_start: false,
                    at_end: true
                },
            ]
        );
    }

    #[test]
    fn folds_long_common_stretches() {
        // First block: only the lines before the conflict are context.
        assert_eq!(
            common_segments(10, true, false, false, 3),
            vec![
                Segment::Fold { first: 0, count: 7 },
                Segment::Lines { first: 7, count: 3 }
            ]
        );
        // Between two conflicts: context on both sides.
        assert_eq!(
            common_segments(10, false, false, false, 3),
            vec![
                Segment::Lines { first: 0, count: 3 },
                Segment::Fold { first: 3, count: 4 },
                Segment::Lines { first: 7, count: 3 }
            ]
        );
        // Last block.
        assert_eq!(
            common_segments(10, false, true, false, 3),
            vec![
                Segment::Lines { first: 0, count: 3 },
                Segment::Fold { first: 3, count: 7 }
            ]
        );
        // Too short to fold (would hide one line), or expanded.
        assert_eq!(
            common_segments(7, false, false, false, 3),
            vec![Segment::Lines { first: 0, count: 7 }]
        );
        assert_eq!(common_segments(8, false, false, false, 3).len(), 3);
        assert_eq!(
            common_segments(50, false, false, true, 3),
            vec![Segment::Lines {
                first: 0,
                count: 50
            }]
        );
        assert!(common_segments(0, true, true, false, 3).is_empty());
    }

    #[test]
    fn pads_conflict_rows_to_the_same_height() {
        let mut r = Resolution::new(parse_markers(FILE));
        let rows = conflict_rows(&r, 0, false);
        // Unresolved: the result shows the 9 lines of markers and sides.
        assert_eq!((rows.ours, rows.base, rows.theirs), (3, 1, 1));
        assert_eq!(rows.result, 9);
        assert_eq!(rows.height, 9);
        r.set_pick(0, Pick::Theirs);
        let rows = conflict_rows(&r, 0, false);
        assert_eq!(rows.height, 3);
        assert_eq!(padded("t1\n", rows.height), vec![Some("t1"), None, None]);
        assert_eq!(padded("a\nb\n", 1), vec![Some("a"), Some("b")]);
        r.set_pick(0, Pick::Custom(String::new()));
        assert_eq!(conflict_rows(&r, 0, true).height, 3);
        assert_eq!(conflict_rows(&r, 9, true).height, 1);
    }

    #[test]
    fn numbers_lines_per_side() {
        let mut r = Resolution::new(parse_markers(FILE));
        r.set_pick(0, Pick::OursThenTheirs);
        let n = numbering(&r);
        assert_eq!(n.len(), 3);
        assert_eq!(
            n[1],
            Numbering {
                ours: 11,
                theirs: 11,
                base: 11,
                result: 11
            }
        );
        // After the conflict: ours had 3 lines, theirs 1, base 1, result 4.
        assert_eq!(
            n[2],
            Numbering {
                ours: 14,
                theirs: 12,
                base: 12,
                result: 15
            }
        );
    }
}
