# Package manifests

| Package manager | Manifest | How it reaches users |
|---|---|---|
| Homebrew (macOS) | [`Casks/fuji.rb`](../Casks/fuji.rb) | This repo is its own tap: `brew tap mizzion-work/fuji https://github.com/mizzion-work/fuji` then `brew install --cask mizzion-work/fuji/fuji` (Homebrew 6 only loads a third-party cask once it is trusted, and the full name trusts just this cask) |
| winget (Windows) | [`winget/`](winget) | Has to be merged into [microsoft/winget-pkgs](https://github.com/microsoft/winget-pkgs) |
| AUR (Arch Linux) | [`aur/fuji-bin/`](aur/fuji-bin) | Has to be pushed to the AUR by an AUR account |
| apt (Debian, Ubuntu) | [`tools/apt-repo.sh`](../tools/apt-repo.sh) | Our own repository at `https://gitfuji.dev/apt`, published by the release workflow once `APT_SIGNING_KEY` is set |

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

## apt

`https://gitfuji.dev/apt` is an apt repository of our own. Cloudflare Pages serves the signed index from
`site/public/apt`; the `.deb` files stay in GitHub Releases, and `site/public/_redirects` sends apt's
`/apt/pool/v<version>/<file>` requests there. On each stable release the `apt` job in `release.yml` runs
`.github/workflows/apt-repo.yml`, which builds and signs the index with `tools/apt-repo.sh`, commits it, waits for the
site to serve it and installs Fuji from it on Ubuntu 24.04, Ubuntu 22.04 and Debian 12. Run **apt repository** from the
Actions tab to publish the latest release by hand. The **Packaging** workflow tests the script with a throwaway key.

Users add it once:

```sh
curl -fsSL https://gitfuji.dev/apt/fuji.gpg | sudo tee /usr/share/keyrings/fuji.gpg >/dev/null
echo "deb [arch=amd64 signed-by=/usr/share/keyrings/fuji.gpg] https://gitfuji.dev/apt stable main" | sudo tee /etc/apt/sources.list.d/fuji.list
sudo apt update && sudo apt install fuji
```

### The signing key

The index is signed with a GPG key whose private half is the `APT_SIGNING_KEY` secret. Until that secret exists the
workflow skips with a warning. To make one (macOS: `brew install gnupg` first):

```sh
gpg --batch --passphrase '' --quick-gen-key "Fuji apt repository" ed25519 sign never
gpg --armor --export-secret-keys "Fuji apt repository" | gh secret set APT_SIGNING_KEY -R mizzion-work/fuji
gh workflow run apt-repo.yml -R mizzion-work/fuji
```

Keep a backup of the key (`gpg --armor --export-secret-keys "Fuji apt repository" > fuji-apt-key.asc`, somewhere
safe). With a new key every user has to fetch `fuji.gpg` again before `apt update` works.

## Flathub

Not in this repo. Flathub's [requirements](https://docs.flathub.org/docs/for-app-authors/requirements) don't accept
manifests with AI-generated or AI-assisted content, don't allow AI tools to open or automate submissions, and ask
submitters to disclose AI-generated code in the app.
