//! Background work. Every git call runs on a worker thread and reports back
//! as a [`Msg`]; the UI thread only draws and handles keys.

use std::sync::Arc;
use std::sync::mpsc::{Sender, channel};

use git_core::askpass::AskpassRequest;
use git_core::diff::FileDiff;
use git_core::log::{Commit, CommitDetails};
use git_core::ops::OpState;
use git_core::refs::RefsSnapshot;
use git_core::remote::{NetOptions, NetworkErrorKind, Progress};
use git_core::stash::StashEntry;
use git_core::status::Status;
use git_core::{Repo, Worktree};
use ratatui::crossterm::event::Event;

/// Everything the header and the status/branches/stash tabs show.
#[derive(Debug, Clone)]
pub struct Snapshot {
    pub status: Status,
    pub refs: RefsSnapshot,
    pub op: Option<OpState>,
    pub stashes: Vec<StashEntry>,
    pub undo: Option<String>,
    pub redo: Option<String>,
}

/// Which diff pane a diff belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffPane {
    Status,
    Stash,
    Branch,
    Board,
}

/// A credential prompt from git or ssh, waiting for the user.
pub struct Prompt {
    pub request: AskpassRequest,
    pub reply: Sender<Option<String>>,
}

/// What an operation was, so its failure can offer a follow-up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpTag {
    Other,
    Push,
    Pull,
}

#[derive(Debug, Clone)]
pub struct OpError {
    pub text: String,
    pub network: Option<NetworkErrorKind>,
}

impl From<git_core::Error> for OpError {
    fn from(e: git_core::Error) -> Self {
        let text = match &e {
            git_core::Error::Git { stderr, stdout, .. } => {
                let s = stderr.trim();
                if s.is_empty() {
                    stdout.trim().to_string()
                } else {
                    s.to_string()
                }
            }
            other => other.to_string(),
        };
        Self {
            text,
            network: None,
        }
    }
}

impl From<git_core::remote::NetworkError> for OpError {
    fn from(e: git_core::remote::NetworkError) -> Self {
        Self {
            text: e.stderr.trim().to_string(),
            network: Some(e.kind),
        }
    }
}

impl From<String> for OpError {
    fn from(text: String) -> Self {
        Self {
            text,
            network: None,
        }
    }
}

/// What an operation ended with: a short line for the status bar, and
/// whether it stopped on conflicts (then the status tab is opened).
#[derive(Debug, Clone, Default)]
pub struct OpOk {
    pub message: String,
    pub conflicts: bool,
}

impl OpOk {
    pub fn msg(m: impl Into<String>) -> Self {
        Self {
            message: m.into(),
            conflicts: false,
        }
    }
}

pub type OpResult = Result<OpOk, OpError>;

pub enum Msg {
    Input(Event),
    Snapshot {
        epoch: u64,
        result: Result<Snapshot, String>,
    },
    Log {
        seq: u64,
        append: bool,
        result: Result<Vec<Commit>, String>,
    },
    Details {
        seq: u64,
        result: Result<(CommitDetails, Vec<FileDiff>), String>,
    },
    Diff {
        pane: DiffPane,
        seq: u64,
        keep_position: bool,
        result: Result<Vec<FileDiff>, String>,
    },
    Worktrees(Result<Vec<Worktree>, String>),
    Board(Result<crate::board::Loaded, String>),
    BoardData(Result<(git_core::board_store::BoardData, Option<std::time::SystemTime>), String>),
    Progress(String),
    OpDone {
        label: String,
        tag: OpTag,
        result: OpResult,
    },
    Prompt(Prompt),
}

/// What an operation gets to work with.
pub struct OpCtx {
    pub repo: Repo,
    pub net: Arc<NetOptions>,
    tx: Sender<Msg>,
}

impl OpCtx {
    pub fn new(repo: Repo, net: Arc<NetOptions>, tx: Sender<Msg>) -> Self {
        Self { repo, net, tx }
    }

    /// A progress callback for network operations.
    pub fn progress(&self) -> impl FnMut(Progress) + use<> {
        let tx = self.tx.clone();
        move |p: Progress| {
            let text = match p.percent {
                Some(n) => format!("{} {n}%", p.phase),
                None => p.raw.trim().to_string(),
            };
            let _ = tx.send(Msg::Progress(text));
        }
    }
}

/// Runs `f` on a new thread and sends its message back.
pub fn spawn(tx: &Sender<Msg>, f: impl FnOnce() -> Msg + Send + 'static) {
    let tx = tx.clone();
    std::thread::spawn(move || {
        let _ = tx.send(f());
    });
}

/// Builds the askpass handler: forwards each prompt to the UI and waits.
pub fn askpass_handler(tx: Sender<Msg>) -> git_core::askpass::AskpassHandler {
    let tx = std::sync::Mutex::new(tx);
    Arc::new(move |request: AskpassRequest| {
        let (rtx, rrx) = channel();
        let sent = tx
            .lock()
            .map(|t| {
                t.send(Msg::Prompt(Prompt {
                    request,
                    reply: rtx,
                }))
                .is_ok()
            })
            .unwrap_or(false);
        if !sent {
            return None;
        }
        rrx.recv().ok().flatten()
    })
}

/// Error text of any git-core error, for display.
pub fn err_text(e: impl Into<OpError>) -> String {
    e.into().text
}
