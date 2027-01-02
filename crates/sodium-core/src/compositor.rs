//! Composed cell grid: tab bar, pane snapshots, dividers and cursor (R9, R35, R66, R67).

use sodium_proto as proto;

use crate::config::{BorderLines, Rgb, TabsPosition};
use crate::layout::{DividerOrientation, Layout, Rect, floating_rects, tab_geometry};
use crate::status::{StatusLine, StyledChar, truncate_title};
use crate::terminal::{Color as TermColor, CursorShape as TermCursorShape, Snapshot};

pub const TAB_BAR_ROWS: u16 = 1;

/// The tab-content area of a `cols` x `rows` grid, excluding the tab bar row.
pub fn content_rect(cols: u16, rows: u16, position: TabsPosition) -> Rect {
    if rows == 0 {
        return Rect::new(0, 0, cols, 0);
    }
    match position {
        TabsPosition::Top => Rect::new(0, 1, cols, rows - 1),
        TabsPosition::Bottom => Rect::new(0, 0, cols, rows - 1),
    }
}

/// The row occupied by the tab bar, if the grid has any rows.
pub fn tab_bar_row(rows: u16, position: TabsPosition) -> Option<u16> {
    if rows == 0 {
        None
    } else {
        Some(match position {
            TabsPosition::Top => 0,
            TabsPosition::Bottom => rows - 1,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ComposedCursor {
    pub row: u16,
    pub col: u16,
    pub shape: proto::CursorShape,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComposedGrid {
    pub cols: u16,
    pub rows: u16,
    pub cells: Vec<proto::Cell>,
    pub cursor: Option<ComposedCursor>,
}

impl ComposedGrid {
    pub fn empty() -> Self {
        ComposedGrid {
            cols: 0,
            rows: 0,
            cells: Vec::new(),
            cursor: None,
        }
    }

    pub fn cell(&self, row: u16, col: u16) -> Option<&proto::Cell> {
        if row >= self.rows || col >= self.cols {
            return None;
        }
        self.cells
            .get(row as usize * self.cols as usize + col as usize)
    }

    pub fn row_text(&self, row: u16) -> String {
        if row >= self.rows {
            return String::new();
        }
        let mut text = String::new();
        for col in 0..self.cols {
            if let Some(cell) = self.cell(row, col)
                && cell.width != 0
            {
                text.push_str(&cell.text);
            }
        }
        text.trim_end().to_string()
    }
}

/// One pane's snapshot supplied to the compositor.
pub struct PaneSnapshot<'a> {
    pub pane_id: u32,
    pub snapshot: &'a Snapshot,
}

/// Grid and active-tab inputs for composing one frame.
pub struct ComposeParams<'a> {
    pub cols: u16,
    pub rows: u16,
    pub position: TabsPosition,
    pub tab_count: usize,
    pub active_tab_index: usize,
    pub layout: &'a Layout,
    pub focused_pane: u32,
    pub zoomed_pane: Option<u32>,
    pub floating_pane: Option<u32>,
}

/// Optional rendering features layered on the base composed grid.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ComposeOptions {
    /// Mark cells of unfocused panes with the terminal DIM attribute.
    pub dim_unfocused: bool,
    /// Optional title per tab (empty keeps the ordinal label).
    pub tab_titles: Vec<String>,
    /// Configured left/right status text rendered on the tab bar row.
    pub status: StatusLine,
    /// Box-drawing style for tiled dividers and the floating border.
    pub border_lines: BorderLines,
    /// Foreground colour for border cells adjacent to the focused pane.
    pub pane_active_border: Option<Rgb>,
}

fn blank_cell() -> proto::Cell {
    proto::Cell {
        text: " ".to_string(),
        width: 1,
        fg: proto::Color::Default,
        bg: proto::Color::Default,
        attrs: 0,
    }
}

/// Compose the active tab into a `cols` x `rows` cell grid with default styling.
pub fn compose(params: &ComposeParams<'_>, panes: &[PaneSnapshot<'_>]) -> ComposedGrid {
    compose_with(params, panes, &ComposeOptions::default())
}

/// Compose the active tab, applying status texts, tab titles and unfocused dimming.
pub fn compose_with(
    params: &ComposeParams<'_>,
    panes: &[PaneSnapshot<'_>],
    options: &ComposeOptions,
) -> ComposedGrid {
    let mut grid = ComposedGrid::empty();
    compose_into(params, panes, options, &mut grid);
    grid
}

/// Compose into `out`, reusing its cell vector and cell text storage.
pub fn compose_into(
    params: &ComposeParams<'_>,
    panes: &[PaneSnapshot<'_>],
    options: &ComposeOptions,
    out: &mut ComposedGrid,
) {
    let ComposeParams {
        cols,
        rows,
        position,
        tab_count,
        active_tab_index,
        layout,
        focused_pane,
        zoomed_pane,
        floating_pane,
    } = *params;
    let total = cols as usize * rows as usize;
    out.cols = cols;
    out.rows = rows;
    if out.cells.len() != total {
        out.cells.clear();
        out.cells.reserve(total);
        out.cells.resize_with(total, blank_cell);
    }
    for cell in &mut out.cells {
        reset_cell(cell);
    }
    let cells = &mut out.cells;
    let content = content_rect(cols, rows, position);
    let geometry = tab_geometry(layout, content, floating_pane, zoomed_pane);
    let focused_rect = geometry.pane(focused_pane);
    let active_border_color = |active: bool| {
        if active {
            options
                .pane_active_border
                .map_or(proto::Color::Default, |rgb| {
                    proto::Color::Rgb(rgb.r, rgb.g, rgb.b)
                })
        } else {
            proto::Color::Default
        }
    };
    let floating = if zoomed_pane.is_none() {
        floating_pane.and_then(|pane_id| {
            floating_rects(content).map(|(outer, inner)| (pane_id, outer, inner))
        })
    } else {
        None
    };

    // Copy tiled pane snapshots into their rectangles.
    for pane_rect in &geometry.panes {
        if floating.is_some_and(|(pane_id, _, _)| pane_id == pane_rect.pane_id) {
            continue;
        }
        let Some(pane) = panes.iter().find(|pane| pane.pane_id == pane_rect.pane_id) else {
            continue;
        };
        let dim = options.dim_unfocused && pane_rect.pane_id != focused_pane;
        blit_pane(cells, cols, rows, pane_rect.rect, pane.snapshot, dim);
    }

    // Mark divider cells and draw box-drawing characters with junctions.
    let mut divider_map: Vec<Option<DividerOrientation>> = vec![None; total];
    for divider in &geometry.dividers {
        for dy in 0..divider.rect.height {
            let y = divider.rect.y as u32 + dy as u32;
            if y >= rows as u32 {
                continue;
            }
            for dx in 0..divider.rect.width {
                let x = divider.rect.x as u32 + dx as u32;
                if x >= cols as u32 {
                    continue;
                }
                divider_map[y as usize * cols as usize + x as usize] = Some(divider.orientation);
            }
        }
    }
    for y in 0..rows {
        for x in 0..cols {
            let index = y as usize * cols as usize + x as usize;
            if let Some(orientation) = divider_map[index] {
                let is_divider = |px: i32, py: i32| -> bool {
                    if px < 0 || py < 0 || px >= cols as i32 || py >= rows as i32 {
                        return false;
                    }
                    divider_map[py as usize * cols as usize + px as usize].is_some()
                };
                let xi = x as i32;
                let yi = y as i32;
                let up = is_divider(xi, yi - 1);
                let down = is_divider(xi, yi + 1);
                let left = is_divider(xi - 1, yi);
                let right = is_divider(xi + 1, yi);
                let glyph = divider_glyph(up, down, left, right, orientation, options.border_lines);
                let active = focused_rect.is_some_and(|rect| borders_rect(rect, x, y));
                let cell = &mut cells[index];
                cell.text.clear();
                cell.text.push(glyph);
                cell.width = 1;
                cell.fg = active_border_color(active);
                cell.bg = proto::Color::Default;
                cell.attrs = 0;
            }
        }
    }

    // Draw the floating pane over the tiles and dividers.
    if let Some((pane_id, outer, inner)) = floating {
        if let Some(pane) = panes.iter().find(|pane| pane.pane_id == pane_id) {
            let dim = options.dim_unfocused && pane_id != focused_pane;
            blit_pane(cells, cols, rows, inner, pane.snapshot, dim);
        }
        draw_floating_border(
            cells,
            cols,
            rows,
            outer,
            options.border_lines,
            active_border_color(pane_id == focused_pane),
        );
    }

    // Render the single tab-bar row: optional left status, tabs, right status.
    if let Some(bar_row) = tab_bar_row(rows, position) {
        let bar = status_bar_cells(
            cols,
            tab_count,
            active_tab_index,
            &options.tab_titles,
            &options.status,
        );
        for (col, cell) in bar.into_iter().enumerate() {
            cells[bar_row as usize * cols as usize + col] = cell;
        }
    }

    // Only the focused pane's cursor is composed, at its composed-grid position.
    let cursor = geometry.pane(focused_pane).and_then(|rect| {
        let snapshot = panes
            .iter()
            .find(|pane| pane.pane_id == focused_pane)?
            .snapshot;
        if !snapshot.cursor.visible || rect.is_empty() {
            return None;
        }
        let local_row = snapshot.cursor.row;
        let local_col = snapshot.cursor.col;
        if local_row >= rect.height || local_col >= rect.width {
            return None;
        }
        let row = rect.y + local_row;
        let col = rect.x + local_col;
        if row >= rows || col >= cols {
            return None;
        }
        if let Some((pane_id, outer, _)) = floating
            && pane_id != focused_pane
            && outer.contains(col, row)
        {
            return None;
        }
        Some(ComposedCursor {
            row,
            col,
            shape: match snapshot.cursor.shape {
                TermCursorShape::Block => proto::CursorShape::Block,
                TermCursorShape::Bar => proto::CursorShape::Bar,
                TermCursorShape::Underline => proto::CursorShape::Underline,
            },
        })
    });

    out.cursor = cursor;
}

fn blit_pane(
    cells: &mut [proto::Cell],
    cols: u16,
    rows: u16,
    rect: Rect,
    snapshot: &Snapshot,
    dim: bool,
) {
    for row in 0..rect.height {
        let dest_row = rect.y as u32 + row as u32;
        if dest_row >= rows as u32 {
            continue;
        }
        for col in 0..rect.width {
            let dest_col = rect.x as u32 + col as u32;
            if dest_col >= cols as u32 {
                continue;
            }
            let dest = &mut cells[dest_row as usize * cols as usize + dest_col as usize];
            match snapshot.cell(row, col) {
                Some(source) => map_cell_into(dest, source, dim),
                None => reset_cell(dest),
            }
        }
    }
}

fn draw_floating_border(
    cells: &mut [proto::Cell],
    cols: u16,
    rows: u16,
    outer: Rect,
    lines: BorderLines,
    fg: proto::Color,
) {
    if outer.width < 2 || outer.height < 2 {
        return;
    }
    let (top_left, top_right, bottom_left, bottom_right, horizontal, vertical) = match lines {
        BorderLines::Single => ("┌", "┐", "└", "┘", "─", "│"),
        BorderLines::Double => ("╔", "╗", "╚", "╝", "═", "║"),
    };
    let glyph = |text: &str| proto::Cell {
        text: text.to_string(),
        width: 1,
        fg,
        bg: proto::Color::Default,
        attrs: 0,
    };
    let right = outer.x + outer.width - 1;
    let bottom = outer.y + outer.height - 1;
    let mut put = |x: u16, y: u16, text: &str| {
        if x < cols && y < rows {
            cells[y as usize * cols as usize + x as usize] = glyph(text);
        }
    };
    for x in outer.x..=right {
        put(
            x,
            outer.y,
            if x == outer.x {
                top_left
            } else if x == right {
                top_right
            } else {
                horizontal
            },
        );
        put(
            x,
            bottom,
            if x == outer.x {
                bottom_left
            } else if x == right {
                bottom_right
            } else {
                horizontal
            },
        );
    }
    for y in (outer.y + 1)..bottom {
        put(outer.x, y, vertical);
        put(right, y, vertical);
    }
}

fn borders_rect(rect: Rect, x: u16, y: u16) -> bool {
    if rect.width == 0 || rect.height == 0 {
        return false;
    }
    let left = i32::from(rect.x);
    let top = i32::from(rect.y);
    let right = left + i32::from(rect.width) - 1;
    let bottom = top + i32::from(rect.height) - 1;
    let x = i32::from(x);
    let y = i32::from(y);
    x >= left - 1 && x <= right + 1 && y >= top - 1 && y <= bottom + 1
}

fn reset_cell(cell: &mut proto::Cell) {
    cell.text.clear();
    cell.text.push(' ');
    cell.width = 1;
    cell.fg = proto::Color::Default;
    cell.bg = proto::Color::Default;
    cell.attrs = 0;
}

fn map_cell_into(cell: &mut proto::Cell, source: &crate::terminal::SnapshotCell, dim: bool) {
    cell.text.clear();
    cell.text.push_str(&source.text);
    cell.width = source.width;
    cell.fg = map_color(source.fg);
    cell.bg = map_color(source.bg);
    cell.attrs = source.attrs | if dim { proto::attrs::DIM } else { 0 };
}

fn map_color(color: TermColor) -> proto::Color {
    match color {
        TermColor::Default => proto::Color::Default,
        TermColor::Indexed(index) => proto::Color::Indexed(index),
        TermColor::Rgb(r, g, b) => proto::Color::Rgb(r, g, b),
    }
}

fn divider_glyph(
    up: bool,
    down: bool,
    left: bool,
    right: bool,
    orientation: DividerOrientation,
    lines: BorderLines,
) -> char {
    let vertical = up || down;
    let horizontal = left || right;
    let single = lines == BorderLines::Single;
    if vertical && horizontal {
        match (up, down, left, right) {
            (true, true, true, true) => {
                if single {
                    '┼'
                } else {
                    '╬'
                }
            }
            (true, true, true, false) => {
                if single {
                    '┤'
                } else {
                    '╣'
                }
            }
            (true, true, false, true) => {
                if single {
                    '├'
                } else {
                    '╠'
                }
            }
            (true, false, true, true) => {
                if single {
                    '┴'
                } else {
                    '╩'
                }
            }
            (false, true, true, true) => {
                if single {
                    '┬'
                } else {
                    '╦'
                }
            }
            (false, true, false, true) => {
                if single {
                    '┌'
                } else {
                    '╔'
                }
            }
            (false, true, true, false) => {
                if single {
                    '┐'
                } else {
                    '╗'
                }
            }
            (true, false, false, true) => {
                if single {
                    '└'
                } else {
                    '╚'
                }
            }
            (true, false, true, false) => {
                if single {
                    '┘'
                } else {
                    '╝'
                }
            }
            _ => {
                if single {
                    '┼'
                } else {
                    '╬'
                }
            }
        }
    } else if vertical {
        if single { '│' } else { '║' }
    } else if horizontal {
        if single { '─' } else { '═' }
    } else {
        match orientation {
            DividerOrientation::Vertical => {
                if single {
                    '│'
                } else {
                    '║'
                }
            }
            DividerOrientation::Horizontal => {
                if single {
                    '─'
                } else {
                    '═'
                }
            }
        }
    }
}

/// Build the cell-rendered tab bar row for `width` columns (R9, R35).
///
/// Labels are 1-based ordinals separated by one space, the active tab is reversed,
/// and the contiguous window keeps the active tab visible when tabs overflow.
pub fn tab_bar_cells(width: u16, tab_count: usize, active_index: usize) -> Vec<proto::Cell> {
    status_bar_cells(width, tab_count, active_index, &[], &StatusLine::default())
}

/// Map a status-row column to the tab index whose visible label contains it.
pub(crate) fn status_bar_tab_at(
    width: u16,
    tab_count: usize,
    active_index: usize,
    titles: &[String],
    status: &StatusLine,
    col: u16,
) -> Option<usize> {
    let width = width as usize;
    let col = col as usize;
    if width == 0 || tab_count == 0 || col >= width {
        return None;
    }
    let (tabs_start, tabs_end) = status_tabs_range(width, status)?;
    if col < tabs_start || col >= tabs_end {
        return None;
    }
    let available = tabs_end - tabs_start;
    if !status.tabs.is_empty() {
        let labels = &status.tabs;
        let active = active_index.min(labels.len() - 1);
        let (start, end) =
            visible_tab_window(labels.len(), active, available, 0, |i| labels[i].len());
        let mut x = tabs_start;
        for (index, label) in labels.iter().enumerate().take(end).skip(start) {
            let len = label.len();
            let item_end = x.saturating_add(len).min(tabs_end);
            if col >= x && col < item_end {
                return Some(index);
            }
            if x.saturating_add(len) >= tabs_end {
                break;
            }
            x = x.saturating_add(len);
        }
        return None;
    }
    let active = active_index.min(tab_count - 1);
    let labels = legacy_tab_labels(tab_count, titles, status.max_title_width);
    let (start, end) = visible_tab_window(tab_count, active, available, 1, |i| {
        labels[i].chars().count()
    });
    let mut x = tabs_start;
    for (position, index) in (start..end).enumerate() {
        if position > 0 {
            if x >= tabs_end {
                break;
            }
            x += 1;
        }
        let len = labels[index].chars().count();
        let item_end = x.saturating_add(len).min(tabs_end);
        if col >= x && col < item_end {
            return Some(index);
        }
        if x.saturating_add(len) >= tabs_end {
            break;
        }
        x = x.saturating_add(len);
    }
    None
}

fn status_tabs_range(width: usize, status: &StatusLine) -> Option<(usize, usize)> {
    let left_visible = status.left.cells().len().min(width);
    let right_len = status.right.cells().len().min(width);
    let right_start = width.saturating_sub(right_len);
    let tabs_start = if left_visible == 0 {
        0
    } else {
        (left_visible + 1).min(width)
    };
    let tabs_end = if right_len == 0 {
        width
    } else {
        right_start.saturating_sub(1)
    };
    (tabs_start < tabs_end).then_some((tabs_start, tabs_end))
}

fn visible_tab_window(
    count: usize,
    active: usize,
    available: usize,
    gap: usize,
    length_at: impl Fn(usize) -> usize,
) -> (usize, usize) {
    if count == 0 {
        return (0, 0);
    }
    let mut total = count.saturating_sub(1).saturating_mul(gap);
    for index in 0..count {
        total = total.saturating_add(length_at(index));
    }
    if total <= available {
        return (0, count);
    }
    let active = active.min(count - 1);
    let mut start = active;
    let mut end = active + 1;
    let mut used = length_at(active);
    while start > 0 {
        let add = length_at(start - 1).saturating_add(gap);
        if used.saturating_add(add) > available {
            break;
        }
        start -= 1;
        used = used.saturating_add(add);
    }
    while end < count {
        let add = length_at(end).saturating_add(gap);
        if used.saturating_add(add) > available {
            break;
        }
        end += 1;
        used = used.saturating_add(add);
    }
    (start, end)
}

fn legacy_tab_labels(tab_count: usize, titles: &[String], max_title_width: usize) -> Vec<String> {
    (0..tab_count)
        .map(|index| {
            let ordinal = index + 1;
            let title = titles.get(index).map(|title| title.trim()).unwrap_or("");
            if title.is_empty() {
                ordinal.to_string()
            } else {
                format!("{ordinal}:{}", truncate_title(title, max_title_width))
            }
        })
        .collect()
}

fn styled_cell(cell: StyledChar) -> proto::Cell {
    proto::Cell {
        text: cell.ch.to_string(),
        width: 1,
        fg: cell.fg,
        bg: proto::Color::Default,
        attrs: 0,
    }
}

fn status_bar_cells(
    width: u16,
    tab_count: usize,
    active_index: usize,
    titles: &[String],
    status: &StatusLine,
) -> Vec<proto::Cell> {
    let width = width as usize;
    let mut cells = vec![blank_cell(); width];
    if width == 0 {
        return cells;
    }
    let left = status.left.cells();
    let right = status.right.cells();
    let left_visible = left.len().min(width);
    for (index, cell) in left[..left_visible].iter().enumerate() {
        cells[index] = styled_cell(*cell);
    }
    let right = &right[..right.len().min(width)];
    let right_start = width.saturating_sub(right.len());
    for (index, cell) in right.iter().enumerate() {
        if right_start + index < width {
            cells[right_start + index] = styled_cell(*cell);
        }
    }
    if tab_count == 0 {
        return cells;
    }
    let Some((tabs_start, tabs_end)) = status_tabs_range(width, status) else {
        return cells;
    };
    let available = tabs_end - tabs_start;
    if !status.tabs.is_empty() {
        let labels = &status.tabs;
        let active = active_index.min(labels.len() - 1);
        let (start, end) =
            visible_tab_window(labels.len(), active, available, 0, |i| labels[i].len());
        let mut x = tabs_start;
        'segments: for label in &labels[start..end] {
            for cell in label.cells() {
                if x >= tabs_end {
                    break 'segments;
                }
                cells[x] = styled_cell(*cell);
                x += 1;
            }
        }
        return cells;
    }
    let active = active_index.min(tab_count - 1);
    let labels = legacy_tab_labels(tab_count, titles, status.max_title_width);
    let (start, end) = visible_tab_window(tab_count, active, available, 1, |i| {
        labels[i].chars().count()
    });

    let mut x = tabs_start;
    for (position, index) in (start..end).enumerate() {
        if position > 0 {
            if x >= tabs_end {
                break;
            }
            x += 1;
        }
        let attrs = if index == active {
            proto::attrs::REVERSE
        } else {
            0
        };
        for ch in labels[index].chars() {
            if x >= tabs_end {
                break;
            }
            cells[x] = proto::Cell {
                text: ch.to_string(),
                width: 1,
                fg: proto::Color::Default,
                bg: proto::Color::Default,
                attrs,
            };
            x += 1;
        }
    }
    cells
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::TabsPosition;
    use crate::layout::{Layout, Rect};
    use crate::status::StyledText;
    use crate::terminal::{Color, SnapshotCell, SnapshotCursor};

    fn blank_snapshot(cols: u16, rows: u16) -> Snapshot {
        let cell = SnapshotCell {
            text: " ".to_string(),
            width: 1,
            fg: Color::Default,
            bg: Color::Default,
            attrs: 0,
        };
        Snapshot {
            cols,
            rows,
            cells: vec![cell; cols as usize * rows as usize],
            row_wrap: vec![false; rows as usize],
            cursor: SnapshotCursor {
                visible: true,
                row: 0,
                col: 0,
                shape: TermCursorShape::Block,
            },
            scrollback_rows: 0,
            total_rows: rows as usize,
            scrollbar_offset: 0,
            images: Vec::new(),
            placements: Vec::new(),
        }
    }

    fn set_text(snapshot: &mut Snapshot, row: u16, col: u16, text: &str) {
        let cell = &mut snapshot.cells[row as usize * snapshot.cols as usize + col as usize];
        cell.text = text.to_string();
        cell.width = 1;
    }

    #[test]
    fn layout_compositor_tab_bar_top_and_bottom() {
        let layout = Layout::leaf(1);
        let mut snapshot = blank_snapshot(20, 3);
        set_text(&mut snapshot, 0, 0, "A");
        snapshot.cursor.row = 0;
        snapshot.cursor.col = 0;

        let top = compose(
            &ComposeParams {
                cols: 20,
                rows: 4,
                position: TabsPosition::Top,
                tab_count: 1,
                active_tab_index: 0,
                layout: &layout,
                focused_pane: 1,
                zoomed_pane: None,
                floating_pane: None,
            },
            &[PaneSnapshot {
                pane_id: 1,
                snapshot: &snapshot,
            }],
        );
        assert_eq!(top.cols, 20);
        assert_eq!(top.rows, 4);
        assert_eq!(top.cells.len(), 80);
        assert_eq!(top.row_text(0), "1");
        assert_eq!(top.cell(0, 0).unwrap().attrs, proto::attrs::REVERSE);
        assert_eq!(top.cell(1, 0).unwrap().text, "A");
        assert_eq!(
            top.cursor,
            Some(ComposedCursor {
                row: 1,
                col: 0,
                shape: proto::CursorShape::Block
            })
        );

        let bottom = compose(
            &ComposeParams {
                cols: 20,
                rows: 4,
                position: TabsPosition::Bottom,
                tab_count: 2,
                active_tab_index: 1,
                layout: &layout,
                focused_pane: 1,
                zoomed_pane: None,
                floating_pane: None,
            },
            &[PaneSnapshot {
                pane_id: 1,
                snapshot: &snapshot,
            }],
        );
        assert_eq!(bottom.row_text(0), "A");
        assert_eq!(bottom.row_text(3), "1 2");
        assert_eq!(bottom.cell(3, 1).unwrap().attrs, 0);
        assert_eq!(bottom.cell(3, 2).unwrap().attrs, proto::attrs::REVERSE);
        assert_eq!(
            bottom.cursor,
            Some(ComposedCursor {
                row: 0,
                col: 0,
                shape: proto::CursorShape::Block
            })
        );
        assert_eq!(
            content_rect(20, 4, TabsPosition::Top),
            Rect::new(0, 1, 20, 3)
        );
        assert_eq!(
            content_rect(20, 4, TabsPosition::Bottom),
            Rect::new(0, 0, 20, 3)
        );
        assert_eq!(tab_bar_row(4, TabsPosition::Top), Some(0));
        assert_eq!(tab_bar_row(4, TabsPosition::Bottom), Some(3));
        assert_eq!(tab_bar_row(0, TabsPosition::Top), None);
    }

    #[test]
    fn layout_compositor_tab_bar_overflow_window_keeps_active_visible() {
        let row_of = |width: u16, count: usize, active: usize| -> String {
            tab_bar_cells(width, count, active)
                .into_iter()
                .map(|cell| cell.text)
                .collect()
        };
        assert_eq!(row_of(20, 3, 0), "1 2 3".to_string() + &" ".repeat(15));
        assert_eq!(row_of(5, 9, 0), "1 2 3");
        assert_eq!(row_of(5, 9, 4), "3 4 5");
        assert_eq!(row_of(5, 9, 8), "7 8 9");
        assert_eq!(row_of(4, 15, 14), "15  ");

        let cells = tab_bar_cells(5, 9, 8);
        assert_eq!(cells.len(), 5);
        assert_eq!(cells[0].text, "7");
        assert_eq!(cells[1].text, " ");
        assert_eq!(cells[2].text, "8");
        assert_eq!(cells[3].text, " ");
        assert_eq!(cells[4].text, "9");
        assert_eq!(cells[4].attrs, proto::attrs::REVERSE);
        assert_eq!(cells[0].attrs, 0);
        let empty = tab_bar_cells(5, 0, 0);
        assert!(empty.iter().all(|cell| cell.text == " "));
    }

    #[test]
    fn layout_status_bar_hit_tests_custom_and_legacy_tabs() {
        let status = StatusLine {
            left: StyledText::plain("L "),
            right: StyledText::plain(" R"),
            tabs: vec![
                StyledText::plain("A1 "),
                StyledText::plain("B2 "),
                StyledText::plain("C3 "),
            ],
            ..StatusLine::default()
        };
        assert_eq!(status_bar_tab_at(20, 3, 0, &[], &status, 2), None);
        assert_eq!(status_bar_tab_at(20, 3, 0, &[], &status, 3), Some(0));
        assert_eq!(status_bar_tab_at(20, 3, 0, &[], &status, 5), Some(0));
        assert_eq!(status_bar_tab_at(20, 3, 0, &[], &status, 6), Some(1));
        assert_eq!(status_bar_tab_at(20, 3, 0, &[], &status, 9), Some(2));
        assert_eq!(status_bar_tab_at(20, 3, 0, &[], &status, 12), None);
        assert_eq!(status_bar_tab_at(20, 3, 0, &[], &status, 18), None);
        let legacy = StatusLine::default();
        assert_eq!(status_bar_tab_at(5, 9, 4, &[], &legacy, 0), Some(2));
        assert_eq!(status_bar_tab_at(5, 9, 4, &[], &legacy, 1), None);
        assert_eq!(status_bar_tab_at(5, 9, 4, &[], &legacy, 2), Some(3));
        assert_eq!(status_bar_tab_at(5, 9, 4, &[], &legacy, 4), Some(4));
        assert_eq!(status_bar_tab_at(5, 9, 4, &[], &legacy, 5), None);
    }

    #[test]
    fn legacy_tab_labels_cap_title_width() {
        let titles = vec!["Microsoft.PowerShell_profile.ps1".to_string()];
        assert_eq!(
            legacy_tab_labels(1, &titles, 12),
            vec!["1:Microsoft...".to_string()]
        );
        assert_eq!(
            legacy_tab_labels(1, &["build".to_string()], 12),
            vec!["1:build".to_string()]
        );
    }

    #[test]
    fn layout_compositor_places_pane_cells_styles_and_junctions() {
        // 21x21 grid with top tab bar: content is 21x20.
        // Pane 1 splits left/right with pane 2 (pane 2 is 10x20, portrait),
        // then pane 2 splits top/bottom with pane 3 creating a junction.
        let content = content_rect(21, 21, TabsPosition::Top);
        let mut layout = Layout::leaf(1);
        layout.split_focused(1, 2, content).expect("split 1");
        layout.split_focused(2, 3, content).expect("split 2");
        let geometry = layout.geometry(content);
        assert_eq!(geometry.pane(1).unwrap(), Rect::new(0, 1, 10, 20));
        assert_eq!(geometry.pane(2).unwrap(), Rect::new(11, 1, 10, 9));
        assert_eq!(geometry.pane(3).unwrap(), Rect::new(11, 11, 10, 10));

        let mut snap1 = blank_snapshot(10, 20);
        set_text(&mut snap1, 0, 0, "L");
        snap1.cells[0].fg = Color::Indexed(2);
        snap1.cells[0].bg = Color::Rgb(1, 2, 3);
        snap1.cells[0].attrs = proto::attrs::BOLD | proto::attrs::UNDERLINE;
        let mut snap2 = blank_snapshot(10, 9);
        set_text(&mut snap2, 0, 0, "R");
        let snap3 = blank_snapshot(10, 10);

        let grid = compose(
            &ComposeParams {
                cols: 21,
                rows: 21,
                position: TabsPosition::Top,
                tab_count: 1,
                active_tab_index: 0,
                layout: &layout,
                focused_pane: 2,
                zoomed_pane: None,
                floating_pane: None,
            },
            &[
                PaneSnapshot {
                    pane_id: 1,
                    snapshot: &snap1,
                },
                PaneSnapshot {
                    pane_id: 2,
                    snapshot: &snap2,
                },
                PaneSnapshot {
                    pane_id: 3,
                    snapshot: &snap3,
                },
            ],
        );
        let left = grid.cell(1, 0).unwrap();
        assert_eq!(left.text, "L");
        assert_eq!(left.fg, proto::Color::Indexed(2));
        assert_eq!(left.bg, proto::Color::Rgb(1, 2, 3));
        assert_eq!(left.attrs, proto::attrs::BOLD | proto::attrs::UNDERLINE);
        assert_eq!(grid.cell(1, 11).unwrap().text, "R");
        assert_eq!(grid.cell(11, 11).unwrap().text, " ");

        // Vertical divider at column 10; horizontal divider at row 10 from column 11.
        assert_eq!(grid.cell(1, 10).unwrap().text, "│");
        assert_eq!(grid.cell(10, 10).unwrap().text, "├");
        assert_eq!(grid.cell(10, 11).unwrap().text, "─");
        assert_eq!(grid.cell(10, 20).unwrap().text, "─");
        assert_eq!(grid.cell(20, 10).unwrap().text, "│");
        // Cursor from focused pane 2 at its composed origin (11, 1).
        assert_eq!(
            grid.cursor,
            Some(ComposedCursor {
                row: 1,
                col: 11,
                shape: proto::CursorShape::Block,
            })
        );
    }

    #[test]
    fn layout_compositor_styles_double_borders_and_active_color() {
        let content = content_rect(21, 21, TabsPosition::Top);
        let mut layout = Layout::leaf(1);
        layout.split_focused(1, 2, content).expect("split 1");
        layout.split_focused(2, 3, content).expect("split 2");
        let snap1 = blank_snapshot(10, 20);
        let snap2 = blank_snapshot(10, 9);
        let snap3 = blank_snapshot(10, 10);
        let panes = [
            PaneSnapshot {
                pane_id: 1,
                snapshot: &snap1,
            },
            PaneSnapshot {
                pane_id: 2,
                snapshot: &snap2,
            },
            PaneSnapshot {
                pane_id: 3,
                snapshot: &snap3,
            },
        ];
        let options = ComposeOptions {
            border_lines: BorderLines::Double,
            pane_active_border: Some(Rgb::new(0xeb, 0x6f, 0x92)),
            ..ComposeOptions::default()
        };
        let grid = compose_with(
            &ComposeParams {
                cols: 21,
                rows: 21,
                position: TabsPosition::Top,
                tab_count: 1,
                active_tab_index: 0,
                layout: &layout,
                focused_pane: 2,
                zoomed_pane: None,
                floating_pane: None,
            },
            &panes,
            &options,
        );
        // Double junctions and lines replace the single-line glyphs.
        assert_eq!(grid.cell(1, 10).unwrap().text, "║");
        assert_eq!(grid.cell(10, 10).unwrap().text, "╠");
        assert_eq!(grid.cell(10, 11).unwrap().text, "═");
        assert_eq!(grid.cell(20, 10).unwrap().text, "║");
        // Segments adjacent to focused pane 2 are red; far segments stay default.
        let active = proto::Color::Rgb(0xeb, 0x6f, 0x92);
        assert_eq!(grid.cell(1, 10).unwrap().fg, active);
        assert_eq!(grid.cell(10, 10).unwrap().fg, active);
        assert_eq!(grid.cell(10, 11).unwrap().fg, active);
        assert_eq!(grid.cell(20, 10).unwrap().fg, proto::Color::Default);

        // The floating border uses the same line style and active color when focused.
        let content = content_rect(20, 10, TabsPosition::Top);
        let mut layout = Layout::leaf(1);
        layout.split_focused(1, 2, content).expect("split");
        let snap1 = blank_snapshot(9, 9);
        let snap2 = blank_snapshot(10, 9);
        let snap3 = blank_snapshot(13, 4);
        let panes = [
            PaneSnapshot {
                pane_id: 1,
                snapshot: &snap1,
            },
            PaneSnapshot {
                pane_id: 2,
                snapshot: &snap2,
            },
            PaneSnapshot {
                pane_id: 3,
                snapshot: &snap3,
            },
        ];
        let floating = compose_with(
            &ComposeParams {
                cols: 20,
                rows: 10,
                position: TabsPosition::Top,
                tab_count: 1,
                active_tab_index: 0,
                layout: &layout,
                focused_pane: 3,
                zoomed_pane: None,
                floating_pane: Some(3),
            },
            &panes,
            &options,
        );
        assert_eq!(floating.cell(2, 2).unwrap().text, "╔");
        assert_eq!(floating.cell(2, 16).unwrap().text, "╗");
        assert_eq!(floating.cell(7, 2).unwrap().text, "╚");
        assert_eq!(floating.cell(7, 16).unwrap().text, "╝");
        assert_eq!(floating.cell(3, 2).unwrap().text, "║");
        assert_eq!(floating.cell(2, 3).unwrap().text, "═");
        assert_eq!(floating.cell(2, 2).unwrap().fg, active);
        assert_eq!(floating.cell(1, 9).unwrap().text, "║");
        assert_eq!(floating.cell(1, 9).unwrap().fg, proto::Color::Default);
    }

    #[test]
    fn layout_compositor_custom_tabs_render_styled_segments() {
        let layout = Layout::leaf(1);
        let snapshot = blank_snapshot(20, 4);
        let mut status = StatusLine::default();
        status.tabs.push(StyledText::plain(" 1"));
        let mut active = StyledText::default();
        active.push('2', proto::Color::Rgb(0xeb, 0x6f, 0x92));
        status.tabs.push(active);
        status.right = StyledText::plain("R");
        let options = ComposeOptions {
            status,
            ..ComposeOptions::default()
        };
        let grid = compose_with(
            &ComposeParams {
                cols: 20,
                rows: 5,
                position: TabsPosition::Top,
                tab_count: 2,
                active_tab_index: 1,
                layout: &layout,
                focused_pane: 1,
                zoomed_pane: None,
                floating_pane: None,
            },
            &[PaneSnapshot {
                pane_id: 1,
                snapshot: &snapshot,
            }],
            &options,
        );
        assert_eq!(grid.cell(0, 0).unwrap().text, " ");
        assert_eq!(grid.cell(0, 1).unwrap().text, "1");
        assert_eq!(grid.cell(0, 2).unwrap().text, "2");
        assert_eq!(
            grid.cell(0, 2).unwrap().fg,
            proto::Color::Rgb(0xeb, 0x6f, 0x92)
        );
        assert_eq!(grid.cell(0, 18).unwrap().text, " ");
        assert_eq!(grid.cell(0, 19).unwrap().text, "R");
    }

    #[test]
    fn layout_compositor_only_focused_pane_cursor_is_visible() {
        let content = content_rect(30, 10, TabsPosition::Top);
        let mut layout = Layout::leaf(1);
        layout.split_focused(1, 2, content).expect("split");
        let mut snap1 = blank_snapshot(14, 9);
        snap1.cursor.row = 2;
        snap1.cursor.col = 3;
        snap1.cursor.shape = TermCursorShape::Bar;
        let mut snap2 = blank_snapshot(15, 9);
        snap2.cursor.row = 1;
        snap2.cursor.col = 1;
        snap2.cursor.shape = TermCursorShape::Underline;

        {
            let panes = [
                PaneSnapshot {
                    pane_id: 1,
                    snapshot: &snap1,
                },
                PaneSnapshot {
                    pane_id: 2,
                    snapshot: &snap2,
                },
            ];
            let focus1 = compose(
                &ComposeParams {
                    cols: 30,
                    rows: 10,
                    position: TabsPosition::Top,
                    tab_count: 1,
                    active_tab_index: 0,
                    layout: &layout,
                    focused_pane: 1,
                    zoomed_pane: None,
                    floating_pane: None,
                },
                &panes,
            );
            assert_eq!(
                focus1.cursor,
                Some(ComposedCursor {
                    row: 3,
                    col: 3,
                    shape: proto::CursorShape::Bar
                })
            );
            let focus2 = compose(
                &ComposeParams {
                    cols: 30,
                    rows: 10,
                    position: TabsPosition::Top,
                    tab_count: 1,
                    active_tab_index: 0,
                    layout: &layout,
                    focused_pane: 2,
                    zoomed_pane: None,
                    floating_pane: None,
                },
                &panes,
            );
            assert_eq!(
                focus2.cursor,
                Some(ComposedCursor {
                    row: 2,
                    col: 16,
                    shape: proto::CursorShape::Underline
                })
            );
        }

        snap2.cursor.visible = false;
        let hidden = compose(
            &ComposeParams {
                cols: 30,
                rows: 10,
                position: TabsPosition::Top,
                tab_count: 1,
                active_tab_index: 0,
                layout: &layout,
                focused_pane: 2,
                zoomed_pane: None,
                floating_pane: None,
            },
            &[PaneSnapshot {
                pane_id: 2,
                snapshot: &snap2,
            }],
        );
        assert_eq!(hidden.cursor, None);
    }

    #[test]
    fn layout_compositor_maps_wide_spacer_cells() {
        let layout = Layout::leaf(1);
        let mut snapshot = blank_snapshot(10, 2);
        snapshot.cells[0].text = "中".to_string();
        snapshot.cells[0].width = 2;
        snapshot.cells[1].text = String::new();
        snapshot.cells[1].width = 0;
        let grid = compose(
            &ComposeParams {
                cols: 10,
                rows: 3,
                position: TabsPosition::Top,
                tab_count: 1,
                active_tab_index: 0,
                layout: &layout,
                focused_pane: 1,
                zoomed_pane: None,
                floating_pane: None,
            },
            &[PaneSnapshot {
                pane_id: 1,
                snapshot: &snapshot,
            }],
        );
        assert_eq!(grid.cell(1, 0).unwrap().text, "中");
        assert_eq!(grid.cell(1, 0).unwrap().width, 2);
        assert_eq!(grid.cell(1, 1).unwrap().width, 0);
        assert_eq!(grid.cell(1, 1).unwrap().text, "");
    }
    #[test]
    fn layout_compositor_draws_zoomed_pane_and_floating_overlay() {
        let content = content_rect(20, 10, TabsPosition::Top);
        let mut layout = Layout::leaf(1);
        layout.split_focused(1, 2, content).expect("split");
        let mut snap1 = blank_snapshot(20, 9);
        set_text(&mut snap1, 0, 0, "T");
        snap1.cursor.row = 0;
        snap1.cursor.col = 0;
        let mut snap2 = blank_snapshot(20, 9);
        set_text(&mut snap2, 0, 0, "Z");
        snap2.cursor.row = 0;
        snap2.cursor.col = 0;
        let mut snap3 = blank_snapshot(13, 4);
        set_text(&mut snap3, 0, 0, "F");
        snap3.cursor.row = 0;
        snap3.cursor.col = 0;
        let panes = [
            PaneSnapshot {
                pane_id: 1,
                snapshot: &snap1,
            },
            PaneSnapshot {
                pane_id: 2,
                snapshot: &snap2,
            },
            PaneSnapshot {
                pane_id: 3,
                snapshot: &snap3,
            },
        ];

        let zoomed = compose(
            &ComposeParams {
                cols: 20,
                rows: 10,
                position: TabsPosition::Top,
                tab_count: 1,
                active_tab_index: 0,
                layout: &layout,
                focused_pane: 2,
                zoomed_pane: Some(2),
                floating_pane: None,
            },
            &panes,
        );
        assert_eq!(zoomed.row_text(0), "1");
        assert_eq!(zoomed.cell(1, 0).unwrap().text, "Z");
        assert_eq!(zoomed.cell(1, 9).unwrap().text, " ");
        assert_eq!(
            zoomed.cursor,
            Some(ComposedCursor {
                row: 1,
                col: 0,
                shape: proto::CursorShape::Block,
            })
        );

        let floating = compose(
            &ComposeParams {
                cols: 20,
                rows: 10,
                position: TabsPosition::Top,
                tab_count: 1,
                active_tab_index: 0,
                layout: &layout,
                focused_pane: 3,
                zoomed_pane: None,
                floating_pane: Some(3),
            },
            &panes,
        );
        // Content is 20x9 at row 1; outer border is (2, 2, 15, 6), inner (3, 3, 13, 4).
        assert_eq!(floating.cell(1, 0).unwrap().text, "T");
        assert_eq!(floating.cell(2, 2).unwrap().text, "┌");
        assert_eq!(floating.cell(2, 16).unwrap().text, "┐");
        assert_eq!(floating.cell(7, 2).unwrap().text, "└");
        assert_eq!(floating.cell(7, 16).unwrap().text, "┘");
        assert_eq!(floating.cell(3, 2).unwrap().text, "│");
        assert_eq!(floating.cell(3, 3).unwrap().text, "F");
        assert_eq!(
            floating.cursor,
            Some(ComposedCursor {
                row: 3,
                col: 3,
                shape: proto::CursorShape::Block,
            })
        );
        // The tiled divider at row 1 is visible above the overlay, but hidden inside it.
        assert_eq!(floating.cell(1, 9).unwrap().text, "│");
        assert_eq!(floating.cell(3, 9).unwrap().text, " ");
    }

    #[test]
    fn compose_options_dim_unfocused_panes_and_draw_status_and_titles() {
        let content = content_rect(30, 6, TabsPosition::Top);
        let mut layout = Layout::leaf(1);
        layout.split_focused(1, 2, content).expect("split");
        let mut snap1 = blank_snapshot(14, 5);
        set_text(&mut snap1, 0, 0, "A");
        snap1.cells[0].attrs = proto::attrs::BOLD;
        let mut snap2 = blank_snapshot(15, 5);
        set_text(&mut snap2, 0, 0, "B");
        let options = ComposeOptions {
            dim_unfocused: true,
            tab_titles: vec!["build".to_string(), String::new()],
            status: StatusLine {
                left: StyledText::plain("L"),
                right: StyledText::plain("R"),
                ..StatusLine::default()
            },
            ..ComposeOptions::default()
        };
        let grid = compose_with(
            &ComposeParams {
                cols: 30,
                rows: 6,
                position: TabsPosition::Top,
                tab_count: 2,
                active_tab_index: 0,
                layout: &layout,
                focused_pane: 2,
                zoomed_pane: None,
                floating_pane: None,
            },
            &[
                PaneSnapshot {
                    pane_id: 1,
                    snapshot: &snap1,
                },
                PaneSnapshot {
                    pane_id: 2,
                    snapshot: &snap2,
                },
            ],
            &options,
        );
        // Pane 1 is unfocused: its cell gains DIM; focused pane 2 keeps its attrs.
        let left = grid.cell(1, 0).expect("pane 1 cell");
        assert_eq!(left.text, "A");
        assert_eq!(left.attrs, proto::attrs::BOLD | proto::attrs::DIM);
        let right = grid.cell(1, 15).expect("pane 2 cell");
        assert_eq!(right.attrs, 0);
        // Status left and right sit on the tab row around the tab list.
        let row = grid.row_text(0);
        assert!(row.starts_with("L 1:build 2"), "{row:?}");
        assert!(row.ends_with('R'), "{row:?}");
        assert_eq!(grid.cell(0, 2).unwrap().text, "1");
        assert_eq!(grid.cell(0, 2).unwrap().attrs, proto::attrs::REVERSE);
        assert_eq!(grid.cell(0, 29).unwrap().text, "R");
    }
}
