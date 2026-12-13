# Workspace undo

`praxis --session ID undo` undoes the newest completed ordinary turn that recorded workspace file changes. It prints every affected path, asks once, checks all paths again after confirmation, and changes nothing when stdin reaches EOF, the answer is not a plain yes, or a preflight check fails.

The command uses the session writer lock. When the daemon owns the session state directory, the request goes through the daemon, which marks the session as busy while the confirmation is pending. An ordinary `run` cannot overlap the undo. A later run can continue the same conversation after undo completes.

## Recorded changes

No workspace snapshot is taken at turn start. Praxis takes an in-memory baseline immediately before the first real `execute` call in an ordinary turn. A turn with no execute, and a turn whose only workspace scan is the configured project check, records no undo entry.

At successful turn completion, the baseline is compared with a second in-memory scan. Only paths whose file content, existence, or permission bits changed are written to `history.db`. The completed entry contains the before and after versions needed by undo, not a copy of the rest of the workspace. Temporary baselines are not persisted. A cancelled, failed, or incomplete turn cannot be selected by undo.

Undo restores an existing dirty file to its original bytes and permission bits, restores deleted files, and deletes files added by the turn. Each path is verified against the recorded after-state before confirmation and again after confirmation. If any path changed after the turn, including a permission or file-type change, the whole undo is refused before any path is restored.

## Limits and exclusions

Workspace snapshots never leave the configured workspace. They exclude the configured state directory, every `.git` path component, ignored files, symbolic links, hard-linked files, special files, and files larger than 1 MiB. A path excluded at either the baseline or turn end is not recorded, so a large file that becomes small, or an ignored file that later becomes visible, is not misclassified as a newly created file.

A scan is limited to 4,096 paths, 64 MiB of eligible baseline content, and 16 MiB of retained changed content. At most 16 completed turns are retained per session. Exceeding a limit disables undo evidence for that turn but does not fail the ordinary model turn. Files and directories that are not regular files are not restored, and empty parent directories created only to restore a deleted file may remain.

In a Git worktree, ignored paths are discovered with Git commands that receive workspace-relative paths and run without the user's global Git configuration. Parent directories are checked with `lstat` before content is opened. If an indexed path now passes through a symbolic link, it is marked excluded and is not read or restored through that link.

Undo changes workspace files only. It does not remove conversation events, models, checks, process log artifacts, or the turn from model context. It does not run `git reset`, `git stash`, or `git checkout`, and it never traverses the user's home directory as a workspace snapshot. Snapshots are disabled when the selected workspace is the home directory or filesystem root.
