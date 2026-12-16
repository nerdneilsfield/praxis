#!/bin/sh
# Run `nice -n 10 cargo <args>` while holding the one machine-wide slot, inside
# a systemd user scope capped at 6 GB with no swap, so a runaway build is killed
# alone instead of the kernel killing user services (see AGENTS.md, Gotchas).
# When cargo exits, every process left in the scope is killed: test daemons
# that outlive their test once piled up to over 100 processes and ~12 GB.
# Usage: scripts/cargo-slot.sh test -j2 -- --test-threads=2
# Dev builds keep only line tables: full debug info made each worktree's
# target/ grow by tens of gigabytes.
export CARGO_PROFILE_DEV_DEBUG="${CARGO_PROFILE_DEV_DEBUG:-line-tables-only}"
# sccache shares compiled dependencies between worktrees. Its server runs the
# compilers, so it must start inside the scope: a port of its own keeps cargo
# from reaching a server started elsewhere, and the cleanup below stops it.
export RUSTC_WRAPPER="${RUSTC_WRAPPER-sccache}"
export SCCACHE_SERVER_PORT="${SCCACHE_SERVER_PORT:-4227}"
# flock -o closes the lock fd before running cargo: a test daemon that outlives
# its test would otherwise inherit the fd and hold the slot forever.
exec flock -o "${TMPDIR:-/tmp}/praxis-cargo-slot.lock" \
  systemd-run --user --scope -q -p MemoryMax=6G -p MemorySwapMax=0 \
  sh -c '
    nice -n 10 cargo "$@"
    status=$?
    cgroup=/sys/fs/cgroup$(cut -d: -f3 /proc/self/cgroup)
    echo "cargo-slot: peak memory $(($(cat "$cgroup/memory.peak") / 1048576)) MiB" >&2
    for pid in $(cat "$cgroup/cgroup.procs"); do [ "$pid" = $$ ] || kill -9 "$pid" 2>/dev/null; done
    exit $status
  ' sh "$@"
