# Multi-viewer sessions — tasks

> Base: the commit this file was written on (protocol v9). Every lane runs
> `bash scripts/check_gate.sh` before it claims its line green; run `bun run claim` for its files
> first and `bun run release` on hand-back.

## Lane A — daemon multi-viewer core (parallel-safe: Lane B)
> Files: `crates/sodium-proto/src/lib.rs`, `crates/sodium-core/src/session.rs`, `crates/sodium-core/src/server.rs`, `crates/sodium-core/src/graphics.rs`, `crates/sodium-core/src/terminal.rs`

### T1.1 — Session viewer count, no busy rejection, protocol v10
- Requirement: R1, R8, R9, R20, R22
- Files: `crates/sodium-proto/src/lib.rs`, `crates/sodium-core/src/session.rs`
- Depends on: none
- Verify: `cargo test -p sodium-core --lib session` → new `session_multi_*` tests pass; `cargo clippy -p sodium-core -p sodium-proto --all-targets -- -D warnings` → clean
- Notes: bump `PROTOCOL_VERSION` to 10 and delete `error_code::SESSION_BUSY`. Replace
  `Session.attached: bool` with a viewer count (`is_attached()` = count > 0); `Manager::attach`
  creates when absent (R22) or increments the count and resizes to the reported size (R1);
  `Manager::detach` decrements saturating at zero and keeps `is_attached()` true while a viewer
  remains (R8, R9). Delete `SessionError::Busy` and its Display arm; update the existing busy test
  into `session_multi_attach_and_detach_counts` plus a control `is_attached` assertion (R20). Name
  new tests with the `session_multi_` prefix.

### T1.2 — Viewer registry, latest-activity sizing, multi-viewer lifecycle, version guard
- Requirement: R1, R4, R5, R6, R7, R8, R10, R11, R12, R19, R21
- Files: `crates/sodium-core/src/server.rs`
- Depends on: T1.1
- Verify: `cargo test -p sodium-core --lib viewer` → new `*_viewer_*` tests pass; `cargo clippy -p sodium-core --all-targets -- -D warnings` → clean
- Notes: replace `Shared.attached` with `HashMap<String, Vec<Viewer>>`, `Viewer { id, wake, size:
  Mutex<ViewerSize>, activity: u64 }`; `register_attached` pushes and returns the id, activity
  from a per-session counter (attach is newest); `unregister_attached` removes by id/ptr;
  `notify_session` wakes every viewer; `rename_attached` moves all and sends `SessionRenamed` to
  each (R11); `disconnect_session` terminates every viewer with `SESSION_ENDED` (R10);
  `reload_config` writes `ReloadConfig` to every viewer (R12). `ClientState` gains `viewer_id` and
  `size: ViewerSize { cols, rows, cell_metrics, viewport }` (from `Hello`, updated by `Resize`).
  Bump activity and apply the active viewer's size to the session on attach, `Input`, `Key`,
  `Paste`, `PastePaths`, `Mouse`, `FocusPane`, `Command`, `CommandLine` (R5, R6); `Resize` updates
  only that viewer's size and resizes the session only when that viewer is already active (R5,
  R6); `Scroll` and `TabsPosition` never change activity. On `unregister_attached`, if the leaving
  viewer was active and others remain, resize the session to the remaining viewer with the highest
  activity then wake the rest (R7); otherwise leave size untouched (R8). `TabsPosition` sets the
  session value and wakes all viewers (R19). `cleanup_attached` unregisters the viewer and detaches
  once (not per remaining viewer). Do not read `SESSION_BUSY` anywhere; the protocol-version error
  path stays as is (R21). Rewrite `server_attach_default_named_resume_busy_and_detach` to attach a
  second client instead of expecting busy; name new tests with `_viewer_` so the filter matches.

### T1.3 — Per-viewer Kitty graphics state and removal fan-out
- Requirement: R18
- Files: `crates/sodium-core/src/graphics.rs`, `crates/sodium-core/src/server.rs`
- Depends on: T1.2
- Verify: `cargo test -p sodium-core --lib graphics` and `cargo test -p sodium-core --lib viewer` → pass; `cargo clippy -p sodium-core --all-targets -- -D warnings` → clean
- Notes: move image-sent tracking from `GraphicsStore` into `ClientState.image_sent: HashSet<u32>`;
  `pending_image_frames(&mut self, sent: &mut HashSet<u32>)`; delete `reset_attach` and its call in
  `handle_attach`. Change `Session.graphics_removes` to a sequenced vec with
  `graphics_removes_since(seq) -> (Vec<GraphicsRemove>, u64)` and
  `prune_graphics_removes(seen_seq)`; store `removes_seq` on the viewer entry/wake, update from
  each client's composition, prune below the minimum over attached viewers (a zero/none entry must
  not hold the log forever). `compose_for_client` returns the viewer's removals; a viewer with
  `kitty_graphics = false` advances its sequence without receiving graphics messages. Tests: two
  viewers both receive image frames and a removal after an image is evicted/removed; late attach
  receives existing images; non-graphics viewer does not block pruning or the other viewer.

### T1.4 — Per-viewer scrollback view in the daemon
- Requirement: R3, R13, R14, R15, R16, R17
- Files: `crates/sodium-core/src/session.rs`, `crates/sodium-core/src/server.rs`, `crates/sodium-core/src/terminal.rs`
- Depends on: T1.3
- Verify: `cargo test -p sodium-core --lib scroll` → pass; `cargo clippy -p sodium-core --all-targets -- -D warnings` → clean
- Notes: add a `terminal.rs` accessor returning `(scrollback_rows, scrollbar_offset)` from the
  existing snapshot. Add `Session.view_epoch: u64` bumped in every operation that changes what is
  viewed: select tab/pane, focus change, zoom, new/close tab or pane, layout change, resize (R16).
  `ClientState` gets `scroll_top: Option<usize>` (`None` = live bottom) and `view_epoch: u64`.
  `Message::Scroll` updates only the sender: current offset -> absolute top, delta applied, clamp to
  `[0, scrollback_rows]`, bottom becomes `None` (R13, R17). Compose for a viewer with
  `scroll_top = Some(top)`: scroll the focused pane's terminal to `scrollback_rows - top`, compose
  (`session.rs` gets a compose variant used by `compose_for_client`), then restore
  `scroll_to_bottom()` so the shared terminal ends at the bottom. Remove `scroll_viewport` from
  `process_attached` and remove the shared-terminal `scroll_to_bottom()` calls on `Input`, `Key`,
  `Paste`, `PastePaths`; instead reset only the sender's `scroll_top = None` on those inputs and on
  `Mouse`/`FocusPane` input (R15). Reset the client's `scroll_top` when `view_epoch` differs or the
  grid dimensions differ from the last composed grid (R16). Tests (substring `scroll`): absolute
  pinning keeps rows stable when output arrives (R14); two viewers independent offsets (R13);
  sender input resets only sender (R15); clamps at top/bottom (R17); tab switch/resize resets
  (R16).

### T1.5 — End-to-end daemon multi-viewer tests
- Requirement: R1, R2, R3, R4, R5, R6, R7, R8, R10, R11, R12, R13, R14, R15, R16, R17, R18, R19, R20, R21, R22
- Files: `crates/sodium-core/src/server.rs`
- Depends on: T1.4
- Verify: `cargo test -p sodium-core --lib viewer` → all pass; `cargo test -p sodium-core --lib session` → all pass
- Notes: socket-level tests named `server_viewer_*`: second attach joins and both receive the same
  cells (R1, R2); input from client B appears in A (R3); attach/resize/activity drives grid size
  and the non-active viewer sees the shared grid (R4–R6); active viewer disconnect resizes to the
  remaining viewer, non-active disconnect changes nothing (R7, R8); kill/exit sends
  `session ended` to both (R10); rename reaches both (R11); reload reaches both (R12); scroll
  isolation and pinning over two sockets (R13–R17); graphics frames arrive for both (R18); tab
  position broadcast (R19); control `session list` reports `attached` true until the last viewer
  leaves and control connections still work alongside viewers (R20); wrong protocol version
  rejected leaving viewers attached (R21); attach to absent name creates session (R22).

## Lane B — TUI letterbox and clip for the shared grid
> Files: `crates/sodium-tui/src/render.rs`, `crates/sodium-tui/src/client.rs`

### T2.1 — Render the daemon grid inside a differently sized host terminal
- Requirement: R4
- Files: `crates/sodium-tui/src/render.rs`, `crates/sodium-tui/src/client.rs`
- Depends on: none
- Verify: `cargo test -p sodium-tui` → all pass including new render tests; `cargo clippy -p sodium-tui --all-targets -- -D warnings` → clean
- Notes: track the host terminal's `Size` on `SessionView` (update from the existing resize watcher
  and at start; the watcher keeps sending `Message::Resize` and now sets `dirty`). Change
  `render_body`/`render_frame` to take the host size: emit rows `0..min(grid.rows, host.rows)` and
  only columns that fit in `host.cols` (never write past the host edge), clear host rows below the
  grid and columns right of the grid to default background, hide the cursor when it is outside the
  visible hosted area, and clip the prompt overlay the same way. Kitty placement/rect logic keeps
  using the daemon grid. Tests in `render.rs`: smaller grid clears the remainder; wider grid never
  emits past host columns/rows; cursor outside host hidden.

## Lane C — docs and base spec (after A and B merge)
> Files: `docs/design-notes.md`, `docs/operations.md`, `README.md`, `AGENTS.md`, `specs/sodium/requirements.md`, `specs/sodium/design.md`

### T3.1 — Document multi-viewer sessions and amend the base spec
- Requirement: R1, R4, R5, R6, R7, R13, R14, R16, R18, R19, R20, R21, R22
- Files: `docs/design-notes.md`, `docs/operations.md`, `README.md`, `AGENTS.md`, `specs/sodium/requirements.md`, `specs/sodium/design.md`
- Depends on: T1.5, T2.1
- Verify: `bash scripts/check_gate.sh` → `cargo fmt --check`, clippy and `cargo test` pass; the loop test `scripts/memory/mem.test.ts` still fails with `mem: no memory matches 2026`, identical to the base commit (pre-existing, not introduced by this change) — report it, do not fix it
- Notes: run `bash` from Git Bash (`C:/Program Files/Git/bin/bash.exe`); the `bash` on PATH here is WSL and rejects the CRLF script. Run `bun run claim` first (another session held `docs/design-notes.md` and
  `docs/operations.md` at spec time; adapt if they moved). Replace the "Clients per session"
  decision in `docs/design-notes.md` with multi-viewer (`latest`-activity size owner, per-viewer
  scroll pinned to content, no kick/take-over, protocol v10) and fix the stale "attached client's
  scroll offset" wording. In `docs/operations.md` update the Sessions section (readers attach
  alongside; remove `session '<name>' is already attached` from the error list and single-client
  statements), note protocol v10 and the removed busy error. Update `README.md`'s one-client line
  and the `AGENTS.md` product-stance sentence about the one-attached-client slot (headless control
  still not a viewer). Amend `specs/sodium/requirements.md` R12 and its non-goal row to the new
  behaviour and update `specs/sodium/design.md` client-slot paragraphs to multiple viewers and v10.

## Execution log — 2027-01-01

| Lane | Tasks | Branch commits | Merged on master |
|---|---|---|---|
| B (TUI) | T2.1 | `78d56cc` | `c3377d2` |
| A (core) | T1.1 → T1.2 → T1.3 → T1.4 → T1.5, review fix | `1a16142`, `0a5c71c`, `61cf548`, `c3ba11e`, `c27946c`, `7881d24` | `80ed20b`, `b7de74a`, `28c01a9`, `f09a242`, `2064a0f`, `8cfb160` |
| C (docs) | T3.1 | `ba5ce63` | `78a6a89` (applied as a partial commit; see below) |
| Dispatcher | base spec + timeout hardening | — | `d54c9e1`, and the commit carrying this log |

- Base commit: `d5cc1b2` (the spec commit). Merge order used: B -> A -> C, as printed by
  `spec-check.py`; no conflicts.
- `spec-check.py specs/multi-client-attach` → `ok`.
- `bash scripts/check_gate.sh` (Git Bash on Windows) after the last code edit: `cargo fmt --check`,
  `cargo clippy --all-targets -- -D warnings` and all `cargo test` targets pass; the loop-test step
  still fails only on `scripts/memory/mem.test.ts` ("delete needs an unambiguous selector and
  removes the file": `mem: no memory matches 2026`), identical to the base commit and unrelated to
  this spec. Not fixed here.
- Dispatcher review fixes folded into lane A before merge (`8cfb160`): scroll base at the live
  bottom uses `scrollback_rows` (the first scroll-up no longer jumped to the top of scrollback;
  regression added), `apply_viewer_size` compares cell metrics/viewport too (metric-only resize of
  the active viewer applies), and Kitty image sends track id -> generation per viewer so a same-id
  image redefinition is resent to already-attached viewers as before.
- One transient failure of `server_resize_scroll_and_commands` (scroll frame timeout under full
  parallel suite load) was hardened from 5 s to 15 s (matching the old capture-wait budget);
  repeated full `cargo test -p sodium-core --lib` runs pass.
- Scope decisions: T1.1 touched `server.rs` (compile fix after `SessionError::Busy` removal) and
  T1.3 touched `session.rs` (sequenced removal log) outside their listed `Files:`; both are
  directly required and kept. T1.5 included formatting-only edits to `graphics.rs`/`session.rs`
  from `cargo fmt` over earlier task edits.
- Docs lane was forbidden from `specs/` by the dispatcher override, so the base-spec amendment
  (`specs/sodium/requirements.md` R12/R49/R51/non-goal, `specs/sodium/design.md` viewer list,
  sizing, scroll, graphics, `tabs.position`, protocol v10) was committed by the dispatcher as
  `d54c9e1`.
- The main checkout had unrelated uncommitted edits from an earlier finished session when this run
  started (`crates/sodium-core/src/pty.rs`, a `TERM/COLORTERM/NO_COLOR` hunk in
  `docs/operations.md`, the same hunk in `specs/sodium/design.md`, two untracked `memory/` files).
  They were left untouched: the docs lane patch was applied and committed with the unrelated
  `docs/operations.md` hunk deselected, and the base-spec commit selected only this run's lines.
- Version stays `0.1.0`: all prior user-visible feature commits on the pre-release v0.1 kept
  `0.1.0`; no version bump in this run.
- Not verified here: real two-window GUI visual smoke (unit tests cover clipping; `paint_state`
  fills the client rect and `drawable_cells` clips), and live TUI/Kitty rendering beyond the
  `sodium-tui` unit tests.
