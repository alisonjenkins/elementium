#!/usr/bin/env bash
# A merge queue for this repository, run from a systemd user timer on the desktop.
#
# GitHub's own merge queue is refused on repositories owned by a user, and its server-side
# merges land rebased commits unsigned. This script lands each PR as a fast-forward push of
# its own signed commits instead.
#
# Each run, oldest PR first, for every open PR whose base is main:
#   - skip drafts, PRs from forks, PRs by anyone but the repository owner (a bot's onboarding
#     PR must not land unreviewed) and PRs labelled `queue:hold`;
#   - wait until every check on the head commit has passed, and at least one has run: a head
#     with no checks never lands. Only the newest non-skipped run of each check counts, so a
#     run cancelled by a later one for the same commit does not block it;
#   - once a PR's light checks pass, label it `queue:ready` (at most $QUEUE_READY_MAX at a time),
#     which starts the full CI on a home runner. A PR lands only once that `full ci` check has
#     passed on its head: a skipped full run never counts;
#   - if main has moved, rebase the PR onto main, re-signing each commit, force-push it with a
#     lease and leave it for the next run, once its checks pass on the new head. A conflict
#     labels the PR `queue:conflict` and the PR is skipped until the label is removed;
#   - refuse fixup! / squash! / amend! commits and unsigned commits;
#   - push the head to main as a fast-forward, which GitHub records as the PR being merged;
#   - point the PRs stacked on that branch at main, then delete the branch once none is left
#     on it (deleting a PR's base branch closes the PR).
#
# Usage: merge-queue.sh [--dry-run]
#   QUEUE_WORKTREE  git checkout the script works in (default: the repository this script is in)
#   QUEUE_REMOTE    remote to fetch and push (default: origin)
#   QUEUE_BASE      branch the queue lands on (default: main)
#   QUEUE_READY_MAX how many PRs may hold `queue:ready` at once (default: 4, the home runner cap)
set -euo pipefail

dry_run=false
if [[ "${1:-}" == "--dry-run" ]]; then
    dry_run=true
elif [[ $# -ne 0 ]]; then
    echo "usage: $0 [--dry-run]" >&2
    exit 2
fi

worktree="${QUEUE_WORKTREE:-$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)}"
remote="${QUEUE_REMOTE:-origin}"
base="${QUEUE_BASE:-main}"
hold_label="queue:hold"
conflict_label="queue:conflict"
ready_label="queue:ready"
ready_max="${QUEUE_READY_MAX:-4}"
full_check="full ci"

log() { printf '%s merge-queue: %s\n' "$(date -u +%Y-%m-%dT%H:%M:%SZ)" "$*"; }

# Run a command that changes something, or only print it under --dry-run.
act() {
    if $dry_run; then
        log "dry-run: $*"
    else
        "$@"
    fi
}

cd "$worktree"

# One run at a time: a slow push must not overlap the next tick.
exec {lock}>"$(git rev-parse --git-common-dir)/merge-queue.lock"
if ! flock --nonblock "$lock"; then
    log "another run holds the lock; exiting"
    exit 0
fi

fetch() {
    git fetch --quiet --prune "$remote"
}

# Print the state of the checks on a commit: "none" when nothing has run, "pending" while any is
# still running, "failing" when any failed, "light" when every check passed but the full CI has
# not passed (it was skipped or has not run), and "ok" when everything, the full CI included,
# passed. Skipped runs are ignored, and of several runs of one check only the newest counts.
checks_state() {
    local sha="$1"
    # shellcheck disable=SC2016 # jq variables, not shell ones
    gh api "repos/{owner}/{repo}/commits/$sha/check-runs?per_page=100" \
        --jq '"'"$full_check"'" as $full
            | [.check_runs[] | select(.conclusion != "skipped")]
            | group_by(.name) | map(max_by(.id)) as $runs
            | if ($runs | length) == 0 then "none"
              elif any($runs[]; .status != "completed") then "pending"
              elif all($runs[]; .conclusion == "success" or .conclusion == "neutral") | not then "failing"
              elif any($runs[]; .name == $full and .conclusion == "success") then "ok"
              else "light" end'
}

# True when every commit in the range carries a signature.
all_signed() {
    local range="$1" sha
    for sha in $(git rev-list "$range"); do
        if ! git cat-file commit "$sha" | grep -q '^gpgsig'; then
            log "unsigned commit $sha in $range"
            return 1
        fi
    done
}

# True when no commit in the range is a fixup! / squash! / amend! commit.
no_fixups() {
    local range="$1" found
    found="$(git log --format='%h %s' "$range" | grep -E '^[0-9a-f]+ (fixup|squash|amend)! ' || true)"
    if [[ -n "$found" ]]; then
        log "fixup commits in $range: $found"
        return 1
    fi
}

# Rebase the PR's branch onto the base and push it with a lease. Returns non-zero on conflict.
rebase_pr() {
    local number="$1" branch="$2" head="$3"
    git checkout --quiet --detach "$head"
    if ! git rebase --quiet "$remote/$base"; then
        git rebase --abort
        log "PR #$number: rebase onto $base conflicts; labelling $conflict_label"
        act gh pr edit "$number" --add-label "$conflict_label"
        act gh pr comment "$number" --body "The merge queue could not rebase this branch onto \`$base\`: the rebase conflicts. Rebase it by hand and remove the \`$conflict_label\` label to queue it again."
        return 1
    fi
    log "PR #$number: rebased onto $base as $(git rev-parse --short HEAD); pushing"
    act git push --quiet --force-with-lease="refs/heads/$branch:$head" "$remote" "HEAD:refs/heads/$branch"
}

# Land one PR. Returns 0 when it landed, so the caller looks at the queue again.
try_pr() {
    local number="$1" branch="$2" head="$3" state
    local base_sha
    base_sha="$(git rev-parse "$remote/$base")"

    if [[ "$(git rev-parse "$remote/$branch" 2>/dev/null)" != "$head" ]]; then
        log "PR #$number: $remote/$branch is not at the PR's head $head yet; skipping"
        return 1
    fi

    if ! git merge-base --is-ancestor "$base_sha" "$head"; then
        if git log --merges --format=%h "$base_sha..$head" | grep -q .; then
            log "PR #$number: behind $base and holds merge commits, which a rebase would flatten; skipping"
            return 1
        fi
        rebase_pr "$number" "$branch" "$head" || true
        return 1
    fi

    if [[ "$base_sha" == "$head" ]]; then
        log "PR #$number: head is already on $base"
    else
        state="$(checks_state "$head")"
        if [[ "$state" == "light" ]]; then
            if ! has_label "$number" "$ready_label"; then
                if (( ready_count >= ready_max )); then
                    log "PR #$number: light checks pass; $ready_count PRs already hold $ready_label, waiting"
                else
                    log "PR #$number: light checks pass; labelling $ready_label to start the full CI"
                    act gh pr edit "$number" --add-label "$ready_label"
                    ready_count=$((ready_count + 1))
                fi
            else
                log "PR #$number: waiting for the full CI on $head"
            fi
            return 1
        fi
        if [[ "$state" != "ok" ]]; then
            log "PR #$number: checks $state on $head; waiting"
            return 1
        fi
        no_fixups "$base_sha..$head" || return 1
        all_signed "$base_sha..$head" || return 1

        log "PR #$number: landing $head on $base ($(git rev-list --count "$base_sha..$head") commits, checks $state)"
        act git push --quiet "$remote" "$head:refs/heads/$base"
    fi

    # Deleting a branch closes every open PR still based on it, so retarget the children first
    # and keep the branch while any of them has not moved.
    local child left
    for child in $(gh pr list --base "$branch" --state open --json number --jq '.[].number'); do
        log "PR #$child: base $branch landed; pointing it at $base"
        act gh pr edit "$child" --base "$base" || log "PR #$child: retarget to $base failed"
    done
    if ! $dry_run; then
        left="$(gh pr list --base "$branch" --state open --json number --jq '[.[].number] | join(" ")')"
        if [[ -n "$left" ]]; then
            log "PR #$number: keeping $branch, still the base of open PRs: $left"
            fetch
            return 0
        fi
    fi
    act git push --quiet "$remote" --delete "$branch"
    $dry_run && return 1
    fetch
    return 0
}

run_queue() {
    local landed=true number branch head
    while $landed; do
        landed=false
        while IFS=$'\t' read -r number branch head; do
            [[ -z "$number" ]] && continue
            if try_pr "$number" "$branch" "$head"; then
                landed=true
                break
            fi
        done < <(gh pr list --base "$base" --state open --limit 100 \
            --json number,headRefName,headRefOid,isDraft,labels,isCrossRepository,author \
            --jq "sort_by(.number) | .[]
                | select(.isDraft | not) | select(.isCrossRepository | not)
                | select(.author.login == \"$owner\")
                | select([.labels[].name] | index(\"$hold_label\") or index(\"$conflict_label\") | not)
                | [.number, .headRefName, .headRefOid] | @tsv")
    done
}

# True when the PR carries the label.
has_label() {
    local number="$1" label="$2"
    gh pr view "$number" --json labels --jq "[.labels[].name] | index(\"$label\") != null" | grep -qx true
}

fetch
owner="$(gh repo view --json owner --jq .owner.login)"
ready_count="$(gh pr list --base "$base" --state open --label "$ready_label" --limit 100 --json number --jq length)"
run_queue
