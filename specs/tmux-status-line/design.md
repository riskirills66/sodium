# tmux status line — design

Requirement map: R1/R3/R6 in `status.rs`; R2/R1/R6 layout in `compositor.rs`; R5 tab hit
testing in `compositor.rs`/`session.rs` and native GUI click forwarding; config schema in
`config.rs`; R4 user mapping in `config.toml` and docs.

## Placement

- `crates/sodium-core/src/config.rs`: `TabsConfig` gains optional `format` and
  `current_format`; `validate_status_format` validates control characters, length and style
  directives for status and tab templates; `to_table` serializes set formats.
- `crates/sodium-core/src/status.rs`: `StyledText` (`Vec<StyledChar { ch, fg }>`), `StatusLine`
  gains styled left/right plus `tabs: Vec<StyledText>`; `StatusEngine` carries `TabsConfig` and
  `render_with_tabs(ctx, titles)` renders left/right and per-tab segments using the same parser
  (tokens, filters, `#[fg=…]` directives); caps at 1024 chars.
- `crates/sodium-core/src/compositor.rs`: `status_bar_cells` writes styled cells for left/right;
  when `status.tabs` is non-empty it lays out those pre-rendered segments contiguously (no
  separator), applies the existing contiguous overflow window around the active tab, and keeps
  legacy `N:title` rendering when empty.
- `crates/sodium-core/src/session.rs`: `refresh_status` calls `render_with_tabs` with all tab
  titles so status and custom tab segments refresh together (title/cwd/config changes).
- `crates/sodium-core/src/compositor.rs`: `status_bar_tab_at` mirrors the tab layout/overflow
  window to map a status-row column to a tab index; `Session::click_grid_at` selects that tab
  when the click is on the status row and routes pane clicks unchanged. The native GUI sends
  `FocusPane` for left-clicks on the status row (R5; existing protocol message, no version bump).

## Data and parser

`StyledText` holds one `StyledChar` per cell so the compositor maps directly to protocol `Cell`
fg (`Default` or `Rgb`). Format parsing scans left to right:

- `#[fg=#rrggbb]` changes the current fg; `#[fg=default]` resets; other directives fail config
  validation with `style directive`.
- `#{token}` / `#{token|filter}`: existing tokens (`session`, `tab`, `tab_index`, `tab_title`,
  `user`, `host`, `cwd`, git tokens, `widget:`/`lua:`) plus `index` and `title` aliases. Filters:
  `headN` = first N chars + `...` if longer; `tailN` = `...` + last max(N-3,0) chars if longer.
- Literal text is copied cell-by-cell (control chars become spaces); output truncated to 1024.

Tab segments: when either format is set, each tab is rendered with `current_format` for the
active tab and `format` for the rest (falling back to the set one if only one exists), with a
per-tab context (`tab_index`, `tab_title`) and the current user/host/cwd context. After token
filtering, `#{title}`/`#{tab_title}` output is bounded by `tabs.max_title_width`: when longer,
the leading width−3 characters plus `...` are kept (including `...` in the limit); legacy
`N:title` labels apply the same cap to the title part, and `StatusLine` carries the limit so
compositor rendering and tab hit testing stay identical.

## Config and tmux mapping

| Key | Type | Default | Validation |
|---|---|---|---|
| `tabs.format` | string optional | absent | ≤1024 chars, no controls, valid style directives |
| `tabs.current_format` | string optional | absent | same |
| `tabs.max_title_width` | integer | `24` | `4..=128` cells including trailing `...` |

User config mapping:

```toml
[tabs]
max_title_width = 16
format = "#[fg=#31748f]  #[fg=#c4a7e7]#{index}#[fg=#6e6a86] #{title|head5}"
current_format = "#[fg=#31748f]  #[fg=#ea9a97]#[fg=#ebbcba] #{title}"

[status]
right = "#[fg=#9ccfd8]  #[fg=#eb6f92] #{user}#[fg=#e0def4] / #[fg=#f6c177]#{host} #[fg=#ea9a97] #[fg=#e0def4]#{cwd|tail15}"
```

No protocol change: composed status/tab cells already carry RGB foreground colours; GUI and TUI
render them with the configured Nerd Font/host terminal. No shell execution for format strings.

## Lean (ponytail)

One shared template parser for status and tabs, two filters, one extra config section fields;
reuse existing 1024-char validation and tab overflow window; no dependency, protocol tag, or
background/attribute styling.

## Risks and rollback

Risk: icon code points require a Nerd Font (user already uses `CaskaydiaCove NFM`); missing
fonts show fallback glyphs. Rollback removes optional format fields and returns to legacy labels;
existing configs unaffected. Format changes apply on daemon config reload.
