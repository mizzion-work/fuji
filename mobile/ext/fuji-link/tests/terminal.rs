//! The phone's terminal sessions against a real Fuji host in the same
//! process, over iroh with direct addresses only.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use fuji_link::link::Links;
use fuji_link::terminal::Update;
use remote::host::{Host, HostConfig};
use remote::net::Network;
use remote::proto::TerminalEvent;
use remote::terminal::{Feed, Shell, Size, next_id};

/// Echoes what it gets, and remembers it.
struct Echo {
    id: u64,
    screen: Mutex<String>,
    feeds: Mutex<Vec<(Arc<Feed>, Size)>>,
}

impl Shell for Echo {
    fn id(&self) -> u64 {
        self.id
    }
    fn attach(&self, feed: Arc<Feed>, size: Size) {
        feed.screen(self.screen.lock().unwrap().clone());
        self.feeds.lock().unwrap().push((feed, size));
    }
    fn resize(&self, feed: u64, size: Size) {
        for f in self.feeds.lock().unwrap().iter_mut() {
            if f.0.id() == feed {
                f.1 = size;
            }
        }
    }
    fn refresh(&self, _: u64) {}
    fn detach(&self, feed: u64) {
        self.feeds.lock().unwrap().retain(|f| f.0.id() != feed);
    }
    fn input(&self, data: String) {
        self.screen.lock().unwrap().push_str(&data);
        for f in self.feeds.lock().unwrap().iter() {
            f.0.output(&data);
        }
    }
    fn ended(&self) -> Option<String> {
        None
    }
}

impl Drop for Echo {
    fn drop(&mut self) {
        for (f, _) in self.feeds.lock().unwrap().iter() {
            f.end(TerminalEvent::Ended {
                message: "closed".into(),
            });
        }
    }
}

fn start(dir: &Path) -> Host {
    Host::start(HostConfig {
        dir: dir.join("mac"),
        computer: "Test Mac".into(),
        fuji_version: "9.9.9".into(),
        network: Network::Local,
    })
    .unwrap()
}

async fn open(links: &Links, phone: &PathBuf) -> u64 {
    let json = links
        .request(
            phone,
            r#"{"type":"terminal_open","token":"t","cols":40,"rows":20}"#,
        )
        .await
        .unwrap();
    let v: serde_json::Value = serde_json::from_str(&json).unwrap();
    v["id"].as_u64().unwrap()
}

/// Shows updates on `text`, as the phone's screen does, until `pred` holds.
async fn until(
    links: &Links,
    h: u32,
    text: &mut String,
    what: &str,
    pred: impl Fn(&str, &[Update]) -> bool,
) {
    let mut all = Vec::new();
    tokio::time::timeout(Duration::from_secs(20), async {
        while !pred(text, &all) {
            let next = links.terminals.next(h).await;
            assert!(!next.is_empty(), "over before {what}: {all:?}");
            for u in &next {
                match u {
                    Update::Screen { data } => *text = data.clone(),
                    Update::Output { data } => text.push_str(data),
                    _ => {}
                }
            }
            all.extend(next);
        }
    })
    .await
    .unwrap_or_else(|_| panic!("no {what}"));
}

#[test]
fn a_terminal_survives_the_phones_sleep_and_ends_with_the_switch() {
    let tmp = tempfile::tempdir().unwrap();
    let host = start(tmp.path());
    let shell: Arc<Mutex<Option<std::sync::Weak<Echo>>>> = Arc::default();
    let made = shell.clone();
    let opener: remote::terminal::Opener = Arc::new(move |_, _| {
        let e = Arc::new(Echo {
            id: next_id(),
            screen: Mutex::new("$ ".into()),
            feeds: Mutex::default(),
        });
        *made.lock().unwrap() = Some(Arc::downgrade(&e));
        Ok(e)
    });
    host.allow_terminals(Some(opener));
    let code = host.start_pairing().unwrap();
    let phone = tmp.path().join("phone");
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let links = Links::new(Network::Local);
        links.pair(&phone, &code, "Phone").await.unwrap();
        let id = open(&links, &phone).await;
        let shell = || shell.lock().unwrap().clone().unwrap().upgrade().unwrap();

        let mut text = String::new();
        let h = links.attach_terminal(&phone, id, 40, 20).await.unwrap();
        until(&links, h, &mut text, "prompt", |t, _| t == "$ ").await;
        // Many keys, quickly: all of them, in order.
        let typed: String = "สวัสดี abcdefghijklmnopqrstuvwxyz 0123456789".repeat(5);
        for c in typed.chars() {
            assert!(links.terminals.input(h, c.to_string()));
        }
        let want = format!("$ {typed}");
        until(&links, h, &mut text, "typed text", |t, _| t == want).await;
        assert_eq!(*shell().screen.lock().unwrap(), want);
        links.terminals.resize(h, 80, 12);

        // The connection is alive: waking changes nothing.
        links.terminals.wake(h);
        assert!(links.terminals.input(h, "!".into()));
        until(&links, h, &mut text, "!", |t, _| t.ends_with('!')).await;
        let size = shell().feeds.lock().unwrap()[0].1;
        assert_eq!(size, Size { cols: 80, rows: 12 });

        // It breaks, as after a sleep; the shell goes on meanwhile.
        links.drop_connection().await;
        shell().input(" meanwhile".into());
        until(&links, h, &mut text, "the terminal again", |t, all| {
            all.iter().any(|u| matches!(u, Update::Reconnecting { .. })) && t.contains("meanwhile")
        })
        .await;
        assert_eq!(text, format!("{want}! meanwhile"));
        // At the size it had last.
        let last = shell().feeds.lock().unwrap().last().unwrap().1;
        assert_eq!(last, Size { cols: 80, rows: 12 });

        // Turned off on the computer: over, with the reason, and no retry.
        host.allow_terminals(None);
        until(&links, h, &mut text, "the end", |_, all| {
            matches!(all.last(), Some(Update::Ended { message }) if message.contains("off"))
        })
        .await;
        assert!(links.terminals.next(h).await.is_empty());
        assert!(!links.terminals.input(h, "x".into()));

        let h = links.attach_terminal(&phone, id, 40, 20).await.unwrap();
        until(&links, h, &mut text, "the refusal", |_, all| {
            matches!(all.last(), Some(Update::Ended { .. }))
        })
        .await;
        links.terminals.detach(h);
        assert!(links.terminals.next(h).await.is_empty());
    });
    host.shutdown();
}
