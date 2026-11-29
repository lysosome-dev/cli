# Scheduled cleanup: the safe tier every hour, plus a low-disk warning

Disks fill up slowly and then run out all at once. This recipe runs lysosome once an hour and cleans only what is cheap to rebuild. When free space drops below a threshold, it warns you with a desktop notification.

| File | What it is |
|---|---|
| [`lysosome-tidy.sh`](lysosome-tidy.sh) | The wrapper: runs `lysosome clean --tier regenerable --yes`, then checks free space |
| [`dev.lysosome.tidy.plist`](dev.lysosome.tidy.plist) | macOS launchd agent, hourly |
| [`lysosome-tidy.service`](lysosome-tidy.service) + [`lysosome-tidy.timer`](lysosome-tidy.timer) | Linux systemd user units, hourly |

## What it cleans

Only `REMOVABLE` items in tier `regenerable`, the same as `lysosome clean --yes`:

- package caches, each through its own tool (`npm cache clean --force`, `brew cleanup -s`, `go clean -cache`...)
- Xcode DerivedData and other cheap caches
- dormant git worktrees under `LYSOSOME_ROOTS` that are clean and merged or fully pushed (`git worktree remove`, the branch is kept)

It never cleans `REVIEW` items (dirty, unpushed, locked), `node_modules`, AI models or Docker images. Those are tier `regenerable_expensive` and need you to ask. Every item is re-checked right before acting. Files go to the Trash, so the space comes back once you empty it. A worktree that a live Claude Code session is still working in is kept, however long it has been idle (from the release after 0.4.1).

## Install on macOS (2 minutes)

Requirements: the [lysosome CLI](../../README.md#install).

```bash
base=https://raw.githubusercontent.com/lysosome-dev/cli/main/integrations/scheduled
mkdir -p ~/.local/bin ~/Library/LaunchAgents ~/Library/Logs/lysosome
curl -fsSL "$base/lysosome-tidy.sh" -o ~/.local/bin/lysosome-tidy && chmod +x ~/.local/bin/lysosome-tidy
curl -fsSL "$base/dev.lysosome.tidy.plist" | sed "s#__HOME__#$HOME#g" > ~/Library/LaunchAgents/dev.lysosome.tidy.plist
launchctl bootstrap "gui/$(id -u)" ~/Library/LaunchAgents/dev.lysosome.tidy.plist
```

To change the folders, threshold or idle days, edit `EnvironmentVariables` in `~/Library/LaunchAgents/dev.lysosome.tidy.plist`. Then run `launchctl bootout "gui/$(id -u)/dev.lysosome.tidy"` and the `bootstrap` line again.

**Verify.** Run it once now and read the log:

```bash
launchctl kickstart "gui/$(id -u)/dev.lysosome.tidy"
tail -f ~/Library/Logs/lysosome/tidy.log
```

**Uninstall.**

```bash
launchctl bootout "gui/$(id -u)/dev.lysosome.tidy"
rm ~/Library/LaunchAgents/dev.lysosome.tidy.plist ~/.local/bin/lysosome-tidy
```

## Install on Linux (2 minutes)

```bash
base=https://raw.githubusercontent.com/lysosome-dev/cli/main/integrations/scheduled
mkdir -p ~/.local/bin ~/.config/systemd/user
curl -fsSL "$base/lysosome-tidy.sh" -o ~/.local/bin/lysosome-tidy && chmod +x ~/.local/bin/lysosome-tidy
curl -fsSL "$base/lysosome-tidy.service" -o ~/.config/systemd/user/lysosome-tidy.service
curl -fsSL "$base/lysosome-tidy.timer" -o ~/.config/systemd/user/lysosome-tidy.timer
systemctl --user daemon-reload
systemctl --user enable --now lysosome-tidy.timer
```

To change the settings, run `systemctl --user edit lysosome-tidy.service` and add `Environment=` lines under `[Service]`.

**Verify.**

```bash
systemctl --user start lysosome-tidy.service
journalctl --user -u lysosome-tidy.service -n 50
systemctl --user list-timers lysosome-tidy.timer
```

**Uninstall.**

```bash
systemctl --user disable --now lysosome-tidy.timer
rm ~/.config/systemd/user/lysosome-tidy.{service,timer} ~/.local/bin/lysosome-tidy
systemctl --user daemon-reload
```

## Try it without changing anything

```bash
LYSOSOME_TIDY_DRY_RUN=1 ~/.local/bin/lysosome-tidy
```

## Settings

| Variable | Default | Meaning |
|---|---|---|
| `LYSOSOME_ROOTS` | your home folder | Colon-separated folders to scan for worktrees and projects. Narrower is faster, e.g. `$HOME/code:$HOME/.worktrees` |
| `LYSOSOME_DAYS` | `30` | Idle days before a worktree counts as dormant |
| `LYSOSOME_MIN_FREE_GB` | `20` | Warn when the home volume has less free space than this |
| `LYSOSOME_BIN` | `lysosome` on `PATH` | Path to the CLI |
| `LYSOSOME_TIDY_DRY_RUN` | unset | `1`: show the plan, change nothing |

Each cleanup is written to lysosome's action log with `"actor": "scheduled"`. The log is `~/Library/Logs/lysosome/actions.log` on macOS and `~/.local/state/lysosome/actions.log` on Linux.
