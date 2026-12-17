//! The graph's own motion: lanes drawing down the visible rows when a
//! history first appears (or the view changes), and commits that arrive at
//! the top (a commit, a fetch, a pull) fading in with their node popping.
//!
//! Only visible rows are touched, and only for [`REVEAL`] after a change, so
//! scrolling a long history stays as cheap as before.

use std::collections::{HashMap, HashSet};
use std::hash::{Hash as _, Hasher as _};
use std::time::Instant;

use git_core::Oid;
use git_core::log::Commit;

use crate::motion::{GROW_CURVE, POP_CURVE, REVEAL, ease_fn, linear_progress, stagger};

/// How many commits from the top are compared to spot new arrivals.
const TOP: usize = 200;
/// More arrivals than this at once is a different history (a checkout of
/// an unrelated branch, say): draw it in fresh instead.
const MAX_ARRIVALS: usize = 40;
/// Share of the sweep each row's lanes take while drawing in.
const ROW_SPAN: f32 = 0.45;

#[derive(Default)]
pub(super) struct GraphMotion {
    /// What was on screen last time: which history, under which view, and
    /// the oids at its top.
    seen: Option<Seen>,
    /// Lanes drawing in since then.
    reveal: Option<Instant>,
    /// Commits that appeared at the top, and when.
    arrivals: HashMap<Oid, Instant>,
}

struct Seen {
    identity: (usize, usize, u64),
    view: u64,
    top: HashSet<Oid>,
}

/// How one row draws this frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct RowMotion {
    /// Fraction of the lane cell drawn, from the top (1 = all).
    pub draw: f32,
    /// Node size relative to normal (pops past 1 briefly).
    pub node_scale: f32,
    /// Opacity of the row's text and pills.
    pub opacity: f32,
}

impl RowMotion {
    pub const STILL: Self = Self {
        draw: 1.,
        node_scale: 1.,
        opacity: 1.,
    };
}

fn identity(commits: &[Commit]) -> (usize, usize, u64) {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    for c in commits.iter().take(16) {
        c.oid.hash(&mut h);
    }
    (commits.as_ptr() as usize, commits.len(), h.finish())
}

impl GraphMotion {
    /// Notes the history now shown. `view` is anything that, when it
    /// changes, means a different picture (view toggles, search).
    pub fn observe(&mut self, commits: &[Commit], view: u64, now: Instant) {
        let id = identity(commits);
        if let Some(seen) = &self.seen {
            if seen.identity == id && seen.view == view {
                return;
            }
        }
        let top: HashSet<Oid> = commits.iter().take(TOP).map(|c| c.oid.clone()).collect();
        match &self.seen {
            Some(prev) if prev.view == view && !prev.top.is_empty() => {
                // New commits land above the ones already shown; anything
                // below the first familiar commit is just more history
                // paged in.
                let new: Vec<&Oid> = commits
                    .iter()
                    .take(TOP)
                    .map(|c| &c.oid)
                    .take_while(|o| !prev.top.contains(*o))
                    .collect();
                let known = commits.len() > new.len();
                if !known || new.len() > MAX_ARRIVALS {
                    self.start_reveal(commits, now);
                } else {
                    for o in new {
                        self.arrivals.insert(o.clone(), now);
                    }
                }
            }
            // First history, a new view, or the first commits after an
            // empty/loading one: draw the lanes in.
            _ => self.start_reveal(commits, now),
        }
        self.seen = Some(Seen {
            identity: id,
            view,
            top,
        });
    }

    fn start_reveal(&mut self, commits: &[Commit], now: Instant) {
        self.arrivals.clear();
        self.reveal = (!commits.is_empty()).then_some(now);
    }

    /// Drops finished animations; true while anything still moves.
    pub fn tick(&mut self, now: Instant, reduce_motion: bool) -> bool {
        if reduce_motion {
            self.reveal = None;
            self.arrivals.clear();
            return false;
        }
        if self
            .reveal
            .is_some_and(|s| linear_progress(s, now, REVEAL).is_none())
        {
            self.reveal = None;
        }
        self.arrivals
            .retain(|_, s| linear_progress(*s, now, REVEAL).is_some());
        self.reveal.is_some() || !self.arrivals.is_empty()
    }

    /// How row `i` of the `n` visible ones (counting from the first
    /// visible) draws, for commit `oid` (`None`: the working-copy row).
    pub fn row(&self, oid: Option<&Oid>, i: usize, n: usize, now: Instant) -> RowMotion {
        let mut m = RowMotion::STILL;
        if let Some(t) = self.reveal.and_then(|s| linear_progress(s, now, REVEAL)) {
            let p = ease_fn(GROW_CURVE)(t);
            let draw = stagger(p, i, n, ROW_SPAN);
            m.draw = draw;
            m.node_scale = node_pop(draw);
        }
        if let Some(t) = oid
            .and_then(|o| self.arrivals.get(o))
            .and_then(|s| linear_progress(*s, now, REVEAL))
        {
            m.opacity = ease_fn(GROW_CURVE)(t);
            m.node_scale = node_pop(t);
        }
        m
    }
}

/// The node appears once its lane has drawn halfway (its centre) and pops
/// in on the spring curve.
fn node_pop(draw: f32) -> f32 {
    let k = ((draw - 0.4) / 0.6).clamp(0., 1.);
    if k <= 0. { 0. } else { ease_fn(POP_CURVE)(k) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn commits(oids: &[&str]) -> Vec<Commit> {
        let sig = git_core::Signature {
            name: "n".into(),
            email: "e".into(),
            time: 0,
        };
        oids.iter()
            .map(|o| Commit {
                oid: Oid(o.to_string()),
                parents: vec![],
                author: sig.clone(),
                committer: sig.clone(),
                subject: o.to_string(),
                refs: vec![],
            })
            .collect()
    }

    #[test]
    fn first_history_draws_in_top_down_then_settles() {
        let mut m = GraphMotion::default();
        let t0 = Instant::now();
        let h = commits(&["a", "b", "c"]);
        m.observe(&h, 0, t0);
        assert!(m.tick(t0, false));
        let mid = t0 + REVEAL / 20;
        let top = m.row(Some(&h[0].oid), 0, 3, mid);
        let bottom = m.row(Some(&h[2].oid), 2, 3, mid);
        assert!(top.draw > bottom.draw, "{top:?} {bottom:?}");
        assert_eq!(top.opacity, 1.);
        let end = t0 + REVEAL;
        assert!(!m.tick(end, false));
        assert_eq!(m.row(Some(&h[2].oid), 2, 3, end), RowMotion::STILL);
    }

    #[test]
    fn a_new_commit_on_top_fades_in_alone() {
        let mut m = GraphMotion::default();
        let t0 = Instant::now();
        let h = commits(&["a", "b"]);
        m.observe(&h, 0, t0);
        let t1 = t0 + REVEAL * 2;
        m.tick(t1, false);
        let h2 = commits(&["n", "a", "b"]);
        m.observe(&h2, 0, t1);
        let mid = t1 + REVEAL / 4;
        assert!(m.tick(mid, false));
        let new = m.row(Some(&h2[0].oid), 0, 3, mid);
        assert!(new.opacity > 0. && new.opacity < 1.);
        assert_eq!(new.draw, 1.);
        assert_eq!(m.row(Some(&h2[1].oid), 1, 3, mid), RowMotion::STILL);
    }

    #[test]
    fn same_history_or_more_pages_change_nothing() {
        let mut m = GraphMotion::default();
        let t0 = Instant::now();
        let h = commits(&["a", "b"]);
        m.observe(&h, 0, t0);
        let t1 = t0 + REVEAL * 2;
        m.tick(t1, false);
        m.observe(&h, 0, t1);
        assert!(!m.tick(t1, false));
        // Loading more history appends below: no arrivals.
        let more = commits(&["a", "b", "c", "d"]);
        m.observe(&more, 0, t1);
        assert!(!m.tick(t1, false));
    }

    #[test]
    fn a_new_view_draws_in_again_and_reduce_motion_stops_all() {
        let mut m = GraphMotion::default();
        let t0 = Instant::now();
        let h = commits(&["a", "b"]);
        m.observe(&h, 0, t0);
        let t1 = t0 + REVEAL * 2;
        m.tick(t1, false);
        m.observe(&h, 1, t1);
        assert!(m.tick(t1, false));
        assert!(!m.tick(t1, true));
        assert_eq!(m.row(Some(&h[1].oid), 1, 2, t1), RowMotion::STILL);
    }

    #[test]
    fn nodes_pop_after_their_lane_reaches_them() {
        assert_eq!(node_pop(0.2), 0.);
        assert!((node_pop(1.) - 1.).abs() < 1e-3);
        assert!((0..=100).map(|i| node_pop(0.4 + 0.6 * i as f32 / 100.)).any(|v| v > 1.02));
    }
}
