//! Pure parts of the CI view: reading a job log, cutting it down to the
//! part that failed, and the message an agent gets.

use std::collections::{BTreeSet, HashMap};

use chrono::{DateTime, Duration, Utc};
use forge::{ChecksState, CiJob, CiRun, CiStep};
use git_core::worktree::Worktree;

/// Lines the excerpt keeps at most (skip markers not counted).
pub const EXCERPT_LINES: usize = 160;
/// Longest line kept; longer ones are cut with an ellipsis.
const LINE_MAX: usize = 400;
/// Lines kept before and after an error line outside the tail.
const BEFORE: usize = 12;
const AFTER: usize = 4;
/// Lines kept at the end when error lines were found.
const TAIL_WITH_ERRORS: usize = 30;

/// One line of a job log: its timestamp (GitHub prefixes every line with
/// one) and the text without it or any colour codes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogLine {
    pub at: Option<DateTime<Utc>>,
    pub text: String,
}

/// Splits a raw job log into lines, taking off the timestamps, a leading
/// byte-order mark and ANSI escape sequences.
pub fn parse_log(raw: &str) -> Vec<LogLine> {
    let raw = raw.trim_start_matches('\u{feff}');
    raw.lines()
        .map(|l| {
            let l = l.trim_end_matches('\r');
            let (at, rest) = split_timestamp(l);
            LogLine {
                at,
                text: strip_ansi(rest),
            }
        })
        .collect()
}

/// `2026-12-01T10:00:03.1234567Z text` → (time, `text`).
fn split_timestamp(line: &str) -> (Option<DateTime<Utc>>, &str) {
    let Some((head, rest)) = line.split_once(' ') else {
        return match parse_ts(line) {
            Some(t) => (Some(t), ""),
            None => (None, line),
        };
    };
    match parse_ts(head) {
        Some(t) => (Some(t), rest),
        None => (None, line),
    }
}

fn parse_ts(s: &str) -> Option<DateTime<Utc>> {
    if s.len() < 20 || !s.ends_with('Z') || s.as_bytes().get(10) != Some(&b'T') {
        return None;
    }
    DateTime::parse_from_rfc3339(s)
        .ok()
        .map(|t| t.with_timezone(&Utc))
}

/// Removes ANSI escape sequences (colours, cursor moves).
pub fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\u{1b}' {
            out.push(c);
            continue;
        }
        match chars.peek() {
            Some('[') => {
                chars.next();
                // Parameters, then one final byte in @..~.
                for c in chars.by_ref() {
                    if ('@'..='~').contains(&c) {
                        break;
                    }
                }
            }
            Some(']') => {
                // OSC: up to BEL or ESC \.
                chars.next();
                while let Some(c) = chars.next() {
                    if c == '\u{7}' {
                        break;
                    }
                    if c == '\u{1b}' {
                        chars.next();
                        break;
                    }
                }
            }
            Some(_) => {
                chars.next();
            }
            None => {}
        }
    }
    out
}

/// The text shown for a log line: GitHub's workflow commands
/// (`##[group]`, `##[error]`, ...) as words, or `None` for lines that only
/// close a group.
pub fn display_text(text: &str) -> Option<String> {
    let t = if let Some(r) = text.strip_prefix("##[group]") {
        format!("▸ {r}")
    } else if text.starts_with("##[endgroup]") {
        return None;
    } else if let Some(r) = text.strip_prefix("##[error]") {
        format!("Error: {r}")
    } else if let Some(r) = text.strip_prefix("##[warning]") {
        format!("Warning: {r}")
    } else if let Some(r) = text.strip_prefix("##[notice]") {
        format!("Notice: {r}")
    } else if let Some(r) = text.strip_prefix("##[command]") {
        format!("$ {r}")
    } else if let Some(r) = text.strip_prefix("##[debug]") {
        format!("Debug: {r}")
    } else {
        text.to_string()
    };
    Some(cut(&t))
}

fn cut(s: &str) -> String {
    if s.chars().count() <= LINE_MAX {
        return s.to_string();
    }
    let mut out: String = s.chars().take(LINE_MAX).collect();
    out.push('…');
    out
}

/// Whether a line reports an error (GitHub's `##[error]`, or what common
/// tools print).
pub fn is_error_line(text: &str) -> bool {
    let t = text.trim_start();
    let lower = t.to_ascii_lowercase();
    t.starts_with("##[error]")
        || lower.starts_with("error:")
        || lower.starts_with("error[")
        || lower.starts_with("error ")
        || lower.starts_with("fatal:")
        || t.contains("panicked at")
        || t.starts_with("FAIL ")
        || t.starts_with("FAILED")
        || t.ends_with(" FAILED")
        || t.starts_with("--- FAIL")
        || t.contains("Traceback (most recent call last)")
        || (t.starts_with("test ") && t.ends_with("... FAILED"))
}

/// The log lines of `step`: those stamped between its start and end (a
/// second of slack after, as steps are timed to the second). Lines without
/// a stamp go with the line before them. Empty when the step has no times
/// or nothing falls in them.
pub fn step_lines<'a>(lines: &'a [LogLine], step: &CiStep) -> Vec<&'a LogLine> {
    let Some(start) = step.started_at else {
        return Vec::new();
    };
    let end = step
        .completed_at
        .map(|e| e + Duration::seconds(1))
        .unwrap_or(DateTime::<Utc>::MAX_UTC);
    let mut out = Vec::new();
    let mut inside = false;
    for l in lines {
        if let Some(t) = l.at {
            inside = t >= start && t < end;
        }
        if inside {
            out.push(l);
        }
    }
    out
}

/// What of a failed job's log goes on screen and to the agent.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Excerpt {
    /// The failed step, when one is known and its lines were found.
    pub step: Option<String>,
    /// Lines, with `… N lines skipped …` where lines were left out.
    pub lines: Vec<String>,
    /// Lines left out.
    pub skipped: usize,
    /// Lines in the step (or the whole log, without a step).
    pub total: usize,
}

impl Excerpt {
    pub fn text(&self) -> String {
        self.lines.join("\n")
    }
}

/// The part of `raw` (the job's whole log) that shows why `job` failed:
/// the failed step's lines, cut to about `max` lines. It keeps the step's
/// first lines (the command), the lines around the first errors, and the
/// end, where the failure usually is.
pub fn failure_excerpt(raw: &str, job: &CiJob, max: usize) -> Excerpt {
    let parsed = parse_log(raw);
    let step = job.failed_step();
    let picked: Vec<&LogLine> = step
        .map(|s| step_lines(&parsed, s))
        .filter(|l| !l.is_empty())
        .unwrap_or_else(|| parsed.iter().collect());
    let step_name = step
        .filter(|s| !step_lines(&parsed, s).is_empty())
        .map(|s| s.name.clone());
    let texts: Vec<String> = picked
        .iter()
        .filter_map(|l| display_text(&l.text))
        .collect();
    let (lines, skipped) = trim(&texts, &picked_errors(&picked), max);
    Excerpt {
        step: step_name,
        lines,
        skipped,
        total: texts.len(),
    }
}

/// Indexes (into the displayed lines) of error lines.
fn picked_errors(picked: &[&LogLine]) -> Vec<usize> {
    let mut out = Vec::new();
    let mut i = 0;
    for l in picked {
        if l.text.starts_with("##[endgroup]") {
            continue;
        }
        if is_error_line(&l.text) {
            out.push(i);
        }
        i += 1;
    }
    out
}

/// Cuts `lines` to about `max`: the first few, a window around each error
/// (first errors first) and the tail. Returns the lines with skip markers
/// and how many were skipped.
pub fn trim(lines: &[String], errors: &[usize], max: usize) -> (Vec<String>, usize) {
    let n = lines.len();
    if n <= max {
        return (lines.to_vec(), 0);
    }
    let mut keep: BTreeSet<usize> = BTreeSet::new();
    let head = 4.min(n);
    keep.extend(0..head);
    // With errors found, their windows carry the cause and a short tail
    // the end; without, the end is all there is to go by.
    let tail = if errors.is_empty() {
        max * 3 / 5
    } else {
        TAIL_WITH_ERRORS
    }
    .clamp(1, n);
    keep.extend(n - tail..n);
    for &e in errors {
        if e >= n || keep.contains(&e) {
            continue;
        }
        let from = e.saturating_sub(BEFORE);
        let to = (e + AFTER + 1).min(n);
        let new = (from..to).filter(|i| !keep.contains(i)).count();
        if keep.len() + new > max {
            break;
        }
        keep.extend(from..to);
    }
    let mut out = Vec::with_capacity(keep.len() + 4);
    let mut skipped = 0;
    let mut next = 0;
    for i in keep {
        if i > next {
            let gap = i - next;
            skipped += gap;
            out.push(skip_marker(gap));
        }
        out.push(lines[i].clone());
        next = i + 1;
    }
    (out, skipped)
}

/// The line to scroll to first: the first error, else the end.
pub fn first_error(lines: &[String]) -> usize {
    lines
        .iter()
        .position(|l| l.starts_with("Error: ") || is_error_line(l))
        .unwrap_or(lines.len().saturating_sub(1))
}

pub fn skip_marker(n: usize) -> String {
    if n == 1 {
        "… 1 line skipped …".to_string()
    } else {
        format!("… {n} lines skipped …")
    }
}

/// The message the agent gets: where CI failed, the log excerpt, and what
/// to do. `moved` says the branch has commits newer than the one CI ran on.
pub fn ci_prompt(run: &CiRun, job: &CiJob, excerpt: &Excerpt, moved: bool) -> String {
    let mut out = format!(
        "CI failed on branch {}: workflow \"{}\" run #{}",
        if run.branch.is_empty() {
            "(none)"
        } else {
            run.branch.as_str()
        },
        run.workflow,
        run.number,
    );
    if run.attempt > 1 {
        out.push_str(&format!(" (attempt {})", run.attempt));
    }
    out.push_str(&format!(", job \"{}\"", job.name));
    if let Some(step) = &excerpt.step {
        out.push_str(&format!(", step \"{step}\""));
    }
    out.push_str(".\n");
    let short = &run.head_sha[..run.head_sha.len().min(10)];
    if !short.is_empty() {
        out.push_str(&format!("It ran on commit {short}"));
        if !run.title.trim().is_empty() {
            out.push_str(&format!(" \"{}\"", run.title.trim()));
        }
        out.push_str(".\n");
    }
    if moved {
        out.push_str(
            "The branch has newer commits than that one, so check whether they already fix it.\n",
        );
    }
    if let Some(url) = job.web_url.as_deref().filter(|u| !u.is_empty()) {
        out.push_str(&format!("{url}\n"));
    } else if !run.web_url.is_empty() {
        out.push_str(&format!("{}\n", run.web_url));
    }
    let shown = excerpt.total - excerpt.skipped;
    out.push_str(&if excerpt.skipped > 0 {
        format!(
            "\nThe failing part of the log ({shown} of {} lines):\n",
            excerpt.total
        )
    } else {
        "\nThe failing part of the log:\n".to_string()
    });
    out.push_str("```text\n");
    out.push_str(&excerpt.text());
    out.push_str("\n```\n");
    out.push_str(
        "\nFind the cause, fix it in this worktree, run the same check locally, and commit the \
         fix on this branch.",
    );
    out
}

/// The worktree checked out on `branch`, if any (the main one first).
pub fn worktree_for_branch<'a>(worktrees: &'a [Worktree], branch: &str) -> Option<&'a Worktree> {
    worktrees
        .iter()
        .filter(|w| !w.is_bare && w.branch.as_deref() == Some(branch))
        .min_by_key(|w| !w.is_main)
}

/// The state of each branch's newest commit that CI ran on: the newest run
/// of each workflow for that commit, combined. `runs` is newest first.
pub fn branch_states(runs: &[CiRun]) -> HashMap<String, ChecksState> {
    let mut head: HashMap<&str, &str> = HashMap::new();
    for r in runs {
        if !r.branch.is_empty() {
            head.entry(&r.branch).or_insert(&r.head_sha);
        }
    }
    let mut seen: HashMap<(&str, &str), ChecksState> = HashMap::new();
    for r in runs {
        if head.get(r.branch.as_str()) == Some(&r.head_sha.as_str()) {
            seen.entry((&r.branch, &r.workflow)).or_insert(r.state);
        }
    }
    let mut by_branch: HashMap<&str, Vec<ChecksState>> = HashMap::new();
    for ((b, _), s) in seen {
        by_branch.entry(b).or_default().push(s);
    }
    by_branch
        .into_iter()
        .filter_map(|(b, s)| forge::summarize_checks(&s).map(|s| (b.to_string(), s)))
        .collect()
}

/// The job to open first: the first failed one, else the first running,
/// else the first.
pub fn first_job(jobs: &[CiJob]) -> Option<usize> {
    jobs.iter()
        .position(|j| j.state == ChecksState::Failure)
        .or_else(|| jobs.iter().position(|j| j.state == ChecksState::Pending))
        .or_else(|| (!jobs.is_empty()).then_some(0))
}

/// "3m 12s", "45s", "1h 4m".
pub fn duration_text(from: DateTime<Utc>, to: DateTime<Utc>) -> String {
    let s = (to - from).num_seconds().max(0);
    if s < 60 {
        format!("{s}s")
    } else if s < 3600 {
        format!("{}m {}s", s / 60, s % 60)
    } else {
        format!("{}h {}m", s / 3600, (s % 3600) / 60)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn ts(s: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&Utc)
    }

    fn step(n: u32, name: &str, state: ChecksState, from: &str, to: &str) -> CiStep {
        CiStep {
            number: n,
            name: name.into(),
            state,
            started_at: Some(ts(from)),
            completed_at: Some(ts(to)),
        }
    }

    fn job(steps: Vec<CiStep>) -> CiJob {
        CiJob {
            id: 7,
            name: "test (ubuntu)".into(),
            state: ChecksState::Failure,
            started_at: None,
            completed_at: None,
            web_url: Some("https://github.com/o/r/actions/runs/1/job/7".into()),
            steps,
        }
    }

    fn run(branch: &str, sha: &str, workflow: &str, state: ChecksState) -> CiRun {
        CiRun {
            id: 1,
            workflow: workflow.into(),
            title: "Fix login".into(),
            branch: branch.into(),
            head_sha: sha.into(),
            event: "push".into(),
            state,
            attempt: 1,
            number: 12,
            created_at: Utc::now(),
            updated_at: Utc::now(),
            web_url: "https://github.com/o/r/actions/runs/1".into(),
        }
    }

    const LOG: &str = "\u{feff}2026-12-01T10:00:00.1000000Z ##[group]Runner Image\n\
2026-12-01T10:00:00.2000000Z Image: ubuntu-24.04\n\
2026-12-01T10:00:00.3000000Z ##[endgroup]\n\
2026-12-01T10:00:02.5000000Z ##[group]Run cargo test\n\
2026-12-01T10:00:02.5100000Z \u{1b}[36;1mcargo test\u{1b}[0m\n\
2026-12-01T10:00:02.5200000Z ##[endgroup]\n\
2026-12-01T10:03:59.0000000Z test parse::works ... FAILED\n\
2026-12-01T10:03:59.1000000Z thread 'parse::works' panicked at src/parse.rs:9:5:\n\
continued without a stamp\n\
2026-12-01T10:04:00.4000000Z ##[error]Process completed with exit code 101.\n\
2026-12-01T10:04:01.5000000Z Post job cleanup.\n";

    #[test]
    fn parse_strips_stamps_bom_and_colours() {
        let lines = parse_log(LOG);
        assert_eq!(lines[0].text, "##[group]Runner Image");
        assert_eq!(lines[0].at, Some(ts("2026-12-01T10:00:00.1Z")));
        assert_eq!(lines[4].text, "cargo test");
        assert_eq!(lines[8].at, None);
        assert_eq!(lines[8].text, "continued without a stamp");
        assert_eq!(strip_ansi("\u{1b}]0;title\u{7}ok"), "ok");
    }

    #[test]
    fn excerpt_takes_the_failed_steps_lines() {
        let j = job(vec![
            step(
                1,
                "Set up job",
                ChecksState::Success,
                "2026-12-01T10:00:00Z",
                "2026-12-01T10:00:01Z",
            ),
            step(
                2,
                "Run cargo test",
                ChecksState::Failure,
                "2026-12-01T10:00:02Z",
                "2026-12-01T10:04:00Z",
            ),
            step(
                3,
                "Post",
                ChecksState::Success,
                "2026-12-01T10:04:01Z",
                "2026-12-01T10:04:02Z",
            ),
        ]);
        let e = failure_excerpt(LOG, &j, 100);
        assert_eq!(e.step.as_deref(), Some("Run cargo test"));
        assert_eq!(
            e.lines,
            vec![
                "▸ Run cargo test",
                "cargo test",
                "test parse::works ... FAILED",
                "thread 'parse::works' panicked at src/parse.rs:9:5:",
                "continued without a stamp",
                "Error: Process completed with exit code 101.",
            ]
        );
        assert_eq!(e.skipped, 0);
    }

    #[test]
    fn excerpt_without_step_times_uses_the_whole_log() {
        let mut s = step(
            2,
            "Run cargo test",
            ChecksState::Failure,
            "2026-12-01T10:00:02Z",
            "2026-12-01T10:04:00Z",
        );
        s.started_at = None;
        let e = failure_excerpt(LOG, &job(vec![s]), 100);
        assert_eq!(e.step, None);
        assert_eq!(e.lines[0], "▸ Runner Image");
        assert_eq!(e.lines.last().unwrap(), "Post job cleanup.");
    }

    #[test]
    fn trim_keeps_head_errors_and_tail() {
        let lines: Vec<String> = (0..1000).map(|i| format!("l{i}")).collect();
        let (out, skipped) = trim(&lines, &[100, 500, 900], 60);
        assert_eq!(&out[..4], &["l0", "l1", "l2", "l3"]);
        assert!(out.contains(&"l100".to_string()));
        assert!(out.contains(&"l88".to_string()));
        assert!(out.contains(&"l104".to_string()));
        assert!(!out.contains(&"l105".to_string()));
        // The third window no longer fits.
        assert!(!out.contains(&"l900".to_string()));
        assert!(out.contains(&"l970".to_string()));
        assert!(!out.contains(&"l969".to_string()));
        assert_eq!(out.last().unwrap(), "l999");
        let kept = out.iter().filter(|l| !l.starts_with('…')).count();
        assert!(kept <= 60, "{kept}");
        assert_eq!(kept + skipped, 1000);
        assert!(out.contains(&"… 84 lines skipped …".to_string()));
        // Without errors the tail is longer.
        let (out, _) = trim(&lines, &[], 60);
        assert!(out.contains(&"l964".to_string()));
        // Short logs stay whole.
        let (short, n) = trim(&lines[..10], &[], 60);
        assert_eq!(short.len(), 10);
        assert_eq!(n, 0);
    }

    #[test]
    fn error_lines() {
        assert!(is_error_line("##[error]boom"));
        assert!(is_error_line("error[E0425]: cannot find value"));
        assert!(is_error_line("  Error: Cannot find module"));
        assert!(is_error_line("test a::b ... FAILED"));
        assert!(is_error_line("--- FAIL: TestX (0.00s)"));
        assert!(!is_error_line("running 12 tests"));
        assert!(!is_error_line("errors are handled here"));
    }

    #[test]
    fn prompt_names_where_and_what() {
        let j = job(vec![step(
            2,
            "Run cargo test",
            ChecksState::Failure,
            "2026-12-01T10:00:02Z",
            "2026-12-01T10:04:00Z",
        )]);
        let e = failure_excerpt(LOG, &j, 100);
        let mut r = run("feat/x", "0123456789abcdef", "CI", ChecksState::Failure);
        r.attempt = 2;
        let p = ci_prompt(&r, &j, &e, true);
        assert!(p.starts_with(
            "CI failed on branch feat/x: workflow \"CI\" run #12 (attempt 2), job \"test (ubuntu)\", step \"Run cargo test\".\n"
        ));
        assert!(p.contains("It ran on commit 0123456789 \"Fix login\".\n"));
        assert!(p.contains("newer commits"));
        assert!(p.contains("https://github.com/o/r/actions/runs/1/job/7\n"));
        assert!(p.contains("```text\n▸ Run cargo test\n"));
        assert!(p.ends_with("commit the fix on this branch."));
        assert!(!ci_prompt(&r, &j, &e, false).contains("newer commits"));
    }

    #[test]
    fn branch_states_combine_workflows_of_the_newest_commit() {
        let runs = vec![
            run("a", "s2", "CI", ChecksState::Pending),
            run("a", "s2", "Lint", ChecksState::Success),
            run("a", "s1", "CI", ChecksState::Failure),
            run("b", "t1", "CI", ChecksState::Failure),
            run("b", "t1", "CI", ChecksState::Success),
            run("", "x", "Release", ChecksState::Failure),
        ];
        let s = branch_states(&runs);
        assert_eq!(s.get("a"), Some(&ChecksState::Pending));
        assert_eq!(s.get("b"), Some(&ChecksState::Failure));
        assert_eq!(s.len(), 2);
    }

    #[test]
    fn worktree_lookup_and_first_job() {
        let wt = |p: &str, b: &str, main: bool| Worktree {
            path: PathBuf::from(p),
            head: None,
            branch: Some(b.into()),
            is_main: main,
            is_bare: false,
            is_detached: false,
            locked: None,
            prunable: None,
            changed_files: None,
            ahead_behind: None,
        };
        let wts = vec![wt("/r", "main", true), wt("/r-x", "x", false)];
        assert_eq!(
            worktree_for_branch(&wts, "x").unwrap().path,
            PathBuf::from("/r-x")
        );
        assert!(worktree_for_branch(&wts, "y").is_none());

        let mut ok = job(vec![]);
        ok.state = ChecksState::Success;
        let bad = job(vec![]);
        assert_eq!(first_job(&[ok.clone(), bad]), Some(1));
        assert_eq!(first_job(&[ok]), Some(0));
        assert_eq!(first_job(&[]), None);
        assert_eq!(
            duration_text(ts("2026-12-01T10:00:00Z"), ts("2026-12-01T10:03:12Z")),
            "3m 12s"
        );
    }
}
