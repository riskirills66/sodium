# Copy-mode word motions and terminal pause — design

## Where the change lives

- `crates/sodium-proto/src/lib.rs` appends `CopyModeAction::WordForward`, `WordBackward` and
  `WordEnd`, and bumps `PROTOCOL_VERSION` from 14 to 15.
- `crates/sodium-core/src/terminal.rs` adds a single-line history reader
  (`TerminalState::snapshot_line`) that restores the shared terminal's scroll offset.
- `crates/sodium-core/src/copy_mode.rs` maps `w`/`e`/`b` in `chord_action` and performs word
  motions in `CopyMode::apply` using a caller-supplied line lookup.
- `crates/sodium-core/src/session.rs` exposes `Session::copy_mode_action` which supplies
  scrollback metrics and line cells from the pane's terminal.
- `crates/sodium-core/src/server.rs` routes copy-mode actions through the session method and
  pauses pumping for panes with an active copy-mode viewer.
- `docs/design-notes.md`, `docs/operations.md`, `README.md`, `AGENTS.md` and
  `docs/development.md` document the keys, pause behavior, protocol version and crate version.

## Word definition and motions

Cell classes in `copy_mode.rs`:

- blank: text trims to empty, or a missing cell;
- word: first character is `char::is_alphanumeric()` or `_`;
- punctuation: any other non-blank cell.

A wide trailing cell (`width == 0`) inherits the class of the preceding lead cell so runs and
motions treat a wide glyph as one unit, and cursor columns normalize back to the lead cell.

| Key | Action | Movement |
|---|---|---|
| `w` | `WordForward` | if on a non-blank run, skip to its end; then skip blanks (across lines) to the first non-blank, or clamp to the last cell |
| `e` | `WordEnd` | extend to the end of the current run when more of it follows; otherwise skip blanks across lines and land on the end of the next run |
| `b` | `WordBackward` | step one cell back, skip blanks backwards across lines, then extend backwards over the same class to the run start |

All three clamp to `0..=max_line(scrollback_rows)` and `0..cols-1`, call the existing `clamp`,
extend any active selection as the cursor moves, and keep `view_top` on the cursor.
`CopyMode::apply` takes `lines: impl FnMut(usize) -> Vec<SnapshotCell>`; only word actions call it,
so other motions do not read terminal cells. The server supplies it from
`Session::copy_mode_action`, which reads one absolute line at a time and errors with the existing
session error mapping.

## Pause mechanism

`ClientState.copy_mode` remains the per-viewer authority. `Viewer` gains a `copy_pane: AtomicU32`
(0 = no pause); `Shared::set_viewer_copy_pane` updates it and wakes the pump when it changes.
After each client message (`process_attached`) and after `refresh_attached` clears copy mode on
view epoch/grid changes, the server syncs the viewer's active copy pane.

`Shared::pump_all` collects the set of `(session, pane_id)` values currently held by attached
viewers and skips `Pane::pump_available` for those panes. PTY reader output stays buffered in the
existing channel/pipe; the process is not signalled. When the last copy mode on a pane ends, the
sync clears the value, notifies `pump_notify`, and the next `pump_all` drains buffered output into
the terminal. Viewer unregistration drops the viewer's value and wakes the pump so disconnect,
close, session end and reattach paths cannot leave a pane paused.

## Protocol

Append three values to `CopyModeAction` without renumbering existing values:

| Action | Value |
|---|---|
| `WordForward` | 21 |
| `WordBackward` | 22 |
| `WordEnd` | 23 |

`PROTOCOL_VERSION` becomes 15 and documentation references the new version. `chord_action`
maps plain `w`/`e`/`b`; `Ctrl+B` still maps `PageUp`.

## Requirement coverage

- R1 — `CopyMode::apply` word motions, `TerminalState::snapshot_line`,
  `Session::copy_mode_action`, clamp/selection behavior and unit tests.
- R2 — `chord_action` bindings, `CopyModeAction` roundtrip values and `PROTOCOL_VERSION` 15.
- R3 — `Viewer.copy_pane`, `Shared::pump_all` skip set and sync/wake on copy-mode end; server test.
- R4 — pause scope keyed by `(session, pane_id)`, release on `process_attached` exits,
  `refresh_attached` clear paths and `remove_viewer`; no new disk state.

## Decisions

| Decision | Chosen | Rejected | Because |
|---|---|---|---|
| Word classes | vi-like alphanumeric/underscore runs and punctuation runs | whitespace-only chunks | matches vim copy-mode expectations for `w`/`e`/`b` |
| Line lookup | per-line `snapshot_line` closure | snapshot whole history per key | stays bounded in memory/time on long scrollback |
| Pause | skip PTY pumping for panes with copy mode | SIGSTOP/process signals or write-side XOFF | portable across Windows ConPTY and Unix PTYs, reversible, no process state change |
| Pause scope | per pane held by any attached viewer | per viewer view freeze only, or whole session | the pane's terminal cells are shared, so all viewers must see the frozen content |
| Protocol | append action values and bump to 15 | hide motions client-side | motions need scrollback cells owned by the daemon |

## Risks and rollback

- Pausing output means a fast writer can fill the PTY buffer and block until copy mode exits;
  that is the intended freeze and resumes on every exit path.
- A missed sync call could leave a pane paused; tests cover yank/cancel/view-change/disconnect
  release and `remove_viewer` always wakes the pump.
- Rollback: remove the three action variants, restore protocol 14, drop the pause set and line
  closure, and remove the new docs/tests; no stored state needs migration.
