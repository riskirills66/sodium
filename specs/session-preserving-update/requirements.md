# Session-preserving update — requirements

## Problem

Updating sodium currently closes the daemon that owns every PTY and terminal buffer, so an update
kills live shells and loses tabs, layouts and scrollback. Users accept that client windows and the
public daemon restart during an update, but running sessions must stay alive.

## Users

| Who | What they need |
|---|---|
| User installing a new sodium release | restart clients/daemon for the update without losing running terminals |
| User closing and reopening a window | reattach to the same tabs, panes, processes and scrollback |

## Requirements

### R1 — Frontend restart keeps sessions

WHEN the public `sodiumd` frontend exits, is killed, or is replaced
THE SYSTEM SHALL keep the private session host and its live sessions, processes, terminal contents
and scrollback running.

### R2 — Reconnect after restart

WHEN a client starts after a frontend restart and a session host still holds sessions
THE SYSTEM SHALL start or attach through a new public frontend and show the same sessions and
stable pane process ids.

### R3 — Host and frontend lifecycle

WHEN the last session closes
THE SYSTEM SHALL exit the session host and then the public frontend; WHILE an auto-started frontend
has no clients THE SYSTEM SHALL exit the frontend after a short idle period while the host keeps
detached sessions alive; a manually launched frontend SHALL remain until the host exits.

### R4 — Windows setup update preserves sessions

WHEN the Windows setup EXE updates an existing installation while sessions are running
THE SYSTEM SHALL replace client binaries without killing the running session host or an older
daemon, so reopened clients attach to the existing sessions; a newly installed daemon binary SHALL
be used once no older daemon owns the public endpoint.

### R5 — No resurrection

IF the session host exits or the machine reboots
THEN THE SYSTEM SHALL NOT restore sessions, processes, layouts, scrollback or terminal contents
from disk.

### R6 — Host startup failure

IF the session host cannot start
THEN THE SYSTEM SHALL fail the public frontend with a clear daemon-start error and not leave the
public endpoint listening.

## Non-goals

| Not doing | Because |
|---|---|
| hot-handoff of ConPTY handles or libghostty state into a new host process | sessions stay alive through the existing host process; transferring live terminal/PTY ownership is large and platform-specific |
| persistent session files or resurrect after the host exits | product stance forbids resurrecting dead processes (R5) |
| protocol-compatibility translation between incompatible host and client builds | the wire protocol remains v18 and the frontend proxies bytes; protocol migrations still need coordinated versions |

## Open questions

| Question | Recommended answer | Decision |
|---|---|---|
| Should the session-owning process have a distinct name? | yes, `sodium-host` from a content-addressed copy so replacing `sodiumd` cannot unlink the running host on Windows | decided: yes |
| Should auto-started frontends stay after their last client disconnects? | no; exit after 2 s idle so the next client can use the installed frontend, while host persists sessions | decided: idle exit |
| Should the installer keep versioned daemon binaries? | yes, `sodiumd-<version>.exe`, leaving a running older daemon untouched | decided: versioned daemon |
