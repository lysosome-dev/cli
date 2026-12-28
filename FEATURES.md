# lysosome features

What lysosome does today, one user-visible capability per line. Competitor tracking reads this file to tell a competitor's new feature from one lysosome already has, so keep it current when you ship.

Each line is tagged:
- `shipped` means it is in a release.
- `unreleased` means it is on main but not yet released.
- `partial` means it works, with the limits that line states.

Versions: CLI 0.7.0 (MIT, Rust, macOS and Linux). Desktop app 1.0.1 (macOS on Apple Silicon and Intel; Linux x86_64 as .deb and AppImage). Site: [lysosome.dev](https://lysosome.dev).

## Find

- shipped: `lysosome scan` covers idle project build output, dormant git worktrees, package caches, AI models, Docker and OrbStack, Xcode, Android, and editor and app caches in one pass, with totals by safety tier. `--no-system` skips the machine-wide part.
- shipped: `lysosome worktrees` labels each worktree REMOVABLE, REVIEW (with the reason), ORPHAN or ACTIVE, and lists stale worktree records whose folder is gone.
- shipped: A clean, unlocked worktree whose work is merged, squash-merged (confirmed through `gh`: a merged PR into the default branch whose head is the worktree's HEAD), or pushed with no open PR counts as done once it has been idle a day, whatever `--days` says.
- shipped: A worktree or project that a live Claude Code session uses is ACTIVE and is never cleaned.
- shipped: A running `claude` process also keeps its folder ACTIVE, even without a session record.
- shipped: Multi-repo workspace worktrees, which hold one worktree per sub-repo, are removable only when every sub-repo worktree is. Those are removed through their own repos first, and a session at the workspace root protects all of them.
- shipped: Build output is listed only when `git check-ignore` confirms it is ignored. Kinds: `node_modules`, `.venv`, `venv`, `target`, `.next`, `.nuxt`, `.svelte-kit`, `.turbo`, `dist`, `build`, `.gradle`, `Pods`, `.dart_tool`, `.build`, `coverage`, `.parcel-cache`, `.expo`, `DerivedData`.
- shipped: Idleness is measured per project, from the last commit and the index, HEAD and reflog times. `--days` sets the threshold, default 30. Machine-wide items show their own last-used time.
- shipped: Local AI models are listed by name for Ollama, the Hugging Face hub (models, datasets, spaces) and LM Studio, each with its re-download size. The PyTorch hub and Whisper caches are listed as one item each. Ollama's unreferenced blobs are flagged for review.
- shipped: Docker images, build cache, volumes, the Docker Scout cache, and the free space inside Docker Desktop's disk image that a restart can trim. Docker is read only when it is already running. OrbStack data is shown for review.
- shipped: Xcode DerivedData, DeviceSupport (iOS, watchOS, tvOS, visionOS), simulator runtimes, unavailable simulators and Archives (for review). macOS only.
- shipped: Package caches for npm, pnpm (old store versions flagged), Yarn, Bun, pip, uv, conda, Cargo, Go, Gradle, Maven, Homebrew and CocoaPods.
- shipped: On Linux, the apt, dnf, libdnf5 and rpm-ostree system caches are listed for review with their size (partial when some folders can't be read) and the command to run yourself. They are report-only: lysosome never runs it, uses sudo or deletes them.
- shipped: Android emulators and SDK system images. VS Code, Cursor and JetBrains caches.
- shipped: App caches that no other detector owns: `~/Library/Caches` or `~/.cache` folders, Chromium browser profile caches, Electron app caches (Slack, Discord, …) and sandboxed apps' caches. Anything written in the last day is ACTIVE.
- unreleased: Your files and folders of 100 MiB or more at the top of `/tmp` (`/private/tmp` on macOS) are listed for review with size and last-modified time. They are report-only.
- unreleased: Files Claude Code saved from connectors (`connector-downloads` folders under `~/.claude/projects`) are listed for review with size and last-modified time. They are report-only, and transcripts are never counted or cleaned.
- shipped: Sizes are measured like `du`, and hard links within an item are counted once.
- partial: `clean` measures the real reclaim for conda and pnpm (by link counts) and Homebrew (with `brew cleanup -s --dry-run`). APFS clones and copies are still shown as "up to".
- shipped: `--skip <PATH>` leaves a folder out, which avoids macOS privacy prompts. `--top`, `--all` (also list active items) and `--depth` (repo search depth) shape the output. `--summary` prints totals by status, category and kind.
- shipped: `LYSOSOME_SKIP_APP_DATA=1` keeps scans and `lysosome mcp` out of `~/Library/Containers` and `~/Library/Group Containers`, so macOS doesn't ask about other apps' data. The scan says what it left out.
- shipped: `lysosome caches` lists only the machine-wide items, filtered with `--category`.
- shipped: `scan --share` makes a totals card with no paths and copies it to the clipboard. Nothing is uploaded.
- shipped: `--debug` (on `scan`, `worktrees` and `clean`) writes a session log next to the action log and prints its path: detectors run, items kept and why, and the commands invoked. The home folder is shown as `~` and file contents are never logged. Without the flag nothing is written.
- shipped: A machine-wide detector that stalls is given up on after 2 minutes (`LYSOSOME_DETECTOR_TIMEOUT_MS`) with a warning, and the plan still lists what the others found. `--profile` and `--progress json` show how long each detector took.
- shipped: `lysosome --version` adds an `installed via:` line (Homebrew, cargo or release binary) when it can tell.

## Clean

- shipped: `lysosome clean` is a dry run until you pass `--yes` or answer a `[y/N]` prompt.
- shipped: `clean -i` opens a checklist grouped by category. REVIEW items are greyed out with their reason and can't be ticked.
- shipped: Choose what to clean by group (`--worktrees`, `--artifacts`, `--caches`), by tier (`--tier regenerable|regenerable_expensive`), by age (`--older-than 90d`), and with `--only` (ids, kinds, names or paths, exactly or as globs). REVIEW items are never cleaned.
- unreleased: Cleaning worktrees or build folders by their exact ids checks only those items (and worktrees inside or around them), not every project; items that need `gh`'s answer still get the full scan. The other held-back items are then not counted, and the output says so (`excluded.not_counted` in JSON).
- shipped: `--plan-token` saves a dry run's exact items. `clean --plan <TOKEN> --yes` cleans exactly that plan within the hour.
- shipped: `--strip-artifacts` frees build output inside worktrees and keeps the worktrees. It also works in REVIEW worktrees, and in ACTIVE ones that have been idle a day with no agent session running.
- shipped: Every item is re-checked right before it is touched. Anything that changed is skipped and the reason is shown. Squash-merged worktrees are checked with `gh` again.
- shipped: The check fails closed. Nested git checkouts, unreadable folders, other mounted filesystems and tracked files are skipped.
- shipped: Worktrees are removed with `git worktree remove` (never `--force`), then `git worktree prune`. The branch is kept. Ignored files that aren't build output go to the Trash first.
- shipped: Caches are cleaned with each tool's own command (`npm cache clean`, `pnpm store prune`, `brew cleanup -s`, `docker builder prune`, `go clean -modcache`, `xcrun simctl delete unavailable`, `ollama rm`, …).
- shipped: Files go to the Trash by default. `trashed[]` records where each one went, so moves can be undone. Results show trashed bytes apart from freed bytes. `--permanent` is opt-in.
- shipped: `clean --empty-own-trash` permanently deletes only what lysosome itself put in the Trash.
- shipped: The home folder, any folder above it, and shallow system paths (fewer than three levels deep, such as `/usr/local`) are always refused.
- shipped: An action log records each attempt and its outcome. Integrations label their cleanups with `LYSOSOME_ACTOR` (`mcp`, `claude-code`, `claude-code-hook`, `scheduled`, or a custom name).
- shipped: Ctrl-C is safe: the current item finishes and the rest are skipped. A second Ctrl-C stops the running cleanup command. One failed item doesn't stop the rest.

## Agents and automation

- shipped: MCP server (`lysosome mcp`) with `scan`, `worktrees`, `caches`, `clean` and `clean_status`. `clean` acts only with `confirm: true` plus a dry run's plan token or exact item ids. Long cleans keep running in the background, and `clean_status` returns the result.
- shipped: Claude Code plugin with `/lysosome:status` and `/lysosome:tidy`. It reports finished worktrees when a session starts. Opt-in `auto_tidy` (`strip-merged` or `remove-merged`) acts when a session ends.
- shipped: A skills-only edition of the plugin for the Claude Code plugin directory, with `status` and `tidy` skills and no hooks or `gh` lookups.
- shipped: Recipes for a SessionEnd hook that removes a worktree once its PR is merged, hourly launchd and systemd timers that also warn when free space is low, and MCP setup for Claude Code, Claude Desktop, Cursor and Codex.
- shipped: Versioned `--json` output with schemas for scan, summary, clean, progress, errors and `--empty-own-trash`. `--progress json` streams phase, detector and findings events. Exit codes tell usage errors apart from failed cleans.
- shipped: Squash-merge lookups can be turned off with `--no-gh` or `--offline`.

## Desktop app (macOS, Linux)

- shipped: The menu bar shows how full the disk is. Its popover shows free space, a "full in about N days" forecast from the last 7 days, and a safe reclaim that you confirm before it runs.
- shipped: Alerts when free space falls below a threshold you set, or drops suddenly. A live watch warns while a model pull or build is filling the disk ("full in ~14 min").
- shipped: Worktrees are matched to the agent that made them: Claude Code, Codex, Cursor or Conductor. Claude Code and Codex worktrees also show the session title, and you can filter by session.
- shipped: Projects, Worktrees, Caches and "Models & images" views. Quick Look shows what Reclaim would do to an item and its largest subfolders.
- shipped: Select items and press Reclaim. Undo from the toast or from History puts Trash moves back.
- shipped: A ⌘K palette selects items from plain words, such as "docker images older than 60 days".
- shipped: Scheduled cleanup rules, written as sentences. They run while the app is in the menu bar. REVIEW items are never part of a rule.
- shipped: History charts disk use over time, space reclaimed per week and dormant space by kind, scan by scan. One activity log covers the app, rules, the Claude Code plugin and `lysosome clean` in a terminal.
- shipped: "Models & images" lists local AI models, container images and simulator runtimes with last use, size, re-download size and estimated download time.
- shipped: Live scan progress, example data on first run, shareable scan and year cards, a What's New sheet and keyboard shortcuts.
- shipped: Signed auto-updates that ask before installing. Feedback by email. A crash log. Anonymous usage counts are opt-in and off by default.
- shipped: A 14-day trial. A one-time license includes a year of updates and costs $19 early-bird until December 31, 2026, then $29. Keys are checked offline and need no account. Scanning, the gauge, alerts, History and Undo stay free. One-click cleanup and rules need the trial or a license. `lysosome clean` in a terminal is always free.

## Install and site

- shipped: Install with the Homebrew tap (man pages and completions), the install script, `cargo install`, or prebuilt binaries for macOS and Linux (arm64 and x86_64, glibc and musl).
- shipped: Shell completions for bash, zsh, fish, PowerShell and elvish. Man pages.
- shipped: lysosome.dev has 8 guides covering:
  - git worktrees
  - node_modules and build output
  - Xcode DerivedData
  - AI models
  - Docker
  - package caches
  - Mac System Data
  - an overview for developers

  It also has a comparison with npkill, a page for AI builders, a blog with RSS, `llms.txt` with a Markdown version of every page, and an API that agents can use to buy a license.
- shipped: The CLI collects no telemetry. Its only network use is the optional `gh` lookups.
- shipped: `lysosome telemetry on` opts in to anonymous MCP usage events, which never include paths or names. `--offline`, `LYSOSOME_TELEMETRY=0` and `DO_NOT_TRACK=1` turn them off.

## Not today

- A whole-disk explorer or treemap of arbitrary folders.
- Windows.
- User-defined artifact targets or ecosystem profiles.
- APFS clone-aware sizing.
- App uninstalling, and system junk such as logs, mail and browser profile data.
