# Release and auto-update

Fuji checks for updates itself from the GitHub Releases of `mizzion-work/fuji`. The repo is public, so no sign-in
is needed. If fuji already has a GitHub token (signed in to GitHub in the Pull Requests tab, `GITHUB_TOKEN`, or a git
credential helper), the check sends it for GitHub's higher rate limit and retries without it if GitHub refuses it.

## Channel

- **Stable**: only normal releases (the version has no pre-release part and the release isn't marked pre-release)
- **Beta**: includes pre-releases too, e.g. `1.1.0-beta.1`

Choose it in Settings ▸ General ▸ Updates. "Check automatically" can be turned off. The "Check for Updates…" button
is in the Fuji menu and the command palette.

The app checks 20 seconds after launch, then every 6 hours. When it finds a new version it downloads it into the cache
(macOS `~/Library/Caches/com.mizzion-work.fuji/updates`, Linux `~/.cache/com.mizzion-work.fuji/updates`,
Windows `%LOCALAPPDATA%\com.mizzion-work.fuji\updates`) and shows a "Restart to Update" notification.

### macOS

Before installing, the updater checks:
1. The SHA-256 of the zip matches the `.sha256` file in the release (no such file = no install)
2. `codesign --verify --deep --strict` passes, and the bundle id is `com.mizzion-work.fuji`
3. The update's Team ID matches the `FUJI_TEAM_ID` embedded at build time (if there is none, it uses the team that signed the running app)
4. `spctl --assess` passes (notarized)

Only then does it swap `Fuji.app` (the old one is moved to staging first and moved back if something breaks) and relaunch.
If Fuji.app is in a location that isn't writable, or is running from `cargo run`, it opens the release page so you can download it yourself instead.

### Linux and Windows

The updater only works in builds made with `FUJI_RELEASE=1` at build time (the release workflow sets it). A normal build /
`cargo run` only says that a new version exists and opens the release page so you can download it yourself.

It checks the SHA-256 against the `.sha256` file (none = no install) and checks that the new file really is a program for this OS
(ELF / PE). There is no signature check like on macOS yet. Then it picks a method based on how the app was installed:

| Installed as | Downloads | Swaps what |
|---|---|---|
| AppImage (`$APPIMAGE`) | `…-linux-x86_64.AppImage` | the existing AppImage file |
| `.tar.gz` extracted into a folder | `…-linux-x86_64.tar.gz` | the `fuji` binary in that folder |
| `.deb` (under `/usr` or `/opt`) | – | doesn't swap; tells you to download and install the new `.deb` yourself |
| Windows (installer or zip) | `…-windows-x86_64.zip` | `fuji.exe` (Windows allows renaming a running file; the old one is moved to staging) |

Relaunch: Linux uses `/bin/sh` to wait for the old process to exit and then start the new one; Windows uses PowerShell (`Wait-Process` then `Start-Process`)

## Cutting a release

1. Change `version` in `Cargo.toml` (`[workspace.package]`), e.g. `0.2.0` or `0.3.0-beta.1` (and `Cargo.lock`), and push
2. Start the release, either way:
   - **Run workflow button** (no tag needed): GitHub ▸ `mizzion-work/fuji` ▸ Actions ▸ Release ▸ Run workflow ▸ branch `main` ▸
     Run workflow. In the GitHub mobile app: the repo ▸ Actions ▸ Release ▸ ⋯ / Run workflow. From a terminal:
     `gh workflow run release.yml --ref main`. It builds the branch's newest commit and, once every build passes, creates the
     `v<version>` tag on that commit with the release. It stops at once if that tag already exists (bump the version first).
   - **Push a tag** that matches the version:
     ```sh
     git tag v0.2.0 && git push origin v0.2.0
     ```
3. The `.github/workflows/release.yml` workflow builds all 3 OSes in parallel, then the `publish` job collects the files and creates the GitHub Release
   once (if any job fails = no release is published, and with the button no tag is made either, so fix and run it again). A version
   containing `-` becomes a pre-release and goes to Beta only. Only the `publish` job gets `contents: write`.
   - `macos` (macos-15): build → sign → notarize → staple (`tools/release.sh`)
   - `linux` (ubuntu-22.04): `tools/release-linux.sh`
   - `windows` (windows-latest): `tools/release-windows.ps1` + Inno Setup

Files in a release (every file has a matching `.sha256`):

| File | Used for |
|---|---|
| `Fuji-<version>-macos-arm64.zip` | the updater on Mac |
| `Fuji-<version>.dmg` | manual install on Mac |
| `Fuji-<version>-linux-x86_64.AppImage` | single file that runs on almost any distro, can update itself; `Fuji…AppImage --tui` runs yama |
| `Fuji-<version>-linux-x86_64.tar.gz` | a `fuji-<version>/` folder with `fuji`, `yama`, `.desktop` + icon |
| `Fuji-<version>-linux-x86_64.deb` | Debian/Ubuntu, installs `/usr/bin/fuji` and `/usr/bin/yama` |
| `Fuji-<version>-windows-x86_64-setup.exe` | per-user installer (no admin needed), installs `fuji.exe` and `yama.exe` (and removes `fuji-tui.exe`, its name up to 1.2) to `%LOCALAPPDATA%\Programs\Fuji`, Start menu shortcut, optionally adds that folder to PATH |
| `Fuji-<version>-windows-x86_64.zip` | `fuji.exe` and `yama.exe`; the updater on Windows uses this file |
| `yama-<version>-macos-arm64.tar.gz` | `yama` (terminal) on its own: the copy from `Fuji.app/Contents/MacOS`, signed + notarized with the app, but can't be stapled because it's a bare binary; Gatekeeper checks the ticket online |
| `yama-<version>-linux-x86_64.tar.gz` | `yama` binary |
| `yama-<version>-windows-x86_64.zip` | `yama.exe` (signed if the Windows secrets are set) |

`yama` was called `fuji-tui` up to 1.2; releases after that ship only `yama`. A 1.2 updater on Linux (tar.gz) or Windows
(zip) only knows the old name, so its first update brings the new `fuji` but leaves the old `fuji-tui` next to it; `yama`
arrives with the update after that, or by downloading the release again. `tools/update-packaging.sh` switches the package
manifests from `fuji-tui` to `yama` on the next stable release.

Right now only Mac arm64, Linux x86_64 and Windows x86_64 are built. To add Intel Mac / ARM Linux / ARM Windows,
add a job on that runner (the updater already finds files by their `<os>-<arch>` name).

Linux builds on Ubuntu 22.04 so the binary works with glibc 2.35 and later. The AppImage contains only the binary and doesn't bundle
libraries (it uses the machine's libxkbcommon, libxcb, libwayland, Vulkan loader and fontconfig). The GitHub token is stored in the
Secret Service (GNOME Keyring / KWallet); if the machine doesn't have one, it is only remembered while the app is open.

## Package managers

After a stable release is published, the `packaging` job runs `tools/update-packaging.sh <version>` and commits the new
version and checksums to `Casks/fuji.rb` (Homebrew), `packaging/winget` and `packaging/aur/fuji-bin` on main. The
Homebrew tap in this repo picks that up by itself; winget and the AUR need the new files sent to them by hand, as
[packaging/README.md](../packaging/README.md) describes. Pre-releases don't touch the manifests.

## Secrets to set

GitHub ▸ `mizzion-work/fuji` ▸ Settings ▸ Secrets and variables ▸ Actions ▸ New repository secret

| Secret | Value |
|---|---|
| `MACOS_CERTIFICATE` | the `.p12` file of the **Developer ID Application** certificate (including the private key), base64-encoded: `base64 -i cert.p12 \| pbcopy` |
| `MACOS_CERTIFICATE_PASSWORD` | the password set when exporting the `.p12` |
| `MACOS_SIGNING_IDENTITY` | the full certificate name, e.g. `Developer ID Application: Your Name (ABCDE12345)`, shown by `security find-identity -v -p codesigning` |
| `APPLE_TEAM_ID` | the 10-character Team ID, e.g. `ABCDE12345` |
| `NOTARY_KEY` | App Store Connect API key (`AuthKey_XXXX.p8`), base64-encoded |
| `NOTARY_KEY_ID` | the Key ID of that key |
| `NOTARY_ISSUER` | Issuer ID (Users and Access ▸ Integrations ▸ App Store Connect API page) |

How to get them:
- Developer ID cert: Xcode ▸ Settings ▸ Accounts ▸ Manage Certificates ▸ + ▸ Developer ID Application,
  then export it from Keychain Access as `.p12`
- API key: App Store Connect ▸ Users and Access ▸ Integrations ▸ Team Keys ▸ + (the Developer role is enough).
  The `.p8` can only be downloaded once.

The workflow's `GITHUB_TOKEN` is used to create the release; you don't set it yourself.

## Windows code signing (optional, currently off)

Windows files are currently not signed. As a result, SmartScreen shows "Windows protected your PC" the first time the installer
is opened (click More info ▸ Run anyway), and the updater doesn't check a signature, only SHA-256.

The workflow is ready to sign; there are just no secrets yet. If the secrets below are set, the `windows` job signs `fuji.exe` and
`setup.exe` with `signtool` (SHA-256 + RFC 3161 timestamp). If not, it keeps building unsigned as before.

| Secret / Variable | Value |
|---|---|
| `WINDOWS_CERTIFICATE` (secret) | the `.pfx` file of the code signing certificate (including the private key), base64-encoded |
| `WINDOWS_CERTIFICATE_PASSWORD` (secret) | the `.pfx` password |
| `WINDOWS_TIMESTAMP_URL` (variable, optional) | the timestamp server of the cert issuer (default `http://timestamp.digicert.com`) |

What to know before buying a cert:
- It must be a **code signing certificate** for Authenticode from a CA that Windows trusts (e.g. DigiCert, Sectigo,
  SSL.com). It costs roughly a few hundred dollars a year and requires identity verification (individual or company).
- Since 2023, the private key of new certs must live in hardware (USB token / HSM / cloud signing) and can no longer be exported as
  `.pfx`. That means the `.pfx` secret approach above only works for certs that can be exported. With a cloud cert
  (e.g. SSL.com eSigner, DigiCert KeyLocker) or **Azure Trusted Signing**, you need to change the
  `Code signing certificate` step + the `Sign-File` function in `tools/release-windows.ps1` to call that provider's tool instead.
- Azure Trusted Signing is the cheapest (about $10/month) but only accepts some countries/organizations; check first.
- A plain (OV) cert doesn't silence SmartScreen right away; it has to build reputation from download count first.
  EV certs used to skip this step, but Microsoft now treats OV and EV the same.

Nobody has created or added any cert for this repo yet.

## Linux signing

Not signed (most AppImages and .debs aren't signed either). Update security relies on SHA-256 + HTTPS + the GitHub
token. If a proper apt repository is ever set up, add a GPG key then.

## Running on your own machine

macOS:

```sh
export SIGN_IDENTITY="Developer ID Application: Your Name (ABCDE12345)"
export TEAM_ID=ABCDE12345
# pick one notarization method
export NOTARY_PROFILE=fuji   # from xcrun notarytool store-credentials fuji
sh tools/release.sh            # files go to dist/<version>/
sh tools/release.sh --upload   # + create a GitHub Release with gh
```

Linux (needs the build deps listed in `.github/workflows/ci.yml`, `dpkg-deb`, and `appimagetool` if you want an AppImage):

```sh
APPIMAGETOOL=/path/to/appimagetool sh tools/release-linux.sh   # dist/<version>/
```

Windows (Rust MSVC + Inno Setup 6):

```powershell
pwsh tools/release-windows.ps1   # dist\<version>\
```

`tools/release.sh --upload` still works on a Mac, but creates a release with only the Mac files. To publish all 3 OSes, use the Run workflow button or push a tag.

## Testing the updater against another repo

`FUJI_UPDATE_REPO=owner/repo` and `FUJI_UPDATE_API=https://...` change where the updater checks.

The widget extension (`Fuji.app/Contents/PlugIns/FujiWidgets.appex`, see [widgets.md](widgets.md)) needs no other
secret: `tools/release.sh` signs it with the same certificate, sandboxed and with the app group
`<APPLE_TEAM_ID>.com.mizzion-work.fuji`, and signs Fuji with that app group too.
