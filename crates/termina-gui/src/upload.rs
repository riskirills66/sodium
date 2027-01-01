//! Native-only upload capture helpers: drop/clipboard filtering, DIB-to-PNG encoding, image
//! naming and upload framing (R21–R23, R80).

use std::fmt;
use std::path::{Path, PathBuf};

use termina_proto::{MAX_UPLOAD_CHUNK_LEN, Message, UploadStart};

/// A failed upload preparation on the client side.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UploadError {
    Io(String),
    UnsupportedImage(String),
}

impl fmt::Display for UploadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            UploadError::Io(detail) => write!(f, "upload failed: {detail}"),
            UploadError::UnsupportedImage(detail) => write!(f, "upload failed: {detail}"),
        }
    }
}

impl std::error::Error for UploadError {}

/// One file or image ready to stream to the daemon.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UploadCandidate {
    pub name: String,
    pub bytes: Vec<u8>,
}

impl UploadCandidate {
    pub fn for_file(path: &Path) -> Result<Self, UploadError> {
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("upload")
            .to_string();
        let bytes = std::fs::read(path).map_err(|error| UploadError::Io(error.to_string()))?;
        Ok(Self { name, bytes })
    }

    pub fn for_pasted_image(png_bytes: Vec<u8>, unix_ms: u64) -> Self {
        Self {
            name: pasted_image_name(unix_ms),
            bytes: png_bytes,
        }
    }
}

/// Client uploads only exist while attached to a remote SSH target; local drops are ignored.
pub fn upload_allowed(remote_ssh: bool) -> bool {
    remote_ssh
}

/// Any regular file is accepted; directories and missing paths are ignored.
pub fn is_upload_file(path: &Path) -> bool {
    std::fs::metadata(path)
        .map(|metadata| metadata.is_file())
        .unwrap_or(false)
}

/// Filter `WM_DROPFILES`/`CF_HDROP` paths down to regular files.
pub fn filter_file_paths<I>(paths: I) -> Vec<PathBuf>
where
    I: IntoIterator<Item = PathBuf>,
{
    paths
        .into_iter()
        .filter(|path| is_upload_file(path))
        .collect()
}

/// Name used for a clipboard image encoded to PNG.
pub fn pasted_image_name(unix_ms: u64) -> String {
    format!("pasted-image-{unix_ms}.png")
}

/// Text paste is sent as a paste message so the daemon applies the terminal's bracketed paste
/// mode and bypasses the keymap.
pub fn paste_text_message(text: &str) -> Message {
    Message::Paste {
        text: text.to_string(),
    }
}

/// Typed text goes straight to the PTY as literal input, never through the keymap.
pub fn typed_text_message(text: &str) -> Message {
    Message::Input {
        bytes: text.as_bytes().to_vec(),
    }
}

/// Client-side display text for a failed upload result (`upload failed: <detail>`).
pub fn upload_failure_text(detail: &str) -> String {
    format!("upload failed: {detail}")
}

/// Encode an RGBA buffer as PNG (used for clipboard bitmap uploads).
pub fn encode_png_rgba(width: u32, height: u32, rgba: &[u8]) -> Result<Vec<u8>, UploadError> {
    if width == 0
        || height == 0
        || rgba.len()
            < (width as usize)
                .saturating_mul(height as usize)
                .saturating_mul(4)
    {
        return Err(UploadError::UnsupportedImage(
            "invalid image dimensions".to_string(),
        ));
    }
    let mut png_bytes = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut png_bytes, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder
            .write_header()
            .map_err(|error| UploadError::Io(error.to_string()))?;
        writer
            .write_image_data(&rgba[..(width as usize * height as usize * 4)])
            .map_err(|error| UploadError::Io(error.to_string()))?;
    }
    Ok(png_bytes)
}

/// Decode an uncompressed 24/32-bit `CF_DIB` clipboard bitmap into RGBA and encode it as PNG.
pub fn dib_to_png(dib: &[u8]) -> Result<Vec<u8>, UploadError> {
    if dib.len() < 40 {
        return Err(UploadError::UnsupportedImage(
            "truncated DIB header".to_string(),
        ));
    }
    let header_size = u32_le(dib, 0) as usize;
    if header_size < 40 || header_size > dib.len() {
        return Err(UploadError::UnsupportedImage(
            "invalid DIB header".to_string(),
        ));
    }
    let width = i32_le(dib, 4);
    let height_raw = i32_le(dib, 8);
    let planes = u16_le(dib, 12);
    let bit_count = u16_le(dib, 14);
    let compression = u32_le(dib, 16);
    if width <= 0 || height_raw == 0 || planes != 1 || compression != 0 {
        return Err(UploadError::UnsupportedImage(
            "unsupported DIB format".to_string(),
        ));
    }
    if bit_count != 24 && bit_count != 32 {
        return Err(UploadError::UnsupportedImage(
            "only 24-bit and 32-bit DIB bitmaps are supported".to_string(),
        ));
    }
    let width = width as usize;
    let top_down = height_raw < 0;
    let height = height_raw.unsigned_abs() as usize;
    let bytes_per_pixel = usize::from(bit_count / 8);
    let stride = (width * usize::from(bit_count)).div_ceil(32) * 4;
    let palette_bytes = if bit_count <= 8 {
        (1usize << bit_count) * 4
    } else {
        0
    };
    let data_start = header_size + palette_bytes;
    let needed = stride
        .checked_mul(height)
        .and_then(|size| size.checked_add(data_start))
        .ok_or_else(|| UploadError::UnsupportedImage("invalid DIB size".to_string()))?;
    if dib.len() < needed {
        return Err(UploadError::UnsupportedImage(
            "truncated DIB pixels".to_string(),
        ));
    }
    let mut rgba = vec![0u8; width * height * 4];
    let mut has_alpha = false;
    for y in 0..height {
        let source_row = if top_down { y } else { height - 1 - y };
        let row_start = data_start + source_row * stride;
        for x in 0..width {
            let pixel = row_start + x * bytes_per_pixel;
            let b = dib[pixel];
            let g = dib[pixel + 1];
            let r = dib[pixel + 2];
            let a = if bytes_per_pixel == 4 {
                dib[pixel + 3]
            } else {
                255
            };
            if a != 0 {
                has_alpha = true;
            }
            let dest = (y * width + x) * 4;
            rgba[dest] = r;
            rgba[dest + 1] = g;
            rgba[dest + 2] = b;
            rgba[dest + 3] = a;
        }
    }
    if bytes_per_pixel == 4 && !has_alpha {
        for pixel in rgba.as_chunks_mut::<4>().0 {
            pixel[3] = 255;
        }
    }
    encode_png_rgba(width as u32, height as u32, &rgba)
}

fn u16_le(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([bytes[offset], bytes[offset + 1]])
}

fn u32_le(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
    ])
}

fn i32_le(bytes: &[u8], offset: usize) -> i32 {
    u32_le(bytes, offset) as i32
}

/// Compute the SHA-256 digest sent in `UploadStart` (FIPS 180-4).
pub fn sha256(data: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut state: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut padded = data.to_vec();
    padded.push(0x80);
    while padded.len() % 64 != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());
    for block in padded.as_chunks::<64>().0 {
        let mut w = [0u32; 64];
        for (index, word) in w.iter_mut().take(16).enumerate() {
            let offset = index * 4;
            *word = u32::from_be_bytes([
                block[offset],
                block[offset + 1],
                block[offset + 2],
                block[offset + 3],
            ]);
        }
        for index in 16..64 {
            let s0 = w[index - 15].rotate_right(7)
                ^ w[index - 15].rotate_right(18)
                ^ (w[index - 15] >> 3);
            let s1 = w[index - 2].rotate_right(17)
                ^ w[index - 2].rotate_right(19)
                ^ (w[index - 2] >> 10);
            w[index] = w[index - 16]
                .wrapping_add(s0)
                .wrapping_add(w[index - 7])
                .wrapping_add(s1);
        }
        let mut a = state;
        for index in 0..64 {
            let s1 = a[4].rotate_right(6) ^ a[4].rotate_right(11) ^ a[4].rotate_right(25);
            let ch = (a[4] & a[5]) ^ (!a[4] & a[6]);
            let temp1 = a[7]
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[index])
                .wrapping_add(w[index]);
            let s0 = a[0].rotate_right(2) ^ a[0].rotate_right(13) ^ a[0].rotate_right(22);
            let maj = (a[0] & a[1]) ^ (a[0] & a[2]) ^ (a[1] & a[2]);
            let temp2 = s0.wrapping_add(maj);
            a[7] = a[6];
            a[6] = a[5];
            a[5] = a[4];
            a[4] = a[3].wrapping_add(temp1);
            a[3] = a[2];
            a[2] = a[1];
            a[1] = a[0];
            a[0] = temp1.wrapping_add(temp2);
        }
        for (slot, value) in state.iter_mut().zip(a) {
            *slot = slot.wrapping_add(value);
        }
    }
    let mut digest = [0u8; 32];
    for (index, word) in state.iter().enumerate() {
        digest[index * 4..index * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    digest
}

/// Stream one upload as sequential protocol frames within the daemon's chunk limit.
pub fn upload_messages(id: u32, candidate: &UploadCandidate) -> Vec<Message> {
    let mut messages = Vec::new();
    messages.push(Message::UploadStart(UploadStart {
        id,
        name: candidate.name.clone(),
        sha256: sha256(&candidate.bytes),
        len: candidate.bytes.len() as u64,
    }));
    for chunk in candidate.bytes.chunks(MAX_UPLOAD_CHUNK_LEN) {
        messages.push(Message::UploadChunk {
            id,
            bytes: chunk.to_vec(),
        });
    }
    messages.push(Message::UploadEnd { id });
    messages
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("termina-gui-upload-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    #[test]
    fn filters_drops_to_regular_files_of_any_type() {
        let dir = temp_dir("filter");
        let doc = dir.join("report.txt");
        let image = dir.join("photo.png");
        let plain = dir.join("script.sh");
        let nested = dir.join("folder");
        std::fs::write(&doc, b"hello").expect("write");
        std::fs::write(&image, [0x89, b'P', b'N', b'G']).expect("write");
        std::fs::write(&plain, b"echo hi").expect("write");
        std::fs::create_dir_all(&nested).expect("dir");
        let kept = filter_file_paths(vec![
            doc.clone(),
            image.clone(),
            plain.clone(),
            nested,
            dir.join("missing"),
        ]);
        assert_eq!(kept, vec![doc, image, plain]);
        assert!(is_upload_file(&dir.join("report.txt")));
        assert!(!is_upload_file(&dir.join("folder")));
        assert!(!upload_allowed(false));
        assert!(upload_allowed(true));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn names_pasted_images_and_encodes_dib_to_png() {
        assert_eq!(
            pasted_image_name(1_700_000_000_000),
            "pasted-image-1700000000000.png"
        );
        // 2x1 top-down 32-bit BI_RGB DIB: one red pixel then opaque green.
        let mut dib = Vec::new();
        dib.extend_from_slice(&40u32.to_le_bytes());
        dib.extend_from_slice(&2i32.to_le_bytes());
        dib.extend_from_slice(&(-1i32).to_le_bytes());
        dib.extend_from_slice(&1u16.to_le_bytes());
        dib.extend_from_slice(&32u16.to_le_bytes());
        dib.extend_from_slice(&0u32.to_le_bytes());
        dib.extend_from_slice(&0u32.to_le_bytes());
        dib.extend_from_slice(&[0u8; 16]);
        dib.extend_from_slice(&[0, 0, 255, 255]);
        dib.extend_from_slice(&[0, 255, 0, 255]);
        let png = dib_to_png(&dib).expect("png");
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
        let decoder = png::Decoder::new(std::io::Cursor::new(&png[..]));
        let mut reader = decoder.read_info().expect("png header");
        let mut buffer = vec![0u8; reader.output_buffer_size().expect("size")];
        let info = reader.next_frame(&mut buffer).expect("frame");
        assert_eq!(
            &buffer[..info.buffer_size()],
            &[255, 0, 0, 255, 0, 255, 0, 255]
        );
        assert!(dib_to_png(b"short").is_err());
        let candidate = UploadCandidate::for_pasted_image(png, 42);
        assert_eq!(candidate.name, "pasted-image-42.png");
    }

    #[test]
    fn upload_frames_use_sha256_and_chunk_limit() {
        assert_eq!(
            sha256(b"abc"),
            [
                0xba, 0x78, 0x16, 0xbf, 0x8f, 0x01, 0xcf, 0xea, 0x41, 0x41, 0x40, 0xde, 0x5d, 0xae,
                0x22, 0x23, 0xb0, 0x03, 0x61, 0xa3, 0x96, 0x17, 0x7a, 0x9c, 0xb4, 0x10, 0xff, 0x61,
                0xf2, 0x00, 0x15, 0xad
            ]
        );
        let candidate = UploadCandidate {
            name: "data.bin".to_string(),
            bytes: vec![7u8; MAX_UPLOAD_CHUNK_LEN + 10],
        };
        let messages = upload_messages(9, &candidate);
        assert_eq!(messages.len(), 4);
        match &messages[0] {
            Message::UploadStart(start) => {
                assert_eq!(start.id, 9);
                assert_eq!(start.name, "data.bin");
                assert_eq!(start.len, candidate.bytes.len() as u64);
                assert_eq!(start.sha256, sha256(&candidate.bytes));
            }
            other => panic!("expected UploadStart, got {other:?}"),
        }
        assert!(
            matches!(&messages[1], Message::UploadChunk { id: 9, bytes } if bytes.len() == MAX_UPLOAD_CHUNK_LEN)
        );
        assert!(matches!(&messages[2], Message::UploadChunk { id: 9, bytes } if bytes.len() == 10));
        assert_eq!(messages[3], Message::UploadEnd { id: 9 });
        assert_eq!(
            paste_text_message("hi"),
            Message::Paste {
                text: "hi".to_string()
            }
        );
        assert_eq!(
            typed_text_message("hi"),
            Message::Input {
                bytes: b"hi".to_vec()
            }
        );
        assert_eq!(
            upload_failure_text("upload too large"),
            "upload failed: upload too large"
        );
    }
}
