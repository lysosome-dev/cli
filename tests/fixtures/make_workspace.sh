#!/usr/bin/env bash
# Build a multi-repo workspace (a config-only root repo that git-ignores its
# sub-repos), where each workspace worktree holds one linked worktree per
# sub-repo, like `claude --worktree` with a per-sub-repo WorktreeCreate hook.
#
# Usage: make_workspace.sh <dest-dir>   (prints the absolute dest dir)
#
# Layout (everything back-dated to 2020, all branches merged into main):
#   code/ws                               root repo (ignores /cli/ and /.claude/worktrees/)
#   code/ws/cli                           sub-repo, its own remote
#   code/ws/.claude/worktrees/done        worktree of ws, REMOVABLE, holds:
#   code/ws/.claude/worktrees/done/cli      worktree of cli, REMOVABLE
#   code/ws/.claude/worktrees/busy        worktree of ws, REVIEW because it holds:
#   code/ws/.claude/worktrees/busy/cli      worktree of cli with an untracked file (REVIEW)
set -euo pipefail

if [ $# -ne 1 ]; then
  echo "usage: $0 <dest-dir>" >&2
  exit 2
fi
mkdir -p "$1"
DEST="$(cd "$1" && pwd -P)"

export HOME="$DEST/home"
export GIT_CONFIG_GLOBAL="$DEST/gitconfig"
export GIT_CONFIG_NOSYSTEM=1
mkdir -p "$HOME"
cat > "$GIT_CONFIG_GLOBAL" <<'CFG'
[user]
	name = Fixture
	email = fixture@example.com
[init]
	defaultBranch = main
[commit]
	gpgsign = false
CFG

OLD_ISO="2020-01-01T12:00:00+0000"
OLD_TOUCH="202001011200"
export GIT_AUTHOR_DATE="$OLD_ISO" GIT_COMMITTER_DATE="$OLD_ISO"

q() { "$@" >/dev/null 2>&1; }

repo() { # path remote-name
  q git init --bare "$DEST/$2.git"
  q git init "$1"
  printf '# %s\n' "$2" > "$1/README.md"
  git -C "$1" add README.md
  q git -C "$1" commit -m initial
  git -C "$1" remote add origin "$DEST/$2.git"
  q git -C "$1" push -u origin main
  q git -C "$1" remote set-head origin main
}

WS="$DEST/code/ws"
mkdir -p "$DEST/code"
repo "$WS" ws
printf '/cli/\n/.claude/worktrees/\n' > "$WS/.gitignore"
git -C "$WS" add .gitignore
q git -C "$WS" commit -m ignore
q git -C "$WS" push origin main
repo "$WS/cli" cli

for name in done busy; do
  q git -C "$WS" worktree add -b "$name" "$WS/.claude/worktrees/$name"
  q git -C "$WS/cli" worktree add -b "$name" "$WS/.claude/worktrees/$name/cli"
done
printf 'wip\n' > "$WS/.claude/worktrees/busy/cli/notes.txt"

# Records are named after the folder (`cli`, `cli1`), so back-date them all.
for r in "$WS" "$WS/cli"; do
  for gd in "$r"/.git/worktrees/*; do
    for f in index HEAD logs/HEAD; do
      [ -e "$gd/$f" ] && touch -t "$OLD_TOUCH" "$gd/$f"
    done
  done
done

echo "$DEST"
