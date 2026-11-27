#!/usr/bin/env bash
# Remove git worktrees whose work is already merged, with their build cache
# (target/). With --keep-worktree, delete only target/ and keep the worktree.
#
# A worktree is cleaned only when all of these hold:
#   - it is not the main checkout, not locked, and not protected;
#   - HEAD is an ancestor of the base branch (its commits are merged);
#   - `git status` shows no changes (untracked files count as changes);
#   - nothing under target/ or the worktree's git admin dir was written in the
#     last CLEAN_IDLE_MIN minutes, so a running build, or a worktree created
#     moments ago that has no commits yet, is left alone.
#
# Usage: clean-merged-worktrees.sh [--base <branch>] [--keep-worktree] [--dry-run]
# Env:   CLEAN_PROTECT  space-separated worktree dir names or branches to skip
#        CLEAN_IDLE_MIN minutes target/ must be idle (default 60)
set -euo pipefail

base=""
remove_worktree=true
dry_run=false
while [ $# -gt 0 ]; do
  case "$1" in
    --base) base=$2; shift 2 ;;
    --keep-worktree) remove_worktree=false; shift ;;
    --dry-run) dry_run=true; shift ;;
    *) echo "unknown argument: $1" >&2; exit 2 ;;
  esac
done

main=$(git rev-parse --path-format=absolute --git-common-dir | xargs dirname)
[ -n "$base" ] || base=$(git -C "$main" branch --show-current)
protect=" ${CLEAN_PROTECT:-009-0b-mutants mut-confirm} "
idle_min=${CLEAN_IDLE_MIN:-60}

freed_kib=0
cleaned=0

clean_one() {
  local wt=$1 head=$2 branch=$3 locked=$4
  local name=${wt##*/}
  [ "$wt" = "$main" ] && return
  if [ "$locked" = true ]; then echo "skip (locked): $wt"; return; fi
  if [[ $protect == *" $name "* || ( -n $branch && $protect == *" $branch "* ) ]]; then
    echo "skip (protected): $wt"; return
  fi
  if [ ! -d "$wt" ]; then echo "skip (missing dir): $wt"; return; fi
  if ! git -C "$main" merge-base --is-ancestor "$head" "$base"; then
    echo "skip (not merged into $base): $wt"; return
  fi
  if [ -n "$(git -C "$wt" status --porcelain)" ]; then
    echo "skip (uncommitted changes): $wt"; return
  fi
  if [ -d "$wt/target" ] && [ -n "$(find "$wt/target" -newermt "-$idle_min minutes" -print -quit)" ]; then
    echo "skip (target/ written in the last $idle_min min): $wt"; return
  fi
  local admin
  admin=$(git -C "$wt" rev-parse --absolute-git-dir)
  # HEAD and its reflog change on create, commit and checkout; the index also changes on
  # `git status`, which this script runs, so it is not a sign of use.
  if [ -n "$(find "$admin/HEAD" "$admin/logs/HEAD" -newermt "-$idle_min minutes" -print -quit 2>/dev/null)" ]; then
    echo "skip (git state changed in the last $idle_min min): $wt"; return
  fi

  [ -d "$wt/target" ] || $remove_worktree || return 0
  local kib=0
  if $remove_worktree; then
    kib=$(du -sk "$wt" | cut -f1)
  elif [ -d "$wt/target" ]; then
    kib=$(du -sk "$wt/target" | cut -f1)
  fi
  if $dry_run; then
    echo "would clean ($((kib / 1024)) MiB): $wt"
  else
    rm -rf -- "$wt/target"
    if $remove_worktree; then
      git -C "$main" worktree remove -- "$wt" || echo "worktree remove failed: $wt"
    fi
    echo "cleaned ($((kib / 1024)) MiB): $wt"
  fi
  freed_kib=$((freed_kib + kib))
  cleaned=$((cleaned + 1))
}

wt="" head="" branch="" locked=false
while IFS= read -r line; do
  case "$line" in
    "worktree "*) wt=${line#worktree }; head="" branch="" locked=false ;;
    "HEAD "*) head=${line#HEAD } ;;
    "branch "*) branch=${line#branch refs/heads/} ;;
    locked*) locked=true ;;
    "") [ -n "$wt" ] && clean_one "$wt" "$head" "$branch" "$locked"; wt="" ;;
  esac
done < <(git -C "$main" worktree list --porcelain; echo)

if $remove_worktree && ! $dry_run; then
  git -C "$main" worktree prune
fi
echo "$cleaned worktree(s), $((freed_kib / 1024)) MiB $($dry_run && echo 'would be ')freed"
