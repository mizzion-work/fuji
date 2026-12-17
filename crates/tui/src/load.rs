//! Reads, run on worker threads (see [`crate::jobs::spawn`]).

use git_core::Repo;
use git_core::diff::{DiffOptions, FileDiff};
use git_core::log::{Commit, CommitDetails, LogFilter, LogOptions};
use git_core::status::StatusOptions;

use crate::jobs::{Snapshot, err_text};

pub const LOG_PAGE: usize = 400;

pub fn diff_options() -> DiffOptions {
    DiffOptions {
        // Keep a single huge file from freezing the terminal.
        max_bytes: Some(2 * 1024 * 1024),
        ..DiffOptions::default()
    }
}

pub fn snapshot(repo: &Repo) -> Result<Snapshot, String> {
    let status = git_core::status::status(repo, &StatusOptions::default()).map_err(err_text)?;
    let refs = git_core::refs::list_refs(repo).map_err(err_text)?;
    let op = git_core::ops::operation_state(repo).map_err(err_text)?;
    let stashes = git_core::stash::list(repo).map_err(err_text)?;
    let (undo, redo) = match git_core::undo::Journal::open(repo) {
        Ok(j) => (
            j.undo_label().map(str::to_string),
            j.redo_label().map(str::to_string),
        ),
        Err(_) => (None, None),
    };
    Ok(Snapshot {
        status,
        refs,
        op,
        stashes,
        undo,
        redo,
    })
}

pub fn log(repo: &Repo, skip: usize, filter: Option<&str>) -> Result<Vec<Commit>, String> {
    let filter = filter.filter(|f| !f.trim().is_empty()).map(|f| LogFilter {
        any_text: Some(f.to_string()),
        ..LogFilter::default()
    });
    let opts = LogOptions {
        limit: Some(LOG_PAGE),
        skip,
        filter,
        ..LogOptions::default()
    };
    git_core::log::log(repo, &opts).map_err(err_text)
}

pub fn commit(repo: &Repo, oid: &str) -> Result<(CommitDetails, Vec<FileDiff>), String> {
    let details = git_core::log::commit_details(repo, oid).map_err(err_text)?;
    let diff = git_core::diff::diff_commit(repo, oid, &[], &diff_options()).map_err(err_text)?;
    Ok((details, diff))
}
