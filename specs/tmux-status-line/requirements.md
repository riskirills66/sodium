# tmux status line — requirements

## Problem

The single status/tab row renders plain default-foreground text (`N:title` tabs, plain
`status.left`/`status.right`) with the active tab reversed. The user's tmux status line uses
coloured inline segments, Nerd Font icons, a dot for the current window, truncated inactive
window titles, truncated paths, and `window-status-separator ""`; sodium cannot express that.

## Users

| Who | What they need |
|---|---|
| tmux user porting `~/.config/tmux/tmux.conf` | the top line (windows/tabs + right status) coloured and formatted like their tmux status line |

## Requirements

### R1 — Inline foreground colours in formats

WHEN `status.left`, `status.right`, `tabs.format` or `tabs.current_format` contains
`#[fg=#rrggbb]`
THE SYSTEM SHALL render following characters in that RGB colour until another directive; the
system SHALL support `#[fg=default]` to reset to the default foreground, and reject malformed or
unsupported style directives at config load.

### R2 — Configurable styled tab formats

WHEN either `tabs.format` (inactive tabs) or `tabs.current_format` (active tab) is configured
THE SYSTEM SHALL render each tab with that template instead of the legacy `N:title` labels, with
no separator beyond the template text, keeping the active tab visible when tabs overflow; WHEN
both are unset the legacy tab labels and active-tab reverse video remain.

### R3 — Tokens and filters

THE SYSTEM SHALL provide `#{index}` / `#{title}` aliases for `#{tab_index}` / `#{tab_title}`,
preserve all existing status tokens, and support `|headN` (first N characters plus `...` when
longer) and `|tailN` (when longer than N characters, `...` plus the last N-3 characters) filters
on any token, e.g. `#{title|head5}`, `#{cwd|tail15}`.

### R4 — tmux config mapping

THE USER CONFIG SHALL map the tmux `window-status-format`, `window-status-current-format` and
`status-right` (with `whoami`, host, folder icon, truncated pane_current_path) to sodium `[tabs]`
and `[status]` formats without executing shell commands from format strings.

### R5 — Clickable tab labels

WHEN the user left-clicks a visible tab label in the status row of the native client
THE SYSTEM SHALL select that tab; clicks on the active tab, left/right status text, separators,
or blanks SHALL do nothing.

### R6 — Bounded tab title width

THE SYSTEM SHALL bound rendered tab title text to `tabs.max_title_width` cells (default 24,
range `4..=128`, with `...` included in the width) for `#{title}`/`#{tab_title}` tokens, including
explicit filter output, and for legacy `N:title` labels; shorter titles remain unchanged and
non-title tab template text is not truncated.

## Non-goals

| Not doing | Because |
|---|---|
| `#(...)` shell command execution in status formats | unsafe/non-portable; sodium tokens cover user, host, cwd |
| background colours or tmux attribute directives (`#[bg=…]`, `bold`, etc.) | user config uses foreground only |
| changing legacy tab labels or status semantics when new formats are unset | existing configs must look unchanged |
| status-left/right length options, separators, status-justify | sodium's row layout already anchors left/tabs/right |

## Open questions

| Question | Recommended answer | Decision |
|---|---|---|
| What happens if only one tab format is set? | the other state uses the same template as fallback | decided: fallback to the set template |
| Does a custom format still add a space between tabs? | no; tmux separator is empty and template text owns spacing | decided: no extra separator |
| Does `|tail15` match tmux's awk off-by-one? | no; it keeps at most 15 characters (`...` + last 12) | decided: clean max width |
| Are old `#{tab}`/`#{tab_title}` tokens changed? | no; new aliases/filters are additive | decided: additive |
