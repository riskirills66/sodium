# Keyboard scroll bindings — tasks

> Base: after protocol v12 copy mode. Every task leaves `cargo fmt --check`, clippy and its named
> tests green.

## Lane A — keymap, protocol, server and docs

> Files: `crates/sodium-proto/src/lib.rs`, `crates/sodium-core/src/keymap.rs`, `crates/sodium-core/src/server.rs`, `docs/design-notes.md`, `docs/operations.md`, `README.md`

### T1.1 — Add keymap actions and protocol command variants

- Requirement: R1, R4
- Files: `crates/sodium-proto/src/lib.rs`, `crates/sodium-core/src/keymap.rs`
- Depends on: none
- Verify: `cargo test -p sodium-proto && cargo test -p sodium-core keymap` → new command tags roundtrip; scroll defaults and uppercase normalization pass
- Notes: append `Command::{ScrollUp, ScrollDown, ScrollTop, ScrollBottom}` after `CopyMode`; default leader bindings `ctrl+u`, `ctrl+d`, `g`, `shift+g`; normalize bare uppercase ASCII letters in `chord_code`.

### T1.2 — Handle keyboard scrolling per viewer

- Requirement: R2, R3, R4
- Files: `crates/sodium-core/src/server.rs`
- Depends on: T1.1
- Verify: `cargo test -p sodium-core server_keyboard_scroll` → half-page, top/bottom, viewer isolation and no activity change pass
- Notes: reuse `scroll_top`; step `(terminal.rows()/2).max(1)`; `scroll-bottom` normalizes to `None`; do not count these commands as activity; leave copy-mode key routing and existing wheel tests alone.

### T1.3 — Document and verify the feature

- Requirement: R1, R2, R3, R4
- Files: `docs/design-notes.md`, `docs/operations.md`, `README.md`
- Depends on: T1.2
- Verify: `bash scripts/check_gate.sh` → all Rust tests pass; `python .agents/skills/specs/references/spec-check.py specs/keyboard-scroll` → `ok`
- Notes: update protocol version to 13, keymap tables, README key list, and explain `leader g` top / `leader G` bottom plus `leader ctrl+u`/`ctrl+d` half-page.

## Execution log

- 2027-01-02 — Added normal-mode `scroll-up`/`scroll-down` (`leader ctrl+u`/`ctrl+d`, half focused-pane
  height) and `scroll-top`/`scroll-bottom` (`leader g`/`leader G`, oldest line/live bottom),
  protocol v13 command tags 18–21, uppercase-letter chord normalization and parser support for
  `leader G`, per-viewer scroll handling excluded from activity sizing, docs, and tests.
