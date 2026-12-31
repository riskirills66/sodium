//! Platform-neutral client render state: composed grid, configured theme, font and clipping
//! (R4, R9, R18, R31, R32, R33, R66–R68).

use std::collections::BTreeMap;

use termina_core::config::{Config, FontConfig, Rgb};
use termina_proto::{
    Cell, Cells, Color, Cursor, CursorShape, Full, GraphicsImage, GraphicsPlace, GraphicsRemove,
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

/// An image placement clipped to its pane and the visible grid.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClippedImage {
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

/// Clip one placement to the pane containing its origin and to the grid content rectangle.
/// Placements outside the visible viewport are dropped; partial placements are source-cropped.
pub fn clip_placement(
    place: &GraphicsPlace,
    panes: &[CellRect],
    grid: CellRect,
    image_px: (u32, u32),
) -> Option<ClippedImage> {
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
    let image_w = image_px.0.max(1);
    let image_h = image_px.1.max(1);
    let left = u32::from(clip.x) - u32::from(raw.x);
    let top = u32::from(clip.y) - u32::from(raw.y);
    let crop_x = scale_dimension(image_w, left, place.cols);
    let crop_y = scale_dimension(image_h, top, place.rows);
    let crop_w = scale_dimension(image_w, u32::from(clip.width), place.cols)
        .max(1)
        .min(image_w.saturating_sub(crop_x).max(1));
    let crop_h = scale_dimension(image_h, u32::from(clip.height), place.rows)
        .max(1)
        .min(image_h.saturating_sub(crop_y).max(1));
    Some(ClippedImage {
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

/// Decoded RGBA image stored for compositing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageData {
    pub width_px: u32,
    pub height_px: u32,
    pub rgba: Vec<u8>,
}

/// Persistent client-side graphics store updated from `GraphicsImage`/`Place`/`Remove`.
#[derive(Debug, Default)]
pub struct GraphicsState {
    pub images: BTreeMap<u32, ImageData>,
    pending: BTreeMap<u32, PendingImage>,
    pub placements: BTreeMap<(u32, u32), GraphicsPlace>,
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
            self.images.insert(
                image.id,
                ImageData {
                    width_px: done.width_px,
                    height_px: done.height_px,
                    rgba: done.rgba,
                },
            );
            return true;
        }
        false
    }

    pub fn apply_place(&mut self, place: GraphicsPlace) {
        self.placements
            .insert((place.image_id, place.placement_id), place);
    }

    pub fn apply_remove(&mut self, remove: &GraphicsRemove) {
        match remove.placement_id {
            Some(placement_id) => {
                self.placements.remove(&(remove.image_id, placement_id));
            }
            None => {
                self.placements
                    .retain(|(image_id, _), _| *image_id != remove.image_id);
                self.images.remove(&remove.image_id);
                self.pending.remove(&remove.image_id);
            }
        }
    }

    /// Current visible placements clipped to their pane rectangles and the grid.
    pub fn visible_placements(&self, panes: &[CellRect], content: CellRect) -> Vec<ClippedImage> {
        let mut images = Vec::new();
        for place in self.placements.values() {
            let Some(image) = self.images.get(&place.image_id) else {
                continue;
            };
            if let Some(clipped) =
                clip_placement(place, panes, content, (image.width_px, image.height_px))
            {
                images.push(clipped);
            }
        }
        images.sort_by_key(|image| (image.z, image.image_id, image.placement_id));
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
            cols: 4,
            rows: 1,
            off_x_px: 4,
            off_y_px: 0,
            z: 2,
        };
        let clipped = clip_placement(&place, &panes, content, (400, 100)).expect("clipped");
        assert_eq!(clipped.col, 2);
        assert_eq!(clipped.cols, 1);
        assert_eq!(clipped.source.width, 100);
        assert_eq!(clipped.off_x_px, 4);

        let mut graphics = GraphicsState::default();
        graphics.apply_image(&GraphicsImage {
            id: 5,
            width_px: 4,
            height_px: 1,
            total_len: 16,
            offset: 0,
            bytes: vec![255; 16],
            done: true,
        });
        graphics.apply_place(place);
        let visible = graphics.visible_placements(&panes, content);
        assert_eq!(visible.len(), 1);
        assert_eq!(visible[0].cols, 1);
        graphics.apply_remove(&GraphicsRemove {
            image_id: 5,
            placement_id: None,
        });
        assert!(graphics.visible_placements(&panes, content).is_empty());
    }
}
