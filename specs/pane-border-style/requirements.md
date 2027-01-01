# Pane border style — requirements

## Problem

sodium draws tiled dividers and the floating border with single-line box glyphs in the default
foreground colour, so the user's tmux look (`pane-border-lines double`,
`pane-active-border-style fg=brightred`) cannot be reproduced from `config.toml`.

## Users

| Who | What they need |
|---|---|
| tmux user porting `~/.config/tmux/tmux.conf` | double pane border lines with a bright red active-pane border, driven by sodium config |

## Requirements

### R1 — Double border line style

WHEN `panes.border_lines = "double"` is configured
THE SYSTEM SHALL draw tiled dividers as double-line box glyphs (`║`, `═`, `╠`, `╣`, `╦`, `╩`,
`╬`, `╔`, `╗`, `╚`, `╝`) and the floating-pane border as `╔╗╚╝═║`; with `"single"` (the default)
the existing single-line glyphs remain.

### R2 — Active border colour

WHEN `panes.active_border_color` is set to `#rrggbb`
THE SYSTEM SHALL render border cells adjacent to the focused pane (including junction corners)
and the floating border while the floating pane is focused in that foreground colour; other
border cells keep the default foreground; WHEN unset no border cell is recoloured.

### R3 — Config validation, reload and ownership

THE CONFIG LOADER SHALL accept `[panes]` with `border_lines` (`"single"` or `"double"`, default
`"single"`) and optional `active_border_color` (`#rrggbb`, default absent), strictly reject
unknown keys/bad values, and `reload-config` SHALL apply both to live sessions.

## Non-goals

| Not doing | Because |
|---|---|
| configurable inactive border colour or per-pane styles | only the tmux settings in the user's config are ported |
| custom border glyphs or outer window frame | sodium keeps its one-cell dividers and plain window rule |
| tmux status-bar segment styling | separate surface; this change targets pane border lines |

## Open questions

| Question | Recommended answer | Decision |
|---|---|---|
| Do junction cells next to the focused pane's corner take the active colour? | yes, so the active border stays continuous | decided: yes |
| Does the floating border use the same style/colour? | yes, active when the floating pane is focused | decided: yes |
| Should the active colour be required? | no; absent keeps the current default foreground | decided: optional |
