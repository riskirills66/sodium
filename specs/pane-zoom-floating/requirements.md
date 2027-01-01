# Pane zoom and floating pane — requirements

## Problem

A busy tab splits its content area between several panes, so the focused pane cannot use the
whole screen for a wide log, editor or build output, and there is no way to pop one pane above
the tiled layout for a quick look while keeping the others alive. Today the only layout action
creates another tiled split.

## Users

| Who | What they need |
|---|---|
| Terminal user in a split tab | temporarily give the focused pane the full content area and return to the exact tiled layout |
| Terminal user running a secondary task | open one pane above the tiled layout without changing the tile geometry, interact with it, and close it |

## Requirements

### R1 — Zoom fills the content area

WHEN the user toggles zoom on a pane
THE SYSTEM SHALL render only that pane across the tab's full content area (keeping the tab/status
row) and resize its terminal and PTY to that area; toggling zoom again SHALL restore the previous
tiled layout and resize every pane back to its tile.

### R2 — Zoom follows focus and structural changes

WHEN a zoomed tab changes focus to another pane, splits a pane, or switches tabs
THE SYSTEM SHALL clear zoom when focus moves away or a split happens (a split unzooms and then
splits the underlying tile), keep each tab's zoom state while another tab is active, and keep the
zoomed pane filling the content area across client resizes until zoom is cleared.

### R3 — Floating pane opens above tiles

WHEN the user opens a floating pane in a tab
THE SYSTEM SHALL create a new pane in a centered bordered rectangle over the existing tiled
layout, focus it, leave the tiled layout geometry unchanged, and reject a second floating pane in
the same tab without changing state.

### R4 — Floating pane participates in pane lifecycle

WHEN a floating pane exists
THE SYSTEM SHALL allow terminal input, mouse focus, pane cycling/selection, resize, capture, and
close on it; closing a floating pane SHALL leave the tiled layout intact, and closing the last
tiled pane of a tab that still has a floating pane SHALL promote the floating pane to the tab's
tiled pane instead of ending the tab.

### R5 — Headless control

WHEN a script runs `sodium pane zoom <session> [--pane <pane-id>]` or
`sodium pane new-floating <session>`
THE SYSTEM SHALL toggle zoom on the target pane (selecting its tab/pane when targeted) or create
and focus a floating pane, returning the same plain-line contract as the existing pane commands
(exit 2 on invalid usage, exit 1 with a plain error on state failure, `new-floating` printing
the new pane id).

### R6 — Prompt commands, keybindings and protocol

WHEN the user runs `zoom-pane` or `new-floating-pane` from the command prompt, or presses the
default leader bindings `leader z` (zoom) / `leader f` (floating), or a client sends the new
commands over the wire
THE SYSTEM SHALL perform the same zoom/floating actions and report how to fix invalid requests;
the protocol SHALL carry the new keymap commands without breaking existing message tags.

### R7 — Rendering stays clipped and readable

WHILE a floating pane is visible
THE SYSTEM SHALL draw its border and contents over the tiles so underlying pane text is covered
and Kitty image placements from tiled panes never paint over the floating rectangle, while
floating-pane images clip to its inner rectangle and a zoomed pane's images clip to the content
area.

## Non-goals

| Not doing | Because |
|---|---|
| moving/resizing floating panes interactively or storing arbitrary rectangles | the request is a single floating pane, not a window manager; fixed centered geometry keeps state, resize and mouse focus deterministic |
| multiple floating panes per tab | one overlay keeps focus order and compositing unambiguous; close and reopen to switch |
| tmux `resize-pane` ratios/manual split directions | only zoom and floating are requested; BSP auto-placement remains the tile rule |
| `display-popup` command execution semantics | floating panes are persistent terminal panes, not command popups |

## Open questions

| Question | Recommended answer | Decision |
|---|---|---|
| Does zoom hide the tab/status row? | no — the single status/tab row stays, matching the existing always-present row | decided: keep the row; "content area" is full screen minus row |
| Can the floating pane be zoomed? | yes — zoom fills the content area with the focused pane whether tiled or floating | decided: yes |
| What happens when a floating pane exists and a tiled pane is split? | the split applies to the focused tile (error if the floating pane is focused), clears zoom, and keeps the floating overlay | decided: as stated |
| How many floating panes per tab? | one | decided: one |
