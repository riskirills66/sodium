# Copy-mode word motions and terminal pause — requirements

## Problem

Copy mode can move by cell, line, page and history jump, but selecting text word by word still
needs many arrow presses. While a viewer reads scrollback in copy mode, a running pane keeps
producing output, so the frozen-looking selection is actually moving under the cursor.

## Users

| Who | What they need |
|---|---|
| vim copy-mode user | `w`, `e` and `b` move the cursor by words so text can be yanked without counting cells |
| terminal user reading running logs | entering copy mode pauses the pane's output so the text being selected stays still |

## Requirements

### R1 — Word motions across scrollback

WHILE copy mode is active
WHEN the user presses `w`, `e` or `b`
THE SYSTEM SHALL move the copy cursor to the start of the next word (`w`), the end of the current
or next word (`e`), or the start of the current or previous word (`b`), treating each run of
alphanumeric/underscore cells and each run of non-blank punctuation cells as a word separated by
blank cells, wrapping across lines, extending an active selection, and clamping to the pane's
available content while keeping the cursor visible.

### R2 — Vi bindings and protocol parity

THE SYSTEM SHALL bind plain `w`, `e` and `b` to the word motions in copy mode for both the native
GUI and TUI, preserve `Ctrl+B` as page up, and carry the three actions over the wire with appended
protocol values and a bumped protocol version.

### R3 — Terminal pause during copy mode

WHILE any viewer has copy mode active on a pane
THE SYSTEM SHALL pause that pane's terminal output so new PTY output is not fed into the terminal
grid or scrollback, keeping the displayed content fixed for every viewer until copy mode ends;
WHEN the last copy mode on that pane ends THE SYSTEM SHALL resume pumping and feed the buffered
output normally.

### R4 — Pause scope and lifecycle

THE SYSTEM SHALL scope the pause to the pane whose copy mode is active and release it whenever
copy mode ends by yank, cancel, selection exit, view/tab/pane/layout/size change or viewer
disconnect, without pausing other panes, signalling the process, or persisting any copy-mode or
pause state.

## Non-goals

| Not doing | Because |
|---|---|
| `W`/`E`/`B` WORD motions, numeric prefixes, marks or search | the request names `w`/`e`/`b`; copy mode stays a bounded vi table |
| stopping or killing the pane process while paused | pausing terminal output freezes the screen without changing process lifetime; the PTY buffers until resume |
| configurable word separators or word-class settings | a fixed vi-like word definition covers terminal text without new config |
| pausing other panes or the whole session | only the copied pane's content needs to stay still |

## Open questions

| Question | Recommended answer | Decision |
|---|---|---|
| What counts as a word? | vi-like: runs of alphanumeric/underscore cells, or runs of non-blank punctuation cells, separated by blank cells | decided: vi-like word and punctuation runs |
| Does pausing stop the process? | no; stop feeding PTY output into the terminal and resume on exit | decided: pause output pump, keep process running |
| Where does buffered output go while paused? | stay in the PTY pipe/channel and be pumped on resume | decided: buffered, not dropped |
| Are uppercase WORD motions included? | no | decided: only `w`/`e`/`b` |
