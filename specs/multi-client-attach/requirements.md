# Multi-viewer sessions — requirements

## Problem

Today a second GUI or TUI viewer that attaches to a session that already has a viewer is rejected
with `session '<name>' is already attached`; the first viewer must detach first. tmux lets several
terminals attach to one session at once. A user who wants the same panes visible in a second window
(mirroring, debugging, pair viewing, or a second machine over SSH) has to detach the first viewer,
which hides it.

## Users

| Who | What they need |
|---|---|
| Same user with two windows/terminals | Attach a second viewer to a running session without detaching the first; both show and drive the same panes |
| Pair viewer | Watch a session live from another terminal/SSH client while the owner keeps typing |

## Requirements

### R1 — Attach alongside existing viewers

WHEN a viewer attaches to a session name that already has one or more attached viewers
THE SYSTEM SHALL attach the new viewer to the same session and keep every existing viewer attached.

### R2 — Shared tabs, per-viewer active tab

WHILE several viewers are attached to one session
THE SYSTEM SHALL show every viewer the same tabs, tab order, per-tab pane layout, focused pane and
terminal contents, while each viewer keeps its own active tab: changing tabs in one viewer (select,
next/prev, new tab, or a status-row click) SHALL leave every other viewer on its tab. New viewers
SHALL open the session default tab (the last tab activated by a viewer or selected by control).

### R3 — Shared input

WHEN any viewer sends keys, paste, mouse input or a command
THE SYSTEM SHALL apply it to the focused pane of that viewer's active tab once and show the result
in every viewer displaying that tab.

### R4 — Grid sized to the latest active viewer, shown undistorted

WHILE several viewers with different window sizes are attached to one session
THE SYSTEM SHALL size the session grid and the pane processes' terminals to the window size reported
by the most recently active viewer, and every viewer SHALL render that grid at its natural cell size
without stretching: extra window area is filled with the terminal background, and cells that do not
fit the viewer's window are clipped, never distorted or wrapped.

### R5 — What counts as activity

WHEN a viewer attaches, or sends keys, paste, mouse input or a command
THE SYSTEM SHALL make that viewer the most recently active viewer.
A window resize SHALL update only that viewer's reported window size; scrolling SHALL NOT change
which viewer is the most recently active viewer.

### R6 — Size follows the active viewer

WHEN the most recently active viewer's reported window size changes
THE SYSTEM SHALL resize the session grid and pane processes' terminals to that reported size.

### R7 — Active viewer leaves

IF the most recently active viewer detaches, closes or loses its connection while other viewers
remain attached
THEN THE SYSTEM SHALL make the most recently active remaining viewer the size owner and resize the
session to that viewer's reported size.

### R8 — Other viewers leave

IF a viewer that is not the size owner detaches, closes or loses its connection while others remain
attached
THEN THE SYSTEM SHALL keep the session, its size and every remaining viewer untouched.

### R9 — Last viewer leaves

WHEN the last attached viewer detaches, closes or disconnects
THE SYSTEM SHALL leave the session running with no attached viewer; attaching again later resumes
the same tabs, panes, processes and scrollback.

### R10 — Session ends

WHEN the session ends (last pane exits, last tab closes, or `session kill`)
THE SYSTEM SHALL disconnect every attached viewer with `session ended`.

### R11 — Rename reaches every viewer

WHEN a session with several attached viewers is renamed
THE SYSTEM SHALL keep every viewer attached and show each of them the new session name.

### R12 — Config reload reaches every viewer

WHEN the daemon configuration is reloaded
THE SYSTEM SHALL tell every attached viewer to reload its local client configuration; each viewer's
keymap, command prompt and selection SHALL stay local to that viewer.

### R13 — Per-viewer scrollback view

WHILE viewers are attached to a session
THE SYSTEM SHALL give each viewer its own scrollback view of the focused pane; scrolling up or down
in one viewer SHALL move only that viewer's view and SHALL NOT move any other viewer's view.

### R14 — Scrolled view stays pinned to content

WHILE a viewer is scrolled up from the live bottom
new terminal output in the focused pane SHALL NOT change the rows that viewer sees; output continues
to append below, and scrolling down to the bottom resumes following live output.

### R15 — Input returns only the sender to the live bottom

WHEN a viewer that is scrolled up sends keys, paste or mouse input to the pane
THE SYSTEM SHALL return only that viewer to the live bottom; every other viewer's view SHALL stay
where it was.

### R16 — View changes reset scroll

WHEN a viewer changes its own active tab
THE SYSTEM SHALL return only that viewer's scrollback view to the live bottom; WHEN a shared
focused pane/tab layout changes, a shared tab closes, or the session grid is resized, THE SYSTEM
SHALL return every affected viewer's scrollback view to the live bottom.

### R17 — Scroll is clamped

EVERY viewer's scrollback view SHALL be clamped to the available scrollback: never above the oldest
retained line and never below the live bottom.

### R18 — Graphics delivered to every viewer

WHILE several viewers are attached
THE SYSTEM SHALL deliver complete Kitty graphics state (images, placements and removals) to every
viewer that supports graphics, including a viewer that attaches after the image was created; a
viewer that does not support graphics SHALL receive cells only and SHALL NOT deprive other viewers
of graphics.

### R19 — Tabs row position is session-wide

WHEN any viewer reports a tabs row position (on attach or config reload)
THE SYSTEM SHALL apply it to the session so every viewer shows the tabs row in that position.

### R20 — Control connections

Headless control connections SHALL keep working regardless of how many viewers are attached and
SHALL NOT count as attached viewers.

### R21 — Protocol version guard

WHEN a client connects with a protocol version other than the daemon's
THE SYSTEM SHALL reject the attach with `unsupported protocol version <n>` and leave the session and
every attached viewer unchanged.

### R22 — Single-viewer flows unchanged

WHEN a viewer attaches to an absent session name
THE SYSTEM SHALL create a new session with one tab and one pane and attach the viewer, as today
(never resurrecting processes from a previous daemon run).

## Non-goals

| Not doing | Because |
|---|---|
| per-viewer pane layout, focus or terminal buffer | tabs/panes/terminals are shared; only the active tab and scrollback view are per viewer |
| take-over / kick on attach | the user explicitly rejected kicking the previous viewer; attaching never removes anyone |
| configurable size policy (`window-size`-style setting) | one fixed policy (latest active viewer) chosen for now; add a setting only when asked |
| viewer list, badges, dashboards or extra chrome | product stance: no clutter beyond the existing status/tab row; each viewer renders its own active-tab highlight in that row |
| daemon-side copy mode, selection or searchable scrollback | only the per-viewer scroll position is requested; selection stays client-local |
| session persistence or resurrection | daemon state stays in memory |

## Open questions

| Question | Recommended answer | Decision |
|---|---|---|
| Which window size owns the shared grid when viewers differ? | smallest (nothing clipped) | decided: latest active viewer's size, others letterbox/clip |
| Does one viewer scrolling move the others? | per-viewer view like tmux copy mode | decided: per-viewer scroll, pinned to content; other viewers unaffected |
