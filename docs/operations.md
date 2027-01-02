# Operations

How the running system is installed, released, rolled back and recovered. Facts that can go stale
carry the date they were recorded. Read this page before anything that deletes files, changes a
database, or touches production.

## Layout

- Root `Cargo.toml` is a virtual workspace with six crates under `crates/`:
  `sodium-ghostty-sys`, `sodium-proto`, `sodium-core`, `sodium-tui`, `sodium-gui`,
  `sodium-cli`. All are version `0.11.0`.
- Binaries: `sodium` (`crates/sodium-cli/src/main.rs`), `sodium-gui`
  (`crates/sodium-cli/src/bin/sodium_gui.rs`) and `sodiumd`
  (`crates/sodium-cli/src/bin/sodiumd.rs`). Build output is `target/` (ignored):
  `target/debug/...` and `target/release/sodium` / `target/release/sodium-gui` /
  `target/release/sodiumd` (`.exe` on Windows).
- `crates/sodium-ghostty-sys/vendor/ghostty` is the pinned Ghostty submodule used to build
  libghostty-vt (see **Prerequisites**).
- Runtime state lives in the session host's memory only. There are no databases, session files,
  logs or caches. The loop's only local state is untracked `.agents/live/` (claims) and
  uncommitted `.env` (memory config); `target/` is safe to delete (`cargo clean`).

## Platform status and prerequisites

|Platform|Status|Prerequisites / notes|
|---|---|---|
|Windows|Supported: daemon, TUI, headless CLI, native Windows client|Rust 1.99 toolchain, Zig 0.17.0 (pinned, see below), Git with `git submodule update --init --recursive`. The native client uses built-in Win32/GDI APIs through the `windows` crate; no extra GUI toolkit. `ssh.exe` on `PATH` for `--ssh`.|
|Linux|Supported: daemon, TUI, headless CLI, native GTK4 client (`sodium --gui`)|Rust 1.99, Zig 0.17.0, git submodule, `ssh` on `PATH`, GTK 4.10+ development packages (`libgtk-4-dev` and `pkg-config` on Debian/Ubuntu, `gtk4-devel` on Fedora). Without a display or on GTK init failure, attach falls back to TUI.|
|macOS|Later milestone for the native client|`sodium-gui` reports unavailable, so attach uses TUI. The AppKit `NSWindow` bridge (`swiftc` from `build.rs`) lands with the macOS native client.|

- **libghostty-vt** is mandatory, built from the vendored Ghostty `v1.4.0` commit
  `83fb95624b0439ee660c2679b43b38c8b63769cd` with Zig `0.17.0`; the pin lives in
  `crates/sodium-ghostty-sys/LIBGHOSTTY_PIN`. Missing submodule, wrong Zig version or a failed
  build fails the workspace build; there is no fallback engine. Set `ZIG=<path>` if Zig is not
  named `zig` on `PATH`.
- **SSH** uses the user's own `ssh` binary on `PATH`; `sodium` never stores or handles
  credentials. Access control is the OS user on the local socket/named pipe and SSH
  authentication remotely.
- **Bun 1.4** and **Inno Setup 6** are needed for the loop scripts/tests and Windows packaging
  (`bun run build`), not to install or run `sodium`. Install Inno Setup with
  `winget install -e --id JRSoftware.InnoSetup`; the build script also checks
  `%LOCALAPPDATA%\Programs\Inno Setup 6\ISCC.exe`, Program Files and `PATH`.

## Building and deploying

A release is built from the exact commit. On Windows, `bun run build` builds the release binaries,
compiles the Inno Setup installer and packages a portable ZIP; Linux and macOS release the raw
binaries. `bun run build` needs Bun 1.4, Inno Setup 6 and the Windows built-in `tar.exe`; end users
need none of them.

1. Run `bash scripts/check_gate.sh` on the exact commit being deployed; expected final line:
   `all checks passed`.
2. Ensure the submodule is initialized. On Windows run `bun run build` (with `ZIG=<path>` if
   needed); it runs `cargo build --release`, then writes:
   - `dist\sodium-<version>-windows-x86_64-setup.exe` using `windows\sodium.iss`
   - `dist\sodium-<version>-windows-x86_64-portable.zip`
3. Smoke-test using **Smoke tests** below.

Versioning is `0.11.0` across the workspace crates and lives in each crate's `Cargo.toml`.
Minor bumps for new features, patch for fixes, bug fixes, refactors and compatibility additions;
major is human-only.

### Windows install and uninstall

The release produces two artifacts under `dist\`:

- `sodium-<version>-windows-x86_64-setup.exe` — standalone Inno Setup installer and uninstaller.
  It requires no Bun, Node or PowerShell on the target machine.
- `sodium-<version>-windows-x86_64-portable.zip` — contains `sodium.exe`, `sodium-gui.exe`,
  `sodiumd.exe`, `conpty.dll`, `OpenConsole.exe`, `sodium.ico`, `README.txt`, `VERSION`, `LICENSE`
  and `THIRD_PARTY_NOTICES.txt` in one folder. `conpty.dll` + `OpenConsole.exe` are the bundled
  Windows Terminal ConPTY pair; the Windows inbox ConPTY strips Kitty graphics APC sequences, so
  the daemon copies this pair beside the staged session host.
- All Windows executables carry `VERSIONINFO` resources (product/file version, description,
  company, copyright, original filename, repository URL); the setup EXE carries the same
  version and copyright metadata and displays the MIT license page before installation.

Installer behavior:

- **Install:** run the setup EXE (no administrator rights). It installs to
  `%LOCALAPPDATA%\Programs\sodium`, adds that directory to the current user's `PATH` once
  (preserving existing raw entries), creates
  `%APPDATA%\Microsoft\Windows\Start Menu\Programs\sodium.lnk` targeting `sodium-gui.exe` with
  `sodium.ico` and working directory `%USERPROFILE%`, registers an uninstall entry in Settings >
  Apps, and broadcasts the environment change. Inno Setup prompts to close running sodium client
  files before replacing them; the running session host and an older daemon stay untouched.
- **Update:** run the new setup EXE while sessions are running. The same AppId updates the
  existing per-user install without duplicating the `PATH` entry or shortcut. Inno Setup prompts
  to close running client windows (`sodium.exe`, `sodium-gui.exe`) to replace them, but the
  installed daemon is versioned (`sodiumd-<version>.exe`) and the running session host is a
  separate process, so active sessions, panes and processes survive. Reopened clients connect to
  the existing session host; a new daemon version starts once the old daemon/session host exits.
- **Uninstall:** use Settings > Apps > sodium. The uninstaller removes the install directory,
  shortcut, `PATH` entry and uninstall registration. Config and local Lua files in
  `%APPDATA%\sodium` are kept; delete that folder manually for a full cleanup.
- **Portable:** unzip and run `sodium-gui.exe` or `sodium.exe` from the extracted folder. It does
  not modify `PATH`, Start Menu or Settings > Apps; config still lives in `%APPDATA%\sodium`.
 - **Launch:** Start Menu `sodium` or `sodium-gui` opens the native window; in a terminal use
  `sodium` (TUI) or `sodium --gui`. A launched daemon inherits the launch directory, except when
  started from its own program directory (Start Menu shortcut or portable EXE launch), where it
  starts in the user's home directory instead.

## Running

### `sodiumd` and `sodium`

|Command|What it does|
|---|---|
|`sodiumd`|Run the public daemon frontend in the foreground. Loads and validates config, binds the public endpoint, proxies each client connection to the private session host (`--host` runs that host and is internal), and exits when the session host exits (removing its public socket). Takes no arguments. Invalid config prints `config error: <detail>` to stderr and exits 2; non-empty arguments (except the internal `--host`) print a usage error and exit 2. A missing configured shell logs `warning: configured shell '<value>' not found; using '<path>'` to daemon stderr.|
|`sodium [attach] [--tui\|--gui] [--ssh <target>] [<session>]`|Attach to `<session>` (default `default`), creating it if absent. Inside a pane of the current native GUI it switches that GUI in place (returning to the previous session on detach/exit); in any other interactive terminal it defaults to TUI; launched without an existing terminal (Explorer/shortcut) or with `--gui` it opens the native GUI (Win32 on Windows, GTK4 on Linux). `--tui` forces TUI (nested inside a sodium pane); `--gui` forces the native GUI. `-h`/`--help` prints CLI help and exits 0 without contacting a daemon. Config is loaded before parsing/spawning anything (help is the exception). Exit codes: `0` success, `1` runtime/target failure, `2` usage/config error.|
|`sodium-gui [--ssh <target>] [<session>]`|Windows GUI-subsystem entry point for the native client; used by the Start Menu/Explorer shortcut. Forces `--gui` and accepts `--ssh` and a session name; `--tui` is a usage error. Launching it creates no console window. The console `sodium` binary remains available for CLI/TUI work and `sodium --gui`.|
|`sodium bridge`|Internal hidden subcommand used as the remote side of `ssh -T <target> sodium bridge`: ensures the local daemon is running and copies stdin/stdout to/from the daemon socket byte-for-byte. Takes no arguments.|

`sodium` and `sodium-gui` auto-start `sodiumd` when no local listener can be connected (attach
and headless control both do this). The auto-starter runs the sibling `sodiumd` binary, or a
versioned `sodiumd-<version>` installed next to it, waits up to 5 seconds retrying the
connection, and prints `daemon did not start: <detail>` on failure. A missing config file is not
an error: all defaults apply. On Windows the daemon is started without a console window, so
closing a client window or its terminal does not stop the daemon or its sessions; the daemon's
ConPTY children retain normal Ctrl+C handling. The public frontend copies itself to a
content-addressed per-user runtime cache (`%TEMP%\sodium-hosts\<hash>\sodium-host.exe` on
Windows, `$XDG_RUNTIME_DIR/sodium/hosts` or `/tmp/sodium-<uid>/hosts` on Unix) and starts that as
the private session host (`--host`). On Windows it also copies the bundled `conpty.dll` and
`OpenConsole.exe` from its own directory beside the staged host so `portable-pty` loads the
APC-capable ConPTY (Kitty graphics from pane apps reach the terminal engine). Auto-started frontends exit after their last client disconnects, while
the session host keeps sessions alive for the next client; a manually launched `sodiumd` stays
in the foreground until the session host exits.

Local endpoint:

- Unix: `$XDG_RUNTIME_DIR/sodium/daemon.sock`, else `/tmp/sodium-<uid>/daemon.sock`, directory
  mode `0700`, socket mode `0600`.
- Windows: named pipe `\\.\pipe\sodium-<user>` with a DACL granting only the current user.

### Client mode and session switching

- **Launch mode:** from an existing terminal outside sodium, `sodium [attach]` defaults to TUI on
  every OS (including Windows). `--gui` forces the native GUI; launching without an
  existing terminal (Explorer/shortcut) also opens the native GUI. `--tui` and `--gui` are mutually
  exclusive. On Windows, desktop shortcuts launch `sodium-gui.exe`, a GUI-subsystem binary, so no
  console window is created at all; `sodium --gui` remains the entry point from a terminal.
- **Inside a native GUI:** every pane shell receives `SODIUM=1`, `SODIUM_SESSION=<session>`,
  `SODIUM_PANE=<pane-id>` and `KITTY_WINDOW_ID=<daemon-pid<<32|pane-id>`, with launcher
  `TERM_PROGRAM`/`TERM_PROGRAM_VERSION` removed so Kitty-graphics clients detect image support
  through `KITTY_WINDOW_ID`. Running `sodium [attach] [--ssh <target>] [<session>]` in that pane
  from the same machine sends a local switch request to the GUI attached to `SODIUM_SESSION`;
  the GUI attaches the target session in the same window and the command exits immediately. If
  the target is the current session the command is a successful no-op; if it is busy or fails,
  the error goes to the pane and the current GUI attachment is untouched. `--tui` inside a pane
  starts a nested TUI client instead; `--gui` opens a new GUI window.
- **Return stack:** switching pushes the previous connection spec. Detaching (`ctrl+b d`) or the
  target session ending/exiting/connection closing reattaches the previous session in the same
  window; closing the window exits the GUI and does not return.
- **Local IPC:** the native GUI listens on a per-session user-local endpoint
  (`\\.\pipe\sodium-gui-<user>-<session>` on Windows, `<runtime-dir>/gui-<session>.sock` on Unix)
  only while attached to a local session; requests carry the optional SSH target and session name.
  Environment-based detection is intentional; terminals launched from inside a sodium pane
  inherit the markers.

### Remote SSH transport

`--ssh <target>` (also `--ssh=<target>`) works for attach and every headless control command. The
client spawns `ssh -T <target> sodium bridge`; the remote daemon runs on the remote host and is
auto-started by the remote `sodium bridge`. The handshake completes before the client enters raw
mode or opens a window, so SSH password/passphrase prompts stay usable. From any other terminal
the default is TUI; `--gui` opens the native GUI locally on Windows. When run inside the current
native GUI pane, the GUI itself opens the SSH bridge and switches to the remote session in the
same window (returning to the previous session on detach/exit). A failed spawn prints `ssh
connection failed: <detail>` and exits non-zero; a lost connection prints `connection lost:
<detail>`, restores the TUI/terminal or closes the GUI, and leaves the remote session running.

On Windows, local connects retry `ERROR_PIPE_BUSY` briefly while the daemon creates its next
named-pipe listener instance. This covers `sodium bridge`'s two consecutive connects (probe then
bridge) and clients starting together.

`--ssh` may appear before or after the subcommand (it is extracted globally before `--`); giving
it twice or without a target is a usage error. Issuing the remote command requires `sodium` on
the remote host's login `PATH`.

## Configuration

TOML file, loaded and strictly validated by both binaries before any client or session starts.
Unknown keys or tables anywhere, wrong types, out-of-range values and invalid key bindings print
`config error: <detail>` to stderr and exit 2 without starting anything.

|OS|Path|
|---|---|
|Linux|`$XDG_CONFIG_HOME/sodium/config.toml`, else `$HOME/.config/sodium/config.toml`|
|macOS|`$HOME/Library/Application Support/sodium/config.toml`|
|Windows|`%APPDATA%\sodium\config.toml`|

With no file, all defaults apply. Optional `init.lua` and `plugins/*.lua` live next to
`config.toml`; see **Lua configuration and plugins** below. Remote ownership: the client's local
config owns - `chrome.enabled`, `chrome.padding`, `chrome.padding_*`, `font.*`, `colors.*` (including `colors.unfocused_dim`),
`background.opacity`, `tabs.position` and `keys.*`; `tabs.position` is sent in the protocol
handshake and applied session-wide (last reporter wins), so every viewer of a session shows the
tabs row in the same place. The daemon host's config owns `shell`, `status.*`, `tabs.format`, `tabs.current_format`,
`panes.*`, `upload.remote_dir`, `upload.max_mb` and the Lua plugin host (`lua.*`, `plugins/*.lua`); for remote uploads the
daemon's `upload.max_mb` is authoritative. Config-level Lua overrides run in both clients and
daemon, so a local `init.lua` can adjust local appearance/keybindings over SSH.

`reload-config` (aliases `reload`, `source-file`) hot-reloads configuration without restarting:
run it from the command prompt (`leader :`) or as `sodium command <session> reload-config`. The
daemon re-reads its config file, rebuilds status templates and the Lua plugin host, and applies
`shell` (new panes), `upload.*` (next uploads and attachments), `colors.unfocused_dim`, `panes.*`,
`status.*`, `tabs.format` and `tabs.current_format` to live sessions, then tells every attached
viewer to reload its local config. Clients
re-read their own config and apply `keys.*`, `tabs.position`, `chrome.enabled`, `chrome.padding`, `chrome.padding_*`, `font.*`,
`colors.*` and `background.opacity` live; a viewer that reports a changed `tabs.position` updates
the session so every viewer redraws with the tabs row in that position, and the TUI applies
`keys.*` and `tabs.position`. Invalid
config or Lua in the daemon fails the command with the error and leaves every running setting
unchanged; an invalid client config shows the error and keeps the previous client config.

### Schema

|Key|Type|Default|Validation / behaviour|
|---|---|---|---|
|`chrome.enabled`|bool|`true`|`false` hides the native title bar, border and window controls.|
|`chrome.padding`|integer|`0`|`0..=256`; native client inner padding in pixels on all four sides of the rendered grid, painted with `colors.background`. Only the native GUI is affected; the TUI ignores it. Reloaded live by `reload-config`.|
|`chrome.padding_top`|integer|inherits `chrome.padding`|`0..=256`; overrides the top side of `chrome.padding`; same native-client-only, background-painted and live-reload behaviour.|
|`chrome.padding_right`|integer|inherits `chrome.padding`|`0..=256`; overrides the right side of `chrome.padding`; same native-client-only, background-painted and live-reload behaviour.|
|`chrome.padding_bottom`|integer|inherits `chrome.padding`|`0..=256`; overrides the bottom side of `chrome.padding`; same native-client-only, background-painted and live-reload behaviour.|
|`chrome.padding_left`|integer|inherits `chrome.padding`|`0..=256`; overrides the left side of `chrome.padding`; same native-client-only, background-painted and live-reload behaviour.|
|`font.family`|string|`"monospace"`|non-empty; native renderer font family. On Windows the generic `monospace` alias resolves to an installed fixed-pitch family (Cascadia Mono, Consolas, Lucida Console, Courier New); an explicit family is tried first. Use the installed GDI family name; Nerd Fonts often install abbreviated (for example `CaskaydiaCove NFM`, not `CaskaydiaCove Nerd Font Mono`).|
|`font.size`|float|`13.0`|finite, `> 0.0`; points.|
|`font.fallback`|array of strings|`[]`|each non-empty; platform fallback used after this list.|
|`colors.palette`|array of 16 strings|built-in ANSI palette|exactly 16 `#rrggbb` (case-insensitive). Built-in: `#000000`, `#cd3131`, `#0dbc79`, `#e5e510`, `#2472c8`, `#bc3fbc`, `#11a8cd`, `#e5e5e5`, `#666666`, `#f14c4c`, `#23d18b`, `#f5f543`, `#3b8eea`, `#d670d6`, `#29b8db`, `#ffffff`.|
|`colors.foreground`|string|`"#e5e5e5"`|`#rrggbb`.|
|`colors.background`|string|`"#000000"`|`#rrggbb`.|
|`colors.cursor`|string|`"#ffffff"`|`#rrggbb`.|
|`colors.selection`|string|`"#44475a"`|`#rrggbb`; selection highlight for native drag and copy mode.|
|`colors.unfocused_dim`|float|`0.45`|finite, `0.0..=1.0`; `0.0` disables unfocused-pane dimming, `1.0` blends fully to `colors.background`. Daemon marks unfocused pane cells with DIM; native blends colors, TUI forwards SGR 2.|
|`background.opacity`|float|`1.0`|finite, `0.0..=1.0`; `0.0` fully transparent, `1.0` opaque.|
|`tabs.position`|string|`"top"`|`top` or `bottom`.|
|`tabs.format`|string (optional)|absent|tmux-like styled format for inactive tabs (`#{index}`, `#{title}`, tokens/filters/directives); ≤1024 chars, no controls. When either format is set, tabs use the templates instead of legacy `N:title` labels. Daemon-owned, live via `reload-config`.|
|`tabs.current_format`|string (optional)|absent|tmux-like styled format for the active tab; same validation; falls back to `tabs.format` if only one is set.|
|`tabs.max_title_width`|integer|`24`|`4..=128` cells; bounds `#{title}`/`#{tab_title}` output (after `\|headN`/`\|tailN`) and legacy `N:title` title text; longer titles keep the leading width-3 characters plus `...`, with `...` counted in the limit. Daemon-owned, live via `reload-config`.|
|`panes.border_lines`|string|`"single"`|`single` or `double`; box-drawing style for tiled dividers and the floating-pane border. Daemon-owned, live via `reload-config`.|
|`panes.active_border_color`|string (optional)|absent|`#rrggbb`; foreground colour for border cells adjacent to the focused pane (and the floating border while focused); absent keeps the default foreground. Daemon-owned, live via `reload-config`.|
|`upload.remote_dir`|string|`"/tmp/sodium-uploads"`|non-empty, no NUL, absolute POSIX (`/…`) or Windows (`C:\…`, `\\…`) path.|
|`upload.max_mb`|integer|`20`|`1..=4096`; larger uploads fail with `upload too large`.|
|`shell`|string (optional)|absent|non-empty, no NUL; path or command name. Existence is not a config error; resolution happens at terminal start.|
|`keys.leader`|string chord|`"ctrl+b"`|direct-chord grammar; must include `ctrl` or `alt`, or be `f1`–`f12`.|
|`keys.bind.<action>`|string|defaults below|direct-chord grammar or `leader <key>`; known action; no duplicate sequences; direct chord cannot equal the leader. Leader second key may be one plain key token or a modified chord (for example `leader :`, `leader ctrl+left`).|
|`status.left`|string|`""`|single-line status text at the row's left edge; `#{token}` placeholders and `#[fg=#rrggbb]`/`#[fg=default]` directives; max 1024 chars, no control characters.|
|`status.right`|string|`""`|single-line status text right-aligned on the same row; same tokens/filters/directives and validation as `status.left`.|
|`lua.enabled`|bool|`true`|`false` disables `init.lua` config overrides and daemon plugin loading.|
|`lua.init`|string (optional)|absent|relative to the config directory or absolute; when set the file must exist. When absent, `init.lua` next to `config.toml` is loaded if present.|
|`lua.plugins_dir`|string (optional)|absent|relative to the config directory or absolute directory of `*.lua` files loaded sorted into the daemon Lua host. When absent, `plugins/` next to `config.toml` is loaded if present; an explicit missing directory is a config/startup error.|

### Shell resolution

A configured `shell` containing `/` or `\` is checked as a file path (executable bit on Unix;
existing file with PATHEXT resolution on Windows). A bare name is searched on `PATH` (PATHEXT on
Windows). If it resolves, it is used. If absent or unresolvable, fallback order:

|OS|Fallback order|
|---|---|
|Unix|`$SHELL` if executable, then `sh`, `bash`, `zsh`, `fish` on `PATH`, then `/bin/sh` if executable.|
|Windows|`pwsh.exe`, `powershell.exe`, then `cmd.exe` on `PATH` (PATHEXT), then `%COMSPEC%`, then `%SystemRoot%\System32\cmd.exe`.|

A configured shell that falls back logs `warning: configured shell '<value>' not found; using
'<path>'` on daemon stderr and new terminals start normally. If no candidate exists, terminal
start fails with `no usable shell found` and the session/tabs are unchanged. Shells start with no
arguments, except `pwsh`/`powershell`, which sodium launches with `-NoExit -Command` to wrap the
prompt and emit OSC 9;9 for its current filesystem location: PowerShell's `Set-Location` does not
update the OS process cwd. A session's first pane starts in the daemon's current directory;
splits, floating panes and new tabs start in the focused pane's directory. A shell OSC 7/OSC 9;9
cwd wins when it differs from the shell's OS process cwd (the shell moved with `cd`/`Set-Location`);
otherwise the deepest live descendant process cwd on Windows (a foreground app), else the OSC or
live shell cwd, else the pane's starting directory. An unknown or gone directory falls back to the
daemon's current directory. When the daemon is started from its own program directory
(the installed Start Menu shortcut or a portable EXE launch), it starts in the user's home
directory rather than the program directory; terminal launches keep that terminal's directory.
The daemon always sets `TERM=xterm-256color` and
`COLORTERM=truecolor` and removes `NO_COLOR` for panes, so the launcher environment of the
daemon cannot suppress color inside them.

### Keybindings

Kinds are client-side (`sodium-core::keymap`), so local bindings work over SSH. Default leader
`ctrl+b`, default actions:

|Action|Default|
|---|---|
|`new-tab`|`leader c`|
|`new-pane`|`leader s`|
|`next-tab`|`leader n`|
|`prev-tab`|`leader p`|
|`select-tab-1` … `select-tab-9`|`leader 1` … `leader 9`|
|`close-tab`|`leader x`|
|`next-pane`|`leader o`|
|`focus-left`, `focus-right`, `focus-up`, `focus-down`|unbound| 
|`resize-left-1`, `resize-right-1`, `resize-up-1`, `resize-down-1`|`leader ctrl+left`, `leader ctrl+right`, `leader ctrl+up`, `leader ctrl+down`|
|`resize-left-5`, `resize-right-5`, `resize-up-5`, `resize-down-5`|`leader alt+left`, `leader alt+right`, `leader alt+up`, `leader alt+down`|
|`swap-pane-up`, `swap-pane-down`|`leader {`, `leader }`|
|`close-pane`|`leader k`|
|`zoom-pane`|`leader z`|
|`new-floating-pane`|`leader f`|
|`detach`|`leader d`|
|`command-prompt`|`leader :`|
|`copy-mode`|`leader [`|
|`scroll-up`, `scroll-down`|`leader ctrl+u`, `leader ctrl+d`|
|`scroll-top`, `scroll-bottom`|`leader g`, `leader G`|

Overriding `keys.bind.<action>` replaces only that action; missing actions keep their defaults.
Reduced chord grammar:

- A chord is `[modifier+]…key`. Modifiers and named keys are case-insensitive, and a single
  letter/digit key is matched without case except that an uppercase single ASCII letter leader
  second key means `shift` plus that letter (`leader G` = `leader shift+g`). Modifiers are
  `ctrl`, `alt`, `shift` only. The key is an ASCII letter/digit or a named key: `enter`, `tab`,
  `backspace`, `escape`, `space`, `up`, `down`, `left`, `right`, `home`, `end`, `pageup`,
  `pagedown`, `insert`, `delete`, `f1`–`f12`.
- A direct chord must include `ctrl` or `alt`, be a function key, or be `shift` plus a navigation
  key (`up`, `down`, `left`, `right`, `home`, `end`, `pageup`, `pagedown`, `insert`, `delete`);
  `shift` alone with a letter/digit/text key is rejected. No `super` modifier and no direct
  punctuation chords exist.
- A leader binding is the literal token `leader` followed by one key token: either one plain
  key with no modifiers (including one printable punctuation character, for example `:` for
  `command-prompt` or `{`/`}` for tmux swap-pane) or a full modified chord such as
  `leader ctrl+left` or `leader alt+down` (resize-pane by 1 or 5 cells).
- Validation rejects unknown actions, malformed chords, bare printable direct chords, bad
  `leader` bindings, duplicate direct chords, duplicate leader sequences, any direct chord equal
  to the leader, and any leader binding when the leader itself is invalid.

State machine: normal state forwards unmatched input unchanged to the active terminal. The
leader chord enters waiting; the next bound second chord (plain key or modified chord) performs
that action (or opens the local command prompt for `command-prompt`), the leader chord itself
sends one literal leader input and
returns to normal, and any other key is discarded and returns to normal. After a resize action,
same-chord keydowns keep resending that resize (held-key repeat) without the leader; any different
chord exits repeat mode and is processed normally, and non-resize actions do not latch. Bracketed
paste bypasses the keymap entirely. Native GUI receives full chords
from platform key events; TUI decodes the byte stream (control bytes, `ESC` prefix as alt, common
CSI/SS3 keys, F-keys, UTF-8 printable text, bracketed paste). Chords the host terminal intercepts
or encodes ambiguously (for example `ctrl+shift+t`) simply never match a different binding — the
full chord set is native-GUI only.

Tab actions and pane/tab commands from a viewer act on that viewer's own active tab; they do not
switch another viewer's tab.

A keybinding command that cannot apply (for example `new-pane` with no room, or a tile-only action
while a floating pane is focused) leaves the layout and session unchanged, shows the error as a
temporary status-row notice, and keeps the client attached. Only session end or protocol failures
disconnect the viewer.

## Command prompt

`command-prompt` (default `ctrl+b` then `:`) opens a one-line prompt on the status row (`:` prefix,
reverse video, block cursor). Typing inserts text; Backspace deletes; Enter submits; Escape or
Ctrl+C cancels. Empty input closes the prompt without sending anything. The native client and TUI
both send `Message::CommandLine` and render the daemon's `CommandResult` as a temporary status-row
notice when non-empty (errors do not disconnect). A prompt `detach`/`detach-client` sends the detach
result and returns/closes the client like `leader d`.

Prompt and keybinding commands act on the requesting viewer's active tab and its focused pane;
`sodium command` and headless control act on the session's default active tab (the tab new viewers
start on). Supported commands (arguments are whitespace-separated with single/double quotes and
backslash escapes):

|Command|Effect|
|---|---|
|`rename-session <name>`|Rename the current session; validates the session name; attached clients stay connected and the GUI updates its local switch endpoint.|
|`rename-tab [index] <title>` / `rename-window`|Set a tab title (1-based optional index, default the requester's active tab or the session default for headless control; title ≤ 64 chars, no control characters). Labels render as `index:title`.|
|`new-tab` / `new-window`|Create a tab and activate it for the requesting viewer (also making it the session default for new viewers/headless control).|
|`new-pane` / `split-window`|Split the focused pane using the BSP auto-placement rule.|
|`new-floating-pane`|Create and focus a centered floating pane above the current tab's tiles.|
|`resize-pane -L|-R|-U|-D [cells]`|Resize the focused tiled pane's nearest border one cell (default) or `1..=1000` cells in that direction; no-op at an edge/minimum. `resize-pane -Z` toggles zoom.|
|`swap-pane -U|-D`|Swap the focused tiled pane's layout position with the previous (`-U`) or next (`-D`) pane in layout order, wrapping; focus stays on the same pane.|
|`close-tab` / `kill-tab`, `close-pane` / `kill-pane`|Close the requester's active tab or focused pane (respecting the session-end rules); closing a shared tab remaps other viewers' indices.|
|`select-tab <index>` / `select-window`, `next-tab`, `prev-tab`|Change the requester's active tab (headless control changes the session default; existing viewers stay on their tabs).|
|`next-pane`, `select-pane <pane-id>`|Change focused pane.|
|`zoom-pane`|Toggle zoom on the focused pane, filling the content area or restoring the tiles.|
|`focus-left`, `focus-right`, `focus-up`, `focus-down`|Focus the adjacent pane in that spatial direction; no-op at an edge.|
|`detach` / `detach-client`|Detach the current client.|
|`reload-config` / `reload`, `source-file`|Reload the daemon config and tell attached clients to reload their local config (see **Configuration**).|
|`<plugin command> [args…]`|Invoke a command registered by a Lua plugin.|

## Status row and widgets

The existing single cell-rendered row doubles as a tmux-like status line: `status.left` is drawn
at the left edge, tabs follow it, and `status.right` is right-aligned. Status widgets refresh at
most every 500 ms, but tab selection, closing and renaming refresh each viewer's active-tab
indicator immediately. Without custom tab formats
each tab shows `N:title` using its automatic title or `rename-tab` title (falling back to the
ordinal alone) with the active tab reversed. When `tabs.format` or `tabs.current_format` is set,
inactive tabs use `tabs.format`, the active tab uses `tabs.current_format` (falling back to the
 other if one is unset), templates own all spacing (no implicit separator), and overflow still
 keeps the active tab visible. Titles are bounded by `tabs.max_title_width` (default 24 cells,
 including a trailing `...`) in `#{title}`/`#{tab_title}` and legacy `N:title` labels; explicit
 `#{title|headN}`/`#{title|tailN}` filters are bounded by the same limit.

Templates expand `#{token}` placeholders; unknown tokens expand to empty. Tokens accept
`|headN` (first N characters plus `...` when longer) and `|tailN` (when longer than N, `...`
plus the last N-3 characters) filters, e.g. `#{title|head5}` or `#{cwd|tail15}`. Inline
`#[fg=#rrggbb]` changes the foreground for following characters and `#[fg=default]` resets it;
malformed/unsupported directives are config errors:

|Token|Value|
|---|---|
|`#{session}`|Attached session name.|
|`#{tab}`, `#{tab_index}`, `#{tab_title}`|Active tab label (`index` or `index:title`), 1-based index, title; in tab formats `#{index}` and `#{title}` are per-tab aliases (`title` falls back to the index when empty).|
|`#{user}`, `#{host}`|`USERNAME`/`USER` (fallback `user`), `COMPUTERNAME`/`HOSTNAME` (fallback `host`).|
|`#{cwd}`|Focused pane's working directory: OSC 7 (`file://…`) or OSC 9;9 emitted by the shell wins, else the deepest live descendant process cwd on Windows (so an app launched after PowerShell `cd` reports that directory) or the live OS process cwd on Linux, else the pane's starting directory. Sodium wraps `pwsh`/`powershell` prompts to emit OSC 9;9 on every prompt because `Set-Location` does not update the OS cwd; other shells rely on their own OSC integration and OS cwd. Shows `-` when empty.|
|`#{git_branch}`|`git` branch in that cwd (`HEAD` when detached, `-` outside a repo).|
|`#{git_status}`|`clean`, `dirty`, or `-` outside a repo.|
|`#{git_dirty}`|`*` when dirty, else empty.|
|`#{widget:name}` / `#{lua:name}`|Return value of a Lua plugin widget; empty when missing or on runtime error (warning on daemon stderr).|

The daemon refreshes status at most twice per second (and on attach/command) so git is not run per
frame; git results are cached per cwd for one second. Status is composed on the daemon, so a
remote client sees the remote pane's user/cwd/git values.

Example `config.toml`:

```toml
[colors]
unfocused_dim = 0.5

[tabs]
max_title_width = 16
format = "#[fg=#31748f]  #[fg=#c4a7e7]#{index}#[fg=#6e6a86] #{title|head5}"
current_format = "#[fg=#31748f]  #[fg=#ea9a97]#[fg=#ebbcba] #{title}"

[status]
left = "#{session} #{user}@#{host}"
right = "#[fg=#eb6f92]#{user}#[fg=default] / #[fg=#f6c177]#{host} #{git_branch}#{git_dirty} #{git_status}"
```

## Lua configuration and plugins

Lua is embedded (Lua 5.4 via vendored `mlua`); no system Lua is required. `[lua] enabled = false`
disables all Lua loading.

- **Config overrides (`init.lua`):** loaded next to `config.toml` (or `[lua] init = "path"`) during
  config load in every process. It calls `sodium.set(path, value)` for any strict config key;
  dotted paths address nested tables, e.g. `sodium.set("font.size", 16)`,
  `sodium.set("status.right", "#{git_branch}#{git_dirty}")`,
  `sodium.set("keys.bind.new-tab", "leader t")`. After the script runs, the full table is
  re-parsed through the same strict validation, so unknown keys/bad values are config errors.
- **Plugins (`plugins/*.lua`):** loaded sorted into the daemon's Lua host (plus `init.lua` again
  for plugin registration). Available API:
  - `sodium.command(name, function(args, ctx) return "text" end)` registers a prompt/CLI command.
    `args` is a 1-based array; `ctx` has `session`, `tab`, `tab_index`, `tab_title`, `cwd`, `user`,
    `host`. Returned string/number/bool becomes the command result; nil is empty.
  - `sodium.widget(name, function(ctx) return "text" end)` registers a status widget referenced
    by `#{widget:name}` in `status.left`/`status.right`.
  - `sodium.log(message)` writes `[lua] <message>` to daemon stderr. `sodium.set` is a no-op in
    the daemon plugin pass (config overrides already ran during config load).
- Script load/syntax errors fail daemon startup with a `lua '<path>'` error (and config init
  errors exit 2 with `config error: lua ...`). Widget runtime errors warn and render empty; plugin
  command errors display in the prompt notice.
- Scripts are trusted local user code with Lua standard libraries; `package.path` includes each
  script's directory so `require` works for local modules.

Example `plugins/hello.lua`:

```lua
sodium.command("greet", function(args, ctx)
    return "hi " .. tostring(args[1] or "") .. " from " .. ctx.session
end)
sodium.widget("clock", function(ctx)
    return os.date("%H:%M")
end)
```

```toml
[status]
right = " #{widget:clock}"
```

## Headless control CLI

`sodium --help` / `sodium -h` prints the full CLI command list; putting `-h`/`--help` after a
command group (`sodium session --help`, `sodium tab --help`, `sodium pane --help`,
`sodium command --help`, `sodium attach --help`, `sodium bridge --help`) prints that group's
commands and options. Help writes plain text to stdout and exits 0 without starting or contacting
a daemon.

`sodium session ...`, `sodium tab ...` and `sodium pane ...` are short-lived control
connections: no window, no TUI, no raw mode, no TTY requirement, plain stdout/stderr. Any number
of control connections may run, including while viewers are attached, and they never count as
attached viewers. They auto-start the local daemon like attach; add `--ssh <target>` for a
remote daemon.

- Exit codes: `0` success; `1` target/daemon/protocol/runtime failure; `2` usage, config or
  invalid argument.
- Output is plain text/TSV, never JSON, colour or decoration. Errors go to stderr.
- Session names must match `[A-Za-z0-9][A-Za-z0-9._-]{0,63}` (1–64 chars); invalid names fail
  before any state change.
- Tabs are addressed by 1-based index. `--pane <pane-id>` targets a stable pane id; omitting it
  targets the focused pane of the session's default active tab. Attached viewers keep their own
  active tabs; headless `tab select`/`tab new` change the session default for new viewers and
  headless commands only.
- `pane run` takes exactly one `<command>` argument after `--` and appends CR (`\r`); `pane send`
  writes literal UTF-8 with no newline; `pane key` parses one key/chord (plain key allowed, or
  `ctrl`/`alt`/`shift` chord) and encodes it using terminal modes. All bypass the keymap.

|Command|Stdout / effect|
|---|---|
|`sodium session new <name>`|Create a session with one tab/one pane running the resolved shell and no attached client; print nothing. Duplicate name fails with `session '<name>' already exists`.|
|`sodium session list`|Lines `<name>\t<panes>\t<attached as 0 or 1>`, sorted by name. No sessions: print nothing and exit 0.|
|`sodium session kill <name>`|Close every pane and its process group where supported, remove the session, disconnect any attached client with `session ended`. Print nothing.|
|`sodium session rename <name> <new-name>`|Rename a session; attached client(s) stay attached and the GUI updates its switch endpoint. Print nothing.|
|`sodium tab rename <session> <index|active> <title…>`|Set a tab title (index 1-based, or `active`). Print nothing.|
|`sodium tab list <session>`|Lines `<index>\t<active or inactive>\t<panes>`, sorted by index; `active` marks the session default tab.|
|`sodium tab new <session>`|Create a tab with one pane running the resolved shell, make it the session default, print `<index>\t<pane-id>`; existing viewers keep their active tabs.|
|`sodium tab select <session> <index>`|Make the tab the session default for new viewers and headless commands; existing viewers keep their active tabs. Print nothing.|
|`sodium tab close <session> <index>`|Close all panes in the tab and remove it; the last tab ends the session and disconnects any client; viewers on that tab move to a remaining tab and later indices shift. Print nothing.|
|`sodium command <session> <line…>`|Run the same tmux-like command dispatcher as the prompt (rename/new/close/select, Lua plugin commands) against the session; print the command result text plus `\n` when non-empty (empty for silent commands).|
|`sodium pane list <session>`|Lines `<pane-id>\t<tab-index>\t<focused or unfocused>\t<pid>`, sorted by pane id.|
|`sodium pane new <session>`|Auto-split the focused pane of the session default active tab, focus the new pane, print `<pane-id>`.|
|`sodium pane new-floating <session>`|Create and focus a centered floating pane above the session default active tab's tiles, print `<pane-id>`; a tab holds at most one floating pane.|
|`sodium pane zoom <session> [--pane <pane-id>]`|Toggle zoom on the target pane (default focused; `--pane` selects its tab/pane first). Print nothing.|
|`sodium pane resize <session> [--pane <pane-id>] <left|right|up|down> [cells]`|Resize the target tiled pane's nearest border by `cells` (default 1, valid `1..=1000`); `--pane` selects its tab/pane first. Print nothing.|
|`sodium pane swap <session> [--pane <pane-id>] <up|down>`|Swap the target tiled pane's layout position with the previous/next pane in layout order; `--pane` selects its tab/pane first. Print nothing.|
|`sodium pane select <session> <pane-id>`|Select the tab containing that pane as the session default and focus it; viewers displaying that tab update focus, other viewers keep their active tab. Print nothing.|
|`sodium pane close <session> <pane-id>`|End that pane's process and collapse its layout; closing the last pane closes the tab, and closing the last tab ends the session and disconnects any client. Print nothing.|
|`sodium pane run <session> [--pane <pane-id>] -- <command>`|Write the single command verbatim followed by CR to the target pane and return immediately without waiting for prompts. Print nothing.|
|`sodium pane send <session> [--pane <pane-id>] <text>`|Write `<text>` literally as UTF-8, no newline, keymap bypassed. Print nothing.|
|`sodium pane key <session> [--pane <pane-id>] <key>`|Encode one key/chord with the active terminal modes and write it keymap-bypassed. Print nothing.|
|`sodium pane capture <session> [--pane <pane-id>] [--lines <n>]`|Print the last `<n>` lines (`1..=10000`; default the pane's viewport height) of that pane's terminal plus scrollback, excluding tab bar, dividers and other panes; strip trailing blank cells per line and trailing blank lines; final `\n` only when non-empty.|

Errors print matching plain text to stderr and change nothing: `session '<name>' not found`,
`tab <index> not found in session '<name>'`, `pane <id> not found in session '<name>'`,
`no room for a new pane`, `no room for a floating pane`, `tab already has a floating pane`,
`cannot split a floating pane; focus a tiled pane first`,
`cannot resize a floating pane; focus a tiled pane first`,
`cannot swap a floating pane; focus a tiled pane first`,
`resize cells must be between 1 and 1000`, `session limit reached: <limit>`,
`capture lines must be between 1 and 10000`, `session name '<name>' is invalid`,
`usage error: <detail>`.

## Sessions, tabs, panes and BSP layout

- **Sessions** are named in-memory session-host state. Attaching to an absent name creates it with one
  tab and one pane; attaching to a name that already has viewers joins the same session without
  disturbing them. A session may have multiple viewers; tabs and their panes/terminals are shared,
  but each viewer has its own active tab and scrollback view of that tab's focused pane. The view
  is pinned to the content it was reading as new output arrives and resets to the live bottom
  when that viewer switches tabs, when shared tab/focus/layout state changes, or when the grid is
  resized; scrolling moves only that viewer's view and never changes activity. Selecting, cycling,
  creating or closing tabs from a viewer/keybinding/prompt affects only that viewer's active tab
  (closing a shared tab shifts every viewer's index and moves viewers on the closed tab to a
  neighboring tab). New viewers open the session's default tab (the last tab activated by a viewer
  or selected by headless control). The session grid and pane terminals are sized to the window
  size of the most recently active viewer (attach, keys, paste, mouse input or a command); a
  resize updates only that viewer's reported size, and when the active viewer leaves, the most
  recently active remaining viewer becomes the size owner. Detaching or losing one connection
  leaves processes, tabs, scrollback and terminal contents running for the other viewers until
  the session host or session ends. Restarting the public `sodiumd` frontend preserves the
  session host and every live session. Wire protocol version 19 rejects any other client version
  with `unsupported protocol version <n>` and leaves the session and attached viewers unchanged;
  the former session-busy attach error is removed, so attach never rejects a live session.
- **Tabs** are ordered starting at 1 and shown on one cell-rendered status/tab row (always
  present, even with one tab) at `tabs.position`. Untitled tabs take an automatic title from the
  focused pane's terminal title (OSC 0/2) when set, else the shell name (`pwsh`, `zsh`, `bash`, …),
  and render as `N:title`; a title that is a program path is reduced to its basename without
  `.exe` (`C:\Program Files\PowerShell\7\pwsh.exe` → `pwsh`); tabs renamed with `rename-tab` keep
  the explicit title and override the
  automatic one (the ordinal alone renders only when no title is available); each viewer draws
  its own active tab reversed and keeps that tab visible in the overflow window, and status
  widgets/window title follow that viewer's active tab. Optional configured `status.left` /
  `status.right` widgets flank the tab list on the same row (see **Status row and widgets**). When
  tabs exceed the available width, a contiguous window keeps the active tab visible. Opening a
  tab starts the resolved shell in one pane; closing a tab ends all its pane processes
  (signalling each pane's process group where supported) and removes it; closing the last tab
  ends the session. Unfocused panes are dimmed per `colors.unfocused_dim`.
- **Panes** are single terminal processes with a daemon-unique monotonic `PaneId(u32)`. Ids are
  never reused and stay valid until the pane closes. Each tab has one binary space-partition
  (BSP) tree: `Split { axis: LeftRight | TopBottom, first, second, share }`, where `share` is the
  first child's per-mille portion of the available axis length (500 by default) and one separator
  cell is reserved between children. A tab may also hold at most one floating pane outside
  the BSP tree, drawn in a centered 3/4 box (border plus inner terminal) above the tiles.
- **Zoom and floating:** `zoom-pane` / `pane zoom` / `leader z` makes the target pane fill the
  content area (the tab/status row stays) and resizes only that pane to the full area; hidden
  panes keep their tile PTY size until unzoom. Focusing another pane, splitting, closing the
  zoomed pane, or selecting another pane clears zoom; unzooming restores the BSP layout and all
  PTY sizes. Each tab keeps its own zoom across tab switches. `new-floating-pane` /
  `pane new-floating` / `leader f` creates one centered floating pane over the tiles, focuses it,
  and leaves the tiled geometry unchanged; a second request in the same tab fails without
  creating a process. The floating pane takes part in input, mouse focus, pane cycling/selection,
  resize, capture, and close; closing it returns focus to the tiles, and closing the last tiled
  pane while a floating pane exists promotes the floating pane to a tiled leaf. A focused
  floating pane cannot be split; focus a tile first.
- **Resize and swap:** `resize-pane` / `pane resize` / leader `ctrl+arrow` (1 cell) or
  `alt+arrow` (5 cells) moves the focused tiled pane's nearest matching border in the arrow
  direction (left/right within an LR ancestor, up/down within a TB ancestor), clamps both sides to
  their recursive subtree minima, stores the new share, and resizes affected PTYs. The arrow moves
  the border itself, so the opposite arrow shrinks the focused pane when it is on that side of the
  split. No matching split or an already-limited border is a no-op; a floating pane fails with a
  clear error. Resizing while zoomed updates the hidden ratio and keeps zoom. `swap-pane` /
  `pane swap` / `leader {`/`}` swaps the focused pane's leaf with the previous/next leaf in
  depth-first layout order (wrapping),
  keeps split ratios and processes in place, and leaves focus on the same pane id. A floating pane
  cannot be resized or swapped. Holding the same resize chord after it fires repeats the resize
  on each repeated keydown without pressing the leader again; any different chord exits repeat
  mode and is handled normally, and swap actions do not latch repeat.
- **Auto-placement:** `new-pane`/`pane new` splits the focused pane with a 500 share (equal
  halves) and puts the new pane in the second half. Orientation uses actual rendered pane pixels: `LeftRight` when the
  focused pane's rendered width is at least its rendered height, otherwise `TopBottom`, so a tall
  right-hand pane splits below. Clients report cell metrics in thousandths of a pixel
  (`CellMetrics`) plus the padded client grid area in physical pixels (`ViewportMetrics`); the
  native GUI measures the selected font at the display's DPI, enables DPI awareness, and sends
  both in the initial `Hello` and every `Resize` before the first split. Orientation uses each
  pane's share of the rendered viewport pixels (including sub-cell remainder), so a 75×37 right
  pane inside a 150×38 grid in a 1350×697 px viewport is 675×678.7 px and splits below. The TUI
  reports zeros because host terminals do not expose reliable pixel metrics and keeps the 1:2
  fallback. The new pane becomes focused. There is no manual split-direction option; resize and
  swap are explicit commands on tiled panes.
- **Room check:** each child needs at least a 1×1 inner rect (`LeftRight` needs width ≥ 3,
  `TopBottom` needs height ≥ 3); otherwise creation fails with `no room for a new pane` and no
  state changes.
- **Focus and input:** only each viewer's active tab's focused pane receives that viewer's input
  and renders its cursor. `next-pane` cycles that active tab's leaves in depth-first order, wrapping; `focus-left`,
  `focus-right`, `focus-up` and `focus-down` focus the nearest pane in that direction whose
  rectangle overlaps the focused pane on the orthogonal axis (no-op when there is none).
  `pane select` first
  selects the pane's tab. Closing a pane removes its leaf, promotes its sibling, recomputes
  geometry, and focuses the previous leaf in depth-first order or the first.
- **Geometry:** separators are single composed-grid cells (`│` for `LeftRight`, `─` for
  `TopBottom`, box junctions where they meet; `panes.border_lines = "double"` draws `║`/`═` and
  double junctions instead) and are structural grid cells excluded from terminal text and
  capture. The floating border is a one-cell box around its inner terminal rect (`┌─┐│└┘`, or
  `╔╗╚╝═║` in double mode). `panes.active_border_color` colours divider cells touching the
  focused pane (including junction corners) and the floating border while it is focused.
  Whenever the client size or a shared tab/focus/layout change (including a viewer switching
  tabs) occurs, pane rects are recomputed excluding the tab-bar row and dividers and each visible
  pane's PTY is resized to its inner rect. In a zoomed tab only the zoomed pane is visible and sized; a floating
  pane hidden by zoom (or by a tab too small for a 3×3 border) keeps its previous PTY size until
  visible again. Tiled Kitty placements whose origin lies behind the floating box are omitted so
  images never paint over the overlay.
- **Limits:** at most 32 tabs and 64 panes per session; exceeding either returns
  `session limit reached: <limit>` and changes nothing.

## Daemon lifecycle

- `sodiumd` loads and validates config, binds the public endpoint, and starts or connects to the
  private session host. Public binding is a singleton: only the winner serves; another starter
  that loses the bind exits cleanly with status 0. Concurrent auto-starters wait up to 5 seconds
  and connect to the winner. The host endpoint is also a singleton; losing host starters exit 0.
- A stale Unix socket path is removed only if it is an actual Unix socket owned by the current
  user; otherwise startup fails with a clear error and leaves the path untouched. Each process
  removes its socket when it exits.
- The session host exits when the last session closes. An auto-started session host that has not
  yet held a session (for example started by `sodium session list` with no sessions) stays up so
  the next client can use it; once a session it held closes, it shuts down. The public frontend
  exits when the host exits, or after its last client disconnects when auto-started; a manually
  launched frontend stays until the host exits.
- Killing or replacing the public frontend preserves sessions; killing or restarting the session
  host ends them. Local file state is limited to the read-only config, transient upload temp
  files and the content-addressed host binary cache in `%TEMP%\sodium-hosts\`. Nothing is
  persisted for resurrection; see **No resurrection** in `design-notes.md`.

## Resource limits and backpressure

|Limit|Value|
|---|---|
|Tabs per session|32|
|Panes per session|64|
|`pane capture --lines`|`1..=10000` (default pane viewport height)|
|Upload size|`upload.max_mb`, default 20 MiB, valid `1..=4096`; enforced on declared and received bytes by the daemon|
|Upload chunk|≤ 64 KiB per protocol `UploadChunk`; streamed to disk, never buffered whole|
|Frame payload|≤ 16 MiB|
|Session Kitty image store|256 images / 64 MiB per session; oldest-image eviction sends `GraphicsRemove { remove_image: true }`|
|Kitty image chunk|≤ 64 KiB per `GraphicsImage` message|
|Composed grid|handshake and resize dimensions over 500,000 cells are rejected|
|Name / upload name parts|session names 1–64 chars; upload stem ≤ 100 bytes, extension ≤ 32 bytes on UTF-8 boundaries|

Frame delivery is coalesced per attached viewer: one pending frame built from the latest state,
dirty rows merged into `Cells`, replaced by a full snapshot when changes no longer fit compactly
or the viewer stays behind; the outbound queue is bounded and never blocks PTY reads. Every
attached viewer receives view frames; control connections receive results only.

## Kitty graphics and rendering

- The daemon is the single source of truth: pinned libghostty-vt tracks terminal state and Kitty
  placements; its PNG decode callback (`GHOSTTY_SYS_OPT_DECODE_PNG`, implemented with `png`)
  converts PNG payloads to RGBA8. The daemon stores decoded RGBA images/placements (capped above)
  and sends `GraphicsImage`/`GraphicsPlace`/`GraphicsRemove` to every graphics-capable viewer,
  including complete stored state for a viewer that attaches after an image was created; a viewer
  without graphics support receives cells only and cannot deprive other viewers of graphics.
- The terminal answers XTWINOPS / mode 2048 size queries (`CSI 14/16/18/19 t`) from the current
  grid and cell pixel size reported by the active viewer, so apps such as Yazi size their image
  previews consistently with the host cell geometry.
- **TUI:** on startup it sends one Kitty graphics query and waits up to 100 ms for a valid
  response. Without a response it emits no Kitty graphics sequences and keeps text rendering
  correct. With support it transmits images via Kitty `a=t` chunks and places them with `a=p` at
  1-based host coordinates translated from composed-grid cells (the grid already includes the tab
  row), deletes placements on `GraphicsRemove`/replacement, and re-places on scroll. Placements
  are offset by their pane origin and clipped to the pane rect with Kitty source-crop parameters
  so one pane's image never covers a divider or another pane. Kitty unicode-placeholder virtual
  placements expand to one row placement per placeholder run with the daemon-computed source
  crop; both clients draw every row and TUI assigns each rendered row a unique host placement id.
  TUI uses the host terminal's font, theme and cursor/selection appearance; cells are drawn with
  SGR/truecolor.
 - **Native (Windows Win32 / Linux GTK4):** handshake completes before the window opens. The
  Windows backend is a minimal Win32 window with only the standard title bar drawn with Win32 GDI
  from the daemon's composed cell frames;
  the title bar text follows the viewer's active tab's effective title (explicit rename, else automatic
  OSC 0/2/shell title, else `sodium`); the title bar, Alt+Tab and taskbar use the embedded Rosé
  Pine `>_` icon shipped in `crates/sodium-gui/assets/` (`WM_SETICON` small/big sizes
  16/24/32/48/256). `chrome.padding` sets uniform inner padding in pixels around the rendered
  grid; `chrome.padding_top`, `padding_right`, `padding_bottom` and `padding_left` override each
  side independently (background colour fills the gap; grid size, mouse mapping, selection, cursor
  and Kitty images shift with the sides); the TUI ignores this client-only setting;
  `chrome.enabled = false` removes title bar, border and controls. Desktop launches use
  `sodium-gui.exe`, built with the Windows GUI subsystem, so Windows never allocates a console
  before the window opens. `sodium --gui` from an existing terminal keeps that terminal; if the
  console binary `sodium` is launched without one (for example directly from Explorer), the GUI
  hides and detaches its exclusive console before showing the window.
  Cell width and line height are measured from the selected font's DPI-aware GDI metrics
  (fractional ABC advances included) so glyphs and descenders are not clipped and the daemon gets
  accurate rendered pane pixel dimensions before the first split. `Resize` also carries the padded
  client grid pixel size so split orientation accounts for the rendered viewport share beyond
  whole cell multiples. `ctrl++` zooms in, `ctrl+-` zooms out and `ctrl+0` resets to the configured
  size temporarily (1 pt steps, 4..=72 pt, client-process lifetime only; `config.toml` is not
  rewritten). The
  renderer uses configured
  font family/size and fallback glyphs, configured foreground/background/palette/cursor colours,
  window-level alpha for `background.opacity`, and blends DIM-attributed cells (unfocused panes)
  toward `colors.background` using `colors.unfocused_dim`. RGBA Kitty images are composited at
  `GraphicsPlace` cells through scrollback, clipped to each pane rect, and placements outside the
  viewport are hidden. Virtual Kitty unicode placeholders (`U=1`) render their per-row placements
  using the supplied pixel rectangle and source crop; placeholder `U+10EEEE` glyph cells are
  suppressed. `GraphicsRemove` with `remove_image = false` clears placements only (scroll,
  move); `remove_image = true` also releases the stored image pixels (eviction/pane close).
  The Linux GTK4 backend (`crates/sodium-gui/src/chrome/linux.rs`, GTK 4.10+) uses a plain GTK4
  window with `set_decorated(false)` for `chrome.enabled = false`, GTK widget opacity, and a
  custom snapshot widget rendering cells with Pango (configured families and fallbacks,
  bold/italic, underline/strikethrough, reverse/dim/selection colours), GDK memory textures for
  clipped Kitty images, GTK event controllers for keyboard/mouse/scroll, and the XDG clipboard
  plus file-list drops into the same upload path; `sodium --gui` opens it. macOS AppKit remains
  a later milestone using the same plain-window rule.

## Input, selection and copy

- **Keyboard:** native printable Unicode (including UTF-16 surrogate pairs and AltGr), control
  and Alt chords, arrows/navigation and F-keys are delivered to the focused pane. Alt chords use
  `WM_SYSKEYDOWN`; AltGr text is delivered once through `WM_CHAR`. `ctrl++`/`ctrl+-` zoom the
  client temporarily and `ctrl+0` resets to the configured font size. While the command prompt is
  open, printable keys edit its one-line buffer
  instead of reaching the pane, and Enter/Escape/Backspace/Ctrl+C control the prompt.
- **Mouse selection and copy:** dragging selects terminal cells within one pane (not the tab bar
  or dividers) and highlights them with `colors.selection`. Selection endpoints are absolute
  scrollback lines plus composed-grid columns, using the pane rectangles and scroll views sent
  in `PaneViews`; wheeling the pane while holding the selection button extends or shrinks the
  moving end by the lines actually scrolled, so a selection can span several scrollback screens.
  `ctrl+shift+c` and `ctrl+insert` send the ordered range in `CopySelection`; the daemon extracts
  it from the focused pane's scrollback (trailing blanks trimmed per line) and replies `Yanked`,
  which the native client writes to the system clipboard. Typing any non-copy key or pasting
  dismisses the selection immediately; copy shortcuts keep it. Clicking any pane focuses it
  (`FocusPane`), moving keyboard routing there. Left-clicking a visible tab label in the status
  row selects that tab for the clicking viewer only; clicking its active tab, left/right status
  text, separators or blanks does nothing.
- **Mouse wheel and reporting:** when the focused terminal application has enabled mouse
  reporting, the native client forwards left/right/middle buttons, drag motion, modifiers and
  wheel events as `Mouse`, including the pointer's pixel offset inside the cell; the daemon
  encodes them with libghostty's mouse encoder in the terminal's active format (SGR, X10, UTF-8,
  URXVT or SGR-pixels), so SGR-Pixels reports the exact pointer pixel. On DEC 1003 any-event
  tracking the client also sends button-less hover motion (per cell for cell formats, per pixel
  for SGR-Pixels); in normal tracking hover motion is not sent. Shift suppresses hover motion and
  keeps selection reachable. Otherwise wheel scrolls the
  focused pane's scrollback, and drag selects text; wheeling while a drag is active extends or
  shrinks the selection by the lines actually scrolled. Shift-drag keeps native selection while
  reporting is active. `MouseTracking` tells the client when the focused pane reports mouse input
  and whether any-event hover or SGR-Pixels reporting is active;
  `PaneLayout` carries every visible pane's inner rectangle in composed cells, so click focus and
  native drag selection use the daemon's layout instead of inferring dividers from rendered
  glyphs (application box-drawing output and `border_lines = "double"` cannot confuse hit tests).
  `PaneViews` also reports each pane's absolute view top and scrollback length for content-anchored
  selection highlighting and cleanup across scrollback.
- **Keyboard scrolling:** in normal mode `scroll-up` / `scroll-down` (`leader ctrl+u` /
  `leader ctrl+d`) move the focused pane's per-viewer view up/down by half its visible height,
  `scroll-top` (`leader g`) jumps to the oldest line, and `scroll-bottom` (`leader G`) returns to
  the live bottom. Like wheel scrolling, keyboard scrolling never resizes the session or changes
  the active size-owner viewer and does not affect copy mode's own `ctrl+u`/`ctrl+d`/`g`/`G`
  cursor actions. After a scroll action, modified scroll chords stay latched without the leader:
  after `leader ctrl+d`, repeated `ctrl+d` scrolls down and `ctrl+u` scrolls up until another
  key or leader sequence. Input and view changes keep their existing scroll resets.
 - **Paste:** `ctrl+v`, `ctrl+shift+v` and `shift+insert` paste clipboard text as a `Paste` message;
  the daemon bypasses the keymap and wraps the payload in `ESC[200~`…`ESC[201~` only when the
  focused terminal enabled bracketed paste (mode 2004). A clipboard file list (`CF_HDROP`) pastes
  shell-quoted local paths; a clipboard image is decoded to PNG and either uploaded (remote SSH)
  or written to an exclusive `pasted-image-<unix_ms>.png` in the system temp directory and
  pasted as its shell-quoted local path.
- **Copy mode and yank:** `copy-mode` (default `leader [`, overridable as `keys.bind.copy-mode`)
  enters a per-viewer vi copy mode on the focused pane. The copy cursor is a block cursor over
  the pane's history; arrows or `h`/`j`/`k`/`l` move, `PageUp`/`PageDown` or `Ctrl+B`/`Ctrl+F`
  page, `Ctrl+U`/`Ctrl+D` half-page, `g`/`G` jump to the oldest/newest line, `H`/`M`/`L` to the
  top/middle/bottom of the view, `0`/`$`/`Home`/`End` to the line start/end, and `w`/`e`/`b` to
  the start of the next word, end of the current/next word, or start of the current/previous
  word (vi-like alphanumeric/underscore and punctuation runs across lines). `/` opens a search
  prompt on the status row; `Enter` moves to the next case-sensitive literal match after the
  cursor, wrapping to the oldest line, while `n`/`N` repeat forward/backward. `Escape`/`Ctrl+C`
  cancel the prompt without leaving copy mode, and a miss leaves the cursor in place with a
  `pattern not found` status notice. While any viewer has
  copy mode active on a pane, that pane's PTY output is paused so the terminal grid and
  scrollback stay frozen; leaving the last copy mode on the pane resumes pumping and drains
  buffered output. `v` or `Space`
  begins a character selection, `V` a linewise selection, and `Ctrl+V` toggles rectangular
  selection (or starts one); moving extends the selection and `Escape` clears it before a second
  `Escape` exits. `y` or `Enter` yanks the selection and exits (no selection is a no-op); `q` or
  `Ctrl+C` cancels. Character and linewise yanks trim trailing blank cells per line and join
  with `\n`; rectangular yanks preserve the selected column width, padding blank cells with
  spaces. The selection uses `colors.selection`. The native client writes the text to the system
  clipboard; the TUI emits an OSC 52 clipboard sequence. Copy-mode keys never reach the pane, and
  tab/pane focus/layout/size changes cancel copy mode for that viewer only.
- **TUI:** mouse selection, clipboard paste and mouse reporting stay with the host terminal;
  keyboard copy mode is rendered in the TUI grid and uses OSC 52 for yank (best effort).

## Uploads and local path drops

Upload capture lives only in the native client; TUI has no upload capability. Local drops and
file-list pastes insert shell-quoted paths (`PastePaths`) into the focused pane; files dropped or
pasted while attached to a remote SSH target upload as before.

- Windows capture: `WM_DROPFILES` file drops, clipboard `CF_HDROP` file lists, registered `PNG`
  clipboard images and `CF_DIB`/`CF_DIBV5` clipboard bitmaps (24/32-bit BI_RGB or bitfield masks,
  encoded to PNG with `png` and named `pasted-image-<unix_ms>.png`). Local file/directory drops
  and `CF_HDROP` pastes inject quoted local paths, wrapped in bracketed paste when enabled, and a
  local clipboard image is written exclusively to the system temp directory (same name, suffix
  on collision) and its quoted path is injected the same way. Remote file drops, file-list
  pastes and clipboard image pastes upload and use the source basename or
  `pasted-image-<unix_ms>.png`. Any regular file is accepted: documents, images or plaintext up
  to the daemon's size limit; directories and unreadable files are rejected for uploads.
  Clipboard text paste is sent as `Paste` and bypasses the keymap.
- The daemon (`sodium-core::upload`) creates `upload.remote_dir` if missing, streams chunks to an
  exclusive temp file `.sodium-upload-<random>` (`create_new(true)`), hashes with SHA-256, counts
  bytes, and rejects declared or received size over `upload.max_mb * 1,048,576` before writing
  more, removing the temp and returning failure `upload too large`. On end it requires exact
  length and SHA-256 match; any failure, missing active pane or aborted connection removes the
  temp, returns failure and injects nothing.
- Name safety and collision handling: the client name is reduced to one safe component (`\` to
  `/`, final component, control characters and NUL stripped, empty/`.`/`..` mapped to `upload`,
  stem ≤ 100 bytes and extension ≤ 32 bytes at the last dot). Final name is `name`, then
  `stem-1.ext`, `stem-2.ext`, … reserved without overwrite via `hard_link(temp, final)` (falling
  back to `OpenOptions::create_new(true)` + copy when hard links are unsupported). Existing files
  are never touched; the temp is unlinked once the final file exists.
- Injection on success: the absolute remote path is shell-escaped for the active focused pane's
  shell family (POSIX single-quote wrapping; fish; PowerShell; cmd.exe; unknown falls back to
  POSIX). If the active terminal has bracketed paste enabled, the escaped path is wrapped in
  `ESC[200~` … `ESC[201~`, otherwise sent bare; no trailing space. The active pane is re-checked
  at injection time; if it closed during the upload the upload fails and injects nothing.
- Failures show `upload failed: <detail>` in a native dialog and never inject text. Uploaded files
  are owned by the remote user and stay on the remote host; removing them is the user's job.

## Observability and smoke tests

No telemetry or usage collection is transmitted or collected, and no background network calls
exist. Errors go to stderr (or a native dialog when a native window exists); the daemon exits and
removes its endpoint. There are no log files or metrics endpoints by design.

Smoke tests (run from the built tree; adjust `.exe` and paths on Windows):

1. **Gate and build:** `bash scripts/check_gate.sh` ends with `all checks passed`;
   `cargo build --release` produces `target/release/sodium` and `target/release/sodiumd`.
2. **Headless control lifecycle** (no TTY needed; lets the CLI auto-start `sodiumd`):

   ```sh
   sodium session list                       # empty output, exit 0
   sodium session new smoke                  # prints nothing
   sodium session list                       # smoke<TAB>1<TAB>0
   sodium tab new smoke                      # 2<TAB><pane-id>
   sodium pane new smoke                     # <pane-id>
   sodium pane resize smoke left 5           # resize nearest border
   sodium pane swap smoke up                  # swap layout position
   sodium pane new-floating smoke            # <pane-id>
   sodium pane zoom smoke                    # toggles full-content zoom
   sodium pane list smoke                    # id<TAB>tab<TAB>focused|unfocused<TAB>pid lines
   sodium pane run smoke -- 'echo hello'
   sodium pane capture smoke --lines 20      # eventually contains hello
   sodium command smoke 'rename-tab build logs'   # renamed tab 1 ...
   sodium tab rename smoke active tests             # prints nothing
   sodium session rename smoke renamed               # prints nothing
   sodium session list                                # renamed<TAB>...<TAB>0
   sodium command renamed 'greet world'              # Lua plugin output, if configured
   sodium session kill renamed                       # prints nothing; session host and frontend exit
   ```

3. **TUI:** `sodium` in an existing terminal outside sodium (and `sodium --tui` anywhere)
   attaches in the host terminal; verify the status/tab row, `ctrl+b s` splits right/below per BSP
   rule, `ctrl+b o` cycles focus, `ctrl+b z` toggles full-content zoom, `ctrl+b f` opens a
   centered floating pane (and close it with `ctrl+b k`), `ctrl+b ctrl+arrow` / `ctrl+b
   alt+arrow` resizes the focused pane, `ctrl+b {` / `ctrl+b }` swaps positions, `ctrl+b :` opens
   the `:` prompt (try
   `rename-tab build` and `rename-session work`), `ctrl+b d` detaches and restores terminal
   modes/cursor, and attaching again resumes the same tabs and panes. `sodium-gui` (or
   `sodium --gui` from a terminal) still opens the native window on Windows.
4. **Native (Windows):** `sodium-gui` (or `sodium --gui` from a terminal, or the Start Menu
   shortcut) opens the minimal Win32 window with standard title bar; `chrome.enabled = false`
   hides decorations;
   verify configured colours/font/opacity, copy mode (`ctrl+b [` then `w`/`e`/`b`, `/` search
   with `n`/`N`, `v`/`V`/`ctrl+v`, `y` copies to the clipboard; pane output pauses while copy
   mode is active),
   drag selection with `ctrl+shift+c`/`ctrl+insert`,
   click-to-focus between panes, wheel scrollback, mouse reporting to an app that enables mode
   1002/1006, `ctrl+v`/`shift+insert` bracketed paste, local file drop/file-list paste and
   clipboard image paste inserting quoted paths, Kitty image alignment while scrolling, and remote
   drop/paste upload over `--ssh`. Verify unfocused panes are dimmed, the status row shows
   configured `#{user}` /
   `#{git_branch}` / `#{git_status}` widgets, and `ctrl+b :` opens the prompt (try `rename-tab
   build` and `rename-session work`; Esc/Ctrl+C cancels). In a pane run `sodium <other-session>`:
   the same window switches to that session and the command exits; exiting/detaching it returns
   to the first session. `sodium --tui <session>` in a pane runs a nested TUI instead.
5. **Remote SSH:** with a reachable host that has `sodium` on `PATH` and the submodule built,
   from another terminal `sodium --ssh <target>` attaches as TUI and `sodium --ssh <target>
   --gui` opens the native GUI locally (on Windows); inside the current GUI pane `sodium --ssh
   <target>` switches that window to the remote session and returns to the previous session when
   it detaches/exits; `sodium --ssh <target> session list` prints remote sessions. A wrong host
   prints `ssh connection failed: ...`; killing the connection prints `connection lost: ...` and
   leaves the remote session running.

## Rollback, backups and destructive commands

- **Rollback:** keep the previous release's `sodium`, `sodium-gui` and `sodiumd` binaries;
  restore all three by copying them back. There are no migrations or persisted session formats; a
  frontend/daemon frontend restart preserves the session host and its sessions, while a session
  host restart or machine reboot loses all sessions, tabs, layouts, scrollback and processes (no
  resurrect).
  Remote uploaded files are
  the only side effect and remain on the remote host; delete them there if needed. A code-level
  rollback is a git revert of the workspace commits.
- **Backups:** none needed for sodium state; no data files or databases exist. Config is
  read-only to sodium and can be backed up like any user file.
- **Destructive commands:** `cargo clean` deletes `target/` only. Credentials are never stored.
  Upload temp files use `.sodium-upload-<random>` inside `upload.remote_dir` and are removed on
  failure/abort and after the final file is placed; a crash can leave a temp behind, which is safe
  to delete manually. `sodium session kill` and closing panes terminate pane processes/process
  groups where supported; descendants that daemonized into a new session/process group may
  survive. Killing the session host ends every session it holds; killing only the public
  `sodiumd` frontend leaves sessions running for the next client.
