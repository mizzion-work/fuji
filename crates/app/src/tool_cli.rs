//! `fuji difftool`, `fuji mergetool`, `fuji setup` and `fuji uninstall`:
//! argument parsing, the git config commands, and the text fallback when no
//! window can be shown.
//!
//! The diff and merge arguments accept Fuji's own form (what `fuji setup`
//! writes into git config) and the forms git passes to KDiff3 and Meld, so
//! a `difftool.*.cmd` / `mergetool.*.cmd` written for either works after
//! renaming the program:
//!
//! * diff: `fuji difftool [--path NAME] LEFT RIGHT`, KDiff3
//!   `--L1 A --L2 B LEFT RIGHT`, Meld `[-L A] [-L B] LEFT RIGHT`;
//! * merge: `fuji mergetool --base B --local L --remote R --merged M`,
//!   KDiff3 `[--auto] [--L1 b --L2 l --L3 r] -o M [BASE] LOCAL REMOTE`
//!   (or `-b BASE LOCAL REMOTE`), Meld `LOCAL BASE REMOTE --output M
//!   [--auto-merge] [-L l -L b -L r]`. With three files and no hint the
//!   order is taken from git's temporary names (`x_BASE_123.rs`), then
//!   from whether Meld or KDiff3 options were used (KDiff3 by default).
//!
//! Exit codes (git reads them with `trustExitCode`): 0 = merged file saved
//! as resolved, 1 = closed without resolving, 2 = bad arguments.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use git_core::tool_config::{self, Scope};

/// Arguments of `fuji difftool`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffArgs {
    pub left: PathBuf,
    pub right: PathBuf,
    /// Name shown for a two-file diff (git's `$MERGED`).
    pub label: Option<String>,
}

/// Labels for the merge sides (None = Fuji picks one).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MergeLabels {
    pub base: Option<String>,
    pub local: Option<String>,
    pub remote: Option<String>,
}

/// Arguments of `fuji mergetool`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergeArgs {
    /// None when the file has no common ancestor (add/add).
    pub base: Option<PathBuf>,
    pub local: PathBuf,
    pub remote: PathBuf,
    /// The file to write the result to.
    pub merged: PathBuf,
    pub labels: MergeLabels,
}

/// Where `fuji setup` / `fuji uninstall` write.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScopeArg {
    /// `~/.gitconfig` (the default).
    Global,
    /// The repository containing this directory (`--local`: the current one).
    Repo(PathBuf),
    /// A config file (`--file`).
    File(PathBuf),
}

/// Arguments of `fuji setup` / `fuji uninstall`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetupArgs {
    pub scope: ScopeArg,
    /// Print the git config commands instead of running them.
    pub dry_run: bool,
}

/// The subcommand words. `fuji ./setup` opens a folder of that name.
pub const SUBCOMMANDS: &[&str] = &[
    "difftool",
    "diff",
    "mergetool",
    "merge",
    "setup",
    "uninstall",
];

pub const DIFF_USAGE: &str = "\
Usage: fuji difftool [--path NAME] LEFT RIGHT

Shows the differences between two files, or two directories
(`git difftool -d`), in a Fuji window and waits until it is closed.
KDiff3 (--L1/--L2) and Meld (-L/--label) arguments are accepted too.";

pub const MERGE_USAGE: &str = "\
Usage: fuji mergetool --base BASE --local LOCAL --remote REMOTE --merged MERGED
       fuji mergetool -o MERGED [BASE] LOCAL REMOTE          (KDiff3 order)
       fuji mergetool LOCAL BASE REMOTE --output MERGED      (Meld order)

Resolves the conflicts of MERGED in a Fuji window. Exits 0 when the file is
saved as resolved and 1 when the window is closed without resolving.";

pub const SETUP_USAGE: &str = "\
Usage: fuji setup [--global | --local | --repo DIR | --file PATH] [--dry-run]
       fuji uninstall [--global | --local | --repo DIR | --file PATH] [--dry-run]

setup makes Fuji git's diff and merge tool (diff.tool, merge.tool,
difftool.fuji.*, mergetool.fuji.*) in ~/.gitconfig, or in one repository
with --local (the current one) or --repo. The values it replaces are kept
and uninstall puts them back. Running setup again changes nothing.

Options:
  --global      ~/.gitconfig (default)
  --local       the repository of the current directory
  --repo DIR    the repository of DIR
  --file PATH   a git config file
  --dry-run     print the git config commands without running them";

/// A parsed tool subcommand.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolCommand {
    Diff(DiffArgs),
    Merge(MergeArgs),
    Setup(SetupArgs),
    Uninstall(SetupArgs),
    /// `--help` of a subcommand: the text to print.
    Help(&'static str),
}

/// Parses `args` when the first one is a subcommand word; None otherwise.
pub fn parse(args: &[OsString]) -> Option<Result<ToolCommand, String>> {
    let first = args.first()?.to_str()?;
    if !SUBCOMMANDS.contains(&first) {
        return None;
    }
    let rest: Vec<String> = match args[1..]
        .iter()
        .map(|a| a.to_str().map(str::to_string))
        .collect::<Option<Vec<_>>>()
    {
        Some(v) => v,
        None => {
            // Non-UTF-8 paths: pass them through lossily is wrong, so say so.
            return Some(Err("arguments must be valid UTF-8".into()));
        }
    };
    Some(match first {
        "difftool" | "diff" => parse_diff(&rest),
        "mergetool" | "merge" => parse_merge(&rest),
        "setup" => {
            parse_setup(&rest).map(|a| a.map_or(ToolCommand::Help(SETUP_USAGE), ToolCommand::Setup))
        }
        _ => parse_setup(&rest)
            .map(|a| a.map_or(ToolCommand::Help(SETUP_USAGE), ToolCommand::Uninstall)),
    })
}

/// Splits `--opt=value` into (`--opt`, Some(value)).
fn split_eq(arg: &str) -> (&str, Option<&str>) {
    match arg.split_once('=') {
        Some((k, v)) if k.starts_with("--") => (k, Some(v)),
        _ => (arg, None),
    }
}

/// Walks `args`, handing options to `opt` (which may take a value with
/// `next`) and collecting positionals.
fn walk(
    args: &[String],
    mut opt: impl FnMut(&str, &mut dyn FnMut() -> Result<String, String>) -> Result<bool, String>,
) -> Result<Vec<String>, String> {
    let mut positional = Vec::new();
    let mut i = 0;
    let mut options = true;
    while i < args.len() {
        let arg = &args[i];
        i += 1;
        if !options || arg == "-" || !arg.starts_with('-') {
            positional.push(arg.clone());
            continue;
        }
        if arg == "--" {
            options = false;
            continue;
        }
        let (name, inline) = split_eq(arg);
        let mut inline = inline.map(str::to_string);
        let mut next = || -> Result<String, String> {
            if let Some(v) = inline.take() {
                return Ok(v);
            }
            let v = args
                .get(i)
                .cloned()
                .ok_or_else(|| format!("option '{name}' needs a value"))?;
            i += 1;
            Ok(v)
        };
        if !opt(name, &mut next)? {
            return Err(format!("unknown option '{arg}'"));
        }
    }
    Ok(positional)
}

/// Options KDiff3 and Meld take that change nothing here.
const IGNORED_FLAGS: &[&str] = &[
    "--auto",
    "--qall",
    "-m",
    "--merge",
    "--auto-merge",
    "--newtab",
    "--diff",
    "-n",
    "--new-window",
];

fn parse_diff(args: &[String]) -> Result<ToolCommand, String> {
    let mut path = None;
    let (mut l1, mut l2) = (None, None);
    let mut labels: Vec<String> = Vec::new();
    let mut help = false;
    let positional = walk(args, |name, next| {
        match name {
            "-h" | "--help" => help = true,
            "--path" => path = Some(next()?),
            "--L1" => l1 = Some(next()?),
            "--L2" => l2 = Some(next()?),
            "-L" | "--label" => labels.push(next()?),
            "--cs" | "--fname" => {
                next()?;
            }
            n if IGNORED_FLAGS.contains(&n) => {}
            _ => return Ok(false),
        }
        Ok(true)
    })?;
    if help {
        return Ok(ToolCommand::Help(DIFF_USAGE));
    }
    let [left, right] = positional.as_slice() else {
        return Err(format!(
            "difftool takes two paths, got {}\n\n{DIFF_USAGE}",
            positional.len()
        ));
    };
    let label = path
        .filter(|p| !p.trim().is_empty())
        .or_else(|| pair_label(l1.as_deref(), l2.as_deref()))
        .or_else(|| {
            pair_label(
                labels.first().map(String::as_str),
                labels.get(1).map(String::as_str),
            )
        });
    Ok(ToolCommand::Diff(DiffArgs {
        left: PathBuf::from(left),
        right: PathBuf::from(right),
        label,
    }))
}

/// One name for a pair of side labels: git's KDiff3 call passes
/// `"file (A)"` and `"file (B)"`.
fn pair_label(a: Option<&str>, b: Option<&str>) -> Option<String> {
    let strip = |s: &str| {
        let s = s.trim();
        for suffix in [" (A)", " (B)", " (Base)", " (Local)", " (Remote)"] {
            if let Some(x) = s.strip_suffix(suffix) {
                return x.to_string();
            }
        }
        s.to_string()
    };
    match (
        a.map(strip).filter(|s| !s.is_empty()),
        b.map(strip).filter(|s| !s.is_empty()),
    ) {
        (Some(a), Some(b)) if a == b => Some(a),
        (Some(a), Some(b)) => Some(format!("{a} → {b}")),
        (Some(a), None) | (None, Some(a)) => Some(a),
        (None, None) => None,
    }
}

/// Which side a git temporary file is (`name_BASE_1234.ext`).
fn git_temp_side(path: &str) -> Option<&'static str> {
    let name = Path::new(path).file_name()?.to_str()?;
    ["BASE", "LOCAL", "REMOTE"]
        .into_iter()
        .find(|side| name.contains(&format!("_{side}_")) || name.contains(&format!(".{side}.")))
}

fn parse_merge(args: &[String]) -> Result<ToolCommand, String> {
    let (mut base, mut local, mut remote, mut merged) = (None, None, None, None);
    let mut labels = MergeLabels::default();
    let mut meld_labels: Vec<String> = Vec::new();
    let (mut kdiff3, mut meld) = (false, false);
    let mut help = false;
    let positional = walk(args, |name, next| {
        match name {
            "-h" | "--help" => help = true,
            "--base" | "-b" => base = Some(next()?),
            "--local" => local = Some(next()?),
            "--remote" => remote = Some(next()?),
            "--merged" => merged = Some(next()?),
            "-o" | "--out" => {
                kdiff3 = true;
                merged = Some(next()?)
            }
            "--output" => merged = Some(next()?),
            "--label-base" => labels.base = Some(next()?),
            "--label-local" => labels.local = Some(next()?),
            "--label-remote" => labels.remote = Some(next()?),
            "--L1" => {
                kdiff3 = true;
                labels.base = Some(next()?)
            }
            "--L2" => {
                kdiff3 = true;
                labels.local = Some(next()?)
            }
            "--L3" => {
                kdiff3 = true;
                labels.remote = Some(next()?)
            }
            "-L" | "--label" => {
                meld = true;
                meld_labels.push(next()?)
            }
            "--auto-merge" => meld = true,
            "--auto" | "--qall" => kdiff3 = true,
            "--cs" | "--fname" => {
                next()?;
            }
            n if IGNORED_FLAGS.contains(&n) => {}
            _ => return Ok(false),
        }
        Ok(true)
    })?;
    if help {
        return Ok(ToolCommand::Help(MERGE_USAGE));
    }
    let base_given = base.is_some();
    let mut rest = positional.into_iter();
    match (base_given, local.is_some(), remote.is_some(), rest.len()) {
        (_, true, true, 0) => {}
        (true, false, false, 2) => {
            local = rest.next();
            remote = rest.next();
        }
        (false, false, false, 2) => {
            local = rest.next();
            remote = rest.next();
        }
        (false, false, false, 3) => {
            let files: Vec<String> = rest.collect();
            let sides: Vec<_> = files.iter().map(|f| git_temp_side(f)).collect();
            let by_name = |side| {
                sides
                    .iter()
                    .position(|s| *s == Some(side))
                    .map(|i| files[i].clone())
            };
            let named = [by_name("BASE"), by_name("LOCAL"), by_name("REMOTE")];
            let meld_order = meld && !kdiff3;
            let (b, l, r) = if let [Some(b), Some(l), Some(r)] = named {
                (b, l, r)
            } else if meld_order {
                (files[1].clone(), files[0].clone(), files[2].clone())
            } else {
                (files[0].clone(), files[1].clone(), files[2].clone())
            };
            if meld_order {
                // Meld's -L labels follow its file order: local, base, remote.
                let mut it = meld_labels.drain(..);
                labels.local = labels.local.take().or(it.next());
                labels.base = labels.base.take().or(it.next());
                labels.remote = labels.remote.take().or(it.next());
            }
            base = Some(b);
            local = Some(l);
            remote = Some(r);
        }
        (_, _, _, n) => {
            return Err(format!(
                "mergetool needs the local, remote and merged files (and the base when there is one); got {n} file argument(s)\n\n{MERGE_USAGE}"
            ));
        }
    }
    if !meld_labels.is_empty() {
        // Two files with Meld labels: local, remote.
        let mut it = meld_labels.into_iter();
        labels.local = labels.local.take().or(it.next());
        labels.remote = labels.remote.take().or(it.next());
    }
    let Some(merged) = merged else {
        return Err(format!(
            "mergetool needs the file to write the result to (--merged, -o or --output)\n\n{MERGE_USAGE}"
        ));
    };
    let blank = |l: &mut Option<String>| {
        if l.as_deref().is_some_and(|s| s.trim().is_empty()) {
            *l = None;
        }
    };
    blank(&mut labels.base);
    blank(&mut labels.local);
    blank(&mut labels.remote);
    Ok(ToolCommand::Merge(MergeArgs {
        base: base.filter(|b| !b.is_empty()).map(PathBuf::from),
        local: PathBuf::from(local.unwrap_or_default()),
        remote: PathBuf::from(remote.unwrap_or_default()),
        merged: PathBuf::from(merged),
        labels,
    }))
}

/// None = `--help`.
fn parse_setup(args: &[String]) -> Result<Option<SetupArgs>, String> {
    let mut scope = None;
    let mut dry_run = false;
    let mut help = false;
    let mut set = |s: ScopeArg| -> Result<(), String> {
        if scope.replace(s).is_some() {
            return Err("give only one of --global, --local, --repo and --file".into());
        }
        Ok(())
    };
    let positional = walk(args, |name, next| {
        match name {
            "-h" | "--help" => help = true,
            "--global" => set(ScopeArg::Global)?,
            "--local" => set(ScopeArg::Repo(PathBuf::from(".")))?,
            "--repo" => set(ScopeArg::Repo(PathBuf::from(next()?)))?,
            "--file" | "-f" => set(ScopeArg::File(PathBuf::from(next()?)))?,
            "--dry-run" | "-n" => dry_run = true,
            _ => return Ok(false),
        }
        Ok(true)
    })?;
    if help {
        return Ok(None);
    }
    if let Some(p) = positional.first() {
        return Err(format!("unexpected argument '{p}'\n\n{SETUP_USAGE}"));
    }
    Ok(Some(SetupArgs {
        scope: scope.unwrap_or(ScopeArg::Global),
        dry_run,
    }))
}

// ---------------------------------------------------------------------------
// setup / uninstall

/// Absolute `p` against `cwd`.
pub fn absolute(p: &Path, cwd: &Path) -> PathBuf {
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        cwd.join(p)
    }
}

fn scope_of(arg: &ScopeArg, cwd: &Path) -> Result<Scope, String> {
    Ok(match arg {
        ScopeArg::Global => Scope::Global,
        ScopeArg::File(f) => Scope::File(absolute(f, cwd)),
        ScopeArg::Repo(d) => {
            let dir = absolute(d, cwd);
            let dir = git_core::cli::canonicalize(&dir)
                .map_err(|e| format!("{}: {}", dir.display(), e.to_string().to_lowercase()))?;
            let root = crate::cli::repo_root(&dir)
                .ok_or_else(|| format!("{} is not inside a git repository", dir.display()))?;
            Scope::Local(root)
        }
    })
}

/// Runs `fuji setup` (`install`) or `fuji uninstall`; returns the exit code.
pub fn run_setup(args: &SetupArgs, install: bool, exe: &Path, cwd: &Path) -> i32 {
    let result = (|| -> Result<Vec<String>, String> {
        let scope = scope_of(&args.scope, cwd)?;
        let plan = if install {
            tool_config::plan_setup(&scope, exe)
        } else {
            tool_config::plan_uninstall(&scope)
        }
        .map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        let place = scope.describe();
        if plan.is_empty() {
            out.push(if install {
                format!("Fuji is already git's diff and merge tool in {place}.")
            } else {
                format!("Fuji isn't set up in {place}; nothing to do.")
            });
            return Ok(out);
        }
        if args.dry_run {
            out.push(format!("Would run ({place}):"));
            out.extend(plan.iter().map(|c| format!("  {}", c.command(&scope))));
            return Ok(out);
        }
        tool_config::apply(&scope, &plan).map_err(|e| e.to_string())?;
        if install {
            out.push(format!("Fuji is now git's diff and merge tool in {place}."));
            out.push("Try `git difftool` or, during a merge, `git mergetool`.".into());
            out.push("`fuji uninstall` puts the previous settings back.".into());
        } else {
            out.push(format!(
                "Removed Fuji's diff and merge tool settings from {place}."
            ));
        }
        Ok(out)
    })();
    match result {
        Ok(lines) => {
            for l in lines {
                println!("{l}");
            }
            0
        }
        Err(e) => {
            eprintln!("fuji: {e}");
            1
        }
    }
}

// ---------------------------------------------------------------------------
// No GUI

/// True when no window can be shown: `FUJI_NO_GUI` is set, an SSH session
/// (macOS), or no display (Linux). `FUJI_FORCE_GUI` overrides.
pub fn headless() -> bool {
    let env = |k: &str| std::env::var_os(k).is_some_and(|v| !v.is_empty());
    headless_with(env)
}

fn headless_with(env: impl Fn(&str) -> bool) -> bool {
    if env("FUJI_FORCE_GUI") {
        return false;
    }
    if env("FUJI_NO_GUI") {
        return true;
    }
    if cfg!(target_os = "macos") {
        env("SSH_CONNECTION") || env("SSH_TTY")
    } else if cfg!(target_os = "linux") {
        !env("DISPLAY") && !env("WAYLAND_DISPLAY")
    } else {
        false
    }
}

/// `fuji difftool` without a window: prints the diff in the terminal.
pub fn diff_in_terminal(args: &DiffArgs) -> i32 {
    let sides = git_core::no_index::Sides {
        left: args.left.clone(),
        right: args.right.clone(),
        label: args.label.clone(),
    };
    match git_core::no_index::print_diff(&sides) {
        // 1 = the sides differ.
        Ok(s) if matches!(s.code(), Some(0 | 1)) => 0,
        Ok(s) => s.code().unwrap_or(1),
        Err(e) => {
            eprintln!("fuji: couldn't run git diff ({e})");
            1
        }
    }
}

/// Checks that the input files exist (the merged file may be missing only
/// when there is nothing to merge, which git never does).
pub fn check_diff(args: &DiffArgs) -> Result<(), String> {
    for p in [&args.left, &args.right] {
        if !git_core::no_index::is_null(p) && !p.exists() {
            return Err(format!("{}: no such file or directory", p.display()));
        }
    }
    Ok(())
}

pub fn check_merge(args: &MergeArgs) -> Result<(), String> {
    let mut files = vec![&args.local, &args.remote, &args.merged];
    if let Some(b) = &args.base {
        files.push(b);
    }
    for p in files {
        if !git_core::no_index::is_null(p) && !p.is_file() {
            return Err(format!("{}: no such file", p.display()));
        }
    }
    Ok(())
}

impl DiffArgs {
    /// Paths made absolute against `cwd` (the window outlives nothing, but
    /// git may run us from a subdirectory).
    pub fn absolute(mut self, cwd: &Path) -> Self {
        if !git_core::no_index::is_null(&self.left) {
            self.left = absolute(&self.left, cwd);
        }
        if !git_core::no_index::is_null(&self.right) {
            self.right = absolute(&self.right, cwd);
        }
        self
    }
}

impl MergeArgs {
    pub fn absolute(mut self, cwd: &Path) -> Self {
        let abs = |p: &PathBuf| {
            if git_core::no_index::is_null(p) {
                p.clone()
            } else {
                absolute(p, cwd)
            }
        };
        self.base = self.base.as_ref().map(abs);
        self.local = abs(&self.local);
        self.remote = abs(&self.remote);
        self.merged = abs(&self.merged);
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(a: &[&str]) -> Option<Result<ToolCommand, String>> {
        let v: Vec<OsString> = a.iter().map(OsString::from).collect();
        parse(&v)
    }

    fn diff(a: &[&str]) -> DiffArgs {
        match run(a).unwrap().unwrap() {
            ToolCommand::Diff(d) => d,
            other => panic!("{other:?}"),
        }
    }

    fn merge(a: &[&str]) -> MergeArgs {
        match run(a).unwrap().unwrap() {
            ToolCommand::Merge(m) => m,
            other => panic!("{other:?}"),
        }
    }

    fn p(s: &str) -> PathBuf {
        PathBuf::from(s)
    }

    #[test]
    fn only_subcommand_words_are_tool_commands() {
        assert_eq!(run(&[]), None);
        assert_eq!(run(&["some/repo"]), None);
        assert_eq!(run(&["./setup"]), None);
        assert!(run(&["setup"]).is_some());
    }

    #[test]
    fn difftool_forms() {
        assert_eq!(
            diff(&["difftool", "--path", "src/a.rs", "/tmp/x", "src/a.rs"]),
            DiffArgs {
                left: p("/tmp/x"),
                right: p("src/a.rs"),
                label: Some("src/a.rs".into())
            }
        );
        // KDiff3 as git calls it.
        assert_eq!(
            diff(&[
                "diff", "--auto", "--L1", "a.rs (A)", "--L2", "a.rs (B)", "l", "r"
            ])
            .label,
            Some("a.rs".into())
        );
        // Meld.
        assert_eq!(
            diff(&["difftool", "-L", "old", "--label=new", "l", "r"]).label,
            Some("old → new".into())
        );
        // dir diff: empty $MERGED.
        assert_eq!(
            diff(&["difftool", "--path", "", "left", "right"]).label,
            None
        );
        assert!(run(&["difftool", "a"]).unwrap().is_err());
        assert!(run(&["difftool", "--bogus", "a", "b"]).unwrap().is_err());
        assert_eq!(
            run(&["difftool", "--help"]),
            Some(Ok(ToolCommand::Help(DIFF_USAGE)))
        );
    }

    #[test]
    fn mergetool_native_form() {
        assert_eq!(
            merge(&[
                "mergetool",
                "--base",
                "b",
                "--local",
                "l",
                "--remote",
                "r",
                "--merged",
                "m"
            ]),
            MergeArgs {
                base: Some(p("b")),
                local: p("l"),
                remote: p("r"),
                merged: p("m"),
                labels: MergeLabels::default()
            }
        );
        // No common ancestor: git passes an empty $BASE.
        let m = merge(&[
            "mergetool",
            "--base=",
            "--local",
            "l",
            "--remote",
            "r",
            "--merged",
            "m",
        ]);
        assert_eq!(m.base, None);
    }

    #[test]
    fn mergetool_kdiff3_form() {
        let m = merge(&[
            "merge",
            "--auto",
            "--L1",
            "a.rs (Base)",
            "--L2",
            "a.rs (Local)",
            "--L3",
            "a.rs (Remote)",
            "-o",
            "a.rs",
            "b",
            "l",
            "r",
        ]);
        assert_eq!(
            (m.base, m.local, m.remote, m.merged),
            (Some(p("b")), p("l"), p("r"), p("a.rs"))
        );
        assert_eq!(m.labels.local.as_deref(), Some("a.rs (Local)"));
        // Without a base.
        let m = merge(&["merge", "-o", "out", "l", "r"]);
        assert_eq!((m.base, m.local, m.remote), (None, p("l"), p("r")));
        // -b BASE.
        let m = merge(&["merge", "-b", "b", "l", "r", "--out", "o"]);
        assert_eq!((m.base, m.local, m.remote), (Some(p("b")), p("l"), p("r")));
    }

    #[test]
    fn mergetool_meld_form() {
        let m = merge(&[
            "merge",
            "--auto-merge",
            "-L",
            "ours",
            "-L",
            "base",
            "-L",
            "theirs",
            "l",
            "b",
            "r",
            "--output=m",
        ]);
        assert_eq!(
            (m.base, m.local, m.remote, m.merged),
            (Some(p("b")), p("l"), p("r"), p("m"))
        );
        assert_eq!(
            m.labels,
            MergeLabels {
                base: Some("base".into()),
                local: Some("ours".into()),
                remote: Some("theirs".into())
            }
        );
    }

    #[test]
    fn mergetool_order_from_git_temp_names() {
        // Meld order but no Meld flags: git's names decide.
        let m = merge(&[
            "merge",
            "./a_LOCAL_12.rs",
            "./a_BASE_12.rs",
            "./a_REMOTE_12.rs",
            "-o",
            "a.rs",
        ]);
        assert_eq!(m.base, Some(p("./a_BASE_12.rs")));
        assert_eq!(m.local, p("./a_LOCAL_12.rs"));
        assert_eq!(m.remote, p("./a_REMOTE_12.rs"));
    }

    #[test]
    fn mergetool_errors() {
        assert!(
            run(&["mergetool", "l", "r"])
                .unwrap()
                .unwrap_err()
                .contains("--merged")
        );
        assert!(run(&["mergetool", "-o", "m", "x"]).unwrap().is_err());
    }

    #[test]
    fn setup_arguments() {
        assert_eq!(
            run(&["setup"]),
            Some(Ok(ToolCommand::Setup(SetupArgs {
                scope: ScopeArg::Global,
                dry_run: false
            })))
        );
        assert_eq!(
            run(&["uninstall", "--local", "--dry-run"]),
            Some(Ok(ToolCommand::Uninstall(SetupArgs {
                scope: ScopeArg::Repo(p(".")),
                dry_run: true
            })))
        );
        assert!(run(&["setup", "--global", "--local"]).unwrap().is_err());
        assert!(run(&["setup", "extra"]).unwrap().is_err());
        assert_eq!(
            run(&["setup", "-h"]),
            Some(Ok(ToolCommand::Help(SETUP_USAGE)))
        );
    }

    #[test]
    fn setup_and_uninstall_a_config_file() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("cfg");
        let args = SetupArgs {
            scope: ScopeArg::File(file.clone()),
            dry_run: true,
        };
        assert_eq!(run_setup(&args, true, Path::new("/x/fuji"), dir.path()), 0);
        assert!(!file.exists(), "dry run writes nothing");
        let args = SetupArgs {
            dry_run: false,
            ..args
        };
        assert_eq!(run_setup(&args, true, Path::new("/x/fuji"), dir.path()), 0);
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(text.contains("tool = fuji"), "{text}");
        assert_eq!(run_setup(&args, false, Path::new("/x/fuji"), dir.path()), 0);
        let text = std::fs::read_to_string(&file).unwrap_or_default();
        assert!(!text.contains("fuji"), "{text}");
    }

    #[test]
    fn headless_detection() {
        let with = |vars: &[&str]| {
            let vars: Vec<String> = vars.iter().map(|s| s.to_string()).collect();
            headless_with(move |k| vars.iter().any(|v| v == k))
        };
        assert!(with(&["FUJI_NO_GUI", "DISPLAY", "WAYLAND_DISPLAY"]));
        assert!(!with(&["FUJI_NO_GUI", "FUJI_FORCE_GUI"]));
        if cfg!(target_os = "linux") {
            assert!(with(&[]));
            assert!(!with(&["WAYLAND_DISPLAY"]));
        }
        if cfg!(target_os = "macos") {
            assert!(!with(&[]));
            assert!(with(&["SSH_CONNECTION"]));
        }
    }
}
