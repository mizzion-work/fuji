# Fuji for phones

A small iOS and Android companion to Fuji on your computer. It pairs with
Fuji over [iroh](https://iroh.computer) (end-to-end encrypted, direct or
through a relay that only sees encrypted bytes) and does five things:

- **Inbox**: every agent's worktree from the board, what needs you first.
- **Answer**: reply to an agent that is blocked on a question.
- **Review**: files and hunks of a worktree's diff, line comments, replies,
  resolve, and Approve or Request changes for the commit the phone showed.
  Landing and merging stay on the computer; the app has no merge button.
- **Terminal**: shells on the computer and the terminals open in Fuji, once
  **Settings ▸ Mobile ▸ Terminal** is on there
  ([docs/mobile.md](../docs/mobile.md#terminal)).
- **Notifications**: a local notification while the app runs, and push
  through the relay in [`push-relay/`](push-relay) when it doesn't.

State is always a glyph and a word (`? Needs input`, `◎ In review`), never
colour alone, and the diff tints are blue and orange with `+`/`−` signs.

Built with [Native Shell](https://nsh.dev) (`nsh` 0.10): the screens are TSX
in `App.tsx` and `src/`; the Rust module `ext/fuji-link` holds the iroh
client (the `remote` crate's `client` feature), the phone's key, the paired
computer and the QR decoder.

## Build and run

You need `nsh` 0.10 and Rust. From this folder:

```sh
nsh check                                  # types, and builds ext/fuji-link
nsh test                                   # screen tests in tests/, on fake data
cd ext/fuji-link && cargo test             # the Rust side, with a real Fuji host
```

**iOS** (a Mac with Xcode):

```sh
nsh run --target ios                       # simulator (no camera there: paste the code)
nsh run --target ios --device "My iPhone" --sign "Apple Development: …" --profile dev.mobileprovision
nsh package --target ios --sign "Apple Distribution: …" --profile app.mobileprovision   # .ipa
```

**Android** (the Android SDK and NDK; set `ANDROID_HOME` and `ANDROID_NDK_HOME`):

```sh
nsh run --target android                   # emulator or the device adb lists
nsh package --target android --abi arm64-v8a                          # .apk, debug key
nsh package --target android --keystore release.jks --key-alias fuji  # .apk for release
```

## Pairing

1. In Fuji on the computer, turn on **Settings ▸ Mobile ▸ Phone access** and
   click **Pair a Phone**. It shows a QR code and the same code as text
   (`FUJI2…`). The code works once.
2. On the phone, tap **Scan the QR code** (the camera takes a photo and the app
   reads the code from it) or paste the text, check the phone's name, and tap
   **Pair**.

The phone makes its own key on first launch and keeps it, with the paired
computer, in the app's data folder (`fuji-link/`). Fuji lists the phone under
its name; **Settings ▸ Forget this computer** unpairs on both sides (or only
on the phone, if the computer can't be reached; remove it in Fuji then).

## What needs your own credentials

Nothing here holds secrets. To ship it you bring:

- **Apple**: a development team, a signing identity and provisioning profiles
  for the bundle id `dev.gitfuji.mobile` (change `id` in `nsh.json` to your
  own). Push needs the Push Notifications capability on that App ID, so the
  profile carries `aps-environment`.
- **APNs key** for the relay: a `.p8` key, its Key ID and your Team ID, set as
  the relay's secrets with `APNS_TOPIC` = the bundle id (see
  [`push-relay/README.md`](push-relay/README.md)).
- **Firebase** for Android push: a project and its service-account JSON for
  the relay. The app itself also needs a push service's binding linked
  (`nsh-extra`'s Push has no Android push of its own); without one, Settings
  says push needs a Firebase binding and the app uses local notifications
  while it is open.
- **The relay URL**: deploy `push-relay/` and set its address in the app's
  **Settings ▸ Push relay**. The default, `https://fuji-push.example.workers.dev`,
  is a placeholder; push stays off until you change it.
- **Android release keystore** for a store build (the debug key is used
  otherwise).

## Layout

```
App.tsx            pairing screen or the navigation stack
src/               screens (pages/), state (store.ts), Fuji's JSON (proto.ts), push
tests/             nsh screen tests with a fake fuji-link
ext/fuji-link/     Rust: iroh client, terminal sessions and emulator, key and pairing store, QR decoder
push-relay/        Cloudflare Worker that turns Fuji's pings into APNs/FCM pushes
```
