# System stats and macOS widgets

## System stats

Fuji's status bar shows `CPU 23% · GPU 4% · RAM 61% · 54°C` on the right. Click it for disk, network, swap and a
graph of the last two minutes of each. Turn it off in **Settings ▸ General ▸ Show system stats**.

yama shows the same numbers at the right of its header, as many as fit: CPU, GPU, memory, temperature, disk, network.
`yama --no-stats` leaves them out.

Both read them with the `sysmon` crate (`crates/sysmon`), every 2 seconds. Nothing needs admin rights. What each
system gives:

| | macOS (Apple Silicon) | Linux | Windows |
|---|---|---|---|
| CPU, memory, swap, disk, network | yes | yes | yes |
| GPU use | yes (IORegistry) | AMD cards (sysfs), NVIDIA (`nvidia-smi`) | yes ("GPU Engine" counters, like Task Manager) |
| CPU temperature | yes (SoC sensors) | yes (hwmon: coretemp, k10temp, …) | only where Windows exposes thermal zones to users, which is rare |
| GPU temperature | yes (SoC sensors) | AMD (hwmon), NVIDIA (`nvidia-smi`) | NVIDIA (`nvidia-smi`) |

A value the computer doesn't give shows as `—` and says "not given by this computer"; Fuji never guesses one. Intel
GPUs on Linux give no use percentage without root. The temperature is the hottest CPU or GPU sensor. Disk is the
system disk (`/`, or the Windows system drive); network adds up the real interfaces (not loopback, VPN tunnels or
container bridges).

## macOS widgets

Fuji ships two WidgetKit widgets inside `Fuji.app` (macOS 14 or later). Add them from the desktop's **Edit Widgets**
or Notification Center:

- **Fuji Agents** (small, medium, large): how many agents need you, finished, or work, then the agents and board
  cards themselves, what needs you first. Click one to bring Fuji forward on that agent's terminal or chat, or on the
  board card.
- **Fuji System** (small, medium): CPU, GPU, memory, temperatures, disk and network.

Fuji writes `widget.json` into its app group container
(`~/Library/Group Containers/<team>.com.mizzion-work.fuji`) while it runs, and asks WidgetKit to reload as soon as an
agent starts needing you or finishes. Stats alone reload the widget at most every 15 minutes, because WidgetKit limits
how often a widget may reload; the status bar is the live view. When Fuji quits the widgets say so.

**Settings ▸ General ▸ Keep widgets up to date** stops writing the file.

### How it's built

- `crates/app/macos/widgets/*.swift`: the extension (SwiftUI, WidgetKit), compiled with `swiftc` by
  `tools/build-widgets.sh` into `Fuji.app/Contents/PlugIns/FujiWidgets.appex`.
- `crates/app/macos/widget_reload.swift`: `WidgetCenter.shared.reloadAllTimelines()` behind a C function, linked into
  `fuji` by `crates/app/build.rs` (WidgetCenter has no C or Objective-C API). Without `swiftc` Fuji builds without it.
- `crates/app/src/widgets.rs`: what goes in the file, and the `fuji://agent?…` / `fuji://board?…` links (Fuji
  registers the `fuji` URL scheme in `Info.plist`).
- `tools/release.sh` signs the extension sandboxed with the app group, then Fuji with the same app group. The group
  starts with the team ID, which macOS accepts for Developer ID apps without a provisioning profile.

Only builds with a team (`FUJI_TEAM_ID`, which release builds set) have widgets: the app group is named after it.
