#!/bin/sh
# Serialize Cargo across worktrees without limiting its build parallelism.
# Usage: scripts/cargo-slot-macos.sh test -- --test-threads=2
exec /usr/bin/perl -MFcntl=:flock -e '
    $ENV{TMPDIR} ||= "/tmp";
    open my $lock, ">>", "$ENV{TMPDIR}/praxis-cargo-slot.lock" or die $!;
    flock $lock, LOCK_EX or die $!;
    system "nice", "-n", "10", "cargo", @ARGV;
    die $! if $? == -1;
    exit(($? & 127) ? 128 + ($? & 127) : $? >> 8);
' -- "$@"
