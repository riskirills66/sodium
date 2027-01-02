# Session-preserving update — tasks

> Base: current workspace HEAD.

## Lane A — host, frontend and installer

> Files: `crates/sodium-core/src/host.rs`, `crates/sodium-core/src/transport.rs`, `crates/sodium-core/src/lib.rs`, `crates/sodium-cli/src/bin/sodiumd.rs`, `crates/sodium-cli/src/client.rs`, `crates/sodium-cli/tests/lifecycle.rs`, `windows/sodium.iss`

### T1.1 — Stage and run the session host behind a public proxy
- Requirement: R1, R2, R3, R6
- Files: `crates/sodium-core/src/host.rs`, `crates/sodium-core/src/transport.rs`, `crates/sodium-core/src/lib.rs`, `crates/sodium-cli/src/bin/sodiumd.rs`
- Depends on: none
- Verify: `cargo check --workspace` → succeeds; `cargo test -p sodium-cli --test lifecycle sessions_survive_frontend_restart` → passes
- Notes: reuse `Server`, `Listener`, `connect` and `copy_bidirectional`; keep protocol v18; `--host` is internal.

### T1.2 — Make installed updates keep the daemon and mark auto-started frontends
- Requirement: R2, R4
- Files: `crates/sodium-cli/src/client.rs`, `windows/sodium.iss`
- Depends on: T1.1
- Verify: `cargo test -p sodium-cli --test lifecycle sessions_survive_frontend_restart` → passes; `bun run build` → creates `dist/sodium-0.7.0-windows-x86_64-setup.exe`
- Notes: `daemon_program` prefers `sodiumd-<version>`; installer excludes `sodiumd.exe` from the wildcard and installs `sodiumd-{#AppVersion}.exe`.

### T1.3 — Cover session survival across frontend restart
- Requirement: R1, R2, R3, R6
- Files: `crates/sodium-cli/tests/lifecycle.rs`
- Depends on: T1.1
- Verify: `cargo test -p sodium-cli --test lifecycle` → all 4 tests pass
- Notes: assert session list, pane PID, and captured pane output survive killing/restarting the frontend.

### T1.4 — Document and version the update path
- Requirement: R1, R2, R3, R4, R5, R6
- Files: `README.md`, `docs/operations.md`, `docs/design-notes.md`, `docs/development.md`, `AGENTS.md`, `crates/sodium-cli/Cargo.toml`, `crates/sodium-core/Cargo.toml`, `crates/sodium-ghostty-sys/Cargo.toml`, `crates/sodium-gui/Cargo.toml`, `crates/sodium-proto/Cargo.toml`, `crates/sodium-tui/Cargo.toml`, `Cargo.lock`, `specs/session-preserving-update/requirements.md`, `specs/session-preserving-update/design.md`, `specs/session-preserving-update/tasks.md`, `specs/sodium/requirements.md`, `specs/sodium/design.md`, `specs/windows-installer/requirements.md`, `specs/windows-installer/design.md`
- Depends on: T1.1, T1.2, T1.3
- Verify: `python .agents/skills/specs/references/spec-check.py specs/session-preserving-update` → `ok`; `cargo fmt --check` → exits 0
- Notes: bump workspace to 0.7.0; keep protocol v18; state the old-host-drains limitation in docs.
