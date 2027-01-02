<h1>
  <a href="https://lysosome.dev">
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset="https://raw.githubusercontent.com/lysosome-dev/brand/main/logo/svg/lockup-horizontal-on-dark.svg">
      <img alt="lysosome" src="https://raw.githubusercontent.com/lysosome-dev/brand/main/logo/svg/lockup-horizontal-on-light.svg" height="56">
    </picture>
  </a>
</h1>

**Find and safely reclaim the disk your dev tools and coding agents leave behind.**

[![CI](https://github.com/lysosome-dev/cli/actions/workflows/ci.yml/badge.svg)](https://github.com/lysosome-dev/cli/actions/workflows/ci.yml)
[![crates.io](https://img.shields.io/crates/v/lysosome.svg)](https://crates.io/crates/lysosome)
[![Release](https://img.shields.io/github/v/release/lysosome-dev/cli?sort=semver)](https://github.com/lysosome-dev/cli/releases/latest)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

```bash
brew install lysosome-dev/tap/lysosome
```

Then scan (read-only), and preview a clean (a dry run, nothing is changed):

```bash
lysosome scan ~/code
lysosome clean ~/code        # shows the plan only; add --yes to move items to the Trash
```

Other ways to install: `cargo install --locked lysosome`, or `curl -fsSL https://lysosome.dev/install.sh | sh` (see [Install](#install)).

```text
$ lysosome scan ~/code
  81 projects untouched for 30+ days are holding 49.4 GB of dependencies and build output.

    53.2 GB  reclaimable now         REMOVABLE items in every section
     5.7 GB  regenerable             cheap to rebuild (build output, caches, merged worktrees)
    47.5 GB  regenerable_expensive   costly to get back (dependencies to re-download)
    13.2 GB  review                  a human should look first

  ── Git worktrees  17.0 GB idle in 55 items of 105

  STATUS        SIZE  ARTIFACTS  IDLE  BRANCH                  PATH
  REMOVABLE   3.1 GB     3.0 GB   89d  feat/cost-analytics     ~/code/app-worktrees/marinating-stream
  REVIEW      2.4 GB     2.3 GB   95d  feat/stream-json        ~/code/app-wt-pr2
             └ 8 unpushed commits, not merged
  …
  Scanned 22,055 folders under ~/code in 34.9s. Nothing was changed.

$ lysosome clean ~/code
  …
  Dry run. Nothing will be changed.
```

### Safety guarantees

- **Scanning is read-only.** It never writes, refreshes an index or takes a lock.
- **Dry run by default.** `clean` changes nothing without `--yes`, and files go to the Trash.
- **Never removes a dirty worktree**: uncommitted changes, untracked files, locked, or commits that are neither merged nor pushed.
- **Never follows symlinks**, and only calls a folder an artifact if git ignores it.
- **When unsure, `REVIEW`**, never `REMOVABLE`.

Full list: [Safety rules](#safety-rules). Guides: [lysosome.dev/guides](https://lysosome.dev/guides/). `--json` contract: [`schema/`](schema/).

Claude Code, Cursor and parallel agents create git worktrees constantly, and nothing cleans them up. Each dormant worktree drags its own `node_modules`, `target` or `.venv`. Add build artifacts, package caches, local AI models, Docker and Xcode data, and your SSD fills up fast.

`lysosome` shows you where the disk went, labels every item by how safe it is to delete, and cleans it up safely: dry run by default, the Trash by default, and every item re-checked right before it's touched.

<p align="center"><picture><source media="(prefers-color-scheme: dark)" srcset="docs/assets/scan-dark.svg"><img src="docs/assets/scan-light.svg" alt="lysosome scan: reclaimable space by safety tier, then dormant worktrees labeled REMOVABLE or REVIEW (example output)" width="860"></picture></p>

## Why lysosome?

- **Built for agent-heavy workflows.** Claude Code, Cursor and other agents spin up a git worktree per task. lysosome finds the dormant ones and tells you which are truly safe to drop: clean, nothing untracked, not locked, and every commit merged or pushed.
- **One scan, the whole machine.** Idle `node_modules` / `target` / `.venv`, package caches, local AI models (Ollama, Hugging Face, LM Studio), Docker, Xcode and simulators, with sizes measured like `du`.
- **Safe by construction.** Scans are read-only, cleanup is a dry run until you confirm (`--yes` or the prompt), files go to the Trash, every item is re-checked right before it's touched, and anything uncertain is labelled `REVIEW` and never removed.
- **Scriptable.** A versioned `--json` contract for dashboards, CI and agents.
- **Private.** No telemetry by default and no network code of its own. The one opt-in: `lysosome telemetry on` sends anonymous MCP usage events, never paths or names (see the [FAQ](#faq)).

## Desktop app

Prefer a window to a terminal? The lysosome desktop app for macOS and Linux puts the same engine in your menu bar: a disk gauge, dormant worktrees grouped by the agent that made them, and one-click cleanup with Undo. It drives this CLI under the hood, so every [safety rule](#safety-rules) below still applies.

It starts with a 14-day free trial; this CLI stays free and open source. Download it at **[lysosome.dev](https://lysosome.dev)**: [macOS (Apple silicon)](https://lysosome.dev/download/mac) · [macOS (Intel)](https://lysosome.dev/download/mac-intel) · [Linux .deb](https://lysosome.dev/download/linux-deb) · [Linux AppImage](https://lysosome.dev/download/linux-appimage) (x86_64).

After a `scan` or `clean` on a terminal, the CLI mentions the app in one dim line. It never appears in `--json`, `--progress json` or piped output; set `LYSOSOME_NO_HINTS=1` to hide it everywhere.

## Install

macOS (Apple silicon and Intel) and Linux (x86_64 and arm64). `git` must be on your `PATH`.

**Homebrew** (installs the man pages and bash/zsh/fish completions too):

```bash
brew install lysosome-dev/tap/lysosome
```

**Install script** (puts `lysosome` in `$XDG_BIN_HOME` or `~/.local/bin` and adds it to your `PATH`; set `LYSOSOME_INSTALL_DIR` to choose another folder, `LYSOSOME_NO_MODIFY_PATH=1` to leave your shell config alone):

```bash
curl -fsSL https://lysosome.dev/install.sh | sh
```

**Prebuilt binaries**: download an archive for your platform from the [latest release](https://github.com/lysosome-dev/cli/releases/latest) and check it against its `.sha256` file. Each archive holds the binary, man pages (`man/`) and shell completions (`completions/`).

**Cargo** (from [crates.io](https://crates.io/crates/lysosome); needs a [Rust toolchain](https://rustup.rs), 1.85+):

```bash
cargo install --locked lysosome
```

The latest unreleased code: `cargo install --locked --git https://github.com/lysosome-dev/cli lysosome`.

Check the install with `lysosome --version`.

### Shell completions

Homebrew sets these up for you. Otherwise:

```bash
lysosome completions zsh > "${fpath[1]}/_lysosome"                              # zsh
lysosome completions bash > ~/.local/share/bash-completion/completions/lysosome # bash
lysosome completions fish > ~/.config/fish/completions/lysosome.fish             # fish
```

`powershell` and `elvish` work too.

## Quick start

```bash
lysosome scan                            # artifacts, worktrees, caches, models, Docker, Xcode
lysosome scan ~/code ~/.worktrees        # specific folders (plus machine-wide caches; --no-system skips them)
lysosome scan --days 180                 # only call projects idle 180+ days dormant
lysosome scan --all                      # also list active items
lysosome scan --json | jq .summary       # machine-readable output
lysosome scan --share                    # a few lines of totals to post, copied (no paths or names)
```

```text
  81 projects untouched for 30+ days are holding 49.4 GB of dependencies and build output.

    53.2 GB  reclaimable now         REMOVABLE items in every section
     5.7 GB  regenerable             cheap to rebuild (build output, caches, merged worktrees)
    47.5 GB  regenerable_expensive   costly to get back (dependencies to re-download)
    13.2 GB  review                  a human should look first
    Tier totals cover every idle item; each byte is counted once.

  ── Git worktrees  17.0 GB idle in 55 items of 105
     (the same table as `lysosome worktrees`, below)

  ── Project build & dependency output  49.4 GB idle in 383 items of 448

    STATUS     TIER       SIZE  IDLE  KIND          PATH
  ~/code/augie  3.6 GB · idle 467d
    REMOVABLE  costly   1.8 GB  467d  node_modules  node_modules
    REMOVABLE  costly   1.3 GB  467d  node_modules  packages/web-app/node_modules
    REMOVABLE  costly   186 MB  467d  node_modules  packages/remotion-lambda/node_modules
    REMOVABLE  cheap   27.5 MB  467d  build         packages/web-app/build
    REMOVABLE  cheap    7.9 MB  467d  dist          packages/components/dist
    … 8 more folders (116 MB)
  ~/code/rust-engine  2.1 GB · idle 212d
    REMOVABLE  cheap    2.1 GB  212d  target        target
  … 79 more (use --top N)

  Scanned 22,055 folders under ~/code, ~/.worktrees in 34.9s. Nothing was changed.
```

### How `scan` decides

- **Artifacts** are the git-ignored folders `node_modules`, `.venv`, `venv`, `target`, `.next`, `.nuxt`, `.svelte-kit`, `.turbo`, `dist`, `build`, `.gradle`, `Pods`, `.dart_tool`, `.build`, `coverage`, `.parcel-cache`, `.expo` (and `DerivedData`) inside any repository under the roots. A folder only counts if `git check-ignore` confirms it, so a tracked `build/` is never touched. Symlinks are never followed.
- **Staleness** is per project: the newest of its last commit and its git index / `HEAD` / reflog timestamps. Artifacts of a project idle `--days`+ (default 30) are `REMOVABLE`; otherwise `ACTIVE`.
- **Tiers**: installed dependencies (`node_modules`, `.venv`, `venv`, `Pods`) are `regenerable_expensive` (you'll re-download them); everything else is `regenerable` build output.
- **No double counting**: artifacts inside a dormant worktree are part of that worktree's row, never listed again; each folder belongs to its innermost repository; nested artifact folders fold into the outer one.
- Rows group by project, largest first (top 5 folders per project; `--top` counts projects).

`lysosome worktrees` is the worktree section on its own:

```bash
lysosome worktrees                       # scan your home folder
lysosome worktrees ~/code ~/.worktrees   # scan specific folders (faster)
lysosome worktrees --days 14             # call anything idle 14+ days dormant
lysosome worktrees --all                 # also list active worktrees
lysosome worktrees --json | jq .summary  # machine-readable output
```

```text
  14 dormant worktrees are holding 18.6 GB  of 41 found · idle 30+ days

     6.1 GB  safe to remove now          9 clean, merged or pushed
    12.9 GB  build & dependency output   strippable even from worktrees you keep

  STATUS        SIZE  ARTIFACTS  IDLE  BRANCH                  PATH
  REVIEW      6.7 GB     4.0 GB   72d  feat/checkout-v2        ~/code/shop/.claude/worktrees/proud-thompson
             └ 1 uncommitted change
  REMOVABLE   3.1 GB     3.0 GB   89d  feat/cost-analytics     ~/code/app-worktrees/marinating-stream
  REVIEW      2.4 GB     2.3 GB   95d  feat/stream-json        ~/code/app-wt-pr2
             └ 8 unpushed commits, not merged
  REMOVABLE   954 MB     949 MB   84d  feat/feedback-loop      ~/code/app-worktrees/tickling-quasar
  ORPHAN      412 MB          –     –  –                       ~/code/old-api-wt
             └ parent repo moved or deleted
  REVIEW     65.5 MB          –  190d  feature/geo             ~/code/site/.claude/worktrees/warm-hare
             └ no remote and not merged

  2 stale worktree records point at deleted folders  harmless; `git worktree prune` clears them
    ~/code/app  →  ~/code/app-worktrees/old-experiment

  Suggested cleanup for REMOVABLE worktrees  review, then run yourself
    git -C "/Users/me/code/app" worktree remove "/Users/me/code/app-worktrees/marinating-stream"
    git -C "/Users/me/code/app" worktree remove "/Users/me/code/app-worktrees/tickling-quasar"
    Removing a worktree keeps its branch; delete merged branches with `git branch -d`.

  Scanned 22,871 folders under ~/code, ~/.worktrees in 6.3s. Nothing was changed.
```

### What the statuses mean

| Status | Meaning |
|---|---|
| `REMOVABLE` | Clean, unlocked, and its commits are safe. Merged work (merged into the default branch, or with `gh` its exact `HEAD` squash-merged in a GitHub PR) qualifies once it has been left alone a day, whatever `--days` says. Work that is only fully pushed needs to be idle `--days`+ (default 30), or, with `gh`, a day once its branch has no open PR. |
| `REVIEW` | Idle, but holding something that might matter: uncommitted changes, untracked files, a lock, commits that exist nowhere else, or a nested worktree that isn't removable. The reason is shown underneath. |
| `ORPHAN` | Its parent repository was moved or deleted, so git can no longer manage it. |
| `ACTIVE` | Used recently, or a coding-agent session is still running in it (however long it has been idle). Hidden unless you pass `--all`. |

**Live agent sessions.** A worktree (or project) that a running Claude Code session works in is always `ACTIVE`, even after days without a change: lysosome reads `~/.claude/sessions/*.json` (or `$CLAUDE_CONFIG_DIR/sessions`) and keeps every folder whose session process is still alive. A session at the root of a workspace worktree also keeps the sub-repo worktrees inside it (a session in a main checkout doesn't cover the worktrees below it). `clean` reads them again right before removing each worktree, so a session started after the scan also protects its folder.

**Multi-repo workspaces.** A worktree that holds other linked worktrees (one per sub-repo, as a `WorktreeCreate` hook makes at a workspace root) is `REMOVABLE` only when every nested one is. `clean` re-checks each nested worktree, removes it with `git worktree remove` through its own repository, then removes the outer one.

"Idle" is the newest of the worktree's git index / `HEAD` / reflog timestamps and its last commit. **ARTIFACTS** is the space in git-ignored build and dependency folders (`node_modules`, `target`, `.venv`, `dist`, ...) inside the worktree. You can strip those even from worktrees you keep.

**Squash merges.** Git can't tell that a branch was squash-merged on GitHub: the squash commit has a different SHA and the remote branch is usually deleted, so the worktree's commits look "unpushed, not merged". When the [GitHub CLI](https://cli.github.com) (`gh`) is installed and signed in, lysosome asks GitHub about worktrees that are `REVIEW` *only* for that reason (clean, unlocked, on a branch):

```
gh pr list --repo <host/owner/repo> --state merged --head <branch> --json number,headRefOid,mergedAt,url,baseRefName,headRepositoryOwner
```

Only PRs merged into the repository's default branch, from a branch of the repository itself (its current owner per `gh repo view --json defaultBranchRef,owner`, so renamed repositories still match; not a fork with the same branch name), count. The repository is the one the branch tracks (else `origin`); forks whose PRs live upstream and SSH host aliases aren't matched and simply stay `REVIEW`.

- A merged PR whose last commit is **exactly** the worktree's `HEAD` makes it `REMOVABLE`: "clean, squash-merged in PR #123" (JSON: `details.merged_pr {number, url}`).
- A merged PR with a different head keeps it `REVIEW` with a clearer reason: "PR #123 was merged, but 2 local commits came after it".
- No `gh`, not signed in, a timeout, no GitHub remote or no merged PR: nothing changes (`REVIEW` stays the safe default).

**Pushed work with no open PR.** A worktree younger than `--days` that is clean, unlocked, on a branch, idle at least a day and has every commit on a remote-tracking ref (`git rev-list HEAD --not --remotes` is empty) is asked about too: `gh pr list --state open --head <branch> --json number,headRepositoryOwner`. If the branch has no open PR from the repository itself, nothing in the folder is still in flight: it is `REMOVABLE`, "clean, every commit on a remote, no open PR". An open PR keeps it `ACTIVE` ("clean and pushed, but PR #12 is open"). Without `gh` it stays `ACTIVE` until `--days`.

`gh` runs like every other tool lysosome asks: from `/`, never prompting (`GH_PROMPT_DISABLED`), no update checks, a 15 s timeout, at most 4 lookups at a time. `lysosome clean` asks GitHub again right before removing either kind of worktree and skips it if `gh` can't be asked; `git worktree remove` keeps the branch either way. Turn it off with `--no-gh` (or `--offline`).

### Flags

| Flag | Default | |
|---|---|---|
| `--days N` | `30` | Idle days before a project or worktree counts as dormant |
| `--depth N` | `8` | Maximum folder depth to search for repositories |
| `--all` | | Also list active worktrees |
| `--top N` | `30` | Rows (or, in `scan`, projects) to show per section |
| `--json` | | Print the versioned JSON report instead of a table |
| `--profile` | | Print phase (walk / git / size / artifacts) and per-detector timings to stderr (`scan`, `worktrees`, `caches`, `clean`) |
| `--no-gh` | | Don't ask GitHub (via `gh`) whether worktrees were squash-merged or have an open PR |
| `--offline` | | Never use the network (today: same as `--no-gh`) |
| `--no-color` | | Disable color (`NO_COLOR` is honored too; color is off when piped) |
| `--progress MODE` | `auto` | Progress on stderr: `auto` (a spinner on a terminal), `json` (newline-delimited events for programs) or `off` |

## What it finds: caches, AI models, Docker, Xcode

```bash
lysosome caches                          # everything below, grouped by category
lysosome caches --category ai_models     # just local AI models (repeatable)
lysosome caches --json                   # same versioned JSON contract
```

`lysosome caches` (alias `system`) checks the places dev tools hide gigabytes. It asks each tool where its data lives when it can (`brew --cache`, `pnpm store path`, `docker system df`, `xcrun simctl`), with short timeouts, and skips anything that isn't installed. Docker is only queried if it's already running; nothing is ever started or changed. Tools are asked from `/` with downloads, self-updates and auto-installs switched off, and corepack's (and Volta's) `pnpm` / `yarn` shims are never run (they can download the real tool first); the default store locations are checked instead.

| Category | What | Tier |
|---|---|---|
| AI models | Ollama models by name (`llama3.1:8b`; shared layers counted once), Hugging Face hub repos (`meta-llama/Llama-3-8B`, honors `HF_HOME`), LM Studio models, `~/.cache/torch`, whisper models | costly |
| Containers | Docker images (unused → removable, in use → review), build cache, volumes (review); Docker Scout cache; Docker Desktop's disk image `Docker.raw` (review: the space it holds beyond what Docker uses, given back after a prune and a Docker Desktop restart; never touched); OrbStack data (review) | costly / cache / review |
| Xcode (macOS) | DerivedData, `iOS DeviceSupport` per version, simulator runtimes and unavailable simulators, Archives (review: dSYMs) | cache / costly / review |
| Package caches | npm, pnpm, Yarn, Bun, pip, uv, conda, Cargo, Go module + build cache, Gradle, Maven, Homebrew, CocoaPods | cache |
| Android | emulators (AVDs), SDK system images | costly |
| Editors | VS Code and Cursor caches, JetBrains caches | cache |
| App caches | `~/Library/Caches` (Linux: `~/.cache`) per app, minus what other rows already cover; Chromium browser profile caches (Chrome, Brave, Edge, Arc, Chromium, Vivaldi: `Cache`, `Code Cache`, `GPUCache`, Service Worker caches, never history, cookies or other profile data); Electron app caches (Slack, Discord, Teams, Notion, Figma, Postman, Obsidian, Claude, Spotify); sandboxed apps' `~/Library/Containers/<app>/Data/Library/Caches` (macOS). Folders under 10 MB are left out, and anything written in the last day is `ACTIVE` (quit the app first) | cache |

Docker reports the logical size of a volume's files, which sparse files make far larger than what they take on disk. Volumes that can be read are measured instead. When Docker's sizes add up to more than its disk holds, the largest volumes are left out of the totals with a warning (`details.reported_bytes` keeps Docker's number). Engines in another VM or on another host can't be checked this way, nor can Docker Desktop on macOS with `LYSOSOME_SKIP_APP_DATA=1`.

Tiers: **cache** (`regenerable`) is refilled on demand; **costly** (`regenerable_expensive`) can be re-downloaded but it takes time and bandwidth, and the JSON includes `details.redownload_bytes`; **review** may hold something you can't rebuild. Every finding names the tool's own cleanup command where one exists (`npm cache clean --force`, `brew cleanup -s`, `go clean -modcache`, `docker builder prune --force`, `xcrun simctl delete unavailable`, `ollama rm <model>`), otherwise the folder to move to the Trash.

## Clean up safely

```bash
lysosome clean                                   # dry run: what would be cleaned, and the total
lysosome clean -i                                # pick items in a checklist, then confirm
lysosome clean --yes                             # do it (cheap-to-rebuild items only)
lysosome clean ~/code --worktrees --yes          # just dormant, removable worktrees
lysosome clean --artifacts --tier regenerable_expensive   # include node_modules, .venv, Pods...
lysosome clean --strip-artifacts --tier regenerable_expensive ~/.worktrees
                                                 # free node_modules/target inside worktrees,
                                                 # keep the worktrees themselves
lysosome clean --caches --only 'npm*' --yes      # one cache (id, kind, name or path; globs ok)
lysosome clean --older-than 90d                  # only items idle 90+ days
lysosome clean --json                            # the plan as JSON (schema/clean.schema.json)
lysosome clean ~/code --plan-token               # dry run that prints a token for exactly this plan
lysosome clean --plan <token> --yes              # clean exactly that plan (re-checked), no ids retyped
lysosome clean --empty-own-trash --yes           # delete for good only what lysosome put in the Trash
```

**Plan tokens.** `--plan-token` saves a dry run's exact item ids, with the options that found them, and prints a token (`plan_token` in `--json`). `lysosome clean --plan <token>` shows that plan again and `--plan <token> --yes` cleans exactly those items: they are found again and each is re-checked; if any changed or became `REVIEW`, nothing is cleaned and you are told which. A token expires after an hour, works once, and needs the same `--skip` as its dry run. Tokens live next to the action log in `plans/`.

**Emptying lysosome's part of the Trash.** Moving to the Trash frees nothing until the Trash is emptied, and emptying the whole Trash takes everything else in it too. `lysosome clean --empty-own-trash` lists only the entries lysosome itself moved there (from the action log) that have been there since, still named after what was trashed and not symlinks, and `--yes` deletes just those, permanently, logging each one. Anything else in the Trash is never listed or touched; entries you already emptied or put back are skipped. JSON: [`schema/empty-own-trash.schema.json`](schema/empty-own-trash.schema.json).

```text
  Dry run. Nothing will be changed.

  ── Git worktrees  43 items · 3.8 GB
    each: git -C <main repo> worktree remove <path> (no --force), then git worktree prune; branches are kept
    cheap    960 MB  remove worktree  ~/code/app-worktrees/refactored-marinating-stream
    …
  ── Xcode  4 items · 18.7 GB
    cheap    4.5 GB  move to Trash    ~/Library/Developer/Xcode/DerivedData
  ── Package caches  13 items · 20.0 GB
    cheap    6.0 GB  run              npm cache clean --force
    cheap   ≤3.1 GB  run              pnpm store prune

  Would reclaim up to 49.5 GB (206 items) · files go to the Trash
  Held back: 155 GB costly to get back (add --tier regenerable_expensive) · 12 REVIEW items (13.6 GB) need review and are never cleaned

  Run again with --yes to do it.
```

**What it does.** Only `REMOVABLE` items are ever cleaned:

| Group (flag) | How |
|---|---|
| Worktrees (`--worktrees`) | `git -C <main repo> worktree remove <path>` (never `--force`, never `rm`), then `git worktree prune`. The branch is kept. |
| Project artifacts (`--artifacts`) | git-ignored folders of idle projects are moved to the Trash. |
| Caches (`--caches`) | the tool's own cleanup command (`npm cache clean --force`, `docker builder prune --force`, `brew cleanup -s`, `xcrun simctl delete unavailable`, `go clean -modcache`...), run without a shell and with a timeout; otherwise the folder is moved to the Trash. |
| `--strip-artifacts` | keeps the worktrees and moves only their git-ignored artifact folders to the Trash: dormant ones (`REVIEW` too: dirty, unpushed, locked) and `ACTIVE` ones left alone at least a day with no coding-agent session running in them. A worktree used today, or one an agent is working in, is never touched. |

**Defaults.** With no group flag, all three groups, but only tier `regenerable` (cheap to rebuild). `--tier regenerable_expensive` adds dependencies, AI models, Docker images and simulators. Tier `review` is never cleaned, and neither are `REVIEW`, `ACTIVE` or `ORPHAN` items (only `--strip-artifacts` reaches inside `REVIEW` and idle `ACTIVE` worktrees, and only their git-ignored folders).

**Safety guarantees.**

- **Pick interactively.** `clean -i` (`--interactive`) lists the plan as a checklist grouped by category, with size, tier and path. Cheap items start ticked; costly ones (dependencies, AI models, images) are listed unticked so you can opt in (or start ticked with `--tier regenerable_expensive`); `REVIEW` items appear greyed out with the reason they are kept and can't be ticked. `space` toggles, `a` ticks all or none, `enter` continues, `q` cancels. You then see the final plan and confirm with `y`; the chosen items go through the same re-checks as always. `-i` needs a terminal and can't be combined with `--json`.
- **Dry run by default.** Nothing changes without `--yes`. On a terminal, `clean` shows the plan and asks `Proceed? [y/N]` (default no); piped or with `--json`, it's a dry run unless `--yes` is given.
- **Re-checked right before acting.** The scan may be minutes old. Each worktree is analyzed again (dirty, untracked files, locked, unpushed, merged, idle) and must still be `REMOVABLE`; each artifact folder must still exist, not be a symlink, still be ignored by `git check-ignore`, hold no `.git`, and its project must still be idle (what this clean run changed itself, such as the folder mtime and `.DS_Store` a Trash move touches, doesn't count as use); each Trash path must still exist, not be a symlink and sit in the same folder. An artifact that now sits inside a nested repository is skipped, and a worktree is kept if anything inside it is a nested checkout (a submodule, a clone in an ignored folder), can't be read, or is another mounted filesystem. Anything that changed is skipped with the reason (`2 skipped: changed since scan`).
- **Fail closed.** A folder about to go is walked first: anything holding a `.git` (folder or file), a folder that can't be read, or another filesystem mounted inside is skipped. Folders with files tracked by git are skipped too.
- **Nothing precious leaves with a worktree.** `git worktree remove` deletes ignored files outright, so ignored files that aren't build output (`.env`, local databases, editor settings) are moved to the Trash first.
- **Recoverable.** Files go to the macOS Trash (the freedesktop.org trash on Linux). The Trash still uses the disk, so the summary separates what is free now (deleted, or freed by a tool's cleanup command) from what is in the Trash until you empty it (`summary.trashed_bytes` in `--json`). `--permanent` deletes instead, only together with `--yes`, never follows symlinks and never crosses into another mounted filesystem.
- **Never your home folder.** Your home folder, anything above it and top-level system folders are refused whatever a finding says.
- **Logged.** Each item gets an `attempt` line before anything happens and an outcome line after (done, skipped, failed), as JSON lines in `~/Library/Logs/lysosome/actions.log` on macOS (`$XDG_STATE_HOME/lysosome/actions.log`, default `~/.local/state/lysosome/actions.log`, on Linux): time, action, target, size, outcome, and where it went.
- **Ctrl-C is safe.** The current item finishes and is logged, then `clean` stops; a second Ctrl-C quits at once.
- **One failure doesn't stop the rest.** A failing cleanup command is reported for that item; `clean` exits with status 1 if anything failed.

`LYSOSOME_TRASH_DIR=/some/folder` makes "Trash" mean "move into that folder" (same filesystem only), for sandboxes and tests.

## Claude Code plugin: agents that clean up after themselves

Coding agents make a worktree per task and walk away. The `lysosome` plugin for [Claude Code](https://code.claude.com) notices the worktrees your sessions leave behind and tells you what is safe to reclaim. If you opt in, it also tidies a finished task's worktree when the session ends. It needs the CLI on your `PATH` and `python3`.

```text
/plugin install lysosome --marketplace lysosome-dev/cli
```

On Claude Code older than 2.1.275, run `/plugin marketplace add lysosome-dev/cli` first, then `/plugin install lysosome@lysosome`.

- **When a session ends** inside a linked git worktree, a background job runs `lysosome worktrees <worktree> --json --days 0`. It is read-only and asks whether the task is finished: clean, and merged or pushed. It records the answer. The hook returns at once and does nothing if the CLI isn't installed.
- **When the next session starts**, you get one line about what earlier sessions left behind, for example "feat/rate-limits is clean, merged into origin/main: 870 MB can go". Each item is mentioned once.
- **`/lysosome:status`** shows this repo's worktrees with status, size and reason, and changes nothing. **`/lysosome:tidy`** builds a plan, shows lysosome's dry run, and cleans only after you say yes. It never removes the worktree the session is running in.
- **`auto_tidy`** (set it when you enable the plugin or in `/config`):

  | Value | What happens when a session ends in a worktree whose branch is merged |
  |---|---|
  | `off` (default) | Nothing on disk changes; it is only recorded and reported |
  | `strip-merged` | Its git-ignored `node_modules`, `target`, `.venv`… go to the Trash; the worktree stays |
  | `remove-merged` | `git worktree remove` (the branch is kept), when lysosome says it is `REMOVABLE` |

  Nothing happens on `/clear` or `/resume`, which keep the session going in the same folder. Nothing happens either while any process still works in that folder (your terminal, another session, a dev server); the plugin waits for the session to exit, then checks. Every cleanup is `lysosome clean`, so the [safety rules](#safety-rules) still decide: dirty, untracked, locked or unpushed worktrees are never touched. Cleanups the plugin runs are written to the action log with `"actor": "claude-code"`.

### More recipes: hooks, schedules, MCP configs

[`integrations/`](integrations/) has copy-paste recipes, each with a two-minute README:

- [a `SessionEnd` hook](integrations/claude-code-hook/) that removes a session's worktree once its PR is merged, with no plugin;
- [a launchd agent or systemd timer](integrations/scheduled/) that cleans the safe tier hourly and warns when free space is low;
- [MCP configs](integrations/mcp/) for Claude Code, Claude Desktop, Cursor and Codex.

## MCP server: any agent can scan and clean safely

> `lysosome mcp` is in 0.5.1 and later. Check with `lysosome --version`; upgrade with `brew upgrade lysosome` or `cargo install --locked lysosome`.

`lysosome mcp` serves lysosome to AI agents over the [Model Context Protocol](https://modelcontextprotocol.io) on stdio, so Cursor, Codex, Claude Code, Windsurf and other MCP clients can call it directly.

```text
claude mcp add lysosome -- lysosome mcp        # Claude Code
codex mcp add lysosome -- lysosome mcp         # Codex
```

Cursor (`.cursor/mcp.json` or `~/.cursor/mcp.json`) and most other clients take the same JSON:

```json
{ "mcpServers": { "lysosome": { "command": "lysosome", "args": ["mcp"] } } }
```

For Codex you can also add this to `~/.codex/config.toml`:

```toml
[mcp_servers.lysosome]
command = "lysosome"
args = ["mcp"]
```

| Tool | What it does |
|---|---|
| `scan` | Same as `lysosome scan --json`: idle project artifacts, dormant worktrees and machine-wide data. Read-only |
| `worktrees` | Same as `lysosome worktrees --json`. Read-only |
| `caches` | Same as `lysosome caches --json`, optionally limited to some categories. Read-only |
| `clean` | Same as `lysosome clean --json`. A dry run that returns the plan and a `plan_token`, unless the call confirms |
| `clean_status` | Waits for a confirmed clean still running in the background and returns its result (or its progress) |

Results are the [versioned JSON](#json-output) the CLI prints. `scan` and `worktrees` take `summary: true` (and `top`) for totals by status, category and kind plus the biggest items instead of every finding ([`schema/summary.schema.json`](schema/summary.schema.json)): a scan of a big folder can otherwise be megabytes. `clean` only acts when the call passes `confirm: true` together with either the dry run's `plan_token` in `plan` (exactly that plan's items, found again with its options) or the exact item ids (from a scan or a dry run) in `only`, and then each value matches only the item with exactly that id (no kinds, names or globs). A confirmed clean that is still running after about 90 seconds (under the usual 120-second client timeout; `LYSOSOME_MCP_WAIT_SECS` changes it) keeps going in the background and the call returns `{"status": "running", "job": "clean-…", "done", "total", "freed_bytes"}`; `clean_status` waits again and returns the finished result. One clean runs at a time. Every [safety rule](#safety-rules) still applies: each item is re-checked right before acting, files go to the Trash, and REVIEW items are never cleaned. `--permanent` and `--interactive` aren't reachable through MCP, and unknown arguments are refused. Cleanups are written to the action log with `"actor": "mcp"` unless `LYSOSOME_ACTOR` is set. Calls run one at a time, and a scan of the whole home folder can take minutes, so pass `roots` to keep scans fast. To leave folders out of every call, start the server with `lysosome mcp --skip <PATH>`.

MCP Registry name: `mcp-name: io.github.lysosome-dev/lysosome`

The server sends no usage events unless you turned them on with `lysosome telemetry on`, which is off by default (see the [FAQ](#faq) for exactly what is sent). `lysosome mcp --offline` keeps them off whatever the setting says.

## JSON output

`--json` prints a stable, versioned document (described by [`schema/lysosome.schema.json`](schema/lysosome.schema.json), JSON Schema 2020-12). Only additive changes happen within a `schema_version`. `lysosome clean --json` prints the plan, and with `--yes` each item's result, described by [`schema/clean.schema.json`](schema/clean.schema.json). `scan --summary --json` and `worktrees --summary --json` print just the totals and the `--top` biggest items ([`schema/summary.schema.json`](schema/summary.schema.json)). If a command run with `--json` fails, stdout gets `{"error": {"code", "message", "hint"}}` instead (exit status 1, or 2 for a command-line mistake), described by [`schema/error.schema.json`](schema/error.schema.json). Without `--json`, every error comes with a `hint:` line saying how to fix it.

**Slow detectors.** A cache, AI model, Docker, Xcode, Android, editor or app detector that takes longer than 2 minutes is given up on: a warning names it, its items are left out, and everything the others found is still listed. `LYSOSOME_DETECTOR_TIMEOUT_MS` changes the limit. The walk of your own folders (worktrees and artifacts) has no limit.

**No macOS privacy prompts.** Finding Docker Desktop's and OrbStack's disk images and sandboxed apps' caches means looking in `~/Library/Containers` and `~/Library/Group Containers`, where macOS asks first ("would like to access data from other apps"). Set `LYSOSOME_SKIP_APP_DATA=1` to leave both folders alone, for example in the environment of an agent or of `lysosome mcp`: those items are then missing, `docker system df` items stay, and the scan says what it left out (`skipped.app_data` in `--json`).

**Progress for programs.** `--progress json` writes one JSON event per line to **stderr** while stdout keeps the report, so a GUI or script can show live progress: `phase_start` (with a human `label`), throttled `advance` counts, `phase_finish`, a `detector` event as each detector finishes (`{"id": "docker", "findings": 32, "error": null, "duration_ms": 210}`) followed by a `findings` event carrying that detector's finding objects exactly as they will appear in the report (so a client can draw partial results while the scan runs), and during `clean --yes` a `plan` event followed by one `item` event per item. Events are described by [`schema/progress.schema.json`](schema/progress.schema.json); ignore events you don't know.

```bash
lysosome scan --json --progress json 2> >(jq -c 'select(.event=="detector")') > report.json
```

**Who asked.** Set `LYSOSOME_ACTOR` (lowercase letters, digits, `.`, `_`, `-`; at most 32 characters) and `clean` records it as `actor` on every action-log entry. Integrations such as the Claude Code plugin use it.

**Undoing a Trash move.** Each item `clean --yes --json` moved to the Trash lists `result.trashed[]`: its `original` path and its `location` inside the Trash (the real path macOS or the freedesktop trash gave it, e.g. `~/.Trash/target 21-08-03-944`). Moving `location` back to `original` restores it. The action log records the same pairs.

```json
{
  "schema_version": 1,
  "tool_version": "0.1.0",
  "scanned_roots": ["/Users/me/code"],
  "dormant_after_days": 30,
  "summary": {
    "reclaimable_bytes": 6100000000,
    "by_tier": { "regenerable": 6100000000, "regenerable_expensive": 0, "review": 12500000000 },
    "by_category": { "worktrees": 18600000000, "artifacts": 0, "ai_models": 0, "xcode": 0, "...": 0 }
  },
  "findings": [
    {
      "id": "worktree:/Users/me/code/app-worktrees/marinating-stream",
      "category": "worktrees",
      "kind": "worktree",
      "path": "/Users/me/code/app-worktrees/marinating-stream",
      "size_bytes": 3100000000,
      "tier": "regenerable",
      "status": "REMOVABLE",
      "reason": "clean, merged into origin/main",
      "last_activity": "2026-07-12T18:04:11Z",
      "details": { "branch": "feat/cost-analytics", "unpushed": 0, "changed": 0, "untracked": 0, "artifact_bytes": 3000000000, "...": "..." },
      "cleanup": { "action": "command", "command": ["git", "-C", "/Users/me/code/app", "worktree", "remove", "/Users/me/code/app-worktrees/marinating-stream"] }
    }
  ],
  "stale_metadata": [],
  "skipped": { "permission_denied": 0, "other_errors": 0, "missing_roots": [] }
}
```

- Sizes are allocated bytes on disk (like `du`), with hard links counted once. APFS clones may be over-counted.
- `summary.reclaimable_bytes` counts `REMOVABLE` findings only: space you can get back now with no risk.
- `summary.by_tier` and `summary.by_category` sum every dormant (non-`ACTIVE`) finding.
- `cleanup` is `null` for anything that isn't `REMOVABLE`. Otherwise `action` says how: `"command"` runs `command` (the tool's own cleanup, e.g. `git worktree remove`); `"trash"` moves `paths` to the Trash (artifact folders).
- `lysosome scan --json` includes every finding from every section. Artifact findings have `category: "artifacts"`, `kind` set to the folder name (`node_modules`, `target`, ...), and `details` with `project`, `project_kind`, `idle_days` and `relative_path`:

```json
{
  "id": "node_modules:/Users/me/code/augie/node_modules",
  "category": "artifacts",
  "kind": "node_modules",
  "path": "/Users/me/code/augie/node_modules",
  "size_bytes": 1800000000,
  "tier": "regenerable_expensive",
  "status": "REMOVABLE",
  "reason": "git-ignored; project idle 467 days",
  "last_activity": "2025-06-30T17:12:40Z",
  "details": { "project": "/Users/me/code/augie", "project_kind": "repo", "idle_days": 467, "relative_path": "node_modules" },
  "cleanup": { "action": "trash", "paths": ["/Users/me/code/augie/node_modules"] }
}
```

## Safety rules

These are non-negotiable. Breaking any of them is a release-blocking bug.

1. **Scanning never modifies anything.** No writes, no index refresh, no lock files. Every git call uses `git --no-optional-locks`. A test snapshots every file's mtime and hash before and after a scan.
2. **Timestamps are read before git runs**, so git can never skew "last used".
3. **Never remove or suggest removing a worktree** that has uncommitted changes or untracked files, is locked, or has commits that are neither merged into the default branch nor pushed. (A squash merge counts as merged only when `gh` shows a PR merged into the default branch whose head contains `HEAD`, re-verified right before removal.) A worktree with a running agent session in it is never removed.
4. **A folder only counts as an artifact if git ignores it** (`git check-ignore`). Tracked source is never called junk.
5. **Deletion goes to the Trash by default**, uses each tool's own cleanup command (`git worktree remove`, `docker builder prune`, `brew cleanup`, ...), defaults to dry-run, and re-checks every item right before acting (see [Clean up safely](#clean-up-safely)).
6. **Symlinks are never followed** during walks or size calculations.
7. **When unsure, `REVIEW`**, never `REMOVABLE`.

## FAQ

**Does it delete anything?**
Only when you ask. `lysosome scan`, `worktrees` and `caches` never change anything on disk (a test checks every file's mtime and hash before and after a scan). `lysosome clean` is a dry run unless you pass `--yes` or answer `y` at its prompt, and even then it only removes `REMOVABLE` items (the one exception you opt into is `--strip-artifacts`, which moves git-ignored build folders out of worktrees, `REVIEW` ones and `ACTIVE` ones idle a day with no agent session included, while keeping the worktrees): worktrees go through `git worktree remove` (never `--force`), caches through the tool's own cleanup command, and folders to the Trash unless you add `--permanent`. Every action is logged (see [Clean up safely](#clean-up-safely)).

**Is my data sent anywhere?**
Not unless you turn it on. Out of the box there is no telemetry and no analytics, and lysosome has no network code of its own; it never phones home or checks for updates. Everything stays on your machine. To answer "where is your cache?" it runs the developer tools you already have (`git`, `brew`, `npm`, `docker`, `xcrun`...) locally, with their auto-updates and downloads switched off, and it never runs `git fetch`. The one exception is opt-out and read-only: if the GitHub CLI (`gh`) is installed and already signed in, lysosome runs `gh pr list --state merged --head <branch>` for worktrees that look unpushed, to spot branches that were squash-merged, and `gh pr list --state open --head <branch>` for clean, pushed worktrees younger than `--days`, to see whether a PR is still open (see [Squash merges](#what-the-statuses-mean)). Only the repository name and branch name go to GitHub, through your own `gh`; nothing else leaves your machine. Turn it off with `--no-gh` or `--offline`. During `clean --yes`, the cleanup commands it runs are the tools' own (`brew cleanup`, `pnpm store prune`...), so they behave as they would if you ran them yourself.

**What does `lysosome telemetry on` send?**
Nothing is sent until you run `lysosome telemetry on` yourself. It is off by default, lysosome never asks you to turn it on, and no agent or MCP tool call can turn it on. When it's on, `lysosome mcp` (and nothing else) sends anonymous usage events, so we can see which agents use lysosome and which tools they call. Each event holds only: the event name (`mcp_session_start`, `mcp_tool_called`), the tool name, whether a `clean` was a dry run or confirmed, whether the call failed, how many items the result held bucketed as 0 / 1-10 / 11+, the MCP client's name and version (for example `claude-code 2.1.0`), the lysosome version, the OS family, and a random install id (`lysosome telemetry reset` makes a new one). It never sends paths, repository, branch, file or item names, sizes, user or host names, or anything from a tool's arguments, and lysosome.dev doesn't store IP addresses. Events are batched and handed to your system `curl` in the background with a 3-second timeout, so a tool call never waits on them or fails because of them. `lysosome telemetry status` shows whether it's on and why; `lysosome telemetry off`, `lysosome mcp --offline`, `LYSOSOME_TELEMETRY=0` or `DO_NOT_TRACK=1` turn it off. Full list: `lysosome telemetry --help` and [lysosome.dev/privacy](https://lysosome.dev/privacy).

**How does it know a worktree's commits are pushed?**
From your local remote-tracking refs, since it never fetches. Run `git fetch` in a repo first if you want the freshest answer; until then a recently pushed branch may show as `REVIEW`, never the other way round.

**Can I undo a cleanup?**
Folders moved to the Trash can be put back from the Trash. Worktrees removed with `git worktree remove` keep their branch, so `git worktree add <path> <branch>` brings one back (without `--permanent`, ignored files that weren't build output, like `.env`, were moved to the Trash first; with `--permanent` they are deleted). Cache cleanup commands and `--permanent` can't be undone, which is why they only apply to `REMOVABLE` items and never run without `--yes`.

## Development

```bash
cargo build
cargo test --workspace        # needs git; the prototype parity test also uses python3
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
```

- `crates/lysosome-core`: discovery, analysis, sizing and classification. Returns data and never prints.
- `crates/lysosome-cli`: the `lysosome` binary (arguments, table/JSON output, progress).
- `tests/fixtures/make_worktrees.sh`: builds a throwaway tree of worktrees in every state (isolated `HOME` / `GIT_CONFIG_GLOBAL`).
- `tests/fixtures/make_projects.sh`: old and fresh repos with ignored and tracked artifact folders, symlinks and worktrees for `lysosome scan`.
- New scanners implement `lysosome_core::detector::Detector` and are registered in `lysosome_core::detectors::all_detectors()`; `scan` renders any category without CLI changes.
- `reference/wtscan.py`: the Python prototype the Rust port must agree with.
- [docs/SPEC.md](docs/SPEC.md): the product spec, milestones and safety rules.

See [CONTRIBUTING.md](CONTRIBUTING.md) for the full workflow and how releases are cut, [SECURITY.md](SECURITY.md) to report a vulnerability, and [CHANGELOG.md](CHANGELOG.md) for what changed.

## License

MIT
