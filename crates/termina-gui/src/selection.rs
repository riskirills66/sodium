//! Drag selection confined to one visible pane, selection text extraction and copy shortcut
//! (R40, R64).

use termina_proto::{KeyCode, Mods};

use crate::render::{CellRect, Grid};

/// A drag selection anchored inside one pane, in 0-based composed-grid cells.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Selection {
    pub pane: CellRect,
    pub anchor: (u16, u16),
    pub focus: (u16, u16),
}

/// Begin a selection when the pointer is on a terminal cell (not tab bar or divider).
pub fn begin(grid: &Grid, panes: &[CellRect], row: u16, col: u16) -> Option<Selection> {
    grid.cell(row, col)?;
    let pane = panes
        .iter()
        .filter(|pane| pane.contains(col, row))
        .max_by_key(|pane| u32::from(pane.width) * u32::from(pane.height))
        .copied()?;
    Some(Selection {
        pane,
        anchor: (row, col),
        focus: (row, col),
    })
}

/// Extend a selection, clamping the focus point to the original pane rectangle.
pub fn update(selection: Selection, row: u16, col: u16) -> Selection {
    let pane = selection.pane;
    let max_col = pane.x + pane.width.saturating_sub(1);
    let max_row = pane.y + pane.height.saturating_sub(1);
    let row = row.clamp(pane.y, max_row);
    let col = col.clamp(pane.x, max_col);
    Selection {
        focus: (row, col),
        ..selection
    }
}

/// Selection split into highlighted row spans in reading order.
pub fn spans(selection: Selection) -> Vec<(u16, u16, u16)> {
    let (start, end) = ordered(selection);
    let (start_row, start_col) = start;
    let (end_row, end_col) = end;
    let mut out = Vec::new();
    for row in start_row..=end_row {
        let first = if row == start_row {
            start_col
        } else {
            selection.pane.x
        };
        let last = if row == end_row {
            end_col
        } else {
            selection.pane.x + selection.pane.width.saturating_sub(1)
        };
        if first <= last {
            out.push((row, first, last));
        }
    }
    out
}

fn ordered(selection: Selection) -> ((u16, u16), (u16, u16)) {
    let (a_row, a_col) = selection.anchor;
    let (b_row, b_col) = selection.focus;
    if (a_row, a_col) <= (b_row, b_col) {
        ((a_row, a_col), (b_row, b_col))
    } else {
        ((b_row, b_col), (a_row, a_col))
    }
}

/// Extract selected terminal text; trailing blank cells are trimmed per line and rows are joined
/// with `\n`. Dividers and tab-bar cells are never included.
pub fn selected_text(grid: &Grid, selection: Selection) -> String {
    let mut lines = Vec::new();
    for (row, first, last) in spans(selection) {
        let mut line = String::new();
        for col in first..=last {
            let Some(cell) = grid.cell(row, col) else {
                continue;
            };
            if cell.width == 0 {
                continue;
            }
            if cell.text.is_empty() {
                line.push(' ');
            } else {
                line.push_str(&cell.text);
            }
        }
        lines.push(line.trim_end().to_string());
    }
    lines.join("\n")
}

/// Whether a native key chord is the `ctrl+shift+c` copy shortcut (R64).
pub fn copy_shortcut(mods: Mods, key: KeyCode) -> bool {
    mods.contains(Mods::CTRL) && mods.contains(Mods::SHIFT) && key == KeyCode::Char(b'c')
}

/// UTF-16 clipboard payload for a selection's text (with no trailing NUL).
pub fn clipboard_utf16(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::{CellRect, Grid};
    use termina_proto::{Cell, Color, Cursor, CursorShape, Full};

    fn cell(text: &str) -> Cell {
        Cell {
            text: text.to_string(),
            width: 1,
            fg: Color::Default,
            bg: Color::Default,
            attrs: 0,
        }
    }

    fn grid() -> (Grid, Vec<CellRect>) {
        // 7x3: tab bar row 0, pane A rows 1..3 cols 0..3, divider col 3, pane B cols 4..7.
        let mut cells = vec![cell(" "); 21];
        for row in 0..3 {
            cells[row * 7] = cell(&format!("{}", row));
            cells[row * 7 + 3] = cell("│");
            cells[row * 7 + 4] = cell("B");
        }
        cells[8] = cell("h");
        cells[9] = cell("i");
        cells[15] = cell("!");
        let mut grid = Grid::default();
        grid.apply_full(&Full {
            cols: 7,
            rows: 3,
            cells,
        })
        .expect("full");
        let panes = vec![
            CellRect {
                x: 0,
                y: 1,
                width: 3,
                height: 2,
            },
            CellRect {
                x: 4,
                y: 1,
                width: 3,
                height: 2,
            },
        ];
        (grid, panes)
    }

    #[test]
    fn selection_stays_inside_one_pane_and_excludes_dividers() {
        let (grid, panes) = grid();
        assert!(
            begin(&grid, &panes, 0, 0).is_none(),
            "tab bar not selectable"
        );
        assert!(
            begin(&grid, &panes, 1, 3).is_none(),
            "divider not selectable"
        );
        let selection = begin(&grid, &panes, 1, 1).expect("selectable");
        let extended = update(selection, 2, 6);
        assert_eq!(extended.focus, (2, 2), "clamped to pane A right edge");
        assert_eq!(spans(extended), vec![(1, 1, 2), (2, 0, 2)]);
        assert_eq!(selected_text(&grid, extended), "hi\n2!");
        assert_eq!(clipboard_utf16("hi\n2!"), vec![104, 105, 10, 50, 33]);
        assert!(!selected_text(&grid, extended).contains('│'));
    }

    #[test]
    fn reverse_drag_orders_text_reading_order_and_copy_shortcut_matches() {
        let (grid, panes) = grid();
        let selection = begin(&grid, &panes, 2, 1).expect("selectable");
        let extended = update(selection, 1, 1);
        assert_eq!(selected_text(&grid, extended), "hi\n2!");
        assert!(copy_shortcut(
            Mods(0).union(Mods::CTRL).union(Mods::SHIFT),
            KeyCode::Char(b'c')
        ));
        assert!(!copy_shortcut(Mods::CTRL, KeyCode::Char(b'c')));
        assert!(!copy_shortcut(
            Mods::CTRL.union(Mods::SHIFT),
            KeyCode::Char(b'v')
        ));
        let mut cursor_grid = grid;
        cursor_grid.apply_cursor(&Cursor {
            visible: true,
            row: 1,
            col: 1,
            shape: CursorShape::Block,
        });
        assert!(cursor_grid.cursor.is_some());
    }
}
