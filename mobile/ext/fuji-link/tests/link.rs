//! The phone's bridge against a real Fuji host in the same process, over
//! iroh with direct addresses only: pair, keep the pairing across a
//! restart, request, hear an event, forget.

use std::path::Path;
use std::process::Command;
use std::time::Duration;

use fuji_link::link::Links;
use fuji_link::store;
use git_core::board_store::{self, AgentReport, AgentState};
use remote::host::{Host, HostConfig};
use remote::net::Network;
use remote::proto::{Event, Response, State};

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .current_dir(dir)
        .args(args)
        .env("GIT_AUTHOR_NAME", "Tester")
        .env("GIT_AUTHOR_EMAIL", "t@example.com")
        .env("GIT_COMMITTER_NAME", "Tester")
        .env("GIT_COMMITTER_EMAIL", "t@example.com")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn pair_request_events_forget() {
    let tmp = tempfile::tempdir().unwrap();
    let main = tmp.path().join("proj");
    std::fs::create_dir_all(&main).unwrap();
    git(&main, &["init", "-q", "-b", "main"]);
    git(&main, &["config", "commit.gpgsign", "false"]);
    std::fs::write(main.join("a.txt"), "one\n").unwrap();
    git(&main, &["add", "."]);
    git(&main, &["commit", "-q", "-m", "first"]);
    let wt = tmp.path().join("agent-x");
    git(
        &main,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "agent/x",
            wt.to_str().unwrap(),
        ],
    );
    std::fs::write(wt.join("a.txt"), "ONE\n").unwrap();
    git(&wt, &["commit", "-q", "-am", "Shout"]);

    let host = Host::start(HostConfig {
        dir: tmp.path().join("mac"),
        computer: "Test Mac".into(),
        fuji_version: "9.9.9".into(),
        network: Network::Local,
    })
    .unwrap();
    host.set_repos(std::slice::from_ref(&main));
    let code = host.start_pairing().unwrap();
    let phone = tmp.path().join("phone");
    let rt = tokio::runtime::Runtime::new().unwrap();

    rt.block_on(async {
        let links = Links::new(Network::Local);
        assert_eq!(
            links.pair(&phone, &code, " Mee's iPhone ").await.unwrap(),
            "Test Mac"
        );
        assert_eq!(host.devices()[0].name, "Mee's iPhone");
        assert_eq!(
            store::load_computer(&phone).unwrap().unwrap().name,
            "Test Mac"
        );

        let json = links
            .request(&phone, r#"{"type":"overview"}"#)
            .await
            .unwrap();
        let Response::Overview(o) = serde_json::from_str(&json).unwrap() else {
            panic!("{json}")
        };
        assert_eq!(o.repos[0].items[0].state, State::InReview);
        assert!(json.contains(r#""glyph":"◉""#) && json.contains(r#""label":"In review""#));

        // Fuji's own errors come back as its message.
        let e = links
            .request(&phone, r#"{"type":"item","repo":"nope","key":"x"}"#)
            .await
            .unwrap_err();
        assert!(!e.is_empty());
    });

    // A restart: a new Links finds the pairing in the folder.
    rt.block_on(async {
        let links = Links::new(Network::Local);
        assert_eq!(
            links
                .next_event(&phone, Duration::from_millis(300))
                .await
                .unwrap(),
            "null"
        );
        // Let Fuji see the board as it is, so the next change is news.
        tokio::time::sleep(Duration::from_secs(3)).await;
        board_store::update(&main.join(".git"), |d| {
            d.item_mut("agent/x").agent = Some(AgentReport {
                state: AgentState::Blocked,
                title: "Shout".into(),
                summary: "Upper case?".into(),
                head: String::new(),
                at: board_store::now(),
                agent: "claude".into(),
            });
        })
        .unwrap();
        let mut attention = None;
        for _ in 0..10 {
            let json = links
                .next_event(&phone, Duration::from_secs(10))
                .await
                .unwrap();
            if json == "null" {
                continue;
            }
            if let Event::Attention { state, key, .. } = serde_json::from_str(&json).unwrap() {
                attention = Some((state, key));
                break;
            }
        }
        assert_eq!(attention, Some((State::NeedsInput, "agent/x".to_string())));

        assert!(links.forget(&phone).await.unwrap(), "Fuji heard the unpair");
        assert!(store::load_computer(&phone).unwrap().is_none());
        assert!(
            links
                .request(&phone, r#"{"type":"overview"}"#)
                .await
                .is_err()
        );
    });
    assert!(host.devices().is_empty());
    host.shutdown();
}
