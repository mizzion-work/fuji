# Package manifests

| Package manager | Manifest | How it reaches users |
|---|---|---|
| Homebrew (macOS) | [`Casks/fuji.rb`](../Casks/fuji.rb) | This repo is its own tap: `brew tap mizzion-work/fuji https://github.com/mizzion-work/fuji` then `brew install --cask mizzion-work/fuji/fuji` (Homebrew 6 only loads a third-party cask once it is trusted, and the full name trusts just this cask) |
| winget (Windows) | [`winget/`](winget) | Has to be merged into [microsoft/winget-pkgs](https://github.com/microsoft/winget-pkgs) |
| AUR (Arch Linux) | [`aur/fuji-bin/`](aur/fuji-bin) | Has to be pushed to the AUR by an AUR account |

On every stable release the `packaging` job in `.github/workflows/release.yml` runs `tools/update-packaging.sh`, which
points all three at the new version and checksums (and adds `yama`, fuji-tui's new name, the first time) and commits that to main. The Homebrew tap is then up to date by
itself. winget and the AUR still need the new files sent to them (below). The **Packaging** workflow installs Fuji
through each manifest on macOS, Windows and Arch whenever they change.

## Homebrew

The cask installs `Fuji.app` and puts `fuji` (opens repositories in the running Fuji) and `fuji-tui` on PATH (`yama`, its new name, from the release after 1.2.0). Fuji
updates itself (`auto_updates true`), so `brew upgrade` leaves it alone unless you pass `--greedy`.

The official [homebrew/cask](https://github.com/Homebrew/homebrew-cask) only takes projects that meet Homebrew's
[notability rules](https://docs.brew.sh/Package-Acceptance-Policy): for a self-submission, at least 225 stars, 90 forks
or 90 watchers, and a repository at least 30 days old. Once fuji gets there, the cask can be submitted as it is and the
tap install becomes `brew install --cask fuji`.

## winget

Package id `mizzion-work.Fuji`, user-scope Inno Setup installer, adds `fuji` and `fuji-tui` (and `yama` from the release after 1.2.0) to PATH, depends on
`Git.Git`.

First submission: fork microsoft/winget-pkgs, copy the three files into `manifests/m/mizzion-work/Fuji/<version>/` and
open a pull request. Or, with [wingetcreate](https://github.com/microsoft/winget-create) and a GitHub token:

```powershell
wingetcreate submit --token <token> packaging\winget
```

Later releases: `wingetcreate update mizzion-work.Fuji --version <version> --urls <setup.exe URL> --submit --token <token>`,
or submit the updated `packaging\winget` folder again. Windows builds are unsigned for now; winget's validation runs
the installer through malware scans, and an unsigned installer can make that slower.

## AUR

`fuji-bin` installs the prebuilt Linux release (`/usr/bin/fuji`, `/usr/bin/fuji-tui`, `/usr/bin/yama` from the release after 1.2.0, the desktop file and icon).
Pushing needs an [AUR account](https://aur.archlinux.org/register) with an SSH key:

```sh
git clone ssh://aur@aur.archlinux.org/fuji-bin.git aur-fuji-bin
cp packaging/aur/fuji-bin/PKGBUILD packaging/aur/fuji-bin/.SRCINFO aur-fuji-bin/
cd aur-fuji-bin && git add PKGBUILD .SRCINFO && git commit -m "Update to <version>" && git push
```

Repeat the copy, commit and push for every release. `.SRCINFO` must match the PKGBUILD (`makepkg --printsrcinfo`); the
Packaging workflow checks that.

## Flathub

Not in this repo. Flathub's [requirements](https://docs.flathub.org/docs/for-app-authors/requirements) don't accept
manifests with AI-generated or AI-assisted content, don't allow AI tools to open or automate submissions, and ask
submitters to disclose AI-generated code in the app.
