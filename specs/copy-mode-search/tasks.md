# Copy-mode search — tasks

> Base: working tree at 0.7.0, protocol v18 (`copy-mode` + yank implemented).

## Lane A — copy-mode `/` search

> Files: `crates/sodium-proto/src/lib.rs`, `crates/sodium-core/src/copy_mode.rs`, `crates/sodium-core/src/session.rs`, `crates/sodium-core/src/server.rs`, `crates/sodium-tui/src/client.rs`, `crates/sodium-gui/src/chrome/windows.rs`, `docs/design-notes.md`, `docs/operations.md`, `docs/development.md`, `README.md`, `AGENTS.md`, `Cargo.lock`, `crates/sodium-cli/Cargo.toml`, `crates/sodium-core/Cargo.toml`, `crates/sodium-ghostty-sys/Cargo.toml`, `crates/sodium-gui/Cargo.toml`, `crates/sodium-proto/Cargo.toml`, `crates/sodium-tui/Cargo.toml`

### T1.1 — Add protocol roles and copy-mode matcher
- Requirement: R2, R3
- Files: `crates/sodium-proto/src/lib.rs`, `crates/sodium-core/src/copy_mode.rs`, `crates/sodium-core/src/session.rs`
- Depends on: none
- Verify: `cargo test -p sodium-proto copy_mode_actions_roundtrip` and `cargo test -p sodium-core copy_mode_search` → pass, protocol roundtrip covers the new message/actions
- Notes: append `SearchNext`/`SearchPrevious` as values 24/25 and `Message::CopyModeSearch` as tag 40; bump `PROTOCOL_VERSION` to 19. `CopyMode::search` wraps forward; `n`/`N` reuse stored query; tests cover wrap, backward, no-match, overlapping and wide cells.

### T1.2 — Wire server and client prompts
- Requirement: R1, R2, R3, R4, R5, R6
- Files: `crates/sodium-core/src/server.rs`, `crates/sodium-tui/src/client.rs`, `crates/sodium-gui/src/chrome/windows.rs`
- Depends on: T1.1
- Verify: `cargo test -p sodium-core server_copy_mode_search` and `cargo test -p sodium-tui copy_mode_search_prompt` → pass
- Notes: allow `CopyModeSearch` while copy mode is active, ignore empty/long queries with a status notice, reply `CommandResult` on found/not-found, and keep pane pausing/viewer isolation. Both clients reuse their status-row prompt with `/` prefix; GUI checks the prompt before swallowing copy-mode WM_CHAR; TUI flushes lone ESC after a 50ms Alt wait so Escape cancels the prompt.

### T1.3 — Document, bump and gate
- Requirement: R1, R2, R3, R4, R5, R6
- Files: `docs/design-notes.md`, `docs/operations.md`, `docs/development.md`, `README.md`, `AGENTS.md`, `Cargo.lock`, `crates/sodium-cli/Cargo.toml`, `crates/sodium-core/Cargo.toml`, `crates/sodium-ghostty-sys/Cargo.toml`, `crates/sodium-gui/Cargo.toml`, `crates/sodium-proto/Cargo.toml`, `crates/sodium-tui/Cargo.toml`
- Depends on: T1.2
- Verify: `bash scripts/check_gate.sh` → `all checks passed`
- Notes: bump all six crates and doc version references to 0.8.0, protocol references to 19, replace the "search not built" trap/shortcut wording with the implemented `/`, `n`, `N` behavior, and document the prompt/notice strings.
