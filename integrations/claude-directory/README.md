# lysosome for the Claude plugin directory

A skills-only edition of the [Claude Code plugin](../claude-code/), for Anthropic's plugin directory. It has no hooks or scripts, so it does nothing until you ask.

| Skill | What it does |
|---|---|
| `/lysosome:status` | Shows this repository's worktrees, their size and what is safe to reclaim. Read-only. |
| `/lysosome:tidy` | Shows a dry run, then cleans exactly that plan after you confirm. |

It needs the [lysosome CLI](https://github.com/lysosome-dev/cli#install) 0.5.1 or later on your `PATH`. For reports when a session starts and optional auto-tidy, install the [full plugin](../claude-code/) instead. Both are named `lysosome`, so use one.
