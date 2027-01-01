# tmux status line — tasks

## Lane A — config, status engine, compositor
> Files: `crates/sodium-core/src/config.rs`, `crates/sodium-core/src/status.rs`, `crates/sodium-core/src/compositor.rs`, `crates/sodium-core/src/session.rs`

### T1.1 — Styled text, directives, tokens/filters, tab formats
- Requirement: R1, R3
- Files: `crates/sodium-core/src/config.rs`, `crates/sodium-core/src/status.rs`
- Depends on: none
- Verify: `cargo test -p sodium-core config_validates_status_and_tab_formats status::tests::expands_styled_status_directives_filters_and_tab_formats` → pass
- Notes: `#[fg=#rrggbb]`/`#[fg=default]`, `headN`/`tailN`, index/title aliases, `render_with_tabs`.

### T1.2 — Render styled status/tab cells
- Requirement: R2
- Files: `crates/sodium-core/src/compositor.rs`, `crates/sodium-core/src/session.rs`
- Depends on: T1.1
- Verify: `cargo test -p sodium-core layout_compositor_` → pass
- Notes: `status.tabs` custom segments no separator, active window overflow; legacy fallback unchanged.

## Lane B — user mapping and docs
> Files: `docs/operations.md`, `docs/design-notes.md`, `specs/sodium/design.md`, `specs/sodium/requirements.md`, `examples/config.toml`, `README.md`

### T2.1 — Map tmux line and document
- Requirement: R1, R2, R3, R4
- Files: `docs/operations.md`, `docs/design-notes.md`, `specs/sodium/design.md`, `specs/sodium/requirements.md`, `examples/config.toml`, `README.md`
- Depends on: none
- Verify: `python .agents/skills/specs/references/spec-check.py specs/tmux-status-line` → `ok`
- Notes: schema/rows/tokens/filters/style directives; user config tabs formats + status right from tmux config.

## Execution log

- T1.1 done: `StyledText`/`StatusLine` styled cells, `#[fg=#rrggbb]`/`#[fg=default]` directives,
  `#{index}`/`#{title}` aliases, `|headN`/`|tailN` filters, `tabs.format`/`tabs.current_format`
  validation and `render_with_tabs`; config/status tests added.
- T1.2 done: compositor writes styled left/right cells and custom `status.tabs` segments without an
  implicit separator while keeping the active-tab overflow window and legacy `N:title` fallback;
  session refreshes status with all tab titles; compositor test added.
- T2.1 done: docs/operations.md, docs/design-notes.md, specs/sodium/design.md and
  specs/sodium/requirements.md updated; user config maps tmux window-status-format,
  window-status-current-format and status-right into styled sodium `[tabs]`/`[status]` templates.
- Verification: `cargo fmt --all -- --check`; `cargo clippy --all-targets -- -D warnings`;
  `cargo test --workspace` = 250 passed (15 suites); `spec-check.py specs/tmux-status-line` ok;
  `bun test scripts/live` = 21 passed. Release copied both binaries (`sodium.exe` `d46a4404…`,
  `sodiumd.exe` `450a5bd6…`), daemon/GUI restarted, `default` attached.
- GUI smoke (separate `line-smoke` session with 3 renamed tabs, active tab 2): screenshot showed
  teal window icons, lavender inactive index, muted truncated `Power...`, rose active dot/title,
  foam user icon, love user, gold host, rose folder, and tail-truncated path with template-owned
  spacing; test window/session closed afterward.
