#!/bin/bash
# Moves a branch to the renamed crates. Usage, in a checkout of siliconcraft, in the shell of the flake (rustfmt):
#   move-branch.sh BRANCH OLD NEW
# OLD: the last commit of main before the rename. NEW: the commit of the rename on main.
# BRANCH must be committed and based on OLD (rebase it first). It stays as it is; the result is the branch
# BRANCH-moved on NEW, with the same commits under the new names, in the worktree ../moved-BRANCH.
set -e
B=$1; O=$2; N=$3; K=$(cd "$(dirname "$0")" && pwd); T=$(mktemp -d)
git merge-base --is-ancestor "$O" "$B" || { echo "rebase $B onto $O first"; exit 1; }
tree() { git worktree add -q --detach "$T/w" "$1"; (cd "$T/w" && python3 -I "$K/rename-crates.py" >/dev/null); git -C "$T/w" write-tree; git worktree remove --force "$T/w"; }
P=$(git commit-tree "$(tree "$O")" -p "$O" -m base); F=$P
for c in $(git rev-list --reverse "$O..$B"); do
  P=$(git log -1 --format=%B "$c" | GIT_AUTHOR_NAME="$(git log -1 --format=%an "$c")" GIT_AUTHOR_EMAIL="$(git log -1 --format=%ae "$c")" GIT_AUTHOR_DATE="$(git log -1 --format=%aI "$c")" git commit-tree "$(tree "$c")" -p "$P")
done
W=$(git rev-parse --show-toplevel)/../moved-$(echo "$B" | tr / -)
git worktree add -q -b "$B-moved" "$W" "$N"; cd "$W"
git cherry-pick "$F..$P" || { echo "conflicts, resolve them in $W and run git cherry-pick --continue:"; git diff --name-only --diff-filter=U; exit 1; }
echo "done: $B-moved in $W; refresh Cargo.lock with: cargo metadata --offline >/dev/null"
