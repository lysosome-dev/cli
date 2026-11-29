# Claude Code hook: remove a session's worktree when its PR is merged

Agents make a git worktree per task. This hook removes the worktree when the session that worked in it ends and the branch's pull request is merged. It's one bash script and a few lines of settings, with no plugin.

Prefer a plugin? The [lysosome Claude Code plugin](../claude-code/) does the same with `auto_tidy=remove-merged`, and also reports what earlier sessions left behind.

## What it does

When a session ends (not on `/clear` or `/resume`), the script checks four things:

1. The session's folder is a linked git worktree (not your main checkout).
2. HEAD is on a branch.
3. `gh pr view <branch>` says the PR is `MERGED`. Without `gh`, it does nothing.
4. `lysosome` is installed. Without it, it does nothing.

Then it returns at once and, in the background, waits for the Claude Code process to exit. After that it runs:

```bash
lysosome clean <worktree> --worktrees --days 0 --depth 1 --only worktree:<worktree> --yes
```

The script never deletes anything itself. `lysosome clean` re-checks the worktree right before acting. It keeps the worktree if it's dirty, has untracked files, is locked, holds commits that aren't merged or pushed, or has another live Claude Code session working in it (that last check is in the release after 0.4.1). Removal is `git worktree remove` (never `--force`), and the branch is kept. Ignored files that aren't build output (`.env`, local databases) go to the Trash first.

## Install (2 minutes)

Requirements: the [lysosome CLI](../../README.md#install), `git`, `gh` (signed in: `gh auth status`), `python3`.

```bash
mkdir -p ~/.claude/hooks
curl -fsSL https://raw.githubusercontent.com/lysosome-dev/cli/main/integrations/claude-code-hook/tidy-merged-worktree.sh \
  -o ~/.claude/hooks/tidy-merged-worktree.sh
chmod +x ~/.claude/hooks/tidy-merged-worktree.sh
```

Then merge [`settings.json`](settings.json) into `~/.claude/settings.json` (all projects) or `.claude/settings.json` (one repo). If you have no hooks yet, the file's whole `hooks` block is what you need:

```json
{
  "hooks": {
    "SessionEnd": [
      { "hooks": [ { "type": "command", "command": "bash \"$HOME/.claude/hooks/tidy-merged-worktree.sh\" || true", "timeout": 10 } ] }
    ]
  }
}
```

## Verify

Try it without changing anything first:

```bash
export LYSOSOME_HOOK_DRY_RUN=1   # in the shell you start claude from
```

Start `claude` inside a worktree whose PR is merged, then exit. The log shows lysosome's dry run:

```bash
tail ~/.local/state/lysosome/claude-code-hook.log
```

Unset `LYSOSOME_HOOK_DRY_RUN` to let it act. Real cleanups also appear in lysosome's action log with `"actor": "claude-code-hook"` (`~/Library/Logs/lysosome/actions.log` on macOS, `~/.local/state/lysosome/actions.log` on Linux).

## Settings

| Variable | Default | Meaning |
|---|---|---|
| `LYSOSOME_BIN` | `lysosome` on `PATH` | Path to the CLI |
| `LYSOSOME_HOOK_WAIT` | `120` | Seconds to wait for the session to exit before giving up |
| `LYSOSOME_HOOK_LOG` | `~/.local/state/lysosome/claude-code-hook.log` | Where it logs |
| `LYSOSOME_HOOK_DRY_RUN` | unset | `1`: log the dry run, change nothing |

## Uninstall

Remove the `SessionEnd` entry from your settings, then `rm ~/.claude/hooks/tidy-merged-worktree.sh`.
