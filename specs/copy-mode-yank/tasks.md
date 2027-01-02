# Copy mode and tmux-style yank — tasks

> Base: current working tree after protocol v11. Every task leaves `cargo fmt --check`, clippy and
> its named tests green.

## Lane A — copy mode core, clients and docs

> Files: `crates/sodium-proto/src/lib.rs`, `crates/sodium-core/src/lib.rs`, `crates/sodium-core/src/copy_mode.rs`, `crates/sodium-core/src/terminal.rs`, `crates/sodium-core/src/session.rs`, `crates/sodium-core/src/keymap.rs`, `crates/sodium-core/src/server.rs`, `crates/sodium-gui/src/chrome/windows.rs`, `crates/sodium-tui/src/client.rs`, `crates/sodium-tui/src/render.rs`, `crates/sodium-tui/src/kitty.rs`, `docs/design-notes.md`, `docs/operations.md`, `README.md`

### T1.1 — Pure copy-mode state and terminal range snapshots

- Requirement: R2, R3, R4
- Files: `crates/sodium-core/src/copy_mode.rs`, `crates/sodium-core/src/lib.rs`, `crates/sodium-core/src/terminal.rs`
- Depends on: none
- Verify: `cargo test -p sodium-core copy_mode` → movement/clamp, selection modes, rectangle formatting, and range snapshot tests pass
- Notes: add `CopyMode`, `CopySelection`, `CopyModeEffect`, `chord_action`, and `overlay`; add `TerminalState::snapshot_row_range` preserving scroll offset. Keep cursor clamped to `scrollback_rows + rows - 1`, adjust `view_top` to keep it visible, and trim trailing blanks for character/line but preserve rectangle width with spaces.

### T1.2 — Protocol, keymap and session entry points

- Requirement: R1, R3, R4, R5, R6
- Files: `crates/sodium-proto/src/lib.rs`, `crates/sodium-core/src/keymap.rs`, `crates/sodium-core/src/session.rs`
- Depends on: T1.1
- Verify: `cargo test -p sodium-proto roundtrips_every_message && cargo test -p sodium-core keymap` → protocol v12 tags roundtrip, `copy-mode` default is `leader [`, session copy helpers pass
- Notes: add `attrs::SELECTION`, `Command::CopyMode`, `CopyModeAction`, `Message::CopyMode`, `Message::Yanked`; add `Action::CopyMode`, and session methods to start copy mode, read scrollback metrics, extract selection text, and report the focused pane rectangle.

### T1.3 — Daemon per-viewer routing and composition

- Requirement: R1, R2, R3, R4, R6
- Files: `crates/sodium-core/src/server.rs`
- Depends on: T1.2
- Verify: `cargo test -p sodium-core server_copy_mode` → enter/exit, highlight, char/line/block yank, cancel, and viewer isolation pass
- Notes: `ClientState.copy_mode` replaces `grid.cursor` and sets `attrs::SELECTION` via `CopyMode::overlay`; `Command::CopyMode` and `Message::CopyModeAction` update only that viewer; send `CopyMode { active }` and `Yanked { text }`; cancel on view epoch/size changes and non-copy client input; leave other viewers and the PTY untouched.

### T1.4 — GUI and TUI key routing, highlight and clipboard delivery

- Requirement: R1, R2, R3, R4, R5
- Files: `crates/sodium-gui/src/chrome/windows.rs`, `crates/sodium-tui/src/client.rs`, `crates/sodium-tui/src/render.rs`, `crates/sodium-tui/src/kitty.rs`
- Depends on: T1.3
- Verify: `cargo test -p sodium-gui && cargo test -p sodium-tui` → copy-mode state, key routing, OSC 52, selection-color rendering, and existing selection/prompt tests pass
- Notes: GUI intercepts keys before paste/zoom shortcuts, suppresses `WM_CHAR`, copies `Yanked` through a shared CF_UNICODETEXT helper, and paints `attrs::SELECTION` with `theme.selection`; TUI maps copy-mode keys, writes OSC 52, and passes `colors.selection` into `render_body_with_selection`.

### T1.5 — Documentation and end-to-end verification

- Requirement: R1, R2, R3, R4, R5, R6
- Files: `docs/design-notes.md`, `docs/operations.md`, `README.md`
- Depends on: T1.4
- Verify: `bash scripts/check_gate.sh` → Rust tests pass; `python .agents/skills/specs/references/spec-check.py specs/copy-mode-yank` → `ok`
- Notes: document protocol v12, `attrs::SELECTION`, `copy-mode` default `leader [`, vi copy-mode table, yank/line/block formatting, GUI clipboard and TUI OSC 52; remove stale "TUI has no clipboard/copy mode" claims and add live GUI yank check if available.

## Execution log

- 2027-01-02 — Implemented protocol v12 `Command::CopyMode`, `Message::CopyModeAction`,
  `Message::CopyMode { active }`, `Message::Yanked`, `attrs::SELECTION`, per-viewer copy mode
  with tmux vi movement/selection, char/line/rectangle extraction, GUI system clipboard, TUI
  OSC 52, and docs. Verified with `cargo test` copy-mode/keymap/server/gui/tui suites.
