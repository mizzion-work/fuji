//! Lane layout for the commit graph. Pure computation, no git calls.
//!
//! # Geometry
//!
//! Every row has a fixed height and draws one node (the commit) at
//! `(lane, centre)`. A lane is a column; its x position is up to the renderer
//! (e.g. `lane * 16px + 8px`). Each row lists every line it needs, so rows can
//! be drawn independently (virtualised lists):
//!
//! * [`SegmentKind::PassThrough`]: vertical line from the top edge to the
//!   bottom edge of the row in `from_lane` (== `to_lane`), for a line of
//!   history passing by this commit.
//! * [`SegmentKind::ToNode`]: from the top edge at `from_lane` to the node
//!   centre (`to_lane` == node lane). Straight for the line coming from the
//!   commit's child above; a curve when another branch forked from here
//!   ("branch-out", seen from the parent).
//! * [`SegmentKind::FromNode`]: from the node centre (`from_lane` == node lane)
//!   to the bottom edge at `to_lane`. Straight for the first parent; a curve
//!   for a merged-in parent ("merge-in") or a line joining an existing lane.
//!
//! Lines leaving the bottom of the last row lead to parents that are not in
//! the list (truncated history) and simply run off the bottom.
//!
//! Lanes keep their column while they are alive (no compaction), so lines
//! never shift sideways mid-way; freed columns are reused by later branches.
//! Colours are small indices into the renderer's palette: each line of history
//! keeps its colour, and an index is reused once its line ends.

use std::collections::HashMap;

use crate::log::Commit;
use crate::types::Oid;

/// One commit fed to [`layout`]: rows must be in topological order (children
/// before parents), as produced by `log` with either order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GraphInput {
    /// Commit id.
    pub oid: Oid,
    /// Parents, first parent first. Parents not in the input are allowed.
    pub parents: Vec<Oid>,
}

impl From<&Commit> for GraphInput {
    fn from(c: &Commit) -> Self {
        GraphInput {
            oid: c.oid.clone(),
            parents: c.parents.clone(),
        }
    }
}

/// How a [`Segment`] runs through its row (see the module docs).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SegmentKind {
    /// Top edge → bottom edge in one lane.
    PassThrough,
    /// Top edge at `from_lane` → node centre.
    ToNode,
    /// Node centre → bottom edge at `to_lane`.
    FromNode,
}

/// One line to draw inside a row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Segment {
    /// Lane at the start of the line (top edge or node).
    pub from_lane: usize,
    /// Lane at the end of the line (node or bottom edge).
    pub to_lane: usize,
    /// Palette index of the line.
    pub color: usize,
    /// Where the line starts and ends.
    pub kind: SegmentKind,
}

impl Segment {
    /// True when the line is vertical.
    pub fn is_straight(&self) -> bool {
        self.from_lane == self.to_lane
    }
}

/// Layout of one row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GraphRow {
    /// Lane of the commit's node.
    pub lane: usize,
    /// Palette index of the node.
    pub color: usize,
    /// Lines to draw in this row: pass-throughs and lines into the node in
    /// top-lane order, then lines out of the node in parent order.
    pub segments: Vec<Segment>,
    /// Number of lane columns this row spans (max lane used + 1).
    pub width: usize,
}

/// Result of [`layout`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Graph {
    /// One row per input commit, same order.
    pub rows: Vec<GraphRow>,
    /// Widest row, in lanes.
    pub max_lanes: usize,
}

/// Lays out lanes for commits in topological order.
pub fn layout(input: &[GraphInput]) -> Graph {
    layout_with(
        input.len(),
        |i| input[i].oid.as_str(),
        |i| &input[i].parents,
    )
}

/// [`layout`] straight from `log` output, without copying ids.
pub fn layout_commits(commits: &[Commit]) -> Graph {
    layout_with(
        commits.len(),
        |i| commits[i].oid.as_str(),
        |i| &commits[i].parents,
    )
}

#[derive(Debug, Clone, Copy)]
struct Lane {
    /// Interned id of the commit this lane is heading to.
    target: u32,
    color: usize,
    /// The lane continues a first-parent chain.
    first_parent: bool,
}

#[derive(Default)]
struct Colors {
    used: Vec<bool>,
}

impl Colors {
    fn alloc(&mut self) -> usize {
        match self.used.iter().position(|u| !u) {
            Some(i) => {
                self.used[i] = true;
                i
            }
            None => {
                self.used.push(true);
                self.used.len() - 1
            }
        }
    }
    fn free(&mut self, c: usize) {
        if let Some(u) = self.used.get_mut(c) {
            *u = false;
        }
    }
}

fn layout_with<'a>(
    n: usize,
    oid: impl Fn(usize) -> &'a str,
    parents: impl Fn(usize) -> &'a [Oid],
) -> Graph {
    let mut ids: HashMap<&'a str, u32> = HashMap::with_capacity(n * 2);
    for i in 0..n {
        ids.entry(oid(i)).or_insert(i as u32);
    }
    let mut next_missing = n as u32;
    let mut lanes: Vec<Option<Lane>> = Vec::new();
    let mut colors = Colors::default();
    let mut rows = Vec::with_capacity(n);
    let mut max_lanes = 0;
    let mut parent_ids: Vec<u32> = Vec::new();
    let mut expecting: Vec<usize> = Vec::new();
    let mut freed_colors: Vec<usize> = Vec::new();
    let mut reserved: Vec<usize> = Vec::new();

    for i in 0..n {
        let id = i as u32;
        parent_ids.clear();
        for p in parents(i) {
            let pid = *ids.entry(p.as_str()).or_insert_with(|| {
                next_missing += 1;
                next_missing - 1
            });
            if !parent_ids.contains(&pid) {
                parent_ids.push(pid);
            }
        }
        let in_list = |pid: u32| (pid as usize) < n;

        expecting.clear();
        expecting.extend(
            lanes
                .iter()
                .enumerate()
                .filter(|(_, l)| l.is_some_and(|l| l.target == id))
                .map(|(k, _)| k),
        );
        let top_width = lanes.len();

        let (node, node_color) = if expecting.is_empty() {
            let slot = lanes
                .iter()
                .position(Option::is_none)
                .unwrap_or(lanes.len());
            (slot, colors.alloc())
        } else {
            let k = expecting
                .iter()
                .copied()
                .find(|&k| lanes[k].is_some_and(|l| l.first_parent))
                .unwrap_or(expecting[0]);
            (k, lanes[k].map(|l| l.color).unwrap_or(0))
        };

        let mut segments = Vec::with_capacity(lanes.len() + parent_ids.len());
        for (k, lane) in lanes.iter().enumerate() {
            let Some(l) = lane else { continue };
            if l.target == id {
                segments.push(Segment {
                    from_lane: k,
                    to_lane: node,
                    color: l.color,
                    kind: SegmentKind::ToNode,
                });
            } else {
                segments.push(Segment {
                    from_lane: k,
                    to_lane: k,
                    color: l.color,
                    kind: SegmentKind::PassThrough,
                });
            }
        }

        // Lines that ended in the node free their column and colour; neither is
        // reused within this row so curves in and out never overlap.
        freed_colors.clear();
        reserved.clear();
        for &k in &expecting {
            if k != node {
                if let Some(l) = lanes[k].take() {
                    freed_colors.push(l.color);
                }
                reserved.push(k);
            }
        }
        if node >= lanes.len() {
            lanes.resize(node + 1, None);
        }
        lanes[node] = None;

        match parent_ids.split_first() {
            None => freed_colors.push(node_color),
            Some((&p1, rest)) => {
                let existing = lanes.iter().position(|l| l.is_some_and(|l| l.target == p1));
                match existing {
                    // The parent will never appear: join the lane already heading there.
                    Some(k) if !in_list(p1) => {
                        let color = lanes[k].map(|l| l.color).unwrap_or(node_color);
                        segments.push(Segment {
                            from_lane: node,
                            to_lane: k,
                            color,
                            kind: SegmentKind::FromNode,
                        });
                        freed_colors.push(node_color);
                    }
                    _ => {
                        lanes[node] = Some(Lane {
                            target: p1,
                            color: node_color,
                            first_parent: true,
                        });
                        segments.push(Segment {
                            from_lane: node,
                            to_lane: node,
                            color: node_color,
                            kind: SegmentKind::FromNode,
                        });
                    }
                }
                for &p in rest {
                    if let Some(k) = lanes.iter().position(|l| l.is_some_and(|l| l.target == p)) {
                        let color = lanes[k].map(|l| l.color).unwrap_or(node_color);
                        segments.push(Segment {
                            from_lane: node,
                            to_lane: k,
                            color,
                            kind: SegmentKind::FromNode,
                        });
                        continue;
                    }
                    let slot = (0..)
                        .find(|&s| {
                            s >= lanes.len() || (lanes[s].is_none() && !reserved.contains(&s))
                        })
                        .unwrap_or(lanes.len());
                    if slot >= lanes.len() {
                        lanes.resize(slot + 1, None);
                    }
                    let color = colors.alloc();
                    lanes[slot] = Some(Lane {
                        target: p,
                        color,
                        first_parent: false,
                    });
                    segments.push(Segment {
                        from_lane: node,
                        to_lane: slot,
                        color,
                        kind: SegmentKind::FromNode,
                    });
                }
            }
        }
        for &c in &freed_colors {
            colors.free(c);
        }
        while lanes.last().is_some_and(Option::is_none) {
            lanes.pop();
        }
        let width = top_width.max(lanes.len()).max(node + 1);
        max_lanes = max_lanes.max(width);
        rows.push(GraphRow {
            lane: node,
            color: node_color,
            segments,
            width,
        });
    }
    Graph { rows, max_lanes }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    fn input(spec: &[(&str, &[&str])]) -> Vec<GraphInput> {
        spec.iter()
            .map(|(o, ps)| GraphInput {
                oid: Oid::from(*o),
                parents: ps.iter().map(|p| Oid::from(*p)).collect(),
            })
            .collect()
    }

    /// Compact text form: `lane c color: segments` with P(ass), T(o node), F(rom node).
    fn render(g: &Graph) -> Vec<String> {
        g.rows
            .iter()
            .map(|r| {
                let segs: Vec<String> = r
                    .segments
                    .iter()
                    .map(|s| match s.kind {
                        SegmentKind::PassThrough => format!("P{}c{}", s.from_lane, s.color),
                        SegmentKind::ToNode => {
                            format!("T{}>{}c{}", s.from_lane, s.to_lane, s.color)
                        }
                        SegmentKind::FromNode => {
                            format!("F{}>{}c{}", s.from_lane, s.to_lane, s.color)
                        }
                    })
                    .collect();
                format!("{}c{}: {}", r.lane, r.color, segs.join(" "))
                    .trim_end()
                    .to_string()
            })
            .collect()
    }

    /// Lines leaving the bottom of each row must enter the top of the next
    /// with the same lane and colour; lines into a node end at its lane.
    fn check_continuity(g: &Graph) {
        for (i, r) in g.rows.iter().enumerate() {
            for s in &r.segments {
                match s.kind {
                    SegmentKind::PassThrough => assert_eq!(s.from_lane, s.to_lane),
                    SegmentKind::ToNode => assert_eq!(s.to_lane, r.lane, "row {i}"),
                    SegmentKind::FromNode => assert_eq!(s.from_lane, r.lane, "row {i}"),
                }
                assert!(
                    s.from_lane < r.width && s.to_lane < r.width,
                    "row {i} width"
                );
            }
            assert!(r.lane < r.width);
            assert!(r.width <= g.max_lanes);
            if let Some(next) = g.rows.get(i + 1) {
                let bottom: BTreeSet<(usize, usize)> = r
                    .segments
                    .iter()
                    .filter(|s| s.kind != SegmentKind::ToNode)
                    .map(|s| (s.to_lane, s.color))
                    .collect();
                let top: BTreeSet<(usize, usize)> = next
                    .segments
                    .iter()
                    .filter(|s| s.kind != SegmentKind::FromNode)
                    .map(|s| (s.from_lane, s.color))
                    .collect();
                assert_eq!(bottom, top, "between rows {i} and {}", i + 1);
                // One colour per column at a boundary.
                let cols: BTreeSet<usize> = top.iter().map(|(l, _)| *l).collect();
                assert_eq!(
                    cols.len(),
                    top.len(),
                    "two colours in one column below row {i}"
                );
            }
        }
    }

    fn run(spec: &[(&str, &[&str])]) -> (Graph, Vec<String>) {
        let g = layout(&input(spec));
        check_continuity(&g);
        let r = render(&g);
        (g, r)
    }

    #[test]
    fn empty() {
        assert_eq!(layout(&[]), Graph::default());
    }

    #[test]
    fn linear() {
        let (g, r) = run(&[("a", &["b"]), ("b", &["c"]), ("c", &[])]);
        assert_eq!(r, vec!["0c0: F0>0c0", "0c0: T0>0c0 F0>0c0", "0c0: T0>0c0"]);
        assert_eq!(g.max_lanes, 1);
        assert_eq!(
            g.rows[0],
            GraphRow {
                lane: 0,
                color: 0,
                segments: vec![Segment {
                    from_lane: 0,
                    to_lane: 0,
                    color: 0,
                    kind: SegmentKind::FromNode
                }],
                width: 1
            }
        );
    }

    #[test]
    fn simple_merge() {
        let (g, r) = run(&[
            ("m", &["m1", "s1"]),
            ("s1", &["b"]),
            ("m1", &["b"]),
            ("b", &[]),
        ]);
        assert_eq!(
            r,
            vec![
                "0c0: F0>0c0 F0>1c1",
                "1c1: P0c0 T1>1c1 F1>1c1",
                "0c0: T0>0c0 P1c1 F0>0c0",
                "0c0: T0>0c0 T1>0c1",
            ]
        );
        assert_eq!(g.max_lanes, 2);
        assert_eq!(
            g.rows.iter().map(|r| r.width).collect::<Vec<_>>(),
            vec![2, 2, 2, 2]
        );
    }

    #[test]
    fn branch_tip_then_mainline() {
        // A feature tip listed first; main continues once they meet.
        let (_, r) = run(&[("f", &["x"]), ("m", &["x"]), ("x", &["y"]), ("y", &[])]);
        assert_eq!(
            r,
            vec![
                "0c0: F0>0c0",
                "1c1: P0c0 F1>1c1",
                "0c0: T0>0c0 T1>0c1 F0>0c0",
                "0c0: T0>0c0"
            ]
        );
    }

    #[test]
    fn octopus() {
        let (g, r) = run(&[
            ("o", &["a", "b", "c"]),
            ("a", &["r"]),
            ("b", &["r"]),
            ("c", &["r"]),
            ("r", &[]),
        ]);
        assert_eq!(
            r,
            vec![
                "0c0: F0>0c0 F0>1c1 F0>2c2",
                "0c0: T0>0c0 P1c1 P2c2 F0>0c0",
                "1c1: P0c0 T1>1c1 P2c2 F1>1c1",
                "2c2: P0c0 P1c1 T2>2c2 F2>2c2",
                "0c0: T0>0c0 T1>0c1 T2>0c2",
            ]
        );
        assert_eq!(g.max_lanes, 3);
    }

    #[test]
    fn criss_cross() {
        let (g, r) = run(&[
            ("m1", &["p", "q"]),
            ("m2", &["q", "p"]),
            ("p", &["r"]),
            ("q", &["r"]),
            ("r", &[]),
        ]);
        assert_eq!(
            r,
            vec![
                "0c0: F0>0c0 F0>1c1",
                "2c2: P0c0 P1c1 F2>2c2 F2>0c0",
                "0c0: T0>0c0 P1c1 P2c2 F0>0c0",
                "2c2: P0c0 T1>2c1 T2>2c2 F2>2c2",
                "0c0: T0>0c0 T2>0c2",
            ]
        );
        assert_eq!(g.max_lanes, 3);
    }

    #[test]
    fn multiple_roots_reuse_lanes_and_colours() {
        let (g, r) = run(&[
            ("a", &["r1"]),
            ("b", &["r2"]),
            ("r1", &[]),
            ("r2", &[]),
            ("c", &[]),
        ]);
        assert_eq!(
            r,
            vec![
                "0c0: F0>0c0",
                "1c1: P0c0 F1>1c1",
                "0c0: T0>0c0 P1c1",
                "1c1: T1>1c1",
                "0c0:"
            ]
        );
        assert_eq!(g.max_lanes, 2);
        assert_eq!(g.rows[4].width, 1);
    }

    #[test]
    fn truncated_history_runs_off_the_bottom() {
        let (g, r) = run(&[
            ("a", &["gone"]),
            ("b", &["gone"]),
            ("c", &["also-gone", "gone"]),
        ]);
        assert_eq!(
            r,
            vec!["0c0: F0>0c0", "1c1: P0c0 F1>0c0", "1c1: P0c0 F1>1c1 F1>0c0"]
        );
        // Two lines leave the last row.
        let last = g.rows.last().unwrap();
        assert_eq!(
            last.segments
                .iter()
                .filter(|s| s.kind != SegmentKind::ToNode)
                .count(),
            3
        );
    }

    #[test]
    fn stash_like_commit_beside_branch() {
        // A stash entry (parent = base) listed between branch commits.
        let (_, r) = run(&[
            ("m2", &["m1"]),
            ("stash", &["m1"]),
            ("m1", &["m0"]),
            ("m0", &[]),
        ]);
        assert_eq!(
            r,
            vec![
                "0c0: F0>0c0",
                "1c1: P0c0 F1>1c1",
                "0c0: T0>0c0 T1>0c1 F0>0c0",
                "0c0: T0>0c0"
            ]
        );
    }

    #[test]
    fn merge_on_side_line() {
        let (_, r) = run(&[
            ("t", &["a", "q"]),
            ("a", &["q2"]),
            ("q", &["x", "y"]),
            ("q2", &["x"]),
            ("y", &[]),
            ("x", &[]),
        ]);
        assert_eq!(r[2], "1c1: P0c0 T1>1c1 F1>1c1 F1>2c2");
    }

    #[test]
    fn column_and_colour_not_reused_within_row() {
        // Lane 1 ends in c while c needs a new lane for its second parent.
        let (_, r) = run(&[
            ("a", &["c"]),
            ("b", &["c"]),
            ("c", &["d", "e"]),
            ("d", &[]),
            ("e", &[]),
        ]);
        assert_eq!(
            r,
            vec![
                "0c0: F0>0c0",
                "1c1: P0c0 F1>1c1",
                "0c0: T0>0c0 T1>0c1 F0>0c0 F0>2c2",
                "0c0: T0>0c0 P2c2",
                "2c2: T2>2c2",
            ]
        );
    }

    #[test]
    fn duplicate_parent_listed_once() {
        let (_, r) = run(&[("a", &["b", "b"]), ("b", &[])]);
        assert_eq!(r, vec!["0c0: F0>0c0", "0c0: T0>0c0"]);
    }

    #[test]
    fn from_commits() {
        let c = Commit {
            oid: Oid::from("a"),
            parents: vec![],
            author: crate::Signature {
                name: "n".into(),
                email: "e".into(),
                time: 0,
            },
            committer: crate::Signature {
                name: "n".into(),
                email: "e".into(),
                time: 0,
            },
            subject: "s".into(),
            refs: vec![],
        };
        let g = layout_commits(std::slice::from_ref(&c));
        assert_eq!(g, layout(&[GraphInput::from(&c)]));
        assert_eq!(g.max_lanes, 1);
    }

    #[test]
    fn fifty_thousand_rows() {
        let n = 50_000;
        let names: Vec<String> = (0..n).map(|i| format!("{i:040x}")).collect();
        let mut rows = Vec::with_capacity(n);
        for i in 0..n {
            let mut parents = Vec::new();
            if i + 1 < n {
                parents.push(Oid(names[i + 1].clone()));
            }
            if i % 10 == 0 && i + 7 < n {
                parents.push(Oid(names[i + 7].clone()));
            }
            if i % 97 == 0 && i + 40 < n {
                parents.push(Oid(names[i + 40].clone()));
            }
            rows.push(GraphInput {
                oid: Oid(names[i].clone()),
                parents,
            });
        }
        let start = std::time::Instant::now();
        let g = layout(&rows);
        let elapsed = start.elapsed();
        assert_eq!(g.rows.len(), n);
        assert!(elapsed.as_secs_f64() < 3.0, "layout took {elapsed:?}");
        assert!(g.max_lanes < 16, "max lanes {}", g.max_lanes);
        check_continuity(&g);
    }

    #[test]
    fn real_repo_history() {
        let t = crate::testutil::TestRepo::new();
        t.commit("a", &[("a", "1")]);
        t.git(&["checkout", "-q", "-b", "side"]);
        t.commit("s", &[("s", "1")]);
        t.git(&["checkout", "-q", "main"]);
        t.commit("b", &[("a", "2")]);
        t.git(&["merge", "-q", "--no-ff", "--no-edit", "side"]);
        let commits = crate::log::log(&t.repo, &Default::default()).unwrap();
        let g = layout_commits(&commits);
        check_continuity(&g);
        assert_eq!(g.rows.len(), 4);
        assert_eq!(g.max_lanes, 2);
        assert_eq!(g.rows[0].lane, 0);
        assert_eq!(g.rows[3].lane, 0);
    }
}
