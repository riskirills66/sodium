# Pane resize and swap — requirements

## Problem

BSP panes split evenly and cannot be resized, so a focused pane cannot be made wider or taller
than its current share. Panes also cannot exchange positions without closing and recreating
shells, unlike tmux `resize-pane` and `swap-pane`.

## Users

| Who | What they need |
|---|---|
| Terminal user in a split tab | move the focused pane's border by one or five cells in an arrow direction and keep the new ratio |
| tmux user | use the tmux default split-resize and swap-pane keybindings plus prompt/CLI commands |

## Requirements

### R1 — Resize changes layout ratios and PTY sizes

WHEN the user resizes the focused tiled pane left/right/up/down by N cells
THE SYSTEM SHALL move the nearest matching border in that direction by N cells (the arrow moves
the border itself, independent of which side contains the focused pane, so opposite arrows grow
and shrink it), clamp both sides to their subtree minimum sizes, preserve the new ratio across
window resizes, and resize every affected terminal and PTY; WHEN no split on that axis exists or
the border is already at its limit THE SYSTEM SHALL make no change.

### R2 — tmux keybindings and modified leader chords

THE SYSTEM SHALL support leader bindings followed by modified chords (`leader ctrl+left`,
`leader alt+left`, …) and SHALL default resize bindings to tmux defaults: `leader ctrl+arrow`
resizes by 1 cell and `leader alt+arrow` resizes by 5 cells in each direction, configured through
`resize-left-1`, `resize-left-5`, `resize-right-1`, `resize-right-5`, `resize-up-1`,
`resize-up-5`, `resize-down-1` and `resize-down-5`.

WHILE a resize chord is held after the leader (repeated keydown events with the same chord), THE
SYSTEM SHALL repeat that resize action without pressing the leader again; any different chord
SHALL leave repeat mode and be processed normally, and non-resize actions SHALL NOT enter repeat
mode.

### R3 — Pane swap positions

WHEN the user swaps the focused tiled pane up or down
THE SYSTEM SHALL swap its layout position with the previous (`up`) or next (`down`) pane in
depth-first layout order (wrapping at the ends), keep pane ids/processes and focus on the same
pane, keep split ratios in place, and resize affected PTYs.

### R4 — tmux swap keybindings

THE SYSTEM SHALL bind `swap-pane-up` to `leader {` and `swap-pane-down` to `leader }` by default,
matching tmux's default swap-pane bindings.

### R5 — Prompt commands

WHEN the user runs `resize-pane -L|-R|-U|-D [cells]` (default 1, `1..=1000`) or
`swap-pane -U|-D` from the prompt/`sodium command`
THE SYSTEM SHALL perform the action on the focused pane and report success or a clear no-op/error
message; `resize-pane -Z` SHALL remain an alias for toggling zoom.

### R6 — Headless CLI and protocol

WHEN a script runs `sodium pane resize <session> [--pane <id>] <left|right|up|down> [cells]` or
`sodium pane swap <session> [--pane <id>] <up|down>`
THE SYSTEM SHALL perform the same action (selecting the target pane's tab when `--pane` is
given), use the existing plain-output/exit-code contract, and carry the new keyboard commands and
control actions on the wire; floating panes and zoom remain valid (resizing/swap targets must be
tiled panes).

## Non-goals

| Not doing | Because |
|---|---|
| mouse drag border resize | tmux keyboard/command resize is requested; no drag protocol is needed |
| resizing/moving floating panes | floating geometry is fixed centered 3/4; only tiled panes are resized/swapped |
| absolute size/percentage resize (`-x`, `-y`) | tmux cell-step resize covers the requested feature |
| arbitrary tmux `bind -r` repeat for every action | only resize actions latch for held-key repeat |
| swapping panes by arbitrary source/destination ids | `swap-pane -U/-D` and layout-order swap cover position swapping |

## Open questions

| Question | Recommended answer | Decision |
|---|---|---|
| Does the opposite arrow shrink the focused pane? | yes; arrows move the nearest matching-axis border in that direction, so the near-side pane shrinks and the far-side pane grows; no-op only with no split on that axis or at the minimum | decided: yes |
| Does swap-pane wrap at layout ends? | yes, like next-pane cycling | decided: wrap |
| Can a floating pane be resized/swapped? | no; report a clear error asking to focus a tiled pane | decided: error |
| Does resizing while zoomed work? | yes, updates the hidden ratio; zoom stays full-content until unzoom | decided: yes |
