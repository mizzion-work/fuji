//! What an agent in a terminal tab says about itself: working, needs you,
//! finished.
//!
//! Two sources, both scoped to fuji's own tabs:
//!
//! * **Claude Code hooks.** An agent tab started from a launcher whose
//!   program is `claude` gets `--settings <fuji's hooks file>`. The hooks
//!   run a small script that appends `working` / `needs` / `finished` to the
//!   file named by `FUJI_AGENT_EVENTS`; fuji sets that variable only for its
//!   own agent tabs, so outside fuji the script does nothing. The user's own
//!   Claude Code settings are not touched.
//! * **Terminal notifications.** `OSC 9` and `OSC 777;notify` sequences
//!   (Codex sends them when started with the `-c tui.notification…`
//!   options fuji adds; other tools send them on their own). The text
//!   decides whether it is a question or a finished turn.

use std::path::{Path, PathBuf};

/// One thing an agent said.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentSignal {
    /// It started (again) on a prompt.
    Working,
    /// It waits for an answer or a permission.
    NeedsYou(Option<String>),
    /// It finished its turn.
    Finished(Option<String>),
}

/// The agent's conversation id in a `session <id>` line of the events
/// file (Claude Code's `session_id`, recorded by the hook script).
pub fn parse_session_line(line: &str) -> Option<String> {
    let id = line.trim().strip_prefix("session ")?.trim();
    let ok = !id.is_empty()
        && id.len() <= 128
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    ok.then(|| id.to_string())
}

/// The agent's session log in a `transcript <path>` line (Claude Code's
/// `transcript_path`, recorded by the hook script, JSON escapes and all).
pub fn parse_transcript_line(line: &str) -> Option<PathBuf> {
    let raw = line
        .trim_end_matches(['\n', '\r'])
        .strip_prefix("transcript ")?;
    let mut path = String::new();
    let mut chars = raw.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('\\') => path.push('\\'),
                Some('/') => path.push('/'),
                // Other escapes don't occur in a path fuji can use.
                _ => return None,
            }
        } else {
            path.push(c);
        }
    }
    let path = PathBuf::from(path);
    (path.is_absolute() && path.extension().is_some_and(|e| e == "jsonl")).then_some(path)
}

/// A line of the events file.
pub fn parse_event_line(line: &str) -> Option<AgentSignal> {
    match line.trim() {
        "working" => Some(AgentSignal::Working),
        "needs" => Some(AgentSignal::NeedsYou(None)),
        "finished" => Some(AgentSignal::Finished(None)),
        _ => None,
    }
}

/// The text of a terminal notification as a signal.
pub fn classify_note(text: &str) -> AgentSignal {
    let lower = text.to_lowercase();
    let asks = [
        "approv",
        "permission",
        "needs your",
        "need your",
        "waiting for",
        "input",
        "confirm",
        "allow",
    ];
    let text = Some(text.trim().to_string()).filter(|t| !t.is_empty());
    if asks.iter().any(|w| lower.contains(w)) {
        AgentSignal::NeedsYou(text)
    } else {
        AgentSignal::Finished(text)
    }
}

/// Finds `OSC 9;…` and `OSC 777;notify;…` notifications in a byte stream
/// that arrives in pieces. `OSC 9;4;…` (progress) is ignored.
#[derive(Debug, Default)]
pub struct OscScanner {
    state: ScanState,
    buf: Vec<u8>,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum ScanState {
    #[default]
    Ground,
    Esc,
    Osc,
    OscEsc,
}

/// Longest OSC body kept; longer ones are dropped.
const MAX_OSC: usize = 4096;

impl OscScanner {
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<String> {
        let mut out = Vec::new();
        for &b in bytes {
            self.state = match (self.state, b) {
                (ScanState::Ground, 0x1b) => ScanState::Esc,
                (ScanState::Ground, _) => ScanState::Ground,
                (ScanState::Esc, b']') => {
                    self.buf.clear();
                    ScanState::Osc
                }
                (ScanState::Esc, 0x1b) => ScanState::Esc,
                (ScanState::Esc, _) => ScanState::Ground,
                (ScanState::Osc, 0x07) => {
                    out.extend(self.finish());
                    ScanState::Ground
                }
                (ScanState::Osc, 0x1b) => ScanState::OscEsc,
                (ScanState::Osc, b) => {
                    if self.buf.len() < MAX_OSC {
                        self.buf.push(b);
                    }
                    ScanState::Osc
                }
                (ScanState::OscEsc, b'\\') => {
                    out.extend(self.finish());
                    ScanState::Ground
                }
                // ESC that does not end the OSC starts a new sequence.
                (ScanState::OscEsc, b']') => {
                    self.buf.clear();
                    ScanState::Osc
                }
                (ScanState::OscEsc, _) => ScanState::Ground,
            };
        }
        out
    }

    fn finish(&mut self) -> Option<String> {
        let body = String::from_utf8_lossy(&self.buf).into_owned();
        self.buf.clear();
        if body.len() >= MAX_OSC {
            return None;
        }
        if let Some(rest) = body.strip_prefix("9;") {
            if rest.starts_with("4;") || rest.trim().is_empty() {
                return None;
            }
            return Some(rest.trim().to_string());
        }
        if let Some(rest) = body.strip_prefix("777;notify;") {
            let mut parts = rest.splitn(2, ';');
            let title = parts.next().unwrap_or("").trim();
            let text = parts.next().unwrap_or("").trim();
            let joined = match (title.is_empty(), text.is_empty()) {
                (false, false) => format!("{title}: {text}"),
                (false, true) => title.to_string(),
                (true, false) => text.to_string(),
                (true, true) => return None,
            };
            return Some(joined);
        }
        None
    }
}

/// Which agent a launcher command starts, by its program's name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KnownAgent {
    ClaudeCode,
    Codex,
}

fn known_agent(program: &str) -> Option<KnownAgent> {
    let name = Path::new(program)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    match name.as_str() {
        "claude" => Some(KnownAgent::ClaudeCode),
        "codex" => Some(KnownAgent::Codex),
        _ => None,
    }
}

/// The command that picks a launcher's conversation back up after its tab
/// was closed: Claude Code by its conversation id (`--resume <id>`) or its
/// last one in the folder (`--continue`), Codex's and Gemini CLI's last
/// one. `None` for programs fuji knows no resume for (they start fresh).
pub fn resume_command(command: &str, session: Option<&str>) -> Option<String> {
    let trimmed = command.trim();
    let (program, rest) = match trimmed.find(char::is_whitespace) {
        Some(i) => (&trimmed[..i], &trimmed[i..]),
        None => (trimmed, ""),
    };
    let name = Path::new(program)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    match name.as_str() {
        "claude" => Some(match session {
            Some(id) => format!("{program} --resume {}{rest}", shell_quote(id)),
            None => format!("{program} --continue{rest}"),
        }),
        "codex" => Some(format!("{program}{rest} resume --last")),
        "gemini" => Some(format!("{program} --resume{rest}")),
        _ => None,
    }
}

/// `s` in single quotes for `sh`.
pub fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// `command` with the options that make Claude Code or Codex report to
/// fuji, inserted after the program name. Other commands come back as
/// they are.
pub fn with_agent_hooks(command: &str, claude_settings: &Path) -> (String, Option<KnownAgent>) {
    let trimmed = command.trim();
    let (program, rest) = match trimmed.find(char::is_whitespace) {
        Some(i) => (&trimmed[..i], &trimmed[i..]),
        None => (trimmed, ""),
    };
    let Some(agent) = known_agent(program) else {
        return (command.to_string(), None);
    };
    let extra = match agent {
        KnownAgent::ClaudeCode => format!(
            "--settings {}",
            shell_quote(&claude_settings.display().to_string())
        ),
        KnownAgent::Codex => "-c tui.notifications=true -c tui.notification_method=osc9 \
             -c tui.notification_condition=always"
            .to_string(),
    };
    (format!("{program} {extra}{rest}"), Some(agent))
}

/// The script the hooks run: appends the conversation id Claude Code
/// passes on stdin (`session <id>`, so the tab can be resumed later), its
/// session log (`transcript <path>`, for the tokens it used) and its first
/// argument to `$FUJI_AGENT_EVENTS`, and does nothing when that is unset.
const EVENT_SCRIPT: &str = "#!/bin/sh\n\
# fuji: tells a fuji terminal tab what its agent is doing.\n\
# Does nothing outside fuji (FUJI_AGENT_EVENTS is unset there).\n\
[ -n \"$FUJI_AGENT_EVENTS\" ] || exit 0\n\
sid=''\n\
input=''\n\
[ -t 0 ] || input=$(head -c 65536 | tr -d '\\n')\n\
sid=$(printf '%s' \"$input\" | sed -n 's/.*\"session_id\"[[:space:]]*:[[:space:]]*\"\\([0-9A-Za-z_-]*\\)\".*/\\1/p')\n\
log=$(printf '%s' \"$input\" | sed -n 's/.*\"transcript_path\"[[:space:]]*:[[:space:]]*\"\\([^\"]*\\)\".*/\\1/p')\n\
[ -n \"$sid\" ] && printf 'session %s\\n' \"$sid\" >> \"$FUJI_AGENT_EVENTS\"\n\
[ -n \"$log\" ] && printf 'transcript %s\\n' \"$log\" >> \"$FUJI_AGENT_EVENTS\"\n\
printf '%s\\n' \"$1\" >> \"$FUJI_AGENT_EVENTS\"\n";

/// Claude Code settings with fuji's hooks (merged with the user's own
/// settings by Claude Code; nothing of theirs is replaced).
pub fn claude_settings_json(script: &Path) -> String {
    // Claude Code on Windows runs hooks in Git Bash, which takes `C:/…`.
    let path = script.display().to_string();
    let path = if cfg!(windows) {
        path.replace('\\', "/")
    } else {
        path
    };
    let cmd = |event: &str| format!("sh {} {event}", shell_quote(&path));
    let hook = |event: &str| serde_json::json!([{ "hooks": [{ "type": "command", "command": cmd(event) }] }]);
    let v = serde_json::json!({
        "hooks": {
            "UserPromptSubmit": hook("working"),
            // Each tool step: working again after an answered question,
            // and progress while a turn runs.
            "PreToolUse": hook("working"),
            "Notification": hook("needs"),
            "Stop": hook("finished"),
        }
    });
    serde_json::to_string_pretty(&v).unwrap_or_default()
}

/// Writes the script and Claude Code settings into `dir` (when they
/// differ) and returns the settings path.
pub fn ensure_hook_files(dir: &Path) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let script = dir.join("agent-event.sh");
    let settings = dir.join("claude-settings.json");
    let write_if_changed = |path: &Path, text: &str| -> std::io::Result<()> {
        if std::fs::read_to_string(path).ok().as_deref() != Some(text) {
            std::fs::write(path, text)?;
        }
        Ok(())
    };
    write_if_changed(&script, EVENT_SCRIPT)?;
    write_if_changed(&settings, &claude_settings_json(&script))?;
    Ok(settings)
}

/// `<config dir>/fuji/agent-hooks`.
pub fn hooks_dir() -> Option<PathBuf> {
    git_core::board_agent::config_dir().map(|d| d.join("fuji").join("agent-hooks"))
}

/// A fresh events file for one tab, under the temp folder.
pub fn new_events_file(tab: u64) -> std::io::Result<PathBuf> {
    let dir = std::env::temp_dir().join("fuji-agents");
    std::fs::create_dir_all(&dir)?;
    let path = dir.join(format!("{}-{tab}.events", std::process::id()));
    std::fs::write(&path, "")?;
    Ok(path)
}

/// Reads what was appended to an events file since `offset`.
#[derive(Debug)]
pub struct EventsFile {
    pub path: PathBuf,
    offset: u64,
    /// The agent's conversation id, as last reported.
    pub session: Option<String>,
    /// Its session log, as last reported.
    pub transcript: Option<PathBuf>,
}

impl EventsFile {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            offset: 0,
            session: None,
            transcript: None,
        }
    }

    pub fn poll(&mut self) -> Vec<AgentSignal> {
        use std::io::{Read as _, Seek as _, SeekFrom};
        let Ok(mut f) = std::fs::File::open(&self.path) else {
            return Vec::new();
        };
        if f.seek(SeekFrom::Start(self.offset)).is_err() {
            return Vec::new();
        }
        let mut text = String::new();
        if f.read_to_string(&mut text).is_err() {
            return Vec::new();
        }
        // Only whole lines; a partial last line waits for the next poll.
        let complete = text.rfind('\n').map(|i| i + 1).unwrap_or(0);
        self.offset += complete as u64;
        let mut out = Vec::new();
        for line in text[..complete].lines() {
            if let Some(id) = parse_session_line(line) {
                self.session = Some(id);
            } else if let Some(path) = parse_transcript_line(line) {
                self.transcript = Some(path);
            } else if let Some(signal) = parse_event_line(line) {
                out.push(signal);
            }
        }
        out
    }
}

impl Drop for EventsFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_lines() {
        assert_eq!(
            parse_session_line("session 1b2c-33_x"),
            Some("1b2c-33_x".into())
        );
        assert_eq!(parse_session_line("session "), None);
        assert_eq!(parse_session_line("session a;rm -rf"), None);
        assert_eq!(parse_session_line("working"), None);
    }

    #[test]
    fn transcript_lines() {
        if cfg!(unix) {
            assert_eq!(
                parse_transcript_line("transcript /h/a b/x.jsonl\n"),
                Some(PathBuf::from("/h/a b/x.jsonl"))
            );
        }
        assert_eq!(parse_transcript_line("transcript x.jsonl"), None);
        assert_eq!(parse_transcript_line("transcript /etc/passwd"), None);
        assert_eq!(parse_transcript_line("transcript /a\\u0041.jsonl"), None);
        if cfg!(windows) {
            assert_eq!(
                parse_transcript_line(r"transcript C:\\Users\\m\\s.jsonl"),
                Some(PathBuf::from(r"C:\Users\m\s.jsonl"))
            );
        }
    }

    #[test]
    fn resume_commands() {
        assert_eq!(
            resume_command("claude", Some("abc-1")).as_deref(),
            Some("claude --resume 'abc-1'")
        );
        assert_eq!(
            resume_command("claude --model opus", None).as_deref(),
            Some("claude --continue --model opus")
        );
        assert_eq!(
            resume_command("/usr/local/bin/codex", None).as_deref(),
            Some("/usr/local/bin/codex resume --last")
        );
        assert_eq!(
            resume_command("gemini", Some("x")).as_deref(),
            Some("gemini --resume")
        );
        assert_eq!(resume_command("aider --yes", None), None);
    }

    /// The hook script records Claude Code's session id from stdin, then
    /// the event.
    #[cfg(unix)]
    #[test]
    fn hook_script_records_the_session() {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("s.sh");
        std::fs::write(&script, EVENT_SCRIPT).unwrap();
        let events = dir.path().join("e.events");
        std::fs::write(&events, "").unwrap();
        let mut child = std::process::Command::new("sh")
            .arg(&script)
            .arg("working")
            .env("FUJI_AGENT_EVENTS", &events)
            .stdin(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        {
            use std::io::Write as _;
            let mut stdin = child.stdin.take().unwrap();
            stdin
                .write_all(
                    b"{\"session_id\": \"5f1e-aa\",\n \"transcript_path\": \"/h/.claude/projects/-w/5f1e-aa.jsonl\",\n \"hook_event_name\":\"UserPromptSubmit\"}",
                )
                .unwrap();
        }
        assert!(child.wait().unwrap().success());
        let mut file = EventsFile::new(events.clone());
        assert_eq!(file.poll(), vec![AgentSignal::Working]);
        assert_eq!(file.session.as_deref(), Some("5f1e-aa"));
        assert_eq!(
            file.transcript.as_deref(),
            Some(Path::new("/h/.claude/projects/-w/5f1e-aa.jsonl"))
        );
        drop(file);
    }

    #[test]
    fn scans_osc_notifications_across_chunks() {
        let mut s = OscScanner::default();
        assert!(s.feed(b"hello \x1b]9;Approval requested").is_empty());
        assert_eq!(
            s.feed(b": run tests\x07 more"),
            ["Approval requested: run tests"]
        );
        assert_eq!(
            s.feed(b"\x1b]777;notify;Codex;Turn complete\x1b\\"),
            ["Codex: Turn complete"]
        );
        // Progress, titles and other OSCs are not notifications.
        assert!(
            s.feed(b"\x1b]9;4;1;50\x07\x1b]0;title\x07\x1b]2;x\x1b\\")
                .is_empty()
        );
        assert!(s.feed(b"\x1b[31mred\x1b[0m").is_empty());
    }

    #[test]
    fn classifies_signals() {
        assert_eq!(
            parse_event_line("needs\n"),
            Some(AgentSignal::NeedsYou(None))
        );
        assert_eq!(
            parse_event_line("finished"),
            Some(AgentSignal::Finished(None))
        );
        assert_eq!(parse_event_line("working"), Some(AgentSignal::Working));
        assert_eq!(parse_event_line("other"), None);
        assert!(matches!(
            classify_note("Approval requested: cargo test"),
            AgentSignal::NeedsYou(_)
        ));
        assert!(matches!(
            classify_note("Agent turn complete"),
            AgentSignal::Finished(_)
        ));
    }

    #[test]
    fn hooks_go_after_the_program_only_for_known_agents() {
        let settings = Path::new("/cfg/it's/claude-settings.json");
        let (cmd, agent) = with_agent_hooks("claude --model opus", settings);
        assert_eq!(agent, Some(KnownAgent::ClaudeCode));
        assert_eq!(
            cmd,
            r"claude --settings '/cfg/it'\''s/claude-settings.json' --model opus"
        );
        let (cmd, agent) = with_agent_hooks("/usr/local/bin/codex", settings);
        assert_eq!(agent, Some(KnownAgent::Codex));
        assert!(cmd.starts_with("/usr/local/bin/codex -c tui.notifications=true"));
        let (cmd, agent) = with_agent_hooks("aider --yes", settings);
        assert_eq!((cmd.as_str(), agent), ("aider --yes", None));
    }

    // Runs the hook script with `sh`.
    #[cfg(unix)]
    #[test]
    fn hook_files_and_events_file() {
        let dir = tempfile::tempdir().unwrap();
        let settings = ensure_hook_files(dir.path()).unwrap();
        let json: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&settings).unwrap()).unwrap();
        let stop = json["hooks"]["Stop"][0]["hooks"][0]["command"]
            .as_str()
            .unwrap();
        assert!(stop.ends_with("agent-event.sh' finished"), "{stop}");

        // The script writes only when FUJI_AGENT_EVENTS is set.
        let script = dir.path().join("agent-event.sh");
        let events = dir.path().join("tab.events");
        std::fs::write(&events, "").unwrap();
        let run = |env: Option<&Path>, arg: &str| {
            let mut c = std::process::Command::new("sh");
            c.arg(&script)
                .arg(arg)
                .env_remove("FUJI_AGENT_EVENTS")
                .stdin(std::process::Stdio::null());
            if let Some(p) = env {
                c.env("FUJI_AGENT_EVENTS", p);
            }
            assert!(c.status().unwrap().success());
        };
        run(None, "needs");
        let mut file = EventsFile::new(events.clone());
        assert!(file.poll().is_empty());
        run(Some(&events), "working");
        run(Some(&events), "needs");
        assert_eq!(
            file.poll(),
            [AgentSignal::Working, AgentSignal::NeedsYou(None)]
        );
        assert!(file.poll().is_empty());
        {
            use std::io::Write as _;
            let mut f = std::fs::OpenOptions::new()
                .append(true)
                .open(&events)
                .unwrap();
            f.write_all(b"finished\nfini").unwrap();
        }
        assert_eq!(file.poll(), [AgentSignal::Finished(None)]);
        assert!(file.poll().is_empty());
        drop(file);
        assert!(!events.exists());
    }
}
