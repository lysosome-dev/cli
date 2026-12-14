---
name: tidy
description: Reclaim disk space from this repository's finished worktrees after showing a dry run and getting the user's confirmation. Use when the user asks to clean up worktrees left by coding agents.
---

Reclaim disk from this repository's finished worktrees with the lysosome CLI. Its safety rules decide what may go. Never delete anything another way, and never pass `--permanent`.

1. If `lysosome --version` fails or is older than 0.5.1, point to https://github.com/lysosome-dev/cli#install and stop. Don't install it yourself.
2. List the worktrees with `git worktree list --porcelain`. Leave out the main checkout and the worktree this session is running in. If none are left, say so and stop.
3. Do a dry run, which changes nothing: `lysosome clean <the other worktree paths> --worktrees --days 0 --depth 1 --no-gh --plan-token`.
4. Show the user each worktree in the plan, its size and the total. Removing a worktree keeps its branch.
5. Ask the user to confirm. Only after a clear yes, run `lysosome clean --plan <token> --yes`, which cleans exactly that plan and re-checks every item first.
6. Report what was freed, and anything lysosome skipped and why.
