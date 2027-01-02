# Drag selection across scrollback — requirements

## Problem

Dragging in the native client starts a selection on the visible cells, but the selection keeps
viewport-relative coordinates. Scrolling the pane with the mouse wheel while holding the selection
button changes the cells under those coordinates instead of extending the selection, so text across
several scrollback screens cannot be selected or copied.

## Users

| Who | What they need |
|---|---|
| Native client user | Hold the left button, wheel through pane history, and have the selection grow across the scrolled content |
| Copying user | `ctrl+shift+c` / `ctrl+insert` copies every selected line, including lines that scrolled out of view |

## Requirements

### R1 — Drag selection across scrollback

WHEN the user starts a text selection in a native pane and scrolls that pane with the mouse wheel
while holding the selection button
THE SYSTEM SHALL keep the selection anchored to the content line where it began, move the moving
end by the lines actually scrolled, and highlight the selected cells as the view changes, including
lines outside the current view.

### R2 — Selection stays content-anchored

WHILE a native selection exists
THE SYSTEM SHALL keep its endpoints attached to their content lines as the pane view or output
changes, keep the highlight on the selected content, and dismiss it on the same non-copy input,
paste, copy-mode entry, view resize and focus changes as before.

### R3 — Copy full selected range

WHEN the user invokes the native copy shortcut with a selection
THE SYSTEM SHALL copy the full selected text in reading order, including selected lines outside the
current view, trimming trailing blank cells per line and excluding pane dividers and the tab/status
row.

### R4 — Pane, mouse-reporting and protocol compatibility

THE SYSTEM SHALL keep selection confined to one pane, leave application mouse reporting and its
wheel handling unchanged (Shift-drag/Shift-wheel remains native), and carry the pane scroll view
and selection-copy request over the wire with appended protocol messages and a bumped protocol
version.

## Non-goals

| Not doing | Because |
|---|---|
| timed auto-scroll when dragging past a pane edge | the reported path is wheeling while the button is held; no new timer loop is needed |
| TUI mouse selection or copy | host terminals own TUI selection; daemon copy mode stays the keyboard path |
| changing wheel speed or adding smooth scrolling | existing per-notch line steps stay unchanged |
| mouse-driven copy mode | drag selection remains the native clipboard path; keyboard copy mode is separate |
| pausing pane output during drag selection | copy mode pause remains keyboard-copy-mode-only |

## Open questions

None — the reported behavior fixes the wheel-drag extension, content anchoring, and server-backed
copy range.
