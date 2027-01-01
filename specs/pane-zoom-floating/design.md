# Pane zoom and floating pane — design

Requirement map: R1–R4 are owned by `layout.rs`/`tabs.rs`/`session.rs`/`compositor.rs` geometry
and lifecycle; R5–R6 by the protocol, keymap, command, control and CLI wiring; R7 by compositor
drawing plus `graphics.rs` occlusion. R1 zoom fill/restore; R2 focus/resize transitions; R3
floating creation; R4 floating lifecycle; R5 headless CLI; R6 prompt/keymap/protocol; R7 visible
rendering and Kitty clipping.

## Placement

- **State and geometry:** `crates/sodium-core/src/layout.rs` owns pane rectangles and the new
  `floating_rects(area)`/`tab_geometry(layout, area, floating, zoom)` helpers;
  `crates/sodium-core/src/tabs.rs` owns per-tab `zoomed: Option<u32>` and `floating: Option<u32>`
  flags alongside the BSP `Layout`. The tiled `Layout` always contains at least one pane; the
  floating pane lives outside it.
- **Session behavior:** `crates/sodium-core/src/session.rs` creates floating panes, toggles zoom,
  resizes visible panes through `Tab::geometry`, filters Kitty placements behind the floating
  rectangle through `sodium-core/src/graphics.rs`, and routes mouse/focus using the same geometry.
- **Composition:** `crates/sodium-core/src/compositor.rs` composes the tab geometry, skips hidden
  panes, draws tiles first, then dividers, then the floating pane snapshot and its box border,
  then the tab row; cursor coordinates use the same geometry. Zoom/floating fields are added to
  `ComposeParams` so existing `compose` helpers stay intact.
- **Surfaces:** `crates/sodium-proto/src/lib.rs` adds `Command::ToggleZoom`,
  `Command::NewFloatingPane`, `ControlAction::PaneNewFloating`, and
  `ControlAction::PaneZoom`; `PROTOCOL_VERSION` was bumped for the new tags and again to 8 for
  `CellMetrics`/`ViewportMetrics`.
  `crates/sodium-core/src/{keymap,command,control,server}.rs` wires the client commands, prompt
  dispatcher, headless actions and server mutations. `crates/sodium-cli/src/args.rs` adds the two
  pane subcommands.
- **Patterns:** follow existing `Command`/`ControlAction` tag append-only wire codec, existing
  pane command parsing, and existing `LayoutGeometry`/`ComposeParams` patterns. No client crate
  changes are needed because both clients render the composed grid and derive pane rects from
  its box-drawing cells; the existing divider detection recognizes the floating border.

## Authorization and access

Not touched: local daemon IPC uses existing OS-user socket/pipe protection; control actions use
the same session lookup and error mapping as other pane commands.

## Data

Not touched: all state is in-memory daemon state; no migrations, files or persistence.

## API

| Surface | Request | Behavior | Errors |
|---|---|---|---|
| CLI `sodium pane zoom <session> [--pane <id>]` | `ControlAction::PaneZoom` | Select target pane/tab if given, toggle zoom; print nothing | existing session/pane errors; exit 2 on bad usage |
| CLI `sodium pane new-floating <session>` | `ControlAction::PaneNewFloating` | Create/focus a centered floating pane; print pane id | existing session/limit/no-room/floating-exists errors |
| Prompt `zoom-pane` | none | Toggle active pane zoom; reply `zoomed pane <id>` / `unzoomed pane <id>` | usage error on arguments |
| Prompt `new-floating-pane` | none | Create floating pane; reply `created floating pane <id>` | usage/state errors |
| Protocol `Command::ToggleZoom` | tag 13 in `Command` | Toggle active pane zoom | standard error envelope |
| Protocol `Command::NewFloatingPane` | tag 14 in `Command` | Create floating pane | standard error envelope |
| Keymap actions `zoom-pane`, `new-floating-pane` | `leader z`, `leader f` defaults | Map to the protocol commands | config validation rejects duplicates as before |

Wire contract: existing command tags remain unchanged; new command tags are 13/14 and new control
action tags are 17/18. `PROTOCOL_VERSION` bumps 6 → 7 for these tags and 7 → 8 for the split
orientation metrics, so old clients/daemons reject the mismatch.

## Events and realtime

No new message types: the daemon's existing coalesced view diff sends `Full`/`Cells` updates for
the recomposed grid, `MouseTracking` when focus/rect changes, and existing `GraphicsRemove`/
`GraphicsPlace` diffs when zoom/floating hides or re-clips placements. No subscriber/audience
changes.

## Interface and screen

The single cell-rendered status/tab row stays on its configured top/bottom edge. Zooms keep the
row and fill the rest of the grid. A floating pane is a box-drawing border one cell thick around
its terminal, centered at 3/4 of the content width and height (minimum 3×3 outer, inner 1×1+),
with the floating terminal snapshot inside. Both surfaces work in TUI and GUI because rendering
is grid-based. No new localized strings (no localization exists); command/error terms below are
plain English matching existing CLI wording:

- `zoom-pane`, `new-floating-pane`, `zoomed pane`, `unzoomed pane`, `created floating pane`,
  errors `no room for a new pane`, `no room for a floating pane`, `tab already has a floating
  pane`, `cannot split a floating pane`.

## Style

Not touched: no new colors, fonts, or theme tokens; border cells use the default cell style and
existing DIM attribute for unfocused panes.

## Lean (ponytail)

- Reuse the existing BSP `Layout`, `LayoutGeometry`, compositor and grid diff; do not add a
  window-manager abstraction, drag/resize protocol or config options.
- One floating pane per tab and fixed centered geometry are deliberate limits; mark the limit
  with a `shortcut:` comment in `tabs.rs` (`shortcut: single centered floating pane, upgrade if
  arbitrary geometry is requested`).
- No new dependency; no persistent state; no client-specific rendering code.
- Tests cover geometry/tab/session/compositor/proto/keymap/CLI control changes and graphics
  occlusion.

## Repository invariants

- Rust workspace, std first; no new crates; `sodium-proto` stays std-only; only
  `sodium-ghostty-sys` calls libghostty.
- Product remains simple/capable, never described as agentic; no resurrect of dead processes;
  plain line-oriented CLI output; `bash scripts/check_gate.sh` must stay green.
- Keep `specs/sodium/requirements.md` and `docs/design-notes.md`/`docs/operations.md`/`README.md`
  aligned with the newly supported feature in the same change.

## Decisions

| Decision | Chosen | Rejected | Because |
|---|---|---|---|
| Zoom storage | per-tab `Option<u32>` in `Tab` | global session field | tabs keep independent layouts/zoom; switching tabs restores each tab's view |
| Zoom geometry | `Tab::geometry` returns only the zoomed pane's full content rect; hidden panes keep PTY size until unzoom | splitting layout or resizing hidden panes | no layout mutation; restoring is exact and hidden panes do not thrash on zoom |
| Focus change while zoomed | clears zoom when focus moves to a different pane; split clears zoom | keeping zoom on old pane | matches tmux zoom behavior and avoids invisible focused panes |
| Floating storage | `Tab.floating: Option<u32>` outside tiled `Layout` | put floating leaf in BSP tree with overlay flag | keeps tiled geometry/collapse math unchanged and makes one-overlay compositing explicit |
| Floating geometry | fixed centered 3/4 of content with 1-cell border | arbitrary move/resize state | smallest complete feature; deterministic resize/mouse/clip math |
| Last tiled pane closed while floating exists | promote floating pane to tiled leaf | end tab / kill floating | preserves the remaining pane process and avoids surprising session loss |
| Kitty under overlay | drop tiled placements whose origin cell lies inside floating outer rect; floating placements sync to inner rect | extend placement protocol with arbitrary clip regions | reuses existing placement/remove diff protocol and fixes visible overdraw with minimal protocol change |
| Protocol evolution | append new tags, bump version (6→8 across zoom/floating and split metrics) | reuse unused tags or keep version | explicit handshake rejection of mismatched clients is the established contract |

## Risks and rollback

- Risk: focus/geometry divergence between `Session` interactions and `ComposeParams`; tests
  exercise `Tab::geometry`, session resize/focus/mouse, and compositor output to catch it.
- Risk: floating image occlusion edge cases; `GraphicsStore::occlude_placements` has a unit test
  and existing client clipping still constrains placements at borders.
- Rollback is a clean revert of this change; no migrations or persisted formats are involved.
