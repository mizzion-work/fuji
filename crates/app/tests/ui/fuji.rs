//! A real Fuji for one test: its own process, window, home folder and git
//! config. Clicks and keys go in through gpui-kit's driver, which sends them
//! to the window as platform input; what's on screen is read back from it.

use std::ffi::OsStr;
use std::io::{BufRead as _, BufReader, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tempfile::TempDir;

/// Longest a control or a git result may take to show up. Generous: CI
/// draws in software.
const WAIT: Duration = Duration::from_secs(30);
/// Longest one driver command may take (the first waits for the window).
const REPLY: Duration = Duration::from_secs(60);

/// The folder a test's Fuji and git live in.
pub struct Sandbox {
    dir: TempDir,
}

impl Sandbox {
    pub fn new() -> Self {
        // macOS: /tmp, as the socket under a home in $TMPDIR has too long a path.
        let base = if cfg!(unix) { PathBuf::from("/tmp") } else { std::env::temp_dir() };
        let dir = tempfile::Builder::new().prefix("fuji-ui-").tempdir_in(base).unwrap();
        let s = Self { dir };
        std::fs::create_dir_all(s.home()).unwrap();
        std::fs::write(
            s.home().join(".gitconfig"),
            "[user]\n\tname = Tester\n\temail = tester@example.com\n\
             [init]\n\tdefaultBranch = main\n[core]\n\tautocrlf = false\n\
             [commit]\n\tgpgsign = false\n",
        )
        .unwrap();
        s
    }

    fn home(&self) -> PathBuf {
        self.dir.path().join("home")
    }

    fn config(&self) -> PathBuf {
        if cfg!(target_os = "macos") {
            self.home().join("Library").join("Application Support")
        } else {
            self.home().join(".config")
        }
    }

    fn state_path(&self) -> PathBuf {
        self.config().join("fuji").join("state.json")
    }

    /// Points a process at this sandbox instead of the user's own files.
    fn isolate<'a>(&self, cmd: &'a mut Command) -> &'a mut Command {
        cmd.env("HOME", self.home())
            .env("USERPROFILE", self.home())
            .env("APPDATA", self.config())
            .env("XDG_CONFIG_HOME", self.config())
            .env("GIT_CONFIG_GLOBAL", self.home().join(".gitconfig"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
    }

    /// Runs git in `dir` and gives its trimmed output.
    pub fn git(&self, dir: &Path, args: &[&str]) -> String {
        let out = self
            .isolate(Command::new("git").current_dir(dir).args(args))
            // A look at the status must not hold the lock Fuji needs.
            .env("GIT_OPTIONAL_LOCKS", "0")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap().trim().to_string()
    }

    /// A repository `name` with two commits on `main`.
    pub fn repo(&self, name: &str) -> PathBuf {
        let path = self.dir.path().join(name);
        std::fs::create_dir_all(&path).unwrap();
        self.git(&path, &["init", "-q"]);
        for (file, text, msg) in [
            ("README.md", "# Harbor\n", "First commit"),
            ("booking.rs", "fn nights() {}\n", "Add booking"),
        ] {
            std::fs::write(path.join(file), text).unwrap();
            self.git(&path, &["add", "-A"]);
            self.git(&path, &["commit", "-qm", msg]);
        }
        path
    }

    /// Adds a bare `origin` to `repo` and pushes `main` to it.
    pub fn origin(&self, repo: &Path) -> PathBuf {
        let bare = self.dir.path().join("origin.git");
        self.git(self.dir.path(), &["init", "-q", "--bare", bare.to_str().unwrap()]);
        self.git(repo, &["remote", "add", "origin", bare.to_str().unwrap()]);
        self.git(repo, &["push", "-qu", "origin", "main"]);
        bare
    }

    /// Starts Fuji with `repos` open, the tour already seen.
    pub fn open(&self, repos: &[&Path]) -> Fuji {
        self.launch(json!({ "open_repos": repos, "tour_seen": true }))
    }

    /// Starts Fuji on `state` (its `state.json`).
    pub fn launch(&self, state: Value) -> Fuji {
        self.save(state);
        self.start()
    }

    /// Writes `state` as what the last run left.
    pub fn save(&self, mut state: Value) {
        // Nothing here may leave the machine or touch its menu bar.
        state["ui"]["general"]["check_for_updates"] = false.into();
        state["ui"]["general"]["menu_bar_icon"] = false.into();
        std::fs::create_dir_all(self.state_path().parent().unwrap()).unwrap();
        std::fs::write(self.state_path(), state.to_string()).unwrap();
    }

    /// Starts Fuji as the last run left it.
    pub fn start(&self) -> Fuji {
        self.start_with(false)
    }

    /// [`Self::start`] with the system's Reduce Motion on or off (CI's
    /// machines differ), which changes how dialogs close.
    pub fn start_with(&self, reduce_motion: bool) -> Fuji {
        let log = self.dir.path().join("fuji.log");
        // A smaller screen (CI's macOS and Windows) makes it smaller.
        let size = std::env::var("FUJI_UI_SIZE").unwrap_or("1440x900".into());
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_fuji"));
        let mut child = self
            .isolate(&mut cmd)
            .current_dir(self.dir.path())
            .env("GPUI_KIT_DRIVER", "stdin")
            .env("GPUI_KIT_DRIVER_SIZE", size)
            .env("FUJI_MOBILE_LOCAL", "1")
            .env("FUJI_REDUCE_MOTION", if reduce_motion { "1" } else { "0" })
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(std::fs::File::create(&log).unwrap())
            .spawn()
            .unwrap();
        let (tx, replies) = channel();
        let out = BufReader::new(child.stdout.take().unwrap());
        std::thread::spawn(move || {
            for line in out.lines().map_while(Result::ok) {
                if line.starts_with(r#"{"ok":"#) && tx.send(line).is_err() {
                    break;
                }
            }
        });
        Fuji { stdin: child.stdin.take(), child, replies, log }
    }

    /// What Fuji saved, once it holds what `want` looks for.
    pub fn wait_saved(&self, what: &str, want: impl Fn(&Value) -> bool) {
        until(what, || {
            std::fs::read(self.state_path())
                .ok()
                .and_then(|b| serde_json::from_slice(&b).ok())
                .is_some_and(|v| want(&v))
        });
    }
}

/// A running Fuji.
pub struct Fuji {
    child: Child,
    stdin: Option<ChildStdin>,
    replies: Receiver<String>,
    log: PathBuf,
}

impl Fuji {
    /// Sends one driver command; its reply, or the driver's error.
    fn send(&mut self, line: &str) -> Result<Value, String> {
        let sent = writeln!(self.stdin.as_mut().unwrap(), "{line}");
        let reply = sent
            .map_err(|e| e.to_string())
            .and_then(|()| self.replies.recv_timeout(REPLY).map_err(|e| e.to_string()))
            .unwrap_or_else(|e| panic!("Fuji stopped answering at `{line}`: {e}"));
        let v: Value = serde_json::from_str(&reply).unwrap();
        match v["ok"].as_bool() {
            Some(true) => Ok(v),
            _ => Err(v["error"].to_string()),
        }
    }

    /// Sends a command that has to work.
    #[track_caller]
    pub fn run(&mut self, line: &str) -> Value {
        self.send(line).unwrap_or_else(|e| panic!("`{line}`: {e}"))
    }

    /// The visible elements `selector` matches (`id:tb-push`, `label:Amend`).
    pub fn all(&mut self, selector: &str) -> Vec<Value> {
        let found = self.run(&format!("find {selector}"));
        let all = found["elements"].as_array().unwrap();
        all.iter().filter(|e| e["visible"] == true).cloned().collect()
    }

    pub fn shows(&mut self, selector: &str) -> bool {
        !self.all(selector).is_empty()
    }

    /// Waits for `selector` to show and to pass `want`.
    #[track_caller]
    pub fn wait_until(&mut self, selector: &str, want: impl Fn(&Value) -> bool) -> Value {
        let start = Instant::now();
        loop {
            let all = self.all(selector);
            if let Some(e) = all.iter().find(|e| want(e)) {
                return e.clone();
            }
            assert!(start.elapsed() < WAIT, "waited for {selector}; on screen: {all:#?}");
            self.run("wait 50");
        }
    }

    #[track_caller]
    pub fn wait(&mut self, selector: &str) -> Value {
        self.wait_until(selector, |_| true)
    }

    #[track_caller]
    pub fn wait_gone(&mut self, selector: &str) {
        let start = Instant::now();
        while self.shows(selector) {
            assert!(start.elapsed() < WAIT, "{selector} is still there");
            self.run("wait 50");
        }
    }

    /// Scrolls `body` down until all of `selector` is in view (a control
    /// that only peeks out counts as visible, but its middle can't be
    /// clicked). Does nothing when it already is.
    #[track_caller]
    pub fn scroll_to(&mut self, body: &str, selector: &str) {
        let bottom = |e: &Value| {
            let b = &e["bounds"];
            b["y"].as_f64().unwrap() + b["height"].as_f64().unwrap()
        };
        let start = Instant::now();
        loop {
            let end = bottom(&self.wait(body));
            if self.all(selector).first().is_some_and(|e| bottom(e) <= end) {
                return;
            }
            assert!(start.elapsed() < WAIT, "{selector} never scrolled into view");
            self.run(&format!("scroll {body} 0 -60"));
            self.run("wait 100");
        }
    }

    /// Clicks a control once it shows, is enabled and has stopped moving (the
    /// toolbar takes a few frames to fit a new window, and a click sent then
    /// lands where the control was). `options` as in the driver: `count=2`,
    /// `button=right`.
    #[track_caller]
    pub fn click_with(&mut self, selector: &str, options: &str) {
        let mut at = Value::Null;
        let start = Instant::now();
        loop {
            let now = self.wait_until(selector, |e| e["disabled"] != true)["bounds"].clone();
            if now == at {
                break;
            }
            assert!(start.elapsed() < WAIT, "{selector} doesn't stop moving");
            at = now;
            self.run("wait 100");
        }
        self.run(&format!("click {selector} {options}"));
    }

    #[track_caller]
    pub fn click(&mut self, selector: &str) {
        self.click_with(selector, "");
    }

    /// Replaces what a text field holds, by typing.
    #[track_caller]
    pub fn fill(&mut self, selector: &str, text: &str) {
        self.click(selector);
        self.run("key secondary-a");
        self.run(&format!("type {text}"));
    }

    /// Closes the window's process and checks it ended well.
    #[track_caller]
    pub fn quit(mut self) {
        self.run("quit");
        let start = Instant::now();
        while start.elapsed() < WAIT {
            if let Some(status) = self.child.try_wait().unwrap() {
                assert!(status.success(), "Fuji ended with {status}");
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!("Fuji didn't quit");
    }
}

impl Drop for Fuji {
    fn drop(&mut self) {
        if std::thread::panicking() {
            // What the window looked like, for CI to keep.
            if let Some(dir) = std::env::var_os("FUJI_UI_SHOTS") {
                let test = std::thread::current().name().unwrap_or("ui").replace("::", "-");
                let shot = Path::new(&dir).join(format!("{test}.png"));
                if let Some(stdin) = &mut self.stdin {
                    writeln!(stdin, "screenshot '{}'", shot.display()).ok();
                    self.replies.recv_timeout(Duration::from_secs(10)).ok();
                }
            }
            eprintln!("fuji: {}", std::fs::read_to_string(&self.log).unwrap_or_default());
        }
        self.child.kill().ok();
        self.child.wait().ok();
    }
}

/// Waits for something outside the window (a commit, a saved file).
#[track_caller]
pub fn until(what: &str, mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < WAIT, "waited for {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// A driver selector for the element with this id.
pub fn id(id: impl AsRef<OsStr>) -> String {
    format!("id:\"{}\"", id.as_ref().to_str().unwrap().replace('\\', "\\\\"))
}
