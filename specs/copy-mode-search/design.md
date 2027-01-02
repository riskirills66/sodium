# Copy-mode search — design

## Where the change lives

- `crates/sodium-proto/src/lib.rs` appends `CopyModeAction::SearchNext` (24) and
  `CopyModeAction::SearchPrevious` (25), adds `Message::CopyModeSearch { query }` (tag 40), and
  bumps `PROTOCOL_VERSION` from 18 to 19.
- `crates/sodium-core/src/copy_mode.rs` owns the per-viewer search state, `/`/`n`/`N` key mapping
  and the literal matcher over a terminal row's cells.
- `crates/sodium-core/src/session.rs` exposes the terminal row reader to `CopyMode` for search.
- `crates/sodium-core/src/server.rs` handles `Message::CopyModeSearch`, reuses the existing
  per-viewer copy-mode state and notice path, and keeps copy-mode actions/messages from exiting.
- `crates/sodium-tui/src/client.rs` and `crates/sodium-gui/src/chrome/windows.rs` reuse their
  existing status-row prompts with a `/` prefix and route `Message::CopyModeSearch` on submit.
- `docs/design-notes.md`, `docs/operations.md`, `docs/development.md`, `README.md` and `AGENTS.md`
  document the keys, protocol version and workspace version.
- `crates/*/Cargo.toml` and `Cargo.lock` carry the workspace minor bump to `0.8.0`.

## Search state and matching

`CopyMode` gains `pub search: Option<String>`, cleared only when copy mode ends. The query is set
from `Message::CopyModeSearch` and reused by `SearchNext`/`SearchPrevious`.

`CopyMode::search(query, scrollback_rows, lines)` does the first search forward; `CopyMode::apply`
handles `n`/`N` with the saved query. Matching works on the row's cell text:

- continuation cells (`width == 0`) are skipped;
- blank cells become spaces and trailing blank cells are removed;
- a cell's characters map back to its lead column;
- matches are literal, case-sensitive, overlapping char-window matches.

Forward search checks, in order: the current row after the cursor, later rows, wrapped older rows,
then the current row at or before the cursor. Backward search reverses that order and picks the
last match on a row. A found match sets `(cursor_line, cursor_col)` to the match's lead column and
runs `clamp` so the viewport follows it; selection, if active, extends like any other motion. No
match leaves the cursor untouched.

## Protocol and server

`Message::CopyModeSearch { query }` is client to server; the server ignores empty queries, limits a
query to 512 characters, and responds through the existing `CommandResult` notice channel:
`ok: true` with an empty message when found, `ok: false` with `pattern not found` otherwise.
`CopyModeSearch` is accepted while copy mode is active and does not count as viewer activity.
`process_attached_message` must allow both `Message::CopyModeAction` and
`Message::CopyModeSearch` without cancelling copy mode; any other message keeps the existing
cancel-on-input rule. Search keeps the pane pause because `sync_copy_pause` still sees
`state.copy_mode`.

## Client prompts

Both clients keep their existing prompt state/overlay and add a prompt kind (`Command` vs
`Search`):

- TUI `PromptState` tracks the kind, renders `:` or `/` as the prefix, submits `CommandLine` or
  `CopyModeSearch`, and closes a search prompt if `CopyMode { active: false }` arrives.
- GUI `WindowState` tracks `prompt_kind`, renders the same prefixes in `overlay_status`, routes
  Enter/Escape/Backspace/Ctrl+C the same way, and checks `prompt.is_some()` before the copy-mode
  WM_CHAR swallow so search text reaches the prompt.
- In copy mode, plain `/` opens the search prompt locally and is not sent as an action; Escape
  cancels only the prompt (second Escape returns to the normal copy-mode exit path).
- TUI input decodes a lone ESC only after a 50 ms Alt-prefix wait (`InputDecoder` pending-escape
  flush) so Escape closes the prompt instead of staying pending until the next byte.

`copy_mode::opens_search(chord)` centralizes plain `/` detection. `n`/`N` map in
`copy_mode::chord_action` (including GUI shift forms).

## Interface strings

| Text | Surface |
|---|---|
| `/` | TUI/GUI search prompt prefix |
| `pattern not found` | TUI/GUI status-row notice on no match |
| `search query too long` | TUI/GUI status-row notice for an over-limit query |

## Lean

The change reuses the existing prompt overlay, notice channel, copy-mode cursor/selection overlay
and pane pause path. No new dependency, config option or window chrome is added. The matcher reads
one row at a time through the existing `snapshot_line` path.

Explicitly not built: `?`, regex/case options, incremental search, match highlighting, counted
repeats, cross-row wrapped-phrase matching. Shortcut marker in `copy_mode.rs` is updated from
"without search" to the remaining limits, with upgrade points stated.

## Requirement coverage

- R1 — `copy_mode::opens_search`, client prompt open, TUI client test.
- R2 — `CopyMode::search`, `Session::copy_mode_search`, server test with wrapping.
- R3 — `CopyModeAction::{SearchNext, SearchPrevious}`, `n`/`N` mapping, core/server tests.
- R4 — `handle_copy_mode_search` no-match notice and unchanged cursor, server test.
- R5 — TUI/GUI prompt state/input/cancel paths, TUI client test.
- R6 — per-viewer `ClientState.copy_mode`, pane pause intact, existing/new server isolation assertions.

## Decisions

| Decision | Chosen | Rejected | Because |
|---|---|---|---|
| Where scrollback search runs | daemon `CopyMode` over `snapshot_line` | client-side grid search | clients do not own off-screen scrollback |
| Query transport | new `Message::CopyModeSearch { query }` | extending `CopyModeAction` payload | keeps the existing packed enum and action mapping unchanged for all motions |
| Prompt UI | existing status-row prompt with `/` prefix | new search box / window chrome | repo stance: no new chrome, prompt overlay already handles editing/cursor |
| Forward start | after cursor, wrap includes current match last | include current match immediately | vim `/` moves to the next occurrence |
| No-match response | existing `CommandResult` notice | silent failure or new message | clients already render notices on the status row |
