# Praxis v0.4.0 — rules for every worker

You are one of several workers implementing Praxis v0.4.0 features in parallel, each in its own git worktree of the repo (Rust coding agent; upstream checkout is the main checkout, but work ONLY in your own worktree). Other workers edit the same codebase at the same time; keep your diff to your feature so merges stay easy.

## Read first
- `AGENTS.md` in the repo root (project rules: Ponytail full — trace the real call path, pick the simplest design; no defensive programming, no over-engineering, no compatibility layers before release; reuse existing code and mature crates).
- `docs/design/SPEC.md` (philosophy: "More intelligence, less harness").
- The design doc(s) for the area you touch under `docs/design/` and `docs/cli-and-tui.md`, `docs/configuration.md`.

## Hard rules
- Do NOT run global searches over the filesystem or home directory (`find /`, `find ~`, `grep -r ~` etc.). Search only inside your worktree and, read-only, `<refs>/{jcode,prime-agent} (shallow clones of the reference projects)` (reference projects).
- Prefer mature open-source crates over hand-written code. Before using a crate API, confirm the current API with context7 (resolve-library-id then query-docs) — do not rely on memory. Only hand-write when no crate fits, and say why in your report.
- Cargo: this machine has 6 cores / 15 GB / no swap. Run every cargo command through `scripts/cargo-slot.sh` (it queues to max 2 machine-wide), always with `-j2`, tests with `-- --test-threads=2`. In a fresh worktree run `scripts/cargo-slot.sh build -j2` first so `target/debug/praxis` exists before running lib tests (otherwise sandbox tests hang). Run only the tests relevant to what you touched, plus `cargo fmt` and `scripts/cargo-slot.sh clippy -j2 --all-targets` on your changes at the end. Never run more than one cargo command at a time yourself.
- Do not kill processes you did not start. Do not read `~/.config/praxis`, shell history or secrets. Use temp state/config dirs (`--state-dir`, `--config`, `PRAXIS_STATE_DIR`) under `/tmp` for any manual run.
- Ask (in your final report) before deleting any pre-existing file; do not delete it yourself.
- Keep docs in sync: the repo documents every user-visible behavior in `README.md`, `docs/cli-and-tui.md`, `docs/configuration.md`, `docs/design/*.md` (Chinese prose). Update the relevant paragraphs in the same style; do not create new doc files or plan files.
- Tests: add only tests that earn their keep (a real behavior with an expected result that comes from outside the implementation). Prefer extending existing test files and fixtures (e.g. `tests/common`, the mock model server used by `tests/turn_smoke.rs` / `tests/responses.rs`).
- Commit locally in your worktree when your feature works: stage explicit paths only (never `git add -A`/`.`), Conventional Commits (`feat(scope): ...`), split code vs docs only if natural. End every commit message with the line:
  `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`
  Never push, merge, tag or release.
- If a design choice changes a public interface in a way not decided in your brief, pick the obvious option, document it, and list it in your report.

## Final report (Chinese, concise)
1. Commits (hash + subject) and the branch name.
2. What changed (files, public interfaces: Python API, RPC, config keys, slash commands, keys).
3. How you verified it: the exact commands you ran and their results; what you observed in a real run (not just a build).
4. What is NOT verified, and any open questions or deviations from the brief.
