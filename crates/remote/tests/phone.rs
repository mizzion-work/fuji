//! A phone pairs with Fuji and works a board, all in one process over
//! iroh with direct addresses only (no relay, no internet).

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use git_core::board_store::{self, AgentReport, AgentState};
use remote::Error;
use remote::client::{self, Client};
use remote::host::{AgentEvent, Host, HostConfig, Pairing};
use remote::net::{self, Network};
use remote::proto::{FEATURE_AGENT_EVENTS, Event, Request, Response, Side, State, Verdict};

fn git(dir: &Path, args: &[&str]) -> String {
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
    String::from_utf8(out.stdout).unwrap()
}

/// A repository on `main` with one worktree `agent/x` one commit ahead.
fn repo(root: &Path) -> (PathBuf, PathBuf) {
    let main = root.join("proj");
    std::fs::create_dir_all(&main).unwrap();
    git(&main, &["init", "-q", "-b", "main"]);
    git(&main, &["config", "commit.gpgsign", "false"]);
    std::fs::write(main.join("a.txt"), "one\ntwo\n").unwrap();
    git(&main, &["add", "."]);
    git(&main, &["commit", "-q", "-m", "first"]);
    let wt = root.join("agent-x");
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
    std::fs::write(wt.join("a.txt"), "one\nTWO\nthree\n").unwrap();
    git(&wt, &["commit", "-q", "-am", "Shout two"]);
    (main, wt)
}

fn report(main: &Path, state: AgentState, summary: &str) {
    let common = main.join(".git");
    board_store::update(&common, |d| {
        d.item_mut("agent/x").agent = Some(AgentReport {
            state,
            title: "Shout two".into(),
            summary: summary.into(),
            head: String::new(),
            at: board_store::now(),
            agent: "claude".into(),
        });
    })
    .unwrap();
}

fn item_of(resp: Response) -> remote::proto::ItemDetail {
    match resp {
        Response::Item(d) => *d,
        r => panic!("not an item: {r:?}"),
    }
}

#[test]
fn pair_answer_comment_review() {
    let tmp = tempfile::tempdir().unwrap();
    let (main, _wt) = repo(tmp.path());
    let host = Host::start(HostConfig {
        dir: tmp.path().join("config"),
        computer: "Test Mac".into(),
        fuji_version: "9.9.9".into(),
        network: Network::Local,
    })
    .unwrap();
    host.set_repos(std::slice::from_ref(&main));
    let rt = tokio::runtime::Runtime::new().unwrap();

    // A wrong secret is refused; a pairing code is needed first.
    let code = host.start_pairing().unwrap();
    assert!(matches!(host.pairing(), Pairing::Waiting { .. }));
    let mut t = remote::Ticket::decode(&code).unwrap();
    t.secret = remote::ticket::new_secret();
    let phone_ep = rt
        .block_on(client::endpoint(net::new_secret_key(), Network::Local))
        .unwrap();
    let bad = rt.block_on(client::pair(&phone_ep, &t.encode(), "Mallory"));
    assert!(matches!(bad, Err(Error::Remote(_))), "{bad:?}");
    assert!(host.devices().is_empty());

    // The real code pairs.
    let computer = rt
        .block_on(client::pair(&phone_ep, &code, "Mee's iPhone"))
        .unwrap();
    assert_eq!(computer.name, "Test Mac");
    assert_eq!(host.devices().len(), 1);
    assert_eq!(host.devices()[0].name, "Mee's iPhone");
    assert!(matches!(host.pairing(), Pairing::Paired { .. }));
    // The code works once.
    let other = rt
        .block_on(client::endpoint(net::new_secret_key(), Network::Local))
        .unwrap();
    assert!(rt.block_on(client::pair(&other, &code, "Again")).is_err());

    let c = Client::new(phone_ep.clone(), computer.clone());
    rt.block_on(async {
        let hello = c.hello("Mee's iPhone", "0.1.0").await.unwrap();
        assert_eq!(hello.computer, "Test Mac");

        let Response::Overview(o) = c.request(&Request::Overview).await.unwrap() else {
            panic!()
        };
        assert_eq!(o.repos.len(), 1);
        let repo_id = o.repos[0].id.clone();
        assert_eq!(o.repos[0].name, "proj");
        let item = &o.repos[0].items[0];
        assert_eq!(item.key, "agent/x");
        assert_eq!(item.state, State::InReview);
        assert_eq!(
            (item.glyph.as_str(), item.label.as_str()),
            ("◉", "In review")
        );
        assert_eq!(item.ahead, 1);

        // Let Fuji see the board as it is now, so the next change is news.
        tokio::time::sleep(Duration::from_secs(3)).await;
        // Subscribe, then the agent gets stuck and asks.
        let mut sub = c.subscribe().await.unwrap();
        report(&main, AgentState::Blocked, "Should TWO be upper case?");
        let mut saw_attention = false;
        for _ in 0..10 {
            match tokio::time::timeout(Duration::from_secs(10), sub.next()).await {
                Ok(Some(Event::Attention { state, key, .. })) => {
                    assert_eq!(state, State::NeedsInput);
                    assert_eq!(key, "agent/x");
                    saw_attention = true;
                    break;
                }
                Ok(Some(_)) => continue,
                other => panic!("no event: {}", other.is_err()),
            }
        }
        assert!(saw_attention);

        // An agent in one of Fuji's terminals asks for a permission: the
        // subscribed phone hears it, with the repository's id and branch.
        assert!(hello.features.iter().any(|f| f == FEATURE_AGENT_EVENTS));
        host.agent_event(
            &main,
            AgentEvent {
                key: Some("agent/x".into()),
                agent: "Claude Code".into(),
                place: "proj · agent/x".into(),
                needs_you: true,
                text: Some("Allow Bash (cargo test)?".into()),
            },
        );
        let mut saw_agent = false;
        for _ in 0..10 {
            match tokio::time::timeout(Duration::from_secs(10), sub.next()).await {
                Ok(Some(Event::Agent {
                    repo,
                    key,
                    agent,
                    needs_you,
                    text,
                    ..
                })) => {
                    assert_eq!(repo, repo_id);
                    assert_eq!(key.as_deref(), Some("agent/x"));
                    assert_eq!(agent, "Claude Code");
                    assert!(needs_you);
                    assert_eq!(text.as_deref(), Some("Allow Bash (cargo test)?"));
                    saw_agent = true;
                    break;
                }
                Ok(Some(_)) => continue,
                other => panic!("no agent event: {}", other.is_err()),
            }
        }
        assert!(saw_agent);

        let d = item_of(
            c.request(&Request::Item {
                repo: repo_id.clone(),
                key: "agent/x".into(),
            })
            .await
            .unwrap(),
        );
        assert_eq!(d.item.state, State::NeedsInput);
        assert_eq!(
            d.item.question.as_deref(),
            Some("Should TWO be upper case?")
        );

        // Answer from the phone: the agent reads it through fuji mcp.
        c.request(&Request::Answer {
            repo: repo_id.clone(),
            key: "agent/x".into(),
            body: "Yes, keep it.".into(),
        })
        .await
        .unwrap();
        let d = item_of(
            c.request(&Request::Item {
                repo: repo_id.clone(),
                key: "agent/x".into(),
            })
            .await
            .unwrap(),
        );
        assert_eq!(d.item.state, State::InProgress);
        assert_eq!(d.answers.len(), 1);
        assert_eq!(d.answers[0].via.as_deref(), Some("Mee's iPhone"));

        // The diff, then a line comment on it.
        let Response::Diff(diff) = c
            .request(&Request::Diff {
                repo: repo_id.clone(),
                key: "agent/x".into(),
                path: None,
            })
            .await
            .unwrap()
        else {
            panic!()
        };
        assert_eq!(diff.files.len(), 1);
        let added = diff.files[0].hunks[0]
            .lines
            .iter()
            .find(|l| l.k == '+')
            .unwrap();
        assert_eq!(added.t, "TWO");
        let head = diff.head.clone();
        let Response::Created { id } = c
            .request(&Request::Comment {
                repo: repo_id.clone(),
                key: "agent/x".into(),
                path: "a.txt".into(),
                side: Side::New,
                line: added.n.unwrap(),
                body: "Why upper case?".into(),
                head: head.clone(),
            })
            .await
            .unwrap()
        else {
            panic!()
        };
        // A line that isn't in the diff, and a stale head, are refused.
        let r = c
            .request(&Request::Comment {
                repo: repo_id.clone(),
                key: "agent/x".into(),
                path: "a.txt".into(),
                side: Side::New,
                line: 99,
                body: "?".into(),
                head: head.clone(),
            })
            .await;
        assert!(matches!(r, Err(Error::Remote(_))));
        let r = c
            .request(&Request::Review {
                repo: repo_id.clone(),
                key: "agent/x".into(),
                verdict: Some(Verdict::Approved),
                head: "0000".into(),
            })
            .await;
        assert!(matches!(r, Err(Error::Remote(_))));

        c.request(&Request::Reply {
            repo: repo_id.clone(),
            key: "agent/x".into(),
            id,
            body: "ok".into(),
        })
        .await
        .unwrap();
        c.request(&Request::Resolve {
            repo: repo_id.clone(),
            key: "agent/x".into(),
            id,
            resolved: true,
        })
        .await
        .unwrap();

        // Approve; the agent says it's ready first so the review is current.
        report(&main, AgentState::ReadyForReview, "done");
        c.request(&Request::Review {
            repo: repo_id.clone(),
            key: "agent/x".into(),
            verdict: Some(Verdict::Approved),
            head: head.clone(),
        })
        .await
        .unwrap();
        c.request(&Request::MarkRead {
            repo: repo_id.clone(),
            key: "agent/x".into(),
        })
        .await
        .unwrap();
        let d = item_of(
            c.request(&Request::Item {
                repo: repo_id.clone(),
                key: "agent/x".into(),
            })
            .await
            .unwrap(),
        );
        assert_eq!(d.item.state, State::Approved);
        assert!(!d.item.unread);
        assert!(d.review.unwrap().current);
        assert_eq!(d.comments.len(), 1);
        assert!(d.comments[0].resolved);
        assert_eq!(d.comments[0].replies.len(), 1);
        assert!(
            d.activity
                .iter()
                .any(|a| a.text.contains("from Mee's iPhone"))
        );

        // Push targets must be https.
        let r = c
            .request(&Request::SetPush {
                target: Some(remote::proto::PushTarget {
                    relay: "http://example.invalid".into(),
                    handle: "h".into(),
                }),
            })
            .await;
        assert!(matches!(r, Err(Error::Remote(_))));

        // A phone that never paired gets nothing.
        let stranger = Client::new(other.clone(), computer.clone());
        assert!(stranger.request(&Request::Overview).await.is_err());
    });

    // Removed in Settings: the phone stops at once.
    let id = host.devices()[0].id.clone();
    host.remove_device(&id).unwrap();
    let r = rt.block_on(c.request(&Request::Overview));
    assert!(r.is_err(), "{r:?}");
    rt.block_on(async {
        phone_ep.close().await;
        other.close().await;
    });
    host.shutdown();
}
