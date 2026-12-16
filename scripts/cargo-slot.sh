#!/bin/sh
# Run `nice -n 10 cargo <args>` while holding one of two machine-wide slots,
# so parallel agents and worktrees never run more than 2 cargo jobs at once
# (see AGENTS.md, Gotchas). Usage: scripts/cargo-slot.sh test -j2 -- --test-threads=2
# Dev builds keep only line tables: full debug info made each worktree's
# target/ grow by tens of gigabytes.
export CARGO_PROFILE_DEV_DEBUG="${CARGO_PROFILE_DEV_DEBUG:-line-tables-only}"
locks="${TMPDIR:-/tmp}"
while :; do
  for i in 1 2; do
    exec 9>"$locks/praxis-cargo-slot-$i.lock"
    if flock -n 9; then
      nice -n 10 cargo "$@"
      exit $?
    fi
    exec 9>&-
  done
  sleep 5
done
