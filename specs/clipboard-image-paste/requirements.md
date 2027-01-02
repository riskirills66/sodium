# Clipboard image paste — requirements

## Problem

Pasting a clipboard image in the native client silently does nothing unless the client is attached
to a remote SSH target, because local pasted images are discarded and only some bitmap clipboard
formats decode.

## Users

| Who | What they need |
|---|---|
| Native GUI user on a local session | ctrl+v with a screenshot or copied image inserts a usable image file path into the focused pane |
| Native GUI user over SSH | ctrl+v with a clipboard image still uploads it to the remote host and inserts the remote path |

## Requirements

### R1 — Local clipboard image paste

WHEN the user pastes a clipboard image in the native GUI attached to a local session
THE SYSTEM SHALL encode it as PNG, write it to a new unique file named
`pasted-image-<unix_ms>.png` in the system temporary directory, and insert that file's
shell-quoted path into the focused pane with the same paste-path behavior as local file drops.

### R2 — Remote clipboard image paste

WHILE the native GUI is attached to a remote SSH target
WHEN the user pastes a clipboard image
THE SYSTEM SHALL upload the PNG to the remote daemon and insert the remote path as before, and
SHALL NOT create or insert a local temporary path.

### R3 — Clipboard image formats

WHEN the clipboard contains an image THE SYSTEM SHALL prefer a registered `PNG` clipboard format
whose bytes start with the PNG signature, otherwise decode `CF_DIB` or `CF_DIBV5` bitmaps
including 24-bit and 32-bit BI_RGB and bitfield-compressed (BI_BITFIELDS/BI_ALPHABITFIELDS)
formats, treating 32-bit pixels with no alpha channel as opaque; WHEN clipboard text or a file
list is present THE SYSTEM SHALL keep the existing text-first and CF_HDROP handling.

### R4 — Safe failure and unique files

IF the clipboard image cannot be decoded or the local temporary file cannot be written
THEN THE SYSTEM SHALL insert nothing into the pane and show an error, and SHALL never overwrite an
existing temporary file when creating the pasted image file.

## Non-goals

| Not doing | Because |
|---|---|
| image resizing, cropping or re-encoding beyond PNG | the request is to make pasted clipboard images usable, not edit them |
| clipboard image paste in the TUI | the host terminal owns the TUI clipboard |
| deleting pasted temporary files | the OS temporary directory owns cleanup |
| CF_BITMAP-only proprietary clipboard formats | Windows synthesizes CF_DIB conversions for standard bitmap formats |

## Open questions

| Question | Recommended answer | Decision |
|---|---|---|
| Where should a local pasted image go? | a unique temp PNG path inserted like a local dropped file | decided: temp path via PastePaths |
| Which clipboard image formats are needed? | registered PNG plus CF_DIB/CF_DIBV5 (BI_RGB and bitfields) | decided |
| Text plus image clipboard content? | keep text preferred | decided: text first |
