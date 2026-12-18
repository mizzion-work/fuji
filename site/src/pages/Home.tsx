import type { ReactNode } from "react";
import { PixelScene } from "../components/PixelScene";
import { AgentTrails, MiniDiff, MiniPRs, Summit } from "../components/Scenes";
import { Code, DownloadButton, Footer, Kbd, Nav, PlatformList, Reveal, Shot, Station, useMod, useReveal } from "../components/ui";
import { site } from "../site.config";

export function Home() {
  useReveal();
  return (
    <>
      <Nav />
      <main>
        <Hero />
        <Graph />
        <Changes />
        <Agents />
        <HardParts />
        <PullRequests />
        <Everything />
        <Roots />
        <Summit />
      </main>
      <Footer />
    </>
  );
}

/* ── Hero ──────────────────────────────────────────────────────────────── */

function Hero() {
  return (
    <section className="relative">
      <div className="sky hero-sky relative h-[max(640px,min(92vh,880px))] overflow-hidden">
        <PixelScene
          cols={300}
          rows={170}
          options={{ peak: 0.64, sky: 0.55, fadeEdges: false, treesLeft: 0, treesRight: 0.5 }}
          position="64% 100%"
          className="hero-scene"
        />
        <div className="hero-wash pointer-events-none absolute inset-0" />
        <div className="relative mx-auto max-w-6xl px-5 pt-28 sm:px-6 sm:pt-40">
          <div className="rise max-w-2xl">
            <p className="inline-flex flex-wrap items-center gap-x-2 gap-y-1 rounded-2xl border border-line bg-card/70 px-3 py-1 font-mono text-xs text-muted backdrop-blur sm:rounded-full">
              <span className="size-1.5 rounded-full bg-sun" />
              v{site.version} · Rust + GPUI ·
              <PlatformList className="gap-x-2.5" />
            </p>
            <h1 className="mt-6 font-display text-[clamp(2.6rem,6vw,4.6rem)] font-semibold leading-[1.02] tracking-[-0.035em]">
              See every branch
              <br />
              <span className="text-navy dark:text-[#9dbde0]">from the summit.</span>
            </h1>
            <p className="mt-6 max-w-lg text-lg leading-relaxed text-muted">
              fuji is a native Git client for macOS, Linux and Windows. Give each coding agent its own worktree, then
              review, stage and merge what they built, in one calm window.
            </p>
            <div className="mt-8 flex flex-col items-start gap-4">
              <DownloadButton />
              <a
                href="#graph"
                className="inline-flex items-center gap-2 rounded-full border border-line bg-card/70 px-5 py-3 text-sm font-medium backdrop-blur transition hover:border-accent/50"
              >
                Start the climb <span aria-hidden="true">↓</span>
              </a>
            </div>
          </div>
        </div>
      </div>
      <div className="relative z-10 mx-auto -mt-24 max-w-6xl px-4 sm:-mt-32 sm:px-6">
        <div className="rise" style={{ animationDelay: "250ms" }}>
          <Shot name="graph" alt="fuji showing a repository's commit graph, branches sidebar and working copy" h={975} eager />
        </div>
        <ul className="mt-8 flex flex-wrap justify-center gap-x-8 gap-y-2 font-mono text-xs text-muted">
          <li>◆ Native, drawn on the GPU</li>
          <li>◆ Runs the git you already have</li>
          <li>◆ No account needed</li>
          <li>◆ Colour-blind safe git colours</li>
        </ul>
      </div>
    </section>
  );
}

/* ── Layout helpers ────────────────────────────────────────────────────── */

function Section({ id, children, className = "" }: { id?: string; children: ReactNode; className?: string }) {
  return (
    <section id={id} className={`relative mx-auto max-w-6xl px-5 py-20 sm:px-6 sm:py-32 ${className}`}>
      {children}
    </section>
  );
}

function Heading({ children, sub }: { children: ReactNode; sub: ReactNode }) {
  return (
    <>
      <h2 className="mt-5 max-w-2xl font-display text-[clamp(2rem,4vw,3.1rem)] font-semibold leading-[1.08] tracking-[-0.03em]">
        {children}
      </h2>
      <p className="mt-5 max-w-xl text-lg leading-relaxed text-muted">{sub}</p>
    </>
  );
}

function Points({ items }: { items: [string, string][] }) {
  return (
    <ul className="mt-8 grid gap-5 sm:grid-cols-2">
      {items.map(([t, d]) => (
        <li key={t} className="border-l-2 border-line pl-4 transition hover:border-sun">
          <h3 className="font-medium">{t}</h3>
          <p className="mt-1 text-sm leading-relaxed text-muted">{d}</p>
        </li>
      ))}
    </ul>
  );
}

/* ── Stations ──────────────────────────────────────────────────────────── */

function Graph() {
  const mod = useMod();
  return (
    <Section id="graph">
      <Reveal>
        <Station n="1" alt="600 m">
          The graph
        </Station>
        <Heading sub="Lanes, branches, tags and stashes on one quiet map. Find any commit by message, author, SHA or path, and never lose your place.">
          Your history, drawn like a trail map.
        </Heading>
        <Points
          items={[
            ["Readable lanes", "Ref chips, avatars and a glowing HEAD, so you can tell at a glance where each branch left the trunk."],
            ["Search that understands git", `Type author:, sha:, msg:, path: or content: in the search box. ${mod === "⌘" ? "⌘F" : "Ctrl+F"} jumps straight there.`],
            ["Everything in the sidebar", "Branches, remotes, tags, stashes and worktrees, each with a quick filter and a + to make a new one."],
            ["Drag to merge", "Drop one branch onto another to merge or rebase it. Undo is one keystroke away."],
          ]}
        />
      </Reveal>
    </Section>
  );
}

function Changes() {
  return (
    <div className="bg-paper">
      <Section>
        <div className="grid items-center gap-14 lg:grid-cols-[1fr_1.1fr]">
          <Reveal>
            <Station n="2" alt="1,400 m">
              Changes
            </Station>
            <Heading sub="Stage a whole file, a hunk, or just the one line you meant. Read diffs your way, then write the commit without leaving the window.">
              Stage exactly the lines you mean.
            </Heading>
            <Points
              items={[
                ["Unified or split", "Side by side when there is room, unified when the window is narrow."],
                ["Syntax-aware diffs", "Switch to Syntax mode to diff by structure with difftastic, not by line."],
                ["Blame and file history", "Follow a file back through time, line by line."],
                ["A careful commit box", "Amend, sign-off and skip hooks are right there, with a length hint on the summary."],
              ]}
            />
          </Reveal>
          <Reveal>
            <MiniDiff />
          </Reveal>
        </div>
      </Section>
    </div>
  );
}

function Agents() {
  const mod = useMod();
  const split = mod === "⌘" ? "⌘⇧D" : "Ctrl+Shift+D";
  return (
    <Section id="agents">
      <div className="grid items-center gap-14 lg:grid-cols-[1.1fr_1fr]">
        <Reveal className="order-2 lg:order-1">
          <AgentTrails />
        </Reveal>
        <Reveal className="order-1 lg:order-2">
          <Station n="5" alt="2,305 m">
            Agents
          </Station>
          <Heading sub="fuji was built for working alongside coding agents. Each one climbs its own trail, and you decide what reaches the top.">
            One worktree per agent. One place to review them all.
          </Heading>
          <Points
            items={[
              ["Start agents from the board", "Type a task, pick the agent and how many. fuji makes a branch and worktree for each and runs it in its terminal, herdr, tmux or a command of yours."],
              ["The worktree board", "Every worktree with its state, diff against main, CI and last activity. Comment on lines, approve or ask for changes, then land it."],
              ["Live diff beside the terminal", `${split} splits the window: the agent's terminal on one side, its changes against HEAD on the other, updating as it saves.`],
              ["Agents report back", "Agents post their status and read your comments through fuji's MCP server. It runs over stdio and can't merge, rebase or delete."],
              ["Know when they finish", "A notification when an agent is done, so you can stop watching."],
              ["From the menu bar", "On a Mac, a small popover lists your worktrees without opening the main window."],
            ]}
          />
          <p className="mt-6 text-sm text-muted">Input methods work in the built-in terminal, Thai included.</p>
        </Reveal>
      </div>
    </Section>
  );
}

function HardParts() {
  const mod = useMod();
  const cards: [string, string, string][] = [
    ["Conflict resolver", "Take ours, theirs or both for each conflict and see the merged result before you mark it resolved.", "conflict"],
    ["Visual interactive rebase", "Reorder, squash, fixup and reword by dragging rows instead of editing a todo file.", "rebase"],
  ];
  return (
    <div className="relative overflow-hidden bg-paper">
      <div className="grid-paper pointer-events-none absolute inset-0 opacity-70" />
      <Section className="relative">
        <Reveal>
          <Station n="7" alt="3,010 m">
            Steep sections
          </Station>
          <Heading sub="Merge conflicts, rebases and mistakes are where Git clients usually get stressful. fuji slows them down and shows you every step.">
            The steep parts, made steady.
          </Heading>
        </Reveal>
        <div className="mt-14 grid gap-8 lg:grid-cols-2">
          {cards.map(([t, d, shot]) => (
            <Reveal key={t}>
              <Shot name={shot} alt={t} w={shot === "conflict" ? 822 : 640} h={shot === "conflict" ? 484 : 376} />
              <h3 className="mt-5 text-lg font-medium">{t}</h3>
              <p className="mt-1 text-muted">{d}</p>
            </Reveal>
          ))}
        </div>
        <Reveal className="mt-12 flex flex-wrap items-center gap-x-6 gap-y-3 rounded-2xl border border-line bg-card px-6 py-5">
          <span className="font-medium">Undo and redo for git</span>
          <span className="text-muted">Commit, checkout, merge or delete by mistake?</span>
          <span className="flex items-center gap-1.5 text-sm">
            <Kbd>{mod}</Kbd>
            <Kbd>Z</Kbd>
            <span className="text-muted">puts it back.</span>
          </span>
        </Reveal>
      </Section>
    </div>
  );
}

function PullRequests() {
  const hosts = ["GitHub", "GitLab", "Bitbucket Cloud", "Azure DevOps"];
  return (
    <Section>
      <div className="grid items-center gap-14 lg:grid-cols-[1fr_1.15fr]">
        <Reveal>
          <Station n="8" alt="3,360 m">
            Pull requests
          </Station>
          <Heading sub="List, read, check, comment, review, merge, check out and open pull requests without switching to the browser.">
            Review the pull request where the code is.
          </Heading>
          <ul className="mt-8 flex flex-wrap gap-2">
            {hosts.map((h) => (
              <li key={h} className="rounded-full border border-line bg-card px-4 py-1.5 text-sm">
                {h}
              </li>
            ))}
          </ul>
        </Reveal>
        <Reveal>
          <MiniPRs />
        </Reveal>
      </div>
    </Section>
  );
}

function Everything() {
  const items: [string, string][] = [
    ["Tab groups", "Keep repos together by project, in folders of tabs."],
    ["Background fetch", "Ahead and behind counts stay current on their own."],
    ["Command palette", "Every action, a few keystrokes away. Quick Open for files."],
    ["Files and editor", "Browse the tree, edit with highlighting, preview Markdown."],
    ["Git LFS", "See pointers and downloads, fetch, pull, lock and track."],
    ["Signed commits", "GPG, SSH and X.509 signatures shown as clear badges."],
    ["12 themes built in", "Catppuccin, Dracula, Gruvbox, Nord, Solarized, Tokyo Night and more, or drop in a JSON theme of your own."],
    ["Your fonts and panes", "Pick your interface and code fonts, and let panes touch (Attached) or float as rounded cards (Islands)."],
    ["difftool and mergetool", "Run fuji setup once, then git difftool opens in fuji."],
    ["Small windows", "Panels fold into drawers when you make the window narrow."],
    ["Updates", "Checked updates on a Stable or Beta channel, on every platform."],
    ["Crash reports stay home", "Logs stay on your computer. Nothing is sent anywhere."],
    ["A bigger diff", "Expand a diff into the middle of the window, or pop it out into its own."],
    ["Keyboard and screen readers", "F6 moves between panes, controls are labelled, git results are announced."],
    ["Calm motion", "Animations follow your system's Reduce Motion setting."],
  ];
  return (
    <div className="border-y border-line bg-paper">
      <Section>
        <Reveal>
          <Station n="9" alt="3,520 m">
            The rest of the pack
          </Station>
          <Heading sub="The small things you reach for every day, already packed.">Everything else you need on the way up.</Heading>
        </Reveal>
        <div className="mt-12 grid gap-px overflow-hidden rounded-2xl border border-line bg-line sm:grid-cols-2 lg:grid-cols-3">
          {items.map(([t, d]) => (
            <div key={t} className="group bg-card p-5 transition hover:bg-bg sm:p-6">
              <div className="flex items-center gap-2">
                <span className="size-1.5 rounded-full bg-navy transition group-hover:bg-sun dark:bg-[#8fb2d9]" />
                <h3 className="font-medium">{t}</h3>
              </div>
              <p className="mt-2 text-sm leading-relaxed text-muted">{d}</p>
            </div>
          ))}
        </div>
        <Reveal className="mt-12 grid items-center gap-6 rounded-2xl border border-line bg-card p-6 lg:grid-cols-[1fr_1.1fr]">
          <div>
            <h3 className="text-lg font-medium">yama, for the terminal</h3>
            <p className="mt-2 text-sm leading-relaxed text-muted">
              The same git engine in a terminal app, for SSH sessions and quick checks. Log, Status with hunk and line
              staging, Branches, Stash, Worktrees and the worktree board, plus fetch, pull, push and undo. State shows as letters and symbols,
              not colour alone, and <code className="font-mono">NO_COLOR=1</code> turns colour off.
            </p>
          </div>
          <Code>{`$ yama ~/code/my-project
# 1 Log  2 Status  3 Branches  4 Stash  5 Worktrees  6 Board
# f fetch  p pull  P push  z undo  Z redo`}</Code>
        </Reveal>
      </Section>
    </div>
  );
}

function Roots() {
  const mod = useMod();
  const keys: [string, string][] = [
    ["O", "Open a repository"],
    ["R", "Refresh"],
    ["F", "Search commits"],
    [",", "Settings"],
  ];
  return (
    <Section id="roots">
      <div className="grid gap-14 lg:grid-cols-2">
        <Reveal>
          <Station n="10" alt="3,620 m">
            Under the hood
          </Station>
          <Heading sub="fuji is written in Rust and drawn by GPUI on your GPU. Every git operation runs the git you already have installed.">
            Built on solid rock.
          </Heading>
          <Points
            items={[
              ["Your git, your setup", "SSH keys, credential helpers, hooks and config keep working, because fuji runs git itself."],
              ["No account", "Open a repo and start. Sign in to a forge only if you want pull requests."],
              ["Colours you can trust", "Added and removed use blue and orange with + and − marks, never red against green. Themes can't change them."],
              ["Fast by default", "Native rendering, no web view, no Electron."],
            ]}
          />
        </Reveal>
        <Reveal className="flex flex-col gap-6">
          <Code>{`# install on a Mac with Homebrew
$ brew tap mizzion-work/fuji https://github.com/mizzion-work/fuji
$ brew install --cask mizzion-work/fuji/fuji

# use fuji as git's difftool and mergetool
$ fuji setup
$ git difftool        # one file at a time in fuji
$ git difftool -d     # the whole folder
$ git mergetool       # resolve, then Mark Resolved

# open a repo from the terminal
# (macOS, Linux: Settings ▸ General ▸ Install Command Line Tool first)
$ fuji ~/code/my-project`}</Code>
          <div className="grid gap-3 text-sm sm:grid-cols-2">
            {keys.map(([k, d]) => (
              <div key={k} className="flex items-center justify-between rounded-xl border border-line bg-card px-4 py-3">
                <span className="text-muted">{d}</span>
                <span className="flex gap-1">
                  <Kbd>{mod}</Kbd>
                  <Kbd>{k}</Kbd>
                </span>
              </div>
            ))}
          </div>
        </Reveal>
      </div>
    </Section>
  );
}
