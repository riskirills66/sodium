# Drag selection across scrollback — design

## Where the change lives

- `crates/sodium-proto/src/lib.rs` appends `Message::PaneViews { panes: Vec<PaneView> }` (daemon →
  client, tag 39) and `Message::CopySelection { first_line, first_col, last_line, last_col }`
  (client → daemon, tag 38), adds `PaneView`, and bumps `PROTOCOL_VERSION` from 16 to 17.
- `crates/sodium-core/src/session.rs` returns each visible pane's rendered absolute scroll view
  from the composed pane snapshots (`pane_views`) and extracts a selection range from the focused
  pane's scrollback (`selection_text`) using `TerminalState::snapshot_row_range`.
- `crates/sodium-core/src/server.rs` sends `PaneViews` whenever a pane's view changes, handles
  `CopySelection` by extracting from the focused pane and replying with the existing
  `Message::Yanked { text }`, and leaves scroll/view resets, activity sizing and copy-mode pause
  untouched.
- `crates/sodium-gui/src/selection.rs` stores absolute line endpoints plus composed-grid columns,
  maps viewport cells through the pane's view top, moves the focus by the view's actual scrolled
  line delta, clips highlight spans to the visible view, and returns a pane-relative copy range.
- `crates/sodium-gui/src/chrome/windows.rs` stores `PaneViews`, anchors/extends/scrolls the drag
  selection, repaints selection rows when the view moves, requests server copy on the copy
  shortcut, and delivers the returned `Yanked` text to the clipboard.

## Data and state

| State | Owner | Meaning |
|---|---|---|
| `PaneView { row, col, rows, cols, top, scrollback }` | per-viewer `ClientState.last_pane_views` and GUI `WindowState.pane_views` | rendered pane rectangle, absolute line at its first row, and scrollback line count |
| `Selection { pane, anchor: (usize, u16), focus: (usize, u16) }` | GUI `WindowState.selection` | absolute scrollback line and composed-grid column for each endpoint; pane is the original inner rectangle |
| `scroll_top: Option<usize>` | existing server viewer state | unchanged; `PaneViews.top` reflects the actual composed view (live bottom or pinned) |
| `Message::Yanked { text }` | existing daemon → client reply | reused for copy-mode yanks and native selection copy |

Selection is local to the GUI (immediate highlight, R1/R2); scrollback text extraction is
daemon-owned (R3) because only the daemon holds scrollback outside the current view. Both states
are in-memory only; no persistence or migration.

## Protocol

Append only; existing tags stay unchanged.

| Tag | Direction | Message | Payload |
|---|---|---|---|
| 38 | client → daemon | `Message::CopySelection` | `first_line: u32`, `first_col: u16`, `last_line: u32`, `last_col: u16` (absolute lines, pane-relative columns) |
| 39 | daemon → client | `Message::PaneViews` | one or more `PaneView` entries (rect, top, scrollback), cap 256 |

`PaneViews` is diffed against `ClientState.last_pane_views` and sent before grid frames when any
visible pane's view changes. `CopySelection` is not viewer activity and does not reset scroll; the
server extracts only from the focused pane (the GUI sends `FocusPane` on mouse-down) and replies
with `Yanked { text }`; errors use the existing protocol error path.

## Behaviour

- **Anchor mapping:** on mouse-down in a pane, the GUI maps the pointer row through that pane's
  `PaneView.top` to an absolute line; columns stay composed-grid columns. Without pane view
  metadata the click does not start a selection.
- **Drag:** mouse move clamps to the original pane rectangle and maps the pointer row through the
  current `PaneView.top`; the anchor line stays fixed while the focus line follows the pointer.
- **Wheel while dragging:** native scroll aggregates the wheel notches into one `Message::Scroll`
  delta, optimistically updates the selection pane's local `top`, computes the actual clamped line
  delta from `top`/`scrollback`, and moves the focus line by that delta clamped to
  `0..=scrollback + pane.rows - 1`; the anchor stays on its content. This extends in the scroll
  direction as the view moves and shrinks back when scrolling the other way. Application mouse
  reporting still receives per-notch wheel events; Shift keeps native scroll/selection.
- **Highlight:** spans are the ordered absolute line range intersected with
  `[top, top + pane.rows)` and clipped to the pane columns; paint uses the pane's current view top.
  A `PaneViews` top change damages the selection pane's rows; wheel changes mark the window dirty.
- **Output / view changes:** absolute endpoints do not move on output or non-drag scroll; the
  highlight moves with its content and can scroll out of view. Missing pane view metadata clears
  the selection. Existing dismissal (non-copy key, paste, copy-mode `CopyMode { active: true }`,
  `Full` resize, left click on another pane/status row) is unchanged.
- **Copy:** `ctrl+shift+c`, `ctrl+insert` and the keymap `copy` action send `CopySelection` for the
  ordered endpoints with columns relative to `selection.pane.x`; the daemon's `selection_text`
  reads `snapshot_row_range(first_line, last_line)` (restoring the terminal offset), takes the
  first row from `first_col`, middle rows full pane width, last row to `last_col`, skips wide
  spacers, trims trailing blanks per line, joins soft-wrapped rows continuously, and joins hard
  line ends with `\n`. The reply `Yanked` flows through the
  existing clipboard path; empty text is not written.

## Repository invariants

- Std-first: no new dependency or config section; no custom chrome, menus or selection UI.
- Server owns scrollback and snapshot restoration; the GUI never caches scrollback rows.
- `colors.selection` stays the only selection colour; highlight is still client-rendered.
- Protocol tags append after existing tags; version moves to 17 and docs update.
- `bash scripts/check_gate.sh` stays green; tests cover each requirement.

## Requirement coverage

- R1 — `PaneView` mapping, `selection::begin`/`update`/`scroll_by`, wheel handler clamped delta,
  highlight spans clipped to the view, and optimistic local top update.
- R2 — absolute endpoints survive output/scroll; `pane_views` world-state mapping, row damage on
  top change, pane matching/clear, and unchanged dismissal rules.
- R3 — `Session::selection_text` across `snapshot_row_range`, `Message::CopySelection` →
  `Message::Yanked`, GUI copy request/clipboard delivery, and the server scrollback test.
- R4 — single-pane selection, app mouse-reporting path untouched, append-only tags 38/39,
  `PROTOCOL_VERSION` 17, protocol roundtrip and GUI selection tests.

## Decisions

| Decision | Chosen | Rejected | Because |
|---|---|---|---|
| Selection coordinates | absolute scrollback lines + grid columns | viewport rows adjusted by guesses | survives output and lets scrolled-out lines stay selected |
| Scrollback metadata | per-pane `PaneViews` after compose | focused-pane-only metadata | clicks can start on another pane before focus arrives; all panes map correctly |
| Copy extraction | daemon reads focused pane scrollback and returns `Yanked` | GUI caches scrollback rows or copies only visible cells | server already owns scrollback and `snapshot_row_range`; reuses clipboard path |
| Wheel during drag | move focus by actual clamped view delta | jump focus to pointer or auto-scroll timer | extends reliably in the wheel direction with existing event-driven loop |
| Wheel batching | one `Scroll` message with summed notch delta | one message per notch | same clamp result, one server refresh/roundtrip |

## Risks and rollback

- If output changes scrollback concurrently with a wheel event, the optimistic focus delta can be
  one frame stale until `PaneViews` corrects the view; copy extraction still clamps to real lines.
- Selection is not paused when scrollback pruning drops oldest lines; ranges clamp to the current
  total. Removing tags 38/39, restoring viewport-relative `Selection`, and reverting the GUI copy
  path returns to the previous visible-only selection with no persistent state to migrate.
