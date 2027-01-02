# Windows installer and portable build — requirements

## Problem

Windows users should be able to install sodium from a normal setup EXE and run a portable copy
without installing Bun, Node, PowerShell scripts or any build tool. Maintainers should produce both
artifacts with one command, `bun run build`.

## Users

| Who | What they need |
|---|---|
| Windows user installing a release | run a setup EXE, no administrator rights and no Bun |
| Windows user wanting no install | unzip a portable package and run the binaries |
| Windows user updating or removing sodium | rerun setup or use Settings > Apps |
| Maintainer cutting a Windows build | run `bun run build` and get both artifacts under `dist/` |

## Requirements

### R1 — Standalone setup EXE

WHEN a Windows user runs `dist\sodium-<version>-windows-x86_64-setup.exe`
THE SYSTEM SHALL install `sodium.exe`, `sodium-gui.exe` and `sodiumd-<version>.exe` into
`%LOCALAPPDATA%\Programs\sodium` without requiring administrator rights, Bun, Node or PowerShell.

### R2 — User PATH entry

WHEN the setup EXE finishes installing
THE SYSTEM SHALL add the install directory to the current user's `PATH` exactly once, preserve
existing raw entries such as `%USERPROFILE%`, and broadcast the environment change.

### R3 — Start Menu shortcut

WHEN the setup EXE finishes installing
THE SYSTEM SHALL create a Start Menu shortcut named `sodium` that launches `sodium-gui.exe` with
the packaged sodium icon.

### R4 — Settings > Apps uninstaller

WHEN the setup EXE finishes installing
THE SYSTEM SHALL register an uninstall entry in Settings > Apps whose command runs the installed
Inno Setup uninstaller.

### R5 — Update and reinstall

WHEN the setup EXE is run again for an existing installation
THE SYSTEM SHALL update that installation without duplicating the `PATH` entry, Start Menu
shortcut or uninstall entry.

### R6 — Running files during update

WHEN files in the install directory are in use during setup
THE SYSTEM SHALL ask the user to close running client windows before replacing client binaries,
without stopping a live session host or an older running daemon, so active sessions and panes
survive the update.

### R7 — Uninstall cleanup and config

WHEN the user uninstalls sodium through Settings > Apps
THE SYSTEM SHALL remove the install directory, Start Menu shortcut, the install directory's `PATH`
entry and the uninstall registration, and SHALL preserve `%APPDATA%\sodium`.

### R8 — Portable package

WHEN `bun run build` completes
THE SYSTEM SHALL produce `dist\sodium-<version>-windows-x86_64-portable.zip` containing the three
binaries, `sodium.ico`, `README.txt` and `VERSION`; unzipping and running it SHALL require no
install and SHALL not modify `PATH`, Start Menu or Settings > Apps.

### R9 — One build command

WHEN a maintainer runs `bun run build` on Windows
THE SYSTEM SHALL build the release binaries, create both the setup EXE and portable ZIP under
`dist/`, and fail with a clear install hint when Inno Setup 6 is missing.

### R10 — Documentation

THE SYSTEM SHALL document build prerequisites, the two `dist/` artifacts, install/update/uninstall,
portable use and config retention in README, operations docs and the portable README.

## Non-goals

| Not doing | Because |
|---|---|
| MSI packaging | the Inno Setup EXE covers installer, updater and uninstaller with one build tool |
| Requiring Bun, Node or PowerShell on end-user machines | users should only run the setup EXE or portable binaries |
| Auto-update service | rerunning the release setup EXE is enough for v0.1 |
| Deleting `%APPDATA%\sodium` on uninstall | config and local Lua plugins are user data; delete manually for a full cleanup |
| CI release publishing workflow | `bun run build` creates the artifacts; attaching them to a GitHub Release can be added later |
| Bundling or signing certificates | code signing needs a certificate not present in this repository |

## Open questions

| Question | Recommended answer | Decision |
|---|---|---|
| Installer format? | Inno Setup 6 EXE | decided: standalone setup EXE with built-in uninstaller |
| Portable format? | ZIP containing the three binaries, icon, README and VERSION | decided: portable ZIP |
| Build tool? | `bun run build` → `windows/build.ts` + `windows/sodium.iss` | decided: one command builds release and both artifacts |
| Inno Setup prerequisite? | Build-time only; document `winget install -e --id JRSoftware.InnoSetup` | decided: required on the build machine, never on user machines |
| Config on uninstall? | preserve `%APPDATA%\sodium` | decided: uninstaller leaves user config untouched |
