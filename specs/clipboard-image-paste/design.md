# Clipboard image paste — design

## Where the change lives

- `crates/sodium-gui/src/upload.rs` extends `dib_to_png` to parse BI_BITFIELDS color masks and
  adds `write_pasted_image(png_bytes, unix_ms)` that writes an exclusive
  `pasted-image-<unix_ms>.png` in `std::env::temp_dir()` with collision suffixes.
- `crates/sodium-gui/src/chrome/windows.rs` adds clipboard-image reading: registered `PNG`
  format first (signature-checked), then `CF_DIB` and `CF_DIBV5`; `paste_clipboard` hands decoded
  PNG bytes to `WindowState::upload_pasted_image`, which uploads when `remote_ssh` and otherwise
  writes the temp PNG and sends `Message::PastePaths` with its path.
- `crates/sodium-gui/src/chrome/windows.rs` declares `CF_DIBV5` and `RegisterClipboardFormatW`
  in the existing FFI block and shows upload failures in the existing native dialog path.
- `docs/operations.md`, `docs/design-notes.md`, `README.md`, `specs/sodium/requirements.md` and
  `specs/sodium/design.md` describe local pasted-image paths and the supported clipboard formats.

## Clipboard format handling

`paste_clipboard` keeps the existing precedence: `CF_UNICODETEXT` → image → `CF_HDROP`. For an
image while the clipboard is open:

1. `RegisterClipboardFormatW("PNG")`: if available and the bytes start with
   `\x89PNG\r\n\x1a\n`, use them directly as the PNG payload.
2. Otherwise read `CF_DIB` or, when absent, `CF_DIBV5`; decode to RGBA and encode with the
   existing `encode_png_rgba`.

`dib_to_png` accepts:

- 24-bit and 32-bit BI_RGB (top-down or bottom-up), with alpha forced opaque when a 32-bit
  bitmap has no non-zero alpha;
- 16-bit and 32-bit BI_BITFIELDS / BI_ALPHABITFIELDS masks (from the extended header fields or
  the three/four DWORD masks following a 40-byte header), extracting red/green/blue/alpha by
  mask shift and bit width; missing alpha becomes 255.

Malformed, unsupported or truncated bitmaps return `UploadError::UnsupportedImage` and never
inject input. Existing `upload_failure_text` and the native `pending_dialog` message box present
failures.

## Local and remote paths

`WindowState::upload_pasted_image(png_bytes)`:

- remote SSH: unchanged streaming `UploadStart`/`UploadChunk`/`UploadEnd` with
  `pasted-image-<unix_ms>.png`; no local file is created;
- local: `upload::write_pasted_image` creates the file exclusively in the system temporary
  directory (`create_new(true)`, suffix `-1`, `-2`, … on collision) and sends `PastePaths` with
  the path string, so the daemon quotes it for the pane's shell family and brackets it when
  bracketed paste is enabled (existing R87/R88 path).

## Requirement coverage

- R1 — `write_pasted_image`, local branch of `upload_pasted_image`, `Message::PastePaths`.
- R2 — remote branch still uses `UploadCandidate::for_pasted_image` and upload frames.
- R3 — PNG registered format plus `CF_DIB`/`CF_DIBV5` decoding in `paste_clipboard` and
  `dib_to_png`; existing text/CF_HDROP branches stay first/unchanged.
- R4 — exclusive temp creation with collision retries and error dialog; decode errors inject
  nothing.

## Decisions

| Decision | Chosen | Rejected | Because |
|---|---|---|---|
| Local pasted image | save PNG in system temp dir and paste its quoted path | discard image, or inject raw bytes | matches existing local dropped-file path behavior and lets any pane application read the image |
| Image format choice | registered PNG first, then CF_DIB/CF_DIBV5 | DIB only | avoids re-encode loss and covers copy sources that provide transparent PNG directly |
| DIB decoding | 24/32 BI_RGB plus masked 16/32-bit bitfields | only 24/32 BI_RGB | common clipboard and screenshot writers emit V5/bitfield headers |
| Overwrite policy | exclusive create with suffix retry | overwrite same millisecond name | R4 requires no overwrite and unique paths per paste |

## Risks and rollback

- Temporary PNGs remain until the OS temp cleaner runs; they are small and the user asked for
  paste to work rather than cleanup automation.
- A clipboard containing both text and an image keeps pasting text first; this preserves existing
  behavior and avoids surprising text-in-image copy dialogs.
- Rollback: restore the previous `dib_to_png`/`upload_pasted_image` and remove the local temp
  branch and clipboard format fallbacks; no persistent schema changes.
