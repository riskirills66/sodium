# Multi-viewer sessions — design

## Placement

- **Where the change lives** — the daemon in `crates/sodium-core`: session/viewer slot model in
  `session.rs`, the attached-client registry and per-connection state in `server.rs`, graphics
  bookkeeping in `graphics.rs`, scroll metric access in `terminal.rs`; the protocol version and the
  removed `SESSION_BUSY` code in `crates/sodium-proto/src/lib.rs`; TUI rendering for a grid that
  differs from the host terminal in `crates/sodium-tui/src/{client,render}.rs`.
- **Extends an existing surface** — attaches to the existing session/attach path, the existing
  `ClientState` per connection, and the existing `compose_for_client` path. No new command, no new
  wire message, no new config key, no new screen.
- **Patterns to match** — `Shared`'s lock-protected maps and `Arc<ClientWake>` wake/notify
  coalescing in `server.rs`; `GraphicsStore` generation/diff helpers in `graphics.rs`; the
  temporary scroll + snapshot + restore helper pattern already used by
  `terminal.rs::capture_text`; TUI rendering in `render.rs`.

## Authorization and access

- Not touched: the Unix socket / Windows named pipe trust boundary is unchanged. Any client that
  can reach the socket can still attach and control sessions (documented threat model in
  `specs/sodium/design.md`). No new permission or role.
- Attach no longer refuses a session because another viewer is present (R1); `CONTROL` connections
  remain outside the viewer registry (R20).

## Data

- Not touched: no database, no migrations, no persistence. All state stays in the daemon's memory
  map as today (R9, R22).

## API

Wire protocol: no new message; existing client-to-server messages (`Hello`, `Resize`, `Scroll`,
`Input`, `Key`, `Paste`, `PastePaths`, `Mouse`, `FocusPane`, `Command`, `CommandLine`,
`TabsPosition`) keep their fields. `PROTOCOL_VERSION` bumps 9 → 10 because the daemon's behaviour
and the TUI's rendering contract change together (R4, R21); `error_code::SESSION_BUSY` is removed
because attach never rejects a live session (R1).

| Symbol | Change |
|---|---|
| `SessionError::Busy` | removed; `Manager::attach` no longer returns it |
| `Session.attached: bool` | becomes viewer count; `is_attached()` is `count > 0` (R1, R9, R20) |
| `Manager::attach(name, cols, rows)` | creates the session when absent (R22) or increments the viewer count; still warns nothing; resizes existing session to the attaching viewer's size (new viewer is most recently active, R4/R5) |
| `Manager::detach(name)` | decrements the viewer count, saturating at zero (R8, R9) |
| `Session.view_epoch: u64` | bumped by shared view changes (control tab select, pane focus/select, zoom, new/close tab or pane, layout/resize); a viewer's own tab switch resets only that viewer (R16) |
| `Session.graphics_removes` | becomes a sequenced log `(seq, GraphicsRemove)` with `graphics_removes_since(seq)` and `prune_graphics_removes(below_seq)` (R18) |
| `Shared.attached` | `HashMap<String, Vec<Viewer>>` keyed by session; `Viewer { id, wake, size: Mutex<ViewerSize>, tab: AtomicUsize, activity: u64, removes_seq: AtomicU64 }`; per-session activity counter starts at attach (R4, R5, R6, R7, R2) |
| `Shared::register_attached` / `unregister_attached` / `notify_session` / `disconnect_session` / `rename_attached` | operate on every viewer of the session (R1, R8, R9, R10, R11, R12) |
| `ClientState` | adds `viewer_id`, `size: ViewerSize { cols, rows, cell_metrics, viewport }`, `scroll_top: Option<usize>`, `view_epoch: u64`, `image_sent: HashSet<u32>`, `removes_seq: u64`; the active tab lives in the shared viewer registry so tab closures remap every viewer (R2, R4, R5, R13, R18) |
| `compose_for_client(session, tab, kitty, scroll_top, removes_seq)` | composes the viewer's active `tab` at its scroll offset and returns that viewer's new removals and sequence (R2, R13, R18) |

Errors keep the existing envelope: `Message::Error { code, message }`; `session '<name>' is already
attached` is no longer produced by any code path (R1).

## Events / realtime

- **Viewer registry** — attach registers a viewer entry with the session default tab as its
  active tab and marks it most recently active; every composition is per connection
  (`ClientState::build_messages`) and per viewer tab, so tabs, per-tab layout/focus and terminals
  are shared while each viewer renders its own active tab, tab highlight, status row and window
  title (R2). `Input`/`Key`/paste/mouse/commands from a viewer target its active tab; shared
  changes wake every viewer, and a viewer's own tab switch wakes only that viewer. Closing a tab
  remaps every viewer's index (removed tab clamps, later tabs shift) before notifying (R2, R3).
  `notify_session` wakes every viewer of the session; `disconnect_session` sends
  `Error { code: 7, message: "session ended" }` to every viewer and removes them (R10).
- **Size ownership (R4–R7)** — each viewer stores its last reported `ViewerSize` (from `Hello` and
  `Resize`). `activity` is bumped by attach, `Input`, `Key`, `Paste`, `PastePaths`, `Mouse`,
  `FocusPane`, `Command`, `CommandLine` (R5). `Resize` only updates that viewer's `ViewerSize`; if
  it is the active viewer the session is resized immediately (R6), otherwise nothing changes
  (R5). Scrolling never changes activity (R5). When a viewer is removed, its entry leaves the
  registry; if it was the active viewer and others remain, the remaining viewer with the highest
  `activity` becomes active and the session is resized to its stored `ViewerSize` (R7); if it was
  not the active viewer the session is untouched (R8). Application order under the manager lock:
  update registry → resize session if the active viewer's size changed → wake all viewers.
- **Graphics (R18)** — image `sent` tracking moves out of `GraphicsStore` into each `ClientState`;
  `reset_attach` is deleted (a new viewer's set starts empty and receives all stored images).
  Removal events are kept in the session's sequenced log until every attached viewer with a
  registered `removes_seq` has passed them; each client reads `graphics_removes_since` on
  composition, advances its `removes_seq`, and the server prunes below the minimum across the
  session's viewers. A viewer with `kitty_graphics = false` still advances its sequence without
  receiving graphics messages, so it cannot block pruning or deprive others.
- **Scroll (R13–R17)** — the shared pane terminal always stays at the live bottom. A viewer that
  scrolls stores `scroll_top` as an absolute first-visible line (`None` = live bottom). `Message::Scroll`
  reads the focused pane's current `scrollback_rows`/`scrollbar_offset` (new `terminal.rs` accessor
  over the existing snapshot) and clamps `scroll_top` to `[0, scrollback_rows]` (R17), turning
  `None` again at the bottom; only the sender's state changes (R13). Because `scroll_top` is
  absolute, new output growing `scrollback_rows` keeps the visible rows pinned to content (R14).
  Composition temporarily scrolls the focused pane to `scrollback_rows - scroll_top`, composes, then
  restores the bottom (the `capture_text` pattern), so other panes and the shared terminal are
  untouched. Keys/paste/mouse input from a viewer reset only the sender's `scroll_top` to `None`
  (R15); the server no longer calls `scroll_to_bottom` on the shared terminal for input. Each
  client records the session's `view_epoch`; when it differs (shared focus/zoom/layout/tab close
  change, R16) or the grid dimensions changed (resize, R16), its `scroll_top` resets to `None`.
  Changing a viewer's own active tab clears that viewer's `scroll_top` and copy mode without
  changing other viewers' scroll views.
- **Tabs position (R19)** — `TabsPosition` stays session-global (the status row is inside the grid,
  so per-viewer positions would give viewers different pane geometry and PTY sizes). Last reporter
  wins and every viewer is woken to redraw.
- **Rename / reload / end (R10–R12)** — rename updates every wake's session name and sends
  `SessionRenamed` to each viewer; `reload_config` writes `ReloadConfig` to every viewer and wakes
  all; client-local keymap, prompt and selection stay in the client processes untouched.

## Interface / screen

- **Visible strings** — no new user-visible strings. The string `session '<name>' is already
  attached` disappears (R1) from daemon errors, `docs/operations.md`, `docs/design-notes.md`,
  `README.md` and `specs/sodium/`; existing strings `session ended` and
  `unsupported protocol version <n>` are unchanged (R10, R21).
- **GUI** (`crates/sodium-gui`) — already renders a grid smaller than the window: `paint_state`
  fills the whole client rect with the theme background before drawing the `state.grid` cells at
  `padding`, and `drawable_cells` clips grid cells beyond the backbuffer (`dib_writes_clip_to_backbuffer_when_grid_is_stale`
  test). Mouse clicks outside the grid are already ignored by the session's rect checks
  (`mouse_input`, `focus_pane_at`, tab-row row check). No GUI source change is required for R4;
  verify with a two-window smoke test after release, and treat any distortion or stale area there
  as a bug of this spec.
- **TUI** (`crates/sodium-tui`) — currently writes `screen.cols` cells per row and never clears
  host rows beyond a smaller grid, and wraps when the grid is wider than the host. Change:
  `SessionView` keeps the host terminal size (updated from the existing resize watcher, which also
  sets `dirty` and still sends `Message::Resize`); `render_body`/`render_frame` take the host size,
  render only `min(grid, host)` rows/cols, erase host rows below the grid and blank columns to the
  right of the grid to the default background, and hide the cursor when it falls outside the
  visible hosted area. The prompt overlay is clipped to the visible grid/host. Kitty pane/placement
  clipping keeps operating on the daemon grid as today.
- States: attaching (hello), attached (live grid), letterboxed (grid smaller than window),
  clipped (grid larger than window), scrolled (viewer at `scroll_top`), detached (client exits, no
  visible state), protocol mismatch / session ended (existing error dialog/print). No new widgets.

## Style

Not touched: no web/design tokens; TUI uses existing ANSI render helpers and the grid's own
default background.

## Lean (ponytail)

- No new dependency, no new config option, no new protocol message, no new module.
- Reuse: existing `ClientWake`/`Shared` lock patterns, `compose_for_client`, `capture_text`'s
  scroll/restore pattern, existing GUI background-fill and clipping.
- Not built (non-goals): grouped sessions with per-viewer active window, take-over/kick, viewer
  UI, copy mode/search, size-policy setting.
- Deliberate shortcuts:
  - `shortcut: latest-activity sizing without a window-size setting, add a config key if users need smallest/largest/manual`
  - `shortcut: tabs position is session-global (last reporter wins), make it per-viewer only if the status row leaves the grid`
  - `shortcut: per-viewer scroll resets to bottom on any grid resize, preserve the pinned line across reflow only if requested`
- Every non-trivial path gets one small test: viewer count/attach-detach (T1.1), registry and
  latest/owner-fallback sizing (T1.2), graphics fan-out and pruning (T1.3), scroll pinning/clamp/
  reset (T1.4), end-to-end multi-viewer flows (T1.5), TUI letterbox/clip (T2.1).

## Repository invariants

- Rust workspace, edition 2024, six crates; `sodium-proto` stays std-only; no dependency added;
  no `#[allow]` to quiet clippy; no placeholder or future code.
- Product stance: no new chrome, no agentic wording, in-memory state only, no dead-session
  resurrection (R9, R22).
- Gate: `bash scripts/check_gate.sh` (`cargo fmt --check`, `cargo clippy --all-targets --
  -D warnings`, `cargo test`, loop tests) green after the last edit.
- Docs pages are corrected in the same change where the tree contradicts them: `AGENTS.md`
  client-slot sentence, `docs/design-notes.md` "Clients per session" decision, `docs/operations.md`
  session/attach semantics, `README.md` feature line, `specs/sodium/` R12 + client-slot paragraphs.

## Decisions

| Decision | Chosen | Rejected | Because |
|---|---|---|---|
| sizing policy (R4–R7) | latest active viewer; activity = attach/keys/paste/mouse/command; resize updates size only (R5) | smallest / largest / config key | user chose tmux's modern default; resize alone must not steal the grid while another viewer types |
| owner leaves (R7) | most recently active remaining viewer becomes owner | keep last size / smallest | matches tmux `latest`; deterministic |
| scroll view (R13–R17) | per viewer, absolute top line (pinned to content), shared terminal always at bottom | shared scroll offset | user chose tmux copy-mode-like behaviour; new output must not drag a reader |
| scroll reset (R16) | reset all viewers on shared view change and grid resize; sender only on its own tab switch | keep offset | avoids offset landing on a different tab/pane or a reflowed buffer |
| active tab (R2) | per viewer (stored in `Shared.attached`), session default for new viewers/control | shared active tab | user TODO: one viewer changing tabs must not move another; shared tabs/panes stay one session |
| tabs row position (R19) | session-global, last reporter wins | per viewer | status row is inside the composed grid; per-viewer position would change pane geometry and PTY sizes |
| graphics (R18) | per-viewer image-sent set + sequenced removal log | global sent set / broadcast | current single-slot drain would starve the second viewer |
| wire compatibility (R21) | bump `PROTOCOL_VERSION` 9 → 10, remove `SESSION_BUSY` | keep v9 | client rendering contract changes with the daemon; old daemons must reject v10 clients |
| TUI letterbox (R4) | clip to host and clear unused host area | rely on host to clear | stale rows would otherwise linger; host wrap corrupts wider grids |
| GUI (R4) | no source change; existing background fill and clipping | add new letterbox code | already correct; verify with smoke |

## Risks and rollback

- **Regressed single-viewer behaviour** — covered by existing session/server/control tests plus new
  viewer tests; rollback is reverting the lane A + B commits (no data migration, protocol reverts to
  9 with the code).
- **Size flapping between two differently sized windows** — expected under `latest`; users see the
  grid change with activity. Noticed in the two-window smoke; the documented escape hatch is a
  future `window-size` setting (shortcut marked above).
- **Graphics starvation / leak** — `removes_seq` pruning: if a viewer's entry is removed without
  advancing, the min moves to the remaining viewers; log is bounded by one session's events between
  wakes. Tests in T1.3 assert two viewers receive identical removals and late attach receives
  images.
- **Scroll offset correctness** — absolute `scroll_top` computed from `scrollback_rows`; clamp and
  reset tests in T1.4; capture (`sodium pane capture`) relies on the shared terminal staying at
  bottom and is covered by existing control tests.
- **Live claims** — at spec time another session holds claims on `docs/design-notes.md` and
  `docs/operations.md`; the docs lane must run `bun run claim` before editing and adapt if that
  session changed those files first.
- **GUI visual check** — automated unit tests cover clipping, not real GDI rendering; the release
  smoke must see two GUI windows on one session, one smaller, with no distortion.
- **Pre-existing baseline failure** — at spec time `bash scripts/check_gate.sh` (run from Git Bash)
  already fails its loop-test step: `scripts/memory/mem.test.ts` → "delete needs an unambiguous
  selector and removes the file: mem: no memory matches 2026". It is unrelated to this spec; do not
  fix it, report it, and verify the gate's cargo steps stay green. Also `bash` on PATH is WSL and
  cannot run the CRLF gate script; use `C:/Program Files/Git/bin/bash.exe`.
