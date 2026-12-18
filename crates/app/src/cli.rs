//! Command line: `fuji [--new-window] [path…]`, path resolution, and the
//! `fuji` and `yama` shell launchers installed by "Fuji ▸ Install
//! Command Line Tools…".
//!
//! Paths are resolved against the current directory; a path inside a
//! repository opens the repository root (the nearest ancestor with a `.git`
//! entry, so worktrees and submodules open themselves).

use std::ffi::OsString;
use std::path::{Path, PathBuf};

pub const USAGE: &str = "\
Usage: fuji [--new-window] [PATH…]

Opens each PATH (a repository or any directory inside one) in a tab of the
running Fuji, or starts Fuji.

Options:
  -n, --new-window   open the paths in a new window
  -h, --help         show this help
  -V, --version      show the version

Git tools (see `fuji <command> --help`):
  fuji setup         make Fuji git's difftool and mergetool
  fuji uninstall     put git's previous difftool/mergetool back
  fuji difftool      compare two files or folders (git difftool runs this)
  fuji mergetool     resolve one conflicted file (git mergetool runs this)

Agents:
  fuji mcp           MCP server for coding agents in a worktree (stdio)";

/// `fuji mcp --help`.
pub const MCP_USAGE: &str = "\
Usage: fuji mcp

Runs Fuji's worktree board MCP server on stdin/stdout for a coding agent
working in a git worktree. Start it in the worktree (the agent's working
directory). Agents can report their status, read review comments, answer
them and see their diff against the base. They can't merge, rebase the
base branch or delete worktrees.

Add it to Claude Code:
  claude mcp add fuji -- fuji mcp";

/// Set by the launcher script: start the GUI detached from the terminal.
pub const DETACH_ENV: &str = "FUJI_DETACH";

/// Parsed command line.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CliArgs {
    /// Raw path arguments, in order.
    pub paths: Vec<OsString>,
    pub new_window: bool,
}

/// What `main` should do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Run(CliArgs),
    Help,
    Version,
}

/// Parses arguments (without the program name). `--` ends options.
pub fn parse(args: impl IntoIterator<Item = OsString>) -> Result<Command, String> {
    let mut out = CliArgs::default();
    let mut options = true;
    for arg in args {
        if options && let Some(s) = arg.to_str() {
            match s {
                "--" => {
                    options = false;
                    continue;
                }
                "-h" | "--help" => return Ok(Command::Help),
                "-V" | "--version" => return Ok(Command::Version),
                "-n" | "--new-window" => {
                    out.new_window = true;
                    continue;
                }
                // macOS passes this when launched from Finder.
                s if s.starts_with("-psn_") => continue,
                s if s.starts_with('-') && s.len() > 1 => {
                    return Err(format!("unknown option '{s}'"));
                }
                _ => {}
            }
        }
        out.paths.push(arg);
    }
    Ok(Command::Run(out))
}

/// Absolute, canonical path for `arg` (relative to `cwd`), moved up to the
/// repository root when it is inside one. Errors if it doesn't exist.
pub fn resolve(arg: &Path, cwd: &Path) -> Result<PathBuf, String> {
    let abs = if arg.is_absolute() {
        arg.to_path_buf()
    } else {
        cwd.join(arg)
    };
    let canon = git_core::cli::canonicalize(&abs)
        .map_err(|e| format!("{}: {}", abs.display(), e.to_string().to_lowercase()))?;
    let dir = if canon.is_dir() {
        canon
    } else {
        canon.parent().map(Path::to_path_buf).unwrap_or(canon)
    };
    Ok(repo_root(&dir).unwrap_or(dir))
}

/// The nearest ancestor of `dir` (itself included) that has a `.git` entry
/// (a directory, or a file for worktrees and submodules).
pub fn repo_root(dir: &Path) -> Option<PathBuf> {
    dir.ancestors()
        .find(|d| d.join(".git").exists())
        .map(Path::to_path_buf)
}

/// Resolves every path; failures are returned as messages (the rest open).
pub fn resolve_all(args: &CliArgs, cwd: &Path) -> (Vec<PathBuf>, Vec<String>) {
    let mut ok: Vec<PathBuf> = Vec::new();
    let mut errors = Vec::new();
    for a in &args.paths {
        match resolve(Path::new(a), cwd) {
            Ok(p) => {
                if !ok.contains(&p) {
                    ok.push(p)
                }
            }
            Err(e) => errors.push(e),
        }
    }
    (ok, errors)
}

// ---------------------------------------------------------------------------
// The `fuji` launcher

/// First line after the shebang; marks a file as our launcher (so we only
/// ever overwrite our own).
pub const LAUNCHER_MARKER: &str = "# fuji command line launcher (installed by Fuji)";

/// Quotes `s` for a POSIX shell (single quotes).
pub fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// The launcher script for the executable at `exe`.
pub fn launcher_script(exe: &Path) -> String {
    let exe = sh_quote(&exe.display().to_string());
    format!(
        "#!/bin/sh\n\
         {LAUNCHER_MARKER}\n\
         # Opens repositories in the running Fuji, or starts it.\n\
         FUJI={exe}\n\
         if [ ! -x \"$FUJI\" ]; then\n\
         \x20 echo \"fuji: $FUJI is missing; reinstall the command from Fuji's menu.\" >&2\n\
         \x20 exit 1\n\
         fi\n\
         {DETACH_ENV}=1 exec \"$FUJI\" \"$@\"\n"
    )
}

/// File name of the terminal app that ships next to `fuji`.
pub const TUI_NAME: &str = if cfg!(windows) { "yama.exe" } else { "yama" };

/// The terminal app's command.
pub const TUI_COMMAND: &str = "yama";

/// Its name up to Fuji 1.2. A launcher we wrote under this name is kept
/// working (it now runs yama, with a note to switch).
pub const OLD_TUI_COMMAND: &str = "fuji-tui";

/// First argument that makes the AppImage's `AppRun` start yama instead of
/// `fuji` (tools/release-linux.sh). Launchers written by Fuji 1.2 pass it
/// too, so it stays `--tui`.
pub const APPIMAGE_TUI_ARG: &str = "--tui";

/// The `yama` launcher script: runs `exe` (with `lead` first) in the
/// terminal it was started from.
pub fn tui_launcher_script(exe: &Path, lead: &[&str]) -> String {
    tui_script(exe, lead, TUI_COMMAND, "")
}

/// The `fuji-tui` launcher, for those who installed it before the rename:
/// runs yama like [`tui_launcher_script`] after a note on stderr.
pub fn old_tui_launcher_script(exe: &Path, lead: &[&str]) -> String {
    tui_script(
        exe,
        lead,
        OLD_TUI_COMMAND,
        &format!(
            "echo \"{OLD_TUI_COMMAND} is now called {TUI_COMMAND}; run {TUI_COMMAND} instead.\" >&2\n"
        ),
    )
}

fn tui_script(exe: &Path, lead: &[&str], name: &str, note: &str) -> String {
    let exe = sh_quote(&exe.display().to_string());
    let lead: String = lead.iter().map(|a| format!(" {}", sh_quote(a))).collect();
    format!(
        "#!/bin/sh\n\
         {LAUNCHER_MARKER}\n\
         # Runs yama, Fuji in the terminal.\n\
         YAMA={exe}\n\
         if [ ! -x \"$YAMA\" ]; then\n\
         \x20 echo \"{name}: $YAMA is missing; reinstall the command from Fuji's menu.\" >&2\n\
         \x20 exit 1\n\
         fi\n\
         {note}\
         exec \"$YAMA\"{lead} \"$@\"\n"
    )
}

/// The folder the launchers go in: `/usr/local/bin` on macOS,
/// `~/.local/bin` on Linux. None on Windows, where `fuji.exe` and
/// `yama.exe` are the commands (the installer can put their folder on
/// PATH).
pub fn launcher_dir() -> Option<PathBuf> {
    if cfg!(windows) {
        None
    } else if cfg!(target_os = "macos") {
        Some(PathBuf::from("/usr/local/bin"))
    } else {
        dirs::home_dir().map(|h| h.join(".local").join("bin"))
    }
}

/// One launcher to write: its script and where it goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Launcher {
    pub script: String,
    pub target: PathBuf,
}

/// The launchers for a Fuji running as `exe` (or from the AppImage file
/// `appimage`, whose inside is a temporary mount): `fuji`, and `yama` when
/// that ships with this copy (next to `exe`, or always in the AppImage).
/// A `fuji-tui` launcher that an older Fuji wrote in `dir` is rewritten to
/// run yama; nobody gets a new one.
pub fn launchers(exe: &Path, appimage: Option<&Path>, dir: &Path) -> Vec<Launcher> {
    let gui = appimage.unwrap_or(exe);
    let mut out = vec![Launcher {
        script: launcher_script(gui),
        target: dir.join("fuji"),
    }];
    let tui: Option<(PathBuf, &[&str])> = match appimage {
        Some(file) => Some((file.to_path_buf(), &[APPIMAGE_TUI_ARG])),
        None => {
            let sibling = exe.with_file_name(TUI_NAME);
            sibling.is_file().then_some((sibling, &[]))
        }
    };
    if let Some((tui, lead)) = tui {
        out.push(Launcher {
            script: tui_launcher_script(&tui, lead),
            target: dir.join(TUI_COMMAND),
        });
        let old = dir.join(OLD_TUI_COMMAND);
        if std::fs::read_to_string(&old).is_ok_and(|s| s.contains(LAUNCHER_MARKER)) {
            out.push(Launcher {
                script: old_tui_launcher_script(&tui, lead),
                target: old,
            });
        }
    }
    out
}

/// Outcome of [`install_launcher`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Install {
    /// Written (or already identical).
    Installed(PathBuf),
    /// The target directory isn't writable: the script was written to the
    /// temp file and needs an administrator copy (macOS: [`admin_install_command`]).
    NeedsAdmin { temp: PathBuf, target: PathBuf },
}

/// Writes the launcher to `target` (creating its directory). A file that
/// is not our launcher is never overwritten. `temp_dir` holds the script
/// when the target needs administrator rights.
#[cfg(test)]
pub fn install_launcher(exe: &Path, target: &Path, temp_dir: &Path) -> Result<Install, String> {
    install_script(&launcher_script(exe), target, temp_dir)
}

/// Writes `script` to `target` as [`install_launcher`] does.
pub fn install_script(script: &str, target: &Path, temp_dir: &Path) -> Result<Install, String> {
    if let Ok(existing) = std::fs::read_to_string(target) {
        if existing == script {
            return Ok(Install::Installed(target.to_path_buf()));
        }
        if !existing.contains(LAUNCHER_MARKER) {
            return Err(format!(
                "{} exists and is not Fuji's launcher; remove it first.",
                target.display()
            ));
        }
    } else if target.symlink_metadata().is_ok() {
        return Err(format!(
            "{} exists and is not Fuji's launcher; remove it first.",
            target.display()
        ));
    }
    let direct = (|| -> std::io::Result<()> {
        if let Some(dir) = target.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = target.with_extension("fuji-tmp");
        std::fs::write(&tmp, &script)?;
        set_executable(&tmp)?;
        std::fs::rename(&tmp, target)
    })();
    match direct {
        Ok(()) => Ok(Install::Installed(target.to_path_buf())),
        // /usr/local/bin missing on a new Apple Silicon Mac: creating it
        // can fail either way, and the administrator copy makes it.
        Err(e)
            if matches!(
                e.kind(),
                std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::ReadOnlyFilesystem
            ) =>
        {
            let name = target
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "fuji".into());
            let temp = temp_dir.join(format!("{name}-launcher-{}", std::process::id()));
            std::fs::write(&temp, script).map_err(|e| e.to_string())?;
            set_executable(&temp).map_err(|e| e.to_string())?;
            Ok(Install::NeedsAdmin {
                temp,
                target: target.to_path_buf(),
            })
        }
        Err(e) => Err(format!("{}: {e}", target.display())),
    }
}

#[cfg(unix)]
fn set_executable(p: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o755))
}

#[cfg(not(unix))]
fn set_executable(_: &Path) -> std::io::Result<()> {
    Ok(())
}

/// Quotes `s` as an AppleScript string literal.
fn applescript_quote(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

/// The `osascript -e` argument that copies `temp` to `target` with
/// administrator privileges (macOS shows its password prompt).
#[cfg(test)]
pub fn admin_install_command(temp: &Path, target: &Path) -> String {
    admin_install_command_many(&[(temp.to_path_buf(), target.to_path_buf())])
}

/// [`admin_install_command`] for several files: one password prompt.
pub fn admin_install_command_many(files: &[(PathBuf, PathBuf)]) -> String {
    let mut steps: Vec<String> = Vec::new();
    for (_, target) in files {
        let dir = target.parent().unwrap_or(Path::new("/"));
        let mkdir = format!("mkdir -p {}", sh_quote(&dir.display().to_string()));
        if !steps.contains(&mkdir) {
            steps.push(mkdir);
        }
    }
    for (temp, target) in files {
        let target = sh_quote(&target.display().to_string());
        steps.push(format!(
            "cp {} {target} && chmod 755 {target}",
            sh_quote(&temp.display().to_string())
        ));
    }
    let sh = steps.join(" && ");
    format!(
        "do shell script {} with administrator privileges",
        applescript_quote(&sh)
    )
}

/// Installs `launchers`. Those that need administrator rights are copied
/// together after one password prompt on macOS (`osascript … with
/// administrator privileges`); elsewhere they fail. Returns the installed
/// paths and one message per launcher that failed (the others still
/// install). Blocking: call it on a background thread, and only from the
/// user's click.
pub fn install_all(launchers: &[Launcher]) -> (Vec<PathBuf>, Vec<String>) {
    let temp_dir = std::env::temp_dir();
    let mut installed = Vec::new();
    let mut errors = Vec::new();
    let mut admin: Vec<(PathBuf, PathBuf)> = Vec::new();
    for l in launchers {
        match install_script(&l.script, &l.target, &temp_dir) {
            Ok(Install::Installed(p)) => installed.push(p),
            Ok(Install::NeedsAdmin { temp, target }) => admin.push((temp, target)),
            Err(e) => errors.push(e),
        }
    }
    if !admin.is_empty() {
        let result = if cfg!(target_os = "macos") {
            std::process::Command::new("osascript")
                .arg("-e")
                .arg(admin_install_command_many(&admin))
                .output()
                .map_err(|e| format!("osascript: {e}"))
                .and_then(|out| {
                    if out.status.success() {
                        Ok(())
                    } else {
                        let err = String::from_utf8_lossy(&out.stderr);
                        Err(if err.contains("-128") || err.contains("User canceled") {
                            "Cancelled.".to_string()
                        } else {
                            format!("Couldn't install the commands: {}", err.trim())
                        })
                    }
                })
        } else {
            let dir = admin[0]
                .1
                .parent()
                .unwrap_or(&admin[0].1)
                .display()
                .to_string();
            Err(format!("{dir} isn't writable."))
        };
        match result {
            Ok(()) => installed.extend(admin.iter().map(|(_, t)| t.clone())),
            Err(e) => errors.push(e),
        }
        for (temp, _) in &admin {
            let _ = std::fs::remove_file(temp);
        }
    }
    (installed, errors)
}

/// Whether `dir` is on `PATH` in a new terminal. Apps opened from the
/// Finder get a bare PATH (no /usr/local/bin), so on macOS the folders that
/// login shells add from /etc/paths and /etc/paths.d count too.
pub fn on_path(dir: &Path) -> bool {
    let in_env = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).any(|d| d == dir))
        .unwrap_or(false);
    in_env || (cfg!(target_os = "macos") && system_paths().iter().any(|d| d == dir))
}

/// The folders listed in /etc/paths and /etc/paths.d/* (macOS `path_helper`).
fn system_paths() -> Vec<PathBuf> {
    let mut files = vec![PathBuf::from("/etc/paths")];
    if let Ok(rd) = std::fs::read_dir("/etc/paths.d") {
        files.extend(rd.flatten().map(|e| e.path()));
    }
    files
        .iter()
        .filter_map(|f| std::fs::read_to_string(f).ok())
        .flat_map(|text| paths_file_entries(&text))
        .collect()
}

/// The folders in one path_helper file: one per line, blanks skipped.
fn paths_file_entries(text: &str) -> Vec<PathBuf> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(PathBuf::from)
        .collect()
}

/// Whether the launcher may point at `exe`. On macOS a Fuji opened straight
/// from Downloads runs from a random, read-only copy (App Translocation), and
/// one opened from the disk image runs from /Volumes: a launcher pointing
/// there breaks once macOS cleans up or the image is ejected.
pub fn check_install_location(exe: &Path) -> Result<(), String> {
    if !cfg!(target_os = "macos") {
        return Ok(());
    }
    location_problem(exe).map_or(Ok(()), Err)
}

fn location_problem(exe: &Path) -> Option<String> {
    let s = exe.to_string_lossy();
    if s.contains("/AppTranslocation/") {
        return Some(
            "Fuji is running from a temporary copy that macOS made because it was \
             opened straight from Downloads. Move Fuji.app to Applications, open it \
             from there, then install the command again."
                .to_string(),
        );
    }
    if let Some(rest) = s.strip_prefix("/Volumes/") {
        let volume = rest.split('/').next().unwrap_or_default();
        return Some(format!(
            "Fuji is running from the disk “{volume}”. Drag Fuji.app to Applications, \
             open it from there, then install the command again."
        ));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(a: &[&str]) -> Vec<OsString> {
        a.iter().map(OsString::from).collect()
    }

    #[test]
    fn parses_arguments() {
        assert_eq!(parse(args(&[])), Ok(Command::Run(CliArgs::default())));
        assert_eq!(
            parse(args(&["a", "--new-window", "../b"])),
            Ok(Command::Run(CliArgs {
                paths: args(&["a", "../b"]),
                new_window: true
            }))
        );
        assert_eq!(parse(args(&["-n"])).map(|c| c != Command::Help), Ok(true));
        assert_eq!(parse(args(&["x", "--help"])), Ok(Command::Help));
        assert_eq!(parse(args(&["-V"])), Ok(Command::Version));
        assert!(parse(args(&["--bogus"])).unwrap_err().contains("--bogus"));
        assert_eq!(
            parse(args(&["--", "-weird", "--help"])),
            Ok(Command::Run(CliArgs {
                paths: args(&["-weird", "--help"]),
                new_window: false
            }))
        );
        assert_eq!(
            parse(args(&["-psn_0_12345", "-"])),
            Ok(Command::Run(CliArgs {
                paths: args(&["-"]),
                new_window: false
            }))
        );
    }

    #[test]
    fn resolves_paths_to_repo_roots() {
        let tmp = tempfile::tempdir().unwrap();
        let root = git_core::cli::canonicalize(tmp.path()).unwrap();
        let repo = root.join("proj");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::fs::create_dir_all(repo.join("src/deep")).unwrap();
        std::fs::write(repo.join("src/deep/f.rs"), "").unwrap();
        // A worktree: `.git` is a file.
        let wt = root.join("proj-wt");
        std::fs::create_dir_all(wt.join("sub")).unwrap();
        std::fs::write(wt.join(".git"), "gitdir: /elsewhere\n").unwrap();
        let plain = root.join("plain");
        std::fs::create_dir_all(&plain).unwrap();

        assert_eq!(resolve(Path::new("."), &repo), Ok(repo.clone()));
        assert_eq!(resolve(Path::new("src/deep"), &repo), Ok(repo.clone()));
        assert_eq!(
            resolve(Path::new("../../proj/src/deep/f.rs"), &repo.join("src")),
            Ok(repo.clone())
        );
        assert_eq!(resolve(&repo.join("src"), Path::new("/")), Ok(repo.clone()));
        assert_eq!(resolve(Path::new("proj-wt/sub"), &root), Ok(wt.clone()));
        if repo_root(&root).is_none() {
            // Not inside some outer checkout: a plain dir stays itself.
            assert_eq!(resolve(Path::new("plain"), &root), Ok(plain.clone()));
        }
        assert!(resolve(Path::new("missing"), &root).is_err());

        let (ok, errors) = resolve_all(
            &CliArgs {
                paths: args(&["proj", "proj/src", "missing"]),
                new_window: false,
            },
            &root,
        );
        assert_eq!(ok, vec![repo]);
        assert_eq!(errors.len(), 1);
        assert!(errors[0].contains("missing"));
    }

    #[test]
    fn launcher_script_content() {
        let s = launcher_script(Path::new("/Applications/Fuji.app/Contents/MacOS/fuji"));
        assert!(s.starts_with("#!/bin/sh\n"));
        assert!(s.contains(LAUNCHER_MARKER));
        assert!(s.contains("FUJI='/Applications/Fuji.app/Contents/MacOS/fuji'\n"));
        assert!(s.contains("FUJI_DETACH=1 exec \"$FUJI\" \"$@\"\n"));
        // Quotes in the path are escaped for sh.
        let s = launcher_script(Path::new("/opt/it's here/fuji"));
        assert!(s.contains(r"FUJI='/opt/it'\''s here/fuji'"));
        assert_eq!(sh_quote("a'b"), r"'a'\''b'");
    }

    #[cfg(unix)]
    #[test]
    fn launcher_script_runs() {
        // The script execs the target with all arguments and the env flag.
        let tmp = tempfile::tempdir().unwrap();
        let fake = tmp.path().join("fake fuji");
        std::fs::write(&fake, "#!/bin/sh\necho \"$FUJI_DETACH|$#|$1|$2\"\n").unwrap();
        set_executable(&fake).unwrap();
        let target = tmp.path().join("bin").join("fuji");
        assert_eq!(
            install_launcher(&fake, &target, tmp.path()),
            Ok(Install::Installed(target.clone()))
        );
        let out = std::process::Command::new(&target)
            .args(["a b", "c"])
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout), "1|2|a b|c\n");
        // Reinstalling over our own launcher works; a foreign file is kept.
        assert!(install_launcher(Path::new("/x/fuji"), &target, tmp.path()).is_ok());
        let foreign = tmp.path().join("bin").join("other");
        std::fs::write(&foreign, "#!/bin/sh\necho hi\n").unwrap();
        assert!(install_launcher(&fake, &foreign, tmp.path()).is_err());
        assert_eq!(
            std::fs::read_to_string(&foreign).unwrap(),
            "#!/bin/sh\necho hi\n"
        );
    }

    #[test]
    fn tui_launchers() {
        let tmp = tempfile::tempdir().unwrap();
        let bin = tmp.path().join("bin");
        let exe = tmp.path().join("app").join("fuji");
        std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
        std::fs::write(&exe, "").unwrap();
        // No yama next to fuji (a dev build): only the fuji launcher.
        let l = launchers(&exe, None, &bin);
        assert_eq!(l.len(), 1);
        assert_eq!(l[0].target, bin.join("fuji"));
        // With yama next to it, both.
        std::fs::write(exe.with_file_name(TUI_NAME), "").unwrap();
        let l = launchers(&exe, None, &bin);
        assert_eq!(l.len(), 2);
        assert_eq!(l[1].target, bin.join("yama"));
        let tui = exe.with_file_name(TUI_NAME).display().to_string();
        assert!(l[1].script.contains(&format!("YAMA={}\n", sh_quote(&tui))));
        assert!(l[1].script.contains("exec \"$YAMA\" \"$@\"\n"));
        assert!(!l[1].script.contains(DETACH_ENV));
        assert!(!l[1].script.contains("fuji-tui"));
        // From an AppImage both run the AppImage file, yama with --tui.
        let image = Path::new("/home/u/Apps/Fuji.AppImage");
        let l = launchers(Path::new("/tmp/.mount_x/usr/bin/fuji"), Some(image), &bin);
        assert_eq!(l.len(), 2);
        assert!(l[0].script.contains("FUJI='/home/u/Apps/Fuji.AppImage'\n"));
        assert!(l[1].script.contains("YAMA='/home/u/Apps/Fuji.AppImage'\n"));
        assert!(l[1].script.contains("exec \"$YAMA\" '--tui' \"$@\"\n"));
        // A fuji-tui launcher from Fuji 1.2 is rewritten to run yama; a
        // file of someone else's under that name isn't touched.
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(bin.join("fuji-tui"), "mine\n").unwrap();
        assert_eq!(launchers(&exe, None, &bin).len(), 2);
        std::fs::write(
            bin.join("fuji-tui"),
            format!("#!/bin/sh\n{LAUNCHER_MARKER}\nexec old\n"),
        )
        .unwrap();
        let l = launchers(&exe, None, &bin);
        assert_eq!(l.len(), 3);
        assert_eq!(l[2].target, bin.join("fuji-tui"));
        assert!(l[2].script.contains(&format!("YAMA={}\n", sh_quote(&tui))));
        assert!(l[2].script.contains("now called yama"));
    }

    #[cfg(unix)]
    #[test]
    fn install_all_writes_both_launchers() {
        let tmp = tempfile::tempdir().unwrap();
        let app = tmp.path().join("app");
        std::fs::create_dir_all(&app).unwrap();
        let exe = app.join("fuji");
        std::fs::write(&exe, "#!/bin/sh\necho gui \"$FUJI_DETACH\" \"$@\"\n").unwrap();
        set_executable(&exe).unwrap();
        let tui = app.join(TUI_NAME);
        std::fs::write(
            &tui,
            "#!/bin/sh\necho tui \"${FUJI_DETACH:-none}\" \"$@\"\n",
        )
        .unwrap();
        set_executable(&tui).unwrap();
        let bin = tmp.path().join("bin");
        // A foreign yama is kept and reported; fuji still installs.
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(bin.join("yama"), "mine\n").unwrap();
        let (ok, errors) = install_all(&launchers(&exe, None, &bin));
        assert_eq!(ok, vec![bin.join("fuji")]);
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert!(errors[0].contains("yama"), "{errors:?}");
        assert_eq!(std::fs::read_to_string(bin.join("yama")).unwrap(), "mine\n");
        std::fs::remove_file(bin.join("yama")).unwrap();
        // A fuji-tui launcher from Fuji 1.2 (pointing at a fuji-tui that's
        // gone) is rewritten to run yama.
        std::fs::write(
            bin.join("fuji-tui"),
            tui_script(&app.join("fuji-tui"), &[], "fuji-tui", ""),
        )
        .unwrap();
        let (ok, errors) = install_all(&launchers(&exe, None, &bin));
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(
            ok,
            vec![bin.join("fuji"), bin.join("yama"), bin.join("fuji-tui")]
        );
        let run = |name: &str| {
            let out = std::process::Command::new(bin.join(name))
                .arg("x y")
                .output()
                .unwrap();
            (
                String::from_utf8_lossy(&out.stdout).into_owned(),
                String::from_utf8_lossy(&out.stderr).into_owned(),
            )
        };
        assert_eq!(run("fuji").0, "gui 1 x y\n");
        assert_eq!(run("yama"), ("tui none x y\n".into(), String::new()));
        let (out, err) = run("fuji-tui");
        assert_eq!(out, "tui none x y\n");
        assert!(err.contains("fuji-tui is now called yama"), "{err}");
    }

    #[test]
    fn install_location_problems() {
        assert!(
            location_problem(Path::new(
                "/private/var/folders/x/T/AppTranslocation/ABC/d/Fuji.app/Contents/MacOS/fuji"
            ))
            .unwrap()
            .contains("Applications")
        );
        assert!(
            location_problem(Path::new(
                "/Volumes/Fuji 1.0.0/Fuji.app/Contents/MacOS/fuji"
            ))
            .unwrap()
            .contains("“Fuji 1.0.0”")
        );
        assert_eq!(
            location_problem(Path::new("/Applications/Fuji.app/Contents/MacOS/fuji")),
            None
        );
        assert_eq!(
            location_problem(Path::new(
                "/Users/mee/Applications/Fuji.app/Contents/MacOS/fuji"
            )),
            None
        );
    }

    #[test]
    fn path_helper_files() {
        assert_eq!(
            paths_file_entries("/usr/local/bin\n/usr/bin\n\n  /bin  \n# x\n"),
            vec![
                PathBuf::from("/usr/local/bin"),
                PathBuf::from("/usr/bin"),
                PathBuf::from("/bin")
            ]
        );
    }

    #[test]
    fn admin_command_quoting() {
        let c = admin_install_command(
            Path::new("/tmp/fuji-launcher-1"),
            Path::new("/usr/local/bin/fuji"),
        );
        assert_eq!(
            c,
            "do shell script \"mkdir -p '/usr/local/bin' && cp '/tmp/fuji-launcher-1' \
             '/usr/local/bin/fuji' && chmod 755 '/usr/local/bin/fuji'\" \
             with administrator privileges"
        );
        let c = admin_install_command(Path::new("/tmp/a\"b\\c"), Path::new("/usr/local/bin/fuji"));
        assert!(c.contains(r#"cp '/tmp/a\"b\\c'"#), "{c}");
        let c = admin_install_command_many(&[
            ("/tmp/f".into(), "/usr/local/bin/fuji".into()),
            ("/tmp/t".into(), "/usr/local/bin/yama".into()),
        ]);
        assert_eq!(
            c,
            "do shell script \"mkdir -p '/usr/local/bin' && cp '/tmp/f' '/usr/local/bin/fuji' \
             && chmod 755 '/usr/local/bin/fuji' && cp '/tmp/t' '/usr/local/bin/yama' \
             && chmod 755 '/usr/local/bin/yama'\" with administrator privileges"
        );
    }
}
