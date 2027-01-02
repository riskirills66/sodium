# Design notes

Why shipped features are the way they are: decisions, constraints and the traps found on the way.
The code is the authority; a newer change may have moved a detail. This page is for the moment a
change looks wrong and you need to know whether the oddness is on purpose.

Procedures are not here. They live in the repository's skills
([`.agents/skills/`](../.agents/skills)) and in [`development.md`](./development.md) and
[`operations.md`](./operations.md).

## Format

Each entry names the decision, the reason it exists, and the trap it prevents:

- **Decision** — what is done this way, with the file or surface it affects.
- **Why** — the constraint, incident or product choice that forced it.
- **Trap** — what breaks when someone "fixes" it without knowing the reason.

## Decisions

### Product stance

- **Decision** — `sodium` is a simple but capable terminal multiplexer: tabs, BSP panes, one
  cell-rendered status/tab row, config (TOML plus optional Lua overrides/plugins), Kitty graphics,
  remote upload, headless CLI control and a tmux-like command prompt. It is never described as an
  "agentic terminal multiplexer"; there are no AI, agent, workflow, cloud or plugin-marketplace
  surfaces, and no sidebars, persistent session lists or badges.
- **Why** — the product is a focused terminal multiplexer. Capability adds CLI commands and
  opt-in cell-grid features, not separate UI panels, and clutter is the thing it deliberately
  avoids.
- **Trap** — calling `sodium` agentic in docs, strings or comments, or adding prompt/chat panes,
  workflow dashboards, plugin marketplaces or account surfaces because they seem "capable".

### Session resume and no resurrect

- **Decision** — while the session host still holds a session's processes, detach/lost connection
  leaves tabs, live panes, scrollback and terminal contents intact and a later attach resumes
  them unchanged. Restarting or replacing the public `sodiumd` frontend keeps the session host
  and all live sessions; closing/reopening client windows also only reconnects. When the session
  host exits or the machine reboots, the in-memory state is gone; attaching to the same session
  name creates a fresh session and first tab. Nothing is restored from disk.
- **Why** — while the host lives, resume is ordinary reattach, and splitting the replaceable
  frontend from the host lets updates restart the daemon frontend without killing panes. After
  the host exits or reboots the processes are gone; persistence, stale snapshots and resurrect
  failure modes were explicitly rejected by the user.
- **Trap** — adding a snapshot/resurrect layer that fakes dead processes, making detach kill the
  session's processes, or killing the session host when the public frontend exits. Those violate
  the product contract (R3, R47).

### Headless CLI control

- **Decision** — `sodium session`, `sodium tab` and `sodium pane` are short-lived control
  connections (`crates/sodium-cli`, `sodium-core/src/control.rs`). They print plain
  text/TSV to stdout, errors to stderr, need no window, raw mode or TTY, auto-start the local
  daemon, and work over `--ssh`. Exit codes are 0 success, 1 runtime/target failure, 2
  usage/config/invalid argument.
- **Why** — sessions, panes and their processes must be scriptable from a shell while the
  surface stays simple and headless.
- **Trap** — requiring TTY/TUI/attach for control, printing JSON/ANSI/spinners, or changing exit
  codes. Headless output is a contract scripts parse.

### Control connections versus attached viewers

- **Decision** — control connections have a separate role from attached viewers: any number may
  run concurrently, including while one or more viewers are attached, and none counts as an
  attached viewer. They receive `ControlResult`, not the `Full`/`Cells` view stream.
- **Why** — scripts must inspect and drive a live session without kicking other viewers off, and
  viewers may attach alongside each other without displacing anyone.
- **Trap** — counting control connections as attached viewers, rejecting control commands while
  viewers are attached, or letting a control connection hold an attach slot.

### Pane identity

- **Decision** — each pane gets a stable daemon-unique `PaneId(u32)` from a monotonic counter
  (`sodium-core/src/tabs.rs`, `session.rs`). Ids are never reused and stay valid until the pane
  closes. Tab indexes are separate, 1-based display data.
- **Why** — closing earlier panes otherwise shifts tab indexes and retargets scripts at the wrong
  process.
- **Trap** — using tab indexes or leaf positions as pane identity, or recycling ids after close.

### Pane zoom and floating panes

- **Decision** — each tab remembers one optional zoomed pane and one optional floating pane. Zoom
  fills the tab's content area (the status/tab row stays) and resizes only that pane; focusing a
  different pane, splitting, or closing the zoomed pane clears zoom, and unzooming resizes all
  tiles back. A zoomed tab keeps its zoom while another tab is active. The floating pane lives
  outside the BSP tree in a centered 3/4 overlay with a one-cell box border; the tab allows one
  floating pane at a time, and closing the last tiled pane promotes the floating pane to a tiled
  leaf instead of ending the tab (`crates/sodium-core/src/{layout,tabs,session,compositor}.rs`).
- **Why** — zoom gives a focused log or editor the full grid without mutating the layout, and a
  floating pane gives a secondary task a persistent shell above the tiles without changing their
  geometry. Keeping both as tab flags leaves BSP math and tile collapse unchanged.
- **Trap** — storing zoom globally so switching tabs loses each tab's view, resizing hidden
  panes while zoomed (their PTYs must keep their tile size until unzoom), putting the floating
  pane in the BSP tree (collapse and split math would treat it as a tile), allowing more than one
  floating pane, or closing the tab when the last tiled pane closes while a floating pane remains.
  Floating geometry is fixed centered 3/4 (`shortcut: single centered floating pane, upgrade if
  arbitrary geometry is requested`); there is no move/resize state or multiple overlay layer.

### Split orientation cell metrics

- **Decision** — `new-pane` orients splits from the focused pane's actual rendered pixel size
  (`sodium-proto`, `layout.rs`, `session.rs`). Clients report DPI-aware fractional `CellMetrics`
  (thousandths of a pixel) and `ViewportMetrics` (the padded client grid area in physical pixels)
  in `Hello` and every `Resize`; the native GUI enables DPI awareness and measures the selected
  font with fractional `GetCharABCWidthsFloatW` advances, sending metrics before the first split.
  Orientation uses pane cell counts against the rendered viewport share (including the sub-cell
  remainder), not just whole-cell glyph boxes: a 75×37 right pane in a 150×38 grid inside a
  1350×697 px viewport is 675×678.7 px and splits top/bottom, whereas whole-cell multiplication
  gives 675×666 px and wrongly splits right. Integer-rounded 9×23 px cells on a 78×30 pane would
  also wrongly split right (702 ≥ 690); fractional 8.6×23 px metrics give 670.8 < 690 and split
  top/bottom. TUI clients report zero metrics and keep the 1:2 fallback because host terminals do
  not expose reliable cell pixels.
- **Why** — visual orientation must match the actual rendered pane rectangle, not cell counts,
  rounded integer cell sizes, or only the glyph box while ignoring leftover viewport pixels;
  close aspect ratios flip on less than a pixel per cell or a few pixels of remainder.
- **Trap** — measuring cell metrics only on the first `Resize` (the initial handshake has zero
  metrics and the first split can precede the resize), rounding fractional GDI advances before
  multiplying by dozens of cells, ignoring the viewport pixel remainder when a pane nearly fills
  a square region, or forgetting DPI awareness/device DPI when measuring and rendering the font.

### Pane layout (BSP)

- **Decision** — each tab owns one binary space-partition tree: `Split { axis: LeftRight |
  TopBottom, first, second, share }` with a per-split per-mille `share` (500 by default, equal)
  and one separator cell between children (`sodium-core/src/layout.rs`, `tabs.rs`,
  `compositor.rs`). Creating a pane splits the focused pane with share 500 and puts the new pane
  in the second half: `LeftRight` (to the right) when the focused pane's inner rect has
  `width >= height`, otherwise `TopBottom` (below). The new pane becomes focused; there is no
  manual split-direction command.
- **Why** — this is the user's BSPWM-style single-bind behavior: deterministic, balanced, with no
  extra layout command surface, while `resize-pane` updates a share and `swap-pane` exchanges
  leaf ids without rebuilding the tree.
- **Trap** — adding split-direction options, largest-leaf placement or "smart" resizing. Also
  treat separators as structural grid cells (`│`, `─`, junctions) that consume a cell and reduce
  PTY inner sizes; drawing them as overlay decoration breaks layout and clipping math. Zoom and
  floating panes are separate tab flags, not extra BSP layout modes.

### Pane border style

- **Decision** — `panes.border_lines` selects `"single"` (default) or `"double"` box-drawing
  glyphs for tiled dividers and the floating border; `panes.active_border_color` optionally sets
  the foreground colour of border cells within one cell of the focused tiled pane's rectangle
  (junctions stay continuous) and the floating border while the floating pane is focused. Both
  are daemon-owned compositor settings applied live by `reload-config`; `[panes]` is strictly
  validated and omitted from serialization only when the optional colour is absent.
- **Why** — maps tmux's `pane-border-lines double` and `pane-active-border-style fg=brightred`
  directly to sodium config without new window chrome, protocol fields or layout changes.
- **Trap** — colouring inactive borders, breaking junctions when only one side is active, styling
  the floating border while a tiled pane is focused, or storing these in client-only `colors.*`
  even though the daemon composes border cells.

### Pane resize and swap

- **Decision** — `resize-pane -L|-R|-U|-D [cells]` (tmux defaults: `leader ctrl+arrow` = 1 cell,
  `leader alt+arrow` = 5 cells) moves the focused tiled pane's nearest matching border:
  horizontal split for left/right, vertical for up/down, innermost matching ancestor first.
  Geometry computes each split from `share` as `available * share / 1000`, clamped to recursive
  subtree minima (`min_width`/`min_height`); resize converts the clamped desired length back to a
  share with ceiling so the current cell result is exact. `swap-pane -U|-D` (`leader {`/`}`)
  exchanges leaf pane ids with the previous/next leaf in depth-first order, wrapping; split axes
  and shares stay in place, focus stays on the same pane id, and PTYs resize to the new rects.
  Floating panes reject both with a clear error; resizing while zoomed updates the hidden ratio
  and keeps zoom. A resize chord latches repeat mode so OS key repeat while holding the chord
  keeps resizing without pressing the leader again; any different chord exits repeat mode and is
  processed normally, and swap actions do not latch.
- **Why** — matches tmux's default resize/swap bindings, preserves pane processes and ratios
  across window resizes, and keeps the BSP tree as the single owner of geometry.
- **Trap** — resetting siblings to equal shares after resize (breaks repeat resizes/window
  resize), swapping whole subtrees instead of pane ids (loses ratios), clamping only direct
  children (nested splits collapse to zero), forgetting to resize PTYs after resize/swap, or
  letting a floating pane enter the BSP layout for resize/swap. Arrow direction moves the border
  itself (`Left`/`Up` decrease first share, `Right`/`Down` increase it), so both the grow and
  shrink arrows work regardless of which child contains the focused pane.

### Pane close and focus

- **Decision** — closing a pane removes its leaf and promotes its sibling; focus moves to the
  previous leaf in depth-first order or the first. `next-pane` cycles the viewer's active tab's leaves in
  depth-first order, wrapping. Each tab remembers its focused pane; each viewer has its own active
  tab, and only that tab's focused
  pane receives input and draws the cursor.
- **Why** — simple, predictable keyboard model; focus is also visually clear because unfocused
  panes dim toward the background.
- **Trap** — closing onto another tab, showing multiple cursors, keeping focus on a closed pane,
  or forgetting to recompute pane rects and PTY sizes after close, focus, tab switch or resize.

### Run, send and key semantics

- **Decision** — `pane run` takes exactly one `<command>` argument after `--`, writes it verbatim
  followed by CR (`\r`) to the target pane and returns immediately. `pane send` writes literal
  UTF-8 text with no newline. `pane key` parses one key/chord and encodes it with terminal modes.
  All three bypass the keymap.
- **Why** — preserves shell syntax exactly, avoids lossy argument joining, and shell prompts are
  not machine-readable, so `run` cannot wait for completion.
- **Trap** — joining multiple args with spaces, adding quotes/escapes around the command, waiting
  for or parsing shell prompts, or routing control input through the keymap.

### Pane capture

- **Decision** — `pane capture` prints the target pane's terminal text plus scrollback, defaulting
  to the viewport height and accepting `--lines 1..=10000`. It excludes the tab bar, dividers and
  other panes, strips trailing blank cells per line and trailing blank lines, and ends with `\n`
  only when non-empty.
- **Why** — scripts need one pane's terminal text, not chrome or padding, and capture memory must
  be bounded.
- **Trap** — capturing from the composed grid (leaking dividers/tab bar/other panes), returning
  right-padded lines, moving the shared terminal's or any viewer's scroll offset, or allowing
  unbounded counts.

### Control output, errors and exit codes

- **Decision** — headless control writes plain text/TSV to stdout, ordinary error text to stderr,
  and exits 0 (success), 1 (target/daemon/protocol/runtime failure) or 2 (usage/config/invalid
  argument). No colour, decoration or JSON.
- **Why** — headless and clutter-free, with no serialization dependency needed; errors are easier
  to diagnose as plain lines.
- **Trap** — adding JSON/ANSI output, printing errors to stdout, exiting 0 on failed mutations,
  or changing the documented tab/line formats.

### Session names

- **Decision** — session names are 1–64 characters matching `[A-Za-z0-9][A-Za-z0-9._-]*`; invalid
  names are rejected before any state change.
- **Why** — keeps `session list` output parseable and error semantics simple (R74).
- **Trap** — allowing spaces, leading dots, slashes or empty names, or validating after creating
  a session/client.

### Daemon lifecycle

- **Decision** — local endpoint binding is a singleton: only the winner serves; concurrent
  auto-starters retry connect for up to 5 s and connect to the winner; a loser exits cleanly. A
  stale Unix socket path is removed only when it is a socket owned by the current user; otherwise
  startup fails and leaves the path untouched. The daemon exits and removes its socket when the
  last session closes. An auto-started daemon that has not yet held a session stays up so
  `session list` can connect, then exits once a session it held closes.
- **Why** — avoids races between concurrent starters, lingering idle daemons and deleting a path
  someone else owns.
- **Trap** — unconditional stale-path unlink, spawning multiple daemons, never exiting after the
  last session, or exiting immediately on an empty auto-start so `session list` fails.

### Resource limits

- **Decision** — 32 tabs and 64 panes per session; capture `--lines` 1..=10000; upload default
  20 MiB via `upload.max_mb` (1..=4096); Kitty store 256 images / 64 MiB per session with
  oldest-image eviction and `GraphicsRemove`; bounded coalesced client frames; composed grid
  bounded before resize.
- **Why** — prevents memory, disk and socket blowups under real use while keeping defaults small.
- **Trap** — removing caps or enforcing them only client-side; upload size must be checked by the
  daemon against both declared and received bytes, and eviction must accompany removal messages
  so clients do not keep stale placements.

### Process termination

- **Decision** — closing a pane/tab/session terminates the pane's process and signals its
  process group where supported (SIGTERM/SIGHUP on Unix; ConPTY/process close on Windows).
  Detached descendants that daemonized into a new session or process group may survive.
- **Why** — the OS cannot guarantee killing setsid/daemonized descendants; the contract says
  "where supported" rather than overpromising.
- **Trap** — claiming every descendant is always killed, or only terminating the shell handle
  without signalling its process group on Unix (leaving the child running).

### Workspace shape

- **Decision** — six crates under `crates/`: `sodium-ghostty-sys`, `sodium-proto`,
  `sodium-core`, `sodium-tui`, `sodium-gui`, `sodium-cli`. `sodium-proto` is std-only; only
  `sodium-ghostty-sys` calls libghostty; `sodium-core` never imports a GUI toolkit.
- **Why** — one crate per responsibility keeps the wire protocol dependency-free and confines
  the C/FFI and platform code to small leaves.
- **Trap** — collapsing the workspace into one binary crate, leaking Tokio or platform types into
  `sodium-proto`, or moving libghostty calls into core/GUI/TUI.

### Async runtime and protocol codec

- **Decision** — Tokio provides IPC, PTY/process IO, signals and timers in the runtime crates;
  the `sodium-proto` frame codec is synchronous and std-only, with hand-written wire encoding.
- **Why** — keeps the wire codec easy to test and shared identically by daemon, TUI and GUI.
- **Trap** — pulling Tokio or async traits into `sodium-proto`, or replacing the explicit codec
  with serde while claiming the dependency list is still exact.

### libghostty pin and only engine

- **Decision** — libghostty-vt is built from the pinned Ghostty submodule
  (`crates/sodium-ghostty-sys/vendor/ghostty`, pin in `LIBGHOSTTY_PIN`) with the pinned Zig
  toolchain and linked statically by `build.rs`. Bindings are generated from the pinned header
  and checked in; a safe wrapper exposes terminal operations. There is no runtime library loader,
  hand-written ABI, optional engine or alternate terminal emulator.
- **Why** — the user requires libghostty to actually work. Building the pinned source removes ABI
  guesswork and makes the dependency reproducible; a build failure should fail the build rather
  than silently ship a different engine.
- **Trap** — adding `dlopen`/runtime discovery, hand-editing bindings/ABI, or falling back to
  another terminal emulator when the library is missing or init fails. Runtime init failure must
  fail startup with `libghostty init failed: <detail>`.

### Native rendering (Windows GDI)

- **Decision** — in v0.1 the Windows native client (`crates/sodium-gui`) draws the composed
  cell grid and RGBA Kitty images with Win32 GDI from daemon frames produced by libghostty in the
  daemon.
- **Why** — libghostty-vt exposes render-state snapshots, not a GPU renderer C API; GDI satisfies
  the native window and Kitty requirements with no GPU dependency while libghostty stays the
  terminal engine.
- **Trap** — assuming the GUI parses PTY output or links its own terminal engine, or replacing
  GDI with a GPU/custom-chrome surface that enlarges the GUI and breaks the dependency policy.

### Kitty PNG decoding

- **Decision** — the safe wrapper installs libghostty's `GHOSTTY_SYS_OPT_DECODE_PNG` callback
  implemented with the `png` crate, decoding Kitty PNG payloads to RGBA8 before libghostty stores
  them.
- **Why** — libghostty rejects PNG Kitty images without its runtime decoder callback, and Kitty
  graphics commonly use PNG.
- **Trap** — omitting the callback (PNG placements silently vanish), forwarding raw PTY bytes
  instead, or adding another image crate beyond `png`.

### Tab navigation protocol commands

- **Decision** — the wire protocol includes `Command::NextTab` and `Command::PrevTab`, and the
  default `next-tab`/`prev-tab` actions map to them.
- **Why** — the default keymap requires `leader n`/`leader p` to act, while the initial command
  enum only had direct `SelectTab`.
- **Trap** — having the client guess tab count from the composed grid or dropping the default
  bindings; adding new commands on only one side of the protocol.

### PTY implementation

- **Decision** — `portable-pty` handles Unix PTY and Windows ConPTY creation, resize and child
  handling; `nix` (Unix only) supplies process-group signalling for pane/session close.
- **Why** — removes the highest-risk hand-written unsafe platform FFI while keeping the
  dependency list small.
- **Trap** — hand-rolling fork/ptsname/ioctl/ConPTY FFI, or assuming child kill signals the whole
  process group; use the shared wrapper and `nix` group signals.

### ConPTY build for Kitty graphics

- **Decision** — Windows packages ship `windows/conpty/conpty.dll` + `OpenConsole.exe` (Windows
  Terminal OpenConsole 1.22.2511.24002) beside the binaries; `sodium_core::host` copies that pair
  from the daemon directory beside the staged `sodium-host.exe` in `%TEMP%\sodium-hosts\<hash>\`.
- **Why** — the Windows inbox conhost ConPTY (10.0.26100) strips Kitty graphics APC sequences
  (`ESC _ G ... ESC \`) from pane output, so the native GUI never sees images from yazi, omp or
  other pane apps. A sideloaded newer ConPTY relays them, and `portable-pty` loads `conpty.dll`
  from the host executable's directory, so the staged host needs the pair next to it.
- **Trap** — staging only the host exe (images silently vanish), or assuming the inbox ConPTY
  relays APC bytes.

### Session state

- **Decision** — sessions, tabs, panes, terminals and scrollback live only in the session host's
  in-memory map (`sodium-core/src/server.rs`, `session.rs`). No database or files hold session
  state.
- **Why** — in-memory state is simpler and matches detach/no-resurrect semantics; separating the
  deterministic session owner from the replaceable public frontend lets updates restart the
  daemon without dropping live panes.
- **Trap** — adding SQLite or file snapshots, assuming an exited session host can list or restore
  previous sessions, or moving session ownership back into the public frontend.

### Frontend proxy and session host

- **Decision** — `sodiumd` binds the public endpoint and byte-proxies each accepted connection to
  the private session-host endpoint (`default_host_endpoint`). It starts the host from a
  content-addressed copy of its own executable (`sodium-host.exe --host` in the user's temp
  directory) so installed binaries can be replaced while the host runs. The public frontend
  exits when the host exits or, when auto-started, two seconds after its last client disconnects;
  the host stays alive with detached sessions and exits after its last session closes or when
  killed. The wire protocol is v19 and the frontend is protocol-transparent.
- **Why** — the PTYs/ConPTY and libghostty terminal state belong to the host and survive frontend
  restarts and updates; no state serialization, handle transfer or daemon resurrection is needed.
  Auto-started frontend idle exit lets the next client launch the newly installed frontend binary
  while the host keeps the sessions.
- **Trap** — holding PTYs in the frontend, letting frontend shutdown cascade to the host, binding
  the public endpoint in the host too, sharing the session host across protocol-incompatible
  builds, or leaving the installer replacing the running daemon binary.

### Clients per session

- **Decision** — multiple viewers attach to one session. The session grid and pane PTYs are sized
  to the window size of the most recently active viewer (attach, keys, paste, mouse input or a
  command); a resize updates only that viewer's size and scrolling never changes activity. When
  the active viewer leaves, the most recently active remaining viewer becomes the size owner.
  Tabs and their pane layouts/terminals are shared, but each viewer has its own active tab and
  scrollback view of that tab's focused pane, pinned to the content it was reading as new output
  arrives and reset to the live bottom on its own tab switch, shared view changes and grid
  resizes. Selecting, cycling, creating or closing tabs from a viewer changes only that viewer's
  active tab (and the session default for new viewers); closing a shared tab remaps every
  viewer's index. Attaching never kicks or takes over another viewer. Control connections are not
  viewers. The wire protocol version is 19.
- **Why** — several windows can watch and drive one session at once without one viewer silently
  replacing another; latest-activity sizing keeps the grid on the viewer being used, and
  per-viewer tabs/scrolling let one viewer work in one tab or read history without moving
  another's view.
- **Trap** — allowing only one viewer or rejecting attach because a session already has a
  viewer, counting control connections as viewers, resizing on a non-active viewer's resize or
  letting scroll change the active viewer, sharing one active tab or scroll offset across viewers
  or letting one viewer's tab switch/click/new tab move another, letting new output move a
  scrolled viewer's rows, or resurrecting processes from a previous daemon run.

### Tabs and the status/tab row

- **Decision** — the single cell-rendered row inside the terminal grid is always present:
  optional `status.left` text, 1-based tab labels (`N:title` where the title is the explicit
  `rename-tab` title, else the focused pane's terminal title from OSC 0/2 reduced to an
  executable basename when it is a path, else its shell name; ordinal alone only when none
  exists), optional right-aligned `status.right` text, active tab reversed per viewer in default
  foreground/background, and a contiguous tab window that keeps the active tab visible. Status
  formats use tmux-like `#{token}` placeholders: `session`, `tab`, `tab_index`, `tab_title`,
  `user`, `host`, `cwd`, `git_branch`, `git_status`, `git_dirty`, and `widget:<name>`/`lua:<name>`.
  Templates also support `#[fg=#rrggbb]`/`#[fg=default]` directives, `|headN`/`|tailN` filters,
  and `#{index}`/`#{title}` aliases; optional `tabs.format` / `tabs.current_format` replace the
  legacy `N:title` labels with styled per-tab segments (template-owned spacing, no implicit
  separator) while preserving the active-tab overflow window. `tabs.max_title_width` (default
  24 cells, configurable `4..=128`) bounds rendered title text including trailing `...`, so a
  long terminal title cannot consume the whole row; explicit filters are bounded by the same
  limit.
  The daemon refreshes status tokens from the focused pane (OSC 7/OSC 9;9 where present, else
  the deepest live descendant process cwd on Windows, else live shell process cwd where
  exposed, else the pane's starting directory) and git status at most
  twice per second; Lua widgets run in the same refresh. The row is still
  one grid row and never a separate UI widget.
- **Why** — deterministic layout that never jumps and renders in the client's own font, while
  giving users tmux-like configured widgets (user, branch, dirty status) without adding chrome
  outside the grid.
- **Trap** — hiding the row when there is only one tab (layout jumps), rendering it as a widget
  outside the grid, letting the active tab scroll out of view when narrow, blocking PTY pumping
  by running git/Lua on every frame instead of the cached status refresh, executing shell commands
  from `#(...)` format syntax, or allowing malformed style directives to silently become text.

### Tab-bar edge

- **Decision** — `tabs.position` is viewer-reported but session-global: a viewer sends its
  configured top/bottom edge in `Hello` and on config reload, and the daemon applies the last
  reported position to the session so every viewer shows the tabs row there.
- **Why** — the status row is inside the composed grid, so per-viewer positions would give
  viewers different pane geometry and PTY sizes; last reporter wins lets a remote attach use the
  local user's preference without viewers diverging.
- **Trap** — reading tab edge only from daemon config on a remote attach, giving viewers
  different tab edges, or forgetting to recompute the composed grid and pane rectangles when the
  edge/position changes.

### Keyboard encoding and modified keys

- **Decision** — the daemon encodes `Message::Key` and `pane key` with libghostty's key encoder
  (`ghostty_key_encoder_setopt_from_terminal`), so keys follow the pane terminal's active modes:
  DECCKM cursor-key mode, xterm modifyOtherKeys=2 (`CSI > 4 ; 2 m`) and the Kitty keyboard protocol
  flag stack (`CSI > flags u` / `CSI < u`). Shift+Enter and other modified non-text keys encode as
  `CSI 13;2u` when the app pushed Kitty flags, `CSI 27;2;13~` under modifyOtherKeys, and keep
  legacy bytes where neither applies. The TUI host pushes the Kitty disambiguate flag (`CSI > 1 u`,
  popped with `CSI < u` before leaving the alternate screen) and decodes `CSI … u` keys back into
  chords; non-text literal keys are forwarded as `Message::Key` so each pane gets its own mode,
  while plain text still travels as literal bytes.
- **Why** — modern terminals (Ghostty, kitty, WezTerm, Windows Terminal 1.25+, VS Code) distinguish
  modified Enter and Escape with these opt-in protocols; apps such as omp request them and decode
  plain `\r`/`\n` as submit, so legacy encoding made Shift+Enter unusable inside sodium. Reusing
  libghostty's encoder matches Ghostty without a hand-maintained key table.
- **Trap** — dropping Shift for Enter/Tab/Backspace/Escape in the encoder, ignoring the pane's
  queued Kitty flags, pushing flags on the main screen and popping on the alternate screen
  (mismatched stacks), or forwarding host Kitty sequences as raw bytes to a legacy pane.

### Keymap ownership and style

- **Decision** — keymap parsing and the client state machine are shared client code
  (`sodium-core/src/keymap.rs`). Each action can be a direct chord or a leader binding; default
  leader is `ctrl+b`.
- **Why** — local keybindings must work on remote attach, both binding styles are useful, and
  tmux-compatible defaults are expected.
- **Trap** — moving keymap enforcement into the daemon (remote attach would then use the remote
  config), or supporting only one binding style.

### Keymap safety grammar

- **Decision** — direct chords must include `ctrl` or `alt`, be a function key, or be `shift` plus
  a navigation key (`left`/`right`/`up`/`down`/home/end/page/insert/delete) for tmux-style
  `S-Left`/`S-Right`; direct chords use ASCII letters/digits or named keys (no `super`, no
  punctuation chords). A leader binding's
  second token is either one plain key (including a single printable punctuation character such
  as `:` for `leader :` or `{`/`}` for swap-pane) or a full modified chord such as
  `leader ctrl+left` / `leader alt+down` for resize-pane. Unmatched input passes through; a leader
  followed by an unbound chord discards it and returns to normal; pressing the leader twice sends
  one literal leader input.
- **Why** — never steal plain typing, keep the parser small enough for TUI byte-stream parity,
  avoid surprising forwarding of unknown leader sequences, allow tmux's `prefix :` prompt, and
  carry tmux's modified-arrow resize bindings after the leader.
- **Trap** — allowing bare-letter direct bindings, `super` or direct punctuation chords, or
  forwarding the second chord of an unknown leader sequence to the terminal. Resize repeat is a
  same-chord latch cleared by any different chord, GUI literal input, or TUI raw bytes; non-resize
  actions never enter repeat.

### Keymap conflicts

- **Decision** — config validation rejects duplicate direct chords, duplicate leader sequences
  and any direct chord equal to the leader chord.
- **Why** — deterministic config errors beat order-dependent "last binding wins" behavior.
- **Trap** — letting later bindings silently override earlier ones or accepting a direct binding
  that shadows the leader.

### Default shell

- **Decision** — when `shell` is not configured, resolution follows the platform order starting
  from `$SHELL` (Unix) or `%COMSPEC%` (Windows), then the documented command fallbacks. Shells
  launch with no arguments, except `pwsh`/`powershell`, which launch with `-NoExit -Command` to
  wrap the prompt and emit OSC 9;9 for the current filesystem location. A session's first pane
  starts in the daemon's current directory; splits, floating panes and new tabs start in the
  focused pane's directory: shell OSC 7/OSC 9;9 when it differs from the shell OS cwd, else the
  deepest live descendant process cwd on Windows, else OSC or the live shell cwd, else the pane's
  starting directory, falling back to the
  daemon's current directory when that path is unknown or gone. The CLI starts a daemon in the
  launcher's directory; when that directory is the daemon's own program directory (installed
  Start Menu shortcut or portable EXE launch), it uses the user's home directory instead. The
  installer shortcut also sets `WorkingDir` to `%USERPROFILE%`. The starting directory is passed
  explicitly to the PTY spawn.
- **Why** — respects the user's environment and works across Windows, Linux and macOS; the
  explicit cwd prevents ConPTY from starting shells in the user profile instead of the launch
  directory, and inheriting the focused pane's directory matches terminal expectations.
  PowerShell `Set-Location` does not change its OS process cwd, so sodium's prompt wrapper emits
  OSC 9;9; a foreground child's cwd (an app launched from the shell after `cd`) wins when the
  shell's OSC and OS cwd agree.
- **Trap** — hardcoding `execvp("sh")` or `cmd.exe`, ignoring `$SHELL`/`%COMSPEC%`, passing
  unneeded arguments/flags to non-PowerShell shells, or spawning splits/tabs in the daemon cwd
  instead of the focused pane's directory.

### Missing configured shell falls back

- **Decision** — a configured `shell` that does not exist or is not executable logs
  `warning: configured shell '<value>' not found; using '<path>'` on daemon stderr and falls back
  to the first available shell; only when no candidate exists does terminal start fail with
  `no usable shell found` and leave the session unchanged.
- **Why** — a configured path may be stale after a sync or platform move; the user asked for
  fallback to any available shell rather than failing startup (R38).
- **Trap** — treating an unresolvable configured shell as a config/startup error, treating
  non-existence as a config validation error, or creating a tab/session before proving a shell
  exists.

### Config strictness

- **Decision** — the TOML config is loaded and strictly validated before any work: unknown keys
  or tables anywhere, wrong types, out-of-range values and invalid keybindings print
  `config error: <detail>` to stderr and exit non-zero without starting a client or session.
- **Why** — silent typos are harder to debug than an explicit error, and invalid settings must
  not half-apply.
- **Trap** — ignoring unknown keys, defaulting malformed values, or loading config after parsing
  CLI arguments/spawning a daemon.

### Config ownership

- **Decision** — the client's local config owns appearance (`chrome.enabled`, `font.*`,
  `colors.*` including `colors.unfocused_dim`, `background.opacity`), `tabs.position` and
  `keys.*`; the daemon host's config owns `shell`, `status.*`, `upload.remote_dir`,
  `upload.max_mb`, and the Lua plugin host (`lua.*`, `init.lua`, `plugins/*.lua`). Config-level
  Lua overrides run wherever config is loaded (clients and daemon), so local appearance/keymap
  overrides work over SSH; plugin commands/widgets live in the daemon. For remote uploads the
  daemon's `upload.max_mb` is authoritative.
- **Why** — each process applies the values it can actually enforce; local keys and appearance
  work over SSH, while status rendering, shell and upload limits belong to the machine running
  processes.
- **Trap** — shipping the local config wholesale to the remote daemon or enforcing upload size
  only in the client. A client-side cap that disagrees with the daemon produces confusing
  failures; stream chunks and report the daemon's `upload too large`.

### Uploads

- **Decision** — upload capture lives only in the native client. File drops and pasted file
  lists on a remote SSH target upload to the remote daemon; in a local session drops and
  file-list pastes insert shell-quoted local paths. A clipboard image is decoded (registered
  `PNG` when valid, otherwise `CF_DIB`/`CF_DIBV5` encoded to PNG) and named
  `pasted-image-<unix_ms>.png`: a remote SSH target uploads it, while a local session writes it
  exclusively to the system temporary directory and inserts that quoted path. The daemon streams
  uploaded chunks to a temp file, hashes with SHA-256, enforces size, requires exact
  length/digest, quotes the remote path for the active shell family, and injects it into the
  active focused pane, wrapped in bracketed-paste markers only when that terminal has bracketed
  paste enabled. Any failure injects nothing and reports `upload failed: <detail>`.
- **Why** — matches the remote-upload requirement; streaming keeps memory bounded, digest and
  active-pane re-checks prevent injecting a path for a failed copy, and shell-family quoting is
  needed for PowerShell/cmd/fish as well as POSIX shells. Locally, staging a pasted image as a
  temp PNG gives pane applications a real file path just like a dropped image.
- **Trap** — uploading locally instead of inserting an exclusive temp path, injecting before
  digest verification, overwriting an existing remote file, always wrapping bracketed paste, or
  assuming POSIX quoting on every remote shell.

### Upload names

- **Decision** — the client-provided name is reduced to one safe component: `\` to `/`, final
  component, control characters and NUL stripped, empty/`.`/`..` mapped to `upload`, stem ≤ 100
  bytes and extension ≤ 32 bytes on UTF-8 boundaries. Collisions become `stem-1.ext`,
  `stem-2.ext`, … reserved without overwrite via `hard_link` (or `create_new(true)` + copy
  fallback).
- **Why** — safe storage inside the remote upload directory without losing an existing file.
- **Trap** — rejecting "unsafe" names instead of sanitizing them, allowing path traversal or a
  raw protocol path to touch the filesystem, overwriting on collision, truncating mid-UTF-8, or
  putting the suffix after the extension.

### Kitty images and placements

- **Decision** — the daemon stores decoded RGBA images and placement maps (bounded store, oldest
  eviction), sends `GraphicsImage`/`GraphicsPlace`/`GraphicsRemove`, and both clients use that
  single source: TUI forwards Kitty `a=t`/`a=p`, native clients composite RGBA images (Win32 GDI
  on Windows, GDK memory textures on Linux).
  When a floating pane is visible, tiled placements whose origin cell lies inside its outer
  rectangle are omitted from the composed placements; floating-pane placements clip to the inner
  rectangle and zoomed-pane placements to the full content area.
  Kitty unicode-placeholder virtual placements are expanded by libghostty into per-row
  placements; the wire carries pixel size, source crop and layer so both clients draw the same
  rows without collapsing placements that share an image/placement id. Every graphics-capable
  viewer receives all stored images, placements and sequenced removals, including one that
  attaches after an image was created; a viewer without graphics support receives cells only and
  cannot block removal pruning or deprive other viewers.
- **Why** — libghostty in the daemon is the one tracking source, so both clients stay aligned
  with the composed grid and scrollback, including clipping per pane.
- **Trap** — forwarding raw PTY escape bytes to clients or letting each client parse graphics
  itself; that duplicates state and desyncs scrollback, pane clipping and removals. Also letting
  a tiled placement whose origin is behind a floating pane paint over the overlay; the daemon
  filters those origins before sending placements.

### TUI Kitty detection

- **Decision** — the TUI sends one Kitty graphics query and waits up to 100 ms for a valid
  response. Without it, no Kitty sequences are emitted and text rendering stays correct.
- **Why** — detects actual advertised host support rather than guessing from `TERM`, and degrades
  cleanly on terminals without Kitty graphics.
- **Trap** — using `TERM` sniffing alone or emitting graphics before confirmation; unrequested
  graphics can corrupt an unsupported terminal's screen.

### Window chrome

- **Decision** — the native client is kitty-like: a plain OS window with only the platform's
  standard title bar. `chrome.enabled = false` removes title bar, border and window controls.
  `chrome.padding` gives a uniform pixel inset around the native rendered grid and
  `padding_top`/`padding_right`/`padding_bottom`/`padding_left` override each side; the TUI
  ignores these because the host terminal owns its margins.
  v0.1 uses a minimal Win32 window; Linux uses plain GTK4 (no libadwaita, GTK 4.10+) in
  `chrome/linux.rs`; macOS AppKit remains a later milestone. The native window
  title follows the viewer's active tab's effective title (explicit rename, else automatic OSC 0/2/shell
  title, else `sodium`). No custom header bars, toolbars, sidebars or client-drawn controls; GUI
  failure never blocks attach (TUI fallback).
- **Why** — matches kitty's restraint and keeps GUI code small, while the terminal engine stays
  libghostty.
- **Trap** — adopting WinUI 3, libadwaita header bars, SwiftUI custom chrome or custom-drawn title
  bars, or turning a GUI initialization failure into a failed attach instead of falling back to
  TUI. The Linux backend needs GTK 4.10+; on a headless host `gtk::init` fails and attach falls
  back to TUI.

### v0.1 scope and native client scope

- **Decision** — v0.1 ships the daemon, pinned libghostty, tabs with BSP panes, TUI with
  pane-clipped Kitty forwarding, headless CLI control, SSH bridge and one minimal native client:
  Windows (Win32 standard title bar, GDI rendering, Kitty compositing, selection/copy,
  drop/paste uploads). The Linux GTK4 native client shipped in 0.11.0; macOS AppKit remains a
  later milestone.
- **Why** — upload and native Kitty require a native surface in v0.1, and building one backend
  first keeps the platform surface small while the core is proven.
- **Trap** — claiming macOS clients ship before the backend lands, making daemon/TUI/CLI depend on
  a native GUI crate at runtime, or forgetting that attach without a display or backend must fall
  back to TUI.

### Upload size limit

- **Decision** — default 20 MiB via `upload.max_mb`, integer 1..=4096. The daemon enforces it on
  declared and received bytes, removes the temp, returns `upload too large`, and injects
  nothing.
- **Why** — a small default covers documents, images and plaintext without surprising disk use,
  while configurable max allows intentional larger files.
- **Trap** — a fixed 1 GiB or unlimited cap, checking only the declared length (a lying sender
  could keep writing), buffering the whole file, or enforcing the cap only in the client.

### TUI capabilities

- **Decision** — TUI forwards Kitty graphics clipped per pane and has no OS drop/paste upload
  capability.
- **Why** — the host terminal owns clipboard and drops; a terminal-mode client cannot intercept
  OS file drops. Uploads are a native surface feature.
- **Trap** — promising or half-implementing upload in TUI, or trying to intercept host-terminal
  file clipboards and drops.

### Native selection, mouse and copy

- **Decision** — in the native client, dragging selects terminal cells within one pane (not tab
  bar or dividers), highlights them with `colors.selection`, and `ctrl+shift+c` or
  `ctrl+insert` copies the selected text to the system clipboard. Selection endpoints are stored
  as absolute scrollback lines plus composed-grid columns: the server's `Message::PaneViews`
  reports each visible pane's rectangle, absolute view top and scrollback length, so the highlight
  follows its content when the view or output moves. Wheeling the pane while holding the selection
  button extends or shrinks the moving end by the lines the view actually scrolled, allowing a
  drag selection to span several scrollback screens; the copy shortcut sends the ordered
  pane-relative range in `Message::CopySelection` and the daemon extracts the full range from the
  focused pane's scrollback (trimming trailing blanks per line and joining soft-wrapped rows back
  into one continuous line, keeping hard newlines) before replying `Message::Yanked`,
  which the native client writes to `CF_UNICODETEXT`. Typing a non-copy key, pasting, entering
  copy mode or resizing dismisses the selection so stale blocks never stay painted over new
  terminal input. Left-clicking a visible tab label in the status row selects that tab for the
  clicking viewer (matching the configured tab formats and overflow window); clicking blank
  status areas, separators, left/right status text, or that viewer's active tab does nothing.
  Application mouse reporting and its
  wheel path stay unchanged; Shift keeps native drag/wheel selection. TUI mouse selection/copy
  stays with the host terminal; keyboard copy mode is the separate daemon-backed path below.
- **Why** — completes the selection feature instead of leaving a highlight-only half-behavior;
  host terminals already implement their own selection, and the daemon already owns scrollback
  snapshots and extraction.
- **Trap** — leaving selection without copy, adding custom selection menus, letting a drag span
  panes/tab bar/dividers, building a selection UI in TUI, keeping viewport-relative selection
  coordinates so wheel scrolling only re-highlights stale rows or copy misses scrolled-out lines,
  caching scrollback in the client, changing selection state without posting a window repaint so
  the highlight stays frozen until terminal output triggers a frame, or leaving a selection
  highlighted after typing replaces the terminal contents.

### Copy mode and yank

- **Decision** — each attached viewer has its own copy-mode state on `ClientState` for the
  focused pane; the protocol adds `Command::CopyMode`, `Message::CopyModeAction`,
  `Message::CopyModeSearch { query }`, and server-to-client `Message::CopyMode { active }` /
  `Message::Yanked { text }`. The entry action `copy-mode` defaults to `leader [`
  (`keys.bind.copy-mode` overrides it). Inside copy mode the client maps a fixed tmux vi table:
  arrows/`h`/`j`/`k`/`l`, `PageUp`/`PageDown`/`Ctrl+B`/`Ctrl+F`, `Ctrl+U`/`Ctrl+D`, `g`/`G`,
  `H`/`M`/`L`, `0`/`$`/`Home`/`End`, and `w`/`e`/`b` word forward/end/back across
  alphanumeric/underscore and punctuation runs; `/` opens the status-row search prompt, `Enter`
  jumps to the next case-sensitive literal match after the cursor (wrapping at the ends), and
  `n`/`N` repeat forward/backward; `v`/`Space` begin character selection, `V` line selection,
  `Ctrl+V` toggles rectangle selection, `Escape` clears a selection or exits, `q`/`Ctrl+C` cancel,
  and `y`/`Enter` yank and exit. While any viewer has
  copy mode active on a pane, the daemon skips pumping that pane's PTY output so the terminal
  grid and scrollback stay frozen for every viewer, resuming and draining buffered output when
  the last copy mode on that pane ends; the process is not signalled. The daemon composes
  the selection into the viewer's grid with a new `attrs::SELECTION` bit (painted with the
  client's `colors.selection`) and replaces the composed cursor with a block copy cursor; the
  terminal's absolute scrollback lines and `view_top` keep the cursor visible without touching
  other viewers or the PTY. Character and linewise yanks trim trailing blank cells per line and
  join rows the terminal soft-wrapped back into one continuous line, keeping hard newlines;
  rectangular yanks keep every row's selected column width with spaces. The GUI writes
  `CF_UNICODETEXT`; the TUI emits OSC 52. Tab/pane/layout/size changes and non-copy input cancel
  copy mode for that viewer.
- **Why** — tmux users expect visual selection over scrollback with `v`/`V`/`Ctrl+V`/`y`; the
  server already owns scrollback snapshots and per-viewer scroll state, while the clients own
  the system/host clipboard and the local selection colour.
- **Trap** — forwarding copy-mode keys to the PTY, sharing selection or viewport state across
  viewers, scrolling the shared terminal without restoring its offset, hardcoding a server-side
  highlight colour, trimming rectangle padding, claiming mouse-driven copy mode (drag selection
  keeps its existing native path), or leaving a pane paused after copy mode exits or its viewer
  disconnects. `?` backward prompts, regex/case options, incremental or highlighted search,
  cross-row wrapped-phrase matches, `W`/`E`/`B` WORD motions, numeric prefixes and `copy-pipe`
  are not built: `shortcut: copy-mode selection is character/line/rectangle over fixed vi
  movement keys, upgrade when counted motion, WORD variants or richer search is requested`.

### Keyboard scrollback

- **Decision** — normal-mode actions `scroll-up`/`scroll-down` default to `leader ctrl+u`/
  `leader ctrl+d` and move only the requesting viewer's `scroll_top` by half the focused pane's
  terminal rows (minimum 1); `scroll-top`/`scroll-bottom` default to `leader g`/`leader G` and
  jump to absolute line 0 or back to the live bottom (`None`). They map to appended
  `Command::{ScrollUp, ScrollDown, ScrollTop, ScrollBottom}` wire variants. Like wheel
  `Message::Scroll`, these commands update the same per-viewer scroll view, clamp to available
  scrollback, wake only that viewer, and are excluded from viewer-activity sizing so they never
  resize the session or change the active size owner. A bare uppercase ASCII letter normalizes
  to `shift` plus its lowercase key in chord lookup (and `leader G` parses as `shift+g`), so GUI
  `Shift+G` and TUI uppercase `G` resolve identically. Copy mode keeps its own
  `Ctrl+U`/`Ctrl+D`/`g`/`G` cursor semantics because its keys are routed before the normal
  keymap. A scroll action latches `MapperState::ScrollRepeat`: modified scroll chords still
  bound at the leader (default `Ctrl+D`/`Ctrl+U`) continue without the leader until a plain or
  unrelated chord resets the latch; leader always starts a fresh leader sequence.
- **Why** — keyboard users need the same scrollback access as the mouse wheel; reusing
  `scroll_top` keeps view changes, input resets and multi-viewer isolation consistent.
- **Trap** — counting scroll commands as viewer activity (stealing size ownership or resizing
  the session), sharing the offset across viewers or with the terminal, snapping back to bottom
  after a top/bottom jump, or making uppercase `G` unreachable from the TUI byte stream.

### Mouse reporting to PTY applications

- **Decision** — the focused pane's terminal mouse state drives reporting. The client sends
  `Mouse` events carrying the composed-grid cell plus the pointer's pixel offset inside that cell;
  the daemon maps them to the pane and encodes them with libghostty's mouse encoder in the
  terminal's active format, so SGR-Pixels (DEC 1016) reports the real pointer pixel instead of the
  cell centre. A `MouseTracking` message tells the client when the focused pane reports mouse
  input, whether any-event tracking (DEC 1003) wants button-less hover motion (`hover`), whether
  SGR-Pixels wants per-pixel motion (`pixels`), and where its pane rectangle is; `PaneLayout` sends every
  visible pane's inner rectangle in painted overlay order. Clients hit-test clicks, native drag
  selection and image clipping against that server layout instead of parsing box-drawing glyphs
  from the composed grid, so application output and double borders cannot hide panes. Otherwise
  wheel events scroll scrollback and drag selects text. Shift-drag always stays native selection.
  Clicking a pane sends `FocusPane`; left-clicking a visible status-row tab label sends the same
  message and the daemon selects that tab.
- **Why** — reuses libghostty's mode/format handling (X10, UTF-8, SGR, URXVT, SGR-pixels) instead
  of reimplementing it in the client, keeps selection reachable in mouse-aware apps, and keeps
  keyboard routing aligned with click focus.
- **Trap** — sending drag gestures both as selection and as mouse reports, hard-coding SGR in the
  client, ignoring local pane focus on click, or deriving pane hit boxes from glyph heuristics
  (an app may draw the same box-drawing characters or the configured border style may use
  double lines).

### Paste, drop and path insertion

- **Decision** — native clipboard text uses `Paste`, so the daemon applies bracketed paste framing
  only when the focused terminal enabled mode 2004 and bypasses the keymap. Local `WM_DROPFILES`
  drops and `CF_HDROP` pastes send `PastePaths`; the daemon quotes each path for the focused pane's
  resolved shell family and wraps the result once when bracketed paste is enabled. Remote SSH
  drops keep the existing upload flow.
- **Why** — quoting and terminal mode belong to the pane's actual shell/terminal state; raw client
  `Input` would execute multiline pastes and ignore local drops.
- **Trap** — client-side shell quoting, pasting local path text without bracketed framing, or
  uploading local paths when the user dropped a file into a local shell.

### Client mode selection and in-GUI session switching

- **Decision** — a CLI launched from an existing terminal outside sodium defaults to TUI;
  launching without an existing terminal or with `--gui` opens the native GUI; `--tui` forces the
  terminal client. Pane shells get `SODIUM=1`, `SODIUM_SESSION`, `SODIUM_PANE` and a unique
  `KITTY_WINDOW_ID` (`<daemon-pid> << 32 | pane-id`); launcher `TERM_PROGRAM` and
  `TERM_PROGRAM_VERSION` are stripped so Kitty-graphics clients (`omp`, `yazi`) detect image
  support from `KITTY_WINDOW_ID` instead of the host terminal or an image-less identity. Running
  `sodium [attach] [--ssh <target>] [<session>]` inside a native GUI pane sends a local switch
  request over a per-session user pipe/socket; the GUI attaches the target in the same window,
  pushes the old connection onto a return stack, and the CLI exits immediately. `--tui` inside a
  pane starts a nested TUI; `--gui` opens a new window. Target failure leaves the current
  attachment untouched; session exit, connection close or `ctrl+b d` returns to the previous
  session. Desktop launches (Start Menu/Explorer) use the Windows GUI-subsystem `sodium-gui.exe`
  entry point so Windows never allocates a console window before the native window appears;
  `sodium.exe` stays console-subsystem for CLI/TUI use in cmd/PowerShell, with `sodium --gui`
  available from an existing terminal.
- **Why** — running the multiplexer inside another terminal should stay in that terminal by
  default, while an existing sodium window should switch sessions (including over SSH) instead
  of spawning surprise windows. Keeping the return stack in the GUI preserves the local session
  and its pane shells, and the local switch endpoint is scoped to the user's runtime directory.
  A console-subsystem binary launched from a desktop shortcut always gets a console window before
  `main` runs, and cmd waits for console-subsystem programs but not GUI-subsystem ones, so a
  separate GUI-subsystem entry point is the only way to have neither a console flash nor broken
  CLI sequencing.
- **Trap** — defaulting to GUI inside an ordinary terminal, spawning a second window for nested
  `sodium`, detaching before proving the target handshake succeeds, losing the previous session
  when the target exits, letting a target handle remote/file-drop uploads while locally
  attached, or marking the console `sodium` binary GUI-subsystem (which breaks interactive cmd
  waiting).

### Backpressure and frame coalescing

- **Decision** — each attached viewer has one pending frame built from the latest composed state.
  Dirty rows merge into that pending `Cells`; if the change cannot be represented compactly or
  the viewer stays behind, it is replaced by a `Full` snapshot. The outbound queue is bounded and
  PTY reads never wait on client socket writes.
- **Why** — a slow or stalled consumer must not freeze panes or grow memory without bound.
- **Trap** — unbounded per-viewer frame queues, awaiting socket writes inside the PTY read path,
  or silently dropping updates without a `Full` fallback (a viewer would show a stale grid).


### Unfocused pane dimming

- **Decision** — the compositor sets the cell DIM attribute (`attrs::DIM`) on every cell of a pane
  other than the focused pane when `colors.unfocused_dim > 0.0` (default `0.45`). The native client
  blends both foreground and background toward `colors.background` by that amount; TUI forwards the
  DIM bit as SGR 2 so the host terminal applies its own dim rendering. Cursor stays only in the
  focused pane and Kitty images are not recoloured.
- **Why** — focus stays readable at a glance without a separate focus border or sidebar, and the
  dimming is part of the composed terminal colors so both clients agree on which pane is active.
- **Trap** — dimming in the compositor by rewriting colors (loses the configured theme/amount),
  dimming the focused pane, or applying the attribute to dividers/status/tab row.

### Command prompt and renaming

- **Decision** — `command-prompt` is a client-local key action, default `leader :` (`ctrl+b :`).
  The native client and TUI enter a one-line prompt rendered on the status row (reverse video),
  supporting printable text, backspace, Enter, Escape and Ctrl+C; Enter sends
  `Message::CommandLine { line }` to the daemon. The dispatcher (`sodium-core/src/command.rs`)
  implements tmux-like commands: `rename-session`, `rename-tab`/`rename-window` (optional
  1-based index, title up to 64 chars), `new-tab`/`new-window`, `new-pane`/`split-window`,
  `close-tab`, `close-pane`, `select-tab`, `next-tab`, `prev-tab`, `next-pane`, `focus-left`,
  `focus-right`, `focus-up`, `focus-down`, `select-pane`, `zoom-pane`, `new-floating-pane`,
  `resize-pane -L|-R|-U|-D [cells]`, `swap-pane -U|-D`, `detach`/`detach-client`, plus registered
  Lua plugin commands. Responses are
  `CommandResult { ok, message, detach }`; errors show as a temporary status-row notice without
  closing the attached connection. `SessionRenamed` tells the GUI client to update its connection
  spec and local switch endpoint. The same dispatcher backs `sodium command <session> <line>`,
  `session rename`, and `tab rename`.
- **Why** — tmux users expect `prefix :` for renaming and structural commands, while the daemon
  must remain the owner of session/tab names so CLI and GUI clients stay consistent.
- **Trap** — implementing rename only client-side, disconnecting the attached client on a prompt
  error, parsing titles with simple whitespace splitting (loses spaces), or failing to update the
  GUI connection/return-stack spec after `rename-session`.

### Lua configuration and plugins

- **Decision** — config optionally executes `init.lua` next to `config.toml` (or `[lua] init`)
  while loading config; it may call `sodium.set(path, value)` for any strict config key (for
  example `font.size`, `status.left`, `keys.bind.new-tab`), and the resulting table is revalidated
  through the same strict parser. The daemon loads `plugins/*.lua` (or `[lua] plugins_dir`,
  sorted) plus `init.lua` into an embedded Lua 5.4 runtime (`mlua`, vendored); plugins register
  `sodium.command(name, fn(args, ctx))` and `sodium.widget(name, fn(ctx))`. Status templates
  reference widgets as `#{widget:name}`; prompt/`sodium command` invokes plugin commands.
  `[lua] enabled = false` disables both; system Lua is never used. Context fields: `session`,
  `tab`, `tab_index`, `tab_title`, `cwd`, `user`, `host`.
- **Why** — the user asked for Lua configuration and plugins without turning sodium into an
  agent platform; a small explicit API covers config overrides, custom commands and status
  widgets while keeping the strict config contract and offline/embedded builds.
- **Trap** — loading plugins in GUI/TUI clients, mutating config behind strict validation,
  running Lua widgets per frame (they run in the 500 ms status refresh), requiring a system Lua
  install, or treating plugin errors as silent no-ops (load errors fail daemon startup; widget
  runtime errors warn and render empty; command errors show in the prompt notice).
