//! Commit history: the list behind the graph, commit details and search.

use std::collections::{HashMap, HashSet};

use crate::error::{Error, Result};
use crate::repo::Repo;
use crate::types::{Oid, Signature};

/// What kind of ref a [`RefLabel`] decorates a commit with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum RefKind {
    /// `HEAD` itself (always emitted when HEAD points at the commit).
    Head,
    /// `refs/heads/*`.
    LocalBranch,
    /// `refs/remotes/*` (the `<remote>/HEAD` symref is skipped).
    RemoteBranch,
    /// `refs/tags/*`.
    Tag,
    /// An entry of the stash (`stash@{n}`).
    Stash,
}

/// A ref pointing at a commit, as shown next to it in the history list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefLabel {
    /// Kind of ref.
    pub kind: RefKind,
    /// Display name: `main`, `origin/main`, `v1.0`, `stash@{0}` or `HEAD`.
    pub name: String,
    /// Full ref name (`refs/heads/main`); `stash@{n}` for stashes, `HEAD` for HEAD.
    pub full_name: String,
    /// For a local branch: HEAD is attached to it.
    pub is_head: bool,
}

/// One commit of the history list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Commit {
    /// Commit id.
    pub oid: Oid,
    /// Parent ids, first parent first. For stash entries only the base commit
    /// is kept (the internal index/untracked commits are hidden).
    pub parents: Vec<Oid>,
    /// Author (mailmap applied).
    pub author: Signature,
    /// Committer (mailmap applied).
    pub committer: Signature,
    /// First paragraph of the message, joined into one line.
    pub subject: String,
    /// Refs pointing at this commit.
    pub refs: Vec<RefLabel>,
}

impl Commit {
    /// True when the commit has more than one parent.
    pub fn is_merge(&self) -> bool {
        self.parents.len() > 1
    }
}

/// Walk order of [`log`]. Both orders list children before their parents.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LogOrder {
    /// `--topo-order`: keeps lines of history together (cleaner graph).
    #[default]
    Topo,
    /// `--date-order`: interleaves branches by commit date.
    Date,
}

/// Search criteria for [`log`]. All given criteria must match (AND).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LogFilter {
    /// Case-insensitive substring of the commit message.
    pub message: Option<String>,
    /// Case-insensitive substring of the author name or email.
    pub author: Option<String>,
    /// Hex prefix of the commit id.
    pub sha_prefix: Option<String>,
    /// Pickaxe: commits that change the number of occurrences of this string (`-S`).
    pub content: Option<String>,
    /// Only commits touching this path (file or directory, relative to the workdir).
    pub path: Option<String>,
    /// Quick search: case-insensitive substring of the full message, OR of
    /// the author (`Name <email>`), OR (when it is at least 4 hex digits) a
    /// prefix of the commit id. ANDed with the other criteria. Git can't OR
    /// `--grep` with `--author`, so this is matched in Rust on a streamed
    /// `git log` that stops as soon as the page is full.
    pub any_text: Option<String>,
}

impl LogFilter {
    /// True when no criterion is set.
    pub fn is_empty(&self) -> bool {
        self.message.is_none()
            && self.author.is_none()
            && self.sha_prefix.is_none()
            && self.content.is_none()
            && self.path.is_none()
            && self.any_text.is_none()
    }
}

/// Options for [`log`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LogOptions {
    /// Revisions to walk. Empty means every branch, remote branch, tag and HEAD.
    pub revs: Vec<String>,
    /// Full ref globs to hide when `revs` is empty, e.g. `refs/remotes/upstream/*`
    /// or `refs/heads/wip`.
    pub hide_refs: Vec<String>,
    /// Also walk every stash entry (shown as one commit each, labelled `stash@{n}`).
    pub include_stashes: bool,
    /// Maximum number of commits to return.
    pub limit: Option<usize>,
    /// Number of commits to skip first (paging).
    pub skip: usize,
    /// Walk order.
    pub order: LogOrder,
    /// Search filter.
    pub filter: Option<LogFilter>,
}

/// A file changed by a commit, see [`CommitDetails`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangedFile {
    /// Path after the change.
    pub path: String,
    /// Path before a rename or copy.
    pub old_path: Option<String>,
    /// Kind of change.
    pub status: ChangeStatus,
    /// Added lines (0 for binary files).
    pub additions: u32,
    /// Deleted lines (0 for binary files).
    pub deletions: u32,
    /// Git considers the file binary.
    pub binary: bool,
}

/// How a file changed in a commit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeStatus {
    /// `A`.
    Added,
    /// `M`.
    Modified,
    /// `D`.
    Deleted,
    /// `R`, with similarity percentage.
    Renamed(u8),
    /// `C`, with similarity percentage.
    Copied(u8),
    /// `T`: file type changed (e.g. file ↔ symlink).
    TypeChanged,
    /// `U` or anything else git reports.
    Other(char),
}

impl ChangeStatus {
    /// Parses a `--name-status` code such as `M` or `R087`.
    pub fn parse(code: &str) -> Self {
        let mut chars = code.chars();
        let c = chars.next().unwrap_or('?');
        let score = || chars.as_str().parse::<u8>().unwrap_or(0);
        match c {
            'A' => Self::Added,
            'M' => Self::Modified,
            'D' => Self::Deleted,
            'R' => Self::Renamed(score()),
            'C' => Self::Copied(score()),
            'T' => Self::TypeChanged,
            other => Self::Other(other),
        }
    }

    /// The one-letter code.
    pub fn letter(&self) -> char {
        match self {
            Self::Added => 'A',
            Self::Modified => 'M',
            Self::Deleted => 'D',
            Self::Renamed(_) => 'R',
            Self::Copied(_) => 'C',
            Self::TypeChanged => 'T',
            Self::Other(c) => *c,
        }
    }

    fn has_two_paths(code: &str) -> bool {
        code.starts_with('R') || code.starts_with('C')
    }
}

/// Everything about one commit, for the details panel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitDetails {
    /// Commit id.
    pub oid: Oid,
    /// Parent ids, first parent first.
    pub parents: Vec<Oid>,
    /// Author (mailmap applied).
    pub author: Signature,
    /// Committer (mailmap applied).
    pub committer: Signature,
    /// Full raw message, trailing whitespace trimmed.
    pub message: String,
    /// First paragraph of the message, joined into one line.
    pub subject: String,
    /// The rest of the message after the first paragraph.
    pub body: String,
    /// Changed files: against the first parent for merges, against the empty
    /// tree for root commits.
    pub files: Vec<ChangedFile>,
}

const LOG_FIELDS: usize = 10;
const LOG_FORMAT: &str = "--format=%H%x00%P%x00%aN%x00%aE%x00%at%x00%cN%x00%cE%x00%ct%x00%D%x00%s";

/// Lists commits. Unborn repositories (and walks with nothing to start from)
/// return an empty list.
pub fn log(repo: &Repo, opts: &LogOptions) -> Result<Vec<Commit>> {
    let head_born = repo.rev_parse("HEAD")?.is_some();
    let stashes = if opts.include_stashes {
        stash_entries(repo)?
    } else {
        Vec::new()
    };

    let filter = opts.filter.clone().unwrap_or_default();
    let any_text = filter
        .any_text
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(AnyText::new);
    // The full message is only needed to match `any_text`.
    let (format, nfields) = if any_text.is_some() {
        (format!("{LOG_FORMAT}%x00%B"), LOG_FIELDS + 1)
    } else {
        (LOG_FORMAT.to_string(), LOG_FIELDS)
    };
    let mut args: Vec<String> = vec![
        "-c".into(),
        "log.showSignature=false".into(),
        "log".into(),
        "-z".into(),
        "--decorate=full".into(),
        "--no-color".into(),
        format,
    ];
    args.push(match opts.order {
        LogOrder::Topo => "--topo-order".into(),
        LogOrder::Date => "--date-order".into(),
    });

    let sha_prefix = match &filter.sha_prefix {
        Some(p) if !p.trim().is_empty() => {
            let p = p.trim().to_ascii_lowercase();
            if !p.chars().all(|c| c.is_ascii_hexdigit()) {
                return Ok(Vec::new());
            }
            Some(p)
        }
        _ => None,
    };
    if let Some(m) = filter.message.as_deref().filter(|s| !s.is_empty()) {
        args.push(format!("--grep={m}"));
    }
    if let Some(a) = filter.author.as_deref().filter(|s| !s.is_empty()) {
        args.push(format!("--author={a}"));
    }
    if filter.message.is_some() || filter.author.is_some() {
        args.extend([
            "--regexp-ignore-case".into(),
            "--fixed-strings".into(),
            "--all-match".into(),
        ]);
    }
    if let Some(s) = filter.content.as_deref().filter(|s| !s.is_empty()) {
        args.push(format!("-S{s}"));
    }
    // Stash helper commits ("index on ...", "untracked files on ...") are
    // reachable from the stash commits we walk; they must never be listed,
    // even when they match a search.
    let helpers: HashSet<String> = if stashes.is_empty() {
        HashSet::new()
    } else {
        stash_helper_set(repo, &stashes)?
    };
    // Anything filtered in Rust is paged in Rust, on a streamed walk.
    let rust_paging = sha_prefix.is_some() || any_text.is_some() || !helpers.is_empty();
    if !rust_paging {
        if opts.skip > 0 {
            args.push(format!("--skip={}", opts.skip));
        }
        if let Some(n) = opts.limit {
            args.push(format!("--max-count={n}"));
        }
    }

    let mut have_start;
    if opts.revs.is_empty() {
        for ns in ["refs/heads", "refs/remotes", "refs/tags"] {
            for h in &opts.hide_refs {
                args.push(format!("--exclude={h}"));
            }
            args.push(format!("--glob={ns}"));
        }
        // Only start from HEAD itself when it is born and not hidden; the globs
        // above may match nothing, so check that something exists at all.
        if head_born && !opts.hide_refs.iter().any(|h| h == "HEAD") {
            args.push("HEAD".into());
            have_start = true;
        } else {
            have_start = repo
                .read()
                .args([
                    "for-each-ref",
                    "--count=1",
                    "--format=x",
                    "refs/heads",
                    "refs/remotes",
                    "refs/tags",
                ])
                .run()?
                .contains('x');
        }
    } else {
        for r in &opts.revs {
            args.push(r.clone());
        }
        have_start = true;
    }
    for s in &stashes {
        args.push(s.oid.0.clone());
        have_start = true;
    }
    if !have_start {
        return Ok(Vec::new());
    }
    args.push("--".into());
    if let Some(p) = filter.path.as_deref().filter(|s| !s.is_empty()) {
        args.push(p.to_string());
    }

    if !rust_paging {
        let out = repo.read().args(&args).run_bytes()?;
        return parse_log_records(&out);
    }

    let stash_labels = stash_label_map(&stashes);
    let mut commits = Vec::new();
    let mut matched = 0usize;
    if opts.limit == Some(0) {
        return Ok(commits);
    }
    stream_log_records(repo, &args, nfields, |fields| {
        let mut c = commit_from_fields(&fields[..LOG_FIELDS]);
        label_stash(&mut c, &stash_labels);
        // A helper could also be a real commit a ref points at only if
        // someone committed the same tree/parents/time; keep labelled ones.
        let keep = !(helpers.contains(&c.oid.0) && c.refs.is_empty())
            && sha_prefix.as_deref().is_none_or(|p| c.oid.0.starts_with(p))
            && any_text
                .as_ref()
                .is_none_or(|t| t.matches(&c, &fields[LOG_FIELDS]));
        if keep {
            matched += 1;
            if matched > opts.skip {
                commits.push(c);
            }
        }
        opts.limit.is_none_or(|n| commits.len() < n)
    })?;
    Ok(commits)
}

/// Lower-cased [`LogFilter::any_text`] needle.
struct AnyText {
    needle: String,
    /// Set when the text can be a commit id prefix (>= 4 hex digits).
    sha: Option<String>,
}

impl AnyText {
    fn new(text: &str) -> Self {
        let needle = text.to_lowercase();
        let sha = (needle.len() >= 4 && needle.chars().all(|c| c.is_ascii_hexdigit()))
            .then(|| needle.clone());
        Self { needle, sha }
    }

    fn matches(&self, c: &Commit, message: &str) -> bool {
        if self.sha.as_deref().is_some_and(|p| c.oid.0.starts_with(p)) {
            return true;
        }
        if message.to_lowercase().contains(&self.needle) {
            return true;
        }
        format!("{} <{}>", c.author.name, c.author.email)
            .to_lowercase()
            .contains(&self.needle)
    }
}

/// Runs `git log` with `args` (a `-z` format of `nfields` fields per
/// commit) and hands each record to `on_record` as it is read. When
/// `on_record` returns false the walk stops and git is killed, so a search
/// that fills its page early never walks the rest of history.
fn stream_log_records(
    repo: &Repo,
    args: &[String],
    nfields: usize,
    mut on_record: impl FnMut(Vec<String>) -> bool,
) -> Result<()> {
    use std::io::{BufRead, BufReader, Read};

    let mut child = repo.read().args(args).spawn()?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| Error::Other("git log: no stdout".into()))?;
    let mut stderr = child
        .stderr
        .take()
        .ok_or_else(|| Error::Other("git log: no stderr".into()))?;
    // Drain stderr concurrently so a chatty git can't block on a full pipe.
    let err_reader = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = stderr.read_to_string(&mut s);
        s
    });
    let mut reader = BufReader::new(stdout);
    let mut fields: Vec<String> = Vec::with_capacity(nfields);
    let mut buf = Vec::new();
    let mut stopped = false;
    let mut read_err = None;
    loop {
        buf.clear();
        match reader.read_until(0, &mut buf) {
            Ok(0) => break,
            Ok(_) => {}
            Err(e) => {
                read_err = Some(e);
                break;
            }
        }
        let terminated = buf.last() == Some(&0);
        if terminated {
            buf.pop();
        }
        fields.push(String::from_utf8_lossy(&buf).into_owned());
        if fields.len() == nfields && !on_record(std::mem::take(&mut fields)) {
            stopped = true;
            break;
        }
    }
    drop(reader);
    if stopped || read_err.is_some() {
        let _ = child.kill();
    }
    let status = child.wait()?;
    let stderr = err_reader.join().unwrap_or_default();
    if let Some(e) = read_err {
        return Err(e.into());
    }
    if stopped {
        return Ok(());
    }
    if !status.success() {
        return Err(Error::Git {
            args: "log".into(),
            code: status.code(),
            stderr: stderr.trim().to_string(),
            stdout: String::new(),
        });
    }
    // Only a trailing newline may be left over after the last record.
    if fields.iter().any(|f| !f.trim().is_empty()) {
        return Err(Error::Parse(format!(
            "log: {} trailing fields (expected {nfields} per commit)",
            fields.len()
        )));
    }
    Ok(())
}

/// Commits whose id starts with `prefix` (any length, case-insensitive),
/// reachable from any branch, remote branch, tag or HEAD, newest first.
pub fn find_commits_by_sha_prefix(repo: &Repo, prefix: &str, limit: usize) -> Result<Vec<Commit>> {
    let opts = LogOptions {
        order: LogOrder::Date,
        limit: Some(limit),
        filter: Some(LogFilter {
            sha_prefix: Some(prefix.to_string()),
            ..Default::default()
        }),
        ..Default::default()
    };
    log(repo, &opts)
}

/// Full details of one commit, including the list of changed files.
pub fn commit_details(repo: &Repo, rev: &str) -> Result<CommitDetails> {
    let Some(oid) = repo.rev_parse(rev)? else {
        return Err(Error::Other(format!("unknown commit: {rev}")));
    };
    let raw = repo
        .read()
        .args([
            "-c",
            "log.showSignature=false",
            "show",
            "-s",
            "-z",
            "--no-color",
        ])
        .arg("--format=%H%x00%P%x00%aN%x00%aE%x00%at%x00%cN%x00%cE%x00%ct%x00%B")
        .arg(oid.as_str())
        .arg("--")
        .run_bytes()?;
    let fields = nul_fields(&raw);
    if fields.len() < 9 {
        return Err(Error::Parse(format!(
            "commit_details: {} fields",
            fields.len()
        )));
    }
    let parents = parse_parents(&fields[1]);
    let author = Signature {
        name: fields[2].clone(),
        email: fields[3].clone(),
        time: parse_i64(&fields[4]),
    };
    let committer = Signature {
        name: fields[5].clone(),
        email: fields[6].clone(),
        time: parse_i64(&fields[7]),
    };
    // The message itself cannot contain NUL, but be lenient.
    let message = fields[8..].join("\0").trim_end().to_string();
    let (subject, body) = split_message(&message);

    let mut diff_args: Vec<String> = vec![
        "diff-tree".into(),
        "--no-commit-id".into(),
        "-r".into(),
        "-z".into(),
        "-M".into(),
    ];
    let base: Option<&Oid> = parents.first();
    if base.is_none() {
        diff_args.push("--root".into());
    }
    let mut status_args = diff_args.clone();
    status_args.push("--name-status".into());
    let mut num_args = diff_args;
    num_args.push("--numstat".into());
    for a in [&mut status_args, &mut num_args] {
        if let Some(b) = base {
            a.push(b.0.clone());
        }
        a.push(oid.0.clone());
    }
    let status_raw = repo.read().args(&status_args).run_bytes()?;
    let num_raw = repo.read().args(&num_args).run_bytes()?;
    let mut files = parse_name_status(&nul_fields(&status_raw));
    let stats = parse_numstat(&num_raw);
    for f in &mut files {
        if let Some(&(a, d, bin)) = stats.get(&f.path) {
            f.additions = a;
            f.deletions = d;
            f.binary = bin;
        }
    }
    Ok(CommitDetails {
        oid,
        parents,
        author,
        committer,
        message,
        subject,
        body,
        files,
    })
}

// ---------------------------------------------------------------------------
// Parsing helpers (shared with refs / history).

/// Splits raw NUL-terminated output into fields (lossy UTF-8), dropping only
/// the final empty field after the last terminator.
pub(crate) fn nul_fields(raw: &[u8]) -> Vec<String> {
    if raw.is_empty() {
        return Vec::new();
    }
    let mut v: Vec<String> = raw
        .split(|&b| b == 0)
        .map(|f| String::from_utf8_lossy(f).into_owned())
        .collect();
    if v.last().is_some_and(|l| l.is_empty() || l == "\n") {
        v.pop();
    }
    v
}

pub(crate) fn parse_i64(s: &str) -> i64 {
    s.trim().parse().unwrap_or(0)
}

pub(crate) fn parse_parents(s: &str) -> Vec<Oid> {
    s.split_whitespace().map(Oid::from).collect()
}

/// Splits a commit message into the one-line subject (first paragraph) and body.
pub(crate) fn split_message(msg: &str) -> (String, String) {
    let msg = msg.trim_start_matches(['\n', '\r']);
    let mut subject_lines = Vec::new();
    let mut rest = "";
    let mut offset = 0;
    for line in msg.split_inclusive('\n') {
        let trimmed = line.trim_end_matches(['\n', '\r']);
        if trimmed.trim().is_empty() {
            rest = &msg[offset..];
            break;
        }
        subject_lines.push(trimmed.trim());
        offset += line.len();
    }
    let body = rest
        .trim_matches(|c| c == '\n' || c == '\r')
        .trim_end()
        .to_string();
    (subject_lines.join(" "), body)
}

/// Parses records produced by [`LOG_FORMAT`] with `-z`.
pub(crate) fn parse_log_records(raw: &[u8]) -> Result<Vec<Commit>> {
    let fields = nul_fields(raw);
    if !fields.len().is_multiple_of(LOG_FIELDS) {
        return Err(Error::Parse(format!(
            "log: {} fields is not a multiple of {LOG_FIELDS}",
            fields.len()
        )));
    }
    Ok(fields.chunks(LOG_FIELDS).map(commit_from_fields).collect())
}

/// Builds a commit from the 10 fields of [`LOG_FORMAT`].
pub(crate) fn commit_from_fields(f: &[String]) -> Commit {
    Commit {
        oid: Oid::from(f[0].trim_start_matches('\n')),
        parents: parse_parents(&f[1]),
        author: Signature {
            name: f[2].clone(),
            email: f[3].clone(),
            time: parse_i64(&f[4]),
        },
        committer: Signature {
            name: f[5].clone(),
            email: f[6].clone(),
            time: parse_i64(&f[7]),
        },
        refs: parse_decorations(&f[8]),
        subject: f[9].clone(),
    }
}

pub(crate) const LOG_FORMAT_FIELDS: usize = LOG_FIELDS;
pub(crate) const LOG_FORMAT_ARG: &str = LOG_FORMAT;

/// Parses a `%D` string produced with `--decorate=full`.
pub(crate) fn parse_decorations(d: &str) -> Vec<RefLabel> {
    let mut out = Vec::new();
    for item in d.split(", ").map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(target) = item.strip_prefix("HEAD -> ") {
            out.push(RefLabel {
                kind: RefKind::Head,
                name: "HEAD".into(),
                full_name: "HEAD".into(),
                is_head: false,
            });
            if let Some(mut l) = label_for(target) {
                l.is_head = l.kind == RefKind::LocalBranch;
                out.push(l);
            }
        } else if item == "HEAD" {
            out.push(RefLabel {
                kind: RefKind::Head,
                name: "HEAD".into(),
                full_name: "HEAD".into(),
                is_head: false,
            });
        } else if let Some(tag) = item.strip_prefix("tag: ") {
            if let Some(l) = label_for(tag) {
                out.push(l);
            }
        } else if let Some(l) = label_for(item) {
            out.push(l);
        }
    }
    out.sort_by_key(|l| l.kind);
    out
}

fn label_for(full: &str) -> Option<RefLabel> {
    let (kind, name) = if let Some(n) = full.strip_prefix("refs/heads/") {
        (RefKind::LocalBranch, n)
    } else if let Some(n) = full.strip_prefix("refs/remotes/") {
        if n.ends_with("/HEAD") {
            return None;
        }
        (RefKind::RemoteBranch, n)
    } else {
        // refs/stash is labelled from the stash list; other namespaces are ignored.
        (RefKind::Tag, full.strip_prefix("refs/tags/")?)
    };
    Some(RefLabel {
        kind,
        name: name.to_string(),
        full_name: full.to_string(),
        is_head: false,
    })
}

/// Parses `--name-status -z` tokens (`M`, path, `R100`, old, new, ...).
pub(crate) fn parse_name_status(tokens: &[String]) -> Vec<ChangedFile> {
    let mut files = Vec::new();
    let mut i = 0;
    while i < tokens.len() {
        let code = tokens[i].trim_start_matches('\n');
        if code.is_empty() {
            i += 1;
            continue;
        }
        let status = ChangeStatus::parse(code);
        if ChangeStatus::has_two_paths(code) {
            let (Some(old), Some(new)) = (tokens.get(i + 1), tokens.get(i + 2)) else {
                break;
            };
            files.push(ChangedFile {
                path: new.clone(),
                old_path: Some(old.clone()),
                status,
                additions: 0,
                deletions: 0,
                binary: false,
            });
            i += 3;
        } else {
            let Some(path) = tokens.get(i + 1) else { break };
            files.push(ChangedFile {
                path: path.clone(),
                old_path: None,
                status,
                additions: 0,
                deletions: 0,
                binary: false,
            });
            i += 2;
        }
    }
    files
}

/// Parses `--numstat -z` into path → (additions, deletions, binary).
fn parse_numstat(raw: &[u8]) -> HashMap<String, (u32, u32, bool)> {
    let tokens = nul_fields(raw);
    let mut map = HashMap::new();
    let mut i = 0;
    while i < tokens.len() {
        let t = tokens[i].trim_start_matches('\n');
        let mut parts = t.splitn(3, '\t');
        let (Some(a), Some(d), Some(path)) = (parts.next(), parts.next(), parts.next()) else {
            i += 1;
            continue;
        };
        let binary = a == "-" && d == "-";
        let a = a.parse().unwrap_or(0);
        let d = d.parse().unwrap_or(0);
        if path.is_empty() {
            // Rename/copy: old and new path follow as separate fields.
            if let Some(new) = tokens.get(i + 2) {
                map.insert(new.clone(), (a, d, binary));
            }
            i += 3;
        } else {
            map.insert(path.to_string(), (a, d, binary));
            i += 1;
        }
    }
    map
}

// ---------------------------------------------------------------------------
// Stashes in the log.

/// One stash entry as needed by the log (oid and selector index).
#[derive(Debug, Clone)]
pub(crate) struct StashRef {
    pub index: usize,
    pub oid: Oid,
}

pub(crate) fn stash_entries(repo: &Repo) -> Result<Vec<StashRef>> {
    if repo.rev_parse("refs/stash")?.is_none() {
        return Ok(Vec::new());
    }
    let out = repo
        .read()
        .args(["log", "-g", "-z", "--format=%H", "refs/stash", "--"])
        .run_bytes()?;
    Ok(nul_fields(&out)
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .enumerate()
        .map(|(index, s)| StashRef {
            index,
            oid: Oid::from(s),
        })
        .collect())
}

/// Ids of the internal commits of every stash entry: the index commit
/// ("index on <branch>: ...") and, for `--include-untracked` stashes, the
/// untracked-files commit. The log never lists them.
pub fn stash_helper_commits(repo: &Repo) -> Result<Vec<Oid>> {
    let stashes = stash_entries(repo)?;
    if stashes.is_empty() {
        return Ok(Vec::new());
    }
    let mut v: Vec<Oid> = stash_helper_set(repo, &stashes)?
        .into_iter()
        .map(Oid)
        .collect();
    v.sort();
    Ok(v)
}

/// Second and later parents of each stash commit (one `rev-list` call).
fn stash_helper_set(repo: &Repo, stashes: &[StashRef]) -> Result<HashSet<String>> {
    let out = repo
        .read()
        .args(["rev-list", "--no-walk=unsorted", "--parents"])
        .args(stashes.iter().map(|s| s.oid.as_str()))
        .arg("--")
        .run()?;
    Ok(out
        .lines()
        .flat_map(|l| l.split_whitespace().skip(2))
        .map(str::to_string)
        .collect())
}

/// Stash commit id → its `stash@{n}` indices.
fn stash_label_map(stashes: &[StashRef]) -> HashMap<String, Vec<usize>> {
    let mut m: HashMap<String, Vec<usize>> = HashMap::new();
    for s in stashes {
        m.entry(s.oid.0.clone()).or_default().push(s.index);
    }
    m
}

/// Labels a stash commit `stash@{n}` and keeps only its base commit as
/// parent (the index/untracked helper commits are hidden).
fn label_stash(c: &mut Commit, labels: &HashMap<String, Vec<usize>>) {
    let Some(idxs) = labels.get(c.oid.as_str()) else {
        return;
    };
    c.parents.truncate(1);
    for &i in idxs {
        let name = format!("stash@{{{i}}}");
        c.refs.push(RefLabel {
            kind: RefKind::Stash,
            name: name.clone(),
            full_name: name,
            is_head: false,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TestRepo;

    fn all(t: &TestRepo) -> Vec<Commit> {
        log(&t.repo, &LogOptions::default()).unwrap()
    }

    #[test]
    fn unborn_repo_is_empty() {
        let t = TestRepo::new();
        assert!(all(&t).is_empty());
        let opts = LogOptions {
            include_stashes: true,
            ..Default::default()
        };
        assert!(log(&t.repo, &opts).unwrap().is_empty());
    }

    #[test]
    fn linear_history_with_labels() {
        let t = TestRepo::new();
        let a = t.commit("first\n\nbody text", &[("a.txt", "1\n")]);
        let b = t.commit("second line one\nline two", &[("a.txt", "2\n")]);
        t.git(&["tag", "v1", &a]);
        t.git(&["tag", "-a", "v2", "-m", "annotated", &b]);
        let commits = all(&t);
        assert_eq!(commits.len(), 2);
        assert_eq!(commits[0].oid.0, b);
        assert_eq!(commits[0].parents, vec![Oid(a.clone())]);
        assert_eq!(commits[0].subject, "second line one line two");
        assert_eq!(commits[1].subject, "first");
        assert_eq!(commits[0].author.name, "Tester");
        assert_eq!(commits[0].author.email, "tester@example.com");
        assert_eq!(commits[0].author.time, 1767225600);
        let kinds: Vec<_> = commits[0]
            .refs
            .iter()
            .map(|r| (r.kind, r.name.as_str(), r.is_head))
            .collect();
        assert!(kinds.contains(&(RefKind::Head, "HEAD", false)));
        assert!(kinds.contains(&(RefKind::LocalBranch, "main", true)));
        assert!(kinds.contains(&(RefKind::Tag, "v2", false)));
        assert!(
            commits[1]
                .refs
                .iter()
                .any(|r| r.kind == RefKind::Tag && r.name == "v1")
        );
        assert!(commits[1].parents.is_empty());
    }

    #[test]
    fn weird_messages_parse() {
        let t = TestRepo::new();
        t.commit("tab\there \"quotes\" ünïcödé , HEAD -> x", &[("a", "1")]);
        t.commit("x\u{1}y\n\n\n", &[("a", "2")]);
        let commits = all(&t);
        assert_eq!(commits.len(), 2);
        assert_eq!(
            commits[1].subject,
            "tab\there \"quotes\" ünïcödé , HEAD -> x"
        );
    }

    #[test]
    fn detached_head_and_remote_labels() {
        let t = TestRepo::new();
        let a = t.commit("a", &[("a", "1")]);
        t.commit("b", &[("a", "2")]);
        t.add_bare_origin();
        t.git(&["push", "-q", "origin", "main"]);
        t.git(&["fetch", "-q", "origin"]);
        t.git(&["remote", "set-head", "origin", "main"]);
        t.git(&["checkout", "-q", "--detach", &a]);
        let commits = all(&t);
        assert_eq!(commits.len(), 2);
        let top: Vec<_> = commits[0]
            .refs
            .iter()
            .map(|r| (r.kind, r.name.as_str()))
            .collect();
        assert_eq!(
            top,
            vec![
                (RefKind::LocalBranch, "main"),
                (RefKind::RemoteBranch, "origin/main")
            ]
        );
        let bottom: Vec<_> = commits[1]
            .refs
            .iter()
            .map(|r| (r.kind, r.name.as_str()))
            .collect();
        assert_eq!(bottom, vec![(RefKind::Head, "HEAD")]);
    }

    #[test]
    fn hidden_refs_and_explicit_revs() {
        let t = TestRepo::new();
        let base = t.commit("base", &[("a", "1")]);
        t.git(&["checkout", "-q", "-b", "wip/one"]);
        let w = t.commit("wip", &[("w", "1")]);
        t.git(&["checkout", "-q", "main"]);
        let m = t.commit("main2", &[("a", "2")]);
        let ids = |v: Vec<Commit>| v.into_iter().map(|c| c.oid.0).collect::<Vec<_>>();

        let everything = ids(all(&t));
        assert_eq!(everything.len(), 3);
        assert!(everything.contains(&w));

        let hidden = LogOptions {
            hide_refs: vec!["refs/heads/wip/*".into()],
            ..Default::default()
        };
        assert_eq!(
            ids(log(&t.repo, &hidden).unwrap()),
            vec![m.clone(), base.clone()]
        );

        let only = LogOptions {
            revs: vec!["wip/one".into()],
            ..Default::default()
        };
        assert_eq!(
            ids(log(&t.repo, &only).unwrap()),
            vec![w.clone(), base.clone()]
        );

        let range = LogOptions {
            revs: vec!["main..wip/one".into()],
            ..Default::default()
        };
        assert_eq!(ids(log(&t.repo, &range).unwrap()), vec![w]);

        let paged = LogOptions {
            limit: Some(1),
            skip: 1,
            order: LogOrder::Date,
            ..Default::default()
        };
        assert_eq!(log(&t.repo, &paged).unwrap().len(), 1);
    }

    #[test]
    fn children_before_parents_in_both_orders() {
        let t = TestRepo::new();
        t.commit("a", &[("a", "1")]);
        t.git(&["checkout", "-q", "-b", "side"]);
        t.commit("s1", &[("s", "1")]);
        t.git(&["checkout", "-q", "main"]);
        t.commit("m1", &[("a", "2")]);
        t.git(&["merge", "-q", "--no-ff", "--no-edit", "side"]);
        for order in [LogOrder::Topo, LogOrder::Date] {
            let commits = log(
                &t.repo,
                &LogOptions {
                    order,
                    ..Default::default()
                },
            )
            .unwrap();
            assert_eq!(commits.len(), 4);
            assert!(commits[0].is_merge());
            let pos: HashMap<_, _> = commits
                .iter()
                .enumerate()
                .map(|(i, c)| (c.oid.clone(), i))
                .collect();
            for (i, c) in commits.iter().enumerate() {
                for p in &c.parents {
                    assert!(pos[p] > i, "parent listed before child");
                }
            }
        }
    }

    #[test]
    fn filters_combine() {
        let t = TestRepo::new();
        t.commit("Add parser", &[("src/parse.rs", "fn parse() {}\n")]);
        crate::testutil::test_env(t.repo.git())
            .env("GIT_AUTHOR_NAME", "Alice")
            .env("GIT_AUTHOR_EMAIL", "alice@example.com")
            .args(["commit", "-q", "--allow-empty", "-m", "fix parser bug"])
            .run()
            .unwrap();
        let needle = t.commit("tweak docs", &[("README", "needle here\n")]);
        t.commit("Remove needle", &[("README", "gone\n")]);

        let run = |f: LogFilter| {
            log(
                &t.repo,
                &LogOptions {
                    filter: Some(f),
                    ..Default::default()
                },
            )
            .unwrap()
            .into_iter()
            .map(|c| c.subject)
            .collect::<Vec<_>>()
        };
        assert_eq!(
            run(LogFilter {
                message: Some("PARSER".into()),
                ..Default::default()
            }),
            vec!["fix parser bug", "Add parser"]
        );
        assert_eq!(
            run(LogFilter {
                message: Some("parser".into()),
                author: Some("alice".into()),
                ..Default::default()
            }),
            vec!["fix parser bug"]
        );
        assert_eq!(
            run(LogFilter {
                author: Some("alice@".into()),
                ..Default::default()
            }),
            vec!["fix parser bug"]
        );
        assert_eq!(
            run(LogFilter {
                content: Some("needle".into()),
                ..Default::default()
            }),
            vec!["Remove needle", "tweak docs"]
        );
        assert_eq!(
            run(LogFilter {
                path: Some("src".into()),
                ..Default::default()
            }),
            vec!["Add parser"]
        );
        assert_eq!(
            run(LogFilter {
                content: Some("needle".into()),
                message: Some("tweak".into()),
                ..Default::default()
            }),
            vec!["tweak docs"]
        );
        // Regex metacharacters are taken literally.
        assert!(
            run(LogFilter {
                message: Some("par.er".into()),
                ..Default::default()
            })
            .is_empty()
        );
        assert_eq!(
            run(LogFilter {
                sha_prefix: Some(needle[..8].to_uppercase()),
                ..Default::default()
            }),
            vec!["tweak docs"]
        );
        assert!(
            run(LogFilter {
                sha_prefix: Some("xyz".into()),
                ..Default::default()
            })
            .is_empty()
        );

        let found = find_commits_by_sha_prefix(&t.repo, &needle[..5], 10).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].oid.0, needle);
        assert_eq!(
            find_commits_by_sha_prefix(&t.repo, "", 10).unwrap().len(),
            4
        );
    }

    #[test]
    fn stashes_are_single_commits() {
        let t = TestRepo::new();
        let base = t.commit("base", &[("a.txt", "1\n")]);
        t.write("a.txt", "2\n");
        t.write("untracked.txt", "u\n");
        t.git(&["stash", "push", "-q", "-u", "-m", "first stash"]);
        t.write("a.txt", "3\n");
        t.git(&["stash", "push", "-q", "-m", "second stash"]);

        let without = all(&t);
        assert_eq!(without.len(), 1);

        let commits = log(
            &t.repo,
            &LogOptions {
                include_stashes: true,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(commits.len(), 3, "{commits:#?}");
        let stash_commits: Vec<_> = commits
            .iter()
            .filter(|c| c.refs.iter().any(|r| r.kind == RefKind::Stash))
            .collect();
        assert_eq!(stash_commits.len(), 2);
        for s in &stash_commits {
            assert_eq!(s.parents, vec![Oid(base.clone())]);
        }
        let names: Vec<_> = stash_commits
            .iter()
            .flat_map(|c| c.refs.iter().map(|r| r.name.clone()))
            .collect::<Vec<_>>();
        assert!(names.contains(&"stash@{0}".to_string()));
        assert!(names.contains(&"stash@{1}".to_string()));
    }

    #[test]
    fn search_never_returns_stash_helpers() {
        let t = TestRepo::new();
        t.commit("base on main", &[("a.txt", "1\n")]);
        t.write("a.txt", "2\n");
        t.write("untracked.txt", "u\n");
        t.git(&["stash", "push", "-q", "-u"]);
        t.write("a.txt", "3\n");
        // Staged, so this stash's index commit differs from the first one's.
        t.git(&["add", "a.txt"]);
        t.git(&["stash", "push", "-q"]);
        let helpers = stash_helper_commits(&t.repo).unwrap();
        // Two index commits and one untracked-files commit.
        assert_eq!(helpers.len(), 3);
        assert!(
            stash_helper_commits(&TestRepo::new().repo)
                .unwrap()
                .is_empty()
        );

        let search = |f: LogFilter, limit: Option<usize>| {
            log(
                &t.repo,
                &LogOptions {
                    include_stashes: true,
                    limit,
                    filter: Some(f),
                    ..Default::default()
                },
            )
            .unwrap()
        };
        // "on main" matches the stash commits, their helpers and the base.
        for f in [
            LogFilter {
                message: Some("on main".into()),
                ..Default::default()
            },
            LogFilter {
                any_text: Some("on main".into()),
                ..Default::default()
            },
        ] {
            let got = search(f.clone(), None);
            assert_eq!(got.len(), 3, "{got:#?}");
            assert!(got.iter().all(|c| !helpers.contains(&c.oid)));
            assert_eq!(
                got.iter()
                    .filter(|c| c.refs.iter().any(|r| r.kind == RefKind::Stash))
                    .count(),
                2
            );
            // Helpers don't eat into the page either.
            assert_eq!(search(f, Some(3)).len(), 3);
        }
        // "index on" only matches helpers: nothing.
        assert!(
            search(
                LogFilter {
                    message: Some("index on".into()),
                    ..Default::default()
                },
                None
            )
            .is_empty()
        );
        // Without a filter, paging also skips helpers.
        let page = |skip, limit| {
            log(
                &t.repo,
                &LogOptions {
                    include_stashes: true,
                    skip,
                    limit: Some(limit),
                    ..Default::default()
                },
            )
            .unwrap()
        };
        assert_eq!(page(0, 2).len(), 2);
        assert_eq!(page(2, 2).len(), 1);
        assert_eq!(page(0, 0).len(), 0);
    }

    #[test]
    fn any_text_ors_message_author_and_sha() {
        let t = TestRepo::new();
        let first = t.commit("Add parser", &[("src/parse.rs", "x\n")]);
        crate::testutil::test_env(t.repo.git())
            .env("GIT_AUTHOR_NAME", "Bob Parseman")
            .env("GIT_AUTHOR_EMAIL", "bob@example.com")
            .args(["commit", "-q", "--allow-empty", "-m", "tidy up"])
            .run()
            .unwrap();
        crate::testutil::test_env(t.repo.git())
            .args([
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                "unrelated",
                "-m",
                "Body mentions PARSE trees.",
            ])
            .run()
            .unwrap();
        t.commit("other", &[("README", "r\n")]);

        let run = |f: LogFilter, skip: usize, limit: Option<usize>| {
            log(
                &t.repo,
                &LogOptions {
                    filter: Some(f),
                    skip,
                    limit,
                    order: LogOrder::Date,
                    ..Default::default()
                },
            )
            .unwrap()
            .into_iter()
            .map(|c| c.subject)
            .collect::<Vec<_>>()
        };
        let any = |s: &str| LogFilter {
            any_text: Some(s.into()),
            ..Default::default()
        };
        // Subject, body (case-insensitive) and author name all match.
        assert_eq!(
            run(any("parse"), 0, None),
            vec!["unrelated", "tidy up", "Add parser"]
        );
        // Author email.
        assert_eq!(run(any("BOB@"), 0, None), vec!["tidy up"]);
        // Commit id prefix (>= 4 hex digits), any case.
        assert_eq!(
            run(any(&first[..7].to_uppercase()), 0, None),
            vec!["Add parser"]
        );
        // Paging over matches.
        assert_eq!(run(any("parse"), 1, Some(1)), vec!["tidy up"]);
        assert_eq!(run(any("parse"), 2, Some(5)), vec!["Add parser"]);
        // ANDed with the other criteria.
        assert_eq!(
            run(
                LogFilter {
                    any_text: Some("parse".into()),
                    path: Some("src".into()),
                    ..Default::default()
                },
                0,
                None
            ),
            vec!["Add parser"]
        );
        assert_eq!(
            run(
                LogFilter {
                    any_text: Some("parse".into()),
                    author: Some("tester".into()),
                    ..Default::default()
                },
                0,
                None
            ),
            vec!["unrelated", "Add parser"]
        );
        assert!(run(any("nothing like this"), 0, None).is_empty());
        // Blank text is no criterion.
        assert_eq!(run(any("   "), 0, None).len(), 4);
        assert!(!any("x").is_empty());
    }

    #[test]
    fn any_text_stops_early_on_big_history() {
        let t = TestRepo::new();
        generate_history(&t, 2000);
        let start = std::time::Instant::now();
        let got = log(
            &t.repo,
            &LogOptions {
                limit: Some(5),
                filter: Some(LogFilter {
                    any_text: Some("t@e".into()),
                    ..Default::default()
                }),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(got.len(), 5);
        assert_eq!(got[0].subject, "commit 1999");
        assert!(start.elapsed() < std::time::Duration::from_secs(5));
        // Git errors surface from the streamed walk too.
        let bad = LogOptions {
            revs: vec!["no-such-rev".into()],
            filter: Some(LogFilter {
                any_text: Some("x".into()),
                ..Default::default()
            }),
            ..Default::default()
        };
        assert!(log(&t.repo, &bad).is_err());
    }

    /// Unix only: uses file names Windows doesn't allow (`*`, `"`, `:`, tabs).
    #[cfg(unix)]
    #[test]
    fn details_of_root_normal_merge_and_rename() {
        let t = TestRepo::new();
        let root = t.commit(
            "root\n\nThe body\nsecond body line\n",
            &[("a.txt", "one\ntwo\n"), ("bin.dat", "\0\x01\x02")],
        );
        let d = commit_details(&t.repo, &root).unwrap();
        assert_eq!(d.subject, "root");
        assert_eq!(d.body, "The body\nsecond body line");
        assert!(d.parents.is_empty());
        assert_eq!(d.files.len(), 2);
        let a = d.files.iter().find(|f| f.path == "a.txt").unwrap();
        assert_eq!(
            (a.status, a.additions, a.deletions, a.binary),
            (ChangeStatus::Added, 2, 0, false)
        );
        let b = d.files.iter().find(|f| f.path == "bin.dat").unwrap();
        assert!(b.binary);

        let content = "line\n".repeat(20);
        t.commit("big", &[("dir name/file ü.txt", &content)]);
        t.git(&["mv", "dir name/file ü.txt", "moved \"q\".txt"]);
        t.write("a.txt", "one\nTWO\nthree\n");
        t.git(&["rm", "-q", "bin.dat"]);
        t.git(&["add", "-A"]);
        t.git(&["commit", "-q", "-m", "rename"]);
        let d = commit_details(&t.repo, "HEAD").unwrap();
        assert_eq!(d.files.len(), 3, "{:#?}", d.files);
        let r = d
            .files
            .iter()
            .find(|f| f.path == "moved \"q\".txt")
            .unwrap();
        assert_eq!(r.old_path.as_deref(), Some("dir name/file ü.txt"));
        assert_eq!(r.status, ChangeStatus::Renamed(100));
        assert_eq!((r.additions, r.deletions), (0, 0));
        let m = d.files.iter().find(|f| f.path == "a.txt").unwrap();
        assert_eq!(
            (m.status, m.additions, m.deletions),
            (ChangeStatus::Modified, 2, 1)
        );
        let del = d.files.iter().find(|f| f.path == "bin.dat").unwrap();
        assert_eq!(del.status, ChangeStatus::Deleted);

        // Merge: diff against the first parent only.
        t.git(&["checkout", "-q", "-b", "side"]);
        t.commit("side", &[("side.txt", "s\n")]);
        t.git(&["checkout", "-q", "main"]);
        t.commit("main", &[("main.txt", "m\n")]);
        t.git(&["merge", "-q", "--no-ff", "--no-edit", "side"]);
        let d = commit_details(&t.repo, "HEAD").unwrap();
        assert_eq!(d.parents.len(), 2);
        assert_eq!(
            d.files.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(),
            vec!["side.txt"]
        );
        assert!(d.subject.starts_with("Merge branch 'side'"));

        assert!(commit_details(&t.repo, "doesnotexist").is_err());
    }

    #[test]
    fn split_message_cases() {
        assert_eq!(split_message("one"), ("one".into(), "".into()));
        assert_eq!(
            split_message("a\nb\n\nc\n\nd\n"),
            ("a b".into(), "c\n\nd".into())
        );
        assert_eq!(split_message("\n\nx\r\n\r\ny"), ("x".into(), "y".into()));
        assert_eq!(split_message(""), ("".into(), "".into()));
    }

    /// Generates `n` linear commits on `main` with `git fast-import`.
    pub(crate) fn generate_history(t: &TestRepo, n: usize) {
        let mut s = String::new();
        let mut mark = 0usize;
        for i in 0..n {
            mark += 1;
            s.push_str(&format!(
                "commit refs/heads/main\nmark :{mark}\ncommitter T <t@e> {} +0000\ndata <<EOF\ncommit {i}\nEOF\n",
                1_700_000_000 + i
            ));
            if i > 0 {
                s.push_str(&format!("from :{}\n", mark - 1));
            }
            s.push_str(&format!(
                "M 100644 inline f{}.txt\ndata <<EOF\n{i}\nEOF\n\n",
                i % 10
            ));
        }
        crate::testutil::test_env(t.repo.git())
            .args(["fast-import", "--quiet"])
            .stdin(s)
            .run()
            .unwrap();
        t.git(&["reset", "-q", "--hard", "main"]);
    }

    #[test]
    fn large_history_is_fast() {
        let t = TestRepo::new();
        generate_history(&t, 2000);
        let start = std::time::Instant::now();
        let commits = all(&t);
        let elapsed = start.elapsed();
        assert_eq!(commits.len(), 2000);
        assert_eq!(commits[0].subject, "commit 1999");
        assert!(elapsed.as_secs_f64() < 5.0, "log took {elapsed:?}");
    }
}
