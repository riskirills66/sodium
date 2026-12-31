# Operations

How the running system is installed, released, rolled back and recovered. Facts that can go stale
carry the date they were recorded. Read this page before anything that deletes files, changes a
database, or touches production.

## Layout

Single Rust binary from `src/main.rs`; build output in `target/` (ignored). The only local loop
state is untracked `.agents/live/` (claims) and uncommitted `.env` (memory config). `target/` is
safe to delete (`cargo clean`).

## Deploying

No deploy target yet; releases are the binary `target/release/termina` (`termina.exe` on Windows)
from `cargo build --release`.

1. Run `bash scripts/check_gate.sh` on the exact commit being deployed.
2. Build: `cargo build --release`.
3. Smoke-test: run `./target/release/termina` (Windows: `target/release/termina.exe`) — expected
   output `Hello, world!` until subcommands land.

## Rollback

Keep the previous release binary; restore it by copying it back. No persistent state, so nothing
else to restore.

## Backups

None needed — no data files or databases yet.

## Destructive commands

`cargo clean` deletes `target/` only. Anything touching `memory/`, `specs/` or committed sources is
a git revert, not a delete.

## Observability and smoke tests

No service; errors go to stderr via the process exit. Smoke test is the one-line run above.
