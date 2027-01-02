# Keyboard scroll bindings — requirements

## Problem

Scrollback exists and the mouse wheel moves a viewer's view, but a keyboard-only user cannot
scroll the focused pane or jump to the top/bottom without a mouse. Normal-mode `g`/`G` and
`ctrl+d`/`ctrl+u` do not reach scrollback; only copy mode has those keys.

## Users

| Who | What they need |
|---|---|
| Keyboard terminal user | scroll the focused pane's history by half a page and jump to the oldest/newest line using tmux-style leader bindings |
| tmux user | `leader ctrl+u`/`leader ctrl+d` and `leader g`/`leader G` work in both GUI and TUI without entering copy mode |

## Requirements

### R1 — Default keyboard scroll bindings

THE SYSTEM SHALL bind `scroll-up` to `leader ctrl+u`, `scroll-down` to `leader ctrl+d`,
`scroll-top` to `leader g`, and `scroll-bottom` to `leader G` by default, and SHALL allow each
binding to be overridden under `keys.bind.<action>`.

### R2 — Half-page and absolute scrollback movement

WHEN the user presses a scroll binding in normal mode
THE SYSTEM SHALL move that viewer's focused-pane view up/down by half the pane's visible height
for `scroll-up`/`scroll-down`, to the oldest line for `scroll-top`, or to the live bottom for
`scroll-bottom`, clamping to the available scrollback and showing the same per-viewer view as
wheel scrolling without changing the pane PTY or another viewer's view.

### R3 — Non-activity and copy-mode isolation

WHILE keyboard scrolling a viewer
THE SYSTEM SHALL NOT mark that viewer as the active size owner (same as wheel scrolling), SHALL
leave copy-mode `ctrl+u`/`ctrl+d`/`g`/`G` cursor movement unchanged while copy mode is active,
and SHALL preserve existing input/view-change scroll resets.

### R4 — Protocol and client parity

THE SYSTEM SHALL carry the four scroll commands over the wire with appended tags, bump the
protocol version, and make `leader G` (shift+g / uppercase `G`) and the other scroll bindings
work in both the native GUI and TUI keymaps.

## Non-goals

| Not doing | Because |
|---|---|
| configurable scroll amounts or smooth scrolling | half-page and start/end are the requested defaults; existing keymap config can change bindings but not the unit |
| horizontal scrolling or status scroll indicator | scrollback is vertical and the status row stays as-is |
| entering copy mode from scroll keys | copy mode remains `leader [`; scroll bindings only move the view |
| changing mouse-wheel behavior | wheel scrolling already uses the same per-viewer view |
