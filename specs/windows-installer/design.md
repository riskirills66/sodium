# Windows installer and portable build — design

## Placement

- `windows/build.ts` — `bun run build` implementation: builds release binaries, stages payload,
  creates the portable ZIP and compiles the Inno Setup installer.
- `windows/sodium.iss` — Inno Setup 6 installer/uninstaller definition.
- `windows/README.txt` — portable package instructions.
- `package.json` — `"build": "bun windows/build.ts"`.
- `README.md`, `docs/operations.md`, `docs/development.md`, `AGENTS.md` — build prerequisites,
  artifacts and install/uninstall behavior.
- `specs/windows-installer/` — R1–R10 and decisions.

The repository gate remains `cargo fmt --check`, clippy, Rust tests and loop tests; building the
Windows installer needs the Windows host and Inno Setup, so it is verified with `bun run build` and
the sandboxed smoke procedure below rather than `scripts/check_gate.sh`.

## Build pipeline (`bun run build`)

1. Locate Inno Setup 6 `ISCC.exe`: `INNO_SETUP_ISCC`, `%LOCALAPPDATA%\Programs\Inno Setup 6`,
   `%ProgramFiles(x86)%\Inno Setup 6`, `%ProgramFiles%\Inno Setup 6`, then `PATH`. If missing, fail
   with `winget install -e --id JRSoftware.InnoSetup` (R9).
2. Run `cargo build --release` in the repository root (R9).
3. Read version from `crates/sodium-cli/Cargo.toml`; require
   `target\release\sodium.exe`, `sodium-gui.exe`, `sodiumd.exe`.
4. Generate `sodium.ico` from `crates/sodium-gui/assets/sodium-256.png` (256×256 PNG payload in an
   ICO container).
5. Stage `binaries + sodium.ico + README.txt + VERSION` under `dist\.build\installer` and
   `dist\.build\sodium-<version>-windows-x86_64-portable`.
6. Create `dist\sodium-<version>-windows-x86_64-portable.zip` with the Windows built-in
   `tar.exe -a -c -f`, keeping the `sodium-<version>-windows-x86_64-portable` top-level folder
   (R8).
7. Compile `windows/sodium.iss` with `/DAppVersion`, `/DStageDir`, `/DOutputDir` and
   `/DOutputBaseFilename=sodium-<version>-windows-x86_64-setup`; expect
   `dist\sodium-<version>-windows-x86_64-setup.exe` (R1, R9).
8. Remove `dist\.build`, print the setup EXE path and portable ZIP path. Old artifacts with the
   same names are replaced.

End-user machines need none of Bun, Node, PowerShell or Inno Setup (R1, R8).

## Installer (`windows/sodium.iss`)

- Per-user install: `PrivilegesRequired=lowest`, `DefaultDirName={localappdata}\Programs\sodium`,
  x64-compatible, LZMA2 solid compression, app icon and uninstall display icon from `sodium.ico`.
- Fixed `AppId={{E217648D-4152-4094-8FA2-CE57EBFC4C48}` so upgrades reuse the same install and
  Settings > Apps entry (R5).
- `[Files]` copies the staged `sodium.exe`, `sodium-gui.exe`, icon, README and VERSION into
  `{app}`; the daemon is installed as the versioned `sodiumd-{#AppVersion}.exe` so an update never
  replaces a running daemon binary. `sodiumd.exe` is excluded from the wildcard.
- `[Icons]` creates `{userprograms}\sodium.lnk` targeting `{app}\sodium-gui.exe` with
  `{app}\sodium.ico` (R3).
- Inno Setup creates `unins000.exe`, the Settings > Apps registration and display metadata (R4).
- `CloseApplications=yes` and `RestartApplications=no` ask the user to close running client files
  before replacing them; the running session host (a separate `sodium-host` copy) and an older
  installed daemon stay alive with their sessions (R6).

## PATH handling

- Install: `[Registry]` appends `{app}` to `HKCU\Environment\Path` with
  `ValueType: expandsz`, `ValueData: "{olddata};{app}"`, guarded by `NeedsAddPath`. `{olddata}`
  keeps existing entries verbatim, including `%USERPROFILE%` text, and `NeedsAddPath` compares
  normalized entries (trim, surrounding quotes, trailing slash, case) so reinstall does not add a
  duplicate (R2, R5).
- Uninstall: `CurUninstallStepChanged(usPostUninstall)` calls `RemoveFromUserPath`, splitting the
  raw `Path` on `;`, dropping entries matching the normalized `{app}`, preserving every other
  entry, and writing back with `RegWriteExpandStringValue` (R7).
- `ChangesEnvironment=yes` tells Inno Setup to notify running programs about the environment change
  on install and uninstall (R2, R7).
- `%APPDATA%\sodium` is outside `{app}` and not touched by any installer rule, so config and Lua
  plugins survive uninstall (R7).

## Portable package

`dist\sodium-<version>-windows-x86_64-portable.zip` contains one folder with `sodium.exe`,
`sodium-gui.exe`, `sodiumd.exe`, `sodium.ico`, `README.txt` and `VERSION`. It is a plain archive
created by `tar.exe`; it has no installer, no scripts and no registry/PATH effects (R8).

## Verification

- `bun run build` must print both artifact paths and both files must exist; reviewed with file
  listing/zip listing.
- Sandboxed installer smoke (manual, using a temporary copy of `sodium.iss` with a unique AppId,
  unique Start Menu name and isolated `HKCU\Software\sodium-...\Environment` key):
  1. Pre-seed the isolated `Path` with `%USERPROFILE%\bin;C:\Other`.
  2. Compile the test copy, run it silently with `/DIR=<temp>`.
  3. Assert files, Start Menu target/icon, Settings > Apps entry, and `Path` appended while
     preserving `%USERPROFILE%`.
  4. Run `unins000.exe /VERYSILENT`; assert install dir, shortcut, uninstall entry and PATH entry
     are removed and `%USERPROFILE%\bin;C:\Other` is restored exactly.
- The real user `PATH`, Start Menu shortcut and Settings > Apps entry are not touched by the smoke
  test.
- `bash scripts/check_gate.sh`: cargo fmt/clippy/Rust tests pass; loop tests have a pre-existing
  failure in `scripts/memory/mem.test.ts:117` (`29 pass, 1 fail`) unrelated to the installer.

## Decisions

| Decision | Chosen | Rejected | Because |
|---|---|---|---|
| Installer format | Inno Setup 6 EXE | MSI/WiX, Bun runtime scripts | one small standalone setup with built-in uninstaller; no Bun on user machines |
| Build command | `bun run build` → `windows/build.ts` | PowerShell packaging | user requested Bun build entry point; no PowerShell scripts |
| Build-time tool | Inno Setup 6 via `ISCC.exe` | downloading tools at build time | explicit, documented prerequisite with `winget` install hint |
| Portable artifact | ZIP of the three binaries + README/icon/version | single merged binary | sodium is three cooperating executables (`sodium`, `sodium-gui`, `sodiumd`) |
| PATH strategy | Inno `[Registry]` `{olddata}` append + `[Code]` removal | rewriting whole PATH from expanded values | preserves raw `%VAR%` entries and removes only the install directory |
| Uninstall config | preserve `%APPDATA%\sodium` | delete user config | config and Lua plugins are user data |

## Invariants

- No Bun, Node, PowerShell or npm dependency is required to install or run sodium.
- No Rust crate or Cargo dependency changes.
- `windows/build.ts` is the only new build script; `windows/sodium.iss` is the only installer
  definition.
- `dist/` stays git-ignored.
- The installer does not delete or rewrite `%APPDATA%\sodium`.

## Risks and rollback

- Inno Setup 6 must exist on the build machine; CI needs it installed before running `bun run
  build`. The build fails early with the winget command if missing.
- Inno Setup's self-extracting EXE is 32-bit (standard Inno stub) and installs x64 binaries; it
  runs on x64 Windows 10/11.
- `PATH` removal is implemented in Pascal script; the sandboxed smoke test covers preserve/remove
  behavior, including raw `%VAR%` text.
- No code signing: SmartScreen may warn on the setup EXE.
- Rollback: delete `windows/build.ts`, `windows/sodium.iss`, `windows/README.txt`; revert
  `package.json`, docs and specs; no persistent data or migrations.

## Traceability

| Requirement | Where |
|---|---|
| R1 | Build step 7, `PrivilegesRequired=lowest`, `DefaultDirName` |
| R2 | PATH handling, `ChangesEnvironment=yes` |
| R3 | `[Icons]` shortcut |
| R4 | Inno Setup uninstaller and registration |
| R5 | Fixed AppId and `NeedsAddPath` dedupe |
| R6 | `CloseApplications=yes` |
| R7 | `[Code] RemoveFromUserPath`, `[Files]`, config outside `{app}` |
| R8 | Build steps 5–6, portable README |
| R9 | Build steps 1–3, 7 |
| R10 | README, operations/development docs, package README |
