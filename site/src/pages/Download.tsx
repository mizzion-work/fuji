import type { ReactNode } from "react";
import { Code, DownloadButton, Footer, Nav, PlatformIcon, PlatformList, Reveal, useReveal } from "../components/ui";
import type { PlatformId } from "../site.config";
import { downloadHref, hasDownload, platformOrder, site } from "../site.config";

export function Download() {
  useReveal();
  const v = site.version;
  const anyDownload = platformOrder.some(hasDownload);
  return (
    <>
      <Nav />
      <main>
        <section className="sky relative overflow-hidden">
          <div className="grid-paper pointer-events-none absolute inset-0 [mask-image:linear-gradient(to_bottom,black,transparent)]" />
          <div className="sun-glow breathe pointer-events-none absolute -right-40 -top-40 size-[640px]" />
          <div className="pointer-events-none absolute -right-12 top-20 size-28 rounded-full bg-sun sm:right-[8%] sm:top-24 sm:size-56" />
          <div className="relative mx-auto max-w-6xl px-5 pb-16 pt-28 sm:px-6 sm:pb-20 sm:pt-44">
            <p className="font-mono text-xs uppercase tracking-[0.3em] text-muted">Base camp</p>
            <h1 className="mt-4 max-w-2xl font-display text-[clamp(2.4rem,5vw,4rem)] font-semibold leading-[1.04] tracking-[-0.035em]">
              Download fuji
            </h1>
            <p className="mt-5 max-w-lg text-lg text-muted">
              <PlatformList className="mr-2 align-middle" />
              {anyDownload ? ` Version ${v}.` : " You can build it from source."}
            </p>
            <div className="mt-9">
              <DownloadButton big />
            </div>
          </div>
        </section>

        <div className="mx-auto grid max-w-6xl gap-16 px-5 py-16 sm:px-6 sm:py-20 lg:grid-cols-[220px_1fr]">
          <aside className="hidden lg:block">
            <nav className="sticky top-28 space-y-1 border-l border-line text-sm">
              {[
                ["#platforms", "Platforms"],
                ["#install", "Install"],
                ["#verify", "Verify the download"],
                ["#updates", "Updates & channels"],
                ["#tui", "yama (terminal)"],
                ["#phone", "Phone app (preview)"],
                ["#source", "Build from source"],
                ["#requirements", "Requirements"],
              ].map(([h, l]) => (
                <a key={h} href={h} className="-ml-px block border-l border-transparent py-1.5 pl-4 text-muted transition hover:border-sun hover:text-ink">
                  {l}
                </a>
              ))}
            </nav>
          </aside>

          <div className="min-w-0 max-w-2xl space-y-16 sm:space-y-20">
            <Block id="platforms" title="Platforms">
              <div className="grid gap-3 sm:grid-cols-3">
                {platformOrder.map((id) => {
                  const p = site.platforms[id];
                  return (
                    <div key={id} className="flex flex-col rounded-xl border border-line bg-card p-5">
                      <span className="flex items-center gap-2 font-medium">
                        <PlatformIcon id={id} className="size-5" />
                        {p.name}
                      </span>
                      <p className="mt-2 flex-1 text-sm text-muted">{p.requirement}</p>
                      <a
                        href={downloadHref(id)}
                        className="mt-4 inline-flex items-center justify-center gap-2 rounded-full border border-line px-4 py-2 text-sm font-medium transition hover:border-accent/50"
                      >
                        {hasDownload(id) ? `Get the ${p.file}` : "Build from source"}
                      </a>
                    </div>
                  );
                })}
              </div>
              <p className="text-sm text-muted">
                Each release also has a <Mono>.tar.gz</Mono> and a <Mono>.deb</Mono> for Linux and a <Mono>.zip</Mono> for
                Windows.
                {site.releasesUrl && (
                  <>
                    {" "}
                    <a href={site.releasesUrl} className="underline decoration-line underline-offset-4 hover:text-ink">
                      All files
                    </a>
                  </>
                )}
              </p>
            </Block>

            <Block id="install" title="Install">
              <Sub title="macOS">
                <p className="mb-2 text-muted">With Homebrew, which also adds the fuji and yama commands (fuji-tui up to 1.2):</p>
                <Code>{`$ brew tap mizzion-work/fuji https://github.com/mizzion-work/fuji
$ brew install --cask mizzion-work/fuji/fuji`}</Code>
                <p className="mb-2 mt-4 text-muted">Or by hand:</p>
                <ol className="list-decimal space-y-2 pl-5 text-muted marker:text-ink">
                  <li>
                    Open <Mono>Fuji-{v}.dmg</Mono> and drag <b className="text-ink">Fuji</b> into Applications.
                  </li>
                  <li>Open fuji from Applications or Spotlight.</li>
                  <li>
                    Press <Mono>⌘O</Mono> and pick a repository.
                  </li>
                  <li>
                    To open repositories from a terminal, choose Settings ▸ General ▸{" "}
                    <b className="text-ink">Install Command Line Tool</b> once, then run <Mono>fuji ~/path/to/repo</Mono>.
                  </li>
                </ol>
              </Sub>
              <Sub title="Windows">
                <ol className="list-decimal space-y-2 pl-5 text-muted marker:text-ink">
                  <li>
                    Run <Mono>Fuji-{v}-windows-x86_64-setup.exe</Mono>. It installs for your user only, no admin rights needed.
                    Tick <b className="text-ink">Add the fuji command to PATH</b> to open repositories from a terminal.
                  </li>
                  <li>
                    Open fuji from the Start menu. Press <Mono>Ctrl+O</Mono> and pick a repository.
                  </li>
                </ol>
                <p className="mt-3 text-sm text-muted">
                  Builds aren't code-signed yet, so SmartScreen may say it doesn't know the app. Choose More info ▸ Run anyway.
                  Prefer no installer? The <Mono>.zip</Mono> holds <Mono>fuji.exe</Mono> alone.
                </p>
              </Sub>
              <Sub title="Linux">
                <p className="mb-2 text-muted">On Debian and Ubuntu, from fuji's apt repository, so apt keeps it up to date:</p>
                <Code>{`$ curl -fsSL https://gitfuji.dev/apt/fuji.gpg | sudo tee /usr/share/keyrings/fuji.gpg >/dev/null
$ echo "deb [arch=amd64 signed-by=/usr/share/keyrings/fuji.gpg] https://gitfuji.dev/apt stable main" \\
    | sudo tee /etc/apt/sources.list.d/fuji.list
$ sudo apt update && sudo apt install fuji`}</Code>
                <p className="mt-3 text-sm text-muted">
                  Arch Linux (AUR): the <Mono>fuji-bin</Mono> package is temporarily unavailable. Use the AppImage or the{" "}
                  <Mono>.tar.gz</Mono> for now.
                </p>
                <p className="mb-2 mt-4 text-muted">Or with a downloaded file:</p>
                <Code>{`# AppImage: one file, updates itself
$ chmod +x Fuji-${v}-linux-x86_64.AppImage
$ ./Fuji-${v}-linux-x86_64.AppImage

# Debian, Ubuntu: also adds the fuji command
$ sudo apt install ./Fuji-${v}-linux-x86_64.deb
$ fuji ~/path/to/repo`}</Code>
                <p className="mt-3 text-sm text-muted">
                  The <Mono>.tar.gz</Mono> holds the <Mono>fuji</Mono> binary, a <Mono>.desktop</Mono> file and the icon. With the
                  AppImage or the <Mono>.tar.gz</Mono>, choose Settings ▸ General ▸ Install Command Line Tool to get a{" "}
                  <Mono>fuji</Mono> command in <Mono>~/.local/bin</Mono>. GitHub tokens are kept in your desktop keyring (GNOME
                  Keyring, KWallet).
                </p>
              </Sub>
            </Block>

            <Block id="verify" title="Verify the download">
              <p className="text-muted">
                Every file except the <Mono>.dmg</Mono> is published with a SHA-256 checksum next to it. Mac builds are also
                signed with a Developer ID and notarized by Apple. To check a file yourself:
              </p>
              <Code>{`# macOS
$ shasum -a 256 Fuji-${v}-macos-arm64.zip
$ spctl --assess --verbose /Applications/Fuji.app   # source=Notarized Developer ID

# Linux
$ sha256sum -c Fuji-${v}-linux-x86_64.AppImage.sha256

# Windows (PowerShell)
> (Get-FileHash Fuji-${v}-windows-x86_64-setup.exe).Hash
> Get-Content Fuji-${v}-windows-x86_64-setup.exe.sha256   # the two should match`}</Code>
            </Block>

            <Block id="updates" title="Updates & channels">
              <p className="text-muted">
                fuji checks for a new version shortly after it opens and then every six hours. A new version downloads quietly
                and asks you to restart when it is ready. Choose a channel in Settings ▸ General ▸ Updates.
              </p>
              <div className="grid gap-3 sm:grid-cols-2">
                <Card title="Stable" note="Recommended">
                  Regular releases only.
                </Card>
                <Card title="Beta" note="Early">
                  Pre-releases too, such as <Mono>1.1.0-beta.1</Mono>.
                </Card>
              </div>
              <p className="text-sm text-muted">
                Before it installs anything, the updater checks the checksum. On a Mac it also checks the code signature, the
                team that signed it and Apple's notarization. If any check fails, nothing is replaced. The AppImage, the{" "}
                <Mono>.tar.gz</Mono> folder and Windows installs update in place; a <Mono>.deb</Mono> install updates when you
                install the next <Mono>.deb</Mono>.
              </p>
            </Block>

            <Block id="tui" title="yama (terminal)">
              <p className="text-muted">
                yama (やま, “mountain”) is fuji in the terminal: the same git engine, drawn as text. It comes inside every
                fuji download and updates with the app. In fuji, Settings ▸ General ▸ Install Command Line Tools adds the{" "}
                <Mono>fuji</Mono> and <Mono>yama</Mono> commands (on Windows, the installer's "Add fuji to PATH"
                option). It is also on the release page on its own as{" "}
                <Mono>yama-&lt;version&gt;-macos-arm64.tar.gz</Mono>, <Mono>-linux-x86_64.tar.gz</Mono> and{" "}
                <Mono>-windows-x86_64.zip</Mono>, each with a checksum. Or build it from source:
              </p>
              <Code>{`$ git clone https://github.com/mizzion-work/fuji
$ cd fuji
$ cargo install --path crates/yama
$ yama ~/path/to/repo    # press ? for every key`}</Code>
              <p className="text-sm text-muted">
                Fuji 1.2 and earlier call it <Mono>fuji-tui</Mono> (files named{" "}
                <Mono>fuji-tui-&lt;version&gt;-…</Mono>).
              </p>
            </Block>

            <Block id="phone" title="Phone app (preview)">
              <p className="text-muted">
                The companion app shows your agents' worktrees, answers their questions and reviews diffs while you're
                away. It isn't in the App Store or Play Store yet: build it from <Mono>mobile/</Mono> with{" "}
                <a href="https://nsh.dev" className="underline decoration-line underline-offset-4 hover:text-ink">
                  Native Shell
                </a>{" "}
                0.10 (Android below; iOS needs a Mac with Xcode, see mobile/README.md).
              </p>
              <Code>{`# 1. build the Android app (needs the Android SDK and NDK)
$ cd fuji/mobile
$ nsh package --target android --abi arm64-v8a

# 2. on the computer, in fuji
Settings ▸ Mobile ▸ Phone access   (turn on)
Settings ▸ Mobile ▸ Pair a Phone   (shows a QR code and a FUJI2… code)

# 3. in the app on your phone: scan the code, or paste it, and tap Pair`}</Code>
              {site.repoUrl && (
                <p className="text-sm text-muted">
                  Pairing, push notifications and what has been tested:{" "}
                  <a href={`${site.repoUrl}/blob/main/docs/mobile.md`} className="underline decoration-line underline-offset-4 hover:text-ink">
                    docs/mobile.md
                  </a>
                  .
                </p>
              )}
            </Block>

            <Block id="source" title="Build from source">
              <p className="text-muted">
                You need the latest stable Rust and git. The first build takes a few minutes.
              </p>
              <Code>{`$ git clone https://github.com/mizzion-work/fuji
$ cd fuji`}</Code>
              <Sub title="macOS">
                <p className="mb-3 text-sm text-muted">
                  Also the full Xcode app (the build uses <Mono>xcrun metal</Mono>).
                </p>
                <Code>{`$ rustup update stable
$ sudo xcode-select -s /Applications/Xcode.app
$ xcodebuild -downloadComponent MetalToolchain   # if metal is missing

# run fuji against any repository
$ cargo run -p fuji -- ~/path/to/repo

# or build a real Fuji.app you can drag into Applications
$ sh tools/bundle.sh
$ open target/release/Fuji.app`}</Code>
                <p className="mt-3 text-sm text-muted">
                  No full Xcode? Add <Mono>--features runtime_shaders</Mono> to compile shaders when the app starts instead.
                </p>
              </Sub>
              <Sub title="Linux">
                <Code>{`# Debian, Ubuntu
$ sudo apt install pkg-config libssl-dev libfontconfig1-dev \\
    libxkbcommon-x11-dev libx11-xcb-dev libwayland-dev libvulkan-dev libdbus-1-dev

$ cargo run --release -p fuji -- ~/path/to/repo`}</Code>
              </Sub>
              <Sub title="Windows">
                <p className="mb-3 text-sm text-muted">
                  Install Rust with the MSVC toolchain (it asks for the Visual Studio Build Tools) and Git for Windows.
                </p>
                <Code>{`> cargo run --release -p fuji -- C:\\path\\to\\repo`}</Code>
              </Sub>
              <p className="text-sm text-muted">
                Syntax diffs need difftastic (<Mono>brew install difftastic</Mono>, <Mono>cargo install difftastic</Mono> or your
                package manager).
              </p>
            </Block>

            <Block id="requirements" title="Requirements">
              <dl className="divide-y divide-line overflow-hidden rounded-xl border border-line bg-card text-sm">
                {[
                  ...platformOrder.map((id) => [site.platforms[id].name, site.platforms[id].requirement]),
                  ["Linux graphics", "A Vulkan driver (Mesa is fine), X11 or Wayland"],
                  ["git", "Installed and on PATH (fuji runs it for every operation)"],
                  ["Optional", "difftastic for Syntax diffs, Git LFS for large files"],
                ].map(([k, d]) => (
                  <div key={k} className="grid gap-1 px-5 py-3.5 sm:grid-cols-[120px_1fr] sm:gap-4">
                    <dt className="text-muted">{k}</dt>
                    <dd>{d}</dd>
                  </div>
                ))}
              </dl>
            </Block>
          </div>
        </div>
      </main>
      <Footer />
    </>
  );
}

const subIcon: Record<string, PlatformId> = { macOS: "macos", Linux: "linux", Windows: "windows" };

function Sub({ title, children }: { title: string; children: ReactNode }) {
  const icon = subIcon[title];
  return (
    <div className="min-w-0">
      <h3 className="mb-3 flex items-center gap-2 font-medium">
        {icon && <PlatformIcon id={icon} className="size-4 text-muted" />}
        {title}
      </h3>
      {children}
    </div>
  );
}

function Block({ id, title, children }: { id: string; title: string; children: ReactNode }) {
  return (
    <Reveal as="section" className="space-y-5">
      <h2 id={id} className="scroll-mt-28 font-display text-2xl font-semibold tracking-tight">
        {title}
      </h2>
      {children}
    </Reveal>
  );
}

function Card({ title, note, children }: { title: string; note: string; children: ReactNode }) {
  return (
    <div className="rounded-xl border border-line bg-card p-5">
      <div className="flex items-center justify-between">
        <span className="font-medium">{title}</span>
        <span className="font-mono text-[11px] text-muted">{note}</span>
      </div>
      <p className="mt-2 text-sm text-muted">{children}</p>
    </div>
  );
}

function Mono({ children }: { children: ReactNode }) {
  return <code className="rounded bg-paper px-1.5 py-0.5 font-mono text-[0.88em] text-ink [overflow-wrap:anywhere]">{children}</code>;
}
