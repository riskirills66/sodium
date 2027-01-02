//! Drag selection confined to one visible pane, selection text extraction and copy shortcut
//! (R40, R64).

use sodium_proto::{KeyCode, Mods};

use crate::render::{CellRect, Grid};

/// A drag selection anchored inside one pane, in absolute scrollback lines and composed-grid
/// columns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Selection {
    pub pane: CellRect,
    pub anchor: (usize, u16),
    pub focus: (usize, u16),
}

/// Begin a selection when the pointer is on a terminal cell inside a server-reported pane whose
/// absolute view top is known.
pub fn begin(
    grid: &Grid,
    panes: &[CellRect],
    row: u16,
    col: u16,
    view_top: impl Fn(CellRect) -> Option<usize>,
) -> Option<Selection> {
    grid.cell(row, col)?;
    let pane = panes
        .iter()
        .rev()
        .find(|pane| pane.contains(col, row))
        .copied()?;
    let top = view_top(pane)?;
    let line = top.saturating_add(usize::from(row - pane.y));
    Some(Selection {
        pane,
        anchor: (line, col),
        focus: (line, col),
    })
}

/// Extend a selection to the pointer cell, clamping it to the original pane rectangle.
pub fn update(selection: Selection, row: u16, col: u16, view_top: usize) -> Selection {
    let pane = selection.pane;
    let max_col = pane.x + pane.width.saturating_sub(1);
    let max_row = pane.y + pane.height.saturating_sub(1);
    let row = row.clamp(pane.y, max_row);
    let col = col.clamp(pane.x, max_col);
    let line = view_top.saturating_add(usize::from(row - pane.y));
    Selection {
        focus: (line, col),
        ..selection
    }
}

/// Move the selection's focus by the number of lines the pane view scrolled (`top_delta` is
/// positive when the view moved toward newer lines), clamping to the pane's content lines.
pub fn scroll_by(selection: Selection, top_delta: i64, last_line: usize) -> Selection {
    let line = (selection.focus.0 as i64)
        .saturating_add(top_delta)
        .clamp(0, last_line as i64) as usize;
    Selection {
        focus: (line, selection.focus.1),
        ..selection
    }
}

/// Selection split into highlighted row spans visible at `view_top`, in reading order.
pub fn spans(selection: Selection, view_top: usize) -> Vec<(u16, u16, u16)> {
    let (start, end) = ordered(selection);
    let (start_line, start_col) = start;
    let (end_line, end_col) = end;
    let pane = selection.pane;
    let pane_end = view_top.saturating_add(usize::from(pane.height));
    let mut out = Vec::new();
    for line in start_line..=end_line {
        if line < view_top || line >= pane_end {
            continue;
        }
        let row = pane.y + (line - view_top) as u16;
        let first = if line == start_line {
            start_col
        } else {
            pane.x
        };
        let last = if line == end_line {
            end_col
        } else {
            pane.x + pane.width.saturating_sub(1)
        };
        if first <= last {
            out.push((row, first, last));
        }
    }
    out
}

fn ordered(selection: Selection) -> ((usize, u16), (usize, u16)) {
    let (a_line, a_col) = selection.anchor;
    let (b_line, b_col) = selection.focus;
    if (a_line, a_col) <= (b_line, b_col) {
        ((a_line, a_col), (b_line, b_col))
    } else {
        ((b_line, b_col), (a_line, a_col))
    }
}

/// Ordered absolute line range and pane-relative column bounds for a server copy request.
pub fn copy_range(selection: Selection) -> (u32, u16, u32, u16) {
    let (start, end) = ordered(selection);
    let line = |value: usize| u32::try_from(value).unwrap_or(u32::MAX);
    let col = |value: u16| value.saturating_sub(selection.pane.x);
    (line(start.0), col(start.1), line(end.0), col(end.1))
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
    use sodium_proto::{Cell, Color, Cursor, CursorShape, Full};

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
        let top = |pane: CellRect| Some(if pane.x == 0 { 10 } else { 0 });
        assert!(
            begin(&grid, &panes, 0, 0, top).is_none(),
            "tab bar not selectable"
        );
        assert!(
            begin(&grid, &panes, 1, 3, top).is_none(),
            "divider not selectable"
        );
        let selection = begin(&grid, &panes, 1, 1, top).expect("selectable");
        assert_eq!(selection.anchor, (10, 1));
        let extended = update(selection, 2, 6, 10);
        assert_eq!(extended.focus, (11, 2), "clamped to pane A right edge");
        assert_eq!(spans(extended, 10), vec![(1, 1, 2), (2, 0, 2)]);
        assert_eq!(copy_range(extended), (10, 1, 11, 2));
        assert_eq!(clipboard_utf16("hi\n2!"), vec![104, 105, 10, 50, 33]);
    }

    #[test]
    fn scroll_moves_focus_across_scrollback_and_clamps() {
        let selection = Selection {
            pane: CellRect {
                x: 0,
                y: 1,
                width: 3,
                height: 2,
            },
            anchor: (10, 1),
            focus: (10, 1),
        };
        let scrolled = scroll_by(selection, -3, 11);
        assert_eq!(scrolled.focus, (7, 1));
        assert_eq!(spans(scrolled, 7), vec![(1, 1, 2), (2, 0, 2)]);
        assert_eq!(spans(scrolled, 9), vec![(1, 0, 2), (2, 0, 1)]);
        assert_eq!(copy_range(scrolled), (7, 1, 10, 1));
        assert_eq!(scroll_by(scrolled, 10, 11).focus, (11, 1));
        assert_eq!(scroll_by(scrolled, -100, 11).focus, (0, 1));
        let shrink = scroll_by(selection, 3, 11);
        assert_eq!(shrink.focus, (11, 1));
    }

    #[test]
    fn reverse_drag_orders_text_reading_order_and_copy_shortcut_matches() {
        let (grid, panes) = grid();
        let top = |pane: CellRect| Some(if pane.x == 0 { 10 } else { 0 });
        let selection = begin(&grid, &panes, 2, 1, top).expect("selectable");
        let extended = update(selection, 1, 1, 10);
        assert_eq!(extended.anchor, (11, 1));
        assert_eq!(extended.focus, (10, 1));
        assert_eq!(spans(extended, 10), vec![(1, 1, 2), (2, 0, 1)]);
        assert_eq!(copy_range(extended), (10, 1, 11, 1));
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
