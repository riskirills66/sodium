# sodium — requirements

## Problem

A developer working on one machine and across SSH hosts needs one terminal session that keeps
running when the client closes, shows tabs without borrowing screen space from sidebars, keeps
images placed on the terminal grid aligned through scrollback, and can paste a local file into a
remote shell without retyping a scp command. Today that is stitched together from a terminal
emulator, tmux, a separate image viewer and manual upload commands, and each tool fights the
others over fonts, colours, keybindings and screen real estate. The same sessions must also be
drivable headlessly: scripts need to create and inspect sessions and panes, run commands and
capture terminal output without opening a window or a TUI.

`sodium` is a single Rust workspace: a session owner that runs PTYs and terminal emulation
(`libghostty`), plus native GUI and terminal-attached (TUI) clients that render the same cell grid.

## Users

| Who | What they need |
|---|---|
| Developer on a workstation | open a terminal, create tabs, detach and reattach without losing running processes |
| Developer using SSH | attach a local client to a remote session and drop or paste files onto the terminal to upload them |
| Terminal user on a minimal host | attach to the session from any terminal when no GPU or GUI toolkit is available |
| User with a preferred shell and keys | choose their shell and whether common actions use a single chord or a tmux-style leader prefix |
| Script or CI job | create and inspect sessions and panes, send input, run commands and capture output from the CLI with no window or TTY |

## Product stance

- **Simple but capable.** The surface stays small and focused: tabs, auto-tiled panes, one
  cell-rendered status/tab row, config (TOML plus optional Lua overrides/plugins), Kitty graphics,
  remote upload, a tmux-like command prompt and headless CLI control of sessions, panes and the
  processes inside them. Every feature must earn its screen space and code against a concrete
  terminal-user need; headless capability adds commands, not extra panels.
- **BSP-style panes.** One new-pane action tiles automatically from the focused pane: when that
  pane is at least as wide as tall, the new pane opens to its right; when it is taller than wide,
  the new pane opens below it. There are no manual split-direction or layout commands.
- **Not agentic.** `sodium` is not an "agentic terminal multiplexer"; never describe it that way.
  No AI agents, agent orchestration, prompt/chat panes, workflow dashboards, plugin marketplaces or
  cloud accounts.
- **Resume is normal while the session host lives.** While the session host still holds the
  session's processes, reattaching resumes it as usual: the same tabs, live panes, scrollback and
  terminal contents are there. Restarting the public `sodiumd` frontend preserves the live host.
- **No resurrect after restart or reboot.** Once the session host exits/restarts or a machine
  reboot has ended those processes, nothing is restored from disk and attaching the session name
  starts a fresh session.
- **Kitty-like native window.** The native client is a plain OS window with only the platform's
  native title bar; no custom header bars, toolbars, sidebars or client-drawn window controls.
  Setting `chrome.enabled` to false hides the title bar, border and controls. The TUI client has no
  upload capability.

## Requirements

### R1 — Default session

WHEN `sodium` is launched without a session name
THE SYSTEM SHALL attach to the session named `default`, creating it if it does not exist.

### R2 — Named session

WHEN a session name is given on attach
THE SYSTEM SHALL attach to that named session, creating it if it does not exist.

### R3 — Resume while the server lives

WHEN a client detaches or loses its connection while the session owner still holds the session's
processes
THE SYSTEM SHALL keep the session's tabs, live panes, scrollback and terminal contents available so
a later attach resumes them unchanged.

### R4 — Resize follows the client

WHEN the attached client's window or terminal changes size
THE SYSTEM SHALL resize the panes of every tab to the grid and make each pane's new size visible
to its running program.

### R5 — New tab

WHEN the user requests a new tab
THE SYSTEM SHALL create a tab containing one pane running the resolved shell, add it to the tab
bar, make it the requesting viewer's active tab (and the session default), and leave other tabs'
panes running.

### R6 — Select tab

WHEN the user selects a tab
THE SYSTEM SHALL make it active for that viewer and display its pane layout with the tab's
focused pane; other viewers keep their own active tabs.

### R7 — Close tab

WHEN the user closes a tab
THE SYSTEM SHALL end every pane process in that tab (signalling each pane's process group where
the OS supports it) and remove the tab from the tab bar.

### R8 — Last tab closes the session

WHEN the last tab of a session is closed
THE SYSTEM SHALL end the session.

### R9 — Cell-rendered status/tab row

THE SYSTEM SHALL render the tab labels and any configured status line as character cells inside
the terminal grid using the rendering client's terminal font, never as a separate UI widget. Tab
labels use an explicit `rename-tab` title when set, otherwise the focused pane's terminal title
from OSC 0/2, otherwise its shell name (ordinal alone when none exists); configured styled tab
formats and inline foreground directives are specified in `specs/tmux-status-line`.
Unfocused panes may be dimmed by `colors.unfocused_dim`.

### R10 — No surrounding UI

THE SYSTEM SHALL NOT display sidebars, persistent session lists, dashboards, session-count badges
or a separate status HUD; configured status widgets appear only inside the single cell-rendered
status/tab row.

### R11 — No telemetry

THE SYSTEM SHALL NOT collect or transmit telemetry or usage data.

### R12 — Multiple attached viewers per session

WHEN a viewer attaches to a session that already has attached viewers
THE SYSTEM SHALL attach it to the same session alongside them and keep every existing viewer
attached, sharing tabs, pane layouts/focus and terminal contents; each viewer keeps its own active
tab and scrollback view, the grid follows the most recently active viewer's window size, and
selecting/creating/closing tabs changes only the requesting viewer's active tab (see
`specs/multi-client-attach`).

### R13 — TUI attach

WHEN the user requests TUI attach
THE SYSTEM SHALL run the client inside the host terminal and restore the host terminal's modes
and cursor when the client exits, detaches or fails.

### R14 — TUI fallback

IF no native GUI backend is available or the GUI backend fails to start
THEN THE SYSTEM SHALL attach in TUI mode instead of failing.

### R15 — Native window

WHEN the native GUI client starts with chrome enabled
THE SYSTEM SHALL use a plain native OS window with only the platform's standard title bar, without
custom header bars, toolbars, sidebars or client-drawn window controls.

### R16 — Windows native window

WHEN the native GUI client runs on Windows
THE SYSTEM SHALL use a minimal Win32 window with the standard title bar.

### R17 — Chrome disabled

WHEN `chrome.enabled` is false
THE SYSTEM SHALL create the native window without title bar, border or window controls.

### R18 — Native Kitty graphics

WHEN the active terminal emits Kitty graphics placements, including per-row virtual placements
created for Kitty unicode placeholder cells (`U+10EEEE`)
THE SYSTEM SHALL composite the images at their cell/pixel coordinates and source crops in the
native client, suppress placeholder glyph cells, and keep them aligned as the viewport scrolls
through scrollback.

### R19 — TUI Kitty forwarding

WHILE the host terminal advertises Kitty graphics support
THE TUI client SHALL forward graphics placements to the host terminal offset and clipped to their
pane rectangles so they align with the composed grid including the tab bar and never cover pane
dividers or other panes.

### R20 — TUI Kitty degradation

IF the host terminal does not advertise Kitty graphics support
THEN THE TUI client SHALL NOT emit Kitty graphics sequences and SHALL keep text rendering correct.

### R21 — Remote drop or paste uploads

WHEN a file (document, image or plaintext) or clipboard image is dropped or pasted on the native
client surface while attached to a remote SSH target
THE SYSTEM SHALL copy its bytes to the remote host.

### R22 — Remote path injection

WHEN the remote copy completes successfully
THE SYSTEM SHALL insert the shell-escaped remote path into the active terminal's input, enclosing
it in bracketed-paste markers only when the active terminal has bracketed paste mode enabled.

### R23 — Upload failure is safe

IF the remote copy fails or the copied bytes do not match the source digest
THEN THE SYSTEM SHALL insert nothing into the terminal and show an error to the user.

### R24 — Upload collision safety

IF a file with the target name already exists in the remote upload directory
THEN THE SYSTEM SHALL choose a distinct name and leave the existing file untouched.

### R25 — Upload name safety

WHEN an uploaded file name contains path separators or `..`
THE SYSTEM SHALL store the file under a single safe file name inside the remote upload directory.

### R26 — Remote SSH attach

WHEN the user attaches to a remote SSH target
THE SYSTEM SHALL run the session's processes on the remote host and provide input, resizing,
tabs, graphics and upload behavior the same as for a local attach.

### R27 — SSH failure

IF the SSH connection cannot be established or is lost
THEN THE SYSTEM SHALL report the failure in the local client and leave the remote session running.

### R28 — Configuration is loaded first

WHEN the configuration file is present
THE SYSTEM SHALL load it before starting any client or session.

### R29 — Defaults

WHEN no configuration file exists
THE SYSTEM SHALL use the defaults: chrome enabled, tabs at the top, background opacity 1.0,
upload directory `/tmp/sodium-uploads`, upload size limit 20 MiB, built-in font and colours,
automatic shell selection and the default keymap.

### R30 — Invalid configuration

IF the configuration file contains an unknown key, a value of the wrong type, a value outside its
documented range, or an invalid key binding
THEN THE SYSTEM SHALL print an error to stderr and exit non-zero without starting a client or
session.

### R31 — Configured fonts

THE SYSTEM SHALL render terminal cells and the tab bar in the native client with the configured
font family and size, using fallback glyphs for characters missing from the primary font.

### R32 — Configured colours

THE SYSTEM SHALL render terminal cells and the tab bar in the native client with the configured
foreground, background and palette colours, and the cursor with the configured cursor colour.

### R33 — Background opacity

WHEN `background.opacity` is set
THE SYSTEM SHALL render the native window background at that opacity from 0.0 (fully transparent)
to 1.0 (opaque).

### R34 — Upload directory

WHEN `upload.remote_dir` is set
THE SYSTEM SHALL use it as the directory for remote uploads instead of the default.

### R35 — Tab bar position

WHEN `tabs.position` is set
THE SYSTEM SHALL render the tab bar on that configured edge of the terminal grid.

### R36 — Configured shell

WHEN `shell` is configured and names an executable file or command on `PATH`
THE SYSTEM SHALL start new terminals with that shell.

### R37 — Automatic shell selection

WHEN `shell` is not configured
THE SYSTEM SHALL start new terminals with the first available shell in the documented platform
fallback order.

### R38 — Missing configured shell falls back

IF the configured shell does not exist or is not executable
THEN THE SYSTEM SHALL start new terminals with the first available shell in the documented
platform fallback order and SHALL NOT fail.

### R39 — No shell available

IF no shell in the fallback order is available
THEN THE SYSTEM SHALL fail to start the terminal with a clear error and leave the session
unchanged.

### R40 — Native selection colour

WHEN the user selects text by dragging in the native client
THE SYSTEM SHALL highlight the selected cells using the configured selection colour immediately as
the drag begins or changes, without waiting for terminal output or other server frames; WHEN the
user types a non-copy key or pastes into the native terminal THE SYSTEM SHALL dismiss the
selection immediately.

### R41 — Single-stroke keybinding

WHEN a client receives an input matching a keybinding configured as a single chord
THE SYSTEM SHALL perform that binding's action. A single chord may use `ctrl`/`alt`, a function
key, or `shift` with a navigation key (for example `shift+left`/`shift+right`), never plain text.

### R42 — Leader-style keybinding

WHEN a client receives the configured leader chord followed by the second key of a leader-style
binding
THE SYSTEM SHALL perform that binding's action.

### R43 — Default keymap

WHEN no keybindings are configured
THE SYSTEM SHALL use leader `ctrl+b` with `c` new tab, `n` next tab, `p` previous tab, `1`–`9`
select tab, `x` close tab, `s` new pane, `o` next pane, `k` close pane and `d` detach.

### R44 — Unbound input passes through

WHEN an input matches no binding and is not the leader chord
THE SYSTEM SHALL forward it unchanged to the active terminal.

### R45 — Literal leader

WHEN the leader chord is pressed twice in a row
THE SYSTEM SHALL send one literal leader chord to the active terminal and return to normal input.

### R46 — Unbound key after leader

WHEN the leader chord is followed by a key that is neither the leader chord nor a bound second
key
THE SYSTEM SHALL discard that key and return to normal input.

### R47 — No resurrection after restart or reboot

IF a session-host restart or machine reboot has ended the session's processes
THEN THE SYSTEM SHALL NOT restore its tabs, processes, layouts, scrollback or terminal contents
from disk, and a later attach with the same session name SHALL create a fresh session and start its
first new tab. Restarting or replacing the public `sodiumd` frontend SHALL preserve the live
session host and its sessions.

### R48 — Headless CLI control

WHEN a user runs a `sodium session ...` or `sodium pane ...` control command
THE SYSTEM SHALL execute it against the target session owner without opening a window, entering
TUI or raw mode, or requiring a TTY, and print only plain result text or errors.

### R49 — Control while attached

WHILE one or more viewers are attached to a session
THE SYSTEM SHALL accept headless control commands for that session, and control connections SHALL
NOT count as attached viewers for R12.

### R50 — Session new

WHEN the user runs `sodium session new <name>`
THE SYSTEM SHALL create a session with one running pane and no attached client.

### R51 — Session list

WHEN the user runs `sodium session list`
THE SYSTEM SHALL print one line per live session with its name, pane count and whether at least one
viewer is attached, and print nothing when no session exists.

### R52 — Session kill

WHEN the user runs `sodium session kill <name>`
THE SYSTEM SHALL close every pane in that session (terminating each pane's process and signalling
its process group where the OS supports it), remove the session and disconnect any attached
client.

### R53 — Pane list

WHEN the user runs `sodium pane list <session>`
THE SYSTEM SHALL print one line per pane with its stable pane id, its 1-based tab index, whether it
is focused and its process id.

### R54 — Pane new

WHEN the user runs `sodium pane new <session>`
THE SYSTEM SHALL add a pane to the active tab using the auto-placement of R66, focus it and print
its stable pane id without attaching.

### R55 — Pane select

WHEN the user runs `sodium pane select <session> <pane-id>`
THE SYSTEM SHALL select the tab containing that pane as the session default and focus the pane;
attached viewers on that tab see the focus change and other viewers keep their own active tab.

### R56 — Pane close

WHEN the user runs `sodium pane close <session> <pane-id>`
THE SYSTEM SHALL end that pane's process (signalling its process group where the OS supports it),
remove it and collapse the layout; IF it was the last pane of its tab THEN THE SYSTEM SHALL close
the tab; IF it was the last tab THEN THE SYSTEM SHALL end the session and disconnect any attached
client.

### R57 — Pane run

WHEN the user runs `sodium pane run <session> [--pane <pane-id>] -- <command>`
THE SYSTEM SHALL write the single `<command>` argument verbatim followed by Enter to the target
pane (the focused pane when `--pane` is omitted) and return without waiting for completion.

### R58 — Pane send

WHEN the user runs `sodium pane send <session> [--pane <pane-id>] <text>`
THE SYSTEM SHALL write `<text>` literally to the target pane without adding a newline and without
applying the client keymap.

### R59 — Pane key

WHEN the user runs `sodium pane key <session> [--pane <pane-id>] <key>`
THE SYSTEM SHALL encode that single key or chord using the active terminal modes (cursor-key mode,
xterm modifyOtherKeys and Kitty keyboard protocol flags) and write it to the target pane without
applying the client keymap.

### R60 — Pane capture

WHEN the user runs `sodium pane capture <session> [--pane <pane-id>] [--lines <n>]`
THE SYSTEM SHALL print the last `<n>` lines of the target pane's terminal output including
scrollback (the pane's visible viewport when `--lines` is omitted), excluding the tab bar, pane
dividers and other panes, with trailing blank cells removed per line and trailing blank lines
omitted.

### R61 — Control errors

IF a control command names an unknown session, tab or pane id, or `session new` names an existing
session, or an argument is invalid or over its documented limit
THEN THE SYSTEM SHALL exit non-zero, print a clear error to stderr and change nothing.

### R62 — Remote control

WHEN a headless control command is run with `--ssh <target>`
THE SYSTEM SHALL run that command against the session owner on `<target>` with the same behavior as
a local command.

### R63 — Control auto-start

WHEN a local headless control command runs and no local session owner is listening
THE SYSTEM SHALL start the local session owner and wait for readiness before executing the command.

### R64 — Native selection copy

WHEN text is selected in the native client and the copy shortcut (`ctrl+shift+c` or `ctrl+insert`)
is pressed
THE SYSTEM SHALL copy the selected terminal text to the system clipboard.

### R65 — Stable pane identity

WHEN a pane is created
THE SYSTEM SHALL assign it a daemon-unique pane id that is never reused for the daemon's lifetime
and stays valid until the pane closes, independent of its tab position.

### R66 — BSP-style auto-tiled new pane

WHEN a new pane is created in a tab
THE SYSTEM SHALL split the focused pane along its longer visual side into two equal parts,
placing the new pane to the right when the focused pane's rendered pixel width is at least its
rendered pixel height and below it otherwise, give the new pane focus, and separate panes with
one-cell dividers inside the terminal grid.

### R67 — Pane focus and cycling

WHEN a pane is focused
THE SYSTEM SHALL route terminal input to it, show the cursor only in it, and remember the focused
pane per tab; WHEN the next-pane action runs THE SYSTEM SHALL focus the next pane of the active
tab in layout order, wrapping around; WHEN a focus-left, focus-right, focus-up or focus-down
action runs THE SYSTEM SHALL focus the nearest pane in that direction whose rectangle overlaps
the focused pane on the orthogonal axis, or leave focus unchanged when none exists.

### R68 — Pane layout resize

WHEN the composed grid or a tab's pane layout changes
THE SYSTEM SHALL recompute pane rectangles inside the tab's area (excluding the tab bar and
one-cell dividers) and resize each affected pane's terminal and process to its inner rectangle.

### R69 — Pane creation failure

IF the focused pane cannot be split so each side has at least one column and one row
THEN THE SYSTEM SHALL reject the creation with a clear error and leave the layout and session
unchanged.

### R70 — Tab list

WHEN the user runs `sodium tab list <session>`
THE SYSTEM SHALL print one line per tab with its 1-based index, whether it is the session default
active tab and its pane count.

### R71 — Tab new

WHEN the user runs `sodium tab new <session>`
THE SYSTEM SHALL create a tab with one pane running the resolved shell, make it the session
default and print the tab index and new pane id separated by a tab; existing viewers keep their
own active tabs.

### R72 — Tab select

WHEN the user runs `sodium tab select <session> <index>`
THE SYSTEM SHALL make that tab the session default for new viewers and headless commands; existing
attached viewers keep their own active tabs.

### R73 — Tab close

WHEN the user runs `sodium tab close <session> <index>`
THE SYSTEM SHALL close that tab and all its panes as in R7, remapping every viewer's tab index
(viewers on the closed tab move to a remaining tab); WHEN it was the last tab THE SYSTEM SHALL end
the session and disconnect any attached client.

### R74 — Session name validation

THE SYSTEM SHALL accept session names of 1 to 64 characters matching `[A-Za-z0-9][A-Za-z0-9._-]*`;
WHEN a name is invalid THE SYSTEM SHALL reject it with a clear error and change nothing.

### R75 — Single daemon on auto-start

WHEN one or more local clients start while no daemon is listening
THE SYSTEM SHALL ensure at most one daemon owns the local socket and every other starter waits and
connects to it.

### R76 — Stale socket recovery

IF the local socket path exists but no daemon is listening
THEN THE SYSTEM SHALL remove it only when it is a socket owned by the current user and start a
fresh daemon; otherwise THE SYSTEM SHALL fail with a clear error without touching the path.

### R77 — Daemon exits with last session

WHEN the last session closes
THE SYSTEM SHALL stop the daemon and remove its local socket.

### R78 — libghostty-only terminal engine

THE SYSTEM SHALL use libghostty, built from a pinned source revision, as its only terminal engine;
IF libghostty cannot be built or initialized THEN THE SYSTEM SHALL fail with a clear error and
SHALL NOT fall back to another terminal engine.

### R79 — Capture line limit

IF `pane capture --lines` is outside 1 to 10000
THEN THE SYSTEM SHALL reject the command with a clear error and print nothing.

### R80 — Upload size limit

IF an upload's declared or received size exceeds `upload.max_mb` (default 20 MiB)
THEN THE SYSTEM SHALL abort it, remove its temp file, inject nothing and report an error.

### R81 — Kitty image limit

WHEN stored Kitty images for a session exceed 256 images or 64 MiB
THE SYSTEM SHALL evict the oldest stored images, removing their placements from clients, until
under the limit.

### R82 — Session tab and pane caps

IF creating a tab would exceed 32 tabs in a session, or creating a pane would exceed 64 panes in a
session
THEN THE SYSTEM SHALL reject it with a clear error and leave the session unchanged.

### R83 — Coalesced frame delivery

WHEN an attached client cannot consume frames as fast as the terminal changes
THE SYSTEM SHALL coalesce pending cell updates to the latest state (falling back to a full frame)
and continue reading terminal output without unbounded buffering.

### R84 — Exclusive upload temp file

WHEN an upload starts
THE SYSTEM SHALL create its temporary file exclusively in the upload directory with create-new
semantics and remove it on abort, failure or after the final file is in place.

### R85 — Native click focus

WHEN the user clicks a pane in the native client
THE SYSTEM SHALL focus that pane and route subsequent keyboard and terminal input to it.
WHEN the user left-clicks a visible tab label in the native client's status row
THE SYSTEM SHALL select that tab.

### R86 — Native mouse input

WHILE the focused pane's terminal application has mouse reporting enabled
THE SYSTEM SHALL deliver button, motion, modifier and wheel events to that application in its
active reporting format; otherwise THE SYSTEM SHALL keep native drag selection and wheel
scrollback, and Shift-drag SHALL remain native selection while reporting is active.

### R87 — Bracketed paste framing

WHEN text or local paths are pasted or dropped in the native client
THE SYSTEM SHALL bypass the keymap and wrap the payload in bracketed-paste markers only when the
focused terminal has bracketed paste mode enabled.

### R88 — Local drop and clipboard path insertion

WHEN files or directories are dropped, a file list is pasted from the clipboard, or a clipboard
image is pasted, on the native client in a local session
THE SYSTEM SHALL insert their shell-quoted local paths into the focused pane (a clipboard image
as a newly written `pasted-image-<unix_ms>.png` temp file); in a remote SSH session files and
clipboard images still upload per R21–R25.

### R89 — Native keyboard input

WHEN the native client receives printable Unicode (including surrogate pairs and AltGr), control
or Alt chords, navigation/function keys, or copy/paste shortcuts
THE SYSTEM SHALL deliver the corresponding terminal input to the focused pane, copy selected text
with `ctrl+shift+c` or `ctrl+insert`, and paste system clipboard text with `ctrl+v`,
`ctrl+shift+v` or `shift+insert`.

### R90 — Configuration hot reload

WHEN the user runs `reload-config` (or its aliases `reload`, `source-file`) from the command prompt
or `sodium command <session> reload-config`
THE SYSTEM SHALL reload the daemon's config file and apply daemon-owned settings (shell for new
panes, status templates, Lua host and plugins, unfocused-pane dimming, upload settings) to live
sessions, and signal every attached client to reload its local config and apply client-owned
settings (key bindings, tab-bar edge, chrome, font, colours, background opacity) live; WHEN the
daemon's config or Lua is invalid THE SYSTEM SHALL fail the command with the loader message and
leave all running settings unchanged.

## Non-goals

| Not doing | Because |
|---|---|
| built-in AI agents, agent orchestration, prompt/chat panes, workflow dashboards, cloud accounts, sync | sodium is deliberately not an agentic terminal multiplexer; the brief forbids AI/cloud features and clutter |
| describing or marketing sodium as an agentic terminal multiplexer | the product is simple and capable, not an agent harness |
| sidebars, drawers, separate status bars/HUD, dashboards, session badges, a persistent session list | the brief requires zero session indicators; sessions are addressed by name; configured widgets live only in the single cell status/tab row |
| local file upload | local drops, file-list pastes and pasted clipboard images insert shell-quoted local paths (R88); only remote SSH targets upload (R21) |
| independent per-viewer pane layout or terminal state | viewers share tabs, pane layouts and terminal contents; only each viewer's active tab and scrollback view are independent (`specs/multi-client-attach`) |
| session resurrection after a session-host restart or machine reboot | that restart or reboot ends the processes; no tabs, processes, layouts, scrollback or terminal contents are restored from disk (R47) |
| manual split-direction commands | panes auto-split BSP-style from the single new-pane action; tiled pane `resize-pane`/`swap-pane` are specified in `specs/pane-resize-swap`, and zoom/floating panes in `specs/pane-zoom-floating` |
| starting a pane without its shell (`pane new -- command`) | panes run the resolved shell; commands are sent with `pane run` |
| controlling arbitrary connected apps or a plugin automation API like Rex app control | sodium commands only its own sessions, panes and processes; local Lua plugins are user scripts under the config directory, not an app-automation platform or marketplace |
| JSON or coloured CLI output | headless output stays plain line-oriented text/tab-separated fields for simple scripting; no serialization dependency |
| configurable action set or runtime keymap editing | the action set is fixed by the product; bindings are configured at startup |
| translations | the repository has no localization and the brief asks for none |
| clipboard image/file paste in the TUI client | the host terminal owns the TUI clipboard; only the native client surface can intercept files and images |
| custom window chrome, header bars, toolbars, client-drawn title bars or in-window widgets | the native client uses only the platform title bar (or hides it); no custom UI chrome |
| uploading files larger than the configured `upload.max_mb` limit | default limit is 20 MiB and users may raise it in config |

## Open questions

| Question | Recommended answer | Decision |
|---|---|---|
| Does attaching to a missing named session create it? | yes, same as `default` | decided: yes |
| Who owns appearance config on a remote attach? | the local client owns chrome, font, colours, opacity and tab-bar edge; the remote session owner owns shell and upload directory | decided |
| What happens when the configured shell is missing? | fall back through the documented order, never fail if any shell exists | decided: yes |
| What happens when a second client attaches to a busy session? | reject with a message and leave the session untouched | decided |
| Are local file drops uploaded? | no; local drops and file-list pastes insert quoted local paths (R88), while remote SSH targets upload (R21) | decided: local path, remote upload |
| Is config parsing strict? | yes: unknown keys, bad types, out-of-range values and bad key bindings fail startup | decided: yes |
| May a single-stroke binding be a bare printable key? | no; single-stroke bindings need ctrl or alt or be a function key, so typing is never stolen; bare keys are valid only as the second stroke of a leader binding | decided: no bare printable single-stroke keys |
| Which keybinding actions exist? | `new-tab`, `new-pane`, `next-tab`, `prev-tab`, `select-tab-1`…`select-tab-9`, `close-tab`, `next-pane`, `focus-left`, `focus-right`, `focus-up`, `focus-down`, `resize-{left,right,up,down}-{1,5}`, `swap-pane-up`, `swap-pane-down`, `close-pane`, `zoom-pane`, `new-floating-pane`, `detach` | decided |
| Is the tab bar shown with only one tab? | yes, always one row so layout does not jump | decided: yes |
| What happens on closing the last tab? | the session ends | decided |
| Are upload paths shell-escaped per shell? | yes, by the resolved shell family | decided: yes |
| What does resume do while the server still has the processes? | normal reattach: the same tabs, live panes, scrollback and terminal contents | decided: normal resume |
| Does “resume” restore sessions after a session-host restart or machine reboot? | no — those processes are gone and sessions are not resurrected from disk; restarting the public daemon frontend preserves the live session host | decided: no resurrection |
| Should sodium be described as an agentic terminal multiplexer? | no — never use “agentic” in docs, strings or descriptions | decided: no |
| Are pane and tab different things? | yes — a tab holds an auto-tiled layout of one or more panes; CLI targets panes by stable pane id and tabs by 1-based index | decided |
| How does one new-pane action place the pane? | split the focused pane; new pane goes right if the focused pane is at least as wide as tall, otherwise below; equal split; new pane focused | decided |
| Does the CLI use indices or stable ids for panes? | stable daemon-unique pane ids; tab position is separate display data | decided |
| Can panes be split manually in other directions, resized, or swapped? | no manual split direction — automatic BSP-style placement only; resize and swap are specified in `specs/pane-resize-swap`, zoom and the single centered floating pane in `specs/pane-zoom-floating` | decided |
| Does selection copy text? | yes — native `ctrl+shift+c` copies the selected text; TUI copy stays with the host terminal | decided |
| What happens to processes on pane/session close? | terminate the pane process and its process group where supported; detached descendants may survive | decided |
| What is the daemon's lifetime? | exits when the last session closes; auto-start is singleton with stale-socket recovery | decided |
| What terminal engine is used? | libghostty only, built from a pinned source revision; no fallback engine | decided |
| Is CLI output JSON? | no — plain text/TSV only | decided |
| Does `pane run` accept multiple arguments? | no — exactly one verbatim `<command>` argument after `--`; shell quoting is the caller's | decided |
| Can headless control run while a client is attached? | yes — control connections are separate and do not consume the attached slot | decided |
| Does `pane run` wait for the command to finish? | no — it writes the command line plus Enter and returns; inspect with `pane capture` | decided |
| Does `pane new` start a direct command? | no — it starts the resolved shell; commands use `pane run` | decided |
| What is CLI output shaped like? | plain line-oriented text and tab-separated fields, raw capture text, no colours or decorative UI | decided |
| Does a local control command auto-start the daemon? | yes, same as attach | decided |
| Does `--ssh` work for headless commands? | yes, same target semantics as attach | decided |
| What native window chrome is used? | plain native OS window with only the platform title bar; hidden when `chrome.enabled` is false | decided |
| Can the TUI upload files? | no; only the native client intercepts drops/pastes | decided |
| What is the default upload size limit? | `upload.max_mb` default 20 MiB; configurable in the config file | decided |
| Is Kitty rendering in v0.1? | yes; daemon tracking plus TUI forwarding (clipped per pane) and native compositing | decided |
| Which native clients are in v0.1? | the Windows native client plus TUI and headless CLI; Linux GTK4 followed in 0.11.0 and macOS AppKit remains later | decided |
| Does `super` or punctuation appear in keybindings? | no; modifiers are `ctrl`, `alt`, `shift`; keys are ASCII letters/digits, function keys and named terminal keys | decided |
