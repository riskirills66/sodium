<div align="center">
  <img src="assets/banner.svg" alt="sodium — flat, fast, focused terminal multiplexer" width="100%">

  [![Rust](https://img.shields.io/badge/rust-1.99%20%C2%B7%20edition%202024-ebbcba?logo=rust&logoColor=191724)](Cargo.toml)
  [![Zig](https://img.shields.io/badge/zig-0.17.0-f6c177?logo=zig&logoColor=191724)](crates/sodium-ghostty-sys/LIBGHOSTTY_PIN)
  [![libghostty](https://img.shields.io/badge/libghostty-v1.4.0-9ccfd8)](crates/sodium-ghostty-sys/LIBGHOSTTY_PIN)
  [![Version](https://img.shields.io/badge/version-0.11.0-c4a7e7)](Cargo.toml)
  [![License](https://img.shields.io/badge/license-MIT-9ccfd8)](LICENSE)
  [![Platform](https://img.shields.io/badge/platform-Windows%20%C2%B7%20Linux-31748f)](https://github.com/riskirills66/sodium)
  [![Na](https://img.shields.io/badge/Na-11-ebbcba?labelColor=191724)](https://github.com/riskirills66/sodium)

  **A flat, fast terminal multiplexer.** Tabs, BSP panes, native Windows and Linux windows, Kitty graphics,
  tmux-like keys, Lua plugins and headless CLI control — in one small Rust workspace.
  Periodic-table taste, tmux brain: **sodium** (Na · 11) stays reactive under load without the noise.

  [Quick start](#quick-start) · [Configuration](#configuration) · [Keys](#keybindings) · [Headless CLI](#headless-control) · [Docs](#documentation)
</div>

---

## Why sodium?

| | |
|---|---|
| **Flat, capable surface** | One cell-rendered status/tab row with optional tmux-style styled tab/status formats (`#[fg=…]`, tokens/filters). No sidebars, dashboards, custom window chrome or session-resurrection daemons. Automatic tab titles follow the program's OSC title (`pwsh`, `zsh`, file names) and fall back to the shell name. |
| **BSP panes** | One `new-pane` action splits the focused pane along its longer visual side and focuses the new pane. Stable pane ids, one-cell dividers (optional double lines and active-pane border colour via `[panes]`), spatial `focus-left/right/up/down` navigation, cyclic `next-pane`, tiled `resize-pane` (`leader ctrl+arrow` 1 cell, `leader alt+arrow` 5) and `swap-pane` (`leader {`/`}`), full-content `zoom-pane` (`leader z`), and one centered `new-floating-pane` overlay (`leader f`) per tab. |
| **Two real clients** | Native GUI clients on Windows (Win32/GDI) and Linux (GTK4/Pango) with the standard title bar, drag selection/copy across scrollback, clipboard image/file paste, per-side padding and Kitty compositing, plus a fullscreen TUI that runs in any terminal, including over SSH. |
| **libghostty-vt engine** | The pinned Ghostty VT core (`v1.4.0`) built from the vendored source with Zig `0.17.0` and checked-in bindings. No runtime loader, no fallback emulator. |
| **Kitty graphics** | RGBA and PNG images, chunked transfers, virtual Unicode placeholders, placements clipped per pane, scroll-aware; composited natively by GDI or GTK, or forwarded through the TUI. |
| **Remote SSH** | `sodium --ssh me@box` attaches or controls a remote daemon over stdio; uploads/drops land in the remote `upload.remote_dir`. Credentials stay with `ssh`. |
| **Headless control** | `sodium session|tab|pane|command` drives sessions, layout, input, capture and commands with plain line-oriented output — no window, TUI or TTY required. |
| **tmux-like prompt** | `leader :` opens a one-line prompt (`rename-tab`, `new-tab`, `reload-config`, Lua plugin commands, …) rendered on the status row. |
| **tmux-style copy mode** | `leader [` enters vi copy mode over scrollback; `w`/`e`/`b` move by words, `/` searches scrollback (`n`/`N` repeat), pane output pauses while copy mode is active, `v`/`V`/`Ctrl+V` select characters, lines or rectangular blocks, and `y` yanks to the clipboard. |
| **TOML + Lua** | Strict, validated `config.toml`, plus opt-in local `init.lua` overrides and `plugins/*.lua` widgets/commands. Hot-reload with `reload-config` without dropping sessions. |
| **Deliberately simple** | No AI agents, orchestration, dashboards, plugin marketplaces or cloud accounts. Local scripts stay local, and exited processes are never resurrected. |

> [!NOTE]
> sodium keeps the tmux mental model: the session host owns the processes, tabs, layout and
> scrollback while it lives; detach/reattach resumes them. Restarting or updating the public
> `sodiumd` frontend or client windows keeps the live session host running. After the session host
> exits or the machine reboots, attaching starts a fresh session.

## Quick start

### 1. Prerequisites

| Requirement | Why |
|---|---|
| **Rust 1.99** (edition 2024) | Workspace toolchain. |
| **Zig 0.17.0** | Builds pinned `libghostty-vt` from the vendored Ghostty source. Set `ZIG=/path/to/zig` if it is not on `PATH`. |
| **Git** | `git submodule update --init --recursive` for `crates/sodium-ghostty-sys/vendor/ghostty`. |
| **OpenSSH client** | Only for `--ssh`. |
| **Bun 1.4** | Repository loop tooling and `bun run build`; not needed to run sodium or run the installer. |
| **Inno Setup 6** | Builds the Windows setup EXE (`bun run build`); not needed to run sodium. Install with `winget install -e --id JRSoftware.InnoSetup`. |
| **GTK 4.10+ development packages** | Linux native GUI build: `libgtk-4-dev` and `pkg-config` on Debian/Ubuntu, `gtk4-devel` on Fedora. |

### 2. Build

```sh
git submodule update --init --recursive
cargo build --release
```

Outputs: `target/release/sodium` and `target/release/sodiumd` (`.exe` on Windows); Windows also
builds `target/release/sodium-gui.exe`, the no-console GUI entry point.

### 3. Install

**Windows package (recommended).** Build the release binaries and both Windows artifacts with:

```sh
bun run build
```

Outputs under `dist\`:

- `sodium-0.11.0-windows-x86_64-setup.exe` — per-user installer with a Start Menu shortcut, `PATH`
  entry and uninstaller in Settings > Apps. Run it directly; no administrator rights or Bun are
  needed.
- `sodium-0.11.0-windows-x86_64-portable.zip` — unzip and run `sodium-gui.exe` or `sodium.exe`; no
  install or Bun required.

To update, run the new setup EXE. It asks to close sodium client windows to replace their
binaries; the running session host and its panes keep running, and reopened clients attach to the
same sessions. Closing all sessions or restarting the machine ends them; exited processes are
never resurrected. To uninstall, use Settings > Apps > sodium; your config in
`%APPDATA%\sodium` is kept, so delete that folder manually for a full cleanup.

**Manual install.** Put the binaries in one directory on `PATH`; `sodium` and `sodium-gui` launch
their sibling daemon `sodiumd` from their own executable directory (or a versioned
`sodiumd-<version>` installed next to them).

```sh
# Linux / macOS
install -m 0755 target/release/sodium target/release/sodiumd ~/.local/bin/

# Windows (Git Bash)
cp target/release/sodium.exe target/release/sodium-gui.exe target/release/sodiumd.exe ~/.local/bin/
```

With a manual Windows copy you can pin it to the Start Menu with a shortcut to `sodium-gui.exe` (or
`sodium.exe --gui`). `sodium-gui.exe` uses the Windows GUI subsystem, so launching it from the
Start Menu or Explorer creates no console window.

### 4. Run

```sh
sodium              # attach `default` (TUI in an existing terminal)
sodium work         # attach or create session `work`
sodium --gui        # native window from a terminal (Windows and Linux)
sodium-gui          # native Windows window without a console
sodiumd             # run the daemon in the foreground yourself
```

- Leader shortcuts work in both clients; the default leader is `ctrl+b`.
- `ctrl+b` then `d` detaches. The shell processes keep running; `sodium` returns to them.
- Inside a GUI pane, `sodium <other-session>` switches that window in place.
- Multiple viewers can attach to one session; each has its own active tab and scrollback view, and the grid is sized to the most recently active viewer. Headless control connections are not viewers.

## Keybindings

Press the leader, then the second key. Override any action under `[keys.bind]`.

| Action | Default | Action | Default |
|---|---|---|---|
| New tab | `leader c` | New pane | `leader s` |
| Next tab | `leader n` | Previous tab | `leader p` |
| Select tab 1–9 | `leader 1` … `leader 9` | Close tab | `leader x` |
| Next pane | `leader o` | Close pane | `leader k` |
| Zoom pane | `leader z` | New floating pane | `leader f` |
| Resize pane 1 cell | `leader ctrl+arrow` (hold to repeat) | Resize pane 5 cells | `leader alt+arrow` (hold to repeat) |
| Swap pane up / down | `leader {` / `}` | Detach | `leader d` |
| Copy mode | `leader [` | Command prompt | `leader :` |
| Scroll half page up / down | `leader ctrl+u` / `leader ctrl+d` | Scroll top / bottom | `leader g` / `leader G` |
| Focus left / right / up / down | `focus-left/right/up/down` (unbound) | | |

Normal-mode keyboard scrolling moves the focused pane's per-viewer scrollback: `leader ctrl+u` /
`leader ctrl+d` by half a page, `leader g` to the oldest line, and `leader G` back to the live
bottom. After the first scroll chord, repeated `ctrl+d`/`ctrl+u` keep scrolling without the
leader until another key. It does not change the active viewer or other viewers, and does not
affect copy mode's own `g`/`G`/`Ctrl+U`/`Ctrl+D` cursor movement.

In copy mode: arrows/`h`/`j`/`k`/`l` move, `PageUp`/`PageDown` (or `Ctrl+B`/`Ctrl+F`) page,
`Ctrl+U`/`Ctrl+D` half-page, `g`/`G` top/bottom, `H`/`M`/`L` screen, `0`/`$` line start/end,
`w`/`e`/`b` word forward/end/back; `/` opens a status-row search prompt, `Enter` jumps to the
next case-sensitive literal match (wrapping at the ends) and `n`/`N` repeat forward/backward;
`v`/`Space` begin character selection, `V` line selection,
`Ctrl+V` toggles a rectangular block, `y`/`Enter` yanks and exits, `Escape` clears a selection
then exits, and `q`/`Ctrl+C` cancels. Entering copy mode pauses the focused pane's terminal
output so the text stays fixed; leaving copy mode resumes it. Line and character yanks trim
trailing blanks; rectangular yanks pad rows to the block width. The native GUI copies to the
system clipboard; the TUI uses OSC 52.

Direct chords use `ctrl`/`alt`/`shift` plus letters, digits or named keys; `shift` alone is valid
with navigation keys (`shift+left`/`shift+right` can switch tabs like tmux `S-Left`/`S-Right`). A
leader second key may be a single printable punctuation character (e.g. `leader :`, `leader %`,
`leader &`) or a modified chord (e.g. `leader ctrl+left`, `leader alt+down`). See
[Keybindings](docs/operations.md#keybindings) for the full grammar and action list.

Native window extras: `ctrl+shift+c` / `ctrl+insert` copy, `ctrl+v` / `ctrl+shift+v` /
`shift+insert` paste (text, file lists and clipboard images), `ctrl++` / `ctrl+-` zoom (`ctrl+0`
resets to the configured font size), drag to
select, drop files or paste a file list/clipboard image: local sessions insert quoted paths (a
pasted image as a temporary PNG), remote SSH sessions upload. `keys.bind.copy-mode` overrides the
copy-mode entry binding.

## Configuration

One strict TOML file; no file means all defaults apply. sodium never writes it.

| OS | Path |
|---|---|
| Windows | `%APPDATA%\sodium\config.toml` |
| Linux | `$XDG_CONFIG_HOME/sodium/config.toml`, else `~/.config/sodium/config.toml` |
| macOS | `~/Library/Application Support/sodium/config.toml` |

Start from the annotated [examples/config.toml](examples/config.toml):

```toml
[font]
family = "CaskaydiaCove NFM"   # installed GDI family name on Windows
size = 10.0

[colors]
foreground = "#e0def4"
background = "#191724"
cursor = "#524f67"
selection = "#403d52"
unfocused_dim = 0.45
# palette = ["#26233a", "#eb6f92", …]  # 16 entries

[background]
opacity = 1.0

[chrome]
enabled = true
padding = 8        # native client inner padding (px, all sides); TUI ignores it
# padding_top = 0  # optional per-side overrides: padding_top/right/bottom/left (px, 0..=256)

[tabs]
position = "top"   # "top" or "bottom"

[keys]
leader = "ctrl+space"

[keys.bind]
new-tab = "leader c"
new-pane = "leader %"
close-tab = "leader &"
close-pane = "leader x"
focus-left = "leader h"
focus-right = "leader l"
focus-up = "leader k"
focus-down = "leader j"

[status]
left = "#{session} #{user}@#{host}"
right = "#{git_branch}#{git_dirty} #{cwd}"

[upload]
remote_dir = "/tmp/sodium-uploads"
max_mb = 20

[lua]
enabled = true
```

- **Strict validation:** unknown keys, wrong types, out-of-range values or bad chords print
  `config error: <detail>` and exit `2` before anything runs.
- **Hot reload:** `leader :` then `reload-config` (or `sodium command <session> reload-config`)
  applies daemon settings (shell, status, uploads, Lua) and attached clients' settings (keys,
  colours, opacity, font, chrome, padding, tab-bar edge) live. Invalid edits fail the reload and
  keep the old settings.
- **Lua next to the config:** optional `init.lua` (`sodium.set`, `sodium.command`,
  `sodium.widget`) and `plugins/*.lua`; disable with `[lua] enabled = false`.
- **Status tokens:** `session`, `tab`, `tab_index`, `tab_title`, `user`, `host`, `cwd`,
  `git_branch`, `git_status`, `git_dirty`, `widget:<name>`. Tab titles are capped by
  `tabs.max_title_width` (default 24 cells, including `...`).

Full schema, token reference and Lua API: [Configuration](docs/operations.md#configuration).

## Headless control

Sessions, tabs, panes and commands without a window, TUI or TTY:

```sh
sodium --help
sodium session list
sodium session new work
sodium tab new work
sodium pane run work -- 'git status'
sodium pane capture work --lines 20
sodium pane zoom work
sodium pane resize work left 5
sodium pane swap work up
sodium pane new-floating work
sodium command work 'rename-tab build logs'
sodium command work reload-config
sodium session kill work
```

Plain text/TSV stdout, errors on stderr, exit codes `0` success, `1` runtime/target failure, `2`
usage/config error. Full command list: [Headless control CLI](docs/operations.md#headless-control-cli).

## Remote SSH

sodium runs on the remote host too; the local side only needs `ssh`:

```sh
sodium --ssh me@box                    # attach the remote default session
sodium --ssh me@box session list       # any headless command works remotely
sodium --ssh me@box --gui              # native local window, remote daemon
```

Drops and pasted files upload through the daemon to `upload.remote_dir`; credentials never leave
`ssh`. See [Remote SSH transport](docs/operations.md#remote-ssh-transport).

## Architecture

```mermaid
flowchart LR
    TUI["TUI client<br/>sodium-tui"]:::client
    GUI["Native Windows client<br/>sodium-gui"]:::client
    CLI["Headless CLI<br/>sodium-cli"]:::client
    Transport["Transport<br/>Unix socket · Named pipe · SSH bridge"]:::wire
    Daemon["Daemon · sodium-core<br/>sessions · BSP layout · compositor · status · Lua · uploads"]:::core
    PTY["PTY / ConPTY shells"]:::os
    Ghostty["Pinned libghostty-vt<br/>sodium-ghostty-sys"]:::vt
    Proto["Wire protocol<br/>sodium-proto"]:::proto

    TUI --> Transport
    GUI --> Transport
    CLI --> Transport
    Transport --> Daemon
    Daemon --> PTY
    Daemon --> Ghostty
    Proto -.-> TUI
    Proto -.-> GUI
    Proto -.-> CLI
    Proto -.-> Daemon

    classDef client fill:#1f1d2e,stroke:#ebbcba,color:#e0def4
    classDef wire fill:#26233a,stroke:#6e6a86,color:#908caa
    classDef core fill:#191724,stroke:#c4a7e7,color:#e0def4
    classDef os fill:#26233a,stroke:#31748f,color:#9ccfd8
    classDef vt fill:#191724,stroke:#9ccfd8,color:#e0def4
    classDef proto fill:#191724,stroke:#f6c177,color:#f6c177
```

| Crate | Owns |
|---|---|
| `crates/sodium-ghostty-sys` | Pinned libghostty-vt build/link, generated bindings, safe terminal wrapper, Kitty PNG decode callback. |
| `crates/sodium-proto` | Std-only wire types, cell/style/color model, frame codec, commands and control actions. |
| `crates/sodium-core` | Config (TOML + Lua), shell resolution, PTY/ConPTY, sessions, BSP layout, tabs, status row, command dispatcher, compositor, keymap, graphics store, uploads, coalescing server, transports. |
| `crates/sodium-tui` | Host-terminal raw-mode client: ANSI renderer, input decoder, pane-clipped Kitty forwarding, terminal restore guard. |
| `crates/sodium-gui` | Native Windows window: Win32/GDI renderer, RGBA image compositing, selection/copy, clipboard/drop uploads, title-bar icon. |
| `crates/sodium-cli` | Binaries `sodium` and `sodiumd`: argument parsing, config-first startup, daemon auto-start, SSH stdio bridge, GUI/TUI selection, headless control. |

### Design principles

- **Small, capable surface.** Features must justify their screen space and complexity.
- **No agentic features.** sodium is a terminal multiplexer, not an agent platform.
- **No resurrect.** Once the owning daemon exits, the processes are gone; attaching starts fresh.
- **Local config stays local.** Daemon-owned settings reload on the daemon host; client-owned
  appearance and keys reload in each attached client.
- **Real verification.** The gate runs `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`,
  workspace tests and spec checks ([docs/development.md](docs/development.md)).

## Platform support

| Platform | Status |
|---|---|
| **Windows** | Daemon, headless CLI, TUI and native Win32 client (GDI rendering, Kitty compositing, selection/copy, drop/paste uploads, title-bar icon, per-side padding). |
| **Linux** | Daemon, headless CLI, TUI and native GTK4 client (`sodium --gui`, GTK 4.10+; plain title bar, Pango rendering, Kitty compositing, selection/copy, clipboard and file-drop uploads). Build needs `libgtk-4-dev`/`gtk4-devel` and `pkg-config`. |
| **macOS** | Daemon, CLI and TUI build; AppKit native client is a later milestone. |

## Documentation

- **[docs/operations.md](docs/operations.md)** — running, full configuration schema, keybindings, Lua, headless CLI, SSH, uploads, smoke tests.
- **[docs/design-notes.md](docs/design-notes.md)** — why shipped behavior is the way it is.
- **[docs/development.md](docs/development.md)** — toolchain, verification gate, versioning, git workflow.
- **[examples/config.toml](examples/config.toml)** — annotated starter configuration.
- **[specs/sodium/](specs/sodium/)** — requirements, design and task ledger.
- **[AGENTS.md](AGENTS.md)** — repository rules, workspace map and closed-loop workflow.

## License

sodium is open source under the MIT License; see **[LICENSE](LICENSE)**.
Third-party notices, including the bundled libghostty-vt/Ghostty license, are in
**[THIRD_PARTY_NOTICES.txt](THIRD_PARTY_NOTICES.txt)**.

<div align="center">
  <sub>Built with Rust, Zig and pinned libghostty-vt. Rosé Pine palette by design.</sub>
</div>
