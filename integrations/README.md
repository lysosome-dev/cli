# Integrations

Ready-to-paste recipes that wire lysosome into how you already work, so disk gets reclaimed as you go. Each one takes about two minutes to install. They're MIT licensed like the rest of the repo.

| Recipe | What it does | Platforms |
|---|---|---|
| [`claude-code/`](claude-code/) | Claude Code plugin: reports what sessions leave behind, `/lysosome:status`, `/lysosome:tidy`, optional auto-tidy on session end | macOS, Linux |
| [`claude-directory/`](claude-directory/) | Skills-only edition of the plugin, for Anthropic's plugin directory: no hooks or scripts | macOS, Linux |
| [`claude-code-hook/`](claude-code-hook/) | One `SessionEnd` hook, no plugin: removes the session's worktree when its PR is merged | macOS, Linux |
| [`scheduled/`](scheduled/) | launchd agent or systemd timer: cleans the safe tier hourly and warns when free space is low | macOS, Linux |
| [`mcp/`](mcp/) | MCP config for Claude Code, Claude Desktop, Cursor and Codex | any |

## The same rules everywhere

None of these recipes deletes anything itself. Each one calls `lysosome clean`, so every [safety rule](../README.md#safety-rules) applies:

- Only `REMOVABLE` items are cleaned, and each is re-checked right before acting.
- Dirty, untracked, locked or unpushed worktrees are never touched, nor are worktrees a live Claude Code session is still working in (from 0.5.1).
- Worktrees go through `git worktree remove` and the branch is kept. Everything else goes through the tool's own cleanup command or to the Trash.
- Every action is logged with an `actor` (`claude-code`, `claude-code-hook`, `scheduled`, `mcp`) so you can see who cleaned what.
