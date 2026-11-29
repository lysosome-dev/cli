#!/usr/bin/env bash
# lysosome recipe: when a Claude Code session ends inside a linked git
# worktree whose pull request is merged, remove that worktree.
#
# Wire it as a SessionEnd hook (see README.md). Claude Code passes the hook
# input as JSON on stdin: {"cwd": "...", "reason": "...", ...}.
#
# This script never deletes anything itself. It hands the worktree to
# `lysosome clean`, which re-checks it right before acting and keeps it if it
# is dirty, has untracked files, is locked, has unpushed or unmerged commits,
# or another live session is still working in it. The branch is kept.
#
# Settings (environment):
#   LYSOSOME_BIN          path to lysosome (default: first on PATH)
#   LYSOSOME_HOOK_WAIT    seconds to wait for the session to exit (default 120)
#   LYSOSOME_HOOK_LOG     log file (default ~/.local/state/lysosome/claude-code-hook.log)
#   LYSOSOME_HOOK_DRY_RUN=1  log what would happen, change nothing
#
# MIT License. https://github.com/lysosome-dev/cli
set -u

log_file="${LYSOSOME_HOOK_LOG:-${XDG_STATE_HOME:-$HOME/.local/state}/lysosome/claude-code-hook.log}"
mkdir -p "$(dirname "$log_file")" 2>/dev/null || true
log() { printf '%s %s\n' "$(date -u +%Y-%m-%dT%H:%M:%SZ)" "$*" >>"$log_file" 2>/dev/null || true; }

# Read the hook input; pull "cwd" and "reason" without needing jq.
input="$(cat 2>/dev/null || true)"
json_field() {
  printf '%s' "$input" | python3 -c 'import json,sys
try: print(json.load(sys.stdin).get(sys.argv[1]) or "")
except Exception: pass' "$1" 2>/dev/null
}
cwd="$(json_field cwd)"
reason="$(json_field reason)"
[ -n "$cwd" ] || cwd="$PWD"

# /clear and /resume keep the session going in the same folder.
case "$reason" in
  clear|resume) exit 0 ;;
esac

lysosome="${LYSOSOME_BIN:-$(command -v lysosome || true)}"
if [ -z "$lysosome" ] || [ ! -x "$lysosome" ]; then
  exit 0
fi
command -v git >/dev/null 2>&1 || exit 0

# Only linked worktrees: their git dir differs from the common git dir.
top="$(git --no-optional-locks -C "$cwd" rev-parse --show-toplevel 2>/dev/null)" || exit 0
git_dir="$(git --no-optional-locks -C "$top" rev-parse --path-format=absolute --git-dir 2>/dev/null)" || exit 0
common_dir="$(git --no-optional-locks -C "$top" rev-parse --path-format=absolute --git-common-dir 2>/dev/null)" || exit 0
[ "$git_dir" != "$common_dir" ] || exit 0
branch="$(git --no-optional-locks -C "$top" symbolic-ref --quiet --short HEAD 2>/dev/null)" || exit 0

# Is the branch's pull request merged? Without gh we can't tell: do nothing.
command -v gh >/dev/null 2>&1 || exit 0
state="$(cd "$top" && gh pr view "$branch" --json state --jq .state 2>/dev/null)" || exit 0
[ "$state" = "MERGED" ] || exit 0

wait_secs="${LYSOSOME_HOOK_WAIT:-120}"
# The Claude Code process: the nearest ancestor named claude (hooks may run
# under an intermediate shell), else our parent.
session_pid="$PPID"
p="$PPID"
for _ in 1 2 3 4 5; do
  [ -n "$p" ] && [ "$p" -gt 1 ] 2>/dev/null || break
  comm="$(ps -o comm= -p "$p" 2>/dev/null | sed 's/^ *//')"
  case "${comm##*/}" in
    claude*) session_pid="$p"; break ;;
  esac
  p="$(ps -o ppid= -p "$p" 2>/dev/null | tr -d ' ')"
done

# Return at once (SessionEnd hooks must be quick); finish in the background
# after the session process has exited, so it no longer works in the folder.
(
  # Never keep the folder we are about to remove as our working directory.
  cd / || exit 0
  waited=0
  while kill -0 "$session_pid" 2>/dev/null && [ "$waited" -lt "$wait_secs" ]; do
    sleep 1
    waited=$((waited + 1))
  done
  if kill -0 "$session_pid" 2>/dev/null; then
    log "skip $top: session $session_pid still running after ${wait_secs}s"
    exit 0
  fi
  # --days 0: "finished" means clean and merged, not "old".
  args=(clean "$top" --worktrees --days 0 --depth 1 --only "worktree:$top" --progress off --no-color)
  if [ "${LYSOSOME_HOOK_DRY_RUN:-0}" = "1" ]; then
    log "dry run $top (PR for $branch merged):"
    LYSOSOME_ACTOR=claude-code-hook "$lysosome" "${args[@]}" >>"$log_file" 2>&1 </dev/null
  else
    log "clean $top (PR for $branch merged)"
    LYSOSOME_ACTOR=claude-code-hook "$lysosome" "${args[@]}" --yes >>"$log_file" 2>&1 </dev/null
    log "exit $? for $top"
  fi
) </dev/null >/dev/null 2>&1 &
disown 2>/dev/null || true
exit 0
