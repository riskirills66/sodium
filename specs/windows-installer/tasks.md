# Windows installer and portable build — tasks

> One lane; `windows/build.ts`, `windows/sodium.iss`, docs and spec are tightly coupled.

## Lane A — Inno Setup installer and portable build
> Files: `windows/build.ts`, `windows/sodium.iss`, `windows/README.txt`, `package.json`, `README.md`, `docs/operations.md`, `docs/development.md`, `AGENTS.md`, `specs/windows-installer/requirements.md`, `specs/windows-installer/design.md`, `specs/windows-installer/tasks.md`

### T1.1 — Build the setup EXE and portable ZIP from `bun run build`
- Requirement: R1, R2, R3, R4, R5, R6, R7, R8, R9
- Files: `windows/build.ts`, `windows/sodium.iss`, `windows/README.txt`, `package.json`
- Depends on: none
- Verify: `bun run build` → prints `dist\sodium-0.1.0-windows-x86_64-setup.exe` and `dist\sodium-0.1.0-windows-x86_64-portable.zip`; both exist and the portable zip lists the three binaries, `sodium.ico`, `README.txt` and `VERSION`
- Notes: build script locates `ISCC.exe` (env, local/program files, PATH), runs `cargo build --release`, stages payload, zips with `tar.exe`, compiles `windows/sodium.iss`, removes staging. `.iss` uses per-user install, `{olddata};{app}` PATH append with normalized dedupe, Pascal uninstall PATH removal preserving raw entries, shortcut to `sodium-gui.exe`, `ChangesEnvironment=yes`, `CloseApplications=yes`, fixed AppId.

### T1.2 — Document and record the EXE/portable build
- Requirement: R8, R9, R10
- Files: `README.md`, `docs/operations.md`, `docs/development.md`, `AGENTS.md`
- Depends on: T1.1
- Verify: `rg -n "bun run build|setup\\.exe|portable\\.zip|Inno Setup" README.md docs/operations.md docs/development.md AGENTS.md` → all terms present
- Notes: document build prerequisites (Bun 1.4, Inno Setup 6, `tar.exe`), `dist/` outputs, setup/portable behavior, uninstall keeping `%APPDATA%\sodium`, and end users needing no Bun.

### T1.3 — Verify installer and portable artifacts
- Requirement: R1, R2, R3, R4, R5, R6, R7, R8
- Files: `windows/sodium.iss`, `windows/build.ts`
- Depends on: T1.1
- Verify: sandboxed test copy of `windows/sodium.iss` with unique AppId/Start Menu name/isolated HKCU Environment key: silent install appends the install dir to PATH without duplicating or losing `%USERPROFILE%`, creates the shortcut and uninstall entry, and silent uninstall removes all of them while restoring PATH.
- Notes: no real user PATH, Start Menu shortcut or Settings > Apps entry used. `bash scripts/check_gate.sh` remains fmt/clippy/Rust/loop tests; loop test has a pre-existing failure.
