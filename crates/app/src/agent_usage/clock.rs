//! How long an agent has run and worked, and whether it looks stuck.
//!
//! An agent is *working* while it is on a turn: from Claude Code's hooks
//! (prompt sent → turn ended or a question), from the agent chat (a turn
//! runs and no permission waits), else from its terminal (a TUI agent
//! redraws its spinner while it works, and is quiet at its prompt).
//!
//! It *looks stuck* when it has worked for [`stuck_for`]'s threshold
//! without progress: its session log, its hooks or (in the chat) its
//! updates said nothing new. Without one of those to watch, fuji can't tell
//! and says so rather than guess: a spinner keeps drawing even when the
//! agent behind it waits forever.

use std::time::{Duration, Instant, SystemTime};

/// What the agent is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Phase {
    /// On a turn.
    Working,
    /// Asks a question or for a permission.
    NeedsYou,
    /// At its prompt.
    Idle,
}

impl Phase {
    /// A glyph and a word: never colour alone.
    pub fn glyph(self) -> &'static str {
        match self {
            Self::Working => "◐",
            Self::NeedsYou => "?",
            Self::Idle => "○",
        }
    }

    pub fn word(self) -> &'static str {
        match self {
            Self::Working => "working",
            Self::NeedsYou => "needs you",
            Self::Idle => "idle",
        }
    }
}

/// Running and working time of one agent.
#[derive(Debug, Clone)]
pub struct AgentClock {
    pub started: Instant,
    /// The same moment on the wall clock (to match log files).
    pub started_at: SystemTime,
    phase: Phase,
    phase_since: Instant,
    /// Working time of the turns that ended.
    worked: Duration,
    /// When something last showed progress (hooks, chat updates).
    progress: Option<Instant>,
}

impl AgentClock {
    pub fn new(now: Instant) -> Self {
        Self {
            started: now,
            started_at: SystemTime::now(),
            phase: Phase::Idle,
            phase_since: now,
            worked: Duration::ZERO,
            progress: None,
        }
    }

    /// The agent is now in `phase`.
    pub fn set_phase(&mut self, phase: Phase, now: Instant) {
        if phase == self.phase {
            return;
        }
        if self.phase == Phase::Working {
            self.worked += now.saturating_duration_since(self.phase_since);
        }
        self.phase = phase;
        self.phase_since = now;
    }

    /// Something showed the agent is moving.
    pub fn progressed(&mut self, now: Instant) {
        self.progress = Some(now);
    }

    pub fn phase(&self) -> Phase {
        self.phase
    }

    pub fn phase_since(&self) -> Instant {
        self.phase_since
    }

    pub fn progress(&self) -> Option<Instant> {
        self.progress
    }

    pub fn running(&self, now: Instant) -> Duration {
        now.saturating_duration_since(self.started)
    }

    pub fn working(&self, now: Instant) -> Duration {
        self.worked
            + if self.phase == Phase::Working {
                now.saturating_duration_since(self.phase_since)
            } else {
                Duration::ZERO
            }
    }
}

/// `Some(quiet time)` when the agent has worked without progress for at
/// least `threshold`. `progress` is the newest sign of progress from a
/// source that keeps moving while the agent does (`None`: no such source,
/// so it can't be told).
pub fn stuck_for(
    phase: Phase,
    phase_since: Instant,
    progress: Option<Instant>,
    now: Instant,
    threshold: Duration,
) -> Option<Duration> {
    if phase != Phase::Working || threshold.is_zero() {
        return None;
    }
    let progress = progress?;
    let since = progress.max(phase_since);
    let quiet = now.saturating_duration_since(since);
    (quiet >= threshold).then_some(quiet)
}

/// A file time as an `Instant` (clamped to `now`).
pub fn instant_of(t: SystemTime, now: Instant) -> Instant {
    let ago = SystemTime::now()
        .duration_since(t)
        .unwrap_or(Duration::ZERO);
    now.checked_sub(ago).unwrap_or(now)
}

/// `40 s`, `12 m`, `1 h 05 m`.
pub fn fmt_duration(d: Duration) -> String {
    let s = d.as_secs();
    if s < 60 {
        format!("{s} s")
    } else if s < 3600 {
        format!("{} m", s / 60)
    } else {
        format!("{} h {:02} m", s / 3600, (s % 3600) / 60)
    }
}

/// `870`, `53k`, `1.2M`.
pub fn fmt_tokens(n: u64) -> String {
    if n < 1_000 {
        n.to_string()
    } else if n < 100_000 {
        let k = n as f64 / 1_000.;
        if k < 10. {
            format!("{k:.1}k")
        } else {
            format!("{}k", n / 1_000)
        }
    } else if n < 1_000_000 {
        format!("{}k", n / 1_000)
    } else {
        format!("{:.1}M", n as f64 / 1_000_000.)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_working_time_over_turns() {
        let t0 = Instant::now();
        let s = |n| t0 + Duration::from_secs(n);
        let mut c = AgentClock::new(t0);
        assert_eq!(c.working(s(5)), Duration::ZERO);
        c.set_phase(Phase::Working, s(10));
        assert_eq!(c.working(s(25)), Duration::from_secs(15));
        c.set_phase(Phase::NeedsYou, s(30));
        c.set_phase(Phase::Working, s(100));
        c.set_phase(Phase::Working, s(110)); // no change
        c.set_phase(Phase::Idle, s(130));
        assert_eq!(c.working(s(1000)), Duration::from_secs(50));
        assert_eq!(c.running(s(1000)), Duration::from_secs(1000));
        assert_eq!(c.phase(), Phase::Idle);
    }

    #[test]
    fn stuck_needs_quiet_work_and_a_source() {
        let t0 = Instant::now();
        let s = |n| t0 + Duration::from_secs(n);
        let ten = Duration::from_secs(600);
        // Working since 0, the log last moved at 100: stuck from 700.
        assert_eq!(
            stuck_for(Phase::Working, s(0), Some(s(100)), s(699), ten),
            None
        );
        assert_eq!(
            stuck_for(Phase::Working, s(0), Some(s(100)), s(760), ten),
            Some(Duration::from_secs(660))
        );
        // A new turn counts from its start, not from old progress.
        assert_eq!(
            stuck_for(Phase::Working, s(500), Some(s(100)), s(760), ten),
            None
        );
        // Waiting for you or idle is never "stuck".
        assert_eq!(
            stuck_for(Phase::NeedsYou, s(0), Some(s(0)), s(9999), ten),
            None
        );
        assert_eq!(stuck_for(Phase::Idle, s(0), Some(s(0)), s(9999), ten), None);
        // Nothing to watch: can't tell.
        assert_eq!(stuck_for(Phase::Working, s(0), None, s(9999), ten), None);
        // Off.
        assert_eq!(
            stuck_for(Phase::Working, s(0), Some(s(0)), s(9999), Duration::ZERO),
            None
        );
    }

    #[test]
    fn formats() {
        assert_eq!(fmt_duration(Duration::from_secs(42)), "42 s");
        assert_eq!(fmt_duration(Duration::from_secs(12 * 60 + 5)), "12 m");
        assert_eq!(fmt_duration(Duration::from_secs(3600 + 5 * 60)), "1 h 05 m");
        assert_eq!(fmt_tokens(870), "870");
        assert_eq!(fmt_tokens(1_234), "1.2k");
        assert_eq!(fmt_tokens(53_400), "53k");
        assert_eq!(fmt_tokens(812_000), "812k");
        assert_eq!(fmt_tokens(1_250_000), "1.2M");
    }
}
