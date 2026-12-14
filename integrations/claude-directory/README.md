# lysosome for the Claude plugin directory

A skills-only edition of the [Claude Code plugin](../claude-code/), for Anthropic's plugin directory. It has no hooks or scripts, so it does nothing until you ask.

| Skill | What it does |
|---|---|
| `/lysosome:status` | Shows this repository's worktrees, their size and what is safe to reclaim. Read-only. |
| `/lysosome:tidy` | Shows a dry run, then cleans exactly that plan after you confirm. |

**What leaves your machine:** nothing. Both skills run lysosome with `--no-gh`, so it doesn't ask GitHub whether a branch's pull request was merged, and nothing is ever sent to lysosome.dev. Without that check, a worktree whose branch was squash-merged on GitHub shows as `REVIEW` and is kept. The [full plugin](../claude-code/) and the CLI on its own do that check through your own `gh` login.

It needs the [lysosome CLI](https://github.com/lysosome-dev/cli#install) 0.5.1 or later on your `PATH`. For reports when a session starts and optional auto-tidy, install the [full plugin](../claude-code/) instead. Both are named `lysosome`, so use one.
