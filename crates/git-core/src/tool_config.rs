//! `fuji setup` / `fuji uninstall`: registers Fuji as git's difftool and
//! mergetool in one config file, and puts things back afterwards.
//!
//! Setup writes `diff.tool`, `merge.tool`, `difftool.fuji.cmd`,
//! `mergetool.fuji.cmd` and `mergetool.fuji.trustExitCode`. The values those
//! keys had before the first setup are kept in the same file under
//! `fuji.setup.*` (with `fuji.setup.installed = true`), so running setup
//! again never records Fuji's own values as "previous", and uninstall can
//! restore what was there. Uninstall only touches `diff.tool` /
//! `merge.tool` when they still say `fuji` (a tool picked later is left
//! alone).
//!
//! Everything is planned first ([`plan_setup`], [`plan_uninstall`]) so
//! `--dry-run` can print the exact `git config` commands, then applied with
//! [`apply`].

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use crate::cli::Git;
use crate::error::{Error, Result};

/// The tool name in git config (`git difftool -t fuji`).
pub const TOOL: &str = "fuji";

/// Which config file setup writes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Scope {
    /// `~/.gitconfig` (`git config --global`).
    Global,
    /// The repository containing this directory (`git config --local`).
    Local(PathBuf),
    /// An explicit file (`git config --file`), for tests.
    File(PathBuf),
}

impl Scope {
    fn args(&self) -> Vec<OsString> {
        match self {
            Scope::Global => vec!["--global".into()],
            Scope::Local(_) => vec!["--local".into()],
            Scope::File(p) => vec!["--file".into(), p.as_os_str().to_owned()],
        }
    }

    fn dir(&self) -> PathBuf {
        match self {
            Scope::Local(d) => d.clone(),
            _ => std::env::temp_dir(),
        }
    }

    /// The flag as the user would type it, for messages.
    pub fn flag(&self) -> String {
        match self {
            Scope::Global => "--global".into(),
            Scope::Local(_) => "--local".into(),
            Scope::File(p) => format!("--file {}", sh_quote(&p.display().to_string())),
        }
    }

    /// Human name: "global config", "repository config".
    pub fn describe(&self) -> String {
        match self {
            Scope::Global => "your global git config".into(),
            Scope::Local(d) => format!("the git config of {}", d.display()),
            Scope::File(p) => p.display().to_string(),
        }
    }
}

/// One planned change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    Set {
        key: String,
        value: String,
    },
    Unset {
        key: String,
    },
    /// Removes a section that has no keys left (or only Fuji's).
    RemoveSection {
        section: String,
    },
}

impl Change {
    fn set(key: &str, value: impl Into<String>) -> Self {
        Change::Set {
            key: key.into(),
            value: value.into(),
        }
    }
    fn unset(key: &str) -> Self {
        Change::Unset { key: key.into() }
    }

    /// The `git config` command this change runs, for `--dry-run`.
    pub fn command(&self, scope: &Scope) -> String {
        let s = scope.flag();
        match self {
            Change::Set { key, value } => format!("git config {s} {key} {}", sh_quote(value)),
            Change::Unset { key } => format!("git config {s} --unset {key}"),
            Change::RemoveSection { section } => {
                format!("git config {s} --remove-section {section}")
            }
        }
    }
}

/// The keys Fuji manages and where their previous value is kept.
const KEYS: [(&str, &str); 5] = [
    ("diff.tool", "fuji.setup.difftool"),
    ("merge.tool", "fuji.setup.mergetool"),
    ("difftool.fuji.cmd", "fuji.setup.difftoolcmd"),
    ("mergetool.fuji.cmd", "fuji.setup.mergetoolcmd"),
    ("mergetool.fuji.trustExitCode", "fuji.setup.trustexitcode"),
];
const INSTALLED: &str = "fuji.setup.installed";
/// Sections left empty after uninstall are removed.
const SECTIONS: [&str; 3] = ["difftool.fuji", "mergetool.fuji", "fuji.setup"];

/// Quotes `s` for a POSIX shell (git runs tool commands with `sh`).
pub fn sh_quote(s: &str) -> String {
    if !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || "/._-+=:,@".contains(c))
    {
        return s.to_string();
    }
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// `difftool.fuji.cmd` for the executable at `exe`.
pub fn difftool_cmd(exe: &Path) -> String {
    format!(
        "{} difftool --path \"$MERGED\" \"$LOCAL\" \"$REMOTE\"",
        sh_quote(&exe.display().to_string())
    )
}

/// `mergetool.fuji.cmd` for the executable at `exe`.
pub fn mergetool_cmd(exe: &Path) -> String {
    format!(
        "{} mergetool --base \"$BASE\" --local \"$LOCAL\" --remote \"$REMOTE\" --merged \"$MERGED\"",
        sh_quote(&exe.display().to_string())
    )
}

/// The value each managed key should have after setup.
fn desired(exe: &Path) -> [(&'static str, String); 5] {
    [
        ("diff.tool", TOOL.to_string()),
        ("merge.tool", TOOL.to_string()),
        ("difftool.fuji.cmd", difftool_cmd(exe)),
        ("mergetool.fuji.cmd", mergetool_cmd(exe)),
        ("mergetool.fuji.trustExitCode", "true".to_string()),
    ]
}

/// Reads one key (`None` when unset).
pub fn get(scope: &Scope, key: &str) -> Result<Option<String>> {
    let dir = scope.dir();
    let out = Git::read(&dir)
        .arg("config")
        .args(scope.args())
        .args(["--get", key])
        .output()?;
    match out.code {
        Some(0) => Ok(Some(out.stdout_str().trim_end_matches('\n').to_string())),
        // 1 = the key isn't set.
        Some(1) => Ok(None),
        _ => Err(config_error(&format!("--get {key}"), &out)),
    }
}

fn config_error(args: &str, out: &crate::cli::Output) -> Error {
    Error::Git {
        args: format!("config {args}"),
        code: out.code,
        stderr: out.stderr.trim().to_string(),
        stdout: out.stdout_str(),
    }
}

fn section_has_keys(scope: &Scope, section: &str) -> Result<bool> {
    let dir = scope.dir();
    let pattern = format!("^{}\\.", section.replace('.', "\\."));
    let out = Git::read(&dir)
        .arg("config")
        .args(scope.args())
        .args(["--get-regexp", &pattern])
        .output()?;
    Ok(out.success() && !out.stdout.is_empty())
}

/// Whether `scope` currently names Fuji as both tools.
pub fn is_installed(scope: &Scope) -> Result<bool> {
    Ok(get(scope, "diff.tool")?.as_deref() == Some(TOOL)
        && get(scope, "merge.tool")?.as_deref() == Some(TOOL)
        && get(scope, "difftool.fuji.cmd")?.is_some()
        && get(scope, "mergetool.fuji.cmd")?.is_some())
}

/// What `fuji setup` would change. Empty when everything is already set.
pub fn plan_setup(scope: &Scope, exe: &Path) -> Result<Vec<Change>> {
    let installed = get(scope, INSTALLED)?.is_some();
    let mut plan = Vec::new();
    if !installed {
        for (key, backup) in KEYS {
            if let Some(v) = get(scope, key)? {
                plan.push(Change::set(backup, v));
            }
        }
        plan.push(Change::set(INSTALLED, "true"));
    }
    for (key, value) in desired(exe) {
        if get(scope, key)?.as_deref() != Some(value.as_str()) {
            plan.push(Change::set(key, value));
        }
    }
    Ok(plan)
}

/// What `fuji uninstall` would change. Empty when there is nothing of
/// Fuji's in `scope`.
pub fn plan_uninstall(scope: &Scope) -> Result<Vec<Change>> {
    let mut plan = Vec::new();
    for (key, backup) in KEYS {
        let current = get(scope, key)?;
        let previous = get(scope, backup)?;
        let ours = match key {
            // A tool picked after setup is the user's choice: keep it.
            "diff.tool" | "merge.tool" => current.as_deref() == Some(TOOL),
            _ => current.is_some(),
        };
        if !ours {
            continue;
        }
        match previous {
            Some(p) if Some(&p) != current.as_ref() => plan.push(Change::set(key, p)),
            Some(_) => {}
            None => plan.push(Change::unset(key)),
        }
    }
    let had_backup = get(scope, INSTALLED)?.is_some()
        || KEYS
            .iter()
            .map(|(_, b)| get(scope, b))
            .collect::<Result<Vec<_>>>()?
            .iter()
            .any(Option::is_some);
    if had_backup {
        plan.push(Change::RemoveSection {
            section: "fuji.setup".into(),
        });
    }
    if !plan.is_empty() {
        for section in ["difftool.fuji", "mergetool.fuji"] {
            plan.push(Change::RemoveSection {
                section: section.into(),
            });
        }
    }
    Ok(plan)
}

/// Runs `plan` against `scope`. Removing a section only happens when no
/// keys are left in it (other `difftool.fuji.*` keys the user added stay).
pub fn apply(scope: &Scope, plan: &[Change]) -> Result<()> {
    let dir = scope.dir();
    for change in plan {
        match change {
            Change::Set { key, value } => {
                let out = Git::new(&dir)
                    .arg("config")
                    .args(scope.args())
                    .args(["--replace-all", key, value])
                    .output()?;
                if !out.success() {
                    return Err(config_error(&format!("{key} …"), &out));
                }
            }
            Change::Unset { key } => {
                let out = Git::new(&dir)
                    .arg("config")
                    .args(scope.args())
                    .args(["--unset-all", key])
                    .output()?;
                // 5 = it wasn't set.
                if !out.success() && out.code != Some(5) {
                    return Err(config_error(&format!("--unset-all {key}"), &out));
                }
            }
            Change::RemoveSection { section } => {
                let remove = section == "fuji.setup" || !section_has_keys(scope, section)?;
                if !remove {
                    continue;
                }
                // Fails when the section doesn't exist: nothing to remove.
                let _ = Git::new(&dir)
                    .arg("config")
                    .args(scope.args())
                    .args(["--remove-section", section])
                    .output()?;
            }
        }
    }
    // Empty headers git leaves behind after the last key is unset.
    if plan
        .iter()
        .any(|c| matches!(c, Change::RemoveSection { .. }))
    {
        for section in SECTIONS {
            if !section_has_keys(scope, section)? {
                let _ = Git::new(&dir)
                    .arg("config")
                    .args(scope.args())
                    .args(["--remove-section", section])
                    .output()?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file_scope() -> (tempfile::TempDir, Scope, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("gitconfig");
        (dir, Scope::File(path.clone()), path)
    }

    fn set(scope: &Scope, key: &str, value: &str) {
        apply(scope, &[Change::set(key, value)]).unwrap();
    }

    #[test]
    fn quotes_for_sh() {
        assert_eq!(sh_quote("/usr/local/bin/fuji"), "/usr/local/bin/fuji");
        assert_eq!(
            sh_quote("/Applications/My Apps/Fuji.app/Contents/MacOS/fuji"),
            "'/Applications/My Apps/Fuji.app/Contents/MacOS/fuji'"
        );
        assert_eq!(sh_quote("it's"), r"'it'\''s'");
        assert_eq!(
            mergetool_cmd(Path::new("/x/fuji")),
            "/x/fuji mergetool --base \"$BASE\" --local \"$LOCAL\" --remote \"$REMOTE\" --merged \"$MERGED\""
        );
        assert_eq!(
            difftool_cmd(Path::new("/x y/fuji")),
            "'/x y/fuji' difftool --path \"$MERGED\" \"$LOCAL\" \"$REMOTE\""
        );
    }

    #[test]
    fn setup_on_a_clean_file_and_uninstall_leaves_it_clean() {
        let (_d, scope, path) = file_scope();
        let exe = Path::new("/Applications/Fuji.app/Contents/MacOS/fuji");
        let plan = plan_setup(&scope, exe).unwrap();
        assert!(plan.contains(&Change::set(INSTALLED, "true")));
        assert!(plan.contains(&Change::set("diff.tool", "fuji")));
        apply(&scope, &plan).unwrap();
        assert!(is_installed(&scope).unwrap());
        assert_eq!(
            get(&scope, "mergetool.fuji.trustexitcode")
                .unwrap()
                .as_deref(),
            Some("true")
        );
        // Idempotent.
        assert_eq!(plan_setup(&scope, exe).unwrap(), Vec::new());

        let undo = plan_uninstall(&scope).unwrap();
        apply(&scope, &undo).unwrap();
        assert!(!is_installed(&scope).unwrap());
        let left = std::fs::read_to_string(&path).unwrap_or_default();
        assert_eq!(left.trim(), "", "{left}");
        assert_eq!(plan_uninstall(&scope).unwrap(), Vec::new());
    }

    #[test]
    fn restores_previous_tools_and_keeps_unrelated_keys() {
        let (_d, scope, path) = file_scope();
        set(&scope, "diff.tool", "meld");
        set(&scope, "merge.tool", "kdiff3");
        set(&scope, "user.name", "Mee");
        set(&scope, "difftool.fuji.prompt", "false");
        let exe = Path::new("/opt/fuji");
        apply(&scope, &plan_setup(&scope, exe).unwrap()).unwrap();
        assert_eq!(get(&scope, "diff.tool").unwrap().as_deref(), Some("fuji"));

        // A second setup (e.g. the app moved) only updates the commands and
        // keeps the original backup.
        let exe2 = Path::new("/Applications/Fuji.app/Contents/MacOS/fuji");
        let again = plan_setup(&scope, exe2).unwrap();
        assert_eq!(
            again,
            vec![
                Change::set("difftool.fuji.cmd", difftool_cmd(exe2)),
                Change::set("mergetool.fuji.cmd", mergetool_cmd(exe2)),
            ]
        );
        apply(&scope, &again).unwrap();
        assert_eq!(
            get(&scope, "fuji.setup.difftool").unwrap().as_deref(),
            Some("meld")
        );

        apply(&scope, &plan_uninstall(&scope).unwrap()).unwrap();
        assert_eq!(get(&scope, "diff.tool").unwrap().as_deref(), Some("meld"));
        assert_eq!(
            get(&scope, "merge.tool").unwrap().as_deref(),
            Some("kdiff3")
        );
        assert_eq!(get(&scope, "user.name").unwrap().as_deref(), Some("Mee"));
        assert_eq!(get(&scope, "difftool.fuji.cmd").unwrap(), None);
        assert_eq!(get(&scope, "fuji.setup.installed").unwrap(), None);
        // The user's own key under difftool.fuji stays.
        assert_eq!(
            get(&scope, "difftool.fuji.prompt").unwrap().as_deref(),
            Some("false")
        );
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(!text.contains("[fuji"), "{text}");
        assert!(!text.contains("mergetool \"fuji\""), "{text}");
    }

    #[test]
    fn uninstall_keeps_a_tool_chosen_after_setup() {
        let (_d, scope, _) = file_scope();
        set(&scope, "merge.tool", "vimdiff");
        apply(&scope, &plan_setup(&scope, Path::new("/opt/fuji")).unwrap()).unwrap();
        set(&scope, "diff.tool", "opendiff");
        apply(&scope, &plan_uninstall(&scope).unwrap()).unwrap();
        assert_eq!(
            get(&scope, "diff.tool").unwrap().as_deref(),
            Some("opendiff")
        );
        assert_eq!(
            get(&scope, "merge.tool").unwrap().as_deref(),
            Some("vimdiff")
        );
    }

    #[test]
    fn dry_run_commands() {
        let scope = Scope::Global;
        assert_eq!(
            Change::set("diff.tool", "fuji").command(&scope),
            "git config --global diff.tool fuji"
        );
        assert_eq!(
            Change::set("difftool.fuji.cmd", difftool_cmd(Path::new("/x/fuji"))).command(&scope),
            "git config --global difftool.fuji.cmd '/x/fuji difftool --path \"$MERGED\" \"$LOCAL\" \"$REMOTE\"'"
        );
        assert_eq!(
            Change::unset("merge.tool").command(&Scope::Local(PathBuf::from("/r"))),
            "git config --local --unset merge.tool"
        );
    }

    #[test]
    fn local_scope_needs_a_repository() {
        let dir = tempfile::tempdir().unwrap();
        let scope = Scope::Local(dir.path().to_path_buf());
        if crate::repo::Repo::open(dir.path()).is_err() {
            assert!(plan_setup(&scope, Path::new("/x/fuji")).is_err());
        }
        let t = crate::testutil::TestRepo::new();
        let scope = Scope::Local(t.repo.workdir.clone());
        apply(&scope, &plan_setup(&scope, Path::new("/x/fuji")).unwrap()).unwrap();
        assert!(is_installed(&scope).unwrap());
        let cfg = std::fs::read_to_string(t.repo.git_dir.join("config")).unwrap();
        assert!(cfg.contains("[mergetool \"fuji\"]"), "{cfg}");
    }
}
