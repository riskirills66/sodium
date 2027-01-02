//! Kitty graphics detection, upload, placement and source-crop clipping (R19, R20).

use sodium_proto::{GraphicsImage, GraphicsPlace};

use crate::render::Screen;

/// One Kitty graphics protocol query, sent once on attach to detect support.
pub fn query_sequence() -> Vec<u8> {
    b"\x1b_Gi=31,s=1,v=1,a=q,t=d,f=24;AAAA\x1b\\".to_vec()
}

/// Whether the host terminal answered the Kitty graphics query with `OK`.
pub fn parse_query_response(bytes: &[u8]) -> bool {
    let mut index = 0;
    while let Some(found) = find(&bytes[index..], b"\x1b_G") {
        let start = index + found + 3;
        let Some(semi_rel) = bytes[start..].iter().position(|byte| *byte == b';') else {
            break;
        };
        let payload = &bytes[start + semi_rel + 1..];
        if payload.starts_with(b"OK") {
            return true;
        }
        index = start + semi_rel + 1;
    }
    false
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

pub(crate) fn base64_encode(bytes: &[u8]) -> Vec<u8> {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = Vec::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0];
        let b1 = *chunk.get(1).unwrap_or(&0);
        let b2 = *chunk.get(2).unwrap_or(&0);
        out.push(TABLE[usize::from(b0 >> 2)]);
        out.push(TABLE[usize::from(((b0 & 0x03) << 4) | (b1 >> 4))]);
        if chunk.len() > 1 {
            out.push(TABLE[usize::from(((b1 & 0x0f) << 2) | (b2 >> 6))]);
        } else {
            out.push(b'=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[usize::from(b2 & 0x3f)]);
        } else {
            out.push(b'=');
        }
    }
    out
}

/// Encode one complete RGBA image as Kitty `a=t` chunks (f=32 raw RGBA).
pub fn encode_transmit(image_id: u32, width_px: u32, height_px: u32, rgba: &[u8]) -> Vec<u8> {
    const CHUNK_CHARS: usize = 4096;
    let encoded = base64_encode(rgba);
    let chunks: Vec<&[u8]> = encoded.chunks(CHUNK_CHARS).collect();
    if chunks.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for (index, chunk) in chunks.iter().enumerate() {
        out.extend_from_slice(b"\x1b_G");
        if index == 0 {
            out.extend_from_slice(
                format!("a=t,f=32,s={width_px},v={height_px},i={image_id},q=2").as_bytes(),
            );
            if chunks.len() > 1 {
                out.extend_from_slice(b",m=1");
            }
        } else if index + 1 == chunks.len() {
            out.extend_from_slice(b"m=0");
        } else {
            out.extend_from_slice(b"m=1");
        }
        out.push(b';');
        out.extend_from_slice(chunk);
        out.extend_from_slice(b"\x1b\\");
    }
    out
}

/// A rectangle in 0-based composed-grid cells.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CellRect {
    pub x: u16,
    pub y: u16,
    pub width: u16,
    pub height: u16,
}

impl CellRect {
    pub fn right(self) -> u32 {
        u32::from(self.x) + u32::from(self.width)
    }

    pub fn bottom(self) -> u32 {
        u32::from(self.y) + u32::from(self.height)
    }

    pub fn contains(self, col: u16, row: u16) -> bool {
        col >= self.x
            && row >= self.y
            && u32::from(col) < self.right()
            && u32::from(row) < self.bottom()
    }

    fn intersect(self, other: CellRect) -> Option<CellRect> {
        let left = u32::from(self.x).max(u32::from(other.x));
        let top = u32::from(self.y).max(u32::from(other.y));
        let right = self.right().min(other.right());
        let bottom = self.bottom().min(other.bottom());
        if left >= right || top >= bottom {
            return None;
        }
        Some(CellRect {
            x: left as u16,
            y: top as u16,
            width: (right - left) as u16,
            height: (bottom - top) as u16,
        })
    }
}

fn is_divider(text: &str) -> bool {
    matches!(
        text,
        "│" | "─" | "┼" | "├" | "┤" | "┬" | "┴" | "┌" | "┐" | "└" | "┘"
    )
}

/// Derive pane rectangles from the composed grid's box-drawing divider cells.
///
/// The tab bar row (if any) is excluded; each flood-filled region of non-divider cells is a
/// pane rectangle.
pub fn pane_rects(screen: &Screen, tab_bar_row: Option<u16>) -> Vec<CellRect> {
    if screen.cols == 0 || screen.rows == 0 {
        return Vec::new();
    }
    let cols = usize::from(screen.cols);
    let rows = usize::from(screen.rows);
    let mut divider = vec![false; cols * rows];
    for row in 0..rows {
        if tab_bar_row == Some(row as u16) {
            for col in 0..cols {
                divider[row * cols + col] = true;
            }
            continue;
        }
        for col in 0..cols {
            if let Some(cell) = screen.cell(row as u16, col as u16) {
                divider[row * cols + col] = is_divider(&cell.text);
            }
        }
    }
    let mut seen = vec![false; cols * rows];
    let mut rects = Vec::new();
    for row in 0..rows {
        for col in 0..cols {
            let start = row * cols + col;
            if divider[start] || seen[start] {
                continue;
            }
            let mut stack = vec![(row, col)];
            seen[start] = true;
            let mut min_col = col;
            let mut max_col = col;
            let mut min_row = row;
            let mut max_row = row;
            let mut count = 0usize;
            while let Some((y, x)) = stack.pop() {
                count += 1;
                min_col = min_col.min(x);
                max_col = max_col.max(x);
                min_row = min_row.min(y);
                max_row = max_row.max(y);
                for (nx, ny) in neighbours(x, y, cols, rows) {
                    let index = ny * cols + nx;
                    if !divider[index] && !seen[index] {
                        seen[index] = true;
                        stack.push((ny, nx));
                    }
                }
            }
            let width = max_col - min_col + 1;
            let height = max_row - min_row + 1;
            if width * height == count {
                rects.push(CellRect {
                    x: min_col as u16,
                    y: min_row as u16,
                    width: width as u16,
                    height: height as u16,
                });
            }
        }
    }
    rects
}

fn neighbours(x: usize, y: usize, cols: usize, rows: usize) -> Vec<(usize, usize)> {
    let mut out = Vec::with_capacity(4);
    if x > 0 {
        out.push((x - 1, y));
    }
    if y > 0 {
        out.push((x, y - 1));
    }
    if x + 1 < cols {
        out.push((x + 1, y));
    }
    if y + 1 < rows {
        out.push((x, y + 1));
    }
    out
}

/// Pixel source crop for a placement clipped by its pane rectangle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SourceCrop {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

/// A placement translated to host grid cells with a pane-clipped source rectangle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClippedPlacement {
    pub image_id: u32,
    pub placement_id: u32,
    pub col: u16,
    pub row: u16,
    pub cols: u32,
    pub rows: u32,
    pub off_x_px: i32,
    pub off_y_px: i32,
    pub z: i32,
    pub source: SourceCrop,
}

/// Clip a placement to the pane containing its origin and to the grid, computing the Kitty
/// source crop in image pixels. Returns `None` when nothing of the placement remains visible.
pub fn clip_placement(
    place: &GraphicsPlace,
    panes: &[CellRect],
    grid: CellRect,
    image_px: (u32, u32),
) -> Option<ClippedPlacement> {
    if place.cols == 0 || place.rows == 0 || grid.width == 0 || grid.height == 0 {
        return None;
    }
    let raw = CellRect {
        x: place.col.clamp(0, i32::from(u16::MAX)) as u16,
        y: place.row.clamp(0, i32::from(u16::MAX)) as u16,
        width: place.cols.min(u32::from(u16::MAX)) as u16,
        height: place.rows.min(u32::from(u16::MAX)) as u16,
    };
    let pane = panes
        .iter()
        .filter(|pane| pane.contains(raw.x, raw.y))
        .max_by_key(|pane| u32::from(pane.width) * u32::from(pane.height))
        .copied()
        .unwrap_or(grid);
    let clip = raw.intersect(pane)?.intersect(grid)?;
    let width_px = if place.source_width > 0 {
        place.source_width
    } else {
        image_px.0.max(1)
    };
    let height_px = if place.source_height > 0 {
        place.source_height
    } else {
        image_px.1.max(1)
    };
    let left = u32::from(clip.x) - u32::from(raw.x);
    let top = u32::from(clip.y) - u32::from(raw.y);
    let crop_x = place.source_x + scale_dimension(width_px, left, place.cols);
    let crop_y = place.source_y + scale_dimension(height_px, top, place.rows);
    let crop_w = scale_dimension(width_px, u32::from(clip.width), place.cols)
        .max(1)
        .min(
            width_px
                .saturating_sub(scale_dimension(width_px, left, place.cols))
                .max(1),
        );
    let crop_h = scale_dimension(height_px, u32::from(clip.height), place.rows)
        .max(1)
        .min(
            height_px
                .saturating_sub(scale_dimension(height_px, top, place.rows))
                .max(1),
        );
    Some(ClippedPlacement {
        image_id: place.image_id,
        placement_id: place.placement_id,
        col: clip.x,
        row: clip.y,
        cols: u32::from(clip.width),
        rows: u32::from(clip.height),
        off_x_px: if left == 0 { place.off_x_px } else { 0 },
        off_y_px: if top == 0 { place.off_y_px } else { 0 },
        z: place.z,
        source: SourceCrop {
            x: crop_x,
            y: crop_y,
            width: crop_w,
            height: crop_h,
        },
    })
}

fn scale_dimension(total: u32, part: u32, divisions: u32) -> u32 {
    if divisions == 0 {
        return 0;
    }
    ((u64::from(total) * u64::from(part)) / u64::from(divisions)) as u32
}

/// Kitty `a=p` sequence placing one clipped image at 1-based host grid cells.
pub fn place_sequence(placement: &ClippedPlacement) -> Vec<u8> {
    let mut command = format!(
        "\x1b[{};{}H\x1b_Ga=p,i={},p={},c={},r={},x={},y={},w={},h={},X={},Y={},z={},C=1,q=2\x1b\\",
        placement.row + 1,
        placement.col + 1,
        placement.image_id,
        placement.placement_id,
        placement.cols,
        placement.rows,
        placement.source.x,
        placement.source.y,
        placement.source.width,
        placement.source.height,
        placement.off_x_px.max(0),
        placement.off_y_px.max(0),
        placement.z,
    );
    command.shrink_to_fit();
    command.into_bytes()
}

/// Kitty deletion of one placement.
pub fn delete_placement_sequence(image_id: u32, placement_id: u32) -> Vec<u8> {
    format!("\x1b_Ga=d,d=i,i={image_id},p={placement_id},q=2\x1b\\").into_bytes()
}

/// Kitty deletion of an image and every placement of it.
pub fn delete_image_sequence(image_id: u32) -> Vec<u8> {
    format!("\x1b_Ga=d,d=I,i={image_id},q=2\x1b\\").into_bytes()
}

/// Whether an incoming `GraphicsImage` chunk completes the image payload.
pub fn apply_image_chunk(pending: &mut PendingImage, chunk: &GraphicsImage) -> bool {
    if pending.total_len != chunk.total_len
        || pending.width_px != chunk.width_px
        || pending.height_px != chunk.height_px
    {
        *pending = PendingImage::new(chunk);
    }
    let start = chunk.offset as usize;
    let end = start.saturating_add(chunk.bytes.len());
    if end <= pending.rgba.len() {
        pending.rgba[start..end].copy_from_slice(&chunk.bytes);
    }
    pending.received = pending.received.max(end);
    chunk.done
}

/// In-progress RGBA image reassembly from protocol chunks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingImage {
    pub width_px: u32,
    pub height_px: u32,
    pub total_len: u32,
    pub rgba: Vec<u8>,
    pub received: usize,
}

impl PendingImage {
    pub fn new(image: &GraphicsImage) -> Self {
        Self {
            width_px: image.width_px,
            height_px: image.height_px,
            total_len: image.total_len,
            rgba: vec![0u8; image.total_len as usize],
            received: 0,
        }
    }

    pub fn complete(&self) -> bool {
        self.received >= self.rgba.len()
            && self.rgba.len()
                >= (self.width_px as usize)
                    .saturating_mul(self.height_px as usize)
                    .saturating_mul(4)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::Screen;
    use sodium_proto::{Cell, Color, Full};

    fn cell(text: &str) -> Cell {
        Cell {
            text: text.to_string(),
            width: 1,
            fg: Color::Default,
            bg: Color::Default,
            attrs: 0,
        }
    }

    fn screen_with_divider() -> Screen {
        // 10 columns, 3 rows: tab bar row 0, row 1-2: pane A cols 0..4, divider col 4,
        // pane B cols 5..9.
        let mut cells = vec![cell(" "); 30];
        for row in 1..3 {
            cells[row * 10 + 4] = cell("│");
        }
        for (col, slot) in cells.iter_mut().take(10).enumerate() {
            *slot = cell(&(col % 10).to_string());
        }
        let mut screen = Screen::new();
        screen
            .apply_full(&Full {
                cols: 10,
                rows: 3,
                cells,
            })
            .expect("full");
        screen
    }

    #[test]
    fn parses_kitty_query_response() {
        assert!(parse_query_response(b"\x1b_Gi=31;OK\x1b\\"));
        assert!(parse_query_response(b"junk\x1b_Gi=31;OK\x07tail"));
        assert!(!parse_query_response(b"\x1b_Gi=31;ENOENT\x1b\\"));
        assert!(!parse_query_response(b"plain text"));
        assert!(query_sequence().starts_with(b"\x1b_G"));
        assert!(query_sequence().ends_with(b"\x1b\\"));
    }

    #[test]
    fn encodes_chunked_transmit_sequence() {
        let rgba = vec![255u8; 4 * 3];
        let single = encode_transmit(7, 1, 3, &rgba);
        let text = String::from_utf8(single.clone()).expect("utf8");
        assert!(text.starts_with("\x1b_Ga=t,f=32,s=1,v=3,i=7,q=2;"));
        assert!(text.ends_with("\x1b\\"));
        let big = vec![0u8; 10_000];
        let multi = encode_transmit(8, 100, 100, &big);
        let text = String::from_utf8(multi).expect("utf8");
        assert!(text.contains(",m=1;"));
        assert!(text.contains("\x1b_Gm=0;"));
        assert!(!text.contains("base64"));
    }

    #[test]
    fn derives_pane_rects_from_dividers_excluding_tab_bar() {
        let screen = screen_with_divider();
        let panes = pane_rects(&screen, Some(0));
        assert_eq!(
            panes,
            vec![
                CellRect {
                    x: 0,
                    y: 1,
                    width: 4,
                    height: 2
                },
                CellRect {
                    x: 5,
                    y: 1,
                    width: 5,
                    height: 2
                },
            ]
        );
    }

    #[test]
    fn clips_placement_to_pane_and_crops_source() {
        let screen = screen_with_divider();
        let panes = pane_rects(&screen, Some(0));
        let grid = CellRect {
            x: 0,
            y: 1,
            width: 10,
            height: 2,
        };
        // Placement starts in pane A but extends across the divider into pane B.
        let place = GraphicsPlace {
            image_id: 1,
            placement_id: 2,
            row: 1,
            col: 2,
            cols: 6,
            rows: 2,
            off_x_px: 3,
            off_y_px: 4,
            pixel_width: 600,
            pixel_height: 200,
            source_x: 0,
            source_y: 0,
            source_width: 600,
            source_height: 200,
            z: 1,
            layer: sodium_proto::GraphicsLayer::BelowText,
        };
        let clipped = clip_placement(&place, &panes, grid, (600, 200)).expect("clipped");
        assert_eq!(clipped.col, 2);
        assert_eq!(clipped.row, 1);
        assert_eq!(clipped.cols, 2);
        assert_eq!(clipped.rows, 2);
        // starts at column 2 of 6 into a 600px image with pane ending at column 4.
        assert_eq!(clipped.source.x, 0);
        assert_eq!(clipped.source.width, 200);
        assert_eq!(clipped.source.height, 200);
        assert_eq!(clipped.off_x_px, 3);
        let sequence = String::from_utf8(place_sequence(&clipped)).expect("utf8");
        assert!(sequence.contains("\x1b[2;3H"));
        assert!(sequence.contains("a=p,i=1,p=2,c=2,r=2"));
        assert!(sequence.contains("w=200,h=200"));
        assert!(sequence.ends_with("\x1b\\"));

        // Placement wholly inside pane B keeps its full crop and 1-based host position.
        let inside = GraphicsPlace {
            image_id: 1,
            placement_id: 2,
            row: 1,
            col: 5,
            cols: 2,
            rows: 2,
            off_x_px: 0,
            off_y_px: 0,
            pixel_width: 200,
            pixel_height: 200,
            source_x: 0,
            source_y: 0,
            source_width: 200,
            source_height: 200,
            z: 0,
            layer: sodium_proto::GraphicsLayer::BelowText,
        };
        let clipped = clip_placement(&inside, &panes, grid, (200, 200)).expect("inside");
        assert_eq!(
            clipped.source,
            SourceCrop {
                x: 0,
                y: 0,
                width: 200,
                height: 200
            }
        );
        let sequence = String::from_utf8(place_sequence(&clipped)).expect("utf8");
        assert!(sequence.contains("\x1b[2;6H"));

        // Placement outside the visible grid is dropped.
        let hidden = GraphicsPlace {
            image_id: 1,
            placement_id: 2,
            row: 40,
            col: 0,
            cols: 2,
            rows: 2,
            off_x_px: 0,
            off_y_px: 0,
            pixel_width: 20,
            pixel_height: 20,
            source_x: 0,
            source_y: 0,
            source_width: 20,
            source_height: 20,
            z: 0,
            layer: sodium_proto::GraphicsLayer::BelowText,
        };
        assert!(clip_placement(&hidden, &panes, grid, (20, 20)).is_none());
    }

    #[test]
    fn virtual_row_placement_keeps_daemon_source_crop() {
        let panes = [CellRect {
            x: 0,
            y: 0,
            width: 10,
            height: 5,
        }];
        let grid = panes[0];
        let place = GraphicsPlace {
            image_id: 4,
            placement_id: 1,
            row: 2,
            col: 1,
            cols: 4,
            rows: 1,
            off_x_px: 0,
            off_y_px: 0,
            pixel_width: 40,
            pixel_height: 20,
            source_x: 0,
            source_y: 60,
            source_width: 80,
            source_height: 20,
            z: -1,
            layer: sodium_proto::GraphicsLayer::BelowText,
        };
        let clipped = clip_placement(&place, &panes, grid, (80, 100)).expect("clipped");
        assert_eq!(
            clipped.source,
            SourceCrop {
                x: 0,
                y: 60,
                width: 80,
                height: 20
            }
        );
        let sequence = String::from_utf8(place_sequence(&clipped)).expect("utf8");
        assert!(sequence.contains("x=0,y=60,w=80,h=20"));
        assert!(sequence.contains("c=4,r=1"));
    }

    #[test]
    fn reassembles_chunked_image() {
        let first = GraphicsImage {
            id: 9,
            width_px: 2,
            height_px: 2,
            total_len: 16,
            offset: 0,
            bytes: vec![1; 8],
            done: false,
        };
        let second = GraphicsImage {
            id: 9,
            width_px: 2,
            height_px: 2,
            total_len: 16,
            offset: 8,
            bytes: vec![2; 8],
            done: true,
        };
        let mut pending = PendingImage::new(&first);
        assert!(!apply_image_chunk(&mut pending, &first));
        assert!(apply_image_chunk(&mut pending, &second));
        assert!(pending.complete());
        assert_eq!(pending.rgba[..8], [1; 8]);
        assert_eq!(pending.rgba[8..], [2; 8]);
    }
}
