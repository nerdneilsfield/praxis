#!/bin/sh
# Run `nice -n 10 cargo <args>` while holding one of two machine-wide slots,
# so parallel agents and worktrees never run more than 2 cargo jobs at once
# (see AGENTS.md, Gotchas). Usage: scripts/cargo-slot.sh test -j2 -- --test-threads=2
# Dev builds keep only line tables: full debug info made each worktree's
# target/ grow by tens of gigabytes.
export CARGO_PROFILE_DEV_DEBUG="${CARGO_PROFILE_DEV_DEBUG:-line-tables-only}"
locks="${TMPDIR:-/tmp}"
# flock -o closes the lock fd before running cargo: a test daemon that outlives
# its test would otherwise inherit the fd and hold the slot forever.
while :; do
  for i in 1 2; do
    flock -n -o -E 75 "$locks/praxis-cargo-slot-$i.lock" nice -n 10 cargo "$@"
    status=$?
    [ "$status" -ne 75 ] && exit "$status"
  done
  sleep 5
done
