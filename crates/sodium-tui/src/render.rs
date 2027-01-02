//! Composed cell-grid state and ANSI SGR rendering (R9, R10, R32, R35, R67, R68).

use sodium_proto::{Cell, Cells, Color, Cursor, CursorShape, Full, attrs};

use crate::term::Size;

/// The client-side composed grid plus the focused cursor sent by the daemon.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Screen {
    pub cols: u16,
    pub rows: u16,
    pub cells: Vec<Cell>,
    pub cursor: Option<Cursor>,
}

impl Screen {
    pub fn new() -> Self {
        Self::default()
    }

    /// Replace the whole grid from a `Full` frame.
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

    /// Apply row updates from a `Cells` frame, clipping to the current grid.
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Style {
    fg: Color,
    bg: Color,
    attrs: u16,
}

impl Default for Style {
    fn default() -> Self {
        Self {
            fg: Color::Default,
            bg: Color::Default,
            attrs: 0,
        }
    }
}

impl Style {
    fn from_cell(cell: &Cell, selection: Option<Color>) -> Self {
        let mut attrs = cell.attrs;
        let mut fg = cell.fg;
        let mut bg = cell.bg;
        if attrs & attrs::SELECTION != 0 {
            if attrs & attrs::REVERSE != 0 {
                std::mem::swap(&mut fg, &mut bg);
                attrs &= !attrs::REVERSE;
            }
            if let Some(color) = selection {
                bg = color;
            }
            attrs &= !attrs::SELECTION;
        }
        Self { fg, bg, attrs }
    }

    fn sgr(&self) -> String {
        let mut params = vec!["0".to_string()];
        if self.attrs & attrs::BOLD != 0 {
            params.push("1".to_string());
        }
        if self.attrs & attrs::DIM != 0 {
            params.push("2".to_string());
        }
        if self.attrs & attrs::ITALIC != 0 {
            params.push("3".to_string());
        }
        if self.attrs & attrs::UNDERLINE != 0 {
            params.push("4".to_string());
        }
        if self.attrs & attrs::BLINK != 0 {
            params.push("5".to_string());
        }
        if self.attrs & attrs::REVERSE != 0 {
            params.push("7".to_string());
        }
        if self.attrs & attrs::STRIKETHROUGH != 0 {
            params.push("9".to_string());
        }
        push_color(&mut params, self.fg, true);
        push_color(&mut params, self.bg, false);
        format!("\x1b[{}m", params.join(";"))
    }
}

fn push_color(params: &mut Vec<String>, color: Color, foreground: bool) {
    let base = if foreground { 38 } else { 48 };
    match color {
        Color::Default => params.push(if foreground { "39" } else { "49" }.to_string()),
        Color::Indexed(index) => {
            params.push(base.to_string());
            params.push("5".to_string());
            params.push(index.to_string());
        }
        Color::Rgb(r, g, b) => {
            params.push(base.to_string());
            params.push("2".to_string());
            params.push(r.to_string());
            params.push(g.to_string());
            params.push(b.to_string());
        }
    }
}

fn cursor_style(shape: CursorShape) -> u8 {
    match shape {
        CursorShape::Block => 2,
        CursorShape::Bar => 6,
        CursorShape::Underline => 4,
    }
}

/// Draw the cell grid without the final cursor positioning or visibility.
///
/// The grid is clipped to `host`; host cells outside the grid are cleared to the default
/// background so stale host content never lingers and wide grids never wrap.
pub fn render_body(screen: &Screen, host: Size) -> Vec<u8> {
    render_body_with_selection(screen, host, None)
}

/// Draw the cell grid, rendering `attrs::SELECTION` cells with `selection` as background.
pub fn render_body_with_selection(
    screen: &Screen,
    host: Size,
    selection: Option<Color>,
) -> Vec<u8> {
    let mut out = Vec::new();
    if host.cols == 0 || host.rows == 0 {
        return out;
    }
    out.extend_from_slice(b"\x1b[?25l");
    let visible_rows = screen.rows.min(host.rows);
    let visible_cols = screen.cols.min(host.cols);
    let mut current = Style::default();
    let mut needs_style = true;
    for row in 0..visible_rows {
        out.extend_from_slice(format!("\x1b[{};1H", row + 1).as_bytes());
        for col in 0..visible_cols {
            let Some(cell) = screen.cell(row, col) else {
                continue;
            };
            if cell.width == 0 {
                continue;
            }
            let style = Style::from_cell(cell, selection);
            if needs_style || style != current {
                out.extend_from_slice(style.sgr().as_bytes());
                current = style;
                needs_style = false;
            }
            if cell.text.is_empty() || col.saturating_add(u16::from(cell.width)) > visible_cols {
                out.push(b' ');
            } else {
                out.extend_from_slice(cell.text.as_bytes());
            }
        }
        if visible_cols < host.cols {
            out.extend_from_slice(b"\x1b[0m");
            current = Style::default();
            needs_style = true;
            out.resize(out.len() + usize::from(host.cols - visible_cols), b' ');
        }
    }
    if visible_rows < host.rows {
        out.extend_from_slice(b"\x1b[0m");
        let blank = usize::from(host.cols);
        for row in visible_rows..host.rows {
            out.extend_from_slice(format!("\x1b[{};1H", row + 1).as_bytes());
            out.resize(out.len() + blank, b' ');
        }
    }
    out.extend_from_slice(b"\x1b[0m");
    out
}

/// Cursor positioning, shape and visibility for the server-sent focused cursor.
pub fn cursor_sequence(screen: &Screen, host: Size) -> Vec<u8> {
    let mut out = Vec::new();
    let visible_rows = screen.rows.min(host.rows);
    let visible_cols = screen.cols.min(host.cols);
    match &screen.cursor {
        Some(cursor)
            if cursor.visible && cursor.row < visible_rows && cursor.col < visible_cols =>
        {
            out.extend_from_slice(
                format!(
                    "\x1b[{};{}H\x1b[{} q\x1b[?25h",
                    cursor.row + 1,
                    cursor.col + 1,
                    cursor_style(cursor.shape)
                )
                .as_bytes(),
            );
        }
        _ => out.extend_from_slice(b"\x1b[?25l"),
    }
    out
}

/// Full ANSI frame: cells plus cursor. Divider cells are ordinary grid cells.
pub fn render_frame(screen: &Screen, host: Size) -> Vec<u8> {
    let mut out = render_body(screen, host);
    out.extend_from_slice(&cursor_sequence(screen, host));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cell(text: &str, fg: Color, bg: Color, attrs: u16) -> Cell {
        Cell {
            text: text.to_string(),
            width: 1,
            fg,
            bg,
            attrs,
        }
    }

    #[test]
    fn renders_selection_attribute_with_configured_color() {
        let mut screen = Screen::new();
        screen
            .apply_full(&Full {
                cols: 2,
                rows: 1,
                cells: vec![
                    Cell {
                        text: "a".to_string(),
                        width: 1,
                        fg: Color::Default,
                        bg: Color::Default,
                        attrs: attrs::SELECTION,
                    },
                    cell("b", Color::Default, Color::Default, 0),
                ],
            })
            .expect("full");
        let body = String::from_utf8(render_body_with_selection(
            &screen,
            Size { cols: 2, rows: 1 },
            Some(Color::Rgb(1, 2, 3)),
        ))
        .expect("utf8");
        assert!(body.contains("48;2;1;2;3"));
        assert!(body.contains("b"));
    }

    #[test]
    fn renders_sgr_colors_attrs_dividers_and_cursor() {
        let full = Full {
            cols: 5,
            rows: 2,
            cells: vec![
                cell(
                    "a",
                    Color::Rgb(0x11, 0x22, 0x33),
                    Color::Default,
                    attrs::BOLD,
                ),
                cell("│", Color::Default, Color::Default, 0),
                cell("", Color::Indexed(4), Color::Indexed(1), attrs::UNDERLINE),
                cell("x", Color::Default, Color::Default, attrs::REVERSE),
                cell("y", Color::Default, Color::Default, 0),
                cell("1", Color::Default, Color::Default, 0),
                cell(" ", Color::Default, Color::Default, 0),
                cell("2", Color::Default, Color::Default, 0),
                cell(" ", Color::Default, Color::Default, 0),
                cell("3", Color::Default, Color::Default, 0),
            ],
        };
        let mut screen = Screen::new();
        screen.apply_full(&full).expect("apply full");
        screen.apply_cursor(&Cursor {
            visible: true,
            row: 1,
            col: 2,
            shape: CursorShape::Bar,
        });
        let frame =
            String::from_utf8(render_frame(&screen, Size { cols: 5, rows: 2 })).expect("utf8");
        assert!(frame.contains("38;2;17;34;51"));
        assert!(frame.contains("38;5;4"));
        assert!(frame.contains("48;5;1"));
        assert!(frame.contains("│"));
        assert!(frame.contains("\x1b[?25h"));
        assert!(frame.contains("\x1b[2;3H"));
        assert!(frame.contains("\x1b[6 q"));
        // Blank cells draw a space with their background colour.
        assert!(frame.contains(" \x1b[0m") || frame.contains(" \x1b["));
    }

    #[test]
    fn applies_row_updates_and_clips_grid_and_cursor() {
        let full = Full {
            cols: 3,
            rows: 2,
            cells: vec![cell("a", Color::Default, Color::Default, 0); 6],
        };
        let mut screen = Screen::new();
        screen.apply_full(&full).expect("full");
        screen.apply_cells(&Cells {
            updates: vec![sodium_proto::RowUpdate {
                row: 1,
                col: 1,
                cells: vec![cell("Z", Color::Default, Color::Default, 0); 4],
            }],
        });
        assert_eq!(screen.cell(1, 0).unwrap().text, "a");
        assert_eq!(screen.cell(1, 1).unwrap().text, "Z");
        assert_eq!(screen.cell(1, 2).unwrap().text, "Z");
        assert_eq!(screen.cell(0, 1).unwrap().text, "a");

        screen.apply_cursor(&Cursor {
            visible: false,
            row: 0,
            col: 0,
            shape: CursorShape::Block,
        });
        let frame =
            String::from_utf8(render_frame(&screen, Size { cols: 3, rows: 2 })).expect("utf8");
        assert!(!frame.contains("\x1b[?25h"));
        assert!(frame.contains("\x1b[?25l"));
    }

    #[test]
    fn wide_spacer_cells_are_skipped() {
        let full = Full {
            cols: 3,
            rows: 1,
            cells: vec![
                Cell {
                    text: "界".to_string(),
                    width: 2,
                    fg: Color::Default,
                    bg: Color::Default,
                    attrs: 0,
                },
                Cell {
                    text: String::new(),
                    width: 0,
                    fg: Color::Default,
                    bg: Color::Default,
                    attrs: 0,
                },
                cell("!", Color::Default, Color::Default, 0),
            ],
        };
        let mut screen = Screen::new();
        screen.apply_full(&full).expect("full");
        let body =
            String::from_utf8(render_body(&screen, Size { cols: 3, rows: 1 })).expect("utf8");
        assert!(body.contains("界!"));
        assert!(!body.contains("界 !"));
    }

    #[test]
    fn smaller_grid_clears_remainder() {
        let full = Full {
            cols: 2,
            rows: 1,
            cells: vec![cell("a", Color::Default, Color::Default, 0); 2],
        };
        let mut screen = Screen::new();
        screen.apply_full(&full).expect("full");
        let body =
            String::from_utf8(render_body(&screen, Size { cols: 5, rows: 3 })).expect("utf8");
        // Right of the grid on row 1 is blanked to the default background.
        assert!(body.contains("a\x1b[0m   "));
        // Host rows below the grid are cleared across their full width.
        assert!(body.contains("\x1b[2;1H"));
        assert!(body.contains("\x1b[3;1H"));
        assert!(!body.contains("\x1b[4;1H"));
        assert!(body.matches("     ").count() >= 2);
    }

    #[test]
    fn wider_grid_never_emits_past_host_columns_or_rows() {
        let cols = 10u16;
        let rows = 5u16;
        let cells = (0..rows)
            .flat_map(|row| {
                (0..cols).map(move |col| {
                    let text = char::from(b'a' + (row * cols + col) as u8);
                    cell(&text.to_string(), Color::Default, Color::Default, 0)
                })
            })
            .collect();
        let full = Full { cols, rows, cells };
        let mut screen = Screen::new();
        screen.apply_full(&full).expect("full");
        let host = Size { cols: 4, rows: 3 };
        let body = String::from_utf8(render_body(&screen, host)).expect("utf8");
        // Only the four fitting columns of the first three rows are drawn.
        assert!(body.contains("abcd"));
        assert!(body.contains("\x1b[2;1H"));
        assert!(body.contains("\x1b[3;1H"));
        assert!(!body.contains("\x1b[4;"));
        assert!(!body.contains('e'));
        assert!(!body.contains('j'));
        assert!(!body.contains('o'));
        assert!(!body.contains('t'));
    }

    #[test]
    fn cursor_outside_host_is_hidden() {
        let full = Full {
            cols: 5,
            rows: 3,
            cells: vec![cell("a", Color::Default, Color::Default, 0); 15],
        };
        let mut screen = Screen::new();
        screen.apply_full(&full).expect("full");
        screen.apply_cursor(&Cursor {
            visible: true,
            row: 2,
            col: 4,
            shape: CursorShape::Block,
        });
        let hidden =
            String::from_utf8(render_frame(&screen, Size { cols: 4, rows: 2 })).expect("utf8");
        assert!(hidden.contains("\x1b[?25l"));
        assert!(!hidden.contains("\x1b[?25h"));
        assert!(!hidden.contains("\x1b[3;1H"));

        screen.apply_cursor(&Cursor {
            visible: true,
            row: 0,
            col: 1,
            shape: CursorShape::Block,
        });
        let shown =
            String::from_utf8(render_frame(&screen, Size { cols: 4, rows: 2 })).expect("utf8");
        assert!(shown.contains("\x1b[?25h"));
        assert!(shown.contains("\x1b[1;2H"));
    }
}
