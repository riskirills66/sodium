# Pane border style — design

Requirement map: R1/R2 in `compositor.rs`; R3 in `config.rs` and `session.rs`.

## Placement

- `crates/sodium-core/src/config.rs`: add `BorderLines { Single, Double }`,
  `PanesConfig { border_lines, active_border_color: Option<Rgb> }`, parse `[panes]` strictly,
  serialize in `to_table`, include in `Config`.
- `crates/sodium-core/src/compositor.rs`: `ComposeOptions` carries `border_lines` and
  `pane_active_border: Option<Rgb>`; divider glyph selection uses the style; active cells are
  coloured from focused pane geometry; floating border uses the same style and is active only
  while focused.
- `crates/sodium-core/src/session.rs`: sessions/managers store the two settings from `Config`
  and pass them to `ComposeOptions`; `apply_config` (reload) updates them live.

## Data and geometry

`DividerOrientation` and the existing one-cell divider rects are unchanged. `divider_glyph` maps
the same `(up, down, left, right)` connectivity to single or double box-drawing characters.
A divider cell is active when it lies within one cell of the focused tiled pane's rectangle
(orthogonal sides and diagonal corners, keeping junctions continuous). Floating border cells use
`options.pane_active_border` only when `focused_pane == floating_pane`, else the default
foreground. `proto::Cell.fg` becomes `proto::Color::Rgb(...)` when active; otherwise
`proto::Color::Default` as before. No protocol changes: both GUI and TUI already render RGB cells.

## Config

| Key | Type | Default | Validation |
|---|---|---|---|
| `panes.border_lines` | string | `"single"` | `"single"` or `"double"` |
| `panes.active_border_color` | string optional | absent | `#rrggbb` |

Both are daemon-owned compositor settings (live via `reload-config`). `[panes]` joins the strict
schema; unknown keys fail config load. User config maps tmux `set -g pane-border-lines double`
and `set -g pane-active-border-style fg=brightred` to `border_lines = "double"` and
`active_border_color = "#eb6f92"` (Rosé Pine brightred is palette slot 9).

## Lean (ponytail)

Two config keys, one glyph mapping, one active-cell geometry predicate; no new dependency,
protocol tag, or window chrome. Tests cover config parsing/validation/defaults plus compositor
double glyphs, active/inactive colors, junctions and floating border.

## Decisions

| Decision | Chosen | Rejected | Because |
|---|---|---|---|
| Where border settings live | `[panes]` daemon config | mixing with client-owned `colors.*` | compositor runs in the daemon; both settings stay together |
| Active cell rule | within one cell of focused pane rect | separate border-owner map | reuses pane rects and keeps junctions continuous |
| Floating border | same style, active when focused | unchanged single glyph | consistent tmux-style pane borders |
| Unset active colour | default foreground | implicit green/red | preserves existing defaults for other users |

## Risks and rollback

Risk: double glyphs could be missing in an unusual font; standard box-drawing coverage is
expected alongside single glyphs. Rollback removes the two config keys and compositor branches;
no persisted data or protocol change.
