# sodium — design

This is a greenfield Rust workspace. Today the repository only has a placeholder crate
(`Cargo.toml` + `src/main.rs`) plus the loop tooling. The design below is the contract every task
implements; where the brief left a choice open it is decided in this file, not deferred.

## Product stance

Simple but capable, not cluttered: the shipped surface is tabs, auto-tiled panes, one
cell-rendered status/tab row (tabs, optional titles, configurable `status.left`/`status.right`
widgets), config (TOML plus optional Lua overrides/plugins), Kitty graphics, remote upload, a
tmux-like command prompt and headless CLI control of sessions, panes and their processes, and
every added feature must pay for its screen space and code against a concrete terminal-user
need. Capability adds CLI commands and opt-in cell-grid features, not separate UI panels. Panes
tile BSP-style from the single new-pane action: split the focused pane, new pane right when it is
visually at least as wide as tall, below otherwise; no manual layout commands (R66). Unfocused
panes are dimmed toward the configured background (`colors.unfocused_dim`). Never describe
`sodium` as an "agentic terminal multiplexer"; there are no agent/AI/workflow/cloud crates, no
prompt/chat panes, no plugin marketplace and no sidebars, persistent session lists, dashboards or
badges (R10, R48). Local Lua plugins are trusted user scripts next to the config file. While the
session host still holds a session's processes, resume is a normal reattach: the same tabs, live
panes, scrollback and terminal contents (R3). Restarting the public `sodiumd` frontend preserves
the host and sessions (`specs/session-preserving-update`). There is no resurrect/snapshot
persistence: after a session-host restart or machine reboot the in-memory sessions are gone and
the next attach starts fresh (R47). The native client is kitty-like in its windowing: a plain OS
window with only the platform's native title bar (hidden entirely with `chrome.enabled = false`),
no custom header bar, toolbar or in-window chrome (R15–R17). This stance constrains design and
docs as much as code.

**v0.1 scope.** The first shippable cut is the daemon, pinned libghostty, tabs with BSP panes,
TUI client (including Kitty rendering), headless CLI control and a minimal **Windows** native
client with the native title bar, Kitty compositing and drop/paste uploads. The Linux GTK4
native client uses the same kitty-like plain-window rule and shipped in 0.11.0; macOS AppKit
remains a later milestone. TUI has no upload capability (only native clients intercept OS
drops/pastes).

## Placement

### Workspace layout

Root `Cargo.toml` becomes a virtual workspace with explicit members added as each crate lands
(using `crates/*` before every crate has a manifest would fail on the empty `crates/*` directories)
and `src/main.rs` is deleted. The six crates from the brief own exactly these responsibilities:

| Crate | Owns | May depend on |
|---|---|---|
| `crates/sodium-ghostty-sys` | pinned libghostty source build/link (`build.rs` + Zig), generated bindings, safe wrapper (`Terminal` feed/resize/snapshot, modes, bracketed-paste flag, Kitty image/placement access including PNG decode callback), render-state snapshots for clients; no runtime library discovery | no workspace crate; `png` for the Ghostty PNG decode callback; build-time Zig + pinned source |
| `crates/sodium-proto` | wire message enums, cell/style/color types, length-prefixed frame codec; no Tokio, no OS calls | std only |
| `crates/sodium-core` | config load/validation, shell resolution, session names, PTY via `portable-pty` (Unix pty/ConPTY) + process-group signals via `nix` on Unix, terminal session state, BSP pane layout tree + cell-grid compositor, keymap parsing + client keymap state machine, Kitty image store/placement map with eviction, upload sink with limits, headless control operations + pane text capture, coalescing server + transports | `sodium-proto`, `sodium-ghostty-sys`, `tokio`, `toml`, `sha2`, `portable-pty`, `nix` (Unix only) |
| `crates/sodium-tui` | raw-mode host-terminal client: ANSI renderer, input decoder, Kitty APC forwarding/query, terminal restore guard | `sodium-core`, `sodium-proto`, `tokio` |
| `crates/sodium-gui` | platform window/chrome backends, Windows GDI renderer for the composed grid and RGBA images, native selection, drop/clipboard upload capture | `sodium-core`, `sodium-proto`, `sodium-ghostty-sys`, `tokio`, `png`, target-only GUI crates |
| `crates/sodium-cli` | bins `sodium` and `sodiumd`; argument parsing, config load, singleton daemon auto-start + stale-socket recovery, SSH stdio bridge, GUI-then-TUI selection, headless `session`/`tab`/`pane` control commands and their plain output, error exit paths | all of the above |

`sodium-proto` stays dependency-free so TUI/GUI/daemon agree on one codec. `sodium-core` never
imports a GUI toolkit. The only place that calls libghostty is `sodium-ghostty-sys`; the daemon
emulates terminals through its safe wrapper and sends composed frames to clients.

### Existing patterns to copy

There is no Rust code to copy. Follow `AGENTS.md` and `docs/development.md`: std first, the
dependency list in **Lean** below is exhaustive, `cargo fmt`, clippy with `-D warnings`, no
`#[allow]`, no placeholders/TODOs, cfg-gate every OS-specific module with a reason, and do not add
JS to the crate.

### Build and runtime prerequisites

- **libghostty is mandatory, pinned and built from source.** `sodium-ghostty-sys` vendors Ghostty
  as a pinned submodule at `crates/sodium-ghostty-sys/vendor/ghostty` and builds its libghostty C
  library with the pinned Zig toolchain (version recorded next to the pin); `build.rs` compiles
  and links that library for the workspace. The Ghostty commit and Zig version live in
  `crates/sodium-ghostty-sys/LIBGHOSTTY_PIN`; upgrades are a deliberate commit. Rust bindings are
  generated from the pinned libghostty header and checked in (`src/bindings.rs`), never hand-written
  ABI. There is **no** runtime library discovery, no optional dynamic loader and no alternative
  terminal engine (R78). The safe wrapper exposes the surface needed by R4, R18, R19 and the GUI:
  create/resize/free terminal, feed VT bytes, snapshot cells/cursor/scrollback, expose terminal
  modes (bracketed paste, application cursor keys, mouse tracking, xterm modifyOtherKeys and Kitty
  keyboard protocol flags), encode mouse events and key chords with libghostty's encoders, collect
  Kitty images and placements by absolute
  line, and expose render-state snapshots to clients. The wrapper installs libghostty's
  `ghostty_sys_set(GHOSTTY_SYS_OPT_DECODE_PNG, ...)` callback using the `png` crate to decode
  Kitty PNG payloads to RGBA8; without it libghostty rejects PNG Kitty images. A failure to build
  is a build failure; if libghostty initialization fails at runtime, startup fails with
  `libghostty init failed: <detail>`.
- **Zig** (pinned version) is required to build libghostty; CI installs it. **SSH** uses the user's
  `ssh` binary on `PATH`; `sodium` never handles credentials itself. **PTY/ConPTY** uses the
  `portable-pty` crate (Unix pty + Windows ConPTY); `nix` on Unix supplies process-group signals.
- **Linux** native client uses GTK4 4.10+ with a plain window (no libadwaita/header bar), a custom
  snapshot widget with Pango cell rendering and GDK texture compositing, GTK event controllers
  and the XDG clipboard; building requires GTK 4.10+ development packages and `pkg-config`.
- **macOS** builds a small AppKit `NSWindow` bridge with `swiftc` from `build.rs` (standard title
  bar, no SwiftUI custom chrome); no Swift toolchain means the GUI backend is unavailable and R14
  falls back to TUI. Later milestone.
- **Windows** (v0.1) uses a minimal Win32 window with the standard title bar; no WinUI 3 and no
  custom chrome. `chrome.enabled = false` removes title bar, border and window controls.

## Configuration

### File and ownership

Config is TOML. Path resolution (R28):

| OS | Path |
|---|---|
| Linux | `$XDG_CONFIG_HOME/sodium/config.toml`, else `$HOME/.config/sodium/config.toml` |
| macOS | `$HOME/Library/Application Support/sodium/config.toml` |
| Windows | `%APPDATA%\sodium\config.toml` |

Both binaries load and strictly validate the file before doing any work (R28, R30). With no file,
all defaults apply (R29). Ownership when the client is remote (R26):

- **Client-owned** (local config): `chrome.enabled`, `font.*`, `colors.*`, `background.opacity`,
  `tabs.position`, `keys.*`. `tabs.position` is sent in the protocol handshake so the session owner
  composes the grid with the client's chosen edge (R35).
- **Daemon-owned** (config on the host running the session): `shell`, `upload.remote_dir`,
  `upload.max_mb`, `panes.*`, `status.*`, `tabs.format`, `tabs.current_format` (R34, R36, R37, R80). For a local attach both are the same file. The daemon's
  `upload.max_mb` is authoritative for remote uploads; the client streams chunks and displays the
  server's `upload too large` result instead of keeping a separate local cap.

`reload-config` (aliases `reload`, `source-file`) re-runs the strict loader in the daemon and
applies daemon-owned settings to live sessions, then sends `ReloadConfig` (protocol v5; current
wire version is 17) so each
attached viewer re-runs its own local loader and applies client-owned settings live; a viewer whose
`tabs.position` changed sends `TabsPosition`, which applies session-wide to every viewer (R90). The
reload is atomic: an invalid config or Lua fails the command with the loader message before any
state changes, and a remote daemon never reads the client's config file.

### Schema

Unknown keys or tables anywhere are errors. Missing keys take the default. Strings in `#rrggbb`
are case-insensitive hex. Numbers must be finite.

| Key | Type | Default | Validation |
|---|---|---|---|
| `chrome.enabled` | bool | `true` | — |
| `chrome.padding` | integer | `0` | `0..=256`; native client grid inner padding in pixels on all four sides |
| `chrome.padding_top` | integer | inherits `chrome.padding` | `0..=256`; top side override |
| `chrome.padding_right` | integer | inherits `chrome.padding` | `0..=256`; right side override |
| `chrome.padding_bottom` | integer | inherits `chrome.padding` | `0..=256`; bottom side override |
| `chrome.padding_left` | integer | inherits `chrome.padding` | `0..=256`; left side override |
| `font.family` | string | `"monospace"` | non-empty |
| `font.size` | float | `13.0` | finite, `> 0.0`; points |
| `font.fallback` | array of strings | `[]` | each non-empty; platform fallback is used after this list |
| `colors.palette` | array of 16 strings | built-in ANSI palette | exactly 16 `#rrggbb` |
| `colors.foreground` | string | `"#e5e5e5"` | `#rrggbb` |
| `colors.background` | string | `"#000000"` | `#rrggbb` |
| `colors.cursor` | string | `"#ffffff"` | `#rrggbb` |
| `colors.selection` | string | `"#44475a"` | `#rrggbb` |
| `background.opacity` | float | `1.0` | finite, `0.0..=1.0` |
| `tabs.position` | string | `"top"` | `top` or `bottom` |
| `tabs.format` | string, optional | absent | inactive tab styled template (`#{index}`, `#{title}`, filters, `#[fg=…]`) |
| `tabs.current_format` | string, optional | absent | active tab styled template |
| `tabs.max_title_width` | integer | `24` | `4..=128` cells; caps `#{title}`/`#{tab_title}` and legacy `N:title` title text including trailing `...` |
| `panes.border_lines` | string | `"single"` | `single` or `double`; divider/floating border glyph style |
| `panes.active_border_color` | string, optional | absent | `#rrggbb`; active-pane border foreground |
| `upload.remote_dir` | string | `"/tmp/sodium-uploads"` | non-empty, no NUL, absolute POSIX (`/…`) or Windows (`C:\…`, `\\…`) path |
| `upload.max_mb` | integer | `20` | `1..=4096`; larger uploads fail with `upload too large` |
| `shell` | string, optional | absent | non-empty, no NUL; path or command name; existence is not a config error |
| `keys.leader` | string chord | `"ctrl+b"` | direct-chord grammar; must include ctrl or alt or be `f1`–`f12` |
| `keys.bind.<action>` | string | defaults below | direct-chord grammar or `leader <key>`; known action; no duplicate sequences; no direct chord equal to the leader |

Built-in ANSI palette: `#000000`, `#cd3131`, `#0dbc79`, `#e5e510`, `#2472c8`, `#bc3fbc`, `#11a8cd`,
`#e5e5e5`, `#666666`, `#f14c4c`, `#23d18b`, `#f5f543`, `#3b8eea`, `#d670d6`, `#29b8db`, `#ffffff`.

`shell` resolution (R36–R39) lives in `sodium-core::shell`. A configured value containing `/` or
`\` is checked as a file path (executable bit on Unix; existing file with PATHEXT resolution on
Windows). A bare name is searched on `PATH` (with PATHEXT on Windows). If the configured shell
resolves, it is used (R36). Otherwise fallback order (R37, R38):

| OS | Order |
|---|---|
| Unix | `$SHELL` if executable, then `sh`, `bash`, `zsh`, `fish` on `PATH`, then `/bin/sh` if executable |
| Windows | `pwsh.exe`, `powershell.exe`, then `cmd.exe` on `PATH` (PATHEXT), then `%COMSPEC%`, then `%SystemRoot%\System32\cmd.exe` |

The fallback is logged on daemon stderr; new terminals start without failing (R38). If no candidate
exists, tab/session creation returns `no usable shell found`, injects no bytes, and leaves the
session and its tabs unchanged (R39). Shells launch in the daemon's current directory with no
arguments, except `pwsh`/`powershell`, which launch with `-NoExit -Command` to wrap the prompt and
emit OSC 9;9 for the current filesystem location; the daemon always sets `TERM=xterm-256color` and
`COLORTERM=truecolor` and removes `NO_COLOR` for panes, so the daemon launcher's environment cannot
suppress color inside them.
Status `#{cwd}` uses the live OS process cwd where available (Linux `/proc`, Windows PEB for
cmd/Unix shells) and lets shell OSC 7/OSC 9;9 override it because PowerShell `Set-Location` does
not update the OS cwd. New tabs, splits and floating panes use the shell OSC cwd when it differs
from the shell's OS cwd; otherwise a foreground descendant process cwd on Windows wins, then the
OSC/live shell cwd, then the pane's starting directory.

### Keybindings

`sodium-core::keymap` is shared by TUI and GUI clients; bindings are client-side so a remote
attach still uses the local keymap (R26, R41–R46).

A **chord** is `[modifier+]…key`, case-insensitive, modifiers `ctrl`, `alt`, `shift`, and one key
token: an ASCII letter/digit or a named key (`enter`, `tab`, `backspace`, `escape`, `space`, `up`,
`down`, `left`, `right`, `home`, `end`, `pageup`, `pagedown`, `insert`, `delete`, `f1`–`f12`). A
**direct chord** must contain `ctrl` or `alt`, be a function key, or be `shift` plus a navigation
key (`up`, `down`, `left`, `right`, `home`, `end`, `pageup`, `pagedown`, `insert`, `delete`);
`shift` alone with a letter/digit/text key is rejected. A **leader binding** is the literal token `leader` followed
by one plain key token (including one printable punctuation character, for example `:` for
`command-prompt` or `{`/`}` for swap-pane) or a modified chord such as `leader ctrl+left` /
`leader alt+down`. No `super` modifier and no direct punctuation chords exist.

Default leader is `ctrl+b` and the default action table below implements R43. Default `keys.bind`
table (each action may be overridden; missing actions keep defaults):

| Action | Default |
|---|---|
| `new-tab` | `leader c` |
| `new-pane` | `leader s` |
| `next-tab` | `leader n` |
| `prev-tab` | `leader p` |
| `select-tab-1` … `select-tab-9` | `leader 1` … `leader 9` |
| `close-tab` | `leader x` |
| `next-pane` | `leader o` |
| `focus-left`, `focus-right`, `focus-up`, `focus-down` | unbound |
| `resize-left-1`, `resize-right-1`, `resize-up-1`, `resize-down-1` | `leader ctrl+left`, `leader ctrl+right`, `leader ctrl+up`, `leader ctrl+down` |
| `resize-left-5`, `resize-right-5`, `resize-up-5`, `resize-down-5` | `leader alt+left`, `leader alt+right`, `leader alt+up`, `leader alt+down` |
| `swap-pane-up`, `swap-pane-down` | `leader {`, `leader }` |
| `close-pane` | `leader k` |
| `zoom-pane` | `leader z` |
| `new-floating-pane` | `leader f` |
| `detach` | `leader d` |
| `command-prompt` | `leader :` |

Validation rejects: unknown action, malformed chord, bare printable direct chord, `leader` binding
that is not one plain key or modified chord, duplicate direct chords, duplicate leader sequences,
duplicate with the configured leader chord, and any `leader` binding when the leader itself is
invalid (R30).

Client state machine: normal state forwards a chord unchanged when it matches nothing (R44). When
the leader chord is seen, the next chord is examined: a bound second chord performs that action
(R42); the leader chord again sends one literal leader input and returns to normal (R45); anything
else is discarded and returns to normal (R46). Actions become protocol `Command` messages
(`new-tab`, `new-pane`, `select-tab N`, `close-tab`, `next-tab`, `prev-tab`, `next-pane`,
`focus-left`, `focus-right`, `focus-up`, `focus-down`, `resize-pane`, `swap-pane`, `close-pane`,
`zoom-pane`, `new-floating-pane`, `detach`); `new-pane` and `close-pane` act on the focused pane,
`next-pane` cycles panes in layout order, the `focus-*` actions move focus to the nearest
overlapping pane in that spatial direction, and resize/swap are specified in
`specs/pane-resize-swap`. Resize actions latch a repeat state: repeated keydowns with the same
chord resend that resize without the leader until a different chord is processed normally.
Bracketed-paste content bypasses the keymap
entirely. Native GUI gets exact chords from platform key events; the TUI pushes the Kitty keyboard
protocol's disambiguate flag (`CSI > 1 u`, popped before leaving the alternate screen) and decodes
the byte stream (control bytes, `ESC` prefix = alt, common CSI/SS3 keys, F-keys, Kitty `CSI … u`
keys, printable UTF-8, bracketed paste). Non-text literal keys (modified chords, navigation, Enter,
Tab, Backspace, Escape) are forwarded to the daemon as `Message::Key` so the pane's own keyboard
mode is encoded; only plain text is forwarded as literal bytes. Chords a host terminal intercepts
or encodes ambiguously (for example `ctrl+shift+t` in a legacy terminal that ignores the Kitty
push) simply never match a different binding; the full chord set is native-GUI only. This is the
documented TUI compatibility limit. `pane key` uses the same parser but allows plain keys
(`enter`, `up`, `c`, …) and `ctrl`/`alt`/`shift` chords.

## Authorization and access

No accounts, roles or permissions. The trust boundary is the OS user and SSH authentication:

- Unix local socket in `$XDG_RUNTIME_DIR/sodium/daemon.sock` else `/tmp/sodium-<uid>/daemon.sock`,
  directory mode `0700`, socket mode `0600`.
- Windows named pipe `\\.\pipe\sodium-<user>` created with a DACL granting only the current user.
- Remote access is `ssh -T <target> sodium bridge`; remote daemon socket permissions and SSH
  authentication do the access check. No second credential is stored or handled by sodium.
- Headless control uses the same local socket/named pipe or SSH bridge and has the same authority
  as an attached client: whoever can reach the socket can list, create, kill sessions and write to
  panes (R48, R62). Control output is printed only to the caller's stdout/stderr and never logged
  or transmitted (R11).
- Uploads are written only inside `upload.remote_dir` with a sanitized single-component name and
  no overwrite (R24, R25). No path from the protocol is used directly as a filesystem path.
- No telemetry or background network calls (R11).

## Data and lifecycle

No database, migrations or persistent session store. All session/tab/terminal state lives in the
session host's memory and dies with that host. While the host is alive, sessions and tabs keep
running while no client is attached (R3), and a later attach resumes them normally with the same
tabs, live panes, scrollback and terminal contents. Restarting or replacing the public `sodiumd`
frontend preserves the host, while a session-host exit/restart or machine reboot ends the
processes; nothing is restored: there is no resurrect/snapshot layer, and attaching to the same
session name creates a fresh session and first tab (R47). A second attach while a client is active
is rejected with code 2 (R12). Selecting a tab makes it active and displays its terminal contents
(R6). Closing a tab ends its process (R7); closing the last tab, or its shell exiting, ends the
session (R8). Resume therefore means normal reattach while the host owns the processes, never
disk resurrection after a restart or reboot. `sodiumd` is a replaceable public frontend proxying
to the private host endpoint; the host runs from a content-addressed copied executable so
installed frontend binaries can be replaced while sessions stay alive.

**Panes and BSP layout.** A **pane** is one terminal process (libghostty state + PTY via
`portable-pty` + resolved shell + process id + per-pane scrollback offset). Each pane gets a
daemon-unique `PaneId(u32)` from a monotonic counter; ids are never reused and remain valid until
the pane closes (R65). Each `Tab` holds a binary space-partition tree whose leaves are panes:
`Split { axis: LeftRight | TopBottom, first, second }` with equal shares and one separator cell
reserved between children.

Auto-placement (R66): creating a pane splits the focused pane into equal halves and puts the new
pane in the second half. Orientation uses the focused pane's rendered pixels: clients report
`CellMetrics` in thousandths of a pixel and `ViewportMetrics` in physical pixels (the GUI measures
DPI-aware fractional GDI advances and the padded client grid area, sending both in `Hello` and
every `Resize`; TUI sends zeros and falls back to a 1:2 cell). The split is `LeftRight` when the
pane's share of the rendered viewport is at least square, otherwise `TopBottom`: a 75×37 right
pane in a 150×38 grid of a 1350×697 px viewport is 675×678.7 px and splits below, as does a 78×30
pane with tall 8.6×23 px cells (670.8 px wide < 690 px tall). The new pane becomes the tab's
focused pane. No directional split commands exist. Separators occupy one composed-grid
cell (`│` for `LeftRight`, `─` for `TopBottom`, box junctions where they meet), belong to the
composed grid, and are excluded from terminal text/capture. A split requires each child to have at
least 1×1 inner cells (so `LeftRight` needs width ≥ 3, `TopBottom` needs height ≥ 3); otherwise
creation fails with `no room for a new pane` and no state changes (R69). Session caps: at most 32
tabs and 64 panes per session; exceeding either returns an error and changes nothing (R82).

Focus (R67): each tab remembers one focused pane; each viewer has its own active tab, and that
tab's focused pane receives that viewer's `Input`/`Key`/`Scroll` and renders its cursor (`Cursor`
carries its composed-grid position). `next-pane` cycles the viewer's active tab's leaves in
depth-first order, wrapping; `focus-left/right/up/down` pick the nearest pane in that direction
overlapping the focused pane's orthogonal span (no-op at an edge). CLI `pane select` selects the
pane's tab as the session default first. Layout resize (R68): whenever the client size or a
shared tab/focus/layout change occurs (including a viewer switching tabs), recompute every pane
rect in the tab (excluding the tab bar row and dividers) and resize each pane's PTY to its inner
rect. Closing a pane (R56) removes its
leaf, promotes its sibling, recomputes rects, focuses the previous leaf in depth-first order or
the first; closing the last pane closes the tab (R7/R8 apply). Kitty placements are clipped to
their pane's rect and offset by the pane origin + tab-bar row.

**Control and lifecycle.** `sodium session`, `sodium tab` and `sodium pane` are short-lived
control connections (not attached viewers): they work with or without attached viewers and never
consume a viewer slot (R48, R49). They run the same core operations as key actions: session
new/list/kill (R50–R52), tab list/new/select/close (R70–R73), pane list/new/select/close
(R53–R56), literal input, key encoding, run and capture (R57–R60). All pane targets use stable
pane ids; omitted `--pane` means the focused pane of the active tab; tabs are targeted by 1-based
index. `tab new` prints `<tab-index>\t<pane-id>`; `pane new` prints `<pane-id>`;
`tab close` closes its panes and if it was the last tab ends the session; `session kill` and
closing the last pane terminate each pane's process (SIGTERM/SIGHUP to its process group on Unix
where supported, ConPTY/process close on Windows; detached descendants may survive), send
`Error { code: 7, message: "session ended" }` to every attached viewer and close it. Session names
must match `[A-Za-z0-9][A-Za-z0-9._-]{0,63}`; invalid names fail before any state change (R74).
Control limits: `capture --lines` is 1..=10,000 (R79); uploads are capped at `upload.max_mb`
(default 20 MiB, configurable 1..=4096) (R80); Kitty
store is capped at 256 images / 64 MiB per session with oldest-image eviction and
`GraphicsRemove` (R81); client frame delivery coalesces pending updates to the latest state with
a bounded pending frame/`Full` fallback so PTY reads never block (R83); upload temp files are
created with `create_new(true)` (R84).

**Daemon lifecycle.** Local socket/named-pipe startup is a singleton (R75): the public `sodiumd`
frontend binds the public endpoint first and only the winner serves; concurrent auto-starters wait
up to 5 s and connect to the winner, and a loser exits cleanly. The frontend proxies each accepted
connection byte-for-byte to a private session host (`--host`) that runs the serving `Server` and
owns all sessions/PTYs; the host runs from a content-addressed copy so installed frontend binaries
can be replaced without killing live sessions (`specs/session-preserving-update`). If the socket
path exists with no listener, it is removed only when it is a Unix socket owned by the current
user; otherwise startup fails with a clear error and leaves the path untouched (R76). The session
host exits when the last session closes (R77), removing its socket; the public frontend exits when
the host exits, or after its last client disconnects when auto-started. Local control commands
auto-start the daemon like attach (R63); `--ssh` targets a remote daemon via the bridge (R62).
Invalid targets/arguments print the design error, exit non-zero and change nothing (R61). Local
file state is limited to config (read-only), transient upload temp files and the temp host binary
cache; upload temps are unlinked on failure/abort and uploaded files are owned by the remote user.

Session model: `HashMap<session_name, Session>`; a `Session` owns ordered `Tab`s, each with its
pane tree, focused pane, and tab-bar edge; it also stores the session default active tab index, a
list of attached viewers (each with an id, wake handle, reported window size, own active tab,
activity stamp and graphics removal sequence; see `specs/multi-client-attach`), and the control
lock. The composed grid and pane PTYs are sized to the most recently active viewer's reported
size (`latest`-activity policy; attach, keys, paste, mouse input or a command make a viewer
active, scrolling does not, resize updates only that viewer's size, and the most recently active
remaining viewer takes over when the active one leaves). Each viewer has its own active tab and
scrollback view of that tab's focused pane, pinned to content while output arrives and reset to
the bottom on its own tab switch, shared view changes and grid resizes; outer viewers letterbox
or clip the shared grid without distortion. Control connections are not stored as viewers. A
session starts with one tab/one pane unless the shell cannot start (R39).

## API

### CLI

| Command | Contract |
|---|---|
| `sodium [attach] [--tui\|--gui] [--ssh <target>] [<session>]` | Attach to `<session>` (default `default`, created if absent) locally, or on `<target>` when `--ssh` is given (R1, R2, R26). Inside a pane of the current native GUI it switches that GUI in place and exits immediately after acceptance; outside sodium an existing terminal defaults to TUI, while `--gui` or launching without an existing terminal opens the native GUI on Windows; `--tui` forces TUI (R13), including nested inside a sodium pane; invalid config exits non-zero before starting anything (R28–R30). |
| `sodium-gui [--ssh <target>] [<session>]` | Windows GUI-subsystem entry point for desktop launches (Start Menu/Explorer), forcing the native GUI without allocating a console window; accepts `--ssh` and a session name and rejects `--tui`. The console `sodium` binary remains for CLI/TUI work and `sodium --gui` from an existing terminal. |
| `sodiumd` | Run the daemon in the foreground; loads config, then serves the local socket/named pipe. |
| `sodium bridge` | Internal hidden subcommand for remote use: ensure the local daemon is running and copy stdin/stdout to/from the daemon socket byte-for-byte. |

#### Headless control (R48, R49, R50, R51, R52, R53, R54, R55, R56, R57, R58, R59, R60, R61, R62, R63, R65, R69, R70, R71, R72, R73, R74, R75, R76, R77, R79, R82)

`sodium session ...`, `sodium tab ...` and `sodium pane ...` are short-lived control clients.
They load and validate config, auto-start the local daemon if no socket is listening (R63), connect
over the local socket/named pipe or `--ssh <target>` (R62), send `ControlHello` then
`ControlRequest`/`ControlResult`, and print plain stdout with no window, raw mode, TTY requirement
or decoration (R48). They are independent of attached viewers: any number of control connections
may run, including while viewers are attached, and they never count as attached viewers (R49).
Exit codes: `0` success, `1` target/daemon/protocol failure, `2` usage/config/invalid argument.
Errors go to stderr as ordinary text; output is plain text/TSV, never JSON (non-goal). A `--pane`
target is a stable pane id and defaults to the focused pane of the active tab; tabs are addressed
by 1-based index; session names must match `[A-Za-z0-9][A-Za-z0-9._-]{0,63}` (R74).

| Command | Contract / stdout |
|---|---|
| `sodium session new <name>` | Create a session with one tab/one pane running the resolved shell and no attached client; print nothing (R50). |
| `sodium session list` | Lines `<name>\t<panes>\t<attached 0|1>`, sorted by name; print nothing and succeed when no session exists (R51). |
| `sodium session kill <name>` | Close every pane (process and process group where supported), remove the session, and disconnect every attached viewer with `session ended` (R52). |
| `sodium tab list <session>` | Lines `<index>\t<active|inactive>\t<panes>`, sorted by index; `active` is the session default tab (R70). |
| `sodium tab new <session>` | Create a tab with one pane running the resolved shell, make it the session default, print `<index>\t<pane-id>`; existing viewers keep their active tabs (R71). |
| `sodium tab select <session> <index>` | Make that tab the session default for new viewers and headless commands; existing viewers keep their active tabs (R72). |
| `sodium tab close <session> <index>` | Close all panes in the tab, remove it and remap every viewer's tab index; last tab ends the session and disconnects every attached viewer (R73). |
| `sodium pane list <session>` | Lines `<pane-id>\t<tab-index>\t<focused|unfocused>\t<pid>`, sorted by pane id (R53, R65). |
| `sodium pane new <session>` | Auto-split the focused pane of the session default active tab per R66, focus the new pane, print its stable pane id (R54, R66). |
| `sodium pane select <session> <pane-id>` | Select the tab containing that pane as the session default and focus it; viewers displaying that tab see the focus change, other viewers keep their active tab (R55, R65). |
| `sodium pane close <session> <pane-id>` | End that pane's process and collapse its layout; closing the last pane closes the tab; closing the last tab ends the session and disconnects every attached viewer (R56). |
| `sodium pane run <session> [--pane <pane-id>] -- <command>` | Write the single `<command>` argument verbatim followed by CR (`\r`) to the target pane and return immediately without waiting; print nothing (R57). |
| `sodium pane send <session> [--pane <pane-id>] <text>` | Write the single `<text>` argument literally as UTF-8, no newline, keymap bypassed; print nothing (R58). |
| `sodium pane key <session> [--pane <pane-id>] <key>` | Parse one key/chord (plain key or modifiers, e.g. `enter`, `ctrl+c`, `up`), encode it with the active terminal modes, write keymap-bypassed; print nothing (R59). |
| `sodium pane capture <session> [--pane <pane-id>] [--lines <n>]` | Print the last `<n>` lines (1..=10000; default the pane's viewport height) of that pane's terminal+scrollback, excluding the tab bar, dividers and other panes; strip trailing blank cells per line and trailing blank lines; final `\n` only when non-empty (R60, R79). |

`session list`, `tab list`, `pane list` and `capture` are headless CLI output, not a persistent UI
HUD (R10). Unknown session/tab/pane id, `session new` for an existing name, no room to split
(R69), session caps of 32 tabs/64 panes (R82), invalid arguments/limits (R79) or a failed shell
start all print the matching error, exit non-zero and change nothing (R61, R39). No control command
opens a GUI/TUI or attaches to the session.

Local auto-start: if the local socket is missing, `sodium`/`sodium-gui` (including every headless
control command) performs singleton startup (R75): only one `sodiumd` binds the socket; other
starters wait up to 5 s and connect to it. On Windows, `sodium-gui.exe` is built with the GUI
subsystem so desktop launches never create a console; both `sodium` and `sodium-gui` start the
sibling `sodiumd` next to their own executable. A stale socket is removed only if it is a Unix socket owned by
the current user, otherwise startup fails without touching it (R76). The daemon exits when the
last session closes and removes its socket (R77). Failure prints `daemon did not start: <detail>`.
The same `--ssh <target>` bridge serves remote attach and remote control (R62).
Remote attach and control run `ssh -T <target> sodium bridge` as a child; handshake completes
before the client enters raw mode or opens a window so SSH/password prompts stay usable. Outside
sodium an existing terminal defaults to TUI, `--gui` opens the native client, and `--tui` forces
the terminal client. Inside a native GUI pane, the shell environment carries `SODIUM=1`,
`SODIUM_SESSION`, `SODIUM_PANE` and a unique `KITTY_WINDOW_ID` (with host
`TERM_PROGRAM`/`TERM_PROGRAM_VERSION` stripped so Kitty-graphics clients detect sodium); the CLI
sends a local switch request on the per-session
user-only endpoint (`\\.\pipe\sodium-gui-<user>-<session>` or
`<runtime-dir>/gui-<session>.sock`) to the attached GUI, which opens the target connection itself
(local or SSH), swaps streams only after its handshake succeeds, pushes the old spec onto a
return stack, and replies so the CLI exits immediately. Intentional env-based detection is
per-pane: a terminal launched inside a sodium pane inherits the markers. Target busy/SSH failure
leaves the current GUI attachment untouched; target session exit, connection loss or `ctrl+b d`
returns to the previous session; closing the window exits. A failed SSH spawn/connect prints `ssh
connection failed: <detail>` and exits non-zero; a lost connection prints `connection lost:
<detail>`, restores the TUI or closes the GUI, and leaves the remote session running (R27). On
Windows, local named-pipe connects retry `ERROR_PIPE_BUSY` while the daemon rotates its single
listening instance, so the bridge's probe-then-connect sequence and concurrent clients do not
fail with `All pipe instances are busy`; GUI-side connects share the same `transport::ClientStream`
and SSH spawn in `sodium-core`.

### Wire protocol

Transport: Unix domain socket, Windows named pipe, or SSH stdio through `sodium bridge`. Version
`6` (adds directional pane focus `Command` variants `FocusPaneLeft/Right/Up/Down`). Frame = 4-byte big-endian
payload length (maximum 16 MiB) + 1-byte message tag + payload.
Malformed, oversized or version-mismatched frames send `Error` if possible and close that
connection; they never corrupt session state. Error envelope: `Error { code: u16, message: String }`
with codes `1` bad version/handshake, `2` session busy, `3` invalid message/state, `4` upload
failed, `5` shell unavailable, `6` daemon I/O/internal, `7` session ended.

Client → server:

| Message | Payload | Requirements |
|---|---|---|
| `Hello` | `version: u16`, `session: String`, `cols: u16`, `rows: u16`, `cell_w_px: u16`, `cell_h_px: u16`, `tabs_position: u8`, `kitty_graphics: bool` | R1, R2, R12, R35 |
| `Input` | `bytes: Vec<u8>` (literal PTY input; bypasses keymap) | R4, R44 |
| `Key` | `mods: u8` (ctrl/alt/shift bits), `key: KeyCode` | client key not consumed by keymap (native GUI and TUI non-text literals); server encodes with libghostty's key encoder from the pane's active modes (cursor-key mode, xterm modifyOtherKeys, Kitty keyboard flags) |
| `Command` | `action: NewTab \| NewPane \| SelectTab(u16) \| CloseTab \| NextTab \| PrevTab \| NextPane \| ClosePane \| Detach` | R5–R8, R43, R66, R67, R73 |
| `Resize` | `cols: u16`, `rows: u16`, `cell_w_px: u16`, `cell_h_px: u16` | R4 |
| `Scroll` | `delta_lines: i32` (positive = older); applies to the focused pane; any `Input`/`Key` resets that pane to bottom | R18, R67, R86 |
| `Paste` | `text: String`; server writes it keymap-bypassed and wraps in bracketed paste only when the focused terminal enabled mode 2004 | R44, R87, R89 |
| `PastePaths` | `paths: Vec<String>`; server quotes each path for the focused pane's resolved shell family, separates with spaces and wraps once when bracketed paste is enabled | R87, R88 |
| `FocusPane` | `row: u16`, `col: u16` in composed-grid cells; server selects the tab label when the cell is on the status row, otherwise focuses the pane containing that cell | R85 |
| `Mouse` | `action: Press \| Release \| Motion`, `button: Option<Left \| Right \| Middle \| WheelUp \| WheelDown>`, `mods: u8`, `row`, `col` in composed cells, `offset_x_px`, `offset_y_px` inside the cell; server maps to the focused pane and encodes with libghostty's mouse encoder (SGR-Pixels uses the pixel offset) | R86 |
| `UploadStart` | `id: u32`, `name: String`, `sha256: [u8; 32]`, `len: u64` | R21, R23 |
| `UploadChunk` | `id: u32`, `bytes: Vec<u8>` (≤ 64 KiB) | R21 |
| `UploadEnd` | `id: u32` | R21, R23 |

Server → client:

| Message | Payload | Requirements |
|---|---|---|
| `HelloOk` | `tab_bar_rows: u8` (always 1), `warning: Option<String>` | R1, R2 |
| `Full` | `cols`, `rows`, all `Cell`s of the composed grid | R9, R18 |
| `Cells` | `updates: Vec<RowUpdate { row, col, cells }>` | R4, R9 |
| `Cursor` | `visible`, `row`, `col`, `shape: Block \| Bar \| Underline` | R32 |
| `GraphicsImage` | `id: u32`, `width_px: u32`, `height_px: u32`, `total_len: u32`, `offset: u32`, `bytes` (≤ 64 KiB), `done: bool`; pixels are RGBA8 | R18, R19 |
| `GraphicsPlace` | `image_id`, `placement_id`, `row`, `col`, `cols`, `rows`, `off_x_px`, `off_y_px`, `pixel_width`, `pixel_height`, `source_x`, `source_y`, `source_width`, `source_height`, `z`, `layer: BelowBackground \| BelowText \| AboveText`; `row`/`col` are 0-based composed-grid cells including the tab row; Kitty unicode-placeholder virtual placements arrive as one row-rectangle placement per row sharing `image_id`/`placement_id` with their own source crop | R18, R19 |
| `GraphicsRemove` | `image_id: u32`, `placement_id: Option<u32>`, `remove_image: bool` (None = all placements of the image; `remove_image` also drops the client-side image pixels) | R18, R19, R81 |
| `MouseTracking` | `enabled: bool`, `hover: bool` (DEC 1003 any-event, client sends button-less hover motion), `pixels: bool` (DEC 1016 SGR-Pixels, motion is per pixel), `row`, `col`, `rows`, `cols`; focused pane reporting state and composed-grid pane rectangle, sent when it changes | R85, R86 |
| `UploadResult` | `id: u32`, `ok: bool`, `message: String` | R22, R23 |

Control connections (not attached viewers; never counted or stored as viewers; no `Full`/`Cells` stream):

| Message | Direction | Payload | Requirements |
|---|---|---|---|
| `ControlHello` | C→S | `version: u16` | R48, R62 |
| `ControlOk` | S→C | `version: u16` | R48, R62 |
| `ControlRequest` | C→S | `id: u32`, `action: ControlAction` | R48, R49, R50, R51, R52, R53, R54, R55, R56, R57, R58, R59, R60, R61, R62 |
| `ControlResult` | S→C | `id: u32`, `ok: bool`, `value: ControlValue`, `error: Option<String>` | R48, R50, R51, R52, R53, R54, R55, R56, R57, R58, R59, R60, R61 |

`ControlAction = SessionNew { name } | SessionList | SessionKill { name } | TabList { session } |
TabNew { session } | TabSelect { session, index: u16 } | TabClose { session, index: u16 } |
PaneList { session } | PaneNew { session } | PaneSelect { session, pane: u32 } |
PaneClose { session, pane: u32 } | PaneInput { session, pane: Option<u32>, bytes } |
PaneKey { session, pane: Option<u32>, mods, key } |
PaneCapture { session, pane: Option<u32>, lines: Option<u32> }`.

`ControlValue = None | Pane(u32) | TabPane { tab: u16, pane: u32 } |
Sessions(Vec<SessionInfo>) | Tabs(Vec<TabInfo>) | Panes(Vec<PaneInfo>) | Text(String)`, with
`SessionInfo { name, panes: u16, attached: bool }`,
`TabInfo { index: u16, active: bool, panes: u16 }` and
`PaneInfo { id: u32, tab_index: u16, focused: bool, pid: u32 }`. `PaneInput` with trailing `\r`
is `pane run`; without it, `pane send`. Control requests are serialized per session with the
session lock; a mutation (tab/pane new/select/close, session kill, input) sends updated
`Full`/`Cells`/cursor/placement frames to every attached viewer, while the control connection
receives no view stream. `PaneCapture` reads the pane's viewport/scrollback without moving any
viewer's scroll offset (the shared pane terminal always stays at the live bottom). `session kill`,
`tab close` of the last tab and closing the last pane send `Error { code: 7, message: "session
ended" }` to every attached viewer before closing it (R52, R56, R73). Pane creation/session caps
errors use the visible-string table (R69, R82).

`Cell = { text: String (empty for a wide-char spacer), width: u8 (0, 1 or 2), fg: Color, bg: Color,
attrs: u16 }` with attributes bold/italic/underline/reverse/strikethrough/blink/dim.
`Color = Default | Indexed(u8) | Rgb(u8, u8, u8)`. The full frame is sent after `HelloOk`, then
row updates and incremental cursor/graphics messages. Row updates are computed by the daemon's
compositor; no client parses escape sequences from the PTY.

Upload frames are sequential per connection: one `UploadStart`…`UploadEnd` at a time, chunks in
order and summing to `len`; the daemon streams them to disk while hashing, so memory use is bounded
by the chunk size. `UploadResult` may arrive after later `Input`/`Command` frames; the client
correlates by `id`. A connection close mid-upload aborts and removes the temp file.

### Screen states

Both clients render the same composed grid: one status/tab row at the configured edge (R35) plus
the viewer's active tab's BSP pane layout (R66, R68). The row is always present, even with one tab, so layout
never jumps: configured `status.left` text at the left edge, tab labels after it (1-based labels
`N:title` from the explicit rename, else focused-pane OSC 0/2 title, else shell name; active tab
reversed), and configured `status.right`
right-aligned. When tabs exceed the remaining width, the bar shows a contiguous window that keeps
the active tab visible. The command prompt temporarily replaces this row while editing. Pane
separators are single composed-grid cells (`│`, `─`, with box junctions); structural grid cells,
not widgets. Only the focused pane's cursor is visible and input goes to it (R67); unfocused pane
cells carry DIM when `colors.unfocused_dim > 0` and the native renderer blends them toward the
background. There are no sidebars, persistent session lists, dashboards or count badges (R10).

| State | Native GUI | TUI |
|---|---|---|
| Loading | config/validation and transport handshake happen before the window opens; no spinner; failures use a platform error dialog when a window exists or stderr otherwise | connect and handshake before entering raw mode; failures print to stderr with the terminal untouched |
| Empty | never: a session always has at least one tab | same |
| Error | busy session, SSH/connection loss, upload failure, shell failure, libghostty init failure shown as native dialog/stderr and non-zero exit where starting failed | same message on stderr; terminal restored before printing on a mid-session failure |
| Disabled | no actions are disabled in this scope | no actions are disabled |
| Focus | platform window focus and key focus on the render surface | host terminal focus |
| Narrow | tab bar keeps the active tab in its visible window; cells clip to the grid width | same |

TUI specifics (R13, R19, R20): enter alternate screen and raw mode, enable host bracketed paste,
hide the host cursor while drawing our cursor position/shape, restore every mode, show the cursor,
leave the alternate screen and disable host bracketed paste on normal exit, error, detach or
SIGINT/drop. On resize (`SIGWINCH`/console size event) it sends `Resize` with the new character
grid; pixel cell size is sent as `0,0` when the host terminal does not report it. It detects Kitty
support by sending one Kitty graphics query and waiting up to 100 ms for a valid response; without
that response it forwards no graphics sequences and keeps text rendering correct (R20). With
support it uploads `GraphicsImage` RGBA data with Kitty `a=t` chunks and places with `a=p` at the
cell coordinates translated to 1-based host positions (the composed grid already includes the tab
row, which is the required offset), deletes placements on `GraphicsRemove`/replacement, and
re-places on scroll. Kitty placements are offset by their pane origin and clipped to the pane rect
using Kitty source-crop parameters so one pane's image never covers a divider or another pane
(R18, R19). It uses the host terminal's appearance (font, theme, cursor colour, selection) for
host-owned decoration; cell attributes/colors from the daemon are rendered with standard SGR
sequences, and truecolor is used for RGB cells (R9, R13, R18, R19, R20, R31, R32, R66, R68).

Native GUI specifics (R15–R18, R31–R33, R40): the client is kitty-like — a plain native OS window
with only the platform's standard title bar. The Windows backend in `chrome/windows.rs` is a
minimal Win32 window with the standard title bar (no WinUI 3, no custom header bar, toolbar or
client-drawn controls); the Linux backend in `chrome/linux.rs` is a plain GTK4 4.10+ window (no
libadwaita) with a custom snapshot widget rendering cells through Pango, GDK memory textures for
Kitty images, GTK event controllers for key/mouse/scroll/drop and the XDG clipboard;
`chrome.enabled = false` maps to `WS_POPUP` on Win32 and `set_decorated(false)` on GTK, stripping
the title bar, border and controls. `chrome.padding` and its
`padding_top`/`padding_right`/`padding_bottom`/`padding_left` overrides inset the native rendered
grid in pixels from each window edge, filled with `colors.background`; the TUI ignores them
because the host terminal owns its margins. macOS (`chrome/macos.rs` + small AppKit `NSWindow`
bridge, no SwiftUI custom chrome) remains a later milestone using the same plain-window rule.
Chrome enabled uses the OS decorations and system light/dark appearance; no glassmorphism, neon
borders or custom title bar (R15, R16). `background.opacity` is applied at the
window/compositor level (layered-window alpha on Win32, GTK widget opacity, NSWindow `alphaValue`),
with 0.0 fully transparent and 1.0 opaque (R17, R33). The v0.1 Windows renderer draws the composed
cell grid with Win32 GDI (`TextOutW`/`StretchDIBits`) from daemon frames because libghostty-vt
exposes render-state snapshots, not a GPU renderer C API; the terminal engine remains pinned
libghostty (R78). Cell width and line height come from DPI-aware GDI metrics of the selected fixed-pitch
font (fractional advances preserved as thousandths-of-a-pixel `CellMetrics`) so glyphs are not
clipped and split orientation uses actual rendered pane dimensions; the initial `Hello` carries
these measured metrics before any `Resize`, and `ctrl++`/`ctrl+-` temporarily change the client's
font size (not persisted to config) and resend `Resize` with the new cell metrics. It uses the configured
font family/size and fallback glyphs (R31), foreground/background/palette/
cursor colours (R32), and composites RGBA images at `GraphicsPlace` coordinates including
scrollback, clipped to each pane rect, hiding placements outside the viewport (R18, R66, R68).
Kitty unicode-placeholder virtual placements are supported: the daemon maps each placeholder row
run from libghostty with its source crop and pixel size, the renderer suppresses the placeholder
glyph cells, draws every row placement of the same image/placement id, clips in composed-grid
pixels before source-cropping, and sorts placements by layer then z (so Yazi and other
Unicode-placeholder apps preview images inline). The libghostty terminal answers XTWINOPS size
queries from the current grid and client cell metrics; the Win32 renderer stores image pixels
bottom-up in BGRA so GDI `StretchDIBits` source-row crops stay correct.
Native drag selection spans visible terminal cells inside one pane (not tab bar or dividers) and
highlights them with `colors.selection` (R40); selection changes wake the GUI message loop so the
highlight repaints immediately without waiting for terminal output. Typing a non-copy key or
pasting dismisses the selection before the input is sent; copy shortcuts keep it. `ctrl+shift+c` and `ctrl+insert` copy the selected
text to the system clipboard via the platform clipboard (R64, R89). Clicking any pane sends
`FocusPane` so focus and keyboard routing move to that pane (R85); left-clicking a visible tab
label in the status row sends the same message and the daemon selects that tab (R85). When the
focused terminal
  enables mouse reporting, the client forwards left/right/middle buttons, drag motion, modifiers and
  wheel events (`Mouse`) with sub-cell pixel offsets, plus button-less hover motion when DEC 1003
  any-event tracking is active (per cell for cell formats, per pixel for SGR-Pixels); the daemon
  encodes them with libghostty's mouse encoder in the terminal's active format; otherwise native
  drag selection and wheel scrollback remain, and Shift suppresses hover and keeps selection while
  reporting is active (R86). Native keyboard input supports
printable UTF-16/Unicode including surrogate pairs and AltGr, control/Alt chords, navigation and
function keys, modified keys such as `shift+enter` encoded per the pane's keyboard protocols
(Kitty keyboard `CSI u`, xterm modifyOtherKeys, or legacy bytes), and the copy/paste shortcuts
`ctrl+shift+c`/`ctrl+insert` and `ctrl+v`/`ctrl+shift+v`/`shift+insert` (R89).

Upload capture (R21, R23) lives only in the native client (TUI has no upload capability): Windows
`WM_DROPFILES` drop, `CF_HDROP` file lists and registered `PNG`/`CF_DIB`/`CF_DIBV5` clipboard
images, GTK4 file-list drops + `text/uri-list` clipboard files + clipboard images (GDK texture
encoded to PNG) on Linux; macOS drag types + `NSPasteboard` remain later milestones.
Local drops and `CF_HDROP`/URI-list file pastes send `PastePaths` and insert shell-quoted local paths
(R88); a local clipboard image is written exclusively to the system temp directory as
`pasted-image-<unix_ms>.png` and its path is inserted the same way; any regular file (documents,
images, plaintext) or clipboard image dropped or pasted while attached to a remote SSH target is
uploaded (R21). Clipboard images are encoded/decoded as PNG (24/32-bit BI_RGB and bitfield DIBs
included) with the `png` crate and named `pasted-image-<unix_ms>.png`; file names are the source
basename. Default upload limit is 20 MiB (`upload.max_mb` configurable, 1..=4096);
failures show `upload failed: <detail>` in a native dialog and never inject text (R23, R80).
Clipboard text paste sends `Paste`, so the daemon bypasses the keymap and frames it with bracketed
paste only when the focused terminal enabled mode 2004 (R87).

Visible strings (English only; no translations exist in this repository):

| String | Where |
|---|---|
| `session '<name>' is already attached` | busy session (R12) |
| `config error: <detail>` | invalid config (R30) |
| `libghostty init failed: <detail>` | startup (R78) |
| `daemon did not start: <detail>` | CLI auto-start |
| `no usable shell found` | tab/session creation (R39) |
| `upload failed: <detail>` | upload failure (R23) |
| `ssh connection failed: <detail>` | SSH attach (R27) |
| `connection lost: <detail>` | dropped attach (R27) |
| `unsupported protocol version <n>` | handshake version mismatch |
| `warning: configured shell '<value>' not found; using '<path>'` | daemon stderr fallback (R38) |
| `session '<name>' already exists` | `session new` duplicate (R61) |
| `session '<name>' not found` | control target missing (R61) |
| `session name '<name>' is invalid` | session name validation (R74) |
| `tab <index> not found in session '<name>'` | control target missing (R61) |
| `pane <id> not found in session '<name>'` | control target missing (R61) |
| `no room for a new pane` | split impossible (R69) |
| `session limit reached: <limit>` | tab/pane caps (R82) |
| `capture lines must be between 1 and 10000` | invalid `--lines` (R79) |
| `upload too large` | upload cap (R80) |
| `usage error: <detail>` | invalid CLI argument (R61) |
| `session ended` | every attached viewer when the session is killed or its last pane closes (R52, R56, R73) |

### Upload flow (R21–R25, R34)

`sodium-core::upload` receives the stream; `upload.remote_dir` is created with `create_dir_all` if
missing. It creates `.sodium-upload-<random>` exclusively (`create_new(true)`, R84), streams bytes
while counting and hashing with SHA-256 (`sha2`), and rejects any declared or received size over
`upload.max_mb * 1,048,576` bytes (default 20 MiB, configurable 1..=4096 MiB) before writing more,
removing the temp and returning failure `upload too large` (R80). On `UploadEnd` it requires exact
`len` and digest equality; any mismatch, I/O error, missing pane or abort removes the temp file,
returns `UploadResult { ok: false }` and injects nothing (R23). On success:

1. Sanitize the client name: replace `\` with `/`, take the final component, strip control
   characters and NUL, map empty/`.`/`..` to `upload`, bound stem ≤ 100 bytes and extension ≤ 32
   bytes on UTF-8 boundaries (R25).
2. Pick the final name: `name`, then `stem-1.ext`, `stem-2.ext`, … (extension separated at the last
   dot). Reserve without overwrite with `hard_link(temp, final)`; on `AlreadyExists` try the next
   suffix; if hard links are unsupported, fall back to `OpenOptions::create_new(true)` followed by
   copying the temp (still no overwrite). Existing files are never touched (R24). Unlink the temp
   after the final file exists.
3. Escape the absolute remote path for the resolved shell family of the active focused pane (POSIX shells:
   single-quote wrap and `'` → `'\''`; fish: single-quote wrap with `\` escapes for `'` and `\`;
   PowerShell: single-quote wrap and `'` → `''`; cmd.exe: double-quote wrap; unknown: POSIX).
4. If the active terminal reports bracketed paste mode enabled, wrap the escaped path in
   `ESC[200~` … `ESC[201~`; otherwise send it bare. Write it into the active focused pane's PTY
   input as if typed (R22). No trailing space is added.

The active pane is checked again at injection time; if it closed during the upload, the result is a
failure and nothing is injected. An upload temp is removed when the final file is in place (R84).

## Events / realtime

There is no web event bus. Realtime is the protocol above: after `HelloOk` the daemon sends a
`Full` frame, then row-level `Cells` diffs plus `Cursor`, `GraphicsImage`/`GraphicsPlace`/
`GraphicsRemove`, and `UploadResult`. Every attached viewer receives these events (R12); control
connections do not receive view streams and do not count as attached viewers (R49). `Input`/`Key`/
paste/mouse input from a viewer resets only that viewer's scrollback view to the bottom (R15);
`Scroll` moves only the sender's per-viewer view of the focused pane and causes the daemon to
resend that viewer's changed rows and visible graphics placements (R13, R14, R17, R18, R67).
Each viewer composes its own active tab, so a viewer's tab select/new/click changes only its
grid/title/tab highlight and resets only its scroll view; shared pane/layout changes and tab
closure replace affected grids with a `Full`/diff and reset their scroll views (R2, R16). Each
viewer receives complete Kitty graphics state
(including stored images when it attaches later; a viewer without graphics support gets cells
only) and its own image-send/removal sequence so no viewer starves another (R18). Grid size follows
the most recently active viewer (`latest`); attaching a viewer makes it active, and when it leaves
the most recently active remaining viewer becomes the size owner (R4–R8). Frame delivery is
coalesced (R83): each attached viewer has one pending frame built from the latest composed state;
dirty rows merge into that pending `Cells`, and if the pending change cannot be represented
compactly or the viewer remains behind, it is replaced by a `Full` snapshot. The outbound queue is
bounded and never blocks PTY reads. A session with no attached viewers updates its in-memory
terminal states and sends nothing until a viewer attaches; control mutations are reflected in the
next frame/view attached viewers receive.

## Style

No web stylesheet or design tokens. The native window is kitty-like: the platform's own standard
title bar (Win32 on Windows, plain GTK4 on Linux; AppKit later) in system light/dark appearance; no custom
header bars, toolbars, glassmorphism, neon borders or extra panels (R10, R15–R17). Terminal and
tab-bar colours come only from the built-in
defaults or config (R32); the only hardcoded colours are the built-in defaults in the config
module. Fonts come from config for the native renderer; TUI uses the host terminal's font (R9,
R31). Focus indication is the platform window focus for native clients and the host terminal for
TUI. No new translations (English strings listed above).

Headless control has no screen state and no decoration: `session list` and `pane list` print
tab-separated plain lines, `capture` prints raw text, mutating commands print nothing, and errors
go to stderr (R48, R50, R51, R53, R60, R61). There are no colours, spinners, prompts, progress bars
or status HUD; the CLI never opens a window, enters raw mode or asks for a TTY (R48).

## Lean

Dependencies are deliberately limited to what the brief's features need:

| Dependency | Scope | Why |
|---|---|---|
| `tokio` | core, TUI, GUI, CLI | async IPC, PTY/IO, signals |
| `toml` | core | config file parsing (hand validation, no serde) |
| `sha2` | core | `UploadFile` SHA-256 integrity (R21–R23) |
| `png` | ghostty-sys, GUI | decode Kitty PNG payloads through libghostty's sys callback; encode clipboard bitmaps for upload |
| `portable-pty` | core | reliable Unix PTY and Windows ConPTY creation/resize/child handling |
| `nix` | core, Unix target only | process-group signalling for pane/session close (R7, R52, R56) |
| `gtk4` (feature `v4_10`) | GUI, Linux target only | plain native GTK4 window, input controllers, Pango cell rendering and GDK textures (R15) |
| `windows` | GUI, Windows target only (v0.1) | minimal Win32 window with standard title bar (R15, R16) |
| AppKit bridge (`swiftc` in `build.rs`) | GUI, macOS only (later milestone) | plain NSWindow with standard title bar (R15) |

`libghostty` is built from the pinned vendored source with the pinned Zig toolchain (not a crates.io
dependency); `build.rs` links it directly (R78). CLI parsing, TOML validation, key parsing, base64
for Kitty APC, the wire codec, headless control output and the TUI's raw/alternate-screen mode
switching are std + small cfg-gated OS declarations, not new crates. No `serde`, `clap`, `libc`,
`wgpu`, image crate, runtime FFI loader or alternate terminal engine is added; headless output is
plain tab-separated lines/raw text with no JSON or ANSI-colour dependencies. Explicit non-goals are
in `requirements.md`; deliberate shortcuts are recorded as `shortcut:` lines (hand-written
CLI/TOML/key parsing and TUI mode glue, in-memory sessions, no
local upload, shell-prompt-independent non-blocking `pane run`).

## Repository invariants

- `bash scripts/check_gate.sh` is the only proof of green: `cargo fmt --check`, `cargo clippy
  --all-targets -- -D warnings`, `cargo test`, and `bun test scripts/memory scripts/live`.
- Rust std first, edition 2024; no dependency outside the table above; no `#[allow]`; no TODO,
  placeholder or dead code; no underscore-prefixed unused variables.
- OS-specific code is cfg-gated with a reason; the workspace must keep compiling on Windows,
  Linux and macOS when the corresponding target-only dependencies are present.
- `sodium-proto` stays std-only; libghostty calls stay inside `sodium-ghostty-sys`; libghostty is
  the only terminal engine, built from the pinned source (R78).
- CI runs the gate on Windows and Linux (Linux CI installs GTK 4.10+ development packages), with
  the pinned Zig toolchain building libghostty; macOS CI is added with the AppKit backend. The
  remote bridge is exercised over stdio in tests without a real SSH host.
- Do not add JS into the crate; `package.json` remains loop tooling only.
- Docs and `AGENTS.md` stay true to the tree; changed file paths are claimed/released with
  `bun run claim`/`release`; durable facts go to `bun run memwrite` only when no file states them.
- All user-visible behaviour changes update `docs/development.md`, `docs/operations.md` and
  `docs/design-notes.md`; this spec is pre-approval once `spec-check` prints `ok`.

## Decisions

| Decision | Chosen | Rejected | Because |
|---|---|---|---|
| product stance | simple but capable; never described as agentic; no AI/agent/workflow/cloud surfaces or clutter | agentic terminal multiplexer framing, prompt/chat panes, workflow dashboards, plugin marketplace | the product is a focused terminal multiplexer; agentic surfaces and clutter are the thing it deliberately avoids |
| session resume | normal reattach while the session host still holds the processes (tabs, live panes, scrollback, terminal contents); public frontend restart/update preserves sessions; after a session-host restart or machine reboot, fresh session only; in-memory state only | resurrect/snapshot persistence restoring tabs, processes, layouts or scrollback from disk | while the host lives, resume is ordinary reattach; after host restart/reboot the processes are gone, and restoring dead state adds persistence, stale snapshots and failure modes the user explicitly rejected (R47) |
| session state | in-memory session-host map, no persistence; public `sodiumd` frontend proxy can be restarted | SQLite/files | in-memory is simpler and matches detach semantics; splitting frontend from host gives restartable updates without resurrect |
| headless CLI control | `sodium session`/`sodium tab`/`sodium pane` control commands over a short-lived control connection; plain text/TSV output; no UI/TTY; local auto-start and `--ssh` | attach-only control, GUI/TUI-required operations, dashboard CLI | sessions, panes and processes must be scriptable like rex while staying simple and headless (R48–R63, R70–R73) |
| control vs attached viewers | separate control role; any number of control connections; control never counts as an attached viewer | counting control as an attached viewer; daemon that rejects commands while viewers are attached | scripts must inspect and drive a live session without kicking viewers off (R49) |
| pane identity | stable daemon-unique `PaneId(u32)`, never reused; tab position is separate display data | reusing tab indexes as pane identity | closing earlier panes otherwise retargets scripts at the wrong process (R65) |
| pane layout | one BSP binary tree per tab; new pane splits the focused pane equally by visual pixel size (`width*cell_w >= height*cell_h`), right or below otherwise; new pane focused; one-cell dividers in the grid; no manual split/layout commands | one pane per tab; manual split directions; largest-leaf placement | this is the user's BSPWM-style single-bind behavior; deterministic, balanced, no layout command surface (R66, R67, R68) |
| pane close/focus | close collapses to sibling; focus moves to previous leaf or first; next-pane cycles wrapping; directional focus picks the nearest overlapping pane or no-ops at an edge; focus remembered per tab; cursor only in focused pane | closing to another tab; multiple visible cursors | simple, predictable keyboard model; unfocused pane dimming makes focus visible without extra chrome (R56, R67) |
| run/send/key semantics | `pane run` takes one verbatim `<command>` argument after `--`, appends CR and returns; `send` writes literal text; `key` encodes one chord via terminal modes; all bypass keymap | argv joining with spaces; blocking on shell prompts; sending through keymap | preserves shell syntax exactly, avoids lossy argument joining, and shell prompts are not machine-readable (R57–R59) |
| pane capture | pane viewport by default; `--lines` 1..=10000 including scrollback; tab bar/dividers/other panes excluded; strip trailing blank cells/lines | capturing composed UI cells; unbounded line counts | scripts need one pane's terminal text, not chrome or padding; bounded memory (R60, R79) |
| control errors/output | plain stdout text, stderr errors, exit 0/1/2; no colours or JSON | rich ANSI/JSON output | headless and clutter-free; no serialization dependency |
| session names | 1–64 chars `[A-Za-z0-9][A-Za-z0-9._-]*`; reject invalid before any change | unvalidated names in output/protocol | keeps list output parseable and error semantics simple (R74) |
| daemon lifecycle | singleton bind winner; starters retry connect ≤5s; stale socket removed only if current-user socket; daemon exits and removes socket when last session closes | multiple daemons; permanent idle daemon; unconditional stale-socket unlink | avoids races, lingering daemons and deleting someone else's path (R75, R76, R77) |
| resource limits | 32 tabs and 64 panes per session; 10k capture lines; upload default 20 MiB via `upload.max_mb` (1..=4096); 256 images/64 MiB per session with oldest eviction; bounded coalesced frames | unlimited growth; fixed 1 GiB upload | prevents memory/disk/socket blowups under real use while keeping the default small (R79–R83) |
| process termination | terminate pane process and signal its process group where supported; detached descendants may survive | claiming every descendant is always killed | OS-level setsid/daemonized processes cannot be guaranteed dead (R7, R52, R56) |
| workspace shape | six crates under `crates/` from the brief | single crate with modules | the brief names the layout; one crate per responsibility keeps the proto std-only and libghostty confined |
| async/runtime | Tokio for IPC/IO/signals; sync `sodium-proto` codec | async everywhere | keeps the wire codec testable and dependency-free |
| libghostty binding | pinned Ghostty source vendored under the sys crate, built/linked with pinned Zig, generated checked-in bindings, safe wrapper; no fallback engine (R78) | runtime loader, hand-written ABI, alternate terminal engine | the user requires libghostty to actually work; building the pinned source removes ABI guesswork and makes the dependency reproducible and testable |
| native rendering | v0.1 Windows draws the composed cell grid and RGBA Kitty images with Win32 GDI from libghostty-derived daemon frames | GPU renderer bindings not exposed by libghostty-vt; alternate terminal engine | satisfies R15–R18/R31–R33 with the required libghostty engine and no GPU dependency; TUI draws the same composed grid with ANSI |
| Kitty PNG decoding | wrapper installs Ghostty's `GHOSTTY_SYS_OPT_DECODE_PNG` callback using `png`, converting to RGBA8 | raw-only Kitty images; alternate engine or extra image crate | libghostty rejects PNG Kitty images unless the runtime decoder callback is installed; Kitty graphics commonly sends PNG (R18, R19) |
| tab navigation commands | add `Command::NextTab` and `Command::PrevTab` and map the default `next-tab`/`prev-tab` actions to them | client guessing tab count from the grid; dropping the default bindings | R43 requires `n`/`p` to act; the wire protocol had only direct `SelectTab` |
| PTY implementation | `portable-pty` for Unix PTY/Windows ConPTY plus `nix` process-group signals on Unix | hand-written fork/ptsname/ioctl/ConPTY FFI | removes the highest-risk unsafe platform code while keeping the dependency list small (R7, R52, R56) |
| session state | in-memory daemon map, no persistence | SQLite/files | nothing in the brief asks for restart survival; in-memory is simpler and matches detach semantics |
| clients per session | multiple attached viewers share the session; grid/Pty size follows the most recently active viewer (`latest`), each viewer has its own active tab and pinned scrollback view; attaching never kicks anyone | one attached client with a busy error; take-over/kick; shared active tab; configurable size policy | multi-viewer attach without kicking plus independent per-viewer tabs (R12, `specs/multi-client-attach`) |
| tabs/status row | always one cell-rendered row: configured `status.left`, `N:title` tabs with auto (OSC title else shell name) or renamed titles (active reversed), right-aligned `status.right` with `#{token}` widgets; scroll window keeps active visible | tab row only when >1 tab; separate status HUD; titles hidden | deterministic layout with tmux-like configured widgets inside the grid only |
| unfocused panes | compositor marks unfocused pane cells DIM; native blends fg/bg toward background by `colors.unfocused_dim` (default 0.45); TUI forwards SGR 2 | focus border/sidebar; rewriting colors in the compositor | focus readable at a glance while sharing compose logic and honoring client theme |
| tab-bar edge | viewer `tabs.position`, sent in `Hello` and on reload, applied session-wide (last reporter wins) | daemon config; per-viewer edge | the status row is inside the composed grid, so per-viewer edges would give viewers different pane geometry; last reporter lets a remote attach use the local user's preference |
| keymap | client-side shared state machine; per-action direct chord or `leader <key>`; default leader `ctrl+b`; `leader :` opens the local command prompt | daemon-side keymap; global-only style | local config works on remote attach; both styles allowed per action; tmux-compatible prompt default |
| keymap safety | direct chords require ctrl/alt, an F-key, or shift + navigation key (e.g. `shift+left`); leader second token is one plain key (single punctuation allowed, e.g. `:`) or a modified chord (e.g. `leader ctrl+left`); unbound leader chords discarded; no `super` | bare-letter single-stroke; `super`/direct punctuation chords; forward unknown leader chords | never steal plain typing; keep parser small for TUI parity and allow tmux prompt, shift-arrow tab switching and modified-arrow resize (R41–R46) |
| command prompt | client-local one-line prompt rendered on the status row; Enter sends `CommandLine`; daemon dispatcher supports rename/new/close/select/detach and Lua plugin commands; `CommandResult` shows errors as notice without disconnect; GUI updates switch spec on `SessionRenamed` | client-only rename; disconnect on prompt error; daemon prompt state | daemon owns names/layout so GUI/TUI/CLI stay consistent; prompt is a client editing surface |
| status widgets | daemon composes `status.left`/`status.right` `#{token}` templates per viewer active tab (session/tab/user/host/cwd/git_branch/git_status/git_dirty/Lua `widget:name`) refreshed ≤2 Hz with per-cwd git cache, while tab selection/close/rename refreshes immediately; cwd from initial cwd plus OSC 7/OSC 9;9 | per-frame git/Lua; delayed active-tab indicator; client-side daemon state queries | tmux-like widgets without extra backend calls or UI chrome; each viewer sees its own active-tab values and feedback is immediate |
| Lua | optional `init.lua` calls `sodium.set(path,value)` under strict revalidation; daemon loads `plugins/*.lua` via vendored Lua 5.4 (`mlua`) registering `command` and `widget`; context fields session/tab/cwd/user/host | system Lua; plugin marketplace; client-side plugin host; unvalidated config mutation | user-requested local extensibility without adding a platform; strict validation and embedded build stay intact |
| keymap conflicts | reject duplicates and direct chord equal to leader | last binding wins | deterministic config errors (R30) |
| default shell | `$SHELL` on Unix; `pwsh`, `powershell`, `cmd` on Windows; then platform fallbacks | `execvp("sh")` only | respects user env, prefers PowerShell on Windows, works on Linux/macOS |
| missing configured shell | fallback order, no failure | fail startup | user asked for fallback to any available shell (R38); only zero shells is an error (R39) |
| config strictness | unknown keys/types/ranges/bindings fail startup | ignore unknown keys | silent typos are harder to debug than an error (R30) |
| config scope | client owns appearance/keys/tab edge; daemon owns shell/upload dir | all-config-on-remote or all-config-on-client | each process applies values it can enforce; local keys/appearance work over SSH |
| uploads | remote SSH only, streamed temp + SHA-256 + no-overwrite reservation; shell-family quoting; bracketed paste only if enabled; local drops/pastes insert quoted paths (R88) | local copy; overwrite; POSIX-only quoting | matches the brief; handles local path insertion and remote target shells/collisions safely |
| upload names | single sanitized component, suffix `-1`, `-2` before the extension | reject bad names; overwrite | safe inside remote dir and never loses data |
| images | daemon stores decoded RGBA, protocol sends chunks, TUI forwards Kitty `a=t`/`a=p`, native composites | forward raw PTY bytes to clients | one tracking source (libghostty in daemon), both clients stay aligned including scrollback |
| Kitty detection | TUI sends a query and waits up to 100 ms | TERM sniffing only | detects actual advertised support; degrades cleanly |
| window chrome | kitty-like: plain OS window with only the standard native title bar; `chrome.enabled=false` hides it; Windows uses a minimal Win32 window, Linux plain GTK4; macOS later | WinUI 3, libadwaita header bars, SwiftUI custom chrome, custom-drawn title bars | matches kitty's restraint and keeps GUI code small; GUI failure never blocks attach (R15–R17) |
| native client scope | Windows Win32 client, Linux GTK4 client (0.11.0) + TUI + headless CLI; macOS AppKit later | all platform backends in v0.1; deferring all native clients | upload and native Kitty require a native surface; the second backend reuses the shared render/selection/upload modules |
| upload size | default 20 MiB via `upload.max_mb`, configurable 1..=4096 | fixed 1 GiB; unlimited | user-facing default that covers docs/images/plaintext without surprising disk use (R80) |
| TUI capabilities | Kitty forwarding (clipped per pane), no OS drop/paste upload | upload from TUI | host terminal owns clipboard/drops; TUI cannot intercept OS files |
| native selection | drag highlight with `colors.selection`; `ctrl+shift+c`/`ctrl+insert` copy selected text to the system clipboard; click focuses panes; TUI selection/copy stays with the host terminal | highlight-only selection; custom selection menus | completes the selection feature instead of leaving a half-behaviour (R40, R64, R85, R89) |
| mouse reporting to PTY apps | libghostty mouse encoder, active-pane `MouseTracking` state, `Mouse`/`FocusPane` messages; Shift-drag selects; wheel scrolls scrollback when reporting is off | client-side hard-coded SGR encoding; always selecting in mouse apps | uses the pinned terminal engine's mode/format handling and keeps native selection reachable (R85, R86) |
| paste and drop input | native text paste uses `Paste` with server-side bracketed framing; local file drops/file-list pastes send quoted `PastePaths`; remote drops still upload | raw `Input` text; ignoring local drops; client-side shell quoting | keeps quoting and bracketed paste tied to the focused pane's actual shell/terminal state (R87–R89) |
| backpressure | one coalesced pending frame per attached client; dirty-row merge with bounded queue and `Full` fallback; PTY reads never wait on client writes | unbounded per-client frame queue; blocking PTY on socket write | a slow consumer must not freeze panes or grow memory (R83) |

## Risks and rollback

- **libghostty build and pin.** libghostty is mandatory and built from a pinned Ghostty commit with
  the pinned Zig toolchain (R78); a missing toolchain, bad pin or ABI mismatch blocks the whole
  workspace build, by design — there is no fallback engine. Mitigation: the pin lives in
  `LIBGHOSTTY_PIN`, generated bindings are checked in, and CI builds/smoke-tests libghostty on all
  three OSes. Rollback is reverting the pin/bindings commit, not swapping engines.
- **Pane layout correctness.** BSP split/close/resize is pure logic and must be covered by tests
  for right/below placement, equal splits, minimum sizes, focus after close, cursor pos, PTY
  resize, and Kitty clipping at dividers; a layout bug shows as overlapping content or wrong PTY
  sizes.
- **Daemon singleton/socket edge cases.** Concurrent auto-starts, stale sockets and last-session
  exit are tested with real temp sockets/pipes; on Windows the named-pipe DACL is verified by a
  non-owner open attempt where the environment allows it.
- **Slow-client backpressure.** Frame coalescing is tested with a deliberately slow fake client;
  terminal output must stay bounded and PTY reads must not block.
- **Session/name/cap validation.** Invalid names, duplicate sessions, unknown ids, over-limit
  captures/uploads, image eviction and tab/pane caps are unit-tested; the CLI prints errors to
  stderr and changes nothing.
- **Native window availability.** Windows uses a minimal Win32 window and Linux a plain GTK4
  window; if either cannot initialize (or GTK init fails on a headless Linux host), R14 falls
  back to TUI. The macOS AppKit module remains a later milestone and cfg-gated.
- **Protocol version skew.** Local and remote client/daemon versions must match; mismatch is
  rejected at `Hello` with `unsupported protocol version` and no state change.
- **Upload safety.** Path traversal and overwrite are covered by unit tests on temp directories;
  a failure leaves a temp file only until the uploaded task removes it, never a partial final file.
  The default 20 MiB cap is enforced on declared and received bytes; raising `upload.max_mb` is
  validated and documented, with the temp file still streamed rather than buffered.
- **Kitty v0.1 feasibility.** TUI forwarding must crop placements to pane rectangles via Kitty
  source-crop parameters; tests cover offsets, clipping and scrollback. Native Windows compositing
  draws RGBA Kitty images with GDI from composed daemon frames; libghostty remains the only
  terminal engine and a libghostty build/init failure blocks startup (R78).
- **Keybinding surprises.** A malformed or conflicting config fails startup instead of silently
  rebinding; plain-letter single-strokes are rejected; a TUI host that intercepts a chord simply
  never matches it. Leader `ctrl+b` remains tmux-compatible.
- **Shell fallback.** If `$SHELL`/PATH are abnormal, the documented order picks a real executable
  or fails with `no usable shell found`; no tab is created in the failure case.
- **Control authority.** A headless control client has the same power as an attached client over the
  user's socket/SSH account, including `session kill` and writing to panes. It is protected by the
  same local socket permissions/SSH auth; control output may contain terminal output (including
  secrets), so it is printed only to the caller and never logged or sent anywhere (R11, R48).
- **Process kill limits.** Unix process-group signals and Windows ConPTY close cover normal
  shells; a descendant that daemonized into a new session/process group can survive. The spec
  says "where supported" rather than promising every descendant; tests assert the pane child and
  its group terminate.
- **No persisted data, no resurrection.** While the session host lives, detach/reattach resumes
  the live session normally. Restarting or replacing the public `sodiumd` frontend preserves the
  host; a session-host restart or machine reboot loses every session, tab, layout, scrollback and
  process; the next attach with that name starts fresh (R47). Rollback is a revert of the
  workspace commits; there are no migrations or user data to restore. Remote uploaded files are
  the only side effect and stay on the remote host.
