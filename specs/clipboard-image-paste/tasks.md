# Clipboard image paste — tasks

> Base: working tree at protocol v14 with existing native clipboard/upload capture.
> Every task leaves `cargo fmt --check`, clippy and its named tests green.

## Lane A — clipboard image decode, local path paste and docs

> Files: `crates/sodium-gui/src/upload.rs`, `crates/sodium-gui/src/chrome/windows.rs`, `docs/operations.md`, `docs/design-notes.md`, `README.md`, `specs/sodium/requirements.md`, `specs/sodium/design.md`, `TODO.md`

### T1.1 — Decode PNG/DIB/DIBV5 clipboard images and support local temp-path paste

- Requirement: R1, R2, R3, R4
- Files: `crates/sodium-gui/src/upload.rs`, `crates/sodium-gui/src/chrome/windows.rs`
- Depends on: none
- Verify: `cargo test -p sodium-gui upload` and `cargo test -p sodium-gui selection` → DIB bitfield/PNG clipboard decode and temp-path tests pass
- Notes: keep `paste_clipboard` text then image then CF_HDROP precedence; add exclusive `write_pasted_image`; local sessions send `PastePaths`, remote sessions still upload; show errors through `pending_dialog`.

### T1.2 — Document clipboard image paste behavior

- Requirement: R1, R2, R3, R4
- Files: `docs/operations.md`, `docs/design-notes.md`, `README.md`, `specs/sodium/requirements.md`, `specs/sodium/design.md`, `TODO.md`
- Depends on: T1.1
- Verify: `python .agents/skills/specs/references/spec-check.py specs/clipboard-image-paste` → `ok`; `bash scripts/check_gate.sh` → `all checks passed`
- Notes: document local pasted-image temp path and PNG/DIBV5/bitfield clipboard formats; mark the TODO item done.

## Execution log

- 2027-01-02 — Local clipboard image paste via exclusive temp PNG + `PastePaths`, CF_DIBV5 and
  bitfield decoding, registered PNG support, docs and tests.
