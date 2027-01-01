# sodium — tasks

> Base: the commit that contains this spec together with the existing placeholder `Cargo.toml`
> and `src/main.rs`. All tasks live in one lane because every later crate compiles against crates
> created by earlier tasks; parallel worktrees cannot resolve missing path dependencies.
>
> `Files:` names crate directories and existing root/doc files; the exact new files each task
> creates are named in its `Notes:`. Empty crate directories carry `.gitkeep` so those paths exist
> before the tasks run.

## Execution phases

Do not dispatch the whole lane to one agent at once. Run one phase per worktree invocation and
merge it before starting the next; every phase starts from the previous merged tree.

| Phase | Tasks | Scope |
|---|---|---|
| 1 — Foundation | T1.1 → T1.8 | workspace/config, protocol, pinned libghostty, PTY/sessions, BSP panes, keymap, Kitty store, upload sink |
| 2 — Daemon and control | T1.9 → T1.10 | headless control operations, daemon server, singleton/stale-socket lifecycle, backpressure |
| 3 — v0.1 clients (Windows) | T1.11, T1.12, T1.15, T1.16 | TUI with Kitty, Windows native client (native title bar), CLI/headless commands, Windows+Linux CI |
| 4 — v0.1 docs and gate | T1.17 | docs, version 0.1.0, full gate |
| 5 — Later native backends | T1.13, T1.14 | Linux GTK4 and macOS AppKit plain native windows (kitty-like), each adding its CI job and docs |

**v0.1 stops after T1.17.** Linux/macOS native backends are later milestones; do not dispatch them for v0.1. TUI has no upload capability; uploads and native Kitty compositing land in T1.12.

## Lane A — sodium runtime and clients
> Files: `Cargo.toml`, `src/main.rs`, `AGENTS.md`, `docs/development.md`, `docs/design-notes.md`, `docs/operations.md`, `crates/sodium-ghostty-sys/`, `crates/sodium-proto/`, `crates/sodium-core/`, `crates/sodium-tui/`, `crates/sodium-gui/`, `crates/sodium-cli/`, `.github/workflows/`

### T1.1 — Workspace root and strict config loader
- Requirement: R28, R29, R30
- Files: `Cargo.toml`, `crates/sodium-core/`
- Depends on: none
- Verify: `cargo test -p sodium-core config` → all config tests pass (`test result: ok`), workspace metadata loads
- Notes: turn the root `Cargo.toml` into a virtual workspace with explicit members (start with `crates/sodium-core` only; later tasks append their crate) and `[workspace.dependencies]` for tokio, toml, sha2, png, portable-pty, nix, gtk4, windows; delete the placeholder `src/main.rs`. Create `crates/sodium-core/Cargo.toml` (`toml` only for now), `src/lib.rs`, `src/config.rs`. Implement the config path table, all keys/types/defaults in design.md **Configuration**, strict TOML validation by walking `toml::Table` (no serde), built-in palette, path rules, shell string and raw `keys` table parsing. `upload.max_mb` defaults to 20 and must be an integer in `1..=4096`; `upload.remote_dir` must be an absolute path; GUI-only keys remain in the schema because the v0.1 Windows client consumes them, with no extra appearance options. Key-binding grammar validation and defaults for `keys.bind` land in T1.6; until then parse the key tables as strings and verify structure only. Tests cover missing file defaults, a full valid file, unknown key, wrong type, opacity `<0`, `>1` and NaN, bad `tabs.position`, bad `upload.remote_dir`, `upload.max_mb` boundaries (0, 1, 20, 4096, 4097, non-integer), empty `shell`. Do not add placeholder modules.

### T1.2 — Wire protocol crate
- Requirement: R4, R12, R18, R19, R21, R22, R23, R26, R35, R48, R49, R62, R65, R70, R71, R72, R73
- Files: `Cargo.toml`, `crates/sodium-proto/`
- Depends on: T1.1
- Verify: `cargo test -p sodium-proto` → all codec tests pass
- Notes: append `crates/sodium-proto` to workspace members. Create `Cargo.toml` (no dependencies) and `src/lib.rs` (modules allowed under `src/`): `Mods`, `KeyCode`, `Color`, `Cell`, `Command`, every client/server message in design.md **Wire protocol**, including `Command` actions `NewTab/NewPane/SelectTab/CloseTab/NextTab/PrevTab/NextPane/ClosePane/Detach`, `ControlHello`/`ControlOk`, `ControlRequest`/`ControlResult`, all `ControlAction` variants (`Session*`, `Tab*`, `Pane*` with stable `pane: u32` ids), `ControlValue` (`Pane(u32)`, `TabPane`, `Sessions`, `Tabs`, `Panes`, `Text`), `SessionInfo`, `TabInfo { index, active, panes }`, `PaneInfo { id, tab_index, focused, pid }`, plus `Error` code 7 and length-prefixed frame encode/decode. Max frame 16 MiB, 4-byte big-endian length, 1-byte tag. Tests round-trip every message including every control action/result, reject truncated/oversized/unknown-tag/trailing-byte frames, and exercise `Command`, `Key` and errors. Keep it std-only and sync (no Tokio).

### T1.3 — Pinned libghostty build and safe wrapper
- Requirement: R4, R18, R19, R78
- Files: `Cargo.toml`, `.gitmodules`, `crates/sodium-ghostty-sys/`
- Depends on: T1.1
- Verify: `cargo test -p sodium-ghostty-sys` → pinned libghostty builds, bindings compile, and real-library smoke tests pass (no skip)
- Notes: append `crates/sodium-ghostty-sys` to workspace members. Vendor Ghostty as a pinned git submodule at `crates/sodium-ghostty-sys/vendor/ghostty`; record its commit and the pinned Zig version in `crates/sodium-ghostty-sys/LIBGHOSTTY_PIN`. `build.rs` invokes the pinned Zig toolchain to build libghostty and links it (static or rpath-free); fail the build if the library cannot be built. Generate Rust bindings from the pinned libghostty header once and check in `src/bindings.rs` (regenerate only when the pin changes); no hand-written ABI, no runtime loader, no alternate engine (R78). Create `src/lib.rs` safe wrapper: create/free, feed VT bytes, resize, snapshot cells/cursor/scrollback, modes (bracketed paste, application cursor keys), Kitty image/placement access by absolute line, PNG decode callback via `ghostty_sys_set(GHOSTTY_SYS_OPT_DECODE_PNG, ...)` using `png` to RGBA8, render state for the GUI. Tests must build and run against the real pinned library: create terminal, feed text, resize, snapshot cells, verify bracketed-paste mode, verify a Kitty placement is observed, verify a PNG Kitty image decodes to RGBA and malformed PNG is rejected. Do not skip these tests.

### T1.4 — PTY, shell resolution, session lifecycle and session names
- Requirement: R1, R2, R3, R4, R36, R37, R38, R39, R47, R74
- Files: `crates/sodium-core/`
- Depends on: T1.1, T1.2, T1.3
- Verify: `cargo test -p sodium-core` → config, shell, name and session tests pass
- Notes: add workspace deps `sodium-proto`, `sodium-ghostty-sys`, `tokio` (rt-multi-thread, macros, net, io-util, process, sync, time, signal), `portable-pty`, and target-Unix `nix` to `crates/sodium-core/Cargo.toml`. Create `src/shell.rs`, `src/pty.rs`, `src/terminal.rs`, `src/session.rs`. Use `portable-pty` for Unix PTY and Windows ConPTY (no hand-written fork/openpty/ioctl/ConPTY); bridge its blocking reader/writer to Tokio without blocking the runtime. Process termination kills the pane child and signals its process group on Unix via `nix` where supported (Windows: close ConPTY/kill child). Implement shell resolution as design.md **Configuration/shell** (configured path or PATH+PATHEXT lookup, Unix/Windows fallback orders, `no usable shell found`), with injectable resolver helpers for tests. Implement session name validation `[A-Za-z0-9][A-Za-z0-9._-]{0,63}` shared by attach/control. Sessions: in-memory map, default/named creation on attach, one attached slot, initial tab/pane with resolved shell, resize forwarding, detach keeps live processes/state alive (R3). No disk state and no resurrection: a fresh daemon after restart/reboot starts with no sessions; attaching that name then creates a fresh session/tab/pane (R47). Tests: configured shell used; missing configured shell falls back; unset uses fallback; zero candidates error with no session change; invalid session names rejected; default/named creation; detach/reattach state; resize; fresh process restores nothing; child/process-group termination on close.

### T1.5 — Tabs, BSP pane layout, compositor and tab bar
- Requirement: R5, R6, R7, R8, R9, R10, R35, R65, R66, R67, R68, R69, R82
- Files: `crates/sodium-core/`
- Depends on: T1.4
- Verify: `cargo test -p sodium-core layout` → pane layout, focus, caps and compositor tests pass
- Notes: create `src/layout.rs`, `src/tabs.rs`, `src/compositor.rs`. Stable pane ids: daemon-monotonic `u32` never reused, assigned on pane creation (R65). Each tab owns a binary BSP tree of panes: `Split { axis: LeftRight|TopBottom, first, second }` with equal split and one separator cell; inner rects exclude the tab bar row and dividers. New pane auto-placement (R66): split the focused pane; if its inner rect has `width >= height` place the new pane to the right (`LeftRight`), otherwise below (`TopBottom`); equal halves minus the separator; new pane focused. Enforce each child ≥1×1 inner (LeftRight width ≥3, TopBottom height ≥3) or fail with `no room for a new pane`, state unchanged (R69); enforce caps 32 tabs and 64 panes per session with error/unchanged state (R82). Separators are one-cell `│`/`─` with junctions; part of composed cells, never terminal content. Focus per tab (R67): active tab's focused pane receives input, only it shows a cursor (`Cursor` composed coords), `next-pane` cycles depth-first wrapping; CLI select/close rules from design. Recompute all pane rects and resize each pane's PTY to its inner rect when client size/tab/focus/layout changes (R68). Tabs: new tab creates one tab/one pane using resolved shell and activates it; select displays its layout/focused pane; close ends all pane processes in the tab and removes it; last tab closes session (R5–R8). Tab bar is exactly one composed row at `tabs.position` (`top`/`bottom`), labels 1-based ordinals separated by one space, active reversed, overflow window keeps active visible; no sidebar/status cells (R9, R10, R35). Tests: right/below split rule for landscape/portrait/square, equal rects, divider cells/junctions, min-size failures, caps, collapse/focus after close, next-pane wrap, PTY resize calls, tab lifecycle, tab bar top/bottom/overflow, composited cursor only in focused pane.

### T1.6 — Keymap parser, defaults and client state machine
- Requirement: R30, R41, R42, R43, R44, R45, R46, R59
- Files: `crates/sodium-core/`
- Depends on: T1.1, T1.2
- Verify: `cargo test -p sodium-core keymap` → parser, validation and state-machine tests pass
- Notes: create `src/keymap.rs`, using `sodium-proto` `Mods`/`KeyCode`. Implement the reduced chord grammar from design.md **Keybindings** (modifiers `ctrl`/`alt`/`shift` only; letters/digits and named keys only; no `super` or punctuation chords), direct-chord and leader-binding validation, default leader `ctrl+b` and defaults: `new-tab c`, `new-pane s`, `next-tab n`, `prev-tab p`, `select-tab-1..9 1..9`, `close-tab x`, `next-pane o`, `close-pane k`, `detach d`; duplicate/conflict rejection; `KeyMapper` Normal/Leader producing `Action`/`Command` or literal input. Actions map to `Command::{NewTab, NewPane, SelectTab, CloseTab, NextTab, PrevTab, NextPane, ClosePane, Detach}` (pane actions act on the focused pane). Wire validation into `config.rs` so config load rejects unknown actions, malformed chords, bare printable direct chords, `super` or punctuation chords, invalid `leader` bindings, duplicates and direct chord equal to leader (closing R30 for `keys`). Expose single-key/chord parsing allowing plain keys for `pane key` (R59). Tests: every default binding including pane actions, per-action direct override, leader override, double leader literal, leader then unbound key discarded, unbound normal input forwarded, all invalid-config cases including `super` and punctuation rejection, single key/chord parsing for `pane key`, bracketed-paste bypass helper. No daemon-side keymap handling: clients own the mapper.

### T1.7 — Kitty graphics store, clipping and limits
- Requirement: R18, R19, R81
- Files: `crates/sodium-core/`
- Depends on: T1.3, T1.4, T1.5
- Verify: `cargo test -p sodium-core graphics` → placement mapping, clipping, eviction and store tests pass
- Notes: create `src/graphics.rs`. From a ghostty snapshot, collect decoded RGBA images and placements keyed by absolute scrollback line; map placements into composed-grid coordinates using each pane's origin rect + tab-bar row + per-pane scroll offset, excluding placements outside their pane rect and providing a clip rect for the pane. Per-session image store: cap 256 images and 64 MiB; when exceeded, evict the oldest images and emit `GraphicsRemove` for all their placements (R81). Remove images/placements on terminal delete/tab close; send image data once per attach; resend placements on scroll/tab/pane changes. Provide chunk iterators for `GraphicsImage` ≤ 64 KiB. Tests use synthetic placement records: top/bottom tab bar offsets, multi-pane origin offsets, clip rects, scrollback alignment, hidden-off-pane, dedupe image send, eviction at count and byte caps with `GraphicsRemove`, removal, tab-close cleanup.

### T1.8 — Upload sink, limits, name safety and path injection
- Requirement: R21, R22, R23, R24, R25, R34, R80, R84
- Files: `crates/sodium-core/`
- Depends on: T1.1, T1.2, T1.4, T1.5
- Verify: `cargo test -p sodium-core upload` → upload safety, limits and injection tests pass
- Notes: add `sha2` to `sodium-core/Cargo.toml`; create `src/upload.rs`. Stream any regular file (documents, images, plaintext; no extension allowlist) to a temp file in `upload.remote_dir` created with `create_new(true)` exclusively (R84), count bytes and SHA-256, and enforce that both declared `len` and received bytes stay ≤ `upload.max_mb * 1,048,576` (default 20 MiB, configurable 1..=4096); over-limit aborts, removes temp, injects nothing and reports `upload too large` (R80). On `UploadEnd` require exact length/digest; sanitize to one component (slashes/backslash, control/NUL, `.`/`..` → `upload`, UTF-8-boundary length caps); reserve `name`, `stem-1.ext`, … without overwrite via `hard_link`, fallback `create_new`+copy; unlink temp on success/failure/abort. Quote with POSIX/fish/PowerShell/cmd rules per resolved shell of the active focused pane and wrap in `ESC[200~…ESC[201~` only when that pane reports bracketed paste enabled. Inject through the focused pane's PTY; missing pane → failure/no injection. Tests use temp dirs: digest mismatch, default 20 MiB and configured higher/lower limits on declared and received bytes, short upload, collision suffix chain, existing file untouched, traversal/control names, long Unicode names, exclusive temp collision, all quoting families, bracketed on/off, abort cleanup.

### T1.9 — Headless control operations and pane capture
- Requirement: R49, R50, R51, R52, R53, R54, R55, R56, R57, R58, R59, R60, R61, R65, R69, R70, R71, R72, R73, R79, R82
- Files: `crates/sodium-core/`
- Depends on: T1.4, T1.5, T1.6
- Verify: `cargo test -p sodium-core control` → session/tab/pane control, capture, limits and error tests pass
- Notes: create `src/control.rs` plus pane text-capture helper in the terminal module. Implement lock-protected core operations: session new/list/kill (new: one tab/one pane, resolved shell, no attached client, fail if exists; list: names, pane counts, attached flag sorted by name); tab list/new/select/close (indices 1-based; new creates one pane, activates, returns `{tab, pane}`; close kills all panes, last tab ends session); pane list/new/select/close (stable ids; new auto-splits focused pane per T1.5 rule and returns id; select selects owning tab and focuses; close collapses layout/focus/last-pane-closes-tab/last-tab-ends-session); raw input; key (single chord allowing plain keys, terminal-mode encoding, keymap bypassed); run (single command string verbatim + `\r`); capture (pane viewport or `--lines 1..=10000` incl. scrollback; exclude tab bar, dividers, other panes; strip trailing blank cells per line and trailing blank lines; final newline only non-empty). Enforce R69/R82 errors and stable-id targeting; all mutations work with or without an attached client and never attach. Error mapping to design strings, state unchanged. Tests: session/tab/pane create-list-select-close, stable id never reused after close, duplicate/unknown/over-limit errors, no-room/caps, run sends CR while send adds no newline, key mode-aware encoding, capture viewport/--lines/scrollback/multi-pane exclusion/trimming, kill process/group and request attached-client disconnect. Use injected test commands/shell for deterministic output; no sleeps or timing assumptions.

### T1.10 — Daemon server, transports, singleton lifecycle and backpressure
- Requirement: R1, R2, R3, R4, R5, R6, R7, R8, R12, R26, R28, R47, R48, R49, R50, R51, R52, R53, R54, R55, R56, R57, R58, R59, R60, R61, R62, R75, R76, R77, R83
- Files: `crates/sodium-core/`
- Depends on: T1.2, T1.4, T1.5, T1.7, T1.8, T1.9
- Verify: `cargo test -p sodium-core server` → attach, control, lifecycle, socket and backpressure tests pass
- Notes: create `src/server.rs` and `src/transport.rs`. Listener: Unix socket in `$XDG_RUNTIME_DIR/sodium/` or `/tmp/sodium-<uid>/` with 0700 dir/0600 socket; Windows named pipe with current-user-only DACL. Singleton startup (R75): bind first; only the winner serves; losing starters exit cleanly and clients retry connect up to 5 s. Stale socket (R76): if path exists but connect fails, remove only a Unix socket owned by the current user; otherwise fail with a clear error without modifying it. Exit when the last session closes and remove the socket (R77). Load config before accepting; `Hello` validates version/session name/tabs edge/capabilities; attach creates/attaches session; busy → `Error { code: 2 }`; send `HelloOk` + `Full` + cursor + visible graphics; handle `Input`, `Key` (terminal-mode encoding to focused pane), `Command` (all actions from T1.2), `Resize`, `Scroll`, upload frames; detach/disconnect leaves session running; last tab/pane exit closes session. Control role on same listener: `ControlHello`/`ControlOk` then `ControlRequest`/`ControlResult` dispatched to T1.9 ops; any number of control connections coexist with one attached client and never consume the attached slot (R49); mutations push updated frames; `session kill`/closing last tab/last pane send `Error { code: 7, message: "session ended" }` and close attached client; control receives no view stream. Backpressure (R83): per attached client one pending composed frame; merge dirty row updates; replace with `Full` snapshot when pending state is too large or client lags; bounded queue; PTY reads never block on client writes. Transports: socket, named pipe and stdio (bridge) so remote control uses the same path (R62); add a bridge-over-stdio test harness simulating remote without `ssh`. New daemon after restart/reboot has an empty session map and restores nothing (R47); still-running daemon resumes normally (R3). Tests with unique temp socket/pipe names: attach default/named, busy, detach+reattach, resize, scroll, commands, upload result path, version mismatch, control handshake and all actions, control while attached, kill disconnect code 7, unknown/limit/cap errors, singleton concurrent bind, stale socket owned/unowned, daemon exits on last session, slow-client coalescing/Full fallback/bounded queue, stdio bridge test. No auto-start here.

### T1.11 — TUI client
- Requirement: R4, R9, R10, R13, R19, R20, R26, R41, R42, R43, R44, R45, R46
- Files: `Cargo.toml`, `crates/sodium-tui/`
- Depends on: T1.6, T1.10
- Verify: `cargo test -p sodium-tui` → renderer, input decoder and Kitty tests pass
- Notes: append `crates/sodium-tui` to workspace members; deps `sodium-core`, `sodium-proto`, `tokio`. Create `src/lib.rs`, `src/term.rs`, `src/render.rs`, `src/kitty.rs`, `src/client.rs`. Raw mode, alternate screen, bracketed paste, cursor handling and restore-on-exit/error/drop via cfg-gated std+OS declarations. Read frames, apply `Full`/`Cells`/`Cursor`, draw ANSI SGR cells including pane dividers and only the server-sent focused cursor, no sidebar/status UI. On resize (`SIGWINCH`/console size event) send `Resize` with new character grid; pixel cell size `0,0` when unknown. Decode byte input into chords (control bytes, `ESC` alt, CSI/SS3 keys, F-keys, printable UTF-8, bracketed paste bypass), run `KeyMapper`, send `Command` or literals. Kitty rendering is required for v0.1: 100 ms query; with support forward `GraphicsImage` as `a=t` chunks, `GraphicsPlace` at 1-based host cells with source-crop clipping from the pane clip rect so placements stay inside their pane and never cover dividers or other panes, delete/re-place on `GraphicsRemove`/scroll; without response emit no graphics and keep text correct. TUI has no upload capability and must not claim/prompt for drops/pastes. Tests: ANSI encoder snapshots (including dividers), key decoder, leader state, Kitty query parse, APC placement + crop rect, restore guard on fake writer; PTY/TUI smoke by hand on Windows and Unix.

### T1.12 — Native GUI core, Windows chrome and copy/selection/upload
- Requirement: R4, R9, R10, R15, R16, R17, R18, R21, R23, R31, R32, R33, R40, R41, R42, R43, R44, R45, R46, R64, R85, R86, R87, R88, R89
- Files: `Cargo.toml`, `crates/sodium-gui/`
- Depends on: T1.6, T1.10
- Verify: `cargo test -p sodium-gui` → Windows GUI unit tests pass (chrome choice, pane clipping, selection/copy, upload filtering, image naming, keymap wiring)
- Notes: append `crates/sodium-gui` to workspace members; deps `sodium-core`, `sodium-proto`, `sodium-ghostty-sys`, `tokio`, `png`, target Windows `windows`. Create `src/lib.rs`, `src/render.rs`, `src/selection.rs`, `src/upload.rs`, `src/chrome/mod.rs`, `src/chrome/windows.rs`. This is the **v0.1 Windows native client**: kitty-like plain window, only the standard Win32 title bar; no WinUI 3, no custom header bar/toolbar/client-drawn controls. `chrome.enabled=false` removes title bar/border/controls (borderless window); `background.opacity` via layered-window alpha. Platform-neutral renderer consumes composed `Full`/`Cells`/`Cursor`/graphics, draws them with Win32 GDI (`TextOutW`/`StretchDIBits`) from daemon frames (libghostty-vt exposes render-state snapshots, not a GPU renderer C API), configured font family/size/fallback, colours/palette/cursor, Kitty RGBA compositing clipped to each pane rect (dividers respected), focused cursor only; Kitty rendering is required for v0.1. Native drag selection spans visible cells within one pane, highlights with `colors.selection` (R40), and `ctrl+shift+c` copies selected text to the Windows clipboard (R64). Upload capture (native only; TUI has none): `WM_DROPFILES` drops plus `CF_HDROP` file list and `CF_DIB` clipboard bitmap → PNG via `png` named `pasted-image-<unix_ms>.png`; accept any regular file (documents/images/plaintext; no extension allowlist); upload only when transport is remote SSH; stream `UploadStart`/chunks/`UploadEnd` and display the daemon's authoritative limit errors (`upload too large` per daemon `upload.max_mb`, default 20); do not keep a separate client-side cap; text paste is `Input` not keymap. Keymap uses the reduced chord grammar (ctrl/alt/shift + letters/digits/named keys; no super/punctuation). GUI init failure returns error so CLI falls back to TUI; non-Windows targets compile this crate without Win32 deps and report GUI unavailable. Tests pure: chrome enabled/disabled decision, Win32 title-bar policy, pane clipping, selection coordinate clipping, clipboard copy payload, drop/clipboard filtering (docs/images/plaintext accepted), image name, color/font mapping, keymap commands. Manual smoke (not automatable): standard title bar vs `chrome.enabled=false` borderless, selection copy, drop/paste file and image on `--ssh` uploads and injects path, >20 MiB rejected by daemon unless `upload.max_mb` raised.

### T1.13 — Linux GTK4 backend (later milestone)
- Requirement: R15, R17, R18, R21, R23, R31, R32, R33, R40, R64
- Files: `crates/sodium-gui/`
- Depends on: T1.12
- Verify: `cargo test -p sodium-gui` → passes on a Linux host with GTK4 development packages; report skipped on other hosts
- Notes: later milestone after v0.1; do not dispatch for v0.1. Add target `cfg(target_os = "linux")` dep `gtk4` (no libadwaita); create `src/chrome/linux.rs`. Plain GTK4 window with the standard native title bar (kitty-like; no header bar or custom chrome); `set_decorated(false)` for `chrome.enabled=false`; opacity per design (GTK widget opacity); GL/GPU surface rendering via GUI core renderer and libghostty wrapper; pane-divided grid and Kitty clipping reused; drag-and-drop file list and clipboard file/image hook into upload queue only for remote attach; native drag selection highlight + `ctrl+shift+c` copy to Linux clipboard (R64). Add the Linux GTK4 CI job to `.github/workflows/ci.yml`; update `docs/operations.md`/`docs/design-notes.md` for the Linux backend. Tests on Linux for window mode, clipping/selection/upload mapping; manual smoke under Wayland and X11. Non-Linux targets compile without GTK.

### T1.14 — macOS AppKit backend (later milestone)
- Requirement: R15, R17, R18, R21, R23, R31, R32, R33, R40, R64
- Files: `crates/sodium-gui/`
- Depends on: T1.12
- Verify: `cargo test -p sodium-gui` → passes on macOS with `swiftc` available; report skipped on other hosts
- Notes: later milestone after v0.1; do not dispatch for v0.1. Create `src/chrome/macos.rs`, a small AppKit `NSWindow` shim (`swift/Chrome.swift`), and `build.rs` (cfg macOS) invoking `swiftc` and linking AppKit/Metal (no SwiftUI custom chrome); Rust calls a small C ABI. Plain `NSWindow` with the standard title bar (kitty-like); `chrome.enabled=false` hides title bar/border/controls; `alphaValue` from opacity; NSView/Metal surface for GUI core renderer; `NSPasteboard`/drag types for files and images into upload queue; native selection highlight + `ctrl+shift+c` copy to NSPasteboard (R64). Add the macOS CI job to `.github/workflows/ci.yml`; update `docs/operations.md`/`docs/design-notes.md` for the macOS backend. Tests on macOS; manual smoke with/without title bar. Non-macOS targets compile without the Swift file.

### T1.15 — CLI binaries, headless session/tab/pane control and daemon lifecycle
- Requirement: R1, R2, R11, R12, R13, R14, R26, R27, R28, R29, R30, R35, R48, R49, R50, R51, R52, R53, R54, R55, R56, R57, R58, R59, R60, R61, R62, R63, R69, R70, R71, R72, R73, R74, R75, R76, R77, R79, R82
- Files: `Cargo.toml`, `crates/sodium-cli/`
- Depends on: T1.10, T1.11, T1.12
- Verify: `cargo test -p sodium-cli` → CLI parsing, control command encoding, lifecycle, SSH argv, fallback and config-exit tests pass
- Notes: append `crates/sodium-cli` to workspace members; deps all workspace crates + tokio. Create `Cargo.toml` (bin `sodium` at `src/main.rs`, bin `sodiumd` at `src/bin/sodiumd.rs`), `src/main.rs`, `src/bin/sodiumd.rs`, internal arg/transport/control-client modules. Hand-parse arguments: `attach`; `session new|list|kill`; `tab list|new|select|close`; `pane list|new|select|close|run|send|key|capture`; `--tui`, `--ssh <target>`, `--pane <pane-id>`, `--lines <n>`, hidden `bridge`. Headless commands never open a window, raw mode or TTY (R48); validate session names (R74); enforce `--lines` 1..=10000 and integer parsing with `usage error` (R79); pane ids are stable u32 and validated by the target (R65/R61); `pane run` takes exactly one `<command>` argument after `--` (extra args are usage errors) and sends it verbatim + `\r`; `send` takes one literal `<text>`; `key` parses one plain/chord key using the reduced grammar; capture formats per design (R57–R60). Print exact formats from design.md (TSV lists, `<index>\t<pane-id>` for `tab new`, raw capture, no output for mutations; no JSON), errors to stderr, exit codes 0/1/2. Auto-start local daemon using singleton wait/retry up to 5 s (R63, R75); surface stale-socket failure (R76); handle daemon exit when last session closes (R77); `--ssh` uses `ssh -T <target> sodium bridge` for attach and control (R62). Attach flow: handshake before raw/GUI; `--tui` or GUI→TUI fallback (R14); `sodiumd` runs the server. v0.1 build links the Windows native client (Linux/macOS native backends are later milestones and compile as TUI fallback). Keep messages per design; busy session error; SSH/lost connection messages; remote session survives (R27). No telemetry (R11). Tests: arg table for attach and every control command, tab/pane outputs, one-command run vs send/key, lines/name validation, ssh argv for control/attach, singleton wait/retry and stale-socket message (using a fake daemon/bridge helper), GUI→TUI fallback decision, config error exits before spawn, default/named selection, exit codes, control path never touches GUI/TUI. Manual remote SSH smoke skipped without an SSH host; stdio bridge test covers protocol path.

### T1.16 — v0.1 CI (Windows + Linux)
- Requirement: R15, R16, R17, R18, R19, R21, R23, R31, R32, R33, R40, R48, R62, R64, R78
- Files: `.github/workflows/`
- Depends on: T1.15
- Verify: `bash scripts/check_gate.sh` → `all checks passed`; workflow YAML parses in CI
- Notes: create `.github/workflows/ci.yml` with jobs on `windows-latest` and `ubuntu-latest` only: install Rust 1.99, install the pinned Zig toolchain and build the pinned libghostty submodule, then run `bash scripts/check_gate.sh`. Windows runs the native client tests (T1.12); Linux runs core/TUI/CLI tests (TUI Kitty forwarding included). Do not require GTK4 dev packages or `swiftc` yet; macOS and Linux-GTK CI jobs are added with T1.13/T1.14 later. The server tests include the bridge-over-stdio integration; no real SSH host is needed. Keep the workflow minimal — no extra services or secrets. Do not edit other files in this task.

### T1.17 — v0.1 docs, version and full gate
- Requirement: R1, R2, R3, R4, R5, R6, R7, R8, R9, R10, R11, R12, R13, R14, R15, R16, R17, R18, R19, R20, R21, R22, R23, R24, R25, R26, R27, R28, R29, R30, R31, R32, R33, R34, R35, R36, R37, R38, R39, R40, R41, R42, R43, R44, R45, R46, R47, R48, R49, R50, R51, R52, R53, R54, R55, R56, R57, R58, R59, R60, R61, R62, R63, R64, R65, R66, R67, R68, R69, R70, R71, R72, R73, R74, R75, R76, R77, R78, R79, R80, R81, R82, R83, R84, R85, R86, R87, R88, R89
- Files: `Cargo.toml`, `AGENTS.md`, `docs/development.md`, `docs/design-notes.md`, `docs/operations.md`, `crates/sodium-cli/src/bin/sodiumd.rs`, `crates/sodium-core/src/transport.rs`
- Depends on: T1.16
- Verify: `bash scripts/check_gate.sh` → `all checks passed`
- Notes: keep/set the workspace package version to `0.1.0` for the v0.1 release. Update `AGENTS.md` for the workspace crate map, exact dependency list (tokio, toml, sha2, png, portable-pty, nix, target crates, pinned Zig/libghostty), the v0.1-vs-later milestone split, and product stance (simple/capable, never agentic, headless CLI control, BSP panes, no resurrect, libghostty-only, kitty-like native title bar only, TUI has no upload). Update `docs/development.md` with workspace commands, pinned Zig + libghostty build, dependency policy, test/CI notes. Update `docs/operations.md` with `sodium`/`sodiumd`/bridge usage, config schema (`shell`, `upload.max_mb` default 20, keybindings defaults incl. `new-pane`/`next-pane`/`close-pane`, reduced chord grammar), headless CLI command reference/output formats/exit codes, pane ids and BSP layout, daemon singleton/stale-socket/exit lifecycle, resource limits, selection copy, upload directory/limits and accepted file types, TUI-versus-native Kitty rendering/clipping, SSH transport, platform prerequisites/status (Windows v0.1; Linux/macOS later), smoke tests, rollback. Add decisions from design.md **Decisions** to `docs/design-notes.md` (why + trap), including product stance, resume/no-resurrect, libghostty pin/only engine, pane layout, headless CLI, limits/backpressure, kitty-like chrome and v0.1 scope. Later backend tasks T1.13/T1.14 update these docs and add their CI jobs when they land. Do not edit `plans/`, `memory/`, `specs/` or `.agents/`. Run the full gate plus `cargo test --workspace`; report exact results.

### T1.18 — Configuration hot reload
- Requirement: R90
- Files: `crates/sodium-proto/src/lib.rs`, `crates/sodium-core/src/server.rs`, `crates/sodium-core/src/command.rs`, `crates/sodium-core/src/control.rs`, `crates/sodium-core/src/session.rs`, `crates/sodium-core/src/upload.rs`, `crates/sodium-tui/src/client.rs`, `crates/sodium-gui/src/chrome/windows.rs`, `docs/operations.md`, `docs/design-notes.md`, `README.md`
- Depends on: T1.17
- Verify: `bash scripts/check_gate.sh` → `all checks passed`
- Notes: add `reload-config`/`reload`/`source-file` to the command dispatcher and both server command paths; reload daemon-owned config atomically (status/Lua, shell for new panes, dim, upload settings) into live sessions and broadcast `Message::ReloadConfig` (protocol v5) to attached clients; GUI and TUI reload local config live and send `Message::TabsPosition` when the tab-bar edge changed.

## Execution log — 2027-01-01

| Lane | Tasks | Commits |
|---|---|---|
| lane-1 | T1.1 → T1.8 | 905de05, 23a27c1, 98d73d7, 60362fc, de67338, a6d52c4, 3a61836, fe9342b, f43235a |

- Phase 1 merged from `advisor/lane-1` on base `6b3c0ff`, no conflicts; one follow-up commit `f43235a` added the protocol `NextTab`/`PrevTab` commands and the libghostty PNG decode callback.
- Decisions: `.gitmodules` was accepted for T1.3 and added to its `Files:`; `Cargo.lock` changes were accepted as generated lockfile updates for the declared workspace dependencies.
- Every Phase 1 `Verify:` was re-run on the merged tree: `sodium-core config` 22 passed, `sodium-proto` 10 passed, `sodium-ghostty-sys` 10 passed (real pinned libghostty, Zig 0.17.0), `sodium-core layout` 25 passed, `sodium-core keymap` 7 passed, `sodium-core graphics` 9 passed, `sodium-core upload` 9 passed, `sodium-core` 86 passed.
- `bash scripts/check_gate.sh` → `all checks passed` (run after the final edit).
- Skipped: none. Manual smoke beyond unit/integration tests is deferred to the clients/docs phases.

### Phase 2 — 2027-01-01

| Lane | Tasks | Commits |
|---|---|---|
| lane-2 | T1.9 → T1.10 | 1b45992, 30fbc9c |

- Phase 2 merged from `advisor/lane-2` on base `3272d36`, no conflicts.
- Every Phase 2 `Verify:` was re-run on the merged tree: `sodium-core control` 9 passed, `sodium-core terminal` 4 passed, `sodium-core server` 12 passed, `sodium-core` 106 passed; clippy `-D warnings` and `cargo fmt -- --check` clean.
- Skipped: real non-owner Windows named-pipe open denial (no second OS user in this environment; DACL construction and owner connect/bind are tested); real SSH transport (covered by the stdio-bridge harness).
- `bash scripts/check_gate.sh` → `all checks passed` (run after the final edit).

### Phase 3 — 2027-01-01

| Lane | Tasks | Commits |
|---|---|---|
| lane-3 | T1.11, T1.12, T1.15, T1.16 | 6018459, a3efb63, ed4b102, 3f4a17c, 956dbf6 |

- Phase 3 merged from `advisor/lane-3` on base `755de97`, no conflicts; follow-up `956dbf6` normalizes CRLF line endings in CI before reading the Zig pin and running the gate.
- Every Phase 3 `Verify:` was re-run on the merged tree: `sodium-tui` 13 passed, `sodium-gui` 12 passed, `sodium-cli` 12 unit + 2 lifecycle passed, `cargo test --workspace` passed (core 106, proto 10, ghostty-sys 10), clippy `-D warnings` clean, CI YAML parses with job `test` on `windows-latest`/`ubuntu-latest`.
- Decision: T1.12 implements the native Windows renderer with GDI from composed daemon frames; libghostty-vt exposes snapshot/render state but no GPU renderer C API, and libghostty remains the only terminal engine (design Decisions + T1.12 note updated).
- Skipped: manual Windows window smoke (title bar vs borderless, selection copy, drop/paste upload to SSH), interactive real-terminal TUI/Kitty smoke, live SSH host, and an actual GitHub Actions run.
- `bash scripts/check_gate.sh` → `all checks passed` (run after the final edit).

### Phase 4 — 2027-01-01 (v0.1 complete)

| Lane | Tasks | Commits |
|---|---|---|
| lane-4 | T1.17 | 90498e8, 9810d3f |

- Phase 4 merged from `advisor/lane-4` on base `8135a17`, no conflicts; follow-up `9810d3f` fixed the `sodiumd` usage typo and made transport test endpoints unique with an atomic counter.
- T1.17 was widened to allow `crates/sodium-cli/src/bin/sodiumd.rs` (user-visible `termind` typo) and `crates/sodium-core/src/transport.rs` (intermittent parallel named-pipe test collision); listed in its `Files:`.
- Verification on the merged tree: `cargo test --workspace` 165 passed (12 CLI unit + 2 lifecycle + 106 core + 10 proto + 12 GUI + 10 ghostty-sys + 13 TUI); `cargo test -p sodium-core transport` repeated clean; `cargo clippy --all-targets -- -D warnings` clean; `scripts/check_gate.sh` → `all checks passed`; `spec-check.py` → `ok`.
- v0.1 scope ends here. T1.13 (Linux GTK4) and T1.14 (macOS AppKit) remain later milestones and were not dispatched.
- Skipped: live interactive smoke tests (TUI attach, Win32 window, real SSH/upload) and an actual GitHub Actions run; documented smoke commands in `docs/operations.md`.
- `bash scripts/check_gate.sh` → `all checks passed` (run after the final edit).

### Phase 5 — 2027-01-01 (T1.18)

| Lane | Tasks | Commits |
|---|---|---|
| lane-5 | T1.18 | uncommitted (single lane, no worktree) |

- Config hot reload added: protocol v5 (`ReloadConfig`, `TabsPosition`), atomic daemon reload in prompt and control paths, GUI/TUI live client reload, upload sink reconfigure, docs/spec/R90 updates.
- Verification on the final tree: `cargo fmt --check` clean; `cargo clippy --all-targets -- -D warnings` clean; `cargo test -p sodium-proto` 10 passed; `cargo test -p sodium-gui` 25 passed; `cargo test -p sodium-tui` 15 passed; `cargo test -p sodium-cli` 13 unit + 2 lifecycle passed; `cargo test -p sodium-core --lib` 130 passed, 1 pre-existing failure `server::tests::server_resize_scroll_and_commands` (also fails on clean HEAD baseline: 125 passed, 1 failed; passes alone); new tests all pass (proto roundtrips, command gate, session `apply_config`, upload `reconfigure`, 2 server reload integration tests); `bun test scripts/memory scripts/live` 29 pass, 1 pre-existing failure (`mem > delete needs an unambiguous selector`); `spec-check.py specs/sodium` → `ok`.
- Installed rebuilt release binaries to `~/.local/bin` after closing the idle attached `default` window/daemon (protocol bump requires restarting `sodiumd`); smoke: `sodium command reload-smoke reload-config` and `source-file` → `reloaded configuration` exit 0, daemon exits after `session kill`.
- Skipped: interactive GUI/TUI visual check of live keymap/theme/font/opacity changes (covered by compile/tests and headless daemon smoke; Win32 window style re-application and TUI redraw not visually driven); actual GitHub Actions run; local `bash scripts/check_gate.sh` was run as its four steps because the script has CRLF line endings on this Windows checkout (CI normalizes them).

### Phase 6 — 2027-01-01 (bug fixes and auto tab titles)

- Leader `ctrl+space` no longer leaks a literal space: the GUI swallows the translated WM_CHAR for any consumed printable chord; shifted digits and OEM punctuation (`%`, `&`, `"`, `[`, `]`, `\`, `'`) map to their symbol so `leader %`/`leader &`/`leader :` match; prompt edits repaint immediately via `wake_window` after consumed keys and prompt WM_CHAR input.
- Tab labels auto-title from the focused pane's OSC 0/2 terminal title (new `TerminalState::title`, libghostty `GHOSTTY_TERMINAL_DATA_TITLE`), else the resolved shell name (`pwsh`, `zsh`, `bash`), with explicit `rename-tab` titles overriding; `refresh_status`/`compose` detect auto-title changes and notify clients. R9, operations/design docs, README and spec design updated accordingly.
- Dofiles: `font.family = "CaskaydiaCove NFM"` (GDI abbreviates Nerd Font families; the full name resolved to Courier New and sodium fell back to Cascadia Mono without Nerd glyphs), generated `.config/sodium/sodium.ico` and wired it into the Start Menu shortcut in `windows/install.ps1` and live `%APPDATA%\Microsoft\Windows\Start Menu\Programs\sodium.lnk`.
- Verification: `cargo fmt --check` clean; `cargo clippy --all-targets -- -D warnings` clean; core 131 passed with only the pre-existing flaky `server::tests::server_resize_scroll_and_commands` failing under full parallel load (passes alone and on HEAD baseline); proto 10, GUI 26, TUI 15, CLI 13+2 lifecycle, ghostty-sys 13 passed; new tests: OSC title report, auto tab title (title > shell name, rename wins), shifted digit/punctuation mapping. GDI probe on this machine: `CaskaydiaCove Nerd Font Mono` -> Courier New, `CaskaydiaCove NFM` -> matched with glyphs for U+E0B0/U+F015; `sodium --bogus` validated updated dofiles config; shortcut reads back `IconLocation=E:\Rizki\dofiles\.config\sodium\sodium.ico,0`; `install.ps1` parses; `spec-check.py specs/sodium` ok.
- Skipped: interactive GUI smoke of ctrl+space leader, prompt overlay and auto-title rendering on screen; visual icon check beyond ICO load check and shortcut property read-back.
- Auto tab titles reduce executable-path OSC titles to the program basename without `.exe` (ConPTY publishes `C:\Program Files\PowerShell\7\pwsh.exe`; shown as `pwsh`), with test covering Windows drive paths, Unix paths and arbitrary titles like `[No Name] - VIM`.
- Native window title bar/Alt+Tab/taskbar icon: embedded Rosé Pine PNG assets (`crates/sodium-gui/assets/sodium-{16,24,32,48,256}.png`) loaded with `CreateIconFromResourceEx` and applied with `WM_SETICON` small/big after window creation. Verified on a real window launched with the new binary (temporary `iconprobe` session): small HICON 16x16, big HICON 32x32, window closed and session removed; user's existing window left untouched.
- GUI padding: `chrome.padding` (integer, 0..=256 px, default 0; client-owned, live-reloaded, TUI ignores) insets the native client grid; resize/grid calculation, paint offsets, cursor/Kitty image offsets and mouse coordinate mapping subtract it; clicks in the padding are ignored while wheel still scrolls. Dofiles config sets `padding = 8`. Verified: config/Lua tests (`cargo test -p sodium-core --lib config` 31 passed, `lua` passed), GUI 27 passed, clippy/fmt clean; real window probe with new binary captured client pixels: corner (3,3) = background (25,23,36) while the tab area starts inside offset (light 224,222,244 at (30,12)).

### Phase 7 — 2027-01-01 (directional pane focus)

- Added `focus-left`, `focus-right`, `focus-up`, `focus-down` keymap actions (unbound by default; CLI/prompt commands with the same names) mapped to protocol `Command::FocusPaneLeft/Right/Up/Down` (protocol v6). Daemon picks the nearest pane in that direction whose rectangle overlaps the focused pane's orthogonal span (distance, then center alignment); no-op at edges. `next-pane` cycling unchanged.
- Dofiles `[keys.bind]` maps tmux `prefix h/j/k/l` to the four focus actions (and keeps `close-pane = leader x`, `close-tab = leader &` to avoid default conflicts); M-arrows would need swapping one binding per action since sodium supports one binding per action.
- Verification: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings` clean; `cargo test -p sodium-proto` 10 passed; keymap 8 passed incl. configured leader focus bindings and direct `alt+left` parse; session `focus_pane_direction_moves_to_spatial_neighbor` passed; command `focus_direction_commands_move_between_panes` passed; server `server_resize_scroll_and_commands` passed with FocusPaneLeft/Right proto assertions; GUI 27, TUI 15 passed; new release binaries installed (`sodium`/`sodiumd` 18:36) and missing dofiles config validated via `sodium --bogus` (exit 2 usage). Protocol bump requires closing the running session/daemon and relaunching.
- Skipped: live GUI press-test of leader h/j/k/l (keymap test covers translation and server test covers proto handling); M-arrows binding left unconfigured due single-binding schema.
