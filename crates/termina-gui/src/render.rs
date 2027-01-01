//! Platform-neutral client render state: composed grid, configured theme, font and clipping
//! (R4, R9, R18, R31, R32, R33, R66–R68).

use std::collections::BTreeMap;

use termina_core::config::{Config, FontConfig, Rgb};
use termina_proto::{
    Cell, Cells, Color, Cursor, CursorShape, Full, GraphicsImage, GraphicsLayer, GraphicsPlace,
    GraphicsRemove,
};

/// Client-side copy of the composed grid and focused cursor.
#[derive(Debug, Clone, Default)]
pub struct Grid {
    pub cols: u16,
    pub rows: u16,
    pub cells: Vec<Cell>,
    pub cursor: Option<Cursor>,
}

impl Grid {
    pub fn apply_full(&mut self, full: &Full) -> Result<(), String> {
        let expected = usize::from(full.cols) * usize::from(full.rows);
        if full.cells.len() != expected {
            return Err(format!(
                "full frame has {} cells for a {}x{} grid",
                full.cells.len(),
                full.cols,
                full.rows
            ));
        }
        self.cols = full.cols;
        self.rows = full.rows;
        self.cells.clone_from(&full.cells);
        Ok(())
    }

    pub fn apply_cells(&mut self, cells: &Cells) {
        if self.cols == 0 || self.rows == 0 {
            return;
        }
        for update in &cells.updates {
            if update.row >= self.rows {
                continue;
            }
            let row_start = usize::from(update.row) * usize::from(self.cols);
            for (offset, cell) in update.cells.iter().enumerate() {
                let col = usize::from(update.col) + offset;
                if col >= usize::from(self.cols) {
                    break;
                }
                self.cells[row_start + col] = cell.clone();
            }
        }
    }

    pub fn apply_cursor(&mut self, cursor: &Cursor) {
        self.cursor = Some(cursor.clone());
    }

    pub fn cell(&self, row: u16, col: u16) -> Option<&Cell> {
        if row >= self.rows || col >= self.cols {
            return None;
        }
        self.cells
            .get(usize::from(row) * usize::from(self.cols) + usize::from(col))
    }
}

/// Configured appearance used by the native renderer.
#[derive(Debug, Clone, PartialEq)]
pub struct Theme {
    pub font: FontConfig,
    pub foreground: Rgb,
    pub background: Rgb,
    pub cursor: Rgb,
    pub selection: Rgb,
    pub palette: [Rgb; 16],
    pub opacity: f64,
    pub unfocused_dim: f64,
}

impl Theme {
    pub fn from_config(config: &Config) -> Self {
        Self {
            font: config.font.clone(),
            foreground: config.colors.foreground,
            background: config.colors.background,
            cursor: config.colors.cursor,
            selection: config.colors.selection,
            palette: config.colors.palette,
            opacity: config.background.opacity,
            unfocused_dim: config.colors.unfocused_dim,
        }
    }

    /// Font pixel height from configured points at 96 DPI, clamped to a usable minimum.
    pub fn font_px(&self) -> u16 {
        ((self.font.size * 96.0 / 72.0).round() as i64).clamp(1, 4096) as u16
    }

    /// Monospace cell size in pixels derived from the configured font size.
    pub fn cell_size_px(&self) -> (u16, u16) {
        let height = self.font_px().max(1);
        let width = ((u32::from(height) * 6 + 5) / 10).max(1) as u16;
        (width, height)
    }

    /// Font candidates in rendering order: primary family then configured fallbacks.
    pub fn font_families(&self) -> Vec<String> {
        let mut families = Vec::with_capacity(1 + self.font.fallback.len());
        families.push(self.font.family.clone());
        families.extend(self.font.fallback.iter().cloned());
        families
    }
}

/// Resolve one configured/palette colour to RGB.
pub fn resolve_color(color: Color, palette: &[Rgb; 16], default: Rgb) -> Rgb {
    match color {
        Color::Default => default,
        Color::Indexed(index) => resolve_indexed(index, palette),
        Color::Rgb(r, g, b) => Rgb::new(r, g, b),
    }
}

/// Blend `color` toward `background` by `amount` (0 = unchanged, 1 = background).
pub fn dim_color(color: Rgb, background: Rgb, amount: f64) -> Rgb {
    let amount = amount.clamp(0.0, 1.0);
    if amount <= 0.0 {
        return color;
    }
    let factor = 1.0 - amount;
    let blend = |value: u8, base: u8| -> u8 {
        (f64::from(base) + (f64::from(value) - f64::from(base)) * factor).round() as u8
    };
    Rgb::new(
        blend(color.r, background.r),
        blend(color.g, background.g),
        blend(color.b, background.b),
    )
}

/// Standard xterm-256 fallback for indices above the 16 configured palette entries.
pub fn resolve_indexed(index: u8, palette: &[Rgb; 16]) -> Rgb {
    if let Some(color) = palette.get(usize::from(index)) {
        return *color;
    }
    if index < 232 {
        let value = index - 16;
        let levels = [0u8, 95, 135, 175, 215, 255];
        let r = levels[usize::from(value / 36)];
        let g = levels[usize::from((value / 6) % 6)];
        let b = levels[usize::from(value % 6)];
        Rgb::new(r, g, b)
    } else {
        let level = 8 + (index - 232) * 10;
        Rgb::new(level, level, level)
    }
}

/// Rectangle of composed grid cells.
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

    pub fn intersect(self, other: CellRect) -> Option<CellRect> {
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

/// Derive pane rectangles from the box-drawing divider cells of the composed grid.
pub fn pane_rects(grid: &Grid, tab_bar_row: Option<u16>) -> Vec<CellRect> {
    if grid.cols == 0 || grid.rows == 0 {
        return Vec::new();
    }
    let cols = usize::from(grid.cols);
    let rows = usize::from(grid.rows);
    let mut blocked = vec![false; cols * rows];
    for row in 0..rows {
        if tab_bar_row == Some(row as u16) {
            for col in 0..cols {
                blocked[row * cols + col] = true;
            }
            continue;
        }
        for col in 0..cols {
            if let Some(cell) = grid.cell(row as u16, col as u16) {
                blocked[row * cols + col] = is_divider(&cell.text);
            }
        }
    }
    let mut visited = vec![false; cols * rows];
    let mut rects = Vec::new();
    for row in 0..rows {
        for col in 0..cols {
            let start = row * cols + col;
            if blocked[start] || visited[start] {
                continue;
            }
            let mut stack = vec![(row, col)];
            visited[start] = true;
            let (mut min_col, mut max_col, mut min_row, mut max_row) = (col, col, row, row);
            let mut count = 0usize;
            while let Some((y, x)) = stack.pop() {
                count += 1;
                min_col = min_col.min(x);
                max_col = max_col.max(x);
                min_row = min_row.min(y);
                max_row = max_row.max(y);
                let candidates = [
                    x.checked_sub(1).map(|nx| (nx, y)),
                    y.checked_sub(1).map(|ny| (x, ny)),
                    (x + 1 < cols).then_some((x + 1, y)),
                    (y + 1 < rows).then_some((x, y + 1)),
                ];
                for (nx, ny) in candidates.into_iter().flatten() {
                    let index = ny * cols + nx;
                    if !blocked[index] && !visited[index] {
                        visited[index] = true;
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

/// Source pixel rectangle of an image after clipping.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SourceCrop {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

/// An image placement clipped to its pane and the visible grid, in composed-grid pixels.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClippedImage {
    pub image_id: u32,
    pub placement_id: u32,
    pub x_px: i32,
    pub y_px: i32,
    pub width_px: u32,
    pub height_px: u32,
    pub z: i32,
    pub layer: GraphicsLayer,
    pub source: SourceCrop,
}

#[derive(Debug, Clone, Copy)]
struct PixelRect {
    x: i64,
    y: i64,
    width: i64,
    height: i64,
}

impl PixelRect {
    fn intersect(self, other: Self) -> Option<Self> {
        let x0 = self.x.max(other.x);
        let y0 = self.y.max(other.y);
        let x1 = (self.x + self.width).min(other.x + other.width);
        let y1 = (self.y + self.height).min(other.y + other.height);
        (x1 > x0 && y1 > y0).then_some(Self {
            x: x0,
            y: y0,
            width: x1 - x0,
            height: y1 - y0,
        })
    }

    fn area(self) -> i64 {
        self.width.max(0) * self.height.max(0)
    }
}

/// Clip one placement to its pane and the visible grid in composed-grid pixels.
/// Placements outside the visible viewport are dropped; partial placements are source-cropped.
pub fn clip_placement(
    place: &GraphicsPlace,
    panes: &[CellRect],
    grid: CellRect,
    image_px: (u32, u32),
    cell_w: i32,
    cell_h: i32,
) -> Option<ClippedImage> {
    if place.cols == 0
        || place.rows == 0
        || grid.width == 0
        || grid.height == 0
        || cell_w <= 0
        || cell_h <= 0
    {
        return None;
    }
    let cell_w = i64::from(cell_w);
    let cell_h = i64::from(cell_h);
    let raw_width = if place.pixel_width > 0 {
        i64::from(place.pixel_width)
    } else {
        (i64::from(place.cols) * cell_w - i64::from(place.off_x_px)).max(1)
    };
    let raw_height = if place.pixel_height > 0 {
        i64::from(place.pixel_height)
    } else {
        (i64::from(place.rows) * cell_h - i64::from(place.off_y_px)).max(1)
    };
    let raw = PixelRect {
        x: i64::from(place.col) * cell_w + i64::from(place.off_x_px),
        y: i64::from(place.row) * cell_h + i64::from(place.off_y_px),
        width: raw_width,
        height: raw_height,
    };
    let pane_px = |pane: CellRect| PixelRect {
        x: i64::from(pane.x) * cell_w,
        y: i64::from(pane.y) * cell_h,
        width: i64::from(pane.width) * cell_w,
        height: i64::from(pane.height) * cell_h,
    };
    let allowed = panes
        .iter()
        .filter_map(|pane| {
            let rect = pane_px(*pane);
            raw.intersect(rect)
                .map(|intersection| (intersection.area(), rect))
        })
        .max_by_key(|(area, _)| *area)
        .map(|(_, rect)| rect)
        .unwrap_or_else(|| pane_px(grid));
    let content_px = pane_px(grid);
    let clip = raw.intersect(allowed)?.intersect(content_px)?;
    let source_w = if place.source_width > 0 {
        place.source_width
    } else {
        image_px.0.max(1)
    };
    let source_h = if place.source_height > 0 {
        place.source_height
    } else {
        image_px.1.max(1)
    };
    let crop_x = place.source_x
        + u32::try_from((clip.x - raw.x) * i64::from(source_w) / raw.width).unwrap_or(0);
    let crop_y = place.source_y
        + u32::try_from((clip.y - raw.y) * i64::from(source_h) / raw.height).unwrap_or(0);
    let crop_w = u32::try_from(clip.width * i64::from(source_w) / raw.width)
        .unwrap_or(source_w)
        .max(1);
    let crop_h = u32::try_from(clip.height * i64::from(source_h) / raw.height)
        .unwrap_or(source_h)
        .max(1);
    Some(ClippedImage {
        image_id: place.image_id,
        placement_id: place.placement_id,
        x_px: i32::try_from(clip.x).unwrap_or(i32::MAX),
        y_px: i32::try_from(clip.y).unwrap_or(i32::MAX),
        width_px: u32::try_from(clip.width).unwrap_or(1).max(1),
        height_px: u32::try_from(clip.height).unwrap_or(1).max(1),
        z: place.z,
        layer: place.layer,
        source: SourceCrop {
            x: crop_x,
            y: crop_y,
            width: crop_w,
            height: crop_h,
        },
    })
}

/// Decoded RGBA image stored for compositing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageData {
    pub width_px: u32,
    pub height_px: u32,
    pub bgra: Vec<u8>,
}

/// Persistent client-side graphics store updated from `GraphicsImage`/`Place`/`Remove`.
#[derive(Debug, Default)]
pub struct GraphicsState {
    pub images: BTreeMap<u32, ImageData>,
    pending: BTreeMap<u32, PendingImage>,
    pub placements: Vec<GraphicsPlace>,
}

#[derive(Debug)]
struct PendingImage {
    width_px: u32,
    height_px: u32,
    total_len: u32,
    rgba: Vec<u8>,
    received: usize,
}

impl GraphicsState {
    pub fn apply_image(&mut self, image: &GraphicsImage) -> bool {
        let pending = self
            .pending
            .entry(image.id)
            .or_insert_with(|| PendingImage {
                width_px: image.width_px,
                height_px: image.height_px,
                total_len: image.total_len,
                rgba: vec![0u8; image.total_len as usize],
                received: 0,
            });
        if pending.total_len != image.total_len
            || pending.width_px != image.width_px
            || pending.height_px != image.height_px
        {
            *pending = PendingImage {
                width_px: image.width_px,
                height_px: image.height_px,
                total_len: image.total_len,
                rgba: vec![0u8; image.total_len as usize],
                received: 0,
            };
        }
        let start = image.offset as usize;
        let end = start.saturating_add(image.bytes.len());
        if end <= pending.rgba.len() {
            pending.rgba[start..end].copy_from_slice(&image.bytes);
        }
        pending.received = pending.received.max(end);
        let complete = image.done
            && pending.received >= pending.rgba.len()
            && pending.rgba.len()
                >= (pending.width_px as usize)
                    .saturating_mul(pending.height_px as usize)
                    .saturating_mul(4);
        if !complete {
            return false;
        }
        if let Some(done) = self.pending.remove(&image.id) {
            let width = done.width_px as usize;
            let height = done.height_px as usize;
            let row_bytes = width.saturating_mul(4);
            let mut bgra = done.rgba;
            for pixel in bgra.as_chunks_mut::<4>().0 {
                pixel.swap(0, 2);
            }
            // StretchDIBits source cropping is reliable only for bottom-up DIBs.
            if row_bytes > 0 && height > 1 && bgra.len() >= row_bytes.saturating_mul(height) {
                for y in 0..height / 2 {
                    let bottom = (height - 1 - y) * row_bytes;
                    let (upper, lower) = bgra.split_at_mut(bottom);
                    upper[y * row_bytes..(y + 1) * row_bytes]
                        .swap_with_slice(&mut lower[..row_bytes]);
                }
            }
            self.images.insert(
                image.id,
                ImageData {
                    width_px: done.width_px,
                    height_px: done.height_px,
                    bgra,
                },
            );
            return true;
        }
        false
    }

    pub fn apply_place(&mut self, place: GraphicsPlace) {
        if !self.placements.contains(&place) {
            self.placements.push(place);
        }
    }

    pub fn apply_remove(&mut self, remove: &GraphicsRemove) {
        match remove.placement_id {
            Some(placement_id) => {
                self.placements.retain(|place| {
                    place.image_id != remove.image_id || place.placement_id != placement_id
                });
            }
            None => {
                self.placements
                    .retain(|place| place.image_id != remove.image_id);
            }
        }
        if remove.remove_image {
            self.images.remove(&remove.image_id);
            self.pending.remove(&remove.image_id);
        }
    }

    /// Current visible placements clipped to their pane rectangles and the grid.
    pub fn visible_placements(
        &self,
        panes: &[CellRect],
        content: CellRect,
        cell_w: i32,
        cell_h: i32,
    ) -> Vec<ClippedImage> {
        let mut images = Vec::new();
        for place in &self.placements {
            let Some(image) = self.images.get(&place.image_id) else {
                continue;
            };
            if let Some(clipped) = clip_placement(
                place,
                panes,
                content,
                (image.width_px, image.height_px),
                cell_w,
                cell_h,
            ) {
                images.push(clipped);
            }
        }
        images.sort_by_key(|image| {
            (
                image.layer.as_u8(),
                image.z,
                image.image_id,
                image.placement_id,
                image.y_px,
                image.x_px,
            )
        });
        images
    }
}

/// Native window-selection highlight rectangle in grid cells.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SelectionSpan {
    pub row: u16,
    pub start_col: u16,
    pub end_col: u16,
}

/// Cursor shape for GDI/window decoration.
pub fn cursor_shape_name(shape: CursorShape) -> &'static str {
    match shape {
        CursorShape::Block => "block",
        CursorShape::Bar => "bar",
        CursorShape::Underline => "underline",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use termina_proto::attrs;

    fn cell(text: &str) -> Cell {
        Cell {
            text: text.to_string(),
            width: 1,
            fg: Color::Default,
            bg: Color::Default,
            attrs: 0,
        }
    }

    #[test]
    fn resolves_configured_colors_and_font_mapping() {
        let config = Config::default();
        let theme = Theme::from_config(&config);
        assert_eq!(theme.font_families(), vec!["monospace".to_string()]);
        assert!(theme.font_px() > 0);
        assert!(theme.cell_size_px().0 > 0 && theme.cell_size_px().1 > 0);
        assert_eq!(
            resolve_color(Color::Default, &theme.palette, theme.foreground),
            theme.foreground
        );
        assert_eq!(
            resolve_color(Color::Rgb(1, 2, 3), &theme.palette, theme.foreground),
            Rgb::new(1, 2, 3)
        );
        assert_eq!(
            resolve_color(Color::Indexed(1), &theme.palette, theme.foreground),
            theme.palette[1]
        );
        assert_eq!(
            resolve_color(Color::Indexed(16), &theme.palette, theme.foreground),
            Rgb::new(0, 0, 0)
        );
        let mut custom = config.clone();
        custom.font.family = "Primary".to_string();
        custom.font.fallback = vec!["Fallback".to_string()];
        assert_eq!(
            Theme::from_config(&custom).font_families(),
            vec!["Primary".to_string(), "Fallback".to_string()]
        );
        // Cell attributes stay attached to the cell for renderer styling.
        let styled = Cell {
            text: "x".to_string(),
            width: 1,
            fg: Color::Indexed(2),
            bg: Color::Indexed(3),
            attrs: attrs::BOLD,
        };
        assert_eq!(styled.attrs & attrs::BOLD, attrs::BOLD);
    }

    #[test]
    fn applies_full_cells_and_cursor() {
        let mut grid = Grid::default();
        grid.apply_full(&Full {
            cols: 2,
            rows: 2,
            cells: vec![cell("a"); 4],
        })
        .expect("full");
        grid.apply_cells(&Cells {
            updates: vec![termina_proto::RowUpdate {
                row: 1,
                col: 1,
                cells: vec![cell("z"); 2],
            }],
        });
        assert_eq!(grid.cell(1, 0).unwrap().text, "a");
        assert_eq!(grid.cell(1, 1).unwrap().text, "z");
        grid.apply_cursor(&Cursor {
            visible: true,
            row: 1,
            col: 0,
            shape: CursorShape::Bar,
        });
        assert_eq!(grid.cursor.as_ref().unwrap().shape, CursorShape::Bar);
        assert_eq!(cursor_shape_name(CursorShape::Underline), "underline");
    }

    #[test]
    fn derives_panes_and_clips_images_at_dividers() {
        // 8x4 grid: tab bar row 0, vertical divider col 3 on rows 1..4, horizontal divider row 2
        // on cols 4..8.
        let mut cells = vec![cell(" "); 32];
        for row in 1..4 {
            cells[row * 8 + 3] = cell("│");
        }
        for col in 4..8 {
            cells[2 * 8 + col] = cell("─");
        }
        let mut grid = Grid::default();
        grid.apply_full(&Full {
            cols: 8,
            rows: 4,
            cells,
        })
        .expect("full");
        let panes = pane_rects(&grid, Some(0));
        assert_eq!(
            panes,
            vec![
                CellRect {
                    x: 0,
                    y: 1,
                    width: 3,
                    height: 3
                },
                CellRect {
                    x: 4,
                    y: 1,
                    width: 4,
                    height: 1
                },
                CellRect {
                    x: 4,
                    y: 3,
                    width: 4,
                    height: 1
                },
            ]
        );
        let content = CellRect {
            x: 0,
            y: 1,
            width: 8,
            height: 3,
        };
        let place = GraphicsPlace {
            image_id: 5,
            placement_id: 6,
            row: 1,
            col: 2,
            cols: 2,
            rows: 1,
            off_x_px: 0,
            off_y_px: 0,
            pixel_width: 200,
            pixel_height: 100,
            source_x: 0,
            source_y: 0,
            source_width: 400,
            source_height: 100,
            z: 2,
            layer: GraphicsLayer::AboveText,
        };
        let clipped =
            clip_placement(&place, &panes, content, (400, 100), 100, 100).expect("clipped");
        assert_eq!(clipped.x_px, 200);
        assert_eq!(clipped.y_px, 100);
        assert_eq!(clipped.width_px, 100);
        assert_eq!(clipped.height_px, 100);
        assert_eq!(clipped.source.x, 0);
        assert_eq!(clipped.source.width, 200);

        let mut graphics = GraphicsState::default();
        graphics.apply_image(&GraphicsImage {
            id: 5,
            width_px: 400,
            height_px: 100,
            total_len: 160_000,
            offset: 0,
            bytes: vec![255; 160_000],
            done: true,
        });
        graphics.apply_place(place);
        let visible = graphics.visible_placements(&panes, content, 100, 100);
        assert_eq!(visible.len(), 1);
        assert_eq!(visible[0].width_px, 100);
        graphics.apply_remove(&GraphicsRemove {
            image_id: 5,
            placement_id: None,
            remove_image: false,
        });
        assert!(
            graphics
                .visible_placements(&panes, content, 100, 100)
                .is_empty()
        );
        assert!(graphics.images.contains_key(&5));
        graphics.apply_remove(&GraphicsRemove {
            image_id: 5,
            placement_id: Some(6),
            remove_image: true,
        });
        assert!(!graphics.images.contains_key(&5));
    }

    #[test]
    fn virtual_placeholder_rows_share_placement_id_and_crop_full_width() {
        let panes = [CellRect {
            x: 0,
            y: 0,
            width: 20,
            height: 10,
        }];
        let content = panes[0];
        let row = |row: i32, source_y: u32| GraphicsPlace {
            image_id: 9,
            placement_id: 1,
            row,
            col: 4,
            cols: 10,
            rows: 1,
            off_x_px: 0,
            off_y_px: 0,
            pixel_width: 100,
            pixel_height: 20,
            source_x: 0,
            source_y,
            source_width: 100,
            source_height: 10,
            z: -1,
            layer: GraphicsLayer::BelowText,
        };
        let mut graphics = GraphicsState::default();
        graphics.apply_image(&GraphicsImage {
            id: 9,
            width_px: 100,
            height_px: 20,
            total_len: 100 * 20 * 4,
            offset: 0,
            bytes: vec![255; 100 * 20 * 4],
            done: true,
        });
        graphics.apply_place(row(1, 0));
        graphics.apply_place(row(2, 10));
        let visible = graphics.visible_placements(&panes, content, 10, 20);
        assert_eq!(visible.len(), 2);
        assert_eq!((visible[0].y_px, visible[0].source.y), (20, 0));
        assert_eq!((visible[1].y_px, visible[1].source.y), (40, 10));
        graphics.apply_remove(&GraphicsRemove {
            image_id: 9,
            placement_id: None,
            remove_image: false,
        });
        assert!(graphics.placements.is_empty());
        assert!(graphics.images.contains_key(&9));
    }

    #[test]
    fn image_pixels_are_stored_bottom_up_as_bgra() {
        let mut graphics = GraphicsState::default();
        assert!(graphics.apply_image(&GraphicsImage {
            id: 12,
            width_px: 2,
            height_px: 2,
            total_len: 16,
            offset: 0,
            // top row red, bottom row blue in RGBA
            bytes: vec![
                255, 0, 0, 255, 255, 0, 0, 255, 0, 0, 255, 255, 0, 0, 255, 255,
            ],
            done: true,
        }));
        let stored = graphics.images.get(&12).expect("image");
        // Bottom-up DIB: bottom row first, BGRA byte order.
        assert_eq!(&stored.bgra[0..4], &[255, 0, 0, 255]);
        assert_eq!(&stored.bgra[8..12], &[0, 0, 255, 255]);
    }
    #[test]
    fn dims_colors_toward_background_for_unfocused_panes() {
        let bg = Rgb::new(10, 20, 30);
        assert_eq!(
            dim_color(Rgb::new(110, 120, 130), bg, 0.0),
            Rgb::new(110, 120, 130)
        );
        assert_eq!(dim_color(Rgb::new(110, 120, 130), bg, 1.0), bg);
        let half = dim_color(Rgb::new(110, 120, 130), bg, 0.5);
        assert_eq!(half, Rgb::new(60, 70, 80));
        let mut config = Config::default();
        config.colors.unfocused_dim = 0.3;
        let theme = Theme::from_config(&config);
        assert_eq!(theme.unfocused_dim, 0.3);
    }
}
