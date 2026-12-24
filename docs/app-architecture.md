# fuji app architecture

`crates/app` is the GPUI front end (binary `fuji`). It uses `gpui-kit =1.0.0`
(GPUI 0.3 + gpui-component 1.0) and drives git only through `crates/git-core`.

## Entities

```
Workspace (window root, workspace.rs)
 ├─ TabBar of repository tabs, empty state, AppState persistence, askpass, theme
 └─ RepoView (one per tab, repo_view.rs)  — owns RepoModel, watcher, git ops
     ├─ Sidebar        (sidebar/)          left, collapsible
     ├─ centre pane, switched by CenterMode (⌘⌥1/2/3):
     │   ├─ GraphPane        (graph_pane/)  Graph
     │   ├─ FilesPane        (editor/)      Files: tree, editor tabs, markdown, Quick Open ⌘P
     │   └─ PullRequestsPane (pr/)          Pull Requests, providers from crates/forge
     ├─ TerminalPanel  (terminal/)         bottom, ctrl-` (shell tabs, agent profiles, overview)
     ├─ ChangesPane    (changes_pane.rs)   right, when the selection is the working copy
     │   └─ DiffView   (diff_view.rs)
     ├─ CommitDetails  (commit_details.rs) right, when a commit/stash is selected
     │   └─ DiffView
     └─ status bar     (status_bar.rs, a render function)
crash.rs: panic hook, errors.log, session.json and the last-run notice (<config>/fuji/logs)
theme_files.rs: built-in themes (assets/themes) + user themes from <config>/fuji/themes (watched), light/dark pick
palette.rs: command palette dialog (⌘K, ⌘⇧P)
settings.rs (⌘,), clone.rs, tab_groups.rs (pure tab/group ops), background_fetch.rs,
cli.rs (args + launcher), instance.rs (single instance over <config>/fuji/instance.sock)
```

Plain, unit-tested modules (no window needed): `model.rs` (RepoModel,
Selection, loading), `state.rs` (persisted state), `watcher.rs` (fs event
classification), `sidebar/tree.rs` (rows, folders, filtering), `theme.rs`
(colours), `actions.rs` (actions, keys, menus, command list), `palette.rs`
(`filter_commands`).

## Data flow

* `RepoModel` (plain struct) holds `repo`, `refs`, `status`, `worktrees`,
  `op_state`, `commits` + `graph`, `undo` labels and the shared `selection`.
  Panes read it with `repo_view.read(cx).model()`; only `RepoView` mutates it.
* Loading: `RepoView::refresh(RefreshScope)` runs `model::load` on the
  background executor and applies the result. Triggers: ⌘R (full), the file
  watcher (debounced 300 ms; `.git/objects`, logs and `*.lock` ignored), window
  activation (refs + status), and the end of every git operation.
* Events (`RepoEvent`, subscribe with `cx.subscribe(&repo_view, ..)`):
  `ModelChanged`, `SelectionChanged`, `Reveal(oid)`, `OpenRepository(path)`,
  `LayoutChanged`, `OperationsChanged`.
* Selection: `RepoView::select(Selection)`; `RepoView::reveal(oid)` selects a
  commit and asks the graph to scroll to it. `Selection::detail()` decides
  which right-hand pane is shown.

## Git writes

Every write goes through one function:

```rust
repo_view.run_git_op(GitOp::undoable("Checkout main"), |ctx| {
    Ok(git_core::branch::checkout_branch(&ctx.repo, "main")?)
}, window, cx).detach();
```

It runs the closure on the background executor, wraps undoable ops in the
undo journal (`Journal::begin` / `Pending::finish`), shows a spinner and
progress text in the status bar, shows git's stderr as an error notification,
then refreshes (`GitOp::refresh(scope)` narrows it). Variants:
`run_git_op_then` (UI callback with the result) and `run_git_op_outcome`
(merge/rebase/stash ops that can stop on conflicts). Network ops pass
`&ctx.net` (askpass environment) and `&mut ctx.progress_sink()`.

Credentials: one `AskpassServer` per app (`askpass.rs`). Its handler blocks
git's askpass helper until the modal dialog (username, password/passphrase
masked, or host-key Trust / Don't Trust) is answered or cancelled. `main`
first calls `git_core::askpass::client_main()` so the same binary acts as the
helper.

## Keys and menus

`actions.rs` defines every action, binding and menu. Key contexts:
`Workspace` (tabs, File/View), `RepoView` (Repository and Undo/Redo, so text
fields keep their own ⌘Z), `Sidebar` and `GraphPane` (↑/↓/Enter).

## Colours (user is red-green colour blind)

Use `theme.rs` only: additions blue, deletions orange, conflicts magenta,
modified gold; lanes from an 8-colour palette (`theme::lane`). Never use red
vs green as the only difference, and always pair a colour with a glyph or
text (A/M/D/R/U, +/−, ↑/↓). Each helper has light and dark variants.

## Persistence

`<config dir>/fuji/state.json` (`git_core::board_agent::config_dir()`): open tabs, active tab,
recent repositories, window geometry, sidebar width/collapsed, detail width,
theme (system/light/dark). Saved 500 ms after a change and on quit.

## Building and tests

`CARGO_TARGET_DIR=... cargo test --workspace`. On Linux the test binary links
GPUI's X11 backend, which needs `libxkbcommon` and `libxkbcommon-x11`
development libraries.

`crates/app/tests/ui` tests the real window:
`cargo test -p fuji --features ui-tests --test ui` (under `xvfb-run` on
Linux). Each test starts Fuji on its own home folder and repository, sends
clicks and keys through gpui-kit's driver (stdin, debug builds with the
`ui-tests` feature only) and checks git, `state.json` or what is on screen.
gpui-component controls are found by id or label as they are; an element we
draw ourselves needs an `.id()` and `.test_support()`, which does nothing in
a normal build. `FUJI_UI_SHOTS=<folder>` keeps a picture of a failed test's
window, and `FUJI_UI_SIZE=1024x640` tries a smaller one (CI's macOS and
Windows screens are 1024 wide).

## Feature modules

`terminal/`, `editor/` and `pr/` each expose `key_bindings()` and `commands()`
(called from `actions.rs`) and a function that registers their palette
actions on `RepoView`'s element, because the palette dispatches to the repo
tab. Public entry points: `terminal::open_terminal`, `editor::open_file`.
Settings that belong to one module live in its own file
(`<config>/fuji/terminal.json`); app-wide settings in `state.json`.

`crates/forge`: `Forge` trait (list/detail/threads/review/merge/create),
`detect::detect_all` maps remotes to providers, `auth::find` looks for a
saved token (macOS Keychain), env vars, then `git credential fill`. PR heads
are fetched into `refs/fuji/pr/{n}` so `fetch --prune` keeps them.

Background fetch never prompts (no askpass, BatchMode ssh) and reports only in
the status bar.

## Signatures and Git LFS

`signatures.rs`: badge helpers and `SigCache`. Settings ▸ Git ▸ Verify commit
signatures (`GraphPrefs::verify_signatures`, off by default) makes the graph
verify only the commits on screen, one batch at a time on the background
executor (`git_core::signature::verify`: a `cat-file --batch` header scan,
then `git log %G?` for the signed ones), and `CommitDetails` check the shown
commit with `verify_one`. Badges are glyph + kind + colour (✓ ! ✗ ?), never
colour alone.

`lfs.rs`: the Git LFS sheet (Repository ▸ Git LFS…, action
`git_lfs::OpenGitLfs`). Reads `git_core::lfs::overview`, asks the lock server
with `lfs::locks`, and runs fetch / pull / lock / unlock / track / untrack /
`install --local` through `RepoView::run_git_op`. Without git-lfs it still
lists the patterns from `.gitattributes`.

`git_core::tools` adds the Homebrew / MacGPG folders to PATH for git-lfs and
the signing programs, since an app started from Finder gets a short PATH.
