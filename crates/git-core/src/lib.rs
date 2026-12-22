//! Git engine for fuji. No UI types in here.
//!
//! Every operation drives the system `git` binary, the same way the terminal
//! does, so hooks, SSH, credential helpers, LFS and signing behave exactly as
//! the user expects. Reads are parsed from stable porcelain / `-z` formats.
//!
//! All functions are blocking; the app calls them from a background executor.

pub mod cli;
pub mod error;
pub mod identity;
pub mod repo;
pub mod tool_config;
pub mod tools;
pub mod types;

// Reads
pub mod blame;
pub mod diff;
pub mod difftastic;
pub mod discover;
pub mod graph;
pub mod hidden;
pub mod history;
pub mod log;
pub mod no_index;
pub mod refs;
pub mod signature;
pub mod status;

// Writes
pub mod branch;
pub mod commit;
pub mod conflict;
pub mod ops;
pub mod rebase;
pub mod stage;
pub mod stash;

// Remotes, worktrees, safety
pub mod askpass;
pub mod lfs;
pub mod local_ipc;
pub mod remote;
pub mod run_config;
pub mod undo;
pub mod worktree;

// The worktree board
pub mod board;
pub mod board_agent;
pub mod board_mcp;
pub mod board_store;
pub mod board_view;
pub mod cleanup;

#[cfg(test)]
pub mod testutil;

pub use error::{Error, Result};
pub use repo::Repo;
pub use types::*;
pub use worktree::{Worktree, list_worktrees};
