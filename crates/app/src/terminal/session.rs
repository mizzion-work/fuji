//! One terminal session: a child process on a PTY (`portable-pty`) whose
//! output is parsed into an `alacritty_terminal::Term` on a background
//! thread.
//!
//! Threads per session: a reader (PTY → parser → grid), a writer (keys and
//! terminal replies → PTY) and a waiter (child exit status). The UI is told
//! about new output through the `wake` callback, coalesced: it fires once
//! until the UI calls [`TerminalSession::take_dirty`].
//!
//! Dropping the session hangs up the child (SIGHUP to the shell and to the
//! foreground job), then kills what is still alive after a grace period.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
#[cfg(unix)]
use std::time::Duration;
use std::time::Instant;

use alacritty_terminal::Term;
use alacritty_terminal::event::{Event, EventListener, WindowSize};
use alacritty_terminal::grid::Scroll;
use alacritty_terminal::term::test::TermSize;
use alacritty_terminal::term::{Config, TermMode};
use alacritty_terminal::vte::ansi::{CursorStyle, NamedColor, Processor, Rgb};
use parking_lot::Mutex;
use portable_pty::{ChildKiller, CommandBuilder, MasterPty, PtySize, native_pty_system};

use super::agent_events::{AgentSignal, EventsFile, OscScanner, classify_note};
use super::cells::Palette;
use super::keys;
use super::status::ExitInfo;

/// What to run and where.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionSpec {
    pub cwd: PathBuf,
    /// Program and arguments.
    pub argv: Vec<String>,
    /// The user-level command (agent) this runs, `None` for a plain shell.
    pub command: Option<String>,
    pub cols: u16,
    pub rows: u16,
    pub scrollback: usize,
    /// Cursor until the program sets its own.
    pub cursor: CursorStyle,
    /// Extra environment for the child.
    pub env: Vec<(String, String)>,
    /// File the agent's hooks append to (`FUJI_AGENT_EVENTS`).
    pub agent_events: Option<PathBuf>,
}

impl SessionSpec {
    /// The login shell in `cwd`, or `command` run by the login shell.
    pub fn shell(cwd: PathBuf, command: Option<String>) -> Self {
        let shell = login_shell();
        Self {
            argv: shell_argv(&shell, command.as_deref()),
            cwd,
            command,
            cols: 80,
            rows: 24,
            scrollback: 10_000,
            cursor: CursorStyle::default(),
            env: Vec::new(),
            agent_events: None,
        }
    }
}

/// `$SHELL` if it exists, else `/bin/zsh`, else `/bin/sh`. On Windows:
/// `$SHELL` if it names an existing program, else PowerShell 7 (`pwsh`),
/// else Windows PowerShell, else `%COMSPEC%` (cmd.exe).
pub fn login_shell() -> PathBuf {
    if let Ok(s) = std::env::var("SHELL")
        && !s.is_empty()
        && Path::new(&s).is_file()
    {
        return PathBuf::from(s);
    }
    if cfg!(windows) {
        for candidate in ["pwsh", "powershell"] {
            if let Some(found) = git_core::tools::find(candidate) {
                return found;
            }
        }
        return std::env::var_os("COMSPEC")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("cmd.exe"));
    }
    for candidate in ["/bin/zsh", "/bin/sh"] {
        if Path::new(candidate).exists() {
            return PathBuf::from(candidate);
        }
    }
    PathBuf::from("/bin/sh")
}

/// Arguments for running the login shell, optionally running `command` in
/// it. zsh, bash and fish also read their interactive rc files for a
/// command, so tools installed through them (nvm, asdf, ...) are on PATH.
/// PowerShell and cmd.exe have no login mode; their profile and AutoRun
/// apply as usual.
pub fn shell_argv(shell: &Path, command: Option<&str>) -> Vec<String> {
    let program = shell.display().to_string();
    let name = shell
        .file_stem()
        .map(|n| n.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    match name.as_str() {
        "pwsh" | "powershell" => {
            let mut argv = vec![program, "-NoLogo".into()];
            if let Some(cmd) = command {
                argv.extend(["-Command".into(), cmd.into()]);
            }
            return argv;
        }
        "cmd" => {
            let mut argv = vec![program];
            if let Some(cmd) = command {
                argv.extend(["/C".into(), cmd.into()]);
            }
            return argv;
        }
        _ => {}
    }
    match command {
        None => vec![program, "-l".into()],
        Some(cmd) => {
            let mut argv = vec![program, "-l".into()];
            if matches!(name.as_str(), "zsh" | "bash" | "fish") {
                argv.push("-i".into());
            }
            argv.push("-c".into());
            argv.push(cmd.into());
            argv
        }
    }
}

/// State shared by the UI and the session threads.
struct Shared {
    tx: Mutex<Option<mpsc::Sender<Vec<u8>>>>,
    wake: Arc<dyn Fn() + Send + Sync>,
    dirty: AtomicBool,
    bell: AtomicBool,
    last_output: Mutex<Option<Instant>>,
    exit: Mutex<Option<ExitInfo>>,
    title: Mutex<Option<String>>,
    clipboard: Mutex<Option<String>>,
    size: Mutex<WindowSize>,
    palette: Mutex<Palette>,
    /// Terminal notifications (OSC 9 / 777) not yet taken by the UI.
    notes: Mutex<Vec<String>>,
}

impl Shared {
    fn send(&self, bytes: Vec<u8>) {
        if let Some(tx) = self.tx.lock().as_ref() {
            let _ = tx.send(bytes);
        }
    }

    fn mark_dirty(&self) {
        if !self.dirty.swap(true, Ordering::AcqRel) {
            (self.wake)();
        }
    }
}

/// Receives terminal events while the parser runs (inside the term lock).
pub struct Listener {
    shared: Arc<Shared>,
}

impl EventListener for Listener {
    fn send_event(&self, event: Event) {
        let s = &self.shared;
        match event {
            Event::PtyWrite(text) => s.send(text.into_bytes()),
            Event::Bell => s.bell.store(true, Ordering::Release),
            Event::Title(t) => *s.title.lock() = Some(t),
            Event::ResetTitle => *s.title.lock() = None,
            Event::ClipboardStore(_, text) => *s.clipboard.lock() = Some(text),
            Event::ColorRequest(index, format) => {
                let pal = *s.palette.lock();
                let color = match index {
                    i if i < 256 => pal.indexed(i as u8),
                    i if i == NamedColor::Foreground as usize => pal.foreground,
                    i if i == NamedColor::Background as usize => pal.background,
                    _ => pal.cursor,
                };
                s.send(format(color).into_bytes());
            }
            Event::TextAreaSizeRequest(format) => {
                let size = *s.size.lock();
                s.send(format(size).into_bytes());
            }
            _ => {}
        }
    }
}

pub type SessionTerm = Term<Listener>;

/// A running (or finished) terminal session.
pub struct TerminalSession {
    term: Arc<Mutex<SessionTerm>>,
    shared: Arc<Shared>,
    master: Mutex<Box<dyn MasterPty + Send>>,
    killer: Mutex<Box<dyn ChildKiller + Send + Sync>>,
    pid: Option<u32>,
    events: Mutex<Option<EventsFile>>,
    spec: SessionSpec,
}

fn term_config(scrollback: usize, cursor: CursorStyle) -> Config {
    Config {
        scrolling_history: scrollback,
        default_cursor_style: cursor,
        ..Config::default()
    }
}

impl TerminalSession {
    /// Starts `spec` on a new PTY. `wake` runs on a background thread when
    /// there is something new to draw (output, bell, exit).
    pub fn spawn(
        spec: SessionSpec,
        palette: Palette,
        wake: Arc<dyn Fn() + Send + Sync>,
    ) -> anyhow::Result<Arc<Self>> {
        anyhow::ensure!(!spec.argv.is_empty(), "nothing to run");
        let cols = spec.cols.max(2);
        let rows = spec.rows.max(1);
        let pty = native_pty_system().openpty(PtySize {
            rows,
            cols,
            pixel_width: 0,
            pixel_height: 0,
        })?;

        let mut cmd = CommandBuilder::from_argv(spec.argv.iter().map(Into::into).collect());
        cmd.cwd(&spec.cwd);
        cmd.env("TERM", "xterm-256color");
        cmd.env("COLORTERM", "truecolor");
        cmd.env("TERM_PROGRAM", "fuji");
        if std::env::var_os("LANG").is_none() && std::env::var_os("LC_ALL").is_none() {
            cmd.env("LANG", "en_US.UTF-8");
        }
        for (k, v) in &spec.env {
            cmd.env(k, v);
        }
        if let Some(events) = &spec.agent_events {
            cmd.env("FUJI_AGENT_EVENTS", events);
        }
        let mut child = pty.slave.spawn_command(cmd)?;
        drop(pty.slave);
        let pid = child.process_id();
        let killer = child.clone_killer();
        let mut reader = pty.master.try_clone_reader()?;
        let mut writer = pty.master.take_writer()?;

        let (tx, rx) = mpsc::channel::<Vec<u8>>();
        let shared = Arc::new(Shared {
            tx: Mutex::new(Some(tx)),
            wake,
            dirty: AtomicBool::new(false),
            bell: AtomicBool::new(false),
            last_output: Mutex::new(None),
            exit: Mutex::new(None),
            title: Mutex::new(None),
            clipboard: Mutex::new(None),
            size: Mutex::new(WindowSize {
                num_lines: rows,
                num_cols: cols,
                cell_width: 8,
                cell_height: 16,
            }),
            palette: Mutex::new(palette),
            notes: Mutex::new(Vec::new()),
        });
        let config = term_config(spec.scrollback, spec.cursor);
        let term = Arc::new(Mutex::new(Term::new(
            config,
            &TermSize::new(cols as usize, rows as usize),
            Listener {
                shared: shared.clone(),
            },
        )));

        // Writer: keys, pastes and terminal replies.
        std::thread::Builder::new()
            .name("fuji-pty-writer".into())
            .spawn(move || {
                while let Ok(bytes) = rx.recv() {
                    if writer
                        .write_all(&bytes)
                        .and_then(|_| writer.flush())
                        .is_err()
                    {
                        break;
                    }
                }
            })?;

        // Reader: PTY output into the grid.
        {
            let term = term.clone();
            let shared = shared.clone();
            std::thread::Builder::new()
                .name("fuji-pty-reader".into())
                .spawn(move || {
                    let mut parser: Processor = Processor::new();
                    let mut scanner = OscScanner::default();
                    let mut buf = vec![0u8; 64 * 1024];
                    loop {
                        match reader.read(&mut buf) {
                            Ok(0) => break,
                            Ok(n) => {
                                let notes = scanner.feed(&buf[..n]);
                                if !notes.is_empty() {
                                    shared.notes.lock().extend(notes);
                                }
                                parser.advance(&mut *term.lock(), &buf[..n]);
                                *shared.last_output.lock() = Some(Instant::now());
                                shared.mark_dirty();
                            }
                            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                            Err(_) => break,
                        }
                    }
                })?;
        }

        // Waiter: exit status.
        {
            let shared = shared.clone();
            std::thread::Builder::new()
                .name("fuji-pty-wait".into())
                .spawn(move || {
                    let info = match child.wait() {
                        Ok(status) => ExitInfo {
                            code: status.exit_code(),
                            signal: status.signal().map(str::to_string),
                        },
                        Err(_) => ExitInfo {
                            code: 1,
                            signal: None,
                        },
                    };
                    *shared.exit.lock() = Some(info);
                    shared.dirty.store(false, Ordering::Release);
                    shared.mark_dirty();
                })?;
        }

        let events = spec.agent_events.clone().map(EventsFile::new);
        Ok(Arc::new(Self {
            term,
            shared,
            master: Mutex::new(pty.master),
            killer: Mutex::new(killer),
            pid,
            events: Mutex::new(events),
            spec,
        }))
    }

    /// Applies scrollback and cursor settings to the running terminal.
    pub fn set_options(&self, scrollback: usize, cursor: CursorStyle) {
        self.with_term(|t| t.set_options(term_config(scrollback, cursor)));
        self.shared.mark_dirty();
    }

    /// What the agent said since the last call: hook events and terminal
    /// notifications, oldest first.
    pub fn take_agent_signals(&self) -> Vec<AgentSignal> {
        let mut out = self
            .events
            .lock()
            .as_mut()
            .map(|e| e.poll())
            .unwrap_or_default();
        out.extend(
            std::mem::take(&mut *self.shared.notes.lock())
                .iter()
                .map(|n| classify_note(n)),
        );
        out
    }

    /// The agent's conversation id, when its hooks reported one (Claude
    /// Code), for resuming it later.
    pub fn agent_session_id(&self) -> Option<String> {
        self.events.lock().as_ref().and_then(|e| e.session.clone())
    }

    /// The agent's session log, when its hooks reported one (Claude Code).
    pub fn agent_transcript(&self) -> Option<PathBuf> {
        self.events
            .lock()
            .as_ref()
            .and_then(|e| e.transcript.clone())
    }

    /// True while the tab runs something besides an idle shell: an agent or
    /// command that has not exited, or a foreground job in a shell.
    pub fn has_running_program(&self) -> bool {
        if self.exit().is_some() {
            return false;
        }
        if self.spec.command.is_some() {
            return true;
        }
        self.foreground_job()
    }

    /// An agent the user started by typing it into this shell (`claude`,
    /// `codex`, `gemini`): its program and the folder it runs in.
    #[cfg(unix)]
    pub fn foreground_agent(&self) -> Option<(&'static str, Option<PathBuf>)> {
        if self.exit().is_some() || self.spec.command.is_some() {
            return None;
        }
        let pgid = self.master.lock().process_group_leader()?;
        if pgid <= 0 || Some(pgid as u32) == self.pid {
            return None;
        }
        let info = super::procinfo::info(pgid as u32)?;
        let program = super::procinfo::agent_program(&info.argv)?;
        Some((program, info.cwd))
    }

    /// Windows has no foreground process group to ask about.
    #[cfg(not(unix))]
    pub fn foreground_agent(&self) -> Option<(&'static str, Option<PathBuf>)> {
        None
    }

    /// Whether the shell has handed the terminal to another process group.
    #[cfg(unix)]
    fn foreground_job(&self) -> bool {
        let pgid = self.master.lock().process_group_leader();
        match (pgid, self.pid) {
            (Some(pg), Some(pid)) => pg > 0 && pg as u32 != pid,
            _ => false,
        }
    }

    /// Windows has no foreground process group to ask about, so an
    /// interactive shell counts as idle.
    #[cfg(not(unix))]
    fn foreground_job(&self) -> bool {
        false
    }

    pub fn cwd(&self) -> &Path {
        &self.spec.cwd
    }

    /// Runs `f` with the terminal locked (keep it short: the reader waits).
    pub fn with_term<R>(&self, f: impl FnOnce(&mut SessionTerm) -> R) -> R {
        f(&mut self.term.lock())
    }

    /// Terminal modes (app cursor, bracketed paste, alt screen, ...).
    pub fn mode(&self) -> TermMode {
        *self.term.lock().mode()
    }

    /// Sends bytes to the child (typed keys). Scrolls back to the bottom.
    pub fn input(&self, bytes: Vec<u8>) {
        if bytes.is_empty() {
            return;
        }
        {
            let mut term = self.term.lock();
            if term.grid().display_offset() != 0 {
                term.scroll_display(Scroll::Bottom);
            }
        }
        self.shared.send(bytes);
    }

    /// Pastes text (bracketed when the application asked for it).
    pub fn paste(&self, text: &str) {
        let bracketed = self.mode().contains(TermMode::BRACKETED_PASTE);
        self.input(keys::paste_bytes(text, bracketed));
    }

    /// ⌘K: drops the scrollback and asks the shell to redraw its prompt on
    /// a clean screen (ctrl-L). Full-screen programs only lose scrollback.
    pub fn clear(&self) {
        let alt = {
            let mut term = self.term.lock();
            term.grid_mut().clear_history();
            term.selection = None;
            term.scroll_display(Scroll::Bottom);
            term.mode().contains(TermMode::ALT_SCREEN)
        };
        if !alt && self.exit().is_none() {
            self.shared.send(vec![0x0c]);
        }
        self.shared.mark_dirty();
    }

    /// Scrolls the viewport by `lines` (positive = back in history).
    pub fn scroll(&self, scroll: Scroll) {
        self.term.lock().scroll_display(scroll);
    }

    /// Resizes PTY and grid. Returns whether the size changed.
    pub fn resize(&self, cols: u16, rows: u16, cell_width: u16, cell_height: u16) -> bool {
        let cols = cols.max(2);
        let rows = rows.max(1);
        {
            let mut size = self.shared.size.lock();
            let changed = size.num_cols != cols || size.num_lines != rows;
            size.cell_width = cell_width;
            size.cell_height = cell_height;
            if !changed {
                return false;
            }
            size.num_cols = cols;
            size.num_lines = rows;
        }
        let _ = self.master.lock().resize(PtySize {
            rows,
            cols,
            pixel_width: cols.saturating_mul(cell_width),
            pixel_height: rows.saturating_mul(cell_height),
        });
        self.term
            .lock()
            .resize(TermSize::new(cols as usize, rows as usize));
        true
    }

    /// Current grid size (columns, lines).
    #[cfg(all(test, unix))]
    pub fn size(&self) -> (u16, u16) {
        let s = self.shared.size.lock();
        (s.num_cols, s.num_lines)
    }

    pub fn set_palette(&self, palette: Palette) {
        *self.shared.palette.lock() = palette;
    }

    /// True once after new output; re-arms the wake callback.
    pub fn take_dirty(&self) -> bool {
        self.shared.dirty.swap(false, Ordering::AcqRel)
    }

    pub fn last_output(&self) -> Option<Instant> {
        *self.shared.last_output.lock()
    }

    /// The bell rang since [`Self::clear_bell`].
    pub fn bell(&self) -> bool {
        self.shared.bell.load(Ordering::Acquire)
    }

    pub fn clear_bell(&self) {
        self.shared.bell.store(false, Ordering::Release);
    }

    pub fn exit(&self) -> Option<ExitInfo> {
        self.shared.exit.lock().clone()
    }

    /// Window title set by the program (OSC 0/2).
    pub fn title(&self) -> Option<String> {
        self.shared.title.lock().clone()
    }

    /// Text the program asked to copy (OSC 52), once.
    pub fn take_clipboard(&self) -> Option<String> {
        self.shared.clipboard.lock().take()
    }

    /// The visible screen as text, lines trimmed (tests, debugging).
    #[cfg(all(test, unix))]
    pub fn screen_text(&self) -> String {
        use alacritty_terminal::grid::Dimensions as _;
        use alacritty_terminal::index::{Column, Line};
        let term = self.term.lock();
        let grid = term.grid();
        let offset = grid.display_offset() as i32;
        let mut out = Vec::new();
        for l in 0..grid.screen_lines() as i32 {
            let row = &grid[Line(l - offset)];
            let mut line = String::new();
            for c in 0..grid.columns() {
                let cell = &row[Column(c)];
                line.push(cell.c);
                // Combining marks (Thai vowels and tones) live on the base cell.
                if let Some(z) = cell.zerowidth() {
                    line.extend(z);
                }
            }
            out.push(line.trim_end().to_string());
        }
        while out.last().is_some_and(|l| l.is_empty()) {
            out.pop();
        }
        out.join("\n")
    }

    /// Hangs up the child and its foreground job.
    #[cfg(unix)]
    fn hang_up(&self) {
        let _ = self.killer.lock().kill();
        let pgid = self.master.lock().process_group_leader();
        let pid = self.pid;
        let shared = self.shared.clone();
        // Stop the writer thread.
        shared.tx.lock().take();
        std::thread::spawn(move || {
            let signal = |sig: &str, target: String| {
                let _ = std::process::Command::new("kill")
                    .args([sig, "--", &target])
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .status();
            };
            if let Some(pg) = pgid.filter(|pg| *pg > 1 && Some(*pg as u32) != pid) {
                signal("-HUP", format!("-{pg}"));
            }
            // Grace period, then make sure.
            for _ in 0..20 {
                if shared.exit.lock().is_some() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            if let Some(pg) = pgid.filter(|pg| *pg > 1) {
                signal("-KILL", format!("-{pg}"));
            }
            if let Some(pid) = pid {
                signal("-KILL", pid.to_string());
            }
        });
    }

    /// Ends the shell. On Windows closing the pseudo console (when the
    /// session drops) ends what runs in it; `taskkill /T` takes the rest of
    /// the shell's process tree.
    #[cfg(not(unix))]
    fn hang_up(&self) {
        let pid = self.pid;
        self.shared.tx.lock().take();
        let mut killer = self.killer.lock().clone_killer();
        std::thread::spawn(move || {
            if let Some(pid) = pid {
                let mut cmd = git_core::tools::command("taskkill");
                cmd.args(["/T", "/F", "/PID", &pid.to_string()])
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null());
                let _ = cmd.status();
            }
            let _ = killer.kill();
        });
    }
}

impl Drop for TerminalSession {
    fn drop(&mut self) {
        if self.exit().is_none() {
            self.hang_up();
        } else {
            self.shared.tx.lock().take();
        }
    }
}

/// Converts a theme colour to the terminal's RGB.
pub fn rgb_from_hsla(c: gpui_kit::Hsla) -> Rgb {
    let rgba = c.to_rgb();
    let f = |x: f32| (x.clamp(0.0, 1.0) * 255.0).round() as u8;
    Rgb {
        r: f(rgba.r),
        g: f(rgba.g),
        b: f(rgba.b),
    }
}

// The sessions in these tests run /bin/sh.
#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use alacritty_terminal::grid::Dimensions as _;

    fn spec(argv: &[&str], cwd: &Path) -> SessionSpec {
        SessionSpec {
            cwd: cwd.to_path_buf(),
            argv: argv.iter().map(|s| s.to_string()).collect(),
            command: None,
            cols: 80,
            rows: 24,
            scrollback: 1000,
            cursor: CursorStyle::default(),
            env: Vec::new(),
            agent_events: None,
        }
    }

    fn noop() -> Arc<dyn Fn() + Send + Sync> {
        Arc::new(|| {})
    }

    /// Polls until `pred` holds or 10 s pass.
    fn wait_for(s: &TerminalSession, what: &str, pred: impl Fn(&TerminalSession) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if pred(s) {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        panic!("timed out waiting for {what}; screen:\n{}", s.screen_text());
    }

    #[test]
    fn shell_argv_forms_on_windows() {
        assert_eq!(
            shell_argv(Path::new("pwsh.exe"), Some("claude")),
            ["pwsh.exe", "-NoLogo", "-Command", "claude"]
        );
        assert_eq!(
            shell_argv(Path::new("powershell"), None),
            ["powershell", "-NoLogo"]
        );
        assert_eq!(
            shell_argv(Path::new("cmd.exe"), Some("codex")),
            ["cmd.exe", "/C", "codex"]
        );
    }

    #[test]
    fn shell_argv_forms() {
        assert_eq!(shell_argv(Path::new("/bin/zsh"), None), ["/bin/zsh", "-l"]);
        assert_eq!(
            shell_argv(Path::new("/bin/zsh"), Some("claude")),
            ["/bin/zsh", "-l", "-i", "-c", "claude"]
        );
        assert_eq!(
            shell_argv(Path::new("/bin/sh"), Some("codex")),
            ["/bin/sh", "-l", "-c", "codex"]
        );
        assert!(login_shell().exists());
    }

    #[test]
    fn runs_a_command_and_reads_its_output() {
        let dir = tempfile::tempdir().unwrap();
        let woken = Arc::new(AtomicBool::new(false));
        let w = woken.clone();
        let s = TerminalSession::spawn(
            spec(
                &[
                    "/bin/sh",
                    "-c",
                    "echo fuji-ok; printf 'a\\033[31mb\\033[0m\\n'; pwd",
                ],
                dir.path(),
            ),
            Palette::dark(),
            Arc::new(move || w.store(true, Ordering::Release)),
        )
        .unwrap();
        wait_for(&s, "exit", |s| s.exit().is_some());
        wait_for(&s, "output", |s| s.screen_text().contains("fuji-ok"));
        let text = s.screen_text();
        let lines: Vec<_> = text.lines().collect();
        assert_eq!(lines[0], "fuji-ok");
        assert_eq!(lines[1], "ab");
        let cwd = dir.path().canonicalize().unwrap();
        assert!(
            lines[2].ends_with(cwd.file_name().unwrap().to_str().unwrap()),
            "{text}"
        );
        assert!(s.exit().unwrap().success());
        assert!(s.last_output().is_some());
        assert!(woken.load(Ordering::Acquire));
        assert!(s.take_dirty());
        // The colour reached the grid.
        let frame = s.with_term(|t| super::super::cells::Frame::build(t, &Palette::dark(), false));
        assert_eq!(frame.lines[1][1].style.fg, Palette::dark().ansi[1]);
    }

    #[test]
    fn agent_signals_from_events_file_and_osc() {
        let dir = tempfile::tempdir().unwrap();
        let events = dir.path().join("tab.events");
        std::fs::write(&events, "").unwrap();
        let mut sp = spec(
            &[
                "/bin/sh",
                "-c",
                "printf 'needs\\n' >> \"$FUJI_AGENT_EVENTS\"; \
                 printf '\\033]9;Agent turn complete\\007'; echo $FUJI_X; sleep 30",
            ],
            dir.path(),
        );
        sp.agent_events = Some(events.clone());
        sp.env.push(("FUJI_X".into(), "extra-env".into()));
        sp.command = Some("agent".into());
        let s = TerminalSession::spawn(sp, Palette::dark(), noop()).unwrap();
        wait_for(&s, "env", |s| s.screen_text().contains("extra-env"));
        let signals = s.take_agent_signals();
        assert_eq!(
            signals,
            [
                AgentSignal::NeedsYou(None),
                AgentSignal::Finished(Some("Agent turn complete".into()))
            ]
        );
        assert!(s.take_agent_signals().is_empty());
        assert!(s.has_running_program());
        s.set_options(
            500,
            CursorStyle {
                shape: alacritty_terminal::vte::ansi::CursorShape::Beam,
                blinking: false,
            },
        );
        assert_eq!(
            s.with_term(|t| t.cursor_style().shape),
            alacritty_terminal::vte::ansi::CursorShape::Beam
        );
        drop(s);
        assert!(!events.exists());
    }

    #[test]
    fn idle_shell_runs_nothing_but_a_job_does() {
        let dir = tempfile::tempdir().unwrap();
        let s = TerminalSession::spawn(
            spec(&["/bin/sh", "-i"], dir.path()),
            Palette::dark(),
            noop(),
        )
        .unwrap();
        std::thread::sleep(Duration::from_millis(300));
        assert!(!s.has_running_program());
        s.input(b"sleep 30\r".to_vec());
        wait_for(&s, "job", |s| s.has_running_program());
    }

    #[test]
    fn login_shell_runs_a_command() {
        let dir = tempfile::tempdir().unwrap();
        let s = TerminalSession::spawn(
            SessionSpec::shell(dir.path().to_path_buf(), Some("echo fuji-ok".into())),
            Palette::dark(),
            noop(),
        )
        .unwrap();
        wait_for(&s, "output", |s| s.screen_text().contains("fuji-ok"));
        wait_for(&s, "exit", |s| s.exit().is_some());
        assert_eq!(s.exit().unwrap().code, 0);
    }

    #[test]
    fn input_reaches_the_child_and_exit_code_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let s = TerminalSession::spawn(
            spec(
                &["/bin/sh", "-c", "read x; echo \"got:$x\"; exit 3"],
                dir.path(),
            ),
            Palette::dark(),
            noop(),
        )
        .unwrap();
        s.input(b"hello\r".to_vec());
        wait_for(&s, "echo", |s| s.screen_text().contains("got:hello"));
        wait_for(&s, "exit", |s| s.exit().is_some());
        assert_eq!(s.exit().unwrap().code, 3);
        assert!(!s.exit().unwrap().success());
    }

    /// Thai typed through the input handler (committed text) reaches the
    /// child intact, and the echo keeps its combining marks on their base
    /// cells in the grid.
    #[test]
    fn thai_text_round_trips_through_the_pty() {
        use super::super::cells::Frame;
        use super::super::ime::ImeState;
        let dir = tempfile::tempdir().unwrap();
        let s = TerminalSession::spawn(
            spec(
                &[
                    "/bin/sh",
                    "-c",
                    "read x; printf 'got:%s|\\n' \"$x\"; read y",
                ],
                dir.path(),
            ),
            Palette::dark(),
            noop(),
        )
        .unwrap();
        let mut ime = ImeState::default();
        for piece in ["ส", "ว", "ั", "ส", "ด", "ี", " ", "ที่นี่", "\n"] {
            s.input(ime.commit(None, piece).bytes());
        }
        wait_for(&s, "echo", |s| s.screen_text().contains("got:สวัสดี ที่นี่|"));
        let frame = s.with_term(|t| Frame::build(t, &Palette::dark(), false));
        let line = (0..frame.rows)
            .map(|i| frame.line_text(i))
            .find(|l| l.starts_with("got:"))
            .unwrap();
        assert_eq!(line, "got:สวัสดี ที่นี่|");
        let run = frame
            .lines
            .iter()
            .flatten()
            .find(|r| r.text.starts_with("got:"))
            .unwrap();
        // got: (4) + สวัสดี (4) + space (1) + ที่นี่ (2) + | (1)
        assert_eq!(run.cells, 12);
        s.input(b"\r".to_vec());
    }

    #[test]
    fn resize_reaches_the_pty() {
        let dir = tempfile::tempdir().unwrap();
        let s = TerminalSession::spawn(
            spec(&["/bin/sh", "-c", "read x; stty size"], dir.path()),
            Palette::dark(),
            noop(),
        )
        .unwrap();
        assert!(s.resize(100, 30, 8, 16));
        assert!(!s.resize(100, 30, 8, 16));
        assert_eq!(s.size(), (100, 30));
        s.input(b"\r".to_vec());
        wait_for(&s, "stty size", |s| s.screen_text().contains("30 100"));
        let cols = s.with_term(|t| t.grid().columns());
        assert_eq!(cols, 100);
    }

    #[test]
    fn bell_title_and_terminal_replies() {
        let dir = tempfile::tempdir().unwrap();
        // Ask for the cursor position (DSR 6); the terminal answers through
        // the PTY, which `read` then prints.
        let s = TerminalSession::spawn(
            spec(
                &[
                    "/bin/sh",
                    "-c",
                    "printf '\\033]0;my title\\007\\007'; stty -icanon -echo; printf '\\033[6n'; \
                     dd bs=1 count=6 2>/dev/null | od -c | head -1",
                ],
                dir.path(),
            ),
            Palette::dark(),
            noop(),
        )
        .unwrap();
        wait_for(&s, "exit", |s| s.exit().is_some());
        wait_for(&s, "reply", |s| s.screen_text().contains("033"));
        assert!(s.bell());
        s.clear_bell();
        assert!(!s.bell());
        assert_eq!(s.title().as_deref(), Some("my title"));
        assert!(
            s.screen_text().contains("[   1   ;   1   R"),
            "{}",
            s.screen_text()
        );
    }

    #[test]
    fn dropping_the_session_hangs_up_the_child() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("alive");
        let script = format!(
            "trap 'echo hup > {m}.hup; exit 0' HUP; echo $$ > {m}; while :; do sleep 0.05; done",
            m = marker.display()
        );
        let s = TerminalSession::spawn(
            spec(&["/bin/sh", "-c", &script], dir.path()),
            Palette::dark(),
            noop(),
        )
        .unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while !marker.exists() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        let pid = std::fs::read_to_string(&marker).unwrap().trim().to_string();
        drop(s);
        let gone = || {
            !std::process::Command::new("kill")
                .args(["-0", &pid])
                .status()
                .unwrap()
                .success()
        };
        let deadline = Instant::now() + Duration::from_secs(10);
        while !gone() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(gone(), "child {pid} still running");
    }
}
