# MCP: let any agent scan and clean safely

`lysosome mcp` serves lysosome over the [Model Context Protocol](https://modelcontextprotocol.io) on stdio. Claude Code, Claude Desktop, Cursor, Codex and other MCP clients can then call `scan`, `worktrees`, `caches` and `clean` themselves. See the [main README](../../README.md#mcp-server-any-agent-can-scan-and-clean-safely) for the tools and their safety rules.

> `lysosome mcp` is in the release after 0.4.1. Check with `lysosome mcp --help`. Until it ships, install from `main`: `cargo install --locked --git https://github.com/lysosome-dev/cli lysosome`.

## Claude Code

```bash
claude mcp add lysosome -- lysosome mcp                 # this project
claude mcp add --scope user lysosome -- lysosome mcp    # every project
```

Verify: `claude mcp list` shows `lysosome: ... ✓ Connected`.
Uninstall: `claude mcp remove lysosome`.

## Claude Desktop

Apps started from the Dock don't see your shell's `PATH`, so use the full path that `command -v lysosome` prints (`/opt/homebrew/bin/lysosome` with Homebrew on Apple Silicon). Add this to `~/Library/Application Support/Claude/claude_desktop_config.json` (on Windows and Linux, open Settings → Developer → Edit Config):

```json
{
  "mcpServers": {
    "lysosome": { "command": "/opt/homebrew/bin/lysosome", "args": ["mcp"] }
  }
}
```

Restart Claude Desktop. Verify: ask "what is using my disk?" and it should call lysosome's `scan` tool.
Uninstall: delete the `lysosome` entry and restart.

## Cursor

Add this to `~/.cursor/mcp.json` (every project) or `.cursor/mcp.json` (one project):

```json
{
  "mcpServers": {
    "lysosome": { "command": "lysosome", "args": ["mcp"] }
  }
}
```

Verify: Settings → MCP lists `lysosome` with its four tools.
Uninstall: delete the entry.

## Codex

```bash
codex mcp add lysosome -- lysosome mcp
```

Or in `~/.codex/config.toml`:

```toml
[mcp_servers.lysosome]
command = "lysosome"
args = ["mcp"]
```

## Keep folders out

To keep folders out of every call (a backup drive, a huge monorepo), add `--skip`. The args become `["mcp", "--skip", "/Volumes/Backup"]`.

## Ready-made files

- [`claude-desktop.json`](claude-desktop.json)
- [`cursor.json`](cursor.json)
