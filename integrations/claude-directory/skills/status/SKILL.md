---
name: status
description: Show which worktrees in this repository hold disk space and what is safe to reclaim, without changing anything. Use when the user asks what coding agents left behind, why the disk is full, or which worktrees can go.
---

Report what this repository's worktrees are holding. Read-only: change nothing.

1. If `lysosome --version` fails, say the lysosome CLI is needed, point to https://github.com/lysosome-dev/cli#install and stop. Don't install it yourself.
2. List the worktrees with `git worktree list --porcelain`.
3. Run `lysosome worktrees <each worktree path> --json --depth 1 --days 0 --all --no-gh --progress off`.
4. Show a short table: branch, status, size, build output size and lysosome's reason. Total what is `REMOVABLE`.

`REVIEW` worktrees hold uncommitted, untracked or unpushed work and are never removed. `ACTIVE` ones are in use. If anything is `REMOVABLE`, suggest the tidy skill.
