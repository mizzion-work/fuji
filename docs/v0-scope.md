# fuji: scope and architecture

v0 goal: open a single repo, then review and merge the worktree each agent has worked on, all in one app, without switching to a terminal.

## GPUI status (checked 2026-12-16)

- **gpui 0.3.0 is now on crates.io** (released 2026-12-09). The repo has been split out as `zed-industries/gpui`; a git dependency pointing at the Zed repo is no longer needed
- The platform is chosen through the `gpui_platform` crate (`gpui_platform::application()`)
- License: Apache-2.0
- Still pre-1.0; the README says plainly that the next release may break the API, so pin `=0.3.0`
- No MSRV; requires the latest stable Rust (1.97 fails to compile `gpui-macros`, 1.100 works)
- macOS: minimum 12.0. A normal build calls `xcrun metal`, so it needs Xcode with the Metal toolchain, or enable the `runtime_shaders` feature if you only have the Command Line Tools
- **gpui-kit 1.0** (Longbridge, Apache-2.0, released 2026-12-14) pins gpui 0.3.0 for you. It has 75+ components, including virtual list, data table, dock/resizable panels, text input, code editor (tree-sitter), and is used in production in Longbridge Pro

Sources: the crates.io API for `gpui`, `gpui_platform`, `gpui-component`, `gpui-kit`; the READMEs of github.com/zed-industries/gpui and github.com/longbridge/gpui-kit; `build.rs` of `gpui_platform_apple` 0.3.0

## Decided

| Topic | Choice | Reason |
|---|---|---|
| UI | gpui 0.3.0 + gpui-kit 1.0 (adopted when building staging/commit) | provides text input, resizable panels, virtual list without writing them ourselves |
| Git engine | system `git` CLI for both reads and writes (switched from gix for reads, 2026-12-16) | output matches the terminal 100%, hooks/SSH/credential/GPG work as usual, a 50k-commit log is still fast enough because it is read as a single stream |
| Worktree list | `git worktree list --porcelain` (already in the skeleton) | stable output, includes locked/prunable |
| Lock | every read sets `GIT_OPTIONAL_LOCKS=0` | doesn't fight over `index.lock` with an agent that is committing |
| Colour | no red/green pairs; status always has a text label | diff uses blue (added) / orange (removed) |

## Architecture

```
crates/
  git-core/   no UI types at all: repo, worktree, log, status, diff, writes
  app/        GPUI views + state
```

- **git-core** returns plain structs (`Worktree`, `Commit`, `FileStatus`, `Hunk`). Every call is sync and is only called through `cx.background_spawn`
- **app** holds per-repo state in `Entity<RepoState>`; each view (sidebar, graph, diff, commit box) subscribes to this entity
- **Refresh**: watch `.git` and the worktree dirs with `notify`, debounce 200ms before reloading; the v0 skeleton still uses a Refresh button / ⌘R
- **Writes** go through a single job queue per repo so that 2 git commands never collide; the full stderr is shown on failure

## v0 scope

1. **Repo + worktree sidebar** — open a repo (⌘O / argv), list worktrees with branch, number of changed files, ahead/behind against the base branch, locked ✅
2. **Commit list per worktree** — commits that are on that branch but not yet in base (`base..branch`), as a virtual list
3. **Commit graph** — lane graph drawn with GPUI's canvas for all branches, virtualized from the start
4. **Diff view** — unified diff per file, for both the working tree and the selected commit, syntax highlighting with gpui-kit's tree-sitter
5. **Staging** — stage/unstage whole files and by hunk (`git apply --cached`)
6. **Commit** — message box + ⌘Enter, uses real `git commit`
7. **Merge worktree into base** — a Merge button on the worktree: checks that base is clean, runs `git merge --no-ff <branch>` in the main worktree; on conflict shows the file list + an Abort button; after the merge offers to remove the worktree + delete the branch (always asks first)

Outside v0 but planned for: the diff must handle large files (virtualized lines) and repos with hundreds of thousands of commits from the start

## Later

- Line-level staging
- 3-way conflict resolver
- Interactive rebase / squash before merge
- Push/fetch/PR (GitHub API)
- Undo (keep a reflog snapshot before every write)
- In-app terminal, open worktree in editor
- Multiple repos in one window
- Signing + notarization for distribution

## Milestones

See [roadmap.md](roadmap.md)
