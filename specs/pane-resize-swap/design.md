# Pane resize and swap — design

Requirement map: R1–R3 owned by `layout.rs`/`tabs.rs`/`session.rs`; R2/R4 keymap in `keymap.rs`
and user config; R5 prompt in `command.rs`; R6 in `sodium-proto`, `control.rs`, `server.rs`,
`sodium-cli/args.rs` and docs.

## Placement

- `crates/sodium-core/src/layout.rs`: `Split` gains `share: u16` in per-mille (500 = equal).
  Geometry allocates using `share` and clamps to recursive subtree minimum sizes. Add
  `resize_pane(pane_id, direction, cells, area)` and `swap_panes(a, b)`.
- `crates/sodium-core/src/tabs.rs`: `Tab::resize_pane` / `Tab::swap_pane`; floating panes return
  clear layout errors; swap operates on depth-first tiled leaves and keeps ratios in place.
- `crates/sodium-core/src/session.rs`: select target pane/tab when given; compute layout area
  from `content_rect`; call tab operation, `sync_active_tab_sizes` and return changed bool.
- `crates/sodium-core/src/keymap.rs`: `Binding::Leader(KeyChord)` allows leader+modifier chords;
  default resize actions `resize-{left,right,up,down}-{1,5}` map to `leader ctrl+arrow` and
  `leader alt+arrow`; `swap-pane-up`/`swap-pane-down` map to `leader {`/`leader }`.
  Resize actions latch `MapperState::Repeat { chord, command }` so repeated keydowns with the
  same chord resend the resize command without the leader; any other chord exits Repeat and runs
  through Normal. Non-resize actions return to Normal.
- `crates/sodium-proto/src/lib.rs`: add direction enums, `Command::ResizePane`/`SwapPane`, and
  `ControlAction::PaneResize`/`PaneSwap`; append tags and bump `PROTOCOL_VERSION` 9.
- `crates/sodium-core/src/{command,control,server}.rs` and `crates/sodium-cli/src/args.rs`:
  prompt `resize-pane`/`swap-pane`, headless actions and `pane resize`/`pane swap`.

## Data and geometry

`Split { axis, first, second, share }`: `share` is `first`'s share of the available length
(rect length minus the one-cell divider) in 1/1000 units, default 500. `size = available * share /
1000`; allocation clamps to `[first.min_dim, available - second.min_dim]`. `min_width` /
`min_height` are computed recursively (`Leaf = 1`; `Split` sums along its axis plus divider and
takes max orthogonally), so nested splits never collapse when an ancestor is resized.

Resize finds the nearest ancestor split matching the requested axis:
- Left/Up: horizontal/vertical split, decrease first share (border moves left/up); Right/Down:
  horizontal/vertical split, increase first share (border moves right/down).
- Direction is border motion, independent of which child contains the pane. The first/upper child
  shrinks on Left/Up and grows on Right/Down; the second/lower child grows on Left/Up and shrinks
  on Right/Down. Both grow and shrink arrows therefore work when a split on that axis exists.
- Desired first length = current ± cells, clamped to subtree minima; convert to share with
  ceiling so the current cell result is exact (`share = ceil(desired * 1000 / available)`).
- At a limit or with no split on that axis, return false without changing the layout; the
  innermost matching-axis split wins over ancestors.

Swap exchanges the `pane_id` values of two leaves; split axes/shares stay where they are. Focus
stays on the same pane id, moving to the other position.

## API / protocol

| Surface | Contract |
|---|---|
| Prompt | `resize-pane -L|-R|-U|-D [cells]` (default 1, 1..=1000); `resize-pane -Z` toggles zoom; `swap-pane -U|-D` |
| CLI | `sodium pane resize <session> [--pane <id>] <left|right|up|down> [cells]`; `sodium pane swap <session> [--pane <id>] <up|down>` |
| Command tags | `ResizePane` 15 (direction u8, cells u16), `SwapPane` 16 (direction u8) |
| Control tags | `PaneResize` 19 (session, opt pane, direction u8, cells u16), `PaneSwap` 20 (session, opt pane, direction u8) |
| Keymap actions | `resize-left-1`/`5`, `resize-right-1`/`5`, `resize-up-1`/`5`, `resize-down-1`/`5`, `swap-pane-up`, `swap-pane-down` |
| Key repeat | After a resize action, same chord repeats the resize (Ctrl/Alt+arrow hold); any different chord exits repeat; GUI literal input and TUI raw bytes call `KeyMapper::reset_repeat`; swap does not latch |

No persistent data/migrations; direction enums are explicit byte codes so unknown values fail
the frame. Protocol bump 8 → 9 rejects old clients/daemons.

## Interface and style

No new visual chrome: resized dividers move in the existing cell grid; swap redraws existing
pane cells. Existing terminal/DIM/Kitty clipping paths follow recomputed rects. Errors use
existing plain wording: `cannot resize a floating pane; focus a tiled pane first`,
`cannot swap a floating pane; focus a tiled pane first`. No dependency or config schema changes
beyond accepting modified leader chords.

## Lean (ponytail)

Reuse the BSP tree with a per-split share; no flexible docking or absolute percent options.
Mark fixed floating geometry untouched. Resize key steps are fixed 1 and 5 to match tmux
defaults; repeat is a same-chord latch (no timer or configurable repeat-time). Add only
geometry/session/keymap/protocol/CLI tests for edge cases (min sizes, edges, nested splits, swap
wrapping, floating errors, held resize repeat).

## Repository invariants

Rust workspace, std first, no new crates; protocol stays std-only; product stays simple;
`cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test`, spec-check green.
Update `docs/operations.md`, `docs/design-notes.md`, `README.md`, old specs' no-resize non-goal,
and the user's sodium config with tmux default resize/swap bindings.

## Decisions

| Decision | Chosen | Rejected | Because |
|---|---|---|---|
| Split sizing | per-split `share` permille with recursive min clamp | stored pixel sizes | survives window resize and nested trees |
| Resize target | nearest ancestor border in direction | global sibling scan | matches visible border and nested layout |
| Swap | exchange leaf ids, keep tree ratios | rebuild tree | preserves layout geometry/ratios and pane ids |
| Step sizes | 1 via `leader ctrl+arrow`, 5 via `leader alt+arrow` as separate actions | one ambiguous action | mirrors tmux defaults exactly |
| Floating resize/swap | rejected with clear error | support arbitrary floating rect | floating geometry fixed by design |

## Risks and rollback

Risk: nested min-size clamping could produce off-by-one around tiny panes; geometry tests cover
minimum splits and resize at min. Risk: old protocol peers; version bump rejects them. Rollback is
a clean revert; no persistent formats.
