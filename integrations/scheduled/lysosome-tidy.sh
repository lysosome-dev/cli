#!/usr/bin/env bash
# lysosome recipe: clean the safe tier, then warn when free disk is low.
# Run it from launchd (macOS) or a systemd user timer (Linux); see README.md.
#
# What it cleans: `lysosome clean --tier regenerable --yes`, i.e. only
# REMOVABLE items that are cheap to rebuild: caches (with each tool's own
# cleanup command), Xcode DerivedData, and clean, merged-or-pushed dormant
# worktrees under LYSOSOME_ROOTS. Never REVIEW items, never node_modules or
# AI models (that's tier regenerable_expensive), and files go to the Trash.
#
# Settings (environment):
#   LYSOSOME_BIN          path to lysosome (default: first on PATH)
#   LYSOSOME_ROOTS        colon-separated folders to scan for worktrees and
#                         projects (default: $HOME; narrower is faster)
#   LYSOSOME_DAYS         idle days before a worktree counts as dormant (default 30)
#   LYSOSOME_MIN_FREE_GB  warn when free space is below this (default 20)
#   LYSOSOME_TIDY_DRY_RUN=1  show the plan, change nothing
#
# MIT License. https://github.com/lysosome-dev/cli
set -u

log() { printf '%s %s\n' "$(date -u +%Y-%m-%dT%H:%M:%SZ)" "$*"; }

lysosome="${LYSOSOME_BIN:-$(command -v lysosome || true)}"
if [ -z "$lysosome" ] || [ ! -x "$lysosome" ]; then
  log "lysosome not found (set LYSOSOME_BIN or PATH)"
  exit 1
fi

roots=()
IFS=':' read -r -a roots <<<"${LYSOSOME_ROOTS:-$HOME}"
days="${LYSOSOME_DAYS:-30}"
min_free_gb="${LYSOSOME_MIN_FREE_GB:-20}"

args=(clean "${roots[@]}" --tier regenerable --days "$days" --progress off --no-color)
if [ "${LYSOSOME_TIDY_DRY_RUN:-0}" = "1" ]; then
  log "dry run: $lysosome ${args[*]}"
else
  args+=(--yes)
  log "run: $lysosome ${args[*]}"
fi
LYSOSOME_ACTOR="${LYSOSOME_ACTOR:-scheduled}" "$lysosome" "${args[@]}" </dev/null
status=$?
# Exit 1 means at least one item failed; the rest were still cleaned.
log "lysosome exited $status"

# Free space on the home volume, in GB (POSIX df: 1024-byte blocks).
avail_kb="$(df -Pk "$HOME" 2>/dev/null | awk 'NR==2 {print $4}')"
if [ -n "$avail_kb" ]; then
  free_gb=$((avail_kb / 1024 / 1024))
  log "free: ${free_gb} GB (warn below ${min_free_gb} GB)"
  if [ "$free_gb" -lt "$min_free_gb" ]; then
    msg="Only ${free_gb} GB free. Run: lysosome clean -i"
    log "warning: $msg"
    if command -v osascript >/dev/null 2>&1; then
      osascript -e "display notification \"$msg\" with title \"lysosome: disk almost full\"" >/dev/null 2>&1 || true
    elif command -v notify-send >/dev/null 2>&1; then
      notify-send --urgency=critical "lysosome: disk almost full" "$msg" >/dev/null 2>&1 || true
    fi
    command -v logger >/dev/null 2>&1 && logger -t lysosome "disk almost full: $msg"
  fi
fi
exit "$status"
