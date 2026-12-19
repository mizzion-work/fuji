//! A small made-up repository for the tour when no repository is open
//! (Welcome ▸ Take the Tour): branches, tags, a merge, a remote, a stash, a
//! worktree and uncommitted changes, so every card has something to show.
//!
//! Built with the git command line under `<cache>/fuji/tour-sample` (rebuilt
//! each time), with signing and hooks turned off so the user's own git
//! config can't make it prompt or fail. It is not added to Recent and its
//! tab closes when the tour ends.

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context as _, Result, bail};

/// The folder holding the sample, its remote and its worktree.
pub fn base_dir() -> Option<PathBuf> {
    dirs::cache_dir().map(|d| d.join("fuji").join("tour-sample"))
}

/// Whether `path` is (inside) the sample's folder.
pub fn is_sample(path: &Path) -> bool {
    base_dir().is_some_and(|base| path.starts_with(&base))
}

/// Hooks from the user's config would run on every commit: point git at a
/// folder that can't hold any.
const NO_HOOKS: &str = if cfg!(windows) {
    "core.hooksPath=NUL"
} else {
    "core.hooksPath=/dev/null"
};

const AUTHOR: (&str, &str) = ("Ploy Srisuk", "ploy@example.com");

fn git(dir: &Path, args: &[&str], author: (&str, &str)) -> Result<()> {
    let out = Command::new("git")
        .current_dir(dir)
        .args([
            "-c",
            "commit.gpgsign=false",
            "-c",
            "tag.gpgsign=false",
            "-c",
            NO_HOOKS,
            "-c",
            "init.defaultBranch=main",
            "-c",
            "advice.detachedHead=false",
        ])
        .args(args)
        .env("GIT_AUTHOR_NAME", author.0)
        .env("GIT_AUTHOR_EMAIL", author.1)
        .env("GIT_COMMITTER_NAME", AUTHOR.0)
        .env("GIT_COMMITTER_EMAIL", AUTHOR.1)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .with_context(|| format!("running git {}", args.join(" ")))?;
    if !out.status.success() {
        bail!(
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(())
}

/// Appends `line` to `file` and commits everything as `author`.
fn commit(dir: &Path, msg: &str, file: &str, line: &str, author: (&str, &str)) -> Result<()> {
    write_line(dir, file, line, true)?;
    git(dir, &["add", "-A"], author)?;
    git(dir, &["commit", "-q", "-m", msg], author)
}

fn write_line(dir: &Path, file: &str, text: &str, append: bool) -> Result<()> {
    let path = dir.join(file);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut body = if append {
        std::fs::read_to_string(&path).unwrap_or_default()
    } else {
        String::new()
    };
    body.push_str(text);
    body.push('\n');
    std::fs::write(&path, body)?;
    Ok(())
}

/// Builds the sample afresh under `base` and returns its working folder.
/// Blocking: run it on the background executor.
pub fn build(base: &Path) -> Result<PathBuf> {
    if base.exists() {
        // Worktree metadata points into here; start clean.
        std::fs::remove_dir_all(base).context("clearing the old tour sample")?;
    }
    std::fs::create_dir_all(base)?;
    let d = base.join("harbor");
    let remote = base.join("harbor-remote.git");
    let wt = base.join("harbor-search");
    let me = AUTHOR;
    let tanawat = ("Tanawat Kaew", "tanawat@example.com");
    let nok = ("Nok Chaiyo", "nok@example.com");
    let mali = ("Mali Thong", "mali@example.com");

    std::fs::create_dir_all(&d)?;
    git(&d, &["init", "-q", "-b", "main"], me)?;
    commit(
        &d,
        "Initial project layout",
        "README.md",
        "# Harbor\nA tiny booking service.",
        me,
    )?;
    commit(
        &d,
        "Add server entry point",
        "src/main.rs",
        "fn main() { println!(\"harbor\"); }",
        me,
    )?;
    commit(
        &d,
        "Add config loader",
        "src/config.rs",
        "pub struct Config { pub port: u16 }",
        tanawat,
    )?;
    git(&d, &["tag", "v0.1.0"], me)?;
    commit(
        &d,
        "Add booking model",
        "src/booking.rs",
        "pub struct Booking { pub id: u64 }",
        me,
    )?;
    git(&d, &["checkout", "-q", "-b", "feature/payments"], me)?;
    commit(
        &d,
        "Payments: invoice model",
        "src/invoice.rs",
        "pub struct Invoice { pub total: i64 }",
        nok,
    )?;
    commit(
        &d,
        "Payments: tax calculation",
        "src/tax.rs",
        "pub fn vat(x: i64) -> i64 { x * 7 / 100 }",
        nok,
    )?;
    git(&d, &["checkout", "-q", "main"], me)?;
    commit(
        &d,
        "Fix off-by-one in date range",
        "src/booking.rs",
        "pub fn nights(a: u32, b: u32) -> u32 { b - a }",
        me,
    )?;
    git(&d, &["checkout", "-q", "-b", "fix/timezone"], me)?;
    commit(
        &d,
        "Use Asia/Bangkok as default timezone",
        "src/config.rs",
        "pub const TZ: &str = \"Asia/Bangkok\";",
        tanawat,
    )?;
    git(&d, &["checkout", "-q", "main"], me)?;
    git(
        &d,
        &[
            "merge",
            "-q",
            "--no-ff",
            "fix/timezone",
            "-m",
            "Merge branch 'fix/timezone'",
        ],
        me,
    )?;
    commit(
        &d,
        "Docs: deployment notes",
        "docs/deploy.md",
        "Deploy with docker compose.",
        me,
    )?;
    git(&d, &["tag", "v0.2.0"], me)?;
    git(&d, &["checkout", "-q", "-b", "feature/search"], me)?;
    commit(
        &d,
        "Search: index bookings by guest name",
        "src/search.rs",
        "pub fn index() {}",
        mali,
    )?;
    commit(
        &d,
        "Search: Thai word segmentation",
        "src/search.rs",
        "pub fn segment(s: &str) -> Vec<&str> { vec![s] }",
        mali,
    )?;
    git(&d, &["checkout", "-q", "main"], me)?;
    commit(
        &d,
        "Bump dependencies",
        "Cargo.toml",
        "[package]\nname = \"harbor\"\nversion = \"0.3.0\"",
        me,
    )?;

    git(base, &["init", "-q", "--bare", "harbor-remote.git"], me)?;
    let remote_url = remote.display().to_string();
    git(&d, &["remote", "add", "origin", &remote_url], me)?;
    git(
        &d,
        &[
            "push",
            "-q",
            "origin",
            "main",
            "feature/payments",
            "v0.1.0",
            "v0.2.0",
        ],
        me,
    )?;
    git(&d, &["branch", "-q", "-u", "origin/main", "main"], me)?;
    commit(
        &d,
        "Local: rate limiting middleware",
        "src/limit.rs",
        "pub struct Limiter;",
        me,
    )?;
    let wt_path = wt.display().to_string();
    git(
        &d,
        &["worktree", "add", "-q", &wt_path, "feature/search"],
        me,
    )?;
    write_line(&d, "notes.txt", "scratch", false)?;
    git(
        &d,
        &["stash", "push", "-q", "-u", "-m", "WIP: try new layout"],
        me,
    )?;
    write_line(
        &d,
        "src/booking.rs",
        "pub fn nights(a: u32, b: u32) -> u32 { b.saturating_sub(a) }",
        false,
    )?;
    git(&d, &["add", "src/booking.rs"], me)?;
    write_line(
        &d,
        "README.md",
        "# Harbor\nA tiny booking service for guesthouses.\n\n## Run\ncargo run",
        false,
    )?;
    write_line(&d, "src/refund.rs", "pub fn refund() {}", false)?;
    Ok(d)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_a_repository_with_history_and_changes() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().join("sample");
        let repo = build(&base).unwrap();
        let log = Command::new("git")
            .current_dir(&repo)
            .args(["log", "--all", "--oneline"])
            .output()
            .unwrap();
        let log = String::from_utf8_lossy(&log.stdout);
        assert!(log.lines().count() >= 12, "{log}");
        let status = Command::new("git")
            .current_dir(&repo)
            .args(["status", "--porcelain"])
            .output()
            .unwrap();
        let status = String::from_utf8_lossy(&status.stdout);
        assert!(status.contains("M  src/booking.rs"), "{status}");
        assert!(status.contains("?? src/refund.rs"), "{status}");
        assert!(base.join("harbor-search").is_dir());
        // A second build starts clean.
        build(&base).unwrap();
        assert!(git_core::Repo::open(&repo).is_ok());
    }
}
