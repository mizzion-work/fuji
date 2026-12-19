# Containers

View ▸ Containers (⌘⌥5 on macOS, Ctrl+Alt+5 elsewhere, or the toolbar)
shows the containers, images and volumes of a repository and lets you
start, stop, restart, pause and remove them without leaving Fuji.

## Runtime

Fuji runs the `docker` command, like it runs `git`. That covers Docker
Desktop, OrbStack, Colima, Rancher Desktop and Podman's docker shim: the
header shows which one `docker context show` points at. Without `docker`,
Fuji uses `podman`. It also looks in the usual install folders
(`~/.orbstack/bin`, `~/.docker/bin`, `~/.rd/bin`, Docker.app and
OrbStack.app), so it works when Fuji was opened from the Finder. To use
another CLI, set `"runtime"` in `containers.json` (below) to its name or
path.

If the runtime is installed but not running, the view says so and has a
**Read Again** button.

## Scopes

- **This Worktree**: the tab's worktree.
- **Repository**: every worktree of the repository (the main checkout and
  each agent's worktree), one section each.
- **Group**: every tab in this tab's group.
- **All**: everything the runtime has. Containers that belong to no
  worktree are listed under *Not linked to a worktree*, with **Link Here**.

Images and volumes are listed under the containers: those used by the
containers in view, built by their Compose project, or seen with them
before. In **All** every image and volume is listed.

## Which worktree a container belongs to

In this order:

1. You linked it (**Link Here**). **Unlink** undoes it, and on a container
   Fuji linked by itself it says "not part of this repository".
2. Compose started it from inside the worktree
   (`com.docker.compose.project.working_dir`).
3. It is a Dev Container of the worktree (`devcontainer.local_folder`).
4. It bind-mounts a folder inside the worktree (`-v $PWD:/app`).
5. Fuji saw it belong there before (same container name), even if 2–4 no
   longer hold.

The deepest worktree wins, so a container started from
`.worktrees/agent-1` belongs to that worktree, not to the main checkout.

Not detected on their own: a plain `docker run` with no mount of the
worktree (`docker run -p 5432:5432 postgres`), whichever terminal it was
started in. Link those by hand once; Fuji remembers.

## Remembered across launches

`<config dir>/fuji/containers.json` (`~/Library/Application Support/fuji`
on macOS, `~/.config/fuji` on Linux, `%APPDATA%\fuji` on Windows) keeps:

- every container seen belonging to a worktree: name, last id, image,
  Compose project, service, folder and files, and last state;
- images and volumes seen belonging to a worktree;
- your links and unlinks;
- per worktree: the scope you left the view on, and **Start on open**.

A remembered container that no longer exists (removed with
`compose down`, or a runtime reset) shows as **Removed**. If Compose
created it, **Compose Up** runs `docker compose -p <project> -f <files> up -d`
in its folder; **Forget** stops listing it. Entries of worktrees that were
deleted from disk are dropped.

**Start on open** (off by default) starts the worktree's stopped containers
when its tab opens, and brings back Compose projects whose containers were
all removed. A notification says how many it started. Fuji never stops
containers when it quits.

## Actions

| Button | Runs |
| --- | --- |
| Start / Stop / Restart | `docker start` / `stop` / `restart` |
| Pause / Resume | `docker pause` / `unpause` |
| Logs | `docker logs -f --tail 200 <name>` in Fuji's terminal |
| Shell | `docker exec -it <name> bash` (or `sh`) in Fuji's terminal |
| Port chip | opens `http://localhost:<port>` |
| Remove | `docker rm -f`, `docker image rm`, `docker volume rm`, each after a confirmation |
| Start All / Stop All | every stopped / running container in the view |

Images and volumes in use by a container can't be removed from the view.

State is shown as a symbol and a word as well as a colour: ▶ Running,
■ Stopped (or "Exit 137"), ‖ Paused, ↻ Restarting, ○ Created, ✕ Dead or
Removed.

## Refresh

The view reads the runtime every 3 seconds while it is shown, and the list
of worktrees and groups every 30 seconds. Nothing runs while another view
is shown, except **Start on open** once when a tab opens.
