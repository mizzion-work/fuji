# Fuji on your phone

The phone app (in [`mobile/`](../mobile)) is a companion to Fuji on your
computer, for the time you're away from it while agents work:

- **Notifications** when an agent is blocked on a question or ready for review,
  and when an agent in one of Fuji's terminals or its agent chat asks for a
  permission or finishes its turn (Settings ▸ Terminal ▸ Notifications ▸ Also
  on your phone).
- **Inbox**: every agent's worktree across the shared repositories, what needs
  you first. Built for many agents at once.
- **Answer** an agent's `blocked` question. The agent reads it with the MCP
  tool `get_answers` ([worktree-board.md](worktree-board.md)).
- **Review** the diff: line comments and replies, resolve, **Approve** or
  **Request changes**. Landing and merging stay on the computer; the phone has
  no merge button.
- **Terminal**: open a shell on the computer, or read and type into a terminal
  already open in Fuji, such as a running agent's. Off until you turn it on:
  see [Terminal](#terminal).

State is always a glyph and a word (`? Needs input`, `◎ In review`), never
colour alone.

**Themes**: the same ones as Fuji on the computer. In the app's **Settings ▸
Appearance** pick System, Light or Dark, and a light and a dark theme (Fuji
Light and Fuji Dark by default). They come from Fuji's theme files through
`tools/make-mobile-themes.py`, which writes `mobile/src/themes.gen.ts`; run it
after changing a theme (CI fails while the file is out of date). The screens are
each platform's own views (UIKit on iOS, Android views), coloured by the theme,
so system controls, the keyboard and the navigation bar still look native.

**App icon**: Fuji's, from `mobile/assets/icon/`: `icon.svg` for iOS, and the
foreground, background and themed-icon layers of Android's adaptive icon. The
SVGs are the source; `tools/make-mobile-icon.sh` renders the PNGs that
`nsh.json` points at (it needs `resvg`).

## Turn it on

1. In Fuji: **Settings ▸ Mobile ▸ Phone access**. Fuji starts listening (the
   status says what name phones see).
2. **Pair a Phone** shows a QR code and the same code as text (`FUJI2…`). It
   works once, for 10 minutes, and stops after 5 wrong tries.
3. In the phone app, scan it (or paste the text) and tap **Pair**.

The phone is then listed under **Paired phones** with when it was last seen and
whether it gets notifications. **Remove** unpairs it: it can't connect again
until it pairs anew.

Fuji shares the Worktrees boards of the repositories open in its tabs and the
recent ones (up to 40), and only while Fuji runs.

**Keep this computer awake** (on by default) stops the computer sleeping while
an agent works or waits for an answer, or a phone uses a terminal, so the phone
can still reach it. The
screen can still turn off. macOS uses `caffeinate -i`, Linux `systemd-inhibit`,
Windows `SetThreadExecutionState`. It does nothing while phone access is off.

## Terminal

**Settings ▸ Mobile ▸ Terminal** lets paired phones use terminals on this
computer. It is off by default and separate from Phone access.

> **Anyone holding a paired phone can then run any command on this computer as
> you**, not just what the rest of the app offers. Keep a screen lock on the
> phone, and remove a phone you lose.

Fuji on the computer enforces the switch: while it is off, every terminal
request is refused, whatever the phone's app shows. Turning it off, removing the
phone or turning Phone access off ends the phone's sessions at once.

On the phone, **Terminals** in the Inbox lists what you can attach to and opens
a new shell in the home folder; **Open a shell here** on a worktree opens one in
that worktree.

- **A terminal open in Fuji** is shared: phone and computer see the same screen,
  and both can type. While the phone shows it, the terminal has the phone's
  size, and its tab in Fuji says so. It gets its own size back when the phone
  leaves. The phone can't close it.
- **A shell opened from the phone** belongs to the phone and has no tab in Fuji.
  It keeps running when you leave the screen, the phone sleeps or the network
  changes, until you end it from the phone, its program exits, the switch goes
  off, the phone is removed or Fuji quits. Up to 16 at a time.
- **Coming back**: the phone reconnects by itself and gets the current screen
  with up to 1,000 lines of scrollback. It checks the connection every
  10 seconds and says when it is lost. Keys pressed after that are dropped, not
  sent later.
- **Keys**: a row above the keyboard with Esc, Tab, Ctrl, the arrows, Ctrl+C and
  symbols that are hard to reach on a phone.

Programs' requests to the terminal (its colours, version, the clipboard) are
answered by Fuji on the computer and not passed on, so a program on the computer
can't read or set the phone's clipboard.

There is no SSH, no key to manage and no open port: it runs over the same
connection as the rest of the app.

## How it connects

Fuji and the phone talk over [iroh](https://iroh.computer): QUIC, end-to-end
encrypted, each side identified by its own key. They connect directly when they
can (same Wi-Fi, or through NAT), otherwise through n0's public relays, which
only see encrypted bytes. No account and no server of ours is involved.

- Fuji's key and the paired phones live in Fuji's config folder
  (`mobile.key`, `mobile.json`). The phone keeps its own key and the
  paired computer in its app data.
- The pairing code carries Fuji's id, its current addresses and a one-time
  secret. Only a phone that proves the secret gets paired; after that Fuji
  accepts only the keys of paired phones.
- The protocol is length-prefixed JSON on QUIC streams (`crates/remote/src/proto.rs`).
  The Mac side is `crates/remote` (`host` feature), the phone links the same
  crate with only the `client` feature.
- Fuji says what it can do in `Hello`'s `features`. The phone shows terminals
  only when that has `terminal`, so an older Fuji works as before, and an older
  phone app never asks for them.
- A terminal is one stream (`TerminalAttach`): Fuji sends the screen as it is,
  then what the program prints; the phone sends keys and its size. A phone that
  can't keep up gets the current screen again instead of a growing backlog.

To try phone access without the app, the `remote` crate has a terminal
stand-in that pairs and lists what the Inbox would show:

```sh
cargo run -p remote --example phone -- FUJI2…   # the code under the QR code
```

## Push notifications

While the app is open it notifies by itself. When it's closed, notifications
go through Apple (APNs) and Google (FCM), which need your own developer
accounts, and a small relay that holds their keys: [`mobile/push-relay`](../mobile/push-relay),
a Cloudflare Worker.

The phone registers its device token with the relay and gets back an opaque
handle; Fuji only ever has the handle. When a worktree starts needing you,
Fuji sends the relay `{handle, kind}` (`needs_input`, `in_review`, or
`agent_done` when an agent finished its turn), at most once every 20 seconds
per phone. The notification says only that something
needs you; the phone fetches the rest from Fuji over iroh. No code, repository
names or questions pass through the relay, Apple or Google.

Setting it up (your accounts and keys): [mobile/push-relay/README.md](../mobile/push-relay/README.md).
Until a relay URL is set in the app's Settings, it uses only local
notifications.

## Status

- Fuji's side: tested on Linux, macOS and Windows in CI, and run by hand on
  Linux (pairing from the QR code on screen, the board over iroh, answers,
  comments, verdicts) and on a Mac (pairing by code, terminals). Not yet run by
  hand on Windows.
- Phone app: `nsh test` passes, and the Android APK runs on a phone (pairing
  by pasting the code works). iOS builds need a Mac with Xcode.
- Terminal: run between a Mac and an Android emulator: a new shell and a tab of
  Fuji's, colours, Thai shown and typed, scrollback, the key row, the phone
  asleep, wifi and mobile data off and on, the switch turned off and the phone
  removed with a shell open. Not yet run on a real phone or on iOS.
- Terminal, known limits: typing while scrolled back doesn't jump to the end,
  and a tap while the terminal has the focus hides the keyboard (tap again to
  bring it back). Both are Native Shell's `Terminal`.
- Push relay: unit tests pass; not deployed.
