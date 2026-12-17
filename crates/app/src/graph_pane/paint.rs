//! Drawing the lane graph of one row.
//!
//! Geometry is pure ([`shape`], tested); [`paint_row`] turns it into GPUI
//! paths. Lines meet the row's top and bottom edges vertically at their lane
//! centre, so rows drawn independently join up. A line that changes lane runs
//! vertically, turns through a rounded corner and runs horizontally into
//! (or out of) the node, like a rail.

use git_core::graph::{GraphRow, Segment, SegmentKind};
use gpui_kit::{
    App, BorderStyle, Bounds, ContentMask, Hsla, PathBuilder, Pixels, Window, point, px, quad, size,
};

/// Width of one lane column.
pub const LANE_W: f32 = 16.0;
/// Row height (uniform; equals `theme::GRAPH_ROW_H`).
pub const ROW_H: f32 = 28.0;
/// Node radius (a 10px dot).
pub const NODE_R: f32 = 5.0;
/// Line width.
pub const LINE_W: f32 = 2.0;
/// Padding left of lane 0.
pub const GRAPH_PAD: f32 = 8.0;

/// One drawing step in row-local coordinates (x right, y down).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Op {
    Move(f32, f32),
    Line(f32, f32),
    /// Quadratic curve: control point, then end point.
    Quad(f32, f32, f32, f32),
}

/// x of the centre of `lane`.
pub fn lane_x(lane: usize) -> f32 {
    GRAPH_PAD + LANE_W * lane as f32 + LANE_W / 2.0
}

/// Width needed to draw `lanes` lanes.
pub fn graph_width(lanes: usize) -> f32 {
    GRAPH_PAD * 2.0 + LANE_W * lanes.max(1) as f32
}

/// The path of one segment.
pub fn shape(seg: &Segment, h: f32) -> Vec<Op> {
    let c = h / 2.0;
    let (xf, xt) = (lane_x(seg.from_lane), lane_x(seg.to_lane));
    let r = c.min((xt - xf).abs());
    let dir = if xt > xf { 1.0 } else { -1.0 };
    match seg.kind {
        SegmentKind::PassThrough => vec![Op::Move(xf, 0.0), Op::Line(xf, h)],
        SegmentKind::ToNode if seg.is_straight() => vec![Op::Move(xf, 0.0), Op::Line(xf, c)],
        SegmentKind::FromNode if seg.is_straight() => vec![Op::Move(xf, c), Op::Line(xf, h)],
        // Down from the top edge in `from_lane`, turn, across into the node.
        SegmentKind::ToNode => vec![
            Op::Move(xf, 0.0),
            Op::Line(xf, c - r),
            Op::Quad(xf, c, xf + dir * r, c),
            Op::Line(xt, c),
        ],
        // Across out of the node, turn, down to the bottom edge in `to_lane`.
        SegmentKind::FromNode => vec![
            Op::Move(xf, c),
            Op::Line(xt - dir * r, c),
            Op::Quad(xt, c, xt, c + r),
            Op::Line(xt, h),
        ],
    }
}

/// How a row's node is drawn (never colour alone: shapes differ).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NodeStyle {
    /// Filled dot.
    Commit,
    /// Hollow ring (merge commit).
    Merge,
    /// Filled dot with an outer ring (HEAD's commit).
    Head,
    /// Hollow rounded square (stash entry).
    Stash,
    /// Dashed hollow ring (the working copy row).
    WorkingCopy,
}

/// Everything needed to paint one row's graph cell (cloned per visible row).
#[derive(Debug, Clone)]
pub struct RowGraph {
    pub segments: Vec<Segment>,
    pub node_lane: usize,
    pub node_color: usize,
    pub node: NodeStyle,
    /// Dashed connector from the working-copy node down to HEAD (top edge →
    /// node in HEAD's row, node → bottom edge in the working-copy row).
    pub wc_link: WcLink,
    /// A ref pill in the Branch / Tag column points at this node: draw a
    /// connector from the cell's left edge to the node.
    pub ref_link: bool,
    /// A root commit (no parents): the trunk ends here, so the node sits on a
    /// short base bar.
    pub root: bool,
    /// Fraction of the cell drawn, from the top, while lanes draw in (1 =
    /// all of it).
    pub draw: f32,
    /// Node size relative to normal, for its pop when it appears.
    pub node_scale: f32,
}

/// The static glow around HEAD's node: (radius, opacity) of each ring of the
/// halo, outermost first. The outer radius stays inside a row.
pub const HEAD_GLOW: [(f32, f32); 3] = [
    (NODE_R + 8.0, 0.07),
    (NODE_R + 6.0, 0.10),
    (NODE_R + 4.0, 0.16),
];

/// The base bar under a root commit's node: (half width, gap below the node,
/// thickness).
pub const ROOT_BAR: (f32, f32, f32) = (NODE_R + 2.0, 3.0, 2.0);

/// The base bar of a root commit in lane `lane`, as (x, y, w, h) in row
/// coordinates.
pub fn root_bar_rect(lane: usize, h: f32) -> (f32, f32, f32, f32) {
    let (half, gap, thick) = ROOT_BAR;
    let x = lane_x(lane);
    let y = h / 2.0 + NODE_R + 1.0 + gap;
    (x - half, y, half * 2.0, thick)
}

/// Width of the connector between a ref pill and its node.
pub const REF_LINK_W: f32 = 1.5;

/// The connector from the left edge to the node of `lane`, as (x, y, w, h)
/// in row coordinates (stops at the node's edge so the node keeps its
/// shape). It is the same box the Branch / Tag cell draws for its part of the
/// line (a `REF_LINK_W` tall div centred in the row), so the two parts meet
/// at the same height and thickness.
pub fn ref_link_rect(lane: usize, h: f32) -> (f32, f32, f32, f32) {
    (
        0.0,
        h / 2.0 - REF_LINK_W / 2.0,
        lane_x(lane) - NODE_R,
        REF_LINK_W,
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WcLink {
    None,
    /// Draw node → bottom edge.
    Down,
    /// Draw top edge → node.
    Up,
}

impl RowGraph {
    pub fn from_row(row: &GraphRow, node: NodeStyle) -> Self {
        Self {
            segments: row.segments.clone(),
            node_lane: row.lane,
            node_color: row.color,
            node,
            wc_link: WcLink::None,
            ref_link: false,
            root: false,
            draw: 1.,
            node_scale: 1.,
        }
    }

    /// Takes this frame's motion (see `graph_pane::motion`).
    pub fn moving(mut self, m: Option<super::motion::RowMotion>) -> Self {
        if let Some(m) = m {
            self.draw = m.draw;
            self.node_scale = m.node_scale;
        }
        self
    }
}

/// Palette lookups done once per frame by the caller.
#[derive(Clone)]
pub struct Colors {
    pub lanes: [Hsla; crate::theme::LANE_COUNT],
    pub background: Hsla,
    pub working_copy: Hsla,
}

impl Colors {
    pub fn lane(&self, ix: usize) -> Hsla {
        self.lanes[ix % self.lanes.len()]
    }
}

fn add_ops(b: &mut PathBuilder, origin: gpui_kit::Point<Pixels>, ops: &[Op]) {
    let p = |x: f32, y: f32| point(origin.x + px(x), origin.y + px(y));
    for op in ops {
        match *op {
            Op::Move(x, y) => b.move_to(p(x, y)),
            Op::Line(x, y) => b.line_to(p(x, y)),
            Op::Quad(cx, cy, x, y) => b.curve_to(p(x, y), p(cx, cy)),
        }
    }
}

/// Paints `row` into `bounds` (clipped to it).
pub fn paint_row(
    bounds: Bounds<Pixels>,
    row: &RowGraph,
    colors: &Colors,
    window: &mut Window,
    _cx: &mut App,
) {
    let h = f32::from(bounds.size.height);
    let origin = bounds.origin;
    if row.draw <= 0. {
        return;
    }
    // While lanes draw in, only the top `draw` of the cell shows.
    let mut mask = bounds;
    mask.size.height = px(h * row.draw.min(1.));
    window.with_content_mask(Some(ContentMask { bounds: mask }), |window| {
        // Under the lanes, so lines it crosses stay on top.
        // A quad, like the cell's div, not a stroked path: a path's
        // anti-aliasing puts it half a device pixel off the div's line.
        if row.ref_link {
            let (x, y, w, lh) = ref_link_rect(row.node_lane, h);
            let fill = colors.lane(row.node_color).opacity(0.85);
            window.paint_quad(quad(
                Bounds::new(
                    point(origin.x + px(x), origin.y + px(y)),
                    size(px(w), px(lh)),
                ),
                px(0.),
                fill,
                px(0.),
                fill,
                BorderStyle::Solid,
            ));
        }
        // One stroked path per colour keeps the number of paths small.
        let mut done = [false; crate::theme::LANE_COUNT];
        for (i, seg) in row.segments.iter().enumerate() {
            let slot = seg.color % crate::theme::LANE_COUNT;
            if done[slot] {
                continue;
            }
            done[slot] = true;
            let mut b = PathBuilder::stroke(px(LINE_W));
            for s in row.segments[i..]
                .iter()
                .filter(|s| s.color % crate::theme::LANE_COUNT == slot)
            {
                add_ops(&mut b, origin, &shape(s, h));
            }
            if let Ok(path) = b.build() {
                window.paint_path(path, colors.lane(seg.color));
            }
        }

        let c = h / 2.0;
        let x = lane_x(row.node_lane);
        if row.wc_link != WcLink::None {
            let (y0, y1) = match row.wc_link {
                WcLink::Down => (c, h),
                _ => (0.0, c),
            };
            let mut b = PathBuilder::stroke(px(1.5)).dash_array(&[px(3.0), px(2.5)]);
            add_ops(&mut b, origin, &[Op::Move(x, y0), Op::Line(x, y1)]);
            if let Ok(path) = b.build() {
                window.paint_path(path, colors.working_copy);
            }
        }

        let color = match row.node {
            NodeStyle::WorkingCopy => colors.working_copy,
            _ => colors.lane(row.node_color),
        };
        let k = row.node_scale.max(0.);
        if k <= 0. {
            return;
        }
        let node = |r: f32, radius: f32| {
            let (r, radius) = (r * k, radius * k);
            let b = Bounds::new(
                point(origin.x + px(x - r), origin.y + px(c - r)),
                size(px(r * 2.0), px(r * 2.0)),
            );
            (b, px(radius))
        };
        if row.node == NodeStyle::Head {
            // A soft halo in the lane's colour, drawn as stacked faint discs
            // so it is strongest next to the node.
            for (r, a) in HEAD_GLOW {
                let (b, rad) = node(r, r);
                let fill = color.opacity(a);
                window.paint_quad(quad(b, rad, fill, px(0.), fill, BorderStyle::Solid));
            }
        }
        if row.root {
            let (bx, by, bw, bh) = root_bar_rect(row.node_lane, h);
            let b = Bounds::new(
                point(origin.x + px(bx), origin.y + px(by)),
                size(px(bw), px(bh)),
            );
            window.paint_quad(quad(
                b,
                px(bh / 2.0),
                color,
                px(0.),
                color,
                BorderStyle::Solid,
            ));
        }
        match row.node {
            NodeStyle::Commit => {
                let (b, rad) = node(NODE_R + 1.0, NODE_R + 1.0);
                window.paint_quad(quad(
                    b,
                    rad,
                    color,
                    px(1.5),
                    colors.background,
                    BorderStyle::Solid,
                ));
            }
            NodeStyle::Head => {
                // A target: outer ring, gap, inner dot.
                let (b, rad) = node(NODE_R + 2.0, NODE_R + 2.0);
                window.paint_quad(quad(
                    b,
                    rad,
                    colors.background,
                    px(1.75),
                    color,
                    BorderStyle::Solid,
                ));
                let (b, rad) = node(NODE_R - 1.5, NODE_R - 1.5);
                window.paint_quad(quad(b, rad, color, px(0.), color, BorderStyle::Solid));
            }
            NodeStyle::Merge => {
                let (b, rad) = node(NODE_R, NODE_R);
                window.paint_quad(quad(
                    b,
                    rad,
                    colors.background,
                    px(2.0),
                    color,
                    BorderStyle::Solid,
                ));
            }
            NodeStyle::Stash => {
                let (b, _) = node(NODE_R, 0.0);
                window.paint_quad(quad(
                    b,
                    px(1.5),
                    colors.background,
                    px(2.0),
                    color,
                    BorderStyle::Solid,
                ));
            }
            NodeStyle::WorkingCopy => {
                let (b, rad) = node(NODE_R + 0.5, NODE_R + 0.5);
                window.paint_quad(quad(
                    b,
                    rad,
                    colors.background,
                    px(1.5),
                    color,
                    BorderStyle::Dashed,
                ));
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seg(from: usize, to: usize, kind: SegmentKind) -> Segment {
        Segment {
            from_lane: from,
            to_lane: to,
            color: 0,
            kind,
        }
    }

    fn start(ops: &[Op]) -> (f32, f32) {
        match ops[0] {
            Op::Move(x, y) => (x, y),
            _ => panic!("no move"),
        }
    }

    fn end(ops: &[Op]) -> (f32, f32) {
        match *ops.last().unwrap() {
            Op::Line(x, y) | Op::Quad(_, _, x, y) | Op::Move(x, y) => (x, y),
        }
    }

    #[test]
    fn segments_meet_edges_and_node_at_lane_centres() {
        let h = ROW_H;
        let c = h / 2.0;
        let p = shape(&seg(2, 2, SegmentKind::PassThrough), h);
        assert_eq!(start(&p), (lane_x(2), 0.0));
        assert_eq!(end(&p), (lane_x(2), h));

        let into = shape(&seg(3, 1, SegmentKind::ToNode), h);
        assert_eq!(start(&into), (lane_x(3), 0.0));
        assert_eq!(end(&into), (lane_x(1), c));

        let out = shape(&seg(0, 2, SegmentKind::FromNode), h);
        assert_eq!(start(&out), (lane_x(0), c));
        assert_eq!(end(&out), (lane_x(2), h));
        // Leaves the bottom edge vertically: the last step is a vertical line.
        assert!(matches!(out[out.len() - 1], Op::Line(x, _) if x == lane_x(2)));
        assert!(matches!(out[out.len() - 2], Op::Quad(_, _, x, _) if x == lane_x(2)));

        let straight = shape(&seg(1, 1, SegmentKind::FromNode), h);
        assert_eq!(
            straight,
            vec![Op::Move(lane_x(1), c), Op::Line(lane_x(1), h)]
        );
    }

    #[test]
    fn corners_stay_inside_the_row() {
        for (from, to) in [(0, 1), (1, 0), (0, 5), (5, 0)] {
            for kind in [SegmentKind::ToNode, SegmentKind::FromNode] {
                for op in shape(&seg(from, to, kind), ROW_H) {
                    let (x, y) = match op {
                        Op::Move(x, y) | Op::Line(x, y) => (x, y),
                        Op::Quad(cx, cy, x, y) => {
                            assert!((0.0..=ROW_H).contains(&cy));
                            assert!(cx >= lane_x(from.min(to)) && cx <= lane_x(from.max(to)));
                            (x, y)
                        }
                    };
                    assert!((0.0..=ROW_H).contains(&y), "{op:?}");
                    assert!(x >= lane_x(from.min(to)) - 0.01 && x <= lane_x(from.max(to)) + 0.01);
                }
            }
        }
    }

    #[test]
    fn ref_link_runs_from_the_left_edge_to_the_node() {
        let (x, y, w, h) = ref_link_rect(3, ROW_H);
        assert_eq!((x, x + w), (0.0, lane_x(3) - NODE_R));
        // Centred on the row like the cell's flex-centred div.
        assert_eq!(y + h / 2.0, ROW_H / 2.0);
        assert_eq!(h, REF_LINK_W);
        let row = GraphRow {
            lane: 0,
            color: 0,
            segments: vec![],
            width: 1,
        };
        assert!(!RowGraph::from_row(&row, NodeStyle::Commit).ref_link);
        assert!(!RowGraph::from_row(&row, NodeStyle::Commit).root);
    }

    #[test]
    fn row_height_matches_the_theme() {
        assert_eq!(px(ROW_H), crate::theme::GRAPH_ROW_H);
    }

    #[test]
    fn widths() {
        assert_eq!(graph_width(0), graph_width(1));
        assert!(graph_width(4) > lane_x(3) + LANE_W / 2.0);
    }

    #[test]
    fn head_glow_and_root_bar_stay_inside_the_row() {
        // The glow fades outwards and never leaves the 28px row.
        for w in HEAD_GLOW.windows(2) {
            assert!(w[0].0 > w[1].0 && w[0].1 < w[1].1);
        }
        assert!(HEAD_GLOW[0].0 <= ROW_H / 2.0);
        assert!(HEAD_GLOW[HEAD_GLOW.len() - 1].0 > NODE_R + 2.0);
        // The root bar sits under the node, centred on its lane, inside the row.
        let (x, y, w, h) = root_bar_rect(2, ROW_H);
        assert_eq!(x + w / 2.0, lane_x(2));
        assert!(y > ROW_H / 2.0 + NODE_R);
        assert!(y + h <= ROW_H);
        assert!(w > NODE_R * 2.0);
    }
}
