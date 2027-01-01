# Changelog

All notable changes to this project are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project uses
[Semantic Versioning](https://semver.org/). The `--json` output has its own
`schema_version`; only additive changes happen within one.

## [Unreleased]

### Fixed

- Docker volumes with sparse files no longer inflate the totals. Docker reports
  their logical size ([moby/moby#47783](https://github.com/moby/moby/issues/47783)),
  so volumes are now measured on disk when they can be read. Otherwise, when
  Docker's sizes add up to more than its disk holds, the largest volumes are
  left out of the totals with a warning, and Docker's number is kept in
  `details.reported_bytes`. This works for Docker Desktop and for an engine
  running on the same Linux machine
  ([#144](https://github.com/lysosome-dev/cli/issues/144)).

## [0.8.0] - 2026-12-29

### Added

- Each release is listed in the official
  [MCP Registry](https://registry.modelcontextprotocol.io) as
  `io.github.lysosome-dev/lysosome`.
- `scan` lists large leftovers in `/tmp` (`/private/tmp` on macOS): top-level
  files and folders you own of 100 MiB or more, with size and last-modified
  time, as `tmp-leftover` items in App caches. They are `REVIEW`, so `clean`
  never removes them. Symlinks, other filesystems and unreadable entries are
  left out, and so is an entry holding another finding, such as a worktree.
  `--no-system` skips them.

### Changed

- **Cleaning chosen items no longer re-checks every project.** When every
  `--only` value is the exact id of a worktree or build folder, `clean` runs
  git and measures sizes only for those items and the worktrees inside or
  around them. If any of them can't be planned that way, needs GitHub's answer
  (`gh`), or has a check that fails, everything is scanned as before. The
  checks right before removal are unchanged. A damaged worktree elsewhere in
  the same repository no longer holds a chosen one back. Such a run
  doesn't know what else is held back: `excluded` is then all zeros with
  `"not_counted": true`. Set `LYSOSOME_FULL_SCAN=1` to always scan everything.

### Fixed

- `clean --empty-own-trash` no longer takes something you trashed later under
  the same name for its own: an item that arrived after lysosome's log entry is
  refused.
- The Claude Code plugin's `auto_tidy` leaves the build output of dirty and
  locked worktrees alone, as documented.
- `clean --plan-token` on a terminal prints the token instead of asking to
  clean.
- The `clean` command `scan` suggests repeats `--skip` and `--depth`.
- When an MCP client disconnects during a confirmed clean, the item in
  progress finishes and is logged; the remaining ones are not started.
- When a nested worktree is refused after others were removed, the result and
  the action log say which went and where their rescued files are.
- Docker Desktop's disk image is no longer reported smaller by what another
  engine (OrbStack, Colima, a remote host) uses.
- `DO_NOT_TRACK` and `LYSOSOME_TELEMETRY` accept any letter case.

## [0.7.0] - 2026-12-26

Tagged but never published, because its build did not finish. 0.8.0 includes
these changes.

### Added

- **`LYSOSOME_SKIP_APP_DATA=1` keeps scans out of other apps' data on macOS.**
  Nothing under `~/Library/Containers` or `~/Library/Group Containers` is
  read, listed or even checked for existence, so macOS doesn't ask whether
  lysosome "would like to access data from other apps". For agents and scripts,
  where macOS can ask again on every run. Docker Desktop's and OrbStack's disk
  images and sandboxed apps' caches are then not reported; `docker system df`
  items still are. Scans say what was left out (`skipped.app_data` in
  `--json`). Nothing changes when it isn't set.

### Changed

- `lysosome-core`: `model::Skipped` has a new public field, `app_data`.

## [0.6.0] - 2026-12-25

### Security

- **A running `claude` process protects its folder even without a session
  record.** Records can be missing (older Claude Code, a cleared or different
  config folder), so lysosome also lists this user's running Claude Code
  processes and their current folder (macOS: `proc_pidinfo`, Linux:
  `/proc/<pid>/cwd`; the same answer as `pgrep claude` + `lsof -d cwd`, with
  no tools spawned). Each one counts as a live session in that folder.
- Updated `serde_json` to 1.0.157 for RUSTSEC-2026-0649, RUSTSEC-2026-0650 and
  RUSTSEC-2026-0659.

### Added

- **Opt-in, off-by-default anonymous MCP usage events.** `lysosome telemetry
  on|off|status|reset`. Nothing is sent unless you turn it on yourself; no
  prompt or MCP tool call can. When on, `lysosome mcp` sends the event name,
  tool, clean mode, error flag, a bucketed item count, the MCP client name and
  version, the lysosome version, OS family and a random install id: never
  paths, names, sizes or tool arguments. Batches go through your system
  `curl` in the background (3 s timeout). `lysosome mcp --offline`,
  `LYSOSOME_TELEMETRY=0` and `DO_NOT_TRACK=1` always win.
- **How long each detector took.** `clean` now honors `--profile`, and
  `detector` events of `--progress json` carry `duration_ms`.
- **Linux system package caches, for review.** `scan` lists the apt, dnf,
  libdnf5 and rpm-ostree caches with their size and the command to run
  yourself. Report only: lysosome never runs it, uses sudo or deletes them.
- `--debug` on `scan`, `worktrees` and `clean` writes a session log next to
  the action log and prints its path: detectors run, items kept and why, and
  the commands invoked. The home folder is shown as `~`, and file contents are
  never logged.
- `lysosome --version` adds an `installed via:` line (Homebrew, cargo or
  release binary) when it can tell.

### Changed

- **Breaking for `lysosome-core` users:** `Progress::detector_finished` takes a
  new `took: Duration` argument, how long the detector ran. The command line
  and the `--json` output stay compatible.

### Fixed

- **One slow detector no longer holds up the whole scan or plan.** Detectors
  shared one set of threads for measuring folders, so while one was stuck
  (macOS can hold a read of another app's `~/Library/Containers` folder for
  minutes), others that were already done, such as Docker, waited to report.
  Each now measures on its own threads. A cache, AI model, Docker, Xcode,
  Android, editor or app detector that takes longer than 2 minutes is given up
  on with a warning, and the rest is listed as usual;
  `LYSOSOME_DETECTOR_TIMEOUT_MS` changes the limit.
- `clean` no longer says it "ran" a cache's tool when the tool was missing
  from PATH and the cache folder went to the Trash instead: the row now says
  `trashed` (or `deleted` with `--permanent`) and gives the reason underneath.
- **conda caches are cleaned even when conda isn't on PATH.** `conda init`
  only sets up login shells, so from a script, cron job or agent `clean`
  skipped the item with "`conda` is no longer on PATH". It now runs the conda
  that owns that install's `pkgs` folder by full path (`<install>/condabin/conda`),
  which also means it never cleans another install's cache by mistake.
- **A cleanup command stopped at the timeout says why and what to do.**
  Instead of a bare `timed out after 900s`, the result names the command,
  what it last printed, and how to retry (run it yourself, clean again later,
  or raise `LYSOSOME_CLEAN_TIMEOUT_SECS`). Space it freed before it was
  stopped (a `pnpm store prune` deletes as it goes) now counts as freed
  instead of 0.

## [0.5.1] - 2026-11-30

The first release with everything below. 0.5.0 was tagged but never
released: its build failed on a retired macOS runner (#81), so there are no
0.5.0 binaries or crates.

### Security

- **Worktrees with a running coding-agent session are never removed.** On
  2026-11-29, `clean --worktrees --days 3` removed two clean, pushed
  worktrees whose Claude Code sessions had sat idle for 5 days but were
  still running; nothing was lost, but those sessions were left pointing at
  a missing folder. lysosome now reads Claude Code's session records
  (`~/.claude/sessions/*.json`, or `$CLAUDE_CONFIG_DIR/sessions`) and treats
  every worktree or project that a live session works in as `ACTIVE`,
  whatever its idle time (`details.live_session`). `clean` reads them again
  right before each worktree, worktree-artifact or project-artifact item, so
  a session started after the scan also keeps its folder.

### Added

- `scan --share` prints a short card of totals to post, such as "My coding
  agents left 161 git worktrees holding 150 GB on my Mac. 68.1 GB of it can
  go without losing any work.", and at a terminal copies it to the clipboard
  (`pbcopy`; `wl-copy`, `xclip` or `xsel` on Linux). It never holds a path,
  project, branch or model name, and nothing is uploaded.
- `clean --strip-artifacts` also takes the git-ignored build output
  (`node_modules`, `target`, `.venv`, `dist`, ...) of `ACTIVE` worktrees,
  the ones used within `--days`, and keeps the worktree and every other
  file in it. Only once a worktree has been left alone a day
  (`STRIP_ACTIVE_MIN_IDLE_DAYS`) and no coding-agent session is running in
  it; both are checked again right before each folder goes. Most of the
  space agents leave is here: in the dogfood scan, 68 GB of 150 GB was build
  output, while only 1.5 GB was in worktrees past the 30-day rule. Plan
  items stripped from such a worktree have `status: "ACTIVE"` (an additive
  value in `clean.schema.json`).
- `lysosome scan` ends with what coding agents' worktrees hold and the
  clean that takes it back, for example `Your coding agents left 68.1 GB on
  this Mac. Reclaim safely: lysosome clean --worktrees` (worktrees that are
  done) and `lysosome clean --strip-artifacts --tier regenerable_expensive`
  (build output of the worktrees that stay), with the scan's own folders and
  options. Human output only; `--json` is unchanged.
- `integrations/`: copy-paste recipes, each with a two-minute README. A
  Claude Code `SessionEnd` hook removes a session's worktree once its PR is
  merged. A launchd agent (macOS) or systemd user timer (Linux) runs the safe
  tier hourly and warns when free space is low. MCP configs cover Claude Code,
  Claude Desktop, Cursor and Codex. Every recipe goes through `lysosome clean`
  and its re-checks.
- Merged worktrees are `REMOVABLE` at any age: clean, unlocked and merged
  into the default branch (or squash-merged per `gh`), once left alone a
  day. `--days` now only protects work that isn't merged. In the dogfood
  run that found this, the default 30-day scan called all 494 worktrees
  `ACTIVE` while 57 of them (67 GB) were merged and done.
- Pushed worktrees with no open PR are `REMOVABLE` before `--days`: clean,
  unlocked, idle a day, every commit on a remote-tracking ref, and `gh pr
  list --state open --head <branch>` finds no open PR from the repository
  ("clean, every commit on a remote, no open PR"). An open PR keeps it
  `ACTIVE` and names the PR; without `gh` nothing changes. `clean` asks
  GitHub again right before removing one. This matches the rule agent
  fleets already use to garbage-collect their worktrees (never-used
  worktrees, closed PRs, merged PRs whose branch moved on to a pushed
  commit).
- Multi-repo workspace worktrees (one linked worktree per sub-repo inside a
  workspace worktree) are `REMOVABLE` when every nested worktree is
  (`details.nested_worktrees`), and `REVIEW` naming the one that isn't.
  `clean` re-checks each nested worktree, removes it through its own
  repository, then removes the outer one. Before, they were skipped with "it
  contains a git checkout (cli/.git inside)".

- `clean` measures what partial cleanups would actually free before it
  shows the plan, so "Would reclaim" is close to what a run frees. conda: by
  conda's own rule (tarballs, the index cache, and packages none of whose
  files is hard-linked into an environment), without running conda, so old
  conda versions work too. pnpm: store files no project hard-links to.
  Homebrew: `brew cleanup -s --dry-run`. Plan items gain `reclaimable_bytes`
  and `reclaim` (`size`, `measured` or `upper_bound`, with a `reclaim_note`);
  the summary gains `reclaimable_bytes` and
  `reclaimable_bytes_is_upper_bound`. `size_bytes` and `planned_bytes` keep
  the scan's sizes. When it can't be told (pnpm on APFS clones packages, so
  no link count shows use) the size stays an "up to". Additive:
  `schema_version` stays 1.
- The pnpm store's older format folders (`v3` beside pnpm 10's `v10`) are
  their own finding, `pnpm-store-old`, moved to the Trash: `pnpm store
  prune` only prunes the current format, so they were counted as prunable
  and never freed. The `pnpm-store` finding is now the current format folder.
- When a cache's tool is no longer on PATH (Yarn, npm, bun, pip, uv, Go,
  Homebrew, CocoaPods), `clean` moves the cache folder itself to the Trash
  instead of skipping it, after the same re-checks as any trashed folder.
  Never for the pnpm store or conda's package folder.
- `lysosome mcp`: a Model Context Protocol server on stdio, so Cursor, Codex,
  Claude Code and other agents can call `scan`, `worktrees`, `caches` and
  `clean` (#57). Results are the same versioned JSON as `--json`. `clean` is
  a dry run unless the call passes `confirm: true` with exact item ids;
  `--permanent` isn't reachable, and cleanups are logged with actor `mcp`.
- `clean --json` results and summary have `trashed_bytes`: the part of
  `freed_bytes` that went to the Trash and still uses disk until it is
  emptied. The human summary says how much is free now and how much is in
  the Trash. `summary.planned_bytes_is_upper_bound` says when the plan's
  total is an "up to" (e.g. `pnpm store prune`). Additive: `schema_version`
  stays 1, and `freed_bytes` keeps its meaning.
- Home-folder finders for space no dev tool owns. A new category
  `app_caches` (additive; `summary.by_category` gains the key) holds
  `app-cache` (each `~/Library/Caches` folder, or `~/.cache` on Linux, that
  no other detector reports), `browser-cache` (Chromium profile caches of
  Chrome, Brave, Edge, Arc, Chromium and Vivaldi: only `Cache`, `Code
  Cache`, `GPUCache`, Dawn and Service Worker caches, never profile data),
  `electron-cache` (Slack, Discord, Teams, Notion, Figma, Postman, Obsidian,
  Claude, Spotify) and `container-cache` (macOS sandboxed apps'
  `Data/Library/Caches`). All are `regenerable` and go to the Trash;
  folders under 10 MB are left out, and anything written in the last day is
  `ACTIVE` (quit the app first). Containers gains `docker-scout-cache`
  (`~/.docker/scout`, cleaned with `docker scout cache prune --sboms`) and
  `docker-disk-image`: Docker Desktop's `Docker.raw`, reported as `REVIEW`
  with the space it holds beyond what `docker system df` says Docker uses
  (`details.image_bytes`, `details.docker_used_bytes`), so it never double
  counts the images listed above. lysosome never touches `Docker.raw`.
- `scan --summary` and `worktrees --summary` (MCP: `summary: true`, `top`):
  totals by status, category and kind plus the `--top` biggest items
  instead of every finding (`schema/summary.schema.json`). A full scan of a
  big folder was 2.5 MB of JSON, too much for an agent's context.
- Plan tokens: `clean --plan-token` saves a dry run's exact items and
  prints a token (`plan_token` in `--json`); `clean --plan <token> --yes`
  cleans exactly those items, found again and re-checked, without retyping
  ids. Tokens expire after an hour and work once. MCP dry runs always
  return a `plan_token`, and `clean` takes `plan` with `confirm: true`.
- MCP: a confirmed `clean` still running after about 90 seconds
  (`LYSOSOME_MCP_WAIT_SECS`) continues in the background and returns
  `{"status": "running", "job"}` with progress; the new `clean_status`
  tool returns the result. Long cleans no longer hit the client's
  120-second timeout.
- `clean --empty-own-trash`: lists, and with `--yes` permanently deletes,
  only the Trash entries lysosome itself moved there (from the action
  log) that are still there; the rest of the Trash is never touched
  (`schema/empty-own-trash.schema.json`).

### Fixed

- A cleanup command that exits 0 but prints an error (`Error:`, `error:`,
  `fatal:`, `npm ERR!`) is reported `failed` with that line, never `done`.
  Homebrew does this for an untrusted tap; the message now says to run the
  `brew trust …` command it names (or untap it) and clean again.
- Cleaning several artifact folders of one idle project in one run cleans
  them all. Moving the first to the Trash bumped its folder's mtime and (on
  macOS) rewrote an untracked `.DS_Store`, so the re-check of the next one
  saw "the project was used recently" and skipped it. Changes the run made
  itself no longer count as use; real edits during the run still do.
- The bun cache cleanup (`bun pm cache rm`) no longer fails with "No
  package.json was found": cleanup commands now run in an empty scratch
  folder (never the folder `lysosome` was started from), with a stub
  `package.json` for bun.

### Changed

- The closing tip after `scan` and `clean` no longer calls the desktop app
  free: it has been a paid app with a 14-day free trial since app 0.2.0. The
  README's "Desktop app" section says the same.

## [0.4.1] - 2026-10-15

### Fixed

- Sizes on overlay filesystems (Docker containers, many CI runners) count
  file contents again (#36). Overlayfs can give files a different device
  number than their folder, and the scan skipped those files, so a 40 MB
  `node_modules` showed as 0 bytes. Folders mounted from another filesystem
  are still left out.

### Added

- After a human-readable `scan` that found something reclaimable, or a
  `clean --yes` that freed space, one dim line mentions the free desktop app
  beta (https://lysosome.dev). It is shown only when stdout is a terminal,
  never with `--json` or `--progress json`, and `LYSOSOME_NO_HINTS=1` hides
  it. The JSON output is unchanged.

### Changed

- README: install options and an example run up top, and a "Desktop app
  (free beta)" section in place of the old waitlist line. More precise
  crates.io keywords.

## [0.4.0] - 2026-10-12

### Fixed

- The pip cache is found from pip's settings (`PIP_CACHE_DIR`, `cache-dir`
  in pip's config files, else the platform default) instead of running
  `pip cache dir` (#46). Running pip started the user's Python, whose startup
  lists editable installs' source folders, often in ~/Documents, which on
  macOS triggered a privacy prompt for the app running the scan. Scans are
  faster too.

### Added

- `--skip <PATH>` (#44), a global, repeatable option: leave that exact
  folder out of every walk (`scan`, `worktrees`, `clean`). It is never listed
  or entered, so on macOS a protected folder (Desktop, Documents, Downloads)
  never triggers a privacy prompt. Give `clean` the same `--skip` as the scan
  that found its items. Worktrees reached by pointer are covered too (#48):
  one whose repository is in a skipped folder, or that lives in one, is left
  out unread.
- `--progress json` streams each detector's findings (#40): a `findings`
  event right after its `detector` event, with the finding objects exactly
  as in the final report. Across all events they are the report's findings,
  so GUIs can show results while the scan runs. Additive; stdout unchanged.
- Claude Code plugin (#41), installed with `/plugin install lysosome --marketplace lysosome-dev/cli`. When a session that ran in a linked git worktree ends, a background job checks it read-only with `lysosome worktrees --days 0` and records it. The next session reports what is safe to reclaim, once. It adds `/lysosome:status` and `/lysosome:tidy`; tidy dry-runs, then cleans only after you confirm. With the opt-in `auto_tidy` setting (`strip-merged` / `remove-merged`), a merged task's worktree is tidied when its session really ends; nothing happens on `/clear`. Every cleanup is `lysosome clean`, so REVIEW worktrees are never touched.
- `LYSOSOME_ACTOR` (#41): `clean` records who asked as `actor` in the action log.

- `--progress <auto|json|off>` (#38), a global flag. `json` writes
  newline-delimited progress events to stderr (stdout keeps the report) for
  GUIs and scripts: `phase_start` / throttled `advance` / `phase_finish`, a
  `detector` event as each detector finishes, and `plan` plus one `item` event
  per item during `clean --yes`. Described by `schema/progress.schema.json`.
  `off` silences the spinner on a terminal; `auto` is today's behavior.
- `clean --json` item results gain `trashed: [{original, location}]` (#38):
  where each entry went inside the Trash. On macOS this is the real path
  `NSFileManager` reports, including renamed duplicates such as
  `target 21-08-03-944`. On Linux it comes from the freedesktop trash. Moving
  `location` back to `original` undoes the move. The action log records the
  same pairs. This is an additive schema change.

## [0.3.0] - 2026-10-10

### Added

- `lysosome clean -i` / `--interactive` (#16): pick what to clean in a
  terminal checklist grouped by category (size, tier badge, path). Items of
  the `--tier` tiers start ticked (cheap ones by default), costly ones are
  listed unticked, and `REVIEW` items are shown greyed out with their reason.
  `space` toggles, `a` ticks all/none, `enter` continues to the final plan
  and a `y/N` confirmation; execution uses the same per-item re-checks.
  Refuses to run without a terminal.
- Squash-merge awareness (#18): when `gh` is installed and signed in, dormant
  worktrees that are `REVIEW` only because their commits look unpushed are
  looked up on GitHub. If a PR merged into the default branch (from the repo
  itself) has the worktree's HEAD as, or inside, its last commit, and the
  worktree is clean and unlocked, it becomes `REMOVABLE` ("clean,
  squash-merged in PR #123", JSON `details.merged_pr {number, url}`); a
  merged PR with another head keeps `REVIEW` with a clearer reason. `clean`
  re-verifies with `gh` before removing and skips the worktree if `gh` can't
  be asked. `gh` runs sandboxed (from `/`, never prompting, timeouts, at most
  4 at a time). New flags `--no-gh` and `--offline` on `scan`, `worktrees`
  and `clean`.
- First-run polish (#28): a bare `lysosome` starts with a three-line "Try:"
  quick start above the help; every error carries a `hint:` with a fix; with
  `--json`, errors are printed on stdout as `{"error": {"code", "message",
  "hint"}}` with a non-zero exit (`schema/error.schema.json`; exit 2 for
  command-line mistakes).
- Releases publish `lysosome-core` and `lysosome` to crates.io, so
  `cargo install --locked lysosome` works.
- Issue and pull request templates, a code of conduct, Dependabot, and a
  `cargo-deny` CI check (licenses, RustSec advisories, duplicate crates).

### Changed

- Faster artifact sizing (#26): main-repo artifact folders are measured in
  parallel (hard-linked files are still credited to one folder,
  deterministically, in path order) and start as soon as `git check-ignore`
  confirms them instead of after every repository's git checks. On macOS a
  directory's allocation and entry count come from its parent's
  `getattrlistbulk` batch (no `fstat` per directory, empty ones never opened).
- Tier colors match the brand (#24): regenerable is GFP mint, expensive is
  amber, review is DAPI blue-violet (exact on truecolor terminals, nearest
  xterm-256 color on 256-color ones, else green / yellow / bright blue), in
  `scan`, `caches`, `clean` and the `REMOVABLE` / `REVIEW` statuses. Light
  terminals (`COLORFGBG`, or `LYSOSOME_THEME=light`) get the brand's
  light-theme hues. `NO_COLOR` and piped output stay plain; `--json` is
  unchanged.

### Fixed

- `lysosome caches` counted a simulator disk image twice when two runtime
  entries shared it; it is now listed once, as a review item
  (`details.shared_with_runtime_ids`).

## [0.2.1] - 2026-10-10

### Fixed

- Scanning could write to disk (#13): with corepack's `pnpm` shim on `PATH`,
  asking `pnpm store path` downloaded pnpm into `~/.cache/node/corepack`.
  `pnpm` is now asked only when it is a real pnpm install; behind corepack,
  Volta or a version-manager shim (asdf, mise...) the store is found from
  `store-dir` (`npm_config_store_dir`, `~/.npmrc`, pnpm's `rc`) or the default
  locations (`$PNPM_HOME/store`, `$XDG_DATA_HOME/pnpm/store`,
  `~/Library/pnpm/store`, `~/.local/share/pnpm/store`). Yarn is no longer
  asked at all, since `yarn cache dir` creates a missing cache folder: its
  cache comes from `$YARN_CACHE_FOLDER`, `cache-folder` in `~/.yarnrc`, or the
  defaults (`~/Library/Caches/Yarn`, `~/.cache/yarn`, Yarn 2+'s
  `$XDG_DATA_HOME/yarn/berry/cache` or `~/.yarn/berry/cache`).
- Go is no longer asked either: since Go 1.23 every go command updates
  telemetry counters on disk. `GOMODCACHE` / `GOCACHE` / `GOPATH` come from
  the environment, then Go's `go env -w` file, then the defaults.
- Every tool a scan still asks (`pnpm`, `pip`, `uv`, `brew`, `docker`,
  `xcrun`) now runs from `/` with only the scan's environment plus switches
  that turn off downloads, self-updates, auto-installs and bytecode writes
  (`COREPACK_ENABLE_NETWORK=0`, `GOTOOLCHAIN=local`,
  `HOMEBREW_NO_AUTO_UPDATE=1`, `PIP_DISABLE_PIP_VERSION_CHECK=1`,
  `PYTHONDONTWRITEBYTECODE=1`, `MISE_EXEC_AUTO_INSTALL=false`...), so a
  project's `packageManager` field or `go.mod` toolchain line can't make a
  tool fetch itself.
- `lysosome clean` runs cache cleanup commands with corepack's auto-pin and
  strict mode off, so it never edits the `package.json` of the folder you run
  it from.

## [0.2.0] - 2026-10-10

### Added

- `lysosome clean [ROOTS...]`: safe cleanup. Dry run by default; `--yes` (or
  `y` at the `Proceed? [y/N]` prompt on a terminal) acts. Only `REMOVABLE`
  items are cleaned, never `REVIEW`, `ACTIVE` or `ORPHAN`, and never tier
  `review`. Defaults to tier `regenerable`; `--tier regenerable_expensive`
  adds dependencies, models and images.
  - Worktrees: `git worktree remove` (never `--force`) then `git worktree
    prune`; branches are kept. `--strip-artifacts` keeps dormant worktrees
    (including `REVIEW` ones) and removes only their git-ignored artifact
    folders.
  - Caches: the tool's own cleanup command (no shell, with a timeout);
    failures are reported per item and the exit status is 1.
  - Everything else goes to the macOS Trash (freedesktop.org trash on
    Linux); `--permanent` deletes instead and requires `--yes`.
  - Every item is re-checked right before acting and skipped with a reason
    if anything changed since the scan.
  - Every outcome is appended to an action log
    (`~/Library/Logs/lysosome/actions.log` on macOS,
    `$XDG_STATE_HOME/lysosome/actions.log` on Linux).
  - `--worktrees`, `--artifacts`, `--caches`, `--older-than 90d`,
    `--only <id|glob>`, `--json` (`schema/clean.schema.json`).
- `lysosome scan`: git-ignored build and dependency folders (`node_modules`,
  `target`, `.venv`, `dist`, `.next`, `Pods`...) in every repository, dated by
  the project's last activity, with a headline of how much idle projects hold.
  Dependencies are `regenerable_expensive`, build output `regenerable`.
- `lysosome caches` (alias `system`): package caches (npm, pnpm, Yarn, Bun,
  pip, uv, conda, Cargo, Go, Gradle, Maven, Homebrew, CocoaPods), AI models
  by name (Ollama, Hugging Face, LM Studio, torch, whisper), Docker images,
  build cache and volumes, Xcode (DerivedData, device support, simulators,
  archives), Android emulators and system images, editor caches. Each finding
  names the tool's own cleanup command where one exists.
- `lysosome scan` includes the cache, model, Docker and Xcode findings
  (`--no-system` skips them).

## [0.1.0] - 2026-10-10

First release.

### Added

- `lysosome worktrees [ROOTS...]`: finds git worktrees under your home folder
  (or the given folders) and labels each one `REMOVABLE`, `REVIEW`, `ORPHAN` or
  `ACTIVE`, with its size, the space held by git-ignored build and dependency
  folders, idle days and branch.
- Suggested `git worktree remove` commands for `REMOVABLE` worktrees and a
  list of stale worktree records; nothing is ever changed by a scan.
- `--json`: versioned report (`schema_version: 1`) described by
  `schema/lysosome.schema.json`.
- `--days`, `--depth`, `--all`, `--top`, `--profile` and `--no-color` flags.
- `lysosome completions <bash|zsh|fish|powershell|elvish>`.
- `lysosome --version` shows the commit and target; `-V` prints just the version.
- Prebuilt binaries for macOS (arm64, x86_64) and Linux (x86_64, arm64; glibc
  and musl), a shell installer (`curl -fsSL https://lysosome.dev/install.sh | sh`)
  and a Homebrew tap (`brew install lysosome-dev/tap/lysosome`). Archives
  include man pages and shell completions.

[Unreleased]: https://github.com/lysosome-dev/cli/compare/v0.8.0...HEAD
[0.8.0]: https://github.com/lysosome-dev/cli/compare/v0.7.0...v0.8.0
[0.7.0]: https://github.com/lysosome-dev/cli/compare/v0.6.0...v0.7.0
[0.6.0]: https://github.com/lysosome-dev/cli/compare/v0.5.1...v0.6.0
[0.5.1]: https://github.com/lysosome-dev/cli/compare/v0.4.1...v0.5.1
[0.4.1]: https://github.com/lysosome-dev/cli/compare/v0.4.0...v0.4.1
[0.4.0]: https://github.com/lysosome-dev/cli/compare/v0.3.0...v0.4.0
[0.3.0]: https://github.com/lysosome-dev/cli/compare/v0.2.1...v0.3.0
[0.2.1]: https://github.com/lysosome-dev/cli/compare/v0.2.0...v0.2.1
[0.2.0]: https://github.com/lysosome-dev/cli/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/lysosome-dev/cli/releases/tag/v0.1.0
