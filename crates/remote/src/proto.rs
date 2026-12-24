//! What Fuji and the phone say to each other.
//!
//! Each request is one bidirectional QUIC stream: the phone writes one
//! [`Request`] frame, Fuji answers with one [`Response`] frame and closes
//! the stream. [`Request::Subscribe`] is the exception: Fuji keeps the
//! stream open and writes a [`Response::Event`] frame whenever something
//! changes. So is [`Request::TerminalAttach`]: after [`Response::Ok`] Fuji
//! writes [`TerminalEvent`] frames and the phone writes [`TerminalInput`]
//! frames until either side closes the stream.
//!
//! Frames are JSON with a 4-byte big-endian length in front ([`encode`],
//! [`decode_len`]). JSON keeps the protocol readable from TSX on the phone
//! and in logs; diffs are the only large thing and are capped.

use serde::{Deserialize, Serialize};

/// ALPN of the paired connection.
pub const ALPN: &[u8] = b"fuji/remote/1";
/// ALPN of a pairing attempt (only answered while Fuji shows a pairing code).
pub const PAIR_ALPN: &[u8] = b"fuji/pair/1";
/// Bumped when a change breaks older phones or Macs.
pub const PROTOCOL: u32 = 1;
/// Largest frame either side accepts.
pub const MAX_FRAME: usize = 16 * 1024 * 1024;

/// A board state, as on the desktop board. Glyphs and labels come with it
/// so the phone never relies on colour alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    NeedsInput,
    InReview,
    Approved,
    ChangesRequested,
    InProgress,
    NoChanges,
}

impl State {
    pub fn glyph(self) -> &'static str {
        match self {
            State::NeedsInput => "?",
            State::InReview => "◉",
            State::Approved => "✓",
            State::ChangesRequested => "↺",
            State::InProgress => "◐",
            State::NoChanges => "○",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            State::NeedsInput => "Needs input",
            State::InReview => "In review",
            State::Approved => "Approved",
            State::ChangesRequested => "Changes requested",
            State::InProgress => "In progress",
            State::NoChanges => "No changes",
        }
    }

    /// Something the person has to do: answer, or review.
    pub fn needs_you(self) -> bool {
        matches!(self, State::NeedsInput | State::InReview)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    Approved,
    ChangesRequested,
}

/// Which file version a line number counts in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Side {
    Old,
    New,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Author {
    You,
    Agent,
}

/// Where Fuji should send "something needs you" pings for this phone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PushTarget {
    /// Base URL of the push relay (`https://…`, no trailing slash).
    pub relay: String,
    /// The opaque handle the relay gave the phone for its device token.
    /// Fuji can't read the token from it.
    pub handle: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Request {
    /// First request on every connection.
    Hello {
        protocol: u32,
        device: String,
        app_version: String,
    },
    /// Every repository Fuji shares and its worktrees (landed records left out).
    Overview,
    /// One worktree: the agent's report, the question and answers, comments, commits.
    Item {
        repo: String,
        key: String,
    },
    /// The worktree's committed changes against the base. `path` limits it to one file.
    Diff {
        repo: String,
        key: String,
        #[serde(default)]
        path: Option<String>,
    },
    /// Answer the agent's `blocked` question.
    Answer {
        repo: String,
        key: String,
        body: String,
    },
    /// A comment on one line of the diff. `head` is the commit the phone was
    /// looking at; Fuji refuses it when the branch moved since.
    Comment {
        repo: String,
        key: String,
        path: String,
        side: Side,
        line: u32,
        body: String,
        head: String,
    },
    Reply {
        repo: String,
        key: String,
        id: u64,
        body: String,
    },
    Resolve {
        repo: String,
        key: String,
        id: u64,
        resolved: bool,
    },
    /// Approve or request changes for `head`; `None` clears the verdict.
    Review {
        repo: String,
        key: String,
        verdict: Option<Verdict>,
        head: String,
    },
    MarkRead {
        repo: String,
        key: String,
    },
    /// Set or clear where Fuji sends push pings for this phone.
    SetPush {
        target: Option<PushTarget>,
    },
    /// Keep the stream open and send [`Event`]s (board events only: phones
    /// from before [`Event::Agent`]).
    Subscribe,
    /// [`Request::Subscribe`], with [`Event::Agent`] too when `agents`.
    /// Fuji answers it when [`Hello::features`] has [`FEATURE_AGENT_EVENTS`].
    Events {
        #[serde(default)]
        agents: bool,
    },
    /// The terminals this phone can attach to. Fuji answers it, and the
    /// other terminal requests, when [`Hello::features`] has
    /// [`FEATURE_TERMINAL`].
    Terminals,
    /// Start a shell on the computer: in the worktree `key` of `repo`, in
    /// `repo`'s main folder, or in the home folder. Answered with
    /// [`Response::Created`].
    TerminalOpen {
        #[serde(default)]
        repo: Option<String>,
        #[serde(default)]
        key: Option<String>,
        /// Made up by the phone for each shell it asks for: the same request
        /// sent twice (the answer got lost) opens one shell.
        token: String,
        cols: u16,
        rows: u16,
    },
    /// Show terminal `id` at this size and type into it, on this stream.
    TerminalAttach {
        id: u64,
        cols: u16,
        rows: u16,
    },
    /// End a shell a phone opened (the terminals of Fuji's own tabs are
    /// closed on the computer).
    TerminalClose {
        id: u64,
    },
    /// Forget this phone (it unpairs itself).
    Unpair,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Response {
    Ok,
    Error {
        message: String,
    },
    Hello(Hello),
    Overview(Overview),
    Item(Box<ItemDetail>),
    Diff(DiffView),
    Event(Event),
    /// The phone's comment was saved, or its shell started, with this id.
    Created {
        id: u64,
    },
    Terminals(TerminalsView),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hello {
    pub protocol: u32,
    /// The computer's name, as the phone lists it.
    pub computer: String,
    pub fuji_version: String,
    /// What this Fuji offers beyond protocol 1 (older phones ignore it).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub features: Vec<String>,
}

/// [`Hello::features`]: Fuji answers [`Request::Events`] and sends
/// [`Event::Agent`].
pub const FEATURE_AGENT_EVENTS: &str = "agent_events";

/// [`Hello::features`]: Fuji knows the terminal requests. Whether it allows
/// them is [`TerminalsView::allowed`].
pub const FEATURE_TERMINAL: &str = "terminal";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalsView {
    /// Settings ▸ Mobile ▸ Terminal on the computer. While it's off the list
    /// is empty and every other terminal request is refused.
    pub allowed: bool,
    pub terminals: Vec<TerminalInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalInfo {
    /// Never reused, also not after Fuji restarts. Below 2^53, so it is
    /// exact as a JavaScript number.
    pub id: u64,
    /// "Shell", "Claude Code".
    pub name: String,
    /// The repository and branch, or the folder, for people.
    pub place: String,
    /// Its status as Fuji shows it: a glyph and a word.
    pub glyph: String,
    pub label: String,
    /// An agent runs in it.
    pub agent: bool,
    /// Opened from a phone (else one of Fuji's own tabs).
    pub phone: bool,
}

/// What Fuji writes on an attached terminal's stream. The text is what a
/// terminal emulator takes, always whole escape sequences and characters.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TerminalEvent {
    /// Everything on the terminal now, scrollback included: clear and show
    /// this. Sent first, and again when the phone fell too far behind.
    Screen { data: String },
    /// New output.
    Output { data: String },
    /// The program ended; `label` says how ("exited 0").
    Exited { label: String },
    /// The terminal is gone or this phone may not use it any more. Last.
    Ended { message: String },
    /// From a newer Fuji.
    #[serde(other)]
    Unknown,
}

/// What the phone writes on an attached terminal's stream.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TerminalInput {
    /// Typed or pasted, as a terminal sends it.
    Data { data: String },
    Resize { cols: u16, rows: u16 },
    /// From a newer phone.
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Event {
    /// Something in `repo` changed: fetch the overview again.
    Changed { repo: String },
    /// A worktree started needing you (an agent asked, or work is ready for review).
    Attention {
        repo: String,
        key: String,
        state: State,
        title: String,
    },
    /// An agent in one of Fuji's terminals or its agent chat asks for
    /// something (`needs_you`) or finished its turn. Sent only on
    /// [`Request::Events`] with `agents`.
    Agent {
        /// The repository's id, when Fuji shares it.
        repo: String,
        /// The board key (branch) of the worktree it works in, if any.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        key: Option<String>,
        /// Its name ("Claude Code").
        agent: String,
        /// The repository and branch or folder, for people.
        place: String,
        needs_you: bool,
        /// What it asks or said, first line.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        text: Option<String>,
    },
    /// An event this build doesn't know (from a newer Fuji).
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Overview {
    pub computer: String,
    pub repos: Vec<RepoSummary>,
    /// Unix seconds when Fuji built it.
    pub at: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RepoSummary {
    /// Stable id of the repository on this computer (never a path).
    pub id: String,
    /// The repository folder's name.
    pub name: String,
    pub base: String,
    pub items: Vec<ItemSummary>,
    /// Set when Fuji couldn't read the board.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ItemSummary {
    /// The board key (the branch).
    pub key: String,
    pub title: String,
    pub state: State,
    pub glyph: String,
    pub label: String,
    /// The question, when the agent is blocked and nobody answered yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub question: Option<String>,
    /// The agent's last summary (first lines).
    #[serde(default)]
    pub summary: String,
    /// The agent's name from its last report.
    #[serde(default)]
    pub agent: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assignee: Option<String>,
    /// `none`, `urgent`, `high`, `medium`, `low`.
    pub priority: String,
    #[serde(default)]
    pub labels: Vec<String>,
    pub head: String,
    pub ahead: usize,
    pub behind: usize,
    pub files: usize,
    pub insertions: usize,
    pub deletions: usize,
    pub open_comments: usize,
    /// Files that would conflict with the base.
    pub conflicts: usize,
    /// Uncommitted paths in the worktree.
    pub dirty: usize,
    pub unread: bool,
    /// Unix seconds of the last commit or report.
    pub updated: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ItemDetail {
    pub repo: String,
    pub base: String,
    pub item: ItemSummary,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub report: Option<Report>,
    /// Answers to the current question (empty unless the agent is blocked).
    #[serde(default)]
    pub answers: Vec<AnswerView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review: Option<ReviewView>,
    pub comments: Vec<CommentView>,
    pub commits: Vec<CommitView>,
    /// Newest last, at most 30.
    pub activity: Vec<ActivityView>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Report {
    /// `working`, `blocked`, `ready_for_review`.
    pub state: String,
    pub title: String,
    pub summary: String,
    pub agent: String,
    pub at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnswerView {
    pub body: String,
    pub at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub via: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewView {
    pub verdict: Verdict,
    pub head: String,
    /// The verdict is for the current head (a new commit makes it stale).
    pub current: bool,
    pub at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommentView {
    pub id: u64,
    pub path: String,
    pub side: Side,
    pub line: u32,
    pub body: String,
    pub code: String,
    pub author: Author,
    pub at: i64,
    pub resolved: bool,
    /// Written on an earlier commit than the current head.
    pub outdated: bool,
    pub replies: Vec<ReplyView>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplyView {
    pub author: Author,
    pub body: String,
    pub at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommitView {
    pub oid: String,
    pub subject: String,
    pub author: String,
    pub time: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActivityView {
    pub at: i64,
    pub author: Author,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DiffView {
    pub base: String,
    pub merge_base: String,
    pub head: String,
    pub files: Vec<FileView>,
    /// Some hunks were left out to stay under the size limit; ask for one
    /// `path` to see the rest.
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FileView {
    pub path: String,
    /// Set for renames and copies.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_path: Option<String>,
    /// `added`, `deleted`, `modified`, `renamed`, `copied`, `type_changed`.
    pub change: String,
    pub binary: bool,
    pub additions: usize,
    pub deletions: usize,
    pub hunks: Vec<HunkView>,
    /// The hunks of this file were left out (too large, or over the limit).
    pub omitted: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HunkView {
    /// `@@ -1,3 +1,4 @@ fn main`.
    pub header: String,
    pub lines: Vec<LineView>,
}

/// One diff line, kept short because diffs are the largest thing sent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LineView {
    /// ` ` context, `+` added, `-` removed.
    pub k: char,
    /// Old line number (context and removed lines).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub o: Option<u32>,
    /// New line number (context and added lines).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub n: Option<u32>,
    pub t: String,
}

/// What a pairing attempt sends after opening its stream.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairRequest {
    pub protocol: u32,
    /// The one-time secret from the QR code, base32.
    pub secret: String,
    /// The phone's name, shown in Fuji's list of paired phones.
    pub device: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum PairResponse {
    Paired { computer: String },
    Refused { message: String },
}

/// A frame: 4-byte big-endian length, then JSON.
pub fn encode<T: Serialize>(value: &T) -> Result<Vec<u8>, crate::Error> {
    let body = serde_json::to_vec(value)?;
    if body.len() > MAX_FRAME {
        return Err(crate::Error::TooLarge(body.len()));
    }
    let mut out = Vec::with_capacity(body.len() + 4);
    out.extend_from_slice(&(body.len() as u32).to_be_bytes());
    out.extend_from_slice(&body);
    Ok(out)
}

/// The body length from a frame's first 4 bytes.
pub fn decode_len(head: [u8; 4]) -> Result<usize, crate::Error> {
    let n = u32::from_be_bytes(head) as usize;
    if n > MAX_FRAME {
        return Err(crate::Error::TooLarge(n));
    }
    Ok(n)
}

pub fn decode<T: for<'de> Deserialize<'de>>(body: &[u8]) -> Result<T, crate::Error> {
    Ok(serde_json::from_slice(body)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn newer_and_older_messages_still_read() {
        // A Fuji from before `features` (older phones ignore the field).
        let h: Hello =
            serde_json::from_str(r#"{"protocol":1,"computer":"Mac","fuji_version":"2.1.2"}"#)
                .unwrap();
        assert!(h.features.is_empty());
        // An event kind this build doesn't know.
        let e: Event = serde_json::from_str(r#"{"kind":"from_the_future","x":1}"#).unwrap();
        assert_eq!(e, Event::Unknown);
        let e: Event = serde_json::from_str(
            r#"{"kind":"agent","repo":"r","agent":"Codex","place":"p","needs_you":false}"#,
        )
        .unwrap();
        assert!(matches!(e, Event::Agent { needs_you: false, key: None, text: None, .. }));
        let r: Request = serde_json::from_str(r#"{"type":"events","agents":true}"#).unwrap();
        assert_eq!(r, Request::Events { agents: true });
        let t: TerminalEvent = serde_json::from_str(r#"{"kind":"later","x":1}"#).unwrap();
        assert_eq!(t, TerminalEvent::Unknown);
        let t: TerminalInput = serde_json::from_str(r#"{"kind":"later","x":1}"#).unwrap();
        assert_eq!(t, TerminalInput::Unknown);
    }

    #[test]
    fn terminal_messages_have_the_shape_the_phone_reads() {
        let e = TerminalEvent::Output {
            data: "\u{1b}[31mที่นี่\r\n".into(),
        };
        let v = serde_json::to_value(&e).unwrap();
        assert_eq!(v["kind"], "output");
        assert_eq!(v["data"], "\u{1b}[31mที่นี่\r\n");
        let r: Request =
            serde_json::from_str(r#"{"type":"terminal_open","token":"t","cols":40,"rows":20}"#)
                .unwrap();
        assert_eq!(
            r,
            Request::TerminalOpen {
                repo: None,
                key: None,
                token: "t".into(),
                cols: 40,
                rows: 20
            }
        );
        let v = serde_json::to_value(Response::Terminals(TerminalsView {
            allowed: false,
            terminals: vec![],
        }))
        .unwrap();
        assert_eq!(
            v,
            serde_json::json!({"type": "terminals", "allowed": false, "terminals": []})
        );
    }

    #[test]
    fn frames_round_trip() {
        let req = Request::Comment {
            repo: "r".into(),
            key: "agent/x".into(),
            path: "src/a.rs".into(),
            side: Side::New,
            line: 3,
            body: "why?".into(),
            head: "abc".into(),
        };
        let bytes = encode(&req).unwrap();
        let n = decode_len(bytes[..4].try_into().unwrap()).unwrap();
        assert_eq!(n, bytes.len() - 4);
        let back: Request = decode(&bytes[4..]).unwrap();
        assert_eq!(back, req);
        let json = String::from_utf8(bytes[4..].to_vec()).unwrap();
        assert!(json.contains(r#""type":"comment""#), "{json}");
        assert!(json.contains(r#""side":"new""#), "{json}");
    }

    #[test]
    fn oversized_frames_are_refused() {
        assert!(decode_len((MAX_FRAME as u32 + 1).to_be_bytes()).is_err());
    }

    #[test]
    fn states_have_glyphs_and_labels() {
        for s in [
            State::NeedsInput,
            State::InReview,
            State::Approved,
            State::ChangesRequested,
            State::InProgress,
            State::NoChanges,
        ] {
            assert!(!s.glyph().is_empty() && !s.label().is_empty());
        }
        assert!(State::NeedsInput.needs_you() && State::InReview.needs_you());
        assert!(!State::Approved.needs_you());
    }

    #[test]
    fn diff_lines_are_compact() {
        let l = LineView {
            k: '+',
            o: None,
            n: Some(4),
            t: "x".into(),
        };
        assert_eq!(
            serde_json::to_string(&l).unwrap(),
            r#"{"k":"+","n":4,"t":"x"}"#
        );
    }
}
