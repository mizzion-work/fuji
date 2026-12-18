//! End-to-end: a real repository, the real worker threads, drawn into a
//! test terminal.

use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use git_core::Repo;
use git_core::remote::NetOptions;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};

use crate::app::{App, Tab};
use crate::jobs::Msg;
use crate::ui;

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("HOME", dir)
        .output()
        .expect("git runs");
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn repo() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path();
    git(p, &["init", "-q", "-b", "main"]);
    for (k, v) in [
        ("user.name", "Ada Lovelace"),
        ("user.email", "ada@example.com"),
        ("commit.gpgsign", "false"),
        ("core.autocrlf", "false"),
    ] {
        git(p, &["config", k, v]);
    }
    std::fs::write(p.join("a.txt"), "one\ntwo\nthree\n").unwrap();
    git(p, &["add", "."]);
    git(p, &["commit", "-q", "-m", "First commit"]);
    std::fs::write(p.join("a.txt"), "one\ntwo\nthree\nfour\n").unwrap();
    git(p, &["commit", "-q", "-am", "Add four"]);
    dir
}

struct Harness {
    app: App,
    rx: Receiver<Msg>,
    term: Terminal<TestBackend>,
}

impl Harness {
    fn new(path: &Path) -> Self {
        let (tx, rx) = channel();
        let repo = Repo::open(path).unwrap();
        let app = App::new(repo, Arc::new(NetOptions::default()), tx);
        let term = Terminal::new(TestBackend::new(140, 30)).unwrap();
        Self { app, rx, term }
    }

    fn screen(&mut self) -> String {
        self.term.draw(|f| ui::draw(f, &mut self.app)).unwrap();
        let buf = self.term.backend().buffer().clone();
        let mut s = String::new();
        for y in 0..buf.area.height {
            for x in 0..buf.area.width {
                s.push_str(buf[(x, y)].symbol());
            }
            s.push('\n');
        }
        s
    }

    /// Handles worker messages until `done` holds for the drawn screen.
    fn wait_for(&mut self, what: &str, done: impl Fn(&str) -> bool) -> String {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let screen = self.screen();
            if done(&screen) && self.app.running.is_none() {
                return screen;
            }
            if Instant::now() > deadline {
                panic!("timed out waiting for {what}; screen:\n{screen}");
            }
            if let Ok(m) = self.rx.recv_timeout(Duration::from_millis(50)) {
                self.app.handle_msg(m);
            }
        }
    }

    fn key(&mut self, code: KeyCode) {
        self.app
            .handle_event(Event::Key(KeyEvent::new(code, KeyModifiers::NONE)));
    }

    fn ctrl(&mut self, c: char) {
        self.app.handle_event(Event::Key(KeyEvent::new(
            KeyCode::Char(c),
            KeyModifiers::CONTROL,
        )));
    }

    fn typ(&mut self, text: &str) {
        for c in text.chars() {
            self.key(KeyCode::Char(c));
        }
    }
}

#[test]
fn log_shows_history_with_branch_label() {
    let dir = repo();
    let mut h = Harness::new(dir.path());
    let s = h.wait_for("log", |s| {
        s.contains("Add four") && s.contains("First commit")
    });
    assert!(s.contains("[→main]"), "head branch label:\n{s}");
    // The details pane shows the selected (newest) commit's diff.
    let s = h.wait_for("details", |s| s.contains("+four"));
    assert!(s.contains("Ada Lovelace"), "author in details:\n{s}");
}

#[test]
fn stage_and_commit_from_status() {
    let dir = repo();
    std::fs::write(dir.path().join("b.txt"), "new file\n").unwrap();
    let mut h = Harness::new(dir.path());
    h.wait_for("log", |s| s.contains("Add four"));
    h.key(KeyCode::Char('2'));
    assert_eq!(h.app.tab, Tab::Status);
    let s = h.wait_for("unstaged file", |s| {
        s.contains("Unstaged (1)") && s.contains("b.txt")
    });
    assert!(
        s.contains("?  b.txt") || s.contains("? b.txt"),
        "untracked letter:\n{s}"
    );

    h.key(KeyCode::Char(' '));
    h.wait_for("staged", |s| {
        s.contains("Staged (1)") && s.contains("Unstaged (0)")
    });

    h.key(KeyCode::Char('c'));
    let s = h.screen();
    assert!(s.contains("ctrl-s"), "commit editor open:\n{s}");
    h.typ("Add b");
    h.ctrl('s');
    h.wait_for("commit in log", |s| s.contains("Add b"));
    let s = h.wait_for("clean tree", |s| {
        s.contains("Unstaged (0)") && s.contains("Staged (0)")
    });
    assert!(!s.contains("b.txt"), "{s}");
}

#[test]
fn branch_create_checkout_and_undo() {
    let dir = repo();
    let mut h = Harness::new(dir.path());
    h.wait_for("log", |s| s.contains("Add four"));
    // New branch at the selected commit.
    h.key(KeyCode::Char('b'));
    h.typ("feature");
    h.key(KeyCode::Enter);
    h.wait_for("on feature", |s| {
        s.contains("on feature") && s.contains("[→feature]")
    });
    // Undo puts HEAD back on main.
    h.key(KeyCode::Char('z'));
    h.key(KeyCode::Char('y'));
    h.wait_for("back on main", |s| s.contains("on main"));
}

#[test]
fn stage_single_hunk_lines() {
    let dir = repo();
    // Two separate changes, far enough apart to be two hunks.
    let mut text = String::new();
    for i in 0..30 {
        text.push_str(&format!("line {i}\n"));
    }
    std::fs::write(dir.path().join("long.txt"), &text).unwrap();
    git(dir.path(), &["add", "long.txt"]);
    git(dir.path(), &["commit", "-q", "-m", "Long"]);
    let changed = text
        .replace("line 2\n", "line 2 changed\n")
        .replace("line 27\n", "line 27 changed\n");
    std::fs::write(dir.path().join("long.txt"), changed).unwrap();

    let mut h = Harness::new(dir.path());
    h.wait_for("log", |s| s.contains("Long"));
    h.key(KeyCode::Char('2'));
    h.wait_for("unstaged diff", |s| s.contains("line 27 changed"));
    h.key(KeyCode::Tab);
    // The cursor starts on the first change: stage that hunk only.
    h.key(KeyCode::Char(' '));
    h.wait_for("one staged, one not", |s| {
        s.contains("Staged (1)") && s.contains("Unstaged (1)")
    });
    let staged = Command::new("git")
        .args(["diff", "--cached", "--no-ext-diff"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    let staged = String::from_utf8_lossy(&staged.stdout);
    assert!(staged.contains("+line 2 changed"), "{staged}");
    assert!(!staged.contains("line 27 changed"), "{staged}");
}

#[test]
fn push_sets_upstream_on_first_push() {
    let dir = repo();
    let origin = tempfile::tempdir().unwrap();
    git(origin.path(), &["init", "-q", "--bare"]);
    git(
        dir.path(),
        &["remote", "add", "origin", origin.path().to_str().unwrap()],
    );
    let mut h = Harness::new(dir.path());
    h.wait_for("no upstream", |s| s.contains("no upstream"));
    h.key(KeyCode::Char('P'));
    h.wait_for("tracking origin/main", |s| s.contains("= origin/main"));
}

#[test]
fn stash_and_pop() {
    let dir = repo();
    std::fs::write(dir.path().join("a.txt"), "changed\n").unwrap();
    let mut h = Harness::new(dir.path());
    h.wait_for("log", |s| s.contains("Add four"));
    h.key(KeyCode::Char('2'));
    h.wait_for("change", |s| s.contains("Unstaged (1)"));
    h.key(KeyCode::Char('s'));
    h.typ("wip");
    h.key(KeyCode::Enter);
    h.wait_for("stashed", |s| {
        s.contains("Unstaged (0)") && s.contains("Stash 1")
    });
    h.key(KeyCode::Char('4'));
    h.wait_for("stash listed", |s| {
        s.contains("stash@{0}") && s.contains("wip")
    });
    h.key(KeyCode::Char('g'));
    h.wait_for("popped", |s| s.contains("No stashes"));
    h.key(KeyCode::Char('2'));
    h.wait_for("change back", |s| s.contains("Unstaged (1)"));
}

#[test]
fn merge_conflict_take_ours_and_continue() {
    let dir = repo();
    let p = dir.path();
    git(p, &["checkout", "-q", "-b", "side"]);
    std::fs::write(p.join("a.txt"), "one\nTWO side\nthree\nfour\n").unwrap();
    git(p, &["commit", "-q", "-am", "Side change"]);
    git(p, &["checkout", "-q", "main"]);
    std::fs::write(p.join("a.txt"), "one\nTWO main\nthree\nfour\n").unwrap();
    git(p, &["commit", "-q", "-am", "Main change"]);

    let mut h = Harness::new(p);
    h.wait_for("log", |s| s.contains("Main change"));
    h.key(KeyCode::Char('3'));
    h.wait_for("branches", |s| s.contains("side"));
    while h.app.selected_ref().map(|r| r.2) != Some("side".into()) {
        h.key(KeyCode::Char('j'));
    }
    h.key(KeyCode::Char('m'));
    h.key(KeyCode::Char('m'));
    let s = h.wait_for("conflict", |s| s.contains("Conflicts (1)"));
    assert!(s.contains("MERGE"), "op state in header:\n{s}");
    assert_eq!(h.app.tab, Tab::Status);
    h.key(KeyCode::Char('o'));
    h.wait_for("resolved", |s| !s.contains("Conflicts ("));
    h.key(KeyCode::Char('O'));
    h.key(KeyCode::Char('c'));
    let s = h.wait_for("merged", |s| !s.contains("MERGE"));
    assert_eq!(
        std::fs::read_to_string(p.join("a.txt")).unwrap(),
        "one\nTWO main\nthree\nfour\n"
    );
    h.key(KeyCode::Char('1'));
    h.wait_for("merge commit", |s| {
        s.contains("Merge branch") || s.contains("Merge")
    });
    drop(s);
}

#[test]
fn board_review_plan_and_land() {
    let dir = repo();
    let p = dir.path();
    let wts = tempfile::tempdir().unwrap();
    let wt = wts.path().join("agent-a");
    git(
        p,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "agent-a",
            wt.to_str().unwrap(),
        ],
    );
    std::fs::write(wt.join("b.txt"), "from the agent\n").unwrap();
    git(&wt, &["add", "."]);
    git(&wt, &["commit", "-q", "-m", "Agent adds b"]);

    let mut h = Harness::new(p);
    h.wait_for("log", |s| s.contains("Add four"));
    h.key(KeyCode::Char('6'));
    assert_eq!(h.app.tab, Tab::Board);
    let s = h.wait_for("board row", |s| {
        s.contains("In review") && s.contains("Agent adds b")
    });
    assert!(s.contains("No cycle running"), "cycle line:\n{s}");
    h.wait_for("diff of the branch", |s| s.contains("+from the agent"));

    h.key(KeyCode::Char('a'));
    h.wait_for("approved", |s| s.contains("✓ Approved"));
    h.key(KeyCode::Char('e'));
    h.key(KeyCode::Char('e'));
    h.key(KeyCode::Char('W'));
    h.key(KeyCode::Char('y'));
    let s = h.wait_for("planned", |s| {
        s.contains("Cycle 1") && s.contains("(AL)") && s.contains(" 2p ")
    });
    assert!(s.contains("0/2 pts landed"), "cycle progress:\n{s}");
    let data = git_core::board_store::load(&h.app.repo.common_dir).unwrap();
    let item = data.item("agent-a").unwrap();
    assert_eq!(item.estimate, Some(2));
    assert_eq!(item.assignee.as_deref(), Some("Ada Lovelace"));
    assert_eq!(item.cycle, Some(1));

    // Land by rebase, then remove the worktree and branch.
    h.key(KeyCode::Char('m'));
    h.key(KeyCode::Char('r'));
    h.key(KeyCode::Char('d'));
    let s = h.wait_for("landed", |s| s.contains("⬤ Landed"));
    assert!(
        s.contains("2/2 pts landed"),
        "cycle counts the landing:\n{s}"
    );
    assert!(!wt.exists(), "worktree folder removed");
    let log = Command::new("git")
        .args(["log", "--format=%s", "main"])
        .current_dir(p)
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&log.stdout).contains("Agent adds b"));
}

#[test]
fn theme_picker_previews_and_cancels() {
    crate::themes::init_for_test(crate::themes::Choice::Terminal);
    let dir = repo();
    let mut h = Harness::new(dir.path());
    h.wait_for("log", |s| s.contains("Add four"));
    h.key(KeyCode::Char('T'));
    let s = h.screen();
    for name in [
        "Follow Fuji",
        "Terminal colours",
        "Fuji Dark",
        "Nord",
        "Solarized Light",
    ] {
        assert!(s.contains(name), "{name} in picker:\n{s}");
    }
    // The cursor starts on the current choice; moving previews the next one.
    h.key(KeyCode::Char('j'));
    h.screen();
    let fuji_dark_bg = h.term.backend().buffer()[(139, 1)].bg;
    assert_eq!(fuji_dark_bg, ratatui::style::Color::Rgb(0x11, 0x1a, 0x24));
    // Esc puts the terminal's colours back.
    h.key(KeyCode::Esc);
    assert!(h.app.modal.is_none());
    h.screen();
    assert_eq!(
        h.term.backend().buffer()[(139, 1)].bg,
        ratatui::style::Color::Reset
    );
}
