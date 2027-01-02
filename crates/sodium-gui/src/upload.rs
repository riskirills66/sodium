//! Native-only upload capture helpers: drop/clipboard filtering, DIB-to-PNG encoding, image
//! naming and upload framing (R21–R23, R80).

use std::fmt;
use std::io::Write;
use std::path::{Path, PathBuf};

use sodium_proto::{MAX_UPLOAD_CHUNK_LEN, Message, UploadStart};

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

/// Write PNG bytes to a new exclusive `pasted-image-<unix_ms>.png` in the system temp dir.
pub fn write_pasted_image(png_bytes: &[u8], unix_ms: u64) -> Result<PathBuf, UploadError> {
    let base = pasted_image_name(unix_ms);
    let dir = std::env::temp_dir();
    for attempt in 0u32..1024 {
        let name = if attempt == 0 {
            base.clone()
        } else {
            let stem = base.strip_suffix(".png").unwrap_or(&base);
            format!("{stem}-{attempt}.png")
        };
        let path = dir.join(name);
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(mut file) => {
                if let Err(error) = file.write_all(png_bytes).and_then(|()| file.flush()) {
                    drop(file);
                    let _ = std::fs::remove_file(&path);
                    return Err(UploadError::Io(error.to_string()));
                }
                return Ok(path);
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(UploadError::Io(error.to_string())),
        }
    }
    Err(UploadError::Io(
        "could not create a unique pasted image file".to_string(),
    ))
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

/// Decode a clipboard `CF_DIB`/`CF_DIBV5` bitmap (24/32-bit BI_RGB or 16/32-bit bitfields)
/// into RGBA and encode it as PNG.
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
    let width_raw = i32_le(dib, 4);
    let height_raw = i32_le(dib, 8);
    let planes = u16_le(dib, 12);
    let bit_count = u16_le(dib, 14);
    let compression = u32_le(dib, 16);
    if width_raw <= 0 || height_raw == 0 || planes != 1 {
        return Err(UploadError::UnsupportedImage(
            "unsupported DIB format".to_string(),
        ));
    }
    if !matches!(bit_count, 16 | 24 | 32) {
        return Err(UploadError::UnsupportedImage(
            "only 16-bit, 24-bit and 32-bit DIB bitmaps are supported".to_string(),
        ));
    }
    let mut mask_bytes = 0usize;
    let (r_mask, g_mask, b_mask, a_mask) = match compression {
        0 => {
            if bit_count == 16 {
                (0x7c00, 0x03e0, 0x001f, 0)
            } else if bit_count == 24 {
                (0x00ff_0000, 0x0000_ff00, 0x0000_00ff, 0)
            } else {
                (0x00ff_0000, 0x0000_ff00, 0x0000_00ff, 0xff00_0000)
            }
        }
        3 | 6 => {
            if header_size >= 52 {
                let red = u32_le(dib, 40);
                let green = u32_le(dib, 44);
                let blue = u32_le(dib, 48);
                let alpha = if header_size >= 56 {
                    u32_le(dib, 52)
                } else {
                    0
                };
                (red, green, blue, alpha)
            } else {
                mask_bytes = if compression == 6 { 16 } else { 12 };
                if dib.len() < header_size + mask_bytes {
                    return Err(UploadError::UnsupportedImage(
                        "truncated DIB masks".to_string(),
                    ));
                }
                let red = u32_le(dib, header_size);
                let green = u32_le(dib, header_size + 4);
                let blue = u32_le(dib, header_size + 8);
                let alpha = if compression == 6 {
                    u32_le(dib, header_size + 12)
                } else {
                    0
                };
                (red, green, blue, alpha)
            }
        }
        _ => {
            return Err(UploadError::UnsupportedImage(
                "unsupported DIB compression".to_string(),
            ));
        }
    };
    let width = width_raw as usize;
    let top_down = height_raw < 0;
    let height = height_raw.unsigned_abs() as usize;
    let bytes_per_pixel = usize::from(bit_count / 8);
    let stride = (width * usize::from(bit_count)).div_ceil(32) * 4;
    let data_start = header_size + mask_bytes;
    let needed = stride
        .checked_mul(height)
        .and_then(|size| size.checked_add(data_start))
        .ok_or_else(|| UploadError::UnsupportedImage("invalid DIB size".to_string()))?;
    if dib.len() < needed {
        return Err(UploadError::UnsupportedImage(
            "truncated DIB pixels".to_string(),
        ));
    }
    let (r_shift, r_width) = mask_bits(r_mask);
    let (g_shift, g_width) = mask_bits(g_mask);
    let (b_shift, b_width) = mask_bits(b_mask);
    let (a_shift, a_width) = mask_bits(a_mask);
    let mut rgba = vec![0u8; width * height * 4];
    let mut has_alpha = false;
    for y in 0..height {
        let source_row = if top_down { y } else { height - 1 - y };
        let row_start = data_start + source_row * stride;
        for x in 0..width {
            let pixel = row_start + x * bytes_per_pixel;
            let value = match bytes_per_pixel {
                2 => u32::from(u16::from_le_bytes([dib[pixel], dib[pixel + 1]])),
                3 => {
                    u32::from(dib[pixel])
                        | (u32::from(dib[pixel + 1]) << 8)
                        | (u32::from(dib[pixel + 2]) << 16)
                }
                _ => {
                    u32::from_le_bytes([dib[pixel], dib[pixel + 1], dib[pixel + 2], dib[pixel + 3]])
                }
            };
            let alpha = if a_width == 0 {
                255
            } else {
                mask_value(value, a_shift, a_width)
            };
            if a_width != 0 && alpha != 0 {
                has_alpha = true;
            }
            let dest = (y * width + x) * 4;
            rgba[dest] = mask_value(value, r_shift, r_width);
            rgba[dest + 1] = mask_value(value, g_shift, g_width);
            rgba[dest + 2] = mask_value(value, b_shift, b_width);
            rgba[dest + 3] = alpha;
        }
    }
    if !has_alpha {
        for pixel in rgba.as_chunks_mut::<4>().0 {
            pixel[3] = 255;
        }
    }
    encode_png_rgba(width as u32, height as u32, &rgba)
}

fn mask_bits(mask: u32) -> (u32, u32) {
    if mask == 0 {
        return (0, 0);
    }
    let shift = mask.trailing_zeros();
    let width = (mask >> shift).count_ones();
    (shift, width)
}

fn mask_value(pixel: u32, shift: u32, width: u32) -> u8 {
    if width == 0 {
        return 0;
    }
    let raw = if width >= 32 {
        pixel >> shift
    } else {
        (pixel >> shift) & ((1u32 << width) - 1)
    };
    if width >= 8 {
        (raw >> (width - 8)) as u8
    } else {
        (raw * 255 / ((1u32 << width) - 1)) as u8
    }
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
            std::env::temp_dir().join(format!("sodium-gui-upload-{tag}-{}", std::process::id()));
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

    fn decode_png_pixels(png: &[u8]) -> (u32, u32, Vec<u8>) {
        let decoder = png::Decoder::new(std::io::Cursor::new(png));
        let mut reader = decoder.read_info().expect("png header");
        let mut buffer = vec![0u8; reader.output_buffer_size().expect("size")];
        let info = reader.next_frame(&mut buffer).expect("frame");
        (
            info.width,
            info.height,
            buffer[..info.buffer_size()].to_vec(),
        )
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

        // 40-byte header with BI_BITFIELDS masks following the header, no alpha mask.
        let mut bitfields = Vec::new();
        bitfields.extend_from_slice(&40u32.to_le_bytes());
        bitfields.extend_from_slice(&1i32.to_le_bytes());
        bitfields.extend_from_slice(&(-1i32).to_le_bytes());
        bitfields.extend_from_slice(&1u16.to_le_bytes());
        bitfields.extend_from_slice(&32u16.to_le_bytes());
        bitfields.extend_from_slice(&3u32.to_le_bytes());
        bitfields.extend_from_slice(&0u32.to_le_bytes());
        bitfields.extend_from_slice(&[0u8; 16]);
        bitfields.extend_from_slice(&0x00ff_0000u32.to_le_bytes());
        bitfields.extend_from_slice(&0x0000_ff00u32.to_le_bytes());
        bitfields.extend_from_slice(&0x0000_00ffu32.to_le_bytes());
        bitfields.extend_from_slice(&[0x33, 0x22, 0x11, 0x00]);
        let (_, _, pixels) = decode_png_pixels(&dib_to_png(&bitfields).expect("bitfields png"));
        assert_eq!(pixels, vec![0x11, 0x22, 0x33, 255]);

        // BITMAPV5HEADER masks including alpha by left shifts inside the header.
        let mut v5 = Vec::new();
        v5.extend_from_slice(&124u32.to_le_bytes());
        v5.extend_from_slice(&1i32.to_le_bytes());
        v5.extend_from_slice(&(-1i32).to_le_bytes());
        v5.extend_from_slice(&1u16.to_le_bytes());
        v5.extend_from_slice(&32u16.to_le_bytes());
        v5.extend_from_slice(&3u32.to_le_bytes());
        v5.extend_from_slice(&0u32.to_le_bytes());
        v5.extend_from_slice(&[0u8; 16]);
        v5.extend_from_slice(&0x0000_00ffu32.to_le_bytes());
        v5.extend_from_slice(&0x0000_ff00u32.to_le_bytes());
        v5.extend_from_slice(&0x00ff_0000u32.to_le_bytes());
        v5.extend_from_slice(&0xff00_0000u32.to_le_bytes());
        v5.resize(124, 0);
        v5.extend_from_slice(&[0xdd, 0xcc, 0xbb, 0xaa]);
        let (_, _, pixels) = decode_png_pixels(&dib_to_png(&v5).expect("v5 png"));
        assert_eq!(pixels, vec![0xdd, 0xcc, 0xbb, 0xaa]);

        // 16-bit BI_BITFIELDS with RGB565 masks.
        let mut rgb565 = Vec::new();
        rgb565.extend_from_slice(&40u32.to_le_bytes());
        rgb565.extend_from_slice(&1i32.to_le_bytes());
        rgb565.extend_from_slice(&(-1i32).to_le_bytes());
        rgb565.extend_from_slice(&1u16.to_le_bytes());
        rgb565.extend_from_slice(&16u16.to_le_bytes());
        rgb565.extend_from_slice(&3u32.to_le_bytes());
        rgb565.extend_from_slice(&0u32.to_le_bytes());
        rgb565.extend_from_slice(&[0u8; 16]);
        rgb565.extend_from_slice(&0xf800u32.to_le_bytes());
        rgb565.extend_from_slice(&0x07e0u32.to_le_bytes());
        rgb565.extend_from_slice(&0x001fu32.to_le_bytes());
        rgb565.extend_from_slice(&[0x00, 0xf8, 0, 0]);
        let (_, _, pixels) = decode_png_pixels(&dib_to_png(&rgb565).expect("rgb565 png"));
        assert_eq!(pixels, vec![255, 0, 0, 255]);
    }

    #[test]
    fn writes_unique_pasted_image_files_without_overwrite() {
        let stamp = 0x7f00_0000_0000 | u64::from(std::process::id());
        let first = write_pasted_image(b"first-png", stamp).expect("first image");
        let second = write_pasted_image(b"second-png", stamp).expect("second image");
        assert_ne!(first, second);
        assert_eq!(std::fs::read(&first).expect("first read"), b"first-png");
        assert_eq!(std::fs::read(&second).expect("second read"), b"second-png");
        assert!(
            first
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("pasted-image-") && name.ends_with(".png"))
        );
        let _ = std::fs::remove_file(first);
        let _ = std::fs::remove_file(second);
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
