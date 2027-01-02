# Copy mode and tmux-style yank — design

## Where the change lives

- `crates/sodium-proto` adds the copy-mode wire message/action enums, a `SELECTION` cell attribute
  bit, and `Command::CopyMode`; `PROTOCOL_VERSION` moves from 11 to 12.
- `crates/sodium-core/src/copy_mode.rs` owns the pure per-viewer copy-mode state: cursor/viewport
  clamping, selection modes, text formatting, chord mapping, and the composed-grid overlay.
- `crates/sodium-core/src/terminal.rs` gains a temporary-scroll snapshot range helper so selected
  cells from scrollback can be read without moving the shared terminal's resting bottom view.
- `crates/sodium-core/src/session.rs` owns focused-pane geometry, starting copy mode from the
  current viewport/terminal cursor, scrollback metrics, and selected-text extraction.
- `crates/sodium-core/src/server.rs` owns per-viewer copy mode on `ClientState`, routing
  `Command::CopyMode` and `Message::CopyModeAction`, sending `Message::CopyMode`/`Yanked`, and
  composing the selection attribute and copy cursor per viewer.
- `crates/sodium-gui` and `crates/sodium-tui` route keys while copy mode is active, render the
  `SELECTION` attribute with their local `colors.selection`, and deliver yanked text.
- `crates/sodium-core/src/keymap.rs` adds the configurable `copy-mode` action (`leader [` by default).

## Data and state

Copy mode is in-memory only, owned by `ClientState` in the daemon and mirrored as a single
`active: bool` on each client for key routing. No persistence, migrations, or schema changes.

| State | Owner | Meaning |
|---|---|---|
| `CopyMode { pane_id, rows, cols, cursor_line, cursor_col, view_top, selection, scrollback_rows? }` | `ClientState.copy_mode` | absolute line is from the oldest history line; `view_top` is the absolute first visible line |
| `CopySelection { anchor_line, anchor_col, mode }` | inside `CopyMode` | `mode` is `Character`, `Line`, or `Rectangle`; the cursor is the moving endpoint |
| `scroll_top: Option<usize>` | existing per-viewer `ClientState` | during copy mode equals `CopyMode.view_top`; cleared to live bottom on exit |
| `copy_mode: bool`, paint selection | GUI/TUI client | routes keys to `CopyModeAction`, draws `attrs::SELECTION` with local selection color, writes yanked text to clipboard/OSC 52 |

`CopyMode::overlay` runs after the normal composition of the active tab. It sets
`attrs::SELECTION` (bit 7) on visible composed cells covered by the selection, clipped to the
focused pane rectangle, and replaces the composed cursor with a block cursor at the copy position
when visible. Because the existing `Full`/`Cells`/`Cursor` diff already carries cell attributes
and cursor changes, no per-span selection message is needed. Other viewers compose separately and
never see the attribute.

## Protocol

Append only; existing tags stay unchanged.

| Tag | Direction | Message | Payload |
|---|---|---|---|
| 17 | client → daemon | `Command::CopyMode` | enter copy mode from the client keymap (`CopyMode` command) |
| 34 | client → daemon | `Message::CopyModeAction(CopyModeAction)` | one copy-mode move/selection/yank/cancel action |
| 35 | daemon → client | `Message::CopyMode { active }` | enter/exit sync for the requesting viewer |
| 36 | daemon → client | `Message::Yanked { text }` | selected text for the viewer's clipboard |

`CopyModeAction` variants: `Up`, `Down`, `Left`, `Right`, `LineStart`, `LineEnd`, `PageUp`,
`PageDown`, `HalfPageUp`, `HalfPageDown`, `HistoryTop`, `HistoryBottom`, `ScreenTop`,
`ScreenMiddle`, `ScreenBottom`, `BeginSelection`, `LineSelection`, `ToggleRectangle`,
`ClearSelection`, `Yank`, `Cancel`.

Errors use the existing protocol error path; an action on a missing session returns
`SESSION_ENDED`; `Yanked` is never sent on cancel or when no selection exists.

## Keys

The entry action is `Action::CopyMode`, default leader binding `leader [`; config can override it
as `keys.bind.copy-mode`. In copy mode the fixed vi table lives in
`copy_mode::chord_action(chord)` (both clients normalize uppercase/shift forms consistently):

| Key | Action |
|---|---|
| arrows, `h`/`j`/`k`/`l` | move one cell/line |
| `PageUp`/`PageDown`, `Ctrl+B`/`Ctrl+F` | page up/down |
| `Ctrl+U`/`Ctrl+D` | half page up/down |
| `g`/`G` | oldest/newest line |
| `H`/`M`/`L` | top/middle/bottom visible line |
| `0`/`Home`, `$`/`End` | line start/end |
| `v`, `Space` | begin/re-anchor character selection |
| `V` (and `Shift+v`) | begin/re-anchor line selection |
| `Ctrl+V` | toggle rectangle selection (or start one) |
| `Escape` | clear selection, else leave copy mode |
| `q`, `Ctrl+C` | leave copy mode |
| `y`, `Enter` | yank selection and leave copy mode |

As in tmux vi copy mode, the cursor is clamped to `[0, cols-1]` and
`[0, scrollback_rows + rows - 1]`; moving outside the viewport adjusts `view_top` while new output
does not drag the cursor off its absolute line. Pane/tab/layout/size changes clear copy mode.

## Text extraction

- Character: normalized ordered rectangle from `(anchor_line, anchor_col)` to
  `(cursor_line, cursor_col)` in reading order; first row starts at the anchor column, middle
  rows are full width, last row ends at the cursor column.
- Line: all columns of every line from min to max line.
- Rectangle: every line from min to max line, over columns `min(anchor_col, cursor_col)..=max`;
  each row is kept at that column width, using spaces for blank/short cells.
- Character and line rows have trailing blank cells trimmed; rows the terminal soft-wrapped join
  continuously with no newline between them, while hard line ends join with `\n` and no added
  trailing newline. Wide-character spacer cells (`width == 0`) are skipped.
- Terminal scrolling for extraction saves the current offset, scrolls to the range in pages,
  clones the needed cells, then restores the bottom/previous offset. The shared terminal stays at
  the bottom outside the existing compose/temporary-scroll pattern.

## Clients

- **GUI:** `WindowState.copy_mode` is set optimistically when `Command::CopyMode` is sent and
  reconciled by `Message::CopyMode`. While active, keydown is captured before copy/paste/zoom
  shortcuts, mapped through `copy_mode::chord_action`, consumed without `WM_CHAR` leakage, and
  mouse/scroll/view actions exit via the server. `Message::Yanked` writes CF_UNICODETEXT through a
  shared clipboard helper; `attrs::SELECTION` uses `theme.selection` during paint (same path as
  drag selection, without adding spans to the drag state). The native window title behavior is
  unchanged.
- **TUI:** `process_events` receives the `copy_mode` flag; while active it maps decoded key
  chords to `CopyModeAction` and ignores raw byte/paste input. `Message::Yanked` writes
  `ESC ] 52 ; c ; <base64> BEL` to the host terminal (best effort). `render_body_with_selection`
  applies `colors.selection` as background for `attrs::SELECTION` cells; existing `render_body`
  and host cursor rendering stay unchanged.

## Repository invariants

- Std-first: no new dependency; base64 for OSC 52 reuses `sodium-tui/src/kitty.rs`.
- Keep the public surface small: no new config section; only the `copy-mode` keymap action is
  configurable, matching existing `keys.bind` validation.
- `colors.selection` is the only selection color token; no hardcoded highlight colour.
- Do not add custom chrome, status text, menus, or a second selection UI; copy mode is keyboard
  state rendered in the existing grid.
- Protocol compatibility: bump `PROTOCOL_VERSION` to 12; reject old clients as before.
- No dead-code suppression, placeholders, or future-only abstractions.
- `bash scripts/check_gate.sh` stays green; tests cover every requirement.

## Requirement coverage

- R1 — `Command::CopyMode`, `Message::CopyMode { active }`, `CopyModeAction::Cancel`/`ClearSelection`,
  client key capture, and view/size cancellation.
- R2 — `CopyMode::apply` movement actions, `view_top` following, and scrollback-clamped lines.
- R3 — `CopySelectionMode::Character`/`Line`/`Rectangle`, `CopyMode::overlay`,
  `attrs::SELECTION`, and client `colors.selection` rendering.
- R4 — `Session::copy_mode_text`, `TerminalState::snapshot_row_range`, `Message::Yanked`,
  GUI CF_UNICODETEXT, and TUI OSC 52.
- R5 — keymap `copy-mode` action default `leader [` plus `copy_mode::chord_action` for
  `v`/`V`/`Ctrl+V`/`y`.
- R6 — per-viewer `ClientState.copy_mode`, scroll/view reset rules, and no shared PTY or disk
  state.

## Decisions

| Decision | Chosen | Rejected | Because |
|---|---|---|---|
| Where copy state lives | per `ClientState` in the daemon, mirrored active bool in clients | client-side selection only | scrollback content and extraction live in the session/terminal; per-viewer state already exists for scroll |
| Highlight transport | `attrs::SELECTION` bit on composed cells | new span message | reuses `Full`/`Cells` diffing and both clients' existing paint paths; client-owned `colors.selection` still applies |
| Copy cursor transport | replace composed `grid.cursor` with block cursor during copy composition | separate cursor message | existing `Cursor` diff already reflects the visible block cursor |
| Clipboard transport | `Message::Yanked { text }` to requesting viewer | server-side clipboard access | GUI owns Win32 clipboard; TUI uses OSC 52; remote daemon never touches client clipboard |
| Line/rectangle semantics | trim trailing blanks on char/line, pad block rows to selected width | trim all rows | matches existing copy extraction and preserves square blocks |
| Escape | clear selection, then exit on second Escape | always exit | tmux vi selection workflow; keeps selection clearing reachable |
| Entry key | `leader [` default, `keys.bind.copy-mode` override | hardcode tmux prefix/`[` | sodium's leader is configurable and client-side |

## Risks and rollback

- A wrong attribute bit could collide with terminal attributes; it is a new bit 7 not produced by
  libghostty and both clients ignore unknown bits for rendering besides handling this one.
- Temporary scrolling in extraction must restore the shared terminal's offset or viewers jump.
  The terminal helper uses the existing capture scroll/restore pattern and has a dedicated test.
- TUI OSC 52 may be ignored by hosts that disable clipboard escape sequences; yank still exits
  copy mode and the GUI remains authoritative for the requested tmux-style workflow.
- Rollback: remove the new `copy_mode.rs`, protocol variants, client message arms and docs; no
  persistent state or migration needs reversal.
