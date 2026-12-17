//! Putting a downloaded `Fuji.app` in place of the running one (macOS).
//!
//! 1. [`installable`]: the running copy is `…/Fuji.app`, its folder is
//!    writable and we know which Apple team must have signed the update
//!    (the team ID baked in at build time with `FUJI_TEAM_ID`, else the
//!    running app's own signature).
//! 2. [`install`]: unzip with `ditto` into `<folder>/.fuji-update-<version>`
//!    (same volume, so the swap is two renames), check the new app with
//!    `codesign --verify --deep --strict`, its signing identifier and team
//!    with `codesign -dv`, and Gatekeeper (`spctl`, i.e. notarized), then
//!    move the running bundle into the staging folder and the new one to
//!    its place. A failed second rename puts the old bundle back.
//! 3. [`relaunch_after_exit`]: a detached `sh` waits for this process to
//!    exit (at most a minute), deletes the staging folder and opens the new
//!    app. The caller then quits.
//!
//! A staging folder left behind (the quit was cancelled, the Mac crashed)
//! is removed by [`cleanup_leftovers`] on the next launch.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::{Error, Result, Version};

/// `CFBundleIdentifier` (and code signing identifier) of Fuji.app.
pub const BUNDLE_ID: &str = "com.mizzion-work.fuji";

/// Prefix of staging folders next to the app.
const STAGING_PREFIX: &str = ".fuji-update-";

/// Team ID the release build was made with (`FUJI_TEAM_ID=… sh
/// tools/bundle.sh`), if any.
pub fn built_team_id() -> Option<&'static str> {
    option_env!("FUJI_TEAM_ID")
        .map(str::trim)
        .filter(|t| !t.is_empty())
}

/// The `.app` bundle that contains `exe` (`X.app/Contents/MacOS/exe`).
pub fn bundle_of(exe: &Path) -> Option<PathBuf> {
    let macos = exe.parent()?;
    let contents = macos.parent()?;
    let app = contents.parent()?;
    let ok = macos.file_name()? == "MacOS"
        && contents.file_name()? == "Contents"
        && app.extension()? == "app";
    ok.then(|| app.to_path_buf())
}

/// The running app's bundle.
pub fn running_bundle() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let exe = exe.canonicalize().unwrap_or(exe);
    bundle_of(&exe)
}

/// What `codesign -dv` says about a bundle.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Signature {
    pub identifier: Option<String>,
    /// `None` for ad-hoc or unsigned code.
    pub team: Option<String>,
}

/// Reads `codesign -dv --verbose=2` output (it writes to stderr).
pub fn parse_codesign_display(text: &str) -> Signature {
    let mut sig = Signature::default();
    for line in text.lines() {
        let line = line.trim();
        if let Some(v) = line.strip_prefix("Identifier=") {
            sig.identifier = Some(v.trim().to_string());
        } else if let Some(v) = line.strip_prefix("TeamIdentifier=") {
            let v = v.trim();
            if !v.is_empty() && v != "not set" {
                sig.team = Some(v.to_string());
            }
        }
    }
    sig
}

fn run(program: &str, args: &[&std::ffi::OsStr]) -> Result<(bool, String)> {
    let out = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| Error::Io(format!("couldn't run {program}: {e}")))?;
    let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&out.stderr));
    Ok((out.status.success(), text))
}

/// The code signature of the app at `app`.
pub fn signature(app: &Path) -> Result<Signature> {
    let (ok, text) = run(
        "codesign",
        &["-dv".as_ref(), "--verbose=2".as_ref(), app.as_os_str()],
    )?;
    if !ok {
        return Ok(Signature::default());
    }
    Ok(parse_codesign_display(&text))
}

/// The team that must have signed an update for the app at `running`.
pub fn expected_team(running: &Path) -> Option<String> {
    built_team_id()
        .map(str::to_string)
        .or_else(|| signature(running).ok()?.team)
}

/// Whether `dir` accepts new entries (creates and removes a probe).
fn writable(dir: &Path) -> bool {
    let probe = dir.join(format!("{STAGING_PREFIX}probe-{}", std::process::id()));
    match std::fs::create_dir(&probe) {
        Ok(()) => {
            let _ = std::fs::remove_dir(&probe);
            true
        }
        Err(_) => false,
    }
}

/// Where the running app is and who must have signed its update, or why
/// it can't update itself.
pub fn installable() -> Result<(PathBuf, String)> {
    if !cfg!(target_os = "macos") {
        return Err(Error::NotBundled);
    }
    let bundle = running_bundle().ok_or(Error::NotBundled)?;
    let parent = bundle.parent().ok_or(Error::NotBundled)?;
    if !writable(parent) {
        return Err(Error::NotWritable(parent.display().to_string()));
    }
    let team = expected_team(&bundle).ok_or(Error::Unsigned)?;
    Ok((bundle, team))
}

/// `<folder of bundle>/.fuji-update-<version>`.
pub fn staging_dir(bundle: &Path, version: &Version) -> PathBuf {
    bundle
        .parent()
        .unwrap_or(Path::new("/"))
        .join(format!("{STAGING_PREFIX}{version}"))
}

/// Removes staging folders left next to `bundle` by earlier updates.
pub fn cleanup_leftovers(bundle: &Path) {
    let Some(parent) = bundle.parent() else {
        return;
    };
    let Ok(entries) = std::fs::read_dir(parent) else {
        return;
    };
    for e in entries.flatten() {
        let name = e.file_name();
        if name.to_string_lossy().starts_with(STAGING_PREFIX)
            && e.file_type().is_ok_and(|t| t.is_dir())
        {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
}

/// The first `*.app` directly inside `dir`.
pub fn find_app(dir: &Path) -> Option<PathBuf> {
    let mut apps: Vec<PathBuf> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "app") && p.is_dir())
        .collect();
    apps.sort();
    apps.into_iter().next()
}

/// Checks the unzipped app: valid signature, Fuji's identifier, `team`'s
/// certificate, and accepted by Gatekeeper (notarized).
pub fn verify(app: &Path, team: &str) -> Result<()> {
    let (ok, text) = run(
        "codesign",
        &[
            "--verify".as_ref(),
            "--deep".as_ref(),
            "--strict".as_ref(),
            app.as_os_str(),
        ],
    )?;
    if !ok {
        return Err(Error::Verify(format!(
            "bad code signature: {}",
            text.trim()
        )));
    }
    let sig = signature(app)?;
    if sig.identifier.as_deref() != Some(BUNDLE_ID) {
        return Err(Error::Verify(format!(
            "signed as {}, not {BUNDLE_ID}",
            sig.identifier.as_deref().unwrap_or("nothing")
        )));
    }
    if sig.team.as_deref() != Some(team) {
        return Err(Error::Verify(format!(
            "signed by team {}, not {team}",
            sig.team.as_deref().unwrap_or("none")
        )));
    }
    let (ok, text) = run(
        "spctl",
        &[
            "--assess".as_ref(),
            "--type".as_ref(),
            "execute".as_ref(),
            app.as_os_str(),
        ],
    )?;
    if !ok {
        return Err(Error::Verify(format!(
            "Gatekeeper rejected it: {}",
            text.trim()
        )));
    }
    Ok(())
}

/// Moves `bundle` to `<staging>/previous-<name>` and `new_app` to
/// `bundle`. Puts the old one back if the second move fails.
pub fn swap(bundle: &Path, new_app: &Path, staging: &Path) -> Result<()> {
    let name = bundle
        .file_name()
        .ok_or_else(|| Error::Io("bad app path".into()))?;
    let mut old_name = std::ffi::OsString::from("previous-");
    old_name.push(name);
    let old = staging.join(old_name);
    if old.exists() {
        std::fs::remove_dir_all(&old)?;
    }
    std::fs::rename(bundle, &old)
        .map_err(|e| Error::NotWritable(format!("{} ({e})", bundle.display())))?;
    if let Err(e) = std::fs::rename(new_app, bundle) {
        let _ = std::fs::rename(&old, bundle);
        return Err(Error::Io(format!(
            "couldn't move the new app in place: {e}"
        )));
    }
    Ok(())
}

/// Unzips, verifies and swaps in the update. Returns the staging folder
/// (holds the previous app until [`relaunch_after_exit`] deletes it).
pub fn install(zip: &Path, bundle: &Path, version: &Version, team: &str) -> Result<PathBuf> {
    let staging = staging_dir(bundle, version);
    if staging.exists() {
        std::fs::remove_dir_all(&staging)?;
    }
    std::fs::create_dir_all(&staging).map_err(|e| {
        Error::NotWritable(format!(
            "{} ({e})",
            bundle.parent().unwrap_or(bundle).display()
        ))
    })?;
    let result = (|| {
        let (ok, text) = run(
            "ditto",
            &[
                "-x".as_ref(),
                "-k".as_ref(),
                zip.as_os_str(),
                staging.as_os_str(),
            ],
        )?;
        if !ok {
            return Err(Error::Io(format!(
                "couldn't unzip the update: {}",
                text.trim()
            )));
        }
        let app = find_app(&staging)
            .ok_or_else(|| Error::Verify("the archive has no app in it".into()))?;
        verify(&app, team)?;
        swap(bundle, &app, &staging)
    })();
    if result.is_err() {
        let _ = std::fs::remove_dir_all(&staging);
    }
    result.map(|()| staging)
}

/// Script run by the relaunch helper. `$1` pid, `$2` staging, `$3` app.
pub const RELAUNCH_SCRIPT: &str = r#"i=0
while kill -0 "$1" 2>/dev/null; do
  i=$((i+1))
  if [ "$i" -gt 600 ]; then exit 0; fi
  sleep 0.1
done
rm -rf "$2"
exec open "$3""#;

/// Starts the helper that opens `bundle` once process `pid` has exited
/// and removes `staging`. Paths go in as arguments, never into the script.
pub fn relaunch_after_exit(pid: u32, bundle: &Path, staging: &Path) -> Result<()> {
    Command::new("/bin/sh")
        .arg("-c")
        .arg(RELAUNCH_SCRIPT)
        .arg("fuji-relaunch")
        .arg(pid.to_string())
        .arg(staging)
        .arg(bundle)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(|_| ())
        .map_err(|e| Error::Io(format!("couldn't start the relaunch helper: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundle_paths() {
        assert_eq!(
            bundle_of(Path::new("/Applications/Fuji.app/Contents/MacOS/fuji")),
            Some(PathBuf::from("/Applications/Fuji.app"))
        );
        assert_eq!(bundle_of(Path::new("/x/target/release/fuji")), None);
        assert_eq!(bundle_of(Path::new("/x/Fuji/Contents/MacOS/fuji")), None);
        assert_eq!(bundle_of(Path::new("fuji")), None);
    }

    #[test]
    fn codesign_output() {
        let text = "Executable=/Applications/Fuji.app/Contents/MacOS/fuji\n\
                    Identifier=com.mizzion-work.fuji\nFormat=app bundle with Mach-O thin (arm64)\n\
                    Authority=Developer ID Application: Someone (ABCDE12345)\n\
                    TeamIdentifier=ABCDE12345\n";
        assert_eq!(
            parse_codesign_display(text),
            Signature {
                identifier: Some(BUNDLE_ID.into()),
                team: Some("ABCDE12345".into())
            }
        );
        let adhoc = "Identifier=fuji-55554944\nSignature=adhoc\nTeamIdentifier=not set\n";
        assert_eq!(parse_codesign_display(adhoc).team, None);
    }

    #[test]
    fn staging_names_and_cleanup() {
        let dir = tempfile::tempdir().unwrap();
        let bundle = dir.path().join("Fuji.app");
        std::fs::create_dir(&bundle).unwrap();
        let s = staging_dir(&bundle, &Version::parse("1.2.0-beta.1").unwrap());
        assert_eq!(s, dir.path().join(".fuji-update-1.2.0-beta.1"));
        std::fs::create_dir_all(s.join("previous-Fuji.app")).unwrap();
        std::fs::write(dir.path().join(".fuji-update-file"), "x").unwrap();
        cleanup_leftovers(&bundle);
        assert!(!s.exists());
        assert!(bundle.exists());
        assert!(dir.path().join(".fuji-update-file").exists(), "files stay");
        assert!(writable(dir.path()));
    }

    #[test]
    fn swap_moves_both_bundles() {
        let dir = tempfile::tempdir().unwrap();
        let bundle = dir.path().join("Fuji.app");
        std::fs::create_dir_all(bundle.join("Contents")).unwrap();
        std::fs::write(bundle.join("Contents/v"), "old").unwrap();
        let staging = staging_dir(&bundle, &Version::new(2, 0, 0));
        let new_app = staging.join("Fuji.app");
        std::fs::create_dir_all(new_app.join("Contents")).unwrap();
        std::fs::write(new_app.join("Contents/v"), "new").unwrap();
        assert_eq!(find_app(&staging), Some(new_app.clone()));
        swap(&bundle, &new_app, &staging).unwrap();
        assert_eq!(
            std::fs::read_to_string(bundle.join("Contents/v")).unwrap(),
            "new"
        );
        assert_eq!(
            std::fs::read_to_string(staging.join("previous-Fuji.app/Contents/v")).unwrap(),
            "old"
        );
        assert!(!new_app.exists());
    }

    #[test]
    fn failed_swap_restores_the_old_app() {
        let dir = tempfile::tempdir().unwrap();
        let bundle = dir.path().join("Fuji.app");
        std::fs::create_dir_all(&bundle).unwrap();
        let staging = dir.path().join(".fuji-update-x");
        std::fs::create_dir_all(&staging).unwrap();
        let missing = staging.join("Fuji.app");
        assert!(swap(&bundle, &missing, &staging).is_err());
        assert!(bundle.is_dir());
        assert!(!staging.join("previous-Fuji.app").exists());
    }

    #[cfg(unix)]
    #[test]
    fn relaunch_script_waits_then_cleans_up() {
        // Run the script with `open` replaced by `touch` and an exited pid.
        let dir = tempfile::tempdir().unwrap();
        let staging = dir.path().join(".fuji-update-1");
        std::fs::create_dir(&staging).unwrap();
        let marker = dir.path().join("opened");
        let script = RELAUNCH_SCRIPT.replace("exec open", "exec touch");
        let mut child = Command::new("/bin/sh")
            .arg("-c")
            .arg("exit 0")
            .spawn()
            .unwrap();
        let pid = child.id();
        child.wait().unwrap();
        let status = Command::new("/bin/sh")
            .arg("-c")
            .arg(&script)
            .arg("t")
            .arg(pid.to_string())
            .arg(&staging)
            .arg(&marker)
            .status()
            .unwrap();
        assert!(status.success());
        assert!(!staging.exists());
        assert!(marker.exists());
    }
}
