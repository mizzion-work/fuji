//! UI tests: each opens Fuji's real window on a repository of its own,
//! presses its controls and checks what git and the window then say.
//!
//!     cargo test -p fuji --features ui-tests --test ui
//!
//! On Linux run it under `xvfb-run`. On macOS the windows stay in the
//! background. FUJI_UI_SHOTS=<folder> keeps a picture of a failed test's
//! window. Views Fuji draws itself are found by the driver when they end in
//! `.test_support()`; gpui-component's controls always are.

mod fuji;
mod phone;

use fuji::{Fuji, Sandbox, id, until};
use phone::Phone;
use serde_json::json;

/// Types a commit's summary and presses Commit.
fn commit(f: &mut Fuji, summary: &str) {
    // In a short window the pane scrolls to its commit box.
    f.scroll_to("id:changes-pane", "label:\"Commit summary\"");
    f.fill("label:\"Commit summary\"", summary);
    f.scroll_to("id:changes-pane", "id:commit");
    f.click("id:commit");
}

#[test]
fn stages_and_commits_a_file() {
    let s = Sandbox::new();
    let repo = s.repo("harbor");
    std::fs::write(repo.join("README.md"), "# Harbor\nBookings.\n").unwrap();
    std::fs::write(repo.join("notes.txt"), "later\n").unwrap();
    let mut f = s.open(&[&repo]);

    f.click("id:graph-row-0");
    // Space stages the selected file and nothing else.
    f.click(&id("u:f:README.md"));
    f.run("key space");
    f.wait(&id("s:f:README.md"));
    f.wait(&id("u:f:notes.txt"));
    commit(&mut f, "Describe the harbor");
    until("the commit", || s.git(&repo, &["log", "-1", "--format=%s"]) == "Describe the harbor");
    assert_eq!(s.git(&repo, &["status", "--porcelain"]), "?? notes.txt");
    f.wait_gone(&id("s:f:README.md"));
    f.quit();
}

#[test]
fn stage_all_and_unstage_all() {
    let s = Sandbox::new();
    let repo = s.repo("harbor");
    std::fs::write(repo.join("a.txt"), "a\n").unwrap();
    std::fs::write(repo.join("b.txt"), "b\n").unwrap();
    let mut f = s.open(&[&repo]);

    f.click("id:graph-row-0");
    f.click("id:stage-all");
    f.wait(&id("s:f:a.txt"));
    assert_eq!(s.git(&repo, &["status", "--porcelain"]), "A  a.txt\nA  b.txt");
    f.click("id:unstage-all");
    f.wait(&id("u:f:b.txt"));
    assert_eq!(s.git(&repo, &["status", "--porcelain"]), "?? a.txt\n?? b.txt");
}

#[test]
fn undo_and_redo_a_commit() {
    let s = Sandbox::new();
    let repo = s.repo("harbor");
    std::fs::write(repo.join("a.txt"), "a\n").unwrap();
    let mut f = s.open(&[&repo]);
    let head = || s.git(&repo, &["log", "-1", "--format=%s"]);

    f.click("id:graph-row-0");
    f.click("id:stage-all");
    commit(&mut f, "Add a");
    until("the commit", || head() == "Add a");
    // Each time the window has to have read what git did: the keys act on that.
    let on_top = |row: &serde_json::Value| row["label"].as_str().unwrap().starts_with("Add a,");
    f.wait_until("id:graph-row-0", on_top);
    // A narrow toolbar leaves these two to the keyboard and the menu.
    let wide = f.shows("id:tb-undo");
    f.click("id:graph-row-0");
    if wide { f.click("id:tb-undo") } else { drop(f.run("key secondary-z")) }
    until("the undo", || head() == "Add booking");
    f.wait_until("id:graph-row-0", |e| !on_top(e));
    f.click("id:graph-row-0");
    if wide { f.click("id:tb-redo") } else { drop(f.run("key secondary-shift-z")) }
    until("the redo", || head() == "Add a");
}

#[test]
fn stash_and_pop() {
    let s = Sandbox::new();
    let repo = s.repo("harbor");
    std::fs::write(repo.join("README.md"), "changed\n").unwrap();
    let mut f = s.open(&[&repo]);

    // Not `stash list`, which fails when the last entry goes as it reads.
    let stashed = || s.git(&repo, &["for-each-ref", "refs/stash"]);

    f.wait_until("id:tb-pop", |e| e["disabled"] == true);
    f.click("id:tb-stash");
    until("the stash", || !stashed().is_empty());
    until("a clean tree", || s.git(&repo, &["status", "--porcelain"]).is_empty());
    f.click("id:tb-pop");
    until("the pop", || stashed().is_empty());
    assert_eq!(s.git(&repo, &["status", "--porcelain"]), "M README.md");
}

#[test]
fn new_branch_then_switch_back_in_the_sidebar() {
    let s = Sandbox::new();
    let repo = s.repo("harbor");
    let mut f = s.open(&[&repo]);
    let branch = || s.git(&repo, &["branch", "--show-current"]);

    // Cancel makes nothing.
    f.click("id:tb-branch");
    f.fill("label:Name", "dropped");
    f.click("id:cancel");
    f.wait_gone("id:cancel");
    f.click("id:tb-branch");
    f.fill("label:Name", "feature/search");
    f.click("id:ok");
    until("the branch", || branch() == "feature/search");
    f.wait(&id("branch:feature/search"));
    f.click_with(&id("branch:main"), "count=2");
    until("the checkout", || branch() == "main");
    assert_eq!(
        s.git(&repo, &["branch", "--format=%(refname:short)"]),
        "feature/search\nmain"
    );
}

#[test]
fn push_and_fetch_and_pull() {
    let s = Sandbox::new();
    let repo = s.repo("harbor");
    let bare = s.origin(&repo);
    s.git(&repo, &["commit", "-q", "--allow-empty", "-m", "Mine"]);
    let mut f = s.open(&[&repo]);
    let mine = s.git(&repo, &["rev-parse", "HEAD"]);

    f.click("id:tb-push");
    until("the push", || s.git(&bare, &["rev-parse", "main"]) == mine);

    // Someone else pushes.
    let other = repo.with_file_name("other");
    let url = bare.to_str().unwrap();
    s.git(bare.parent().unwrap(), &["clone", "-q", url, "other"]);
    s.git(&other, &["commit", "-q", "--allow-empty", "-m", "Theirs"]);
    s.git(&other, &["push", "-q"]);
    let theirs = s.git(&other, &["rev-parse", "HEAD"]);
    f.click("id:tb-fetch");
    until("the fetch", || s.git(&repo, &["rev-parse", "origin/main"]) == theirs);
    assert_eq!(s.git(&repo, &["rev-parse", "HEAD"]), mine);
    f.click("id:tb-pull");
    until("the pull", || s.git(&repo, &["rev-parse", "HEAD"]) == theirs);
}

#[test]
fn every_view_opens() {
    let s = Sandbox::new();
    let repo = s.repo("harbor");
    let mut f = s.open(&[&repo]);

    for view in ["Files", "Pull Requests", "Worktrees", "Containers", "CI", "Graph"] {
        let button = format!("role:radiobutton label:\"{view}\" within=center-mode");
        f.click(&button);
        f.wait_until(&button, |e| e["checked"] == true);
    }
    f.wait("id:graph-row-0");
    f.quit();
}

#[test]
fn panels_hide_and_come_back() {
    let s = Sandbox::new();
    let repo = s.repo("harbor");
    let mut f = s.open(&[&repo]);

    let main = id("branch:main");
    f.wait(&main);
    f.click("id:tb-sidebar");
    f.wait_gone(&main);
    f.click("id:tb-sidebar");
    f.wait(&main);

    f.click("id:graph-row-0");
    f.wait("id:file-row-0");
    f.click("id:tb-details");
    f.wait_gone("id:file-row-0");
    s.wait_saved("the hidden panel", |v| v["details_collapsed"] == true);
    f.click("id:tb-details");
    f.wait("id:file-row-0");
}

#[test]
fn a_terminal_opens_and_runs_a_command() {
    let s = Sandbox::new();
    let repo = s.repo("harbor");
    let mut f = s.open(&[&repo]);

    f.click("id:tb-terminal");
    f.wait("id:terminal-hide");
    // The shell reads its startup files first; typing waits in the pty.
    f.run("type git tag from-terminal");
    f.run("key enter");
    until("the command", || s.git(&repo, &["tag"]) == "from-terminal");
    f.click("id:terminal-hide");
    f.wait_gone("id:terminal-hide");
}

#[test]
fn a_paired_phone_uses_terminals_only_while_the_switch_is_on() {
    let s = Sandbox::new();
    let repo = s.repo("harbor");
    let mut f = s.open(&[&repo]);
    let tags = || s.git(&repo, &["tag"]);

    f.click("id:tb-terminal");
    f.wait("id:terminal-hide");
    f.click("id:tb-settings");
    f.click("id:settings-Mobile");
    let body = "id:settings-body-Mobile";
    f.click("id:mobile-access");
    f.scroll_to(body, "id:mobile-pair");
    f.click("id:mobile-pair");
    f.scroll_to(body, "id:mobile-code");
    let code = f.wait("id:mobile-code")["label"].as_str().unwrap().to_string();
    let phone = Phone::pair(&code);

    // Phone access alone gives no terminal.
    assert!(!phone.terminals().allowed);
    let refused = phone.open_shell("one").unwrap_err();
    assert!(refused.contains("Settings"), "{refused}");
    s.wait_saved("phone access", |v| {
        v["ui"]["mobile"]["phone_access"] == true && v["ui"]["mobile"]["terminal"] != true
    });

    f.scroll_to(body, "id:mobile-terminal");
    f.click("id:mobile-terminal");
    s.wait_saved("the switch", |v| v["ui"]["mobile"]["terminal"] == true);
    until("Fuji's terminal on the phone", || phone.terminals().terminals.len() == 1);

    // Fuji's own tab, then a new shell in the repository.
    let tab = phone.terminals().terminals[0].clone();
    assert!(!tab.phone);
    let mut on_tab = phone.attach(tab.id);
    phone.type_in(&mut on_tab, "git tag typed-in-the-tab\r");
    until("the tab's command", || tags() == "typed-in-the-tab");
    let shell = phone.open_shell("two").unwrap();
    let mut in_shell = phone.attach(shell);
    phone.type_in(&mut in_shell, "git tag typed-in-a-shell\r");
    until("the shell's command", || tags() == "typed-in-a-shell\ntyped-in-the-tab");

    f.click("id:mobile-terminal");
    phone.wait_ended(&mut on_tab);
    phone.wait_ended(&mut in_shell);
    assert!(!phone.terminals().allowed);
    phone.open_shell("three").unwrap_err();
    s.wait_saved("the switch", |v| v["ui"]["mobile"]["terminal"] == false);

    // On again: the phone's shell is gone, Fuji's own tab went on.
    f.click("id:mobile-terminal");
    until("Fuji's terminal on the phone", || !phone.terminals().terminals.is_empty());
    let left: Vec<u64> = phone.terminals().terminals.iter().map(|t| t.id).collect();
    assert_eq!(left, [tab.id]);
    f.quit();
}

#[test]
fn the_palette_runs_what_is_picked() {
    let s = Sandbox::new();
    let repo = s.repo("harbor");
    let mut f = s.open(&[&repo]);

    f.wait("id:graph-row-0");
    f.run("key secondary-k");
    f.wait("label:Command");
    f.run("key escape");
    f.wait_gone("label:Command");
    // By keyboard.
    f.click("id:tb-palette");
    f.wait("label:Command");
    f.run("type new branch");
    f.run("key enter");
    f.wait("label:Name");
    f.click("id:cancel");
    f.wait_gone("label:Name");
    // By mouse.
    f.click("id:tb-palette");
    f.wait("label:Command");
    f.run("type worktrees");
    f.click("role:listitem label:\"Show Worktrees\"");
    f.wait_until("role:radiobutton label:Worktrees within=center-mode", |e| e["checked"] == true);
}

/// Without exit animations a dialog is gone at once, and Enter must not go on
/// to close the one the command opened.
#[test]
fn with_reduce_motion_the_palette_still_opens_a_dialog() {
    let s = Sandbox::new();
    let repo = s.repo("harbor");
    s.save(json!({ "open_repos": [repo], "tour_seen": true }));
    let mut f = s.start_with(true);

    f.click("id:tb-palette");
    f.wait("label:Command");
    f.run("type new branch");
    f.run("key enter");
    f.fill("label:Name", "topic");
    f.run("key enter");
    until("the branch", || s.git(&repo, &["branch", "--show-current"]) == "topic");
}

#[test]
fn settings_open_every_section_and_are_kept() {
    let s = Sandbox::new();
    let repo = s.repo("harbor");
    let mut f = s.open(&[&repo]);

    f.click("id:tb-settings");
    for section in ["Graph", "Diff", "Terminal", "Run", "Integrations", "Git", "Mobile", "General"] {
        f.click(&id(format!("settings-{section}")));
        f.wait(&id(format!("settings-body-{section}")));
    }
    f.scroll_to("id:settings-body-General", "id:confirm-dangerous");
    f.click("id:confirm-dangerous");
    f.click("id:settings-done");
    f.wait_gone("id:settings-done");
    s.wait_saved("the setting", |v| v["ui"]["general"]["confirm_dangerous"] == false);
}

#[test]
fn the_appearance_button_switches_and_is_kept() {
    let s = Sandbox::new();
    let repo = s.repo("harbor");
    let mut f = s.launch(json!({ "open_repos": [repo], "tour_seen": true, "theme": "light" }));

    f.click("id:tb-appearance");
    s.wait_saved("dark", |v| v["theme"] == "dark");
    f.click("id:tb-appearance");
    s.wait_saved("light", |v| v["theme"] == "light");
}

#[test]
fn tabs_switch_close_and_come_back_on_the_next_start() {
    let s = Sandbox::new();
    let (one, two) = (s.repo("one"), s.repo("two"));
    let mut f = s.open(&[&one, &two]);

    f.click("id:repo-tab-1");
    s.wait_saved("the second tab", |v| v["active_tab"] == 1);
    f.click("id:close-tab-1");
    f.wait_gone("id:repo-tab-1");
    s.wait_saved("one tab", |v| v["open_repos"].as_array().unwrap().len() == 1);
    // The closed one is under Recent on the New Tab page.
    f.click("id:add-tab");
    f.wait("id:welcome-tab");
    f.click("id:recent-0");
    f.wait("id:repo-tab-1");
    f.wait_gone("id:welcome-tab");
    s.wait_saved("both tabs", |v| v["open_repos"].as_array().unwrap().len() == 2);
    f.quit();

    let mut f = s.start();
    f.wait("id:repo-tab-1");
    f.wait("id:graph-row-0");
}

#[test]
fn the_first_start_shows_the_tour_once() {
    let s = Sandbox::new();
    let repo = s.repo("harbor");
    let mut f = s.launch(json!({ "open_repos": [repo] }));

    f.click("id:tour-next");
    f.click("id:tour-back");
    f.wait_gone("id:tour-back");
    let mut steps = 1;
    while f.shows("id:tour-card") {
        f.click("id:tour-next");
        steps += 1;
        assert!(steps < 40, "the tour never ends");
    }
    s.wait_saved("the tour as seen", |v| v["tour_seen"] == true);
    f.quit();
    let mut f = s.start();
    f.wait("id:graph-row-0");
    f.run("wait 1500");
    assert!(!f.shows("id:tour-card"));
}

#[test]
fn a_small_window_keeps_its_controls_reachable() {
    let s = Sandbox::new();
    let repo = s.repo("harbor");
    let mut f = s.open(&[&repo]);

    f.wait("id:graph-row-0");
    f.run("resize 640 480");
    f.click("id:tb-settings");
    f.click("id:settings-Git");
    f.wait("id:settings-body-Git");
    f.click("id:settings-done");
    f.wait_gone("id:settings-done");
    f.click("id:tb-sidebar");
    f.wait(&id("branch:main"));
}
