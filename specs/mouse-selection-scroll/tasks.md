# Drag selection across scrollback — tasks

> Base: after protocol v16 mouse sub-cell offsets. Every task leaves `cargo fmt --check`, clippy and
> its named tests green.

## Lane A — protocol, daemon, GUI and docs

> Files: `crates/sodium-proto/src/lib.rs`, `crates/sodium-core/src/session.rs`, `crates/sodium-core/src/server.rs`, `crates/sodium-gui/src/selection.rs`, `crates/sodium-gui/src/chrome/windows.rs`, `docs/design-notes.md`, `docs/development.md`, `docs/operations.md`, `README.md`, `AGENTS.md`, `specs/sodium/design.md`, `Cargo.toml`, `Cargo.lock`, `crates/sodium-proto/Cargo.toml`, `crates/sodium-core/Cargo.toml`, `crates/sodium-ghostty-sys/Cargo.toml`, `crates/sodium-gui/Cargo.toml`, `crates/sodium-tui/Cargo.toml`, `crates/sodium-cli/Cargo.toml`

### T1.1 — Add pane views and selection copy protocol/daemon paths

- Requirement: R1, R2, R3, R4
- Files: `crates/sodium-proto/src/lib.rs`, `crates/sodium-core/src/session.rs`, `crates/sodium-core/src/server.rs`
- Depends on: none
- Verify: `cargo test -p sodium-proto roundtrips_every_message && cargo test -p sodium-core selection_text && cargo test -p sodium-core server_copy_selection` → all pass
- Notes: tags 38 `CopySelection` and 39 `PaneViews`; `Session::pane_views` reads composed pane snapshots; `Session::selection_text` spans `snapshot_row_range` with per-line trim; `CopySelection` replies `Yanked` and is not viewer activity.

### T1.2 — Anchor drag selection in scrollback and extend on wheel

- Requirement: R1, R2, R3, R4
- Files: `crates/sodium-gui/src/selection.rs`, `crates/sodium-gui/src/chrome/windows.rs`
- Depends on: T1.1
- Verify: `cargo test -p sodium-gui selection` → selection, scroll and range tests pass
- Notes: absolute line endpoints, `PaneViews` lookup/damage, wheel clamped delta and optimistic top, pane-relative `CopySelection` request; app mouse reporting/Shift paths unchanged.

### T1.3 — Bump version, update docs and run the gate

- Requirement: R1, R2, R3, R4
- Files: `docs/design-notes.md`, `docs/development.md`, `docs/operations.md`, `README.md`, `AGENTS.md`, `specs/sodium/design.md`, `Cargo.toml`, `Cargo.lock`, `crates/sodium-proto/Cargo.toml`, `crates/sodium-core/Cargo.toml`, `crates/sodium-ghostty-sys/Cargo.toml`, `crates/sodium-gui/Cargo.toml`, `crates/sodium-tui/Cargo.toml`, `crates/sodium-cli/Cargo.toml`
- Depends on: T1.2
- Verify: `bash scripts/check_gate.sh` → `all checks passed`; `python .agents/skills/specs/references/spec-check.py specs/mouse-selection-scroll` → `ok`
- Notes: workspace version 0.5.0, protocol v17; document scroll-drag selection and server-backed copy range; keep base spec current version reference accurate.

## Execution log

- 2027-01-02 — Implemented absolute-line drag selection with `PaneViews`/`CopySelection`
  (protocol v17), wheel-drag extension, daemon-backed full-range extraction via `Yanked`, GUI
  highlight/damage updates, tests, docs and version 0.5.0.
