# Keyboard scroll bindings — design

## Placement and interfaces

- `crates/sodium-core/src/keymap.rs` adds `Action::{ScrollUp, ScrollDown, ScrollTop,
  ScrollBottom}` (`scroll-up`, `scroll-down`, `scroll-top`, `scroll-bottom`) defaulting to
  `leader ctrl+u`, `leader ctrl+d`, `leader g`, and `leader shift+g`. `chord_code` normalizes a
  bare uppercase ASCII letter to `SHIFT + lowercase` so GUI `shift+g` and TUI uppercase `G`
  resolve to the same leader binding.
- `crates/sodium-proto/src/lib.rs` appends `Command::{ScrollUp, ScrollDown, ScrollTop,
  ScrollBottom}` and bumps `PROTOCOL_VERSION` from 12 to 13.
- `crates/sodium-core/src/server.rs` handles the four commands in `handle_command`, updates only
  that viewer's `scroll_top` using the same clamped arithmetic as `Message::Scroll`, and wakes
  only that viewer. `counts_as_activity` excludes these four commands so keyboard scrolling,
  like wheel scrolling, does not resize the session or steal size ownership.
- `crates/sodium-gui` and `crates/sodium-tui` need no new message handling: their shared
  `Keymap`/`KeyMapper` emits the new `Command` variants through the existing command path.

## Behaviour

For the focused pane, `rows = terminal.rows()` and `step = max(1, rows / 2)`:

| Action | Default | Effect on `scroll_top` |
|---|---|---|
| `scroll-up` | `leader ctrl+u` | `current_top - step`, clamped at 0 |
| `scroll-down` | `leader ctrl+d` | `current_top + step`, clamped at `scrollback_rows` |
| `scroll-top` | `leader g` | `0` |
| `scroll-bottom` | `leader G` | `scrollback_rows` (stored as `None`, live bottom) |

`current_top` is the existing viewer field: `None` means `scrollback_rows` (live bottom). A value
below `scrollback_rows` is stored as `Some`, otherwise `None`, matching `Message::Scroll`.
The focused pane terminal supplies both `scrollback_rows` and `rows`; the rest of the session
grid, other viewers and PTYs are untouched. Normal input/view-change resets already in
`process_attached`/`refresh_attached` remain unchanged. Copy-mode input is routed by
`copy_mode::chord_action` before the normal keymap, so its `Ctrl+U`/`Ctrl+D`/`g`/`G` behavior is
unchanged.

## Repository invariants

- No new dependency or config section; only four known `keys.bind` action names are added.
- Per-viewer scroll state and clamping reuse `ClientState.scroll_top` and the existing
  scrollback metric path; no shared terminal scroll offset is stored.
- Protocol tags append after existing command tags; wire version moves to 13 and docs update.
- Tests: keymap defaults/normalization, protocol tag roundtrips, server command movement and
  activity/isolation behavior, existing mouse scroll/copy-mode tests stay green.

## Requirement coverage

- R1 — keymap default bindings and `keys.bind` overrides for the four actions.
- R2 — server scroll arithmetic, focused-pane rows/scrollback clamp, live-bottom normalization.
- R3 — `counts_as_activity` exclusion, view reset behavior, copy-mode key routing untouched.
- R4 — protocol command tags/version bump, uppercase/shift normalization for GUI and TUI.

## Decisions

| Decision | Chosen | Rejected | Because |
|---|---|---|---|
| Half-page unit | half focused-pane visible rows, min 1 | fixed line count | matches vim/tmux `ctrl+d`/`ctrl+u` and adapts to pane height |
| Top/bottom mapping | `g` oldest/top, `G` newest/bottom | reverse | standard vim/tmux vi mapping; `G` is end/below |
| Activity classification | scroll commands do not count as activity | count every command | wheel scrolling already stays per-viewer and never changes size ownership |
| Transport | appended `Command` variants | extend `Message::Scroll` with modes | keeps existing mouse scroll payload/tag contract and lets keymap commands flow normally |

## Risks and rollback

- Wrong `scroll_top` arithmetic would jump or clamp incorrectly; server tests cover half-page,
  top, bottom and existing wheel tests cover relative deltas. Removing the four actions and
  command tags restores the previous behavior; no persistent state or migration exists.
