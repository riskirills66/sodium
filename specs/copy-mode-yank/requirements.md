# Copy mode and tmux-style yank — requirements

## Problem

A terminal user can only scroll a pane or drag-select cells that are currently visible in the
native window; there is no keyboard copy mode over scrollback, no visual character/line/block
selection, and no tmux-like yank. A tmux user who knows `prefix [`, `v`, `V`, `Ctrl+V`, and `y`
has to switch terminals to copy from long build logs or align a block of text.

## Users

| Who | What they need |
|---|---|
| Terminal user reading scrollback | move a cursor through the pane's history and copy an exact character, line, or rectangular block without touching the pane PTY |
| tmux vi copy-mode user | enter copy mode with `leader [`, start a visual selection with `v`/`V`, toggle a square block with `Ctrl+V`, and yank with `y` |

## Requirements

### R1 — Enter and leave copy mode

WHEN the user activates `copy-mode` (default `leader [`) in a viewer
THE SYSTEM SHALL enter copy mode on that viewer's focused pane, show a visible block cursor at
the copy position, and stop forwarding that viewer's keyboard input to the pane; pressing `q`,
`Ctrl+C`, or Escape with no selection SHALL leave copy mode, restore the live bottom view and the
terminal cursor, and restore normal keyboard input.

### R2 — Move through viewport and scrollback

WHILE copy mode is active
THE SYSTEM SHALL move the copy cursor with arrows or `h`/`j`/`k`/`l`, `PageUp`/`PageDown` or
`Ctrl+B`/`Ctrl+F` by a page, `Ctrl+U`/`Ctrl+D` by half a page, `g`/`G` to the oldest/newest line,
`H`/`M`/`L` to the top/middle/bottom visible line, and `0`/`$`/`Home`/`End` to the line
start/end, scrolling only the requesting viewer's viewport as needed to keep the cursor visible
and clamped to the available content.

### R3 — Visual character, line and rectangular selection

WHILE copy mode is active
THE SYSTEM SHALL begin a character selection at the cursor with `v` or `Space`, begin a linewise
selection with `V`, and toggle rectangular selection with `Ctrl+V` (starting one when no
selection exists), extend the selection as the cursor moves, clear the selection with Escape
while staying in copy mode when a selection exists, and highlight selected cells with the
requesting client's `colors.selection`.

### R4 — Yank selected text to clipboard

WHEN a selection exists and the user presses `y` or `Enter` in copy mode
THE SYSTEM SHALL extract the selected text for that viewer, trim trailing blank cells per line
for character and linewise selections, preserve every row's selected block width (padded with
spaces where cells are blank) for rectangular selections, leave copy mode, and deliver the text
to the requesting client's clipboard (native system clipboard in the GUI, OSC 52 in the TUI)
without sending it to the pane; with no selection `y`/`Enter` SHALL do nothing.

### R5 — tmux vi default bindings and configurable entry

THE SYSTEM SHALL bind the copy-mode entry action to `leader [` by default (overridable as
`keys.bind.copy-mode`), and in copy mode bind `v` to begin selection, `V` to line selection,
`Ctrl+V` to rectangle toggle, and `y` to yank-and-cancel, matching the user's tmux vi config.

### R6 — Viewer isolation and lifecycle

WHILE copy mode is active
THE SYSTEM SHALL keep its cursor, selection, viewport and yanked text private to the viewer that
entered it; any other viewer SHALL see unchanged content and scroll; changing tab, pane focus,
layout, or viewer size SHALL exit copy mode for that viewer, and closing the session or ending
it SHALL discard copy mode without restoring anything from disk.

## Non-goals

| Not doing | Because |
|---|---|
| copy-mode search (`/`, `?`, `n`, `N`) | the request is visual selection and yank, not searchable scrollback |
| numeric prefixes or marks, or `W`/`B`/`E` WORD motions | keeps the copy-mode key table small and bounded; basic `w`/`e`/`b` word motions were added by `specs/copy-mode-word-motions` |
| custom copy commands (`copy-pipe`, `copy-command`) or mouse-driven copy mode | the request is tmux-style keyboard selection; existing mouse drag/copy stays unchanged |
| prompt/CLI/headless copy mode | copy mode is interactive per-viewer state, not a session mutation |
| copying into a remote machine's clipboard | yank belongs to the viewer's own host clipboard |

## Open questions

| Question | Recommended answer | Decision |
|---|---|---|
| What does `y`/`Enter` do with no selection? | no-op, stay in copy mode | decided: no-op; the user selects before yanking |
| What does Escape do when a selection exists? | clear the selection, keep copy mode | decided: clear selection; a second Escape exits |
| Does linewise yank include a trailing newline? | no; strip trailing blanks per line, join soft-wrapped rows continuously and hard line ends with `\n`, matching existing copy extraction | decided: no trailing newline |
| Should rectangle yank trim trailing spaces? | no; pad each row to the selected column width so the block stays square | decided: preserve rectangular width |
| Is `leader [` the entry even when the user's tmux prefix is `Ctrl+Space`? | yes; sodium's leader is configurable and `leader [` matches tmux's default copy-mode binding | decided: default `leader [`; override via `keys.bind.copy-mode` |
