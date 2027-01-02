//! Kitty graphics store, placement mapping, clipping and eviction (R18, R19, R81).

use std::collections::{BTreeMap, HashMap, VecDeque};

use sodium_proto as proto;

use crate::layout::Rect;
use crate::terminal::{Snapshot, SnapshotImage, SnapshotPlacement};

pub const MAX_IMAGES_PER_SESSION: usize = 256;
pub const MAX_IMAGE_BYTES_PER_SESSION: usize = 64 * 1024 * 1024;
pub const MAX_IMAGE_CHUNK_BYTES: usize = 64 * 1024;

/// A decoded RGBA image stored for a session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredImage {
    pub id: u32,
    pub generation: u64,
    pub width_px: u32,
    pub height_px: u32,
    pub pane_id: u32,
    pub rgba: Vec<u8>,
}

impl StoredImage {
    pub fn byte_len(&self) -> usize {
        self.rgba.len()
    }

    pub fn from_snapshot(pane_id: u32, image: &SnapshotImage) -> Self {
        Self {
            id: image.id,
            generation: image.generation,
            width_px: image.width_px,
            height_px: image.height_px,
            pane_id,
            rgba: image.rgba.clone(),
        }
    }
}

/// A placement in the terminal's absolute scrollback/screen line coordinates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlacementSource {
    pub image_id: u32,
    pub placement_id: u32,
    pub absolute_row: i64,
    pub col: i32,
    pub cols: u32,
    pub rows: u32,
    pub off_x_px: u32,
    pub off_y_px: u32,
    pub pixel_width: u32,
    pub pixel_height: u32,
    pub source_x: u32,
    pub source_y: u32,
    pub source_width: u32,
    pub source_height: u32,
    pub z: i32,
    pub layer: proto::GraphicsLayer,
}

impl PlacementSource {
    pub fn from_snapshot(placement: &SnapshotPlacement) -> Self {
        Self {
            image_id: placement.image_id,
            placement_id: placement.placement_id,
            absolute_row: placement.absolute_row,
            col: placement.viewport_col,
            cols: placement.grid_cols,
            rows: placement.grid_rows,
            off_x_px: placement.offset_x_px,
            off_y_px: placement.offset_y_px,
            pixel_width: placement.pixel_width,
            pixel_height: placement.pixel_height,
            source_x: placement.source_x,
            source_y: placement.source_y,
            source_width: placement.source_width,
            source_height: placement.source_height,
            z: placement.z,
            layer: match placement.layer {
                sodium_ghostty_sys::ImageLayer::BelowBackground => {
                    proto::GraphicsLayer::BelowBackground
                }
                sodium_ghostty_sys::ImageLayer::BelowText => proto::GraphicsLayer::BelowText,
                sodium_ghostty_sys::ImageLayer::AboveText => proto::GraphicsLayer::AboveText,
            },
        }
    }
}

/// A placement mapped into composed-grid coordinates with its pane clip rectangle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MappedPlacement {
    pub image_id: u32,
    pub placement_id: u32,
    pub pane_id: u32,
    pub row: i32,
    pub col: i32,
    pub cols: u32,
    pub rows: u32,
    pub off_x_px: u32,
    pub off_y_px: u32,
    pub pixel_width: u32,
    pub pixel_height: u32,
    pub source_x: u32,
    pub source_y: u32,
    pub source_width: u32,
    pub source_height: u32,
    pub z: i32,
    pub layer: proto::GraphicsLayer,
    /// Intersection of the placement's cells with its pane rectangle, in composed cells.
    pub clip: Rect,
}

fn cell_in_rect(col: i32, row: i32, rect: Rect) -> bool {
    let x = i64::from(col);
    let y = i64::from(row);
    x >= i64::from(rect.x)
        && y >= i64::from(rect.y)
        && x < i64::from(rect.x) + i64::from(rect.width)
        && y < i64::from(rect.y) + i64::from(rect.height)
}

/// Map absolute-line placements from one pane into composed-grid coordinates.
///
/// `scrollback_rows` is the pane's scrollback length; `scroll_offset` is how many lines
/// the pane viewport is scrolled up from the bottom (0 = at bottom).
pub fn map_pane_placements(
    pane_id: u32,
    pane_rect: Rect,
    scrollback_rows: usize,
    scroll_offset: usize,
    sources: &[PlacementSource],
) -> Vec<MappedPlacement> {
    if pane_rect.is_empty() {
        return Vec::new();
    }
    let offset = scroll_offset.min(scrollback_rows) as i64;
    let viewport_top = scrollback_rows as i64 - offset;
    let pane_width = i64::from(pane_rect.width);
    let pane_height = i64::from(pane_rect.height);
    let mut mapped = Vec::new();
    for source in sources {
        if source.cols == 0 || source.rows == 0 {
            continue;
        }
        let local_row = source.absolute_row - viewport_top;
        let left = i64::from(source.col);
        let right = left + i64::from(source.cols);
        let top = local_row;
        let bottom = top + i64::from(source.rows);
        let clip_local_x0 = left.max(0);
        let clip_local_x1 = right.min(pane_width);
        let clip_local_y0 = top.max(0);
        let clip_local_y1 = bottom.min(pane_height);
        if clip_local_x0 >= clip_local_x1 || clip_local_y0 >= clip_local_y1 {
            continue;
        }
        let clip = Rect::new(
            pane_rect.x + clip_local_x0 as u16,
            pane_rect.y + clip_local_y0 as u16,
            (clip_local_x1 - clip_local_x0) as u16,
            (clip_local_y1 - clip_local_y0) as u16,
        );
        mapped.push(MappedPlacement {
            image_id: source.image_id,
            placement_id: source.placement_id,
            pane_id,
            row: pane_rect.y as i32 + local_row as i32,
            col: pane_rect.x as i32 + source.col,
            cols: source.cols,
            rows: source.rows,
            off_x_px: source.off_x_px,
            off_y_px: source.off_y_px,
            pixel_width: source.pixel_width,
            pixel_height: source.pixel_height,
            source_x: source.source_x,
            source_y: source.source_y,
            source_width: source.source_width,
            source_height: source.source_height,
            z: source.z,
            layer: source.layer,
            clip,
        });
    }
    mapped
}

/// Map placements from a libghostty snapshot using its scrollback/viewport scrollbar.
pub fn map_snapshot_placements(
    pane_id: u32,
    pane_rect: Rect,
    snapshot: &Snapshot,
) -> Vec<MappedPlacement> {
    let sources: Vec<PlacementSource> = snapshot
        .placements
        .iter()
        .map(PlacementSource::from_snapshot)
        .collect();
    let scroll_offset = snapshot
        .scrollback_rows
        .saturating_sub(snapshot.scrollbar_offset);
    map_pane_placements(
        pane_id,
        pane_rect,
        snapshot.scrollback_rows,
        scroll_offset,
        &sources,
    )
}

/// Per-session Kitty image store and current composed placements.
#[derive(Debug, Default)]
pub struct GraphicsStore {
    images: BTreeMap<u32, StoredImage>,
    order: VecDeque<u32>,
    placements: Vec<MappedPlacement>,
    image_bytes: usize,
}

impl GraphicsStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn image_count(&self) -> usize {
        self.images.len()
    }

    pub fn image_bytes(&self) -> usize {
        self.image_bytes
    }

    pub fn image(&self, id: u32) -> Option<&StoredImage> {
        self.images.get(&id)
    }

    pub fn images(&self) -> impl Iterator<Item = &StoredImage> {
        self.images.values()
    }

    pub fn placements(&self) -> &[MappedPlacement] {
        &self.placements
    }

    /// Insert or replace an image, evicting the oldest until under both caps (R81).
    ///
    /// Returns `GraphicsRemove` events for every evicted image (all its placements).
    pub fn insert_image(&mut self, image: StoredImage) -> Vec<proto::GraphicsRemove> {
        if let Some(existing) = self.images.get(&image.id)
            && existing.generation == image.generation
            && existing.width_px == image.width_px
            && existing.height_px == image.height_px
            && existing.rgba == image.rgba
        {
            // Same pixels already stored: keep ownership and sent state.
            if existing.pane_id != image.pane_id {
                let id = image.id;
                let pane_id = image.pane_id;
                if let Some(existing) = self.images.get_mut(&id) {
                    existing.pane_id = pane_id;
                }
            }
            return Vec::new();
        }
        let new_bytes = image.rgba.len();
        let id = image.id;
        if let Some(old) = self.images.remove(&id) {
            self.image_bytes = self.image_bytes.saturating_sub(old.rgba.len());
            self.order.retain(|entry| *entry != id);
        }
        self.image_bytes += new_bytes;
        self.images.insert(id, image);
        self.order.push_back(id);

        let mut removes = Vec::new();
        while self.images.len() > MAX_IMAGES_PER_SESSION
            || self.image_bytes > MAX_IMAGE_BYTES_PER_SESSION
        {
            let Some(oldest_id) = self.order.pop_front() else {
                break;
            };
            let Some(removed) = self.images.remove(&oldest_id) else {
                continue;
            };
            self.image_bytes = self.image_bytes.saturating_sub(removed.rgba.len());
            self.placements
                .retain(|placement| placement.image_id != oldest_id);
            removes.push(proto::GraphicsRemove {
                image_id: oldest_id,
                placement_id: None,
                remove_image: true,
            });
        }
        removes
    }

    /// Remove an image and all of its placements.
    pub fn remove_image(&mut self, image_id: u32) -> Option<proto::GraphicsRemove> {
        let removed = self.images.remove(&image_id)?;
        self.image_bytes = self.image_bytes.saturating_sub(removed.rgba.len());
        self.order.retain(|entry| *entry != image_id);
        self.placements
            .retain(|placement| placement.image_id != image_id);
        Some(proto::GraphicsRemove {
            image_id,
            placement_id: None,
            remove_image: true,
        })
    }

    /// Remove placements and images owned by a closed pane (pane/terminal delete, tab close).
    pub fn remove_pane(&mut self, pane_id: u32) -> Vec<proto::GraphicsRemove> {
        self.placements
            .retain(|placement| placement.pane_id != pane_id);
        let owned: Vec<u32> = self
            .images
            .iter()
            .filter(|(_, image)| image.pane_id == pane_id)
            .map(|(id, _)| *id)
            .collect();
        let mut removes = Vec::new();
        for image_id in owned {
            if let Some(remove) = self.remove_image(image_id) {
                removes.push(remove);
            }
        }
        removes
    }

    /// Keep placements only for the given visible panes (tab switch).
    pub fn set_visible_panes(&mut self, pane_ids: &[u32]) {
        self.placements
            .retain(|placement| pane_ids.contains(&placement.pane_id));
    }

    /// Replace all placements belonging to a pane.
    pub fn replace_pane_placements(&mut self, pane_id: u32, placements: Vec<MappedPlacement>) {
        self.placements
            .retain(|placement| placement.pane_id != pane_id);
        self.placements
            .extend(placements.into_iter().filter(|placement| {
                placement.pane_id == pane_id && self.images.contains_key(&placement.image_id)
            }));
    }

    /// Drop placements from other panes whose origin cell lies inside `outer`
    /// (a floating pane overlay); the overlay pane keeps its own placements.
    pub fn occlude_placements(&mut self, outer: Rect, keep_pane: u32) {
        if outer.is_empty() {
            return;
        }
        self.placements.retain(|placement| {
            placement.pane_id == keep_pane || !cell_in_rect(placement.col, placement.row, outer)
        });
    }

    /// Collect images and placements from one pane's snapshot.
    pub fn sync_pane(
        &mut self,
        pane_id: u32,
        pane_rect: Rect,
        snapshot: &Snapshot,
    ) -> Vec<proto::GraphicsRemove> {
        let mut removes = Vec::new();
        for image in &snapshot.images {
            removes.extend(self.insert_image(StoredImage::from_snapshot(pane_id, image)));
        }
        let mapped = map_snapshot_placements(pane_id, pane_rect, snapshot);
        self.replace_pane_placements(pane_id, mapped);
        removes
    }

    /// Chunked `GraphicsImage` messages for images this viewer has not seen at their
    /// current generation, recording each sent generation.
    pub fn pending_image_frames(
        &mut self,
        sent: &mut HashMap<u32, u64>,
    ) -> Vec<proto::GraphicsImage> {
        let ids: Vec<u32> = self.images.keys().copied().collect();
        let mut frames = Vec::new();
        for id in ids {
            let Some(image) = self.images.get(&id) else {
                continue;
            };
            if sent.get(&id) == Some(&image.generation) {
                continue;
            }
            sent.insert(id, image.generation);
            frames.extend(image_chunks(image));
        }
        frames
    }

    /// Current placements encoded as protocol messages for a client.
    pub fn placement_messages(&self) -> Vec<proto::GraphicsPlace> {
        self.placements
            .iter()
            .map(|placement| proto::GraphicsPlace {
                image_id: placement.image_id,
                placement_id: placement.placement_id,
                row: placement.row,
                col: placement.col,
                cols: placement.cols,
                rows: placement.rows,
                off_x_px: placement.off_x_px.min(i32::MAX as u32) as i32,
                off_y_px: placement.off_y_px.min(i32::MAX as u32) as i32,
                pixel_width: placement.pixel_width,
                pixel_height: placement.pixel_height,
                source_x: placement.source_x,
                source_y: placement.source_y,
                source_width: placement.source_width,
                source_height: placement.source_height,
                z: placement.z,
                layer: placement.layer,
            })
            .collect()
    }
}

/// Chunk an image into `GraphicsImage` messages of at most 64 KiB (R18).
pub fn image_chunks(image: &StoredImage) -> ImageChunks<'_> {
    ImageChunks {
        image,
        offset: 0,
        finished: false,
    }
}

pub struct ImageChunks<'a> {
    image: &'a StoredImage,
    offset: usize,
    finished: bool,
}

impl Iterator for ImageChunks<'_> {
    type Item = proto::GraphicsImage;

    fn next(&mut self) -> Option<Self::Item> {
        if self.finished {
            return None;
        }
        let total = self.image.rgba.len();
        let start = self.offset.min(total);
        let end = (start + MAX_IMAGE_CHUNK_BYTES).min(total);
        let done = end >= total;
        let bytes = self.image.rgba[start..end].to_vec();
        self.offset = end;
        self.finished = done;
        Some(proto::GraphicsImage {
            id: self.image.id,
            width_px: self.image.width_px,
            height_px: self.image.height_px,
            total_len: total.min(u32::MAX as usize) as u32,
            offset: start.min(u32::MAX as usize) as u32,
            bytes,
            done,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source(image_id: u32, absolute_row: i64) -> PlacementSource {
        PlacementSource {
            image_id,
            placement_id: 1,
            absolute_row,
            col: 0,
            cols: 2,
            rows: 1,
            off_x_px: 0,
            off_y_px: 0,
            pixel_width: 16,
            pixel_height: 16,
            source_x: 0,
            source_y: 0,
            source_width: 16,
            source_height: 16,
            z: 0,
            layer: proto::GraphicsLayer::BelowText,
        }
    }

    fn stored(id: u32, pane_id: u32, bytes: usize) -> StoredImage {
        StoredImage {
            id,
            generation: 1,
            width_px: 1,
            height_px: 1,
            pane_id,
            rgba: vec![0u8; bytes],
        }
    }

    fn mapped(pane_id: u32, image_id: u32, placement_id: u32) -> MappedPlacement {
        MappedPlacement {
            image_id,
            placement_id,
            pane_id,
            row: 1,
            col: 0,
            cols: 1,
            rows: 1,
            off_x_px: 0,
            off_y_px: 0,
            pixel_width: 8,
            pixel_height: 16,
            source_x: 0,
            source_y: 0,
            source_width: 8,
            source_height: 16,
            z: 0,
            layer: proto::GraphicsLayer::BelowText,
            clip: Rect::new(0, 1, 1, 1),
        }
    }

    fn synthetic_snapshot(image_id: u32, generation: u64, bytes: Vec<u8>) -> Snapshot {
        Snapshot {
            cols: 10,
            rows: 5,
            cells: Vec::new(),
            row_wrap: vec![false; 5],
            cursor: crate::terminal::SnapshotCursor {
                visible: false,
                row: 0,
                col: 0,
                shape: crate::terminal::CursorShape::Block,
            },
            scrollback_rows: 5,
            total_rows: 10,
            scrollbar_offset: 5,
            images: vec![SnapshotImage {
                id: image_id,
                generation,
                width_px: 1,
                height_px: 1,
                rgba: bytes,
            }],
            placements: vec![SnapshotPlacement {
                image_id,
                placement_id: 7,
                viewport_row: 0,
                viewport_col: 0,
                absolute_row: 5,
                grid_cols: 2,
                grid_rows: 1,
                offset_x_px: 0,
                offset_y_px: 0,
                pixel_width: 8,
                pixel_height: 16,
                source_x: 0,
                source_y: 0,
                source_width: 8,
                source_height: 16,
                z: 0,
                layer: sodium_ghostty_sys::ImageLayer::AboveText,
                kind: sodium_ghostty_sys::PlacementKind::Fixed,
                generation,
            }],
        }
    }

    #[test]
    fn graphics_maps_top_bottom_tab_bar_and_multi_pane_origins() {
        // Top tab bar: content starts at row 1. Placement at current viewport row 0.
        let top_rect = Rect::new(0, 1, 10, 5);
        let mut placement = source(3, 5);
        placement.cols = 12;
        let mapped_top = map_pane_placements(1, top_rect, 5, 0, &[placement.clone()]);
        assert_eq!(mapped_top.len(), 1);
        assert_eq!(mapped_top[0].row, 1);
        assert_eq!(mapped_top[0].col, 0);
        assert_eq!(mapped_top[0].clip, Rect::new(0, 1, 10, 1));

        // Bottom tab bar: content starts at row 0.
        let bottom_rect = Rect::new(0, 0, 10, 5);
        let mapped_bottom = map_pane_placements(1, bottom_rect, 5, 0, &[placement.clone()]);
        assert_eq!(mapped_bottom[0].row, 0);
        assert_eq!(mapped_bottom[0].clip, Rect::new(0, 0, 10, 1));

        // Second pane origin offset (e.g. right of a divider and below the tab bar).
        let second_rect = Rect::new(11, 1, 10, 5);
        let mut at_col = source(3, 5);
        at_col.col = 1;
        at_col.cols = 2;
        let mapped_second = map_pane_placements(2, second_rect, 5, 0, &[at_col]);
        assert_eq!(mapped_second[0].pane_id, 2);
        assert_eq!(mapped_second[0].row, 1);
        assert_eq!(mapped_second[0].col, 12);
        assert_eq!(mapped_second[0].clip, Rect::new(12, 1, 2, 1));
    }

    #[test]
    fn graphics_clips_partial_placements_and_hides_off_pane_records() {
        let pane = Rect::new(2, 1, 5, 4);
        // Partially above the pane: local row -1, rows 2 -> visible local row 0.
        let mut above = source(1, 4);
        above.cols = 2;
        above.rows = 2;
        let mapped = map_pane_placements(1, pane, 5, 0, &[above]);
        assert_eq!(mapped.len(), 1);
        assert_eq!(mapped[0].row, 0);
        assert_eq!(mapped[0].col, 2);
        assert_eq!(mapped[0].clip, Rect::new(2, 1, 2, 1));

        // Partially left and wider than the pane.
        let mut left = source(1, 5);
        left.col = -2;
        left.cols = 9;
        left.rows = 1;
        let mapped = map_pane_placements(1, pane, 5, 0, &[left]);
        assert_eq!(mapped[0].col, 0);
        assert_eq!(mapped[0].clip, Rect::new(2, 1, 5, 1));

        // Fully above or right of the pane is hidden.
        let mut hidden_above = source(1, 2);
        hidden_above.rows = 2;
        let mut hidden_right = source(1, 5);
        hidden_right.col = 5;
        hidden_right.cols = 2;
        let mut zero = source(1, 5);
        zero.cols = 0;
        let hidden = map_pane_placements(1, pane, 5, 0, &[hidden_above, hidden_right, zero]);
        assert!(hidden.is_empty());
        assert!(map_pane_placements(1, Rect::new(0, 0, 0, 0), 5, 0, &[source(1, 5)]).is_empty());
    }

    #[test]
    fn graphics_scrollback_alignment_uses_scroll_offset() {
        let pane = Rect::new(0, 1, 10, 5);
        let placement = source(1, 5);
        // scrollback 10, at bottom (offset 0): viewport top is 10, row 5 is 5 rows above -> hidden.
        assert!(map_pane_placements(1, pane, 10, 0, std::slice::from_ref(&placement)).is_empty());
        // Scrolled up 5 lines: viewport top is 5, placement is at local row 0 -> visible.
        let mapped = map_pane_placements(1, pane, 10, 5, std::slice::from_ref(&placement));
        assert_eq!(mapped.len(), 1);
        assert_eq!(mapped[0].row, 1);
        assert_eq!(mapped[0].clip, Rect::new(0, 1, 2, 1));
        // Scrolled to top (offset 10): viewport top 0, row 5 is local 5 -> below 5 rows.
        assert!(map_pane_placements(1, pane, 10, 10, std::slice::from_ref(&placement)).is_empty());

        // A placement at the top of the active viewport (absolute row 10) is visible at bottom.
        let active = source(1, 10);
        let mapped = map_pane_placements(1, pane, 10, 0, &[active]);
        assert_eq!(mapped[0].row, 1);
    }

    #[test]
    fn graphics_dedupes_image_send_per_attach_and_resends_on_new_generation() {
        let mut store = GraphicsStore::new();
        let image = stored(5, 1, 150_000);
        assert!(store.insert_image(image.clone()).is_empty());
        let mut sent = HashMap::new();
        let frames = store.pending_image_frames(&mut sent);
        assert_eq!(frames.len(), 3);
        assert!(
            frames
                .iter()
                .all(|frame| frame.bytes.len() <= MAX_IMAGE_CHUNK_BYTES)
        );
        assert_eq!(frames[0].offset, 0);
        assert_eq!(frames[1].offset, 65_536);
        assert_eq!(frames[2].offset, 131_072);
        assert_eq!(frames[0].total_len, 150_000);
        assert!(!frames[0].done && !frames[1].done && frames[2].done);
        assert!(store.pending_image_frames(&mut sent).is_empty());

        // Same image repeated keeps dedupe.
        assert!(store.insert_image(image).is_empty());
        assert!(store.pending_image_frames(&mut sent).is_empty());

        // A new generation is resent once to viewers that already received the id.
        let mut changed = stored(5, 1, 150_000);
        changed.generation = 2;
        changed.rgba[0] = 9;
        assert!(store.insert_image(changed).is_empty());
        let resent = store.pending_image_frames(&mut sent);
        assert_eq!(resent.len(), 3);
        assert!(store.pending_image_frames(&mut sent).is_empty());

        // A new viewer's empty sent map receives the image data once again.
        let mut fresh = HashMap::new();
        assert_eq!(store.pending_image_frames(&mut fresh).len(), 3);
        assert!(store.pending_image_frames(&mut fresh).is_empty());

        // A newly stored empty image sends one done chunk; already-sent images stay deduped.
        let empty = stored(6, 1, 0);
        store.insert_image(empty);
        let frames = store.pending_image_frames(&mut sent);
        assert_eq!(frames.len(), 1);
        assert!(frames[0].done);
        assert!(frames[0].bytes.is_empty());
        assert_eq!(store.pending_image_frames(&mut sent).len(), 0);
        let mut fresh_all = HashMap::new();
        assert!(!store.pending_image_frames(&mut fresh_all).is_empty());
    }

    #[test]
    fn graphics_evicts_oldest_at_image_count_cap_with_remove() {
        let mut store = GraphicsStore::new();
        for id in 1..=(MAX_IMAGES_PER_SESSION as u32) {
            assert!(store.insert_image(stored(id, 1, 4)).is_empty());
        }
        assert_eq!(store.image_count(), MAX_IMAGES_PER_SESSION);
        store.replace_pane_placements(1, vec![mapped(1, 1, 10), mapped(1, 2, 11)]);
        assert_eq!(store.placements().len(), 2);

        let removes = store.insert_image(stored(257, 1, 4));
        assert_eq!(
            removes,
            vec![proto::GraphicsRemove {
                image_id: 1,
                placement_id: None,
                remove_image: true,
            }]
        );
        assert_eq!(store.image_count(), MAX_IMAGES_PER_SESSION);
        assert!(store.image(1).is_none());
        assert!(store.image(2).is_some());
        assert!(store.image(257).is_some());
        assert_eq!(store.placements().len(), 1);
        assert_eq!(store.placements()[0].image_id, 2);
        assert_eq!(store.image_bytes(), MAX_IMAGES_PER_SESSION * 4);
    }

    #[test]
    fn graphics_evicts_oldest_at_byte_cap_with_remove() {
        let mut store = GraphicsStore::new();
        let chunk = 32 * 1024 * 1024 + 1;
        assert!(store.insert_image(stored(1, 1, chunk)).is_empty());
        assert!(store.image_bytes() > 32 * 1024 * 1024);
        let removes = store.insert_image(stored(2, 1, chunk));
        assert_eq!(
            removes,
            vec![proto::GraphicsRemove {
                image_id: 1,
                placement_id: None,
                remove_image: true,
            }]
        );
        assert_eq!(store.image_count(), 1);
        assert!(store.image(1).is_none());
        assert!(store.image(2).is_some());
        assert!(store.image_bytes() <= MAX_IMAGE_BYTES_PER_SESSION);

        // A single image over the byte cap evicts itself.
        let huge = MAX_IMAGE_BYTES_PER_SESSION + 1;
        let removes = store.insert_image(stored(3, 1, huge));
        assert!(removes.iter().any(|remove| remove.image_id == 2));
        assert!(removes.iter().any(|remove| remove.image_id == 3));
        assert_eq!(store.image_count(), 0);
        assert_eq!(store.image_bytes(), 0);
    }

    #[test]
    fn graphics_occludes_placements_behind_a_floating_pane() {
        let mut store = GraphicsStore::new();
        store.insert_image(stored(1, 1, 4));
        store.insert_image(stored(2, 2, 4));
        let mut hidden = mapped(1, 1, 10);
        hidden.row = 2;
        hidden.col = 3;
        let visible = mapped(1, 1, 11);
        let floating = mapped(2, 2, 12);
        let mut floating_inside = floating.clone();
        floating_inside.row = 2;
        floating_inside.col = 3;
        store.replace_pane_placements(1, vec![hidden, visible]);
        store.replace_pane_placements(2, vec![floating_inside.clone()]);
        assert_eq!(store.placements().len(), 3);

        store.occlude_placements(Rect::new(2, 1, 5, 4), 2);
        assert_eq!(store.placements().len(), 2);
        assert!(
            store
                .placements()
                .iter()
                .all(|placement| placement.placement_id != 10)
        );
        assert!(store.placements().iter().any(|p| p.placement_id == 11));
        assert!(store.placements().contains(&floating_inside));

        store.occlude_placements(Rect::new(0, 0, 0, 0), 2);
        assert_eq!(store.placements().len(), 2);
    }

    #[test]
    fn graphics_removes_images_and_pane_placements() {
        let mut store = GraphicsStore::new();
        store.insert_image(stored(1, 1, 4));
        store.insert_image(stored(2, 2, 4));
        store.replace_pane_placements(1, vec![mapped(1, 1, 10), mapped(1, 2, 11)]);
        store.replace_pane_placements(2, vec![mapped(2, 2, 12)]);
        assert_eq!(store.placements().len(), 3);

        let removes = store.remove_pane(1);
        assert_eq!(
            removes,
            vec![proto::GraphicsRemove {
                image_id: 1,
                placement_id: None,
                remove_image: true,
            }]
        );
        assert_eq!(store.image_count(), 1);
        assert_eq!(store.placements().len(), 1);
        assert_eq!(store.placements()[0].pane_id, 2);

        let removed = store.remove_image(2).expect("remove image");
        assert_eq!(
            removed,
            proto::GraphicsRemove {
                image_id: 2,
                placement_id: None,
                remove_image: true,
            }
        );
        assert_eq!(store.image_count(), 0);
        assert!(store.placements().is_empty());
        assert!(store.remove_image(2).is_none());

        // Invisible panes lose placements but keep stored images.
        store.insert_image(stored(3, 3, 4));
        store.replace_pane_placements(3, vec![mapped(3, 3, 13)]);
        store.set_visible_panes(&[]);
        assert!(store.placements().is_empty());
        assert_eq!(store.image_count(), 1);
    }

    #[test]
    fn graphics_sync_pane_and_placement_messages() {
        let mut store = GraphicsStore::new();
        let pane_rect = Rect::new(0, 1, 10, 5);
        let snapshot = synthetic_snapshot(4, 1, vec![255, 0, 0, 255]);
        let removes = store.sync_pane(1, pane_rect, &snapshot);
        assert!(removes.is_empty());
        assert_eq!(store.image_count(), 1);
        assert_eq!(store.placements().len(), 1);
        assert_eq!(store.placements()[0].row, 1);
        assert_eq!(store.placements()[0].clip, Rect::new(0, 1, 2, 1));
        let messages = store.placement_messages();
        assert_eq!(messages.len(), 1);
        assert_eq!(
            messages[0],
            proto::GraphicsPlace {
                image_id: 4,
                placement_id: 7,
                row: 1,
                col: 0,
                cols: 2,
                rows: 1,
                off_x_px: 0,
                off_y_px: 0,
                pixel_width: 8,
                pixel_height: 16,
                source_x: 0,
                source_y: 0,
                source_width: 8,
                source_height: 16,
                z: 0,
                layer: proto::GraphicsLayer::AboveText,
            }
        );

        // Re-syncing same snapshot keeps one image and one placement.
        assert!(store.sync_pane(1, pane_rect, &snapshot).is_empty());
        assert_eq!(store.image_count(), 1);
        assert_eq!(store.placements().len(), 1);

        // Image generation change replaces pixels but keeps placement.
        let changed = synthetic_snapshot(4, 2, vec![0, 255, 0, 255]);
        assert!(store.sync_pane(1, pane_rect, &changed).is_empty());
        assert_eq!(store.image(4).unwrap().generation, 2);
        assert_eq!(store.placements().len(), 1);
    }
}
