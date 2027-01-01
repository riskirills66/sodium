# Pane resize and swap — tasks

> Base: working tree after protocol v9 split metrics. Every lane keeps fmt/clippy/tests green.

## Lane A — layout, tabs, session, keymap, protocol, CLI
> Files: `crates/sodium-core/src/layout.rs`, `crates/sodium-core/src/tabs.rs`, `crates/sodium-core/src/session.rs`, `crates/sodium-core/src/keymap.rs`, `crates/sodium-core/src/command.rs`, `crates/sodium-core/src/control.rs`, `crates/sodium-core/src/server.rs`, `crates/sodium-proto/src/lib.rs`, `crates/sodium-cli/src/args.rs`, `crates/sodium-cli/src/lib.rs`

### T1.1 — Split shares, recursive minima, pane resize and swap
- Requirement: R1, R3
- Files: `crates/sodium-core/src/layout.rs`, `crates/sodium-core/src/tabs.rs`, `crates/sodium-core/src/session.rs`
- Depends on: none
- Verify: `cargo test -p sodium-core layout_` → resize ratio, min clamp, swap wrap and PTY tests pass
- Notes: `Split.share` permille default 500; min width/height recursive; resize nearest matching ancestor; swap leaf ids.

### T1.2 — Modified leader chords and tmux default keybindings
- Requirement: R2, R4
- Files: `crates/sodium-core/src/keymap.rs`
- Depends on: T1.1
- Verify: `cargo test -p sodium-core keymap` → modified leader parse/state, resize defaults and swap defaults pass
- Notes: `leader ctrl+arrow` resize 1; `leader alt+arrow` resize 5; `leader {`/`}` swap up/down.

### T1.3 — Prompt, headless CLI, protocol and server
- Requirement: R5, R6
- Files: `crates/sodium-core/src/command.rs`, `crates/sodium-core/src/control.rs`, `crates/sodium-core/src/server.rs`, `crates/sodium-proto/src/lib.rs`, `crates/sodium-cli/src/args.rs`, `crates/sodium-cli/src/lib.rs`
- Depends on: T1.2
- Verify: `cargo test -p sodium-proto && cargo test -p sodium-core command && cargo test -p sodium-core control && cargo test -p sodium-cli` → roundtrips, prompt/control/CLI parsing pass
- Notes: protocol v9 tags; `pane resize`/`pane swap`; `resize-pane -Z` zoom alias; floating errors.

## Lane B — documentation and user config
> Files: `docs/operations.md`, `docs/design-notes.md`, `README.md`, `specs/sodium/requirements.md`, `specs/sodium/design.md`

### T2.1 — Document resize/swap and update user config
- Requirement: R1, R2, R3, R4, R5, R6
- Files: `docs/operations.md`, `docs/design-notes.md`, `README.md`, `specs/sodium/requirements.md`, `specs/sodium/design.md`
- Depends on: none
- Verify: `python .agents/skills/specs/references/spec-check.py specs/pane-resize-swap` → `ok`
- Notes: update no-resize non-goals, action/default tables, prompt/CLI docs; add resize/swap tmux bindings to `E:/Rizki/dofiles/.config/sodium/config.toml`.

## Execution log

- T1.1 done: `Split { share: 500 }`, recursive `min_width`/`min_height`, nearest-ancestor
  `Layout::resize_pane`, leaf-id `Layout::swap_panes`, `Tab`/`Session`/`SessionManager`
  resize/swap with PTY sync, zoom-ratio update, floating errors, and layout/tab/session tests.
- T1.2 done: `Binding::Leader(KeyChord)`, modified leader chord parsing/state machine, resize
  actions `resize-{left,right,up,down}-{1,5}`, `swap-pane-up/down` defaults, keymap tests.
- T1.3 done: protocol v9 command/control tags 15/16 and 19/20 with codecs/roundtrip tests,
  prompt `resize-pane`/`swap-pane` (`-Z` zoom alias), control dispatch, server command handling,
  CLI `pane resize`/`pane swap` + help/args tests, server and CLI lifecycle tests.
- T2.1 done: `docs/operations.md`, `docs/design-notes.md`, `README.md`, `AGENTS.md`, old
  `specs/sodium` non-goals/open questions/default tables updated; user config
  `E:/Rizki/dofiles/.config/sodium/config.toml` has tmux resize/swap bindings.
- Verification: `cargo fmt --all -- --check`; `cargo clippy --all-targets -- -D warnings`;
  `cargo test --workspace` = 243 passed (15 suites); `spec-check.py` ok for
  `specs/pane-resize-swap` and `specs/pane-zoom-floating`; `bun test scripts/live` = 21 passed.
- Follow-up (held-key repeat): `MapperState::Repeat { chord, command }` latches resize actions
  so repeated keydowns with the same chord resend the resize without the leader; any other chord
  exits repeat and runs through Normal; swap/prompt/non-resize actions never latch. GUI clears
  repeat on bypassed plain/shortcut input; TUI clears on raw bytes; keymap repeat regression test
  added. Verification: `cargo fmt --all -- --check`; `cargo clippy --all-targets -- -D warnings`;
  `cargo test --workspace` = 244 passed (15 suites).
- Follow-up (shrink arrows + selection repaint): `resize-pane` direction now moves the nearest
  matching-axis border in the arrow direction independent of which child contains the focused
  pane, so Left/Up shrink the first/upper side and Right/Down shrink the second/lower side (both
  grow and shrink arrows work); layout/session/command tests cover shrink and vertical directions.
  GUI mouse down/move/up handlers now call `wake_window()` so selection `dirty` repaints immediately
  instead of waiting for terminal output; R40/design/docs updated.   GUI smoke (separate test window,
  `PrintWindow` client capture before/after mouse drag): selection-colour pixels 9 -> 23454 with no
  terminal input; test window/session closed afterward.
- Follow-up (selection dismissal): typing a non-copy key, WM_CHAR text, or pasting now calls
  `clear_selection` so the highlight is removed immediately and repainted; copy shortcuts keep the
  selection; prompt open clears it. Requirement R40/design/docs updated; GUI smoke (separate test
  window, `PrintWindow` capture after drag then `WM_CHAR 'x'`): selection-colour pixels 23454 -> 9
  without waiting for shell output; test window/session closed afterward.
- Release: `cargo build --release` built `target/release/{sodium.exe,sodiumd.exe}` and copied
  to `C:\Users\Processor\.local\bin` with matching SHA-256; installed CLI smoke (`pane new`,
  `pane resize`, `pane swap`, `command resize-pane/swap-pane`, `pane list`, `session kill`)
  passed; Start Menu shortcut restarted the GUI (`sodium` + `sodiumd` from `.local/bin`) and
  `session list` reported the attached default session.
