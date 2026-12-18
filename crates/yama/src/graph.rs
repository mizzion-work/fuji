//! Turns git-core's lane layout into box-drawing characters, one terminal row
//! per commit. Lane `n` sits in character column `2n`; the odd columns carry
//! the horizontal parts of curves.

use git_core::graph::{GraphRow, SegmentKind};

const UP: u8 = 1;
const DOWN: u8 = 2;
const LEFT: u8 = 4;
const RIGHT: u8 = 8;

/// How the commit's node is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NodeKind {
    Commit,
    Merge,
    Head,
}

impl NodeKind {
    fn glyph(self) -> char {
        match self {
            NodeKind::Commit => '●',
            NodeKind::Merge => '◆',
            NodeKind::Head => '◉',
        }
    }
}

/// One character of the graph and its lane colour index.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cell {
    pub ch: char,
    pub color: usize,
}

fn glyph(bits: u8) -> char {
    match bits {
        0 => ' ',
        b if b == UP | DOWN => '│',
        b if b == UP || b == DOWN => '│',
        b if b == LEFT | RIGHT || b == LEFT || b == RIGHT => '─',
        b if b == UP | LEFT => '╯',
        b if b == UP | RIGHT => '╰',
        b if b == DOWN | LEFT => '╮',
        b if b == DOWN | RIGHT => '╭',
        b if b == UP | DOWN | LEFT => '┤',
        b if b == UP | DOWN | RIGHT => '├',
        b if b == UP | LEFT | RIGHT => '┴',
        b if b == DOWN | LEFT | RIGHT => '┬',
        _ => '┼',
    }
}

/// Characters for one row, `2 * width - 1` wide (no trailing gap column).
pub fn render_row(row: &GraphRow, node: NodeKind) -> Vec<Cell> {
    let cols = (row.width.max(row.lane + 1)) * 2;
    let mut bits = vec![0u8; cols];
    let mut color = vec![row.color; cols];

    let horizontal = |bits: &mut [u8], color: &mut [usize], a: usize, b: usize, c: usize| {
        let (lo, hi) = (a.min(b), a.max(b));
        for x in (2 * lo + 1)..(2 * hi) {
            bits[x] |= LEFT | RIGHT;
            color[x] = c;
        }
    };

    // Vertical pass-throughs first so curves crossing them win the colour.
    for s in &row.segments {
        if s.kind == SegmentKind::PassThrough {
            let x = 2 * s.from_lane;
            bits[x] |= UP | DOWN;
            color[x] = s.color;
        }
    }
    for s in &row.segments {
        match s.kind {
            SegmentKind::PassThrough => {}
            SegmentKind::ToNode => {
                let (f, n) = (s.from_lane, row.lane);
                if f == n {
                    bits[2 * n] |= UP;
                } else {
                    bits[2 * f] |= UP | if f > n { LEFT } else { RIGHT };
                    color[2 * f] = s.color;
                    horizontal(&mut bits, &mut color, f, n, s.color);
                }
            }
            SegmentKind::FromNode => {
                let (n, t) = (row.lane, s.to_lane);
                if t == n {
                    bits[2 * n] |= DOWN;
                } else {
                    bits[2 * t] |= DOWN | if t > n { LEFT } else { RIGHT };
                    color[2 * t] = s.color;
                    horizontal(&mut bits, &mut color, n, t, s.color);
                }
            }
        }
    }

    let mut out: Vec<Cell> = bits
        .iter()
        .zip(&color)
        .map(|(&b, &c)| Cell {
            ch: glyph(b),
            color: c,
        })
        .collect();
    out[2 * row.lane] = Cell {
        ch: node.glyph(),
        color: row.color,
    };
    // Drop the trailing gap column.
    out.pop();
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use git_core::Oid;
    use git_core::graph::{GraphInput, layout};

    fn input(spec: &[(&str, &[&str])]) -> Vec<GraphInput> {
        spec.iter()
            .map(|(o, ps)| GraphInput {
                oid: Oid((*o).into()),
                parents: ps.iter().map(|p| Oid((*p).into())).collect(),
            })
            .collect()
    }

    fn text(spec: &[(&str, &[&str])]) -> Vec<String> {
        let g = layout(&input(spec));
        g.rows
            .iter()
            .enumerate()
            .map(|(i, r)| {
                let node = if spec[i].1.len() > 1 {
                    NodeKind::Merge
                } else {
                    NodeKind::Commit
                };
                render_row(r, node).iter().map(|c| c.ch).collect::<String>()
            })
            .collect()
    }

    #[test]
    fn linear_history_is_one_column() {
        let rows = text(&[("c", &["b"]), ("b", &["a"]), ("a", &[])]);
        assert_eq!(rows, vec!["●", "●", "●"]);
    }

    #[test]
    fn branch_and_merge_curves() {
        // m merges f into main; f and b both come from a.
        let rows = text(&[("m", &["b", "f"]), ("f", &["a"]), ("b", &["a"]), ("a", &[])]);
        assert_eq!(rows[0], "◆─╮");
        assert_eq!(rows[1], "│ ●");
        assert_eq!(rows[2], "● │");
        assert_eq!(rows[3], "●─╯");
    }

    #[test]
    fn glyphs_cover_every_combination() {
        for b in 0..16u8 {
            let g = glyph(b);
            assert!(b == 0 || g != ' ', "bits {b} have no glyph");
        }
    }
}
