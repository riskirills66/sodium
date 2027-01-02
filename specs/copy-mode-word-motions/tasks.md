# Copy-mode word motions and terminal pause — tasks

> Base: working tree at protocol v14 (`copy-mode-yank` and `keyboard-scroll` implemented).
> Every task leaves `cargo fmt --check`, clippy and its named tests green.

## Lane A — word motions, pause and docs

> Files: `crates/sodium-proto/src/lib.rs`, `crates/sodium-core/src/copy_mode.rs`, `crates/sodium-core/src/terminal.rs`, `crates/sodium-core/src/session.rs`, `crates/sodium-core/src/server.rs`, `docs/design-notes.md`, `docs/operations.md`, `docs/development.md`, `README.md`, `AGENTS.md`, `Cargo.toml`, `Cargo.lock`, `crates/sodium-cli/Cargo.toml`, `crates/sodium-core/Cargo.toml`, `crates/sodium-ghostty-sys/Cargo.toml`, `crates/sodium-gui/Cargo.toml`, `crates/sodium-proto/Cargo.toml`, `crates/sodium-tui/Cargo.toml`, `TODO.md`

### T1.1 — Word motions through protocol, terminal reader and copy mode

- Requirement: R1, R2
- Files: `crates/sodium-proto/src/lib.rs`, `crates/sodium-core/src/copy_mode.rs`, `crates/sodium-core/src/terminal.rs`, `crates/sodium-core/src/session.rs`
- Depends on: none
- Verify: `cargo test -p sodium-core copy_mode && cargo test -p sodium-proto copy_mode` → movement/config/roundtrip tests pass
- Notes: append `WordForward`/`WordBackward`/`WordEnd` values 21/22/23, bump `PROTOCOL_VERSION` to 15; add `snapshot_line`; `CopyMode::apply` takes a line lookup closure; wire `Session::copy_mode_action`.

### T1.2 — Pause pane output while copy mode is active

- Requirement: R3, R4
- Files: `crates/sodium-core/src/server.rs`
- Depends on: T1.1
- Verify: `cargo test -p sodium-core server_copy_mode` → existing ownership/yank tests and the new pause/resume test pass
- Notes: track the copy pane per attached viewer, skip `pump_available` for paused panes in `pump_all`, sync after message handling/refresh clear, wake on unpause and viewer removal; add a server test that output stays frozen in copy mode and appears after cancel.

### T1.3 — Docs and version bump

- Requirement: R1, R2, R3, R4
- Files: `docs/design-notes.md`, `docs/operations.md`, `docs/development.md`, `README.md`, `AGENTS.md`, `Cargo.toml`, `Cargo.lock`, `crates/sodium-cli/Cargo.toml`, `crates/sodium-core/Cargo.toml`, `crates/sodium-ghostty-sys/Cargo.toml`, `crates/sodium-gui/Cargo.toml`, `crates/sodium-proto/Cargo.toml`, `crates/sodium-tui/Cargo.toml`, `TODO.md`
- Depends on: T1.1, T1.2
- Verify: `python .agents/skills/specs/references/spec-check.py specs/copy-mode-word-motions` → `ok`; `bash scripts/check_gate.sh` → `all checks passed`
- Notes: document `w`/`e`/`b`, protocol v15, output pause, bump all crates 0.2.3 → 0.3.0 (feature), mark the TODO item done.

## Execution log

- 2027-01-02 — Word motions `w`/`e`/`b`, per-pane output pause in copy mode, protocol v15,
  docs and 0.3.0 version bump verified with copy-mode/proto/server tests.
