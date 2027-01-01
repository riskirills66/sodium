# Pane border style — tasks

## Lane A — config, compositor, session
> Files: `crates/sodium-core/src/config.rs`, `crates/sodium-core/src/compositor.rs`, `crates/sodium-core/src/session.rs`

### T1.1 — Config schema for `[panes]`
- Requirement: R3
- Files: `crates/sodium-core/src/config.rs`
- Depends on: none
- Verify: `cargo test -p sodium-core config_` → parse/default/reject/reload table tests pass
- Notes: `border_lines` single/double, optional `active_border_color`, include in `to_table`.

### T1.2 — Double glyphs and active border colour
- Requirement: R1, R2
- Files: `crates/sodium-core/src/compositor.rs`, `crates/sodium-core/src/session.rs`
- Depends on: T1.1
- Verify: compositor test for double junctions/active segments/floating border; session config test
- Notes: active = within one cell of focused tiled rect; floating border active only when focused.

## Lane B — docs and user config
> Files: `docs/operations.md`, `docs/design-notes.md`, `specs/sodium/design.md`, `examples/config.toml`

### T2.1 — Document keys and map tmux settings
- Requirement: R1, R2, R3
- Files: `docs/operations.md`, `docs/design-notes.md`, `specs/sodium/design.md`, `examples/config.toml`
- Depends on: none
- Verify: `spec-check.py specs/pane-border-style` → `ok`
- Notes: schema rows, reload/ownership, geometry glyphs; user config in dofiles gets
  `border_lines = "double"` + `active_border_color = "#eb6f92"`.

## Execution log

- T1.1 done: `PanesConfig`/`BorderLines` plus strict `[panes]` parsing and `to_table`
  serialization; config default/parse/reparse/invalid tests.
- T1.2 done: compositor draws double divider/floating glyphs, colors border cells within one cell
  of the focused tiled pane (including junctions) and the focused floating border with
  `active_border_color`; session/manager propagate and reload both settings; compositor/session
  tests added.
- T2.1 done: `docs/operations.md`, `docs/design-notes.md`, `specs/sodium/design.md`,
  `examples/config.toml` updated; user config `E:/Rizki/dofiles/.config/sodium/config.toml` maps
  tmux settings to `[panes] border_lines = "double"`, `active_border_color = "#eb6f92"`.
- Verification: `cargo fmt --all -- --check`; `cargo clippy --all-targets -- -D warnings`;
  `cargo test --workspace` = 246 passed (15 suites); `spec-check.py specs/pane-border-style` ok;
  `bun test scripts/live` = 21 passed. Release build copied both `sodium.exe` (`4f6263ee…`) and
  `sodiumd.exe` (`68124c3f…`) to `.local/bin`; daemon/GUI restarted and `default` attached.
- GUI smoke (separate `border-smoke` session/window, 3 panes): captured client showed double
  divider glyphs, red active border segments/junction (`#eb6f92` pixel count 177), and default
  foreground on the inactive root segment; test window/session closed afterward.
