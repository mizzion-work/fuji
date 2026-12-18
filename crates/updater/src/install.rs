//! Putting a downloaded update in place of the running copy.
//!
//! How depends on how this copy was installed ([`Layout`]):
//!
//! * **macOS, `Fuji.app`.** [`installable`] checks that the running copy is
//!   `…/Fuji.app`, its folder is writable and which Apple team must have
//!   signed the update (the team ID baked in at build time with
//!   `FUJI_TEAM_ID`, else the running app's own signature). [`install`]
//!   unzips with `ditto` into `<folder>/.fuji-update-<version>` (same
//!   volume, so the swap is two renames), checks the new app with `codesign
//!   --verify --deep --strict`, its signing identifier and team with
//!   `codesign -dv`, and Gatekeeper (`spctl`, i.e. notarized), then moves
//!   the running bundle into the staging folder and the new one to its
//!   place. A failed second rename puts the old bundle back.
//! * **Linux AppImage** (`$APPIMAGE`): the new `.AppImage` replaces the old
//!   file. **Linux folder** (from the `.tar.gz`): the new `fuji` binary
//!   replaces the old one; the rest of the folder stays. A copy installed
//!   by a package manager (`.deb`, under `/usr` or `/opt`) updates through
//!   the package instead.
//! * **Windows:** the new `fuji.exe` from the `.zip` replaces the running
//!   one. Windows lets a running program be renamed (not deleted), so the
//!   old one moves into the staging folder and goes with it next launch.
//!
//! Off macOS only release builds update themselves (`FUJI_RELEASE` set at
//! build time, as the release workflow does); the download is checked
//! against the release's SHA-256 file, not a code signature.
//!
//! [`relaunch_after_exit`] starts a helper that waits for this process to
//! exit (at most a minute), deletes the staging folder and starts the new
//! copy. The caller then quits. A staging folder left behind (the quit was
//! cancelled, the computer crashed) is removed by [`cleanup_leftovers`] on
//! the next launch.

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

/// Whether this binary came from the release workflow (Linux, Windows).
pub fn release_build() -> bool {
    option_env!("FUJI_RELEASE").is_some_and(|v| !v.trim().is_empty() && v != "0")
}

/// How the running copy was installed: what an update replaces.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Layout {
    /// macOS: the `Fuji.app` bundle.
    MacApp(PathBuf),
    /// Linux: the `.AppImage` file (`$APPIMAGE`).
    AppImage(PathBuf),
    /// Linux: the `fuji` binary in a folder unpacked from the `.tar.gz`.
    Folder(PathBuf),
    /// Linux: installed by a package manager (`.deb`); the binary.
    Package(PathBuf),
    /// Windows: `fuji.exe` (installer or `.zip`).
    WindowsExe(PathBuf),
}

impl Layout {
    /// What the update replaces: the bundle, AppImage or executable.
    pub fn target(&self) -> &Path {
        match self {
            Layout::MacApp(p)
            | Layout::AppImage(p)
            | Layout::Folder(p)
            | Layout::Package(p)
            | Layout::WindowsExe(p) => p,
        }
    }

    /// The end of the release asset this copy updates from:
    /// `macos-arm64.zip`, `linux-x86_64.AppImage`, `linux-x86_64.tar.gz`,
    /// `linux-x86_64.deb`, `windows-x86_64.zip`.
    pub fn asset_suffix(&self) -> String {
        let arch = crate::release::arch();
        match self {
            Layout::MacApp(_) => format!("macos-{arch}.zip"),
            Layout::AppImage(_) => format!("linux-{arch}.AppImage"),
            Layout::Folder(_) => format!("linux-{arch}.tar.gz"),
            Layout::Package(_) => format!("linux-{arch}.deb"),
            Layout::WindowsExe(_) => format!("windows-{arch}.zip"),
        }
    }
}

/// Works out the layout on `os` from the executable's path and
/// `$APPIMAGE`.
pub fn layout_for(os: &str, exe: &Path, appimage: Option<&Path>, release: bool) -> Option<Layout> {
    match os {
        "macos" => bundle_of(exe).map(Layout::MacApp),
        _ if !release => None,
        "windows" => Some(Layout::WindowsExe(exe.to_path_buf())),
        "linux" => Some(match appimage {
            Some(file) if !file.as_os_str().is_empty() => Layout::AppImage(file.to_path_buf()),
            _ if exe.starts_with("/usr") || exe.starts_with("/opt") => {
                Layout::Package(exe.to_path_buf())
            }
            _ => Layout::Folder(exe.to_path_buf()),
        }),
        _ => None,
    }
}

/// The running copy's layout; `None` for builds that don't update
/// themselves (`cargo run`, a bare binary on macOS, a non-release build).
pub fn running_layout() -> Option<Layout> {
    let exe = std::env::current_exe().ok()?;
    // Windows: keep the plain path (canonicalize adds `\\?\`).
    let exe = if cfg!(windows) {
        exe
    } else {
        exe.canonicalize().unwrap_or(exe)
    };
    let appimage = std::env::var_os("APPIMAGE").map(PathBuf::from);
    layout_for(
        std::env::consts::OS,
        &exe,
        appimage.as_deref(),
        release_build(),
    )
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
    let mut cmd = Command::new(program);
    no_console_window(&mut cmd);
    let out = cmd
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

/// The end of the release asset to look for on this system: the running
/// copy's, else the usual download for this OS (so a copy that can't
/// update itself still hears about new versions).
pub fn asset_suffix_here() -> String {
    if let Some(layout) = running_layout() {
        return layout.asset_suffix();
    }
    let arch = crate::release::arch();
    match std::env::consts::OS {
        "windows" => format!("windows-{arch}.zip"),
        "linux" => format!("linux-{arch}.AppImage"),
        _ => format!("macos-{arch}.zip"),
    }
}

/// A copy that can update itself: its layout and, on macOS, the Apple team
/// that must have signed the update.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Installable {
    pub layout: Layout,
    pub team: Option<String>,
}

/// Where the running app is and who must have signed its update, or why
/// it can't update itself.
pub fn installable() -> Result<Installable> {
    let layout = running_layout().ok_or(Error::NotBundled)?;
    if let Layout::Package(_) = layout {
        return Err(Error::Packaged);
    }
    let target = layout.target();
    let parent = target.parent().ok_or(Error::NotBundled)?;
    if !writable(parent) {
        return Err(Error::NotWritable(parent.display().to_string()));
    }
    let team = match &layout {
        Layout::MacApp(bundle) => Some(expected_team(bundle).ok_or(Error::Unsigned)?),
        _ => None,
    };
    Ok(Installable { layout, team })
}

/// `<folder of bundle (or executable)>/.fuji-update-<version>`.
pub fn staging_dir(bundle: &Path, version: &Version) -> PathBuf {
    bundle
        .parent()
        .unwrap_or(Path::new("/"))
        .join(format!("{STAGING_PREFIX}{version}"))
}

/// Removes staging folders left next to `bundle` (or the executable or
/// AppImage) by earlier updates.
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
    if old.is_dir() {
        std::fs::remove_dir_all(&old)?;
    } else if old.exists() {
        std::fs::remove_file(&old)?;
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

/// Unpacks, checks and swaps in the update downloaded to `file`. Returns
/// the staging folder (holds the previous copy until
/// [`relaunch_after_exit`] deletes it).
pub fn install(file: &Path, to: &Installable, version: &Version) -> Result<PathBuf> {
    match &to.layout {
        Layout::MacApp(bundle) => {
            let team = to.team.as_deref().ok_or(Error::Unsigned)?;
            install_mac(file, bundle, version, team)
        }
        Layout::AppImage(target) => install_file(target, version, |staging| {
            let new = staging.join("new.AppImage");
            std::fs::copy(file, &new)?;
            Ok(new)
        }),
        Layout::Folder(exe) => install_file(exe, version, |staging| {
            let unpacked = staging.join("unpacked");
            std::fs::create_dir_all(&unpacked)?;
            let (ok, text) = run(
                "tar",
                &[
                    "-xzf".as_ref(),
                    file.as_os_str(),
                    "-C".as_ref(),
                    unpacked.as_os_str(),
                ],
            )?;
            if !ok {
                return Err(Error::Io(format!(
                    "couldn't unpack the update: {}",
                    text.trim()
                )));
            }
            find_file(&unpacked, "fuji")
                .ok_or_else(|| Error::Verify("the archive has no fuji in it".into()))
        })
        .inspect(|staging| update_sidecars(exe, staging, &["yama", "fuji-tui"])),
        Layout::WindowsExe(exe) => install_file(exe, version, |staging| {
            let unpacked = staging.join("unpacked");
            std::fs::create_dir_all(&unpacked)?;
            let (ok, text) = run(
                &windows_tar(),
                &[
                    "-xf".as_ref(),
                    file.as_os_str(),
                    "-C".as_ref(),
                    unpacked.as_os_str(),
                ],
            )?;
            if !ok {
                return Err(Error::Io(format!(
                    "couldn't unzip the update: {}",
                    text.trim()
                )));
            }
            find_file(&unpacked, "fuji.exe")
                .ok_or_else(|| Error::Verify("the archive has no fuji.exe in it".into()))
        })
        .inspect(|staging| update_sidecars(exe, staging, &["yama.exe", "fuji-tui.exe"])),
        Layout::Package(_) => Err(Error::Packaged),
    }
}

/// [`update_sidecar`] for each of `names`: yama, and fuji-tui (its name up
/// to 1.2, still shipped as a copy for one release).
fn update_sidecars(exe: &Path, staging: &Path, names: &[&str]) {
    for name in names {
        update_sidecar(exe, staging, name);
    }
}

/// After `exe` was replaced from `<staging>/unpacked`: puts the program
/// `name` from the same archive next to it too (yama, which ships with
/// Fuji), keeping the old one in `staging` like [`swap`]. Best effort: an
/// archive without it, or a failure, leaves the old one as it was.
fn update_sidecar(exe: &Path, staging: &Path, name: &str) {
    let Some(new) = find_file(&staging.join("unpacked"), name) else {
        return;
    };
    if !looks_executable(&new, std::env::consts::OS) || set_executable(&new).is_err() {
        return;
    }
    let target = exe.with_file_name(name);
    if target.exists() {
        let _ = swap(&target, &new, staging);
    } else {
        let _ = std::fs::rename(&new, &target);
    }
}

/// Windows' own `tar.exe` (bsdtar, reads zip files), not a GNU tar that Git
/// for Windows may put first on PATH.
fn windows_tar() -> String {
    std::env::var_os("SystemRoot")
        .map(|root| {
            Path::new(&root)
                .join("System32")
                .join("tar.exe")
                .display()
                .to_string()
        })
        .unwrap_or_else(|| "tar".into())
}

/// `name` at the top of `dir` or one folder down (archives often hold one
/// folder).
pub fn find_file(dir: &Path, name: &str) -> Option<PathBuf> {
    let direct = dir.join(name);
    if direct.is_file() {
        return Some(direct);
    }
    let mut subdirs: Vec<PathBuf> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    subdirs.sort();
    subdirs
        .into_iter()
        .map(|d| d.join(name))
        .find(|p| p.is_file())
}

/// Whether `file` is a program for this kind of system: ELF on Linux, PE
/// (`MZ`) on Windows.
pub fn looks_executable(file: &Path, os: &str) -> bool {
    use std::io::Read as _;
    let mut magic = [0u8; 4];
    let read = std::fs::File::open(file).and_then(|mut f| f.read_exact(&mut magic));
    if read.is_err() {
        return false;
    }
    match os {
        "windows" => magic.starts_with(b"MZ"),
        _ => magic == *b"\x7fELF",
    }
}

/// Linux and Windows: `prepare` puts the new file in the staging folder;
/// it is checked and swapped in place of `target` (one file).
fn install_file(
    target: &Path,
    version: &Version,
    prepare: impl FnOnce(&Path) -> Result<PathBuf>,
) -> Result<PathBuf> {
    let staging = staging_dir(target, version);
    if staging.exists() {
        std::fs::remove_dir_all(&staging)?;
    }
    std::fs::create_dir_all(&staging).map_err(|e| {
        Error::NotWritable(format!(
            "{} ({e})",
            target.parent().unwrap_or(target).display()
        ))
    })?;
    let result = (|| {
        let new = prepare(&staging)?;
        if !looks_executable(&new, std::env::consts::OS) {
            return Err(Error::Verify(
                "the new file isn't a program for this system".into(),
            ));
        }
        set_executable(&new)?;
        swap(target, &new, &staging)
    })();
    if result.is_err() {
        let _ = std::fs::remove_dir_all(&staging);
    }
    result.map(|()| staging)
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

/// macOS: unzips, verifies and swaps in the new `Fuji.app`.
fn install_mac(zip: &Path, bundle: &Path, version: &Version, team: &str) -> Result<PathBuf> {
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

/// Linux: the same, starting the new program itself.
pub const RELAUNCH_SCRIPT_LINUX: &str = r#"i=0
while kill -0 "$1" 2>/dev/null; do
  i=$((i+1))
  if [ "$i" -gt 600 ]; then exit 0; fi
  sleep 0.1
done
rm -rf "$2"
exec "$3" >/dev/null 2>&1"#;

/// Windows (PowerShell): waits for `FUJI_PID`, removes `FUJI_STAGING`,
/// starts `FUJI_TARGET`. Paths go in through the environment.
pub const RELAUNCH_SCRIPT_WINDOWS: &str = "Wait-Process -Id ([int]$env:FUJI_PID) -Timeout 60 -ErrorAction SilentlyContinue; \
     Start-Sleep -Milliseconds 300; \
     Remove-Item -LiteralPath $env:FUJI_STAGING -Recurse -Force -ErrorAction SilentlyContinue; \
     Start-Process -FilePath $env:FUJI_TARGET";

/// Starts the helper that opens the new copy once process `pid` has
/// exited and removes `staging`. Paths go in as arguments (or environment
/// variables), never into the script.
pub fn relaunch_after_exit(pid: u32, layout: &Layout, staging: &Path) -> Result<()> {
    let target = layout.target();
    let mut cmd = match layout {
        Layout::WindowsExe(_) => {
            let mut cmd = Command::new("powershell");
            cmd.args([
                "-NoProfile",
                "-NonInteractive",
                "-ExecutionPolicy",
                "Bypass",
                "-Command",
                RELAUNCH_SCRIPT_WINDOWS,
            ])
            .env("FUJI_PID", pid.to_string())
            .env("FUJI_STAGING", staging)
            .env("FUJI_TARGET", target);
            no_console_window(&mut cmd);
            cmd
        }
        _ => {
            let script = match layout {
                Layout::MacApp(_) => RELAUNCH_SCRIPT,
                _ => RELAUNCH_SCRIPT_LINUX,
            };
            let mut cmd = Command::new("/bin/sh");
            cmd.arg("-c")
                .arg(script)
                .arg("fuji-relaunch")
                .arg(pid.to_string())
                .arg(staging)
                .arg(target);
            cmd
        }
    };
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(|_| ())
        .map_err(|e| Error::Io(format!("couldn't start the relaunch helper: {e}")))
}

/// Windows: no console window for the helper.
fn no_console_window(_cmd: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        _cmd.creation_flags(0x0800_0000);
    }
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

    #[test]
    fn layouts() {
        let mac = layout_for(
            "macos",
            Path::new("/Applications/Fuji.app/Contents/MacOS/fuji"),
            None,
            false,
        );
        assert_eq!(mac, Some(Layout::MacApp("/Applications/Fuji.app".into())));
        assert_eq!(layout_for("linux", Path::new("/x/fuji"), None, false), None);
        assert_eq!(
            layout_for(
                "linux",
                Path::new("/tmp/.mount_x/usr/bin/fuji"),
                Some(Path::new("/home/me/Fuji.AppImage")),
                true
            ),
            Some(Layout::AppImage("/home/me/Fuji.AppImage".into()))
        );
        assert_eq!(
            layout_for("linux", Path::new("/usr/bin/fuji"), None, true),
            Some(Layout::Package("/usr/bin/fuji".into()))
        );
        let folder = layout_for("linux", Path::new("/home/me/fuji/fuji"), None, true).unwrap();
        assert_eq!(folder, Layout::Folder("/home/me/fuji/fuji".into()));
        let win = layout_for("windows", Path::new(r"C:\Fuji\fuji.exe"), None, true).unwrap();
        let arch = crate::release::arch();
        assert_eq!(win.asset_suffix(), format!("windows-{arch}.zip"));
        assert_eq!(folder.asset_suffix(), format!("linux-{arch}.tar.gz"));
        assert_eq!(mac.unwrap().asset_suffix(), format!("macos-{arch}.zip"));
    }

    #[test]
    fn finds_programs_in_archives() {
        let dir = tempfile::tempdir().unwrap();
        let inner = dir.path().join("fuji-1.0.0");
        std::fs::create_dir(&inner).unwrap();
        std::fs::write(inner.join("fuji"), b"\x7fELF....").unwrap();
        std::fs::write(dir.path().join("fuji.exe"), b"MZ......").unwrap();
        let found = find_file(dir.path(), "fuji").unwrap();
        assert_eq!(found, inner.join("fuji"));
        assert!(looks_executable(&found, "linux"));
        assert!(!looks_executable(&found, "windows"));
        assert!(looks_executable(&dir.path().join("fuji.exe"), "windows"));
        assert_eq!(find_file(dir.path(), "nope"), None);
    }

    #[cfg(unix)]
    #[test]
    fn replaces_a_linux_binary_from_a_tarball() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("fuji");
        std::fs::write(&exe, b"\x7fELF old").unwrap();
        let src = dir.path().join("src/fuji-2.0.0");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("fuji"), b"\x7fELF new").unwrap();
        std::fs::write(src.join("yama"), b"\x7fELF new yama").unwrap();
        std::fs::write(src.join("fuji-tui"), b"\x7fELF new tui").unwrap();
        std::fs::write(dir.path().join("fuji-tui"), b"\x7fELF old tui").unwrap();
        let tarball = dir.path().join("Fuji-2.0.0-linux-x86_64.tar.gz");
        let ok = Command::new("tar")
            .arg("-czf")
            .arg(&tarball)
            .arg("-C")
            .arg(dir.path().join("src"))
            .arg("fuji-2.0.0")
            .status()
            .unwrap()
            .success();
        assert!(ok);
        let to = Installable {
            layout: Layout::Folder(exe.clone()),
            team: None,
        };
        let staging = install(&tarball, &to, &Version::new(2, 0, 0)).unwrap();
        assert_eq!(std::fs::read(&exe).unwrap(), b"\x7fELF new");
        assert_eq!(
            std::fs::read(staging.join("previous-fuji")).unwrap(),
            b"\x7fELF old"
        );
        // yama from the same archive goes next to fuji (it wasn't there
        // before the rename), and fuji-tui is replaced too.
        assert_eq!(
            std::fs::read(dir.path().join("yama")).unwrap(),
            b"\x7fELF new yama"
        );
        assert_eq!(
            std::fs::read(dir.path().join("fuji-tui")).unwrap(),
            b"\x7fELF new tui"
        );
        assert_eq!(
            std::fs::read(staging.join("previous-fuji-tui")).unwrap(),
            b"\x7fELF old tui"
        );
        use std::os::unix::fs::PermissionsExt as _;
        assert_eq!(
            std::fs::metadata(&exe).unwrap().permissions().mode() & 0o777,
            0o755
        );

        // Not a program: nothing changes.
        std::fs::write(src.join("fuji"), b"#!/bin/sh").unwrap();
        let bad = dir.path().join("bad.tar.gz");
        Command::new("tar")
            .arg("-czf")
            .arg(&bad)
            .arg("-C")
            .arg(dir.path().join("src"))
            .arg("fuji-2.0.0")
            .status()
            .unwrap();
        assert!(matches!(
            install(&bad, &to, &Version::new(3, 0, 0)),
            Err(Error::Verify(_))
        ));
        assert_eq!(std::fs::read(&exe).unwrap(), b"\x7fELF new");
    }

    #[cfg(unix)]
    #[test]
    fn replaces_an_appimage() {
        let dir = tempfile::tempdir().unwrap();
        let app = dir.path().join("Fuji.AppImage");
        std::fs::write(&app, b"\x7fELF old").unwrap();
        let download = dir.path().join("Fuji-2.0.0-linux-x86_64.AppImage");
        std::fs::write(&download, b"\x7fELF new").unwrap();
        let to = Installable {
            layout: Layout::AppImage(app.clone()),
            team: None,
        };
        install(&download, &to, &Version::new(2, 0, 0)).unwrap();
        assert_eq!(std::fs::read(&app).unwrap(), b"\x7fELF new");
        assert!(download.exists(), "the download stays for the cache");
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
