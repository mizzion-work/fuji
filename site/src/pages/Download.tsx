import type { ReactNode } from "react";
import { Code, DownloadButton, Footer, Nav, Reveal, useReveal } from "../components/ui";
import { hasDownload, site } from "../site.config";

export function Download() {
  useReveal();
  const v = site.version;
  return (
    <>
      <Nav />
      <main>
        <section className="sky relative overflow-hidden">
          <div className="grid-paper pointer-events-none absolute inset-0 [mask-image:linear-gradient(to_bottom,black,transparent)]" />
          <div className="sun-glow breathe pointer-events-none absolute -right-40 -top-40 size-[640px]" />
          <div className="pointer-events-none absolute right-[8%] top-24 size-40 rounded-full bg-sun sm:size-56" />
          <div className="relative mx-auto max-w-6xl px-6 pb-20 pt-36 sm:pt-44">
            <p className="font-mono text-xs uppercase tracking-[0.3em] text-muted">Base camp</p>
            <h1 className="mt-4 max-w-2xl font-display text-[clamp(2.4rem,5vw,4rem)] font-semibold leading-[1.04] tracking-[-0.035em]">
              Download fuji
            </h1>
            <p className="mt-5 max-w-lg text-lg text-muted">
              For {site.arch} Macs on macOS {site.minMacOS} or later.
              {hasDownload ? ` Version ${v}.` : " The first public release is on its way. You can build it from source today."}
            </p>
            <div className="mt-9">
              <DownloadButton big />
            </div>
          </div>
        </section>

        <div className="mx-auto grid max-w-6xl gap-16 px-6 py-20 lg:grid-cols-[220px_1fr]">
          <aside className="hidden lg:block">
            <nav className="sticky top-28 space-y-1 border-l border-line text-sm">
              {[
                ["#install", "Install"],
                ["#verify", "Verify the download"],
                ["#updates", "Updates & channels"],
                ["#source", "Build from source"],
                ["#requirements", "Requirements"],
              ].map(([h, l]) => (
                <a key={h} href={h} className="-ml-px block border-l border-transparent py-1.5 pl-4 text-muted transition hover:border-sun hover:text-ink">
                  {l}
                </a>
              ))}
            </nav>
          </aside>

          <div className="max-w-2xl space-y-20">
            <Block id="install" title="Install">
              <ol className="list-decimal space-y-2 pl-5 text-muted marker:text-ink">
                <li>
                  Open <Mono>Fuji-{v}.dmg</Mono> and drag <b className="text-ink">Fuji</b> into Applications.
                </li>
                <li>Open fuji from Applications or Spotlight.</li>
                <li>
                  Press <Mono>⌘O</Mono> and pick a repository, or run <Mono>fuji ~/path/to/repo</Mono> from a terminal.
                </li>
              </ol>
              <p className="mt-4 text-sm text-muted">
                Each release has a <Mono>.dmg</Mono> to install by hand and a <Mono>.zip</Mono> that fuji's updater uses.
              </p>
            </Block>

            <Block id="verify" title="Verify the download">
              <p className="text-muted">
                Every release is signed with a Developer ID, notarized by Apple and published with a SHA-256 checksum. To check a
                file yourself:
              </p>
              <Code>{`$ shasum -a 256 Fuji-${v}-macos-arm64.zip
$ cat Fuji-${v}-macos-arm64.zip.sha256   # the two should match

$ spctl --assess --verbose /Applications/Fuji.app
/Applications/Fuji.app: accepted
source=Notarized Developer ID`}</Code>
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
                  Pre-releases too, such as <Mono>0.3.0-beta.1</Mono>.
                </Card>
              </div>
              <p className="text-sm text-muted">
                Before it installs anything, the updater checks the checksum, the code signature, the team that signed it and
                Apple's notarization. If any check fails, nothing is replaced.
              </p>
            </Block>

            <Block id="source" title="Build from source">
              <p className="text-muted">
                You need the latest stable Rust and the full Xcode app (the build uses <Mono>xcrun metal</Mono>).
              </p>
              <Code>{`# Rust and Xcode
$ rustup update stable
$ sudo xcode-select -s /Applications/Xcode.app
$ xcodebuild -downloadComponent MetalToolchain   # if metal is missing

# run fuji against any repository
$ cargo run -p fuji -- ~/path/to/repo

# or build a real Fuji.app you can drag into Applications
$ sh tools/bundle.sh
$ open target/release/Fuji.app`}</Code>
              <p className="text-sm text-muted">
                No full Xcode? Add <Mono>--features runtime_shaders</Mono> to compile shaders when the app starts instead.
                Syntax diffs need difftastic: <Mono>brew install difftastic</Mono>.
              </p>
            </Block>

            <Block id="requirements" title="Requirements">
              <dl className="divide-y divide-line overflow-hidden rounded-xl border border-line bg-card text-sm">
                {[
                  ["macOS", `${site.minMacOS} or later`],
                  ["Mac", site.arch],
                  ["git", "Installed on your Mac (fuji runs it for every operation)"],
                  ["Optional", "difftastic for Syntax diffs, Git LFS for large files"],
                ].map(([k, d]) => (
                  <div key={k} className="grid grid-cols-[120px_1fr] gap-4 px-5 py-3.5">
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
  return <code className="rounded bg-paper px-1.5 py-0.5 font-mono text-[0.88em] text-ink">{children}</code>;
}
