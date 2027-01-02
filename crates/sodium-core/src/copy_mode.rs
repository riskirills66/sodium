//! Per-viewer copy mode: cursor, visual selection, text extraction and grid overlay.

use sodium_proto::{CopyModeAction, CursorShape, KeyCode, Mods, attrs};

use crate::compositor::{ComposedCursor, ComposedGrid};
use crate::keymap::KeyChord;
use crate::layout::Rect;
use crate::terminal::{SnapshotCell, SnapshotRow};

/// How a copy-mode selection spans cells.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CopySelectionMode {
    Character,
    Line,
    Rectangle,
}

/// A selection anchored at one cursor position; the live cursor is the other end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CopySelection {
    pub anchor_line: usize,
    pub anchor_col: usize,
    pub mode: CopySelectionMode,
}

/// One viewer's copy-mode state over the focused pane's terminal history.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CopyMode {
    pub pane_id: u32,
    pub rows: u16,
    pub cols: u16,
    /// Absolute line from the oldest history row (`0`) to the newest viewport row.
    pub cursor_line: usize,
    pub cursor_col: usize,
    /// Absolute first visible line; always within `0..=scrollback_rows`.
    pub view_top: usize,
    pub selection: Option<CopySelection>,
    /// Last submitted `/` query, reused by `n`/`N`.
    pub search: Option<String>,
}

/// What a copy-mode action does after updating state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CopyModeEffect {
    Stay,
    Exit,
    Yank,
}

// shortcut: fixed tmux vi copy-mode keys without WORD motions or numeric counts, add
// configurable motion bindings when counted motion or WORD variants are requested
/// Map one client chord to a copy-mode action, accepting GUI and TUI shift forms.
pub fn chord_action(chord: KeyChord) -> Option<CopyModeAction> {
    use CopyModeAction as A;
    let plain = chord.mods == Mods::default();
    let shift = chord.mods == Mods::SHIFT;
    let ctrl = chord.mods == Mods::CTRL;
    match chord.key {
        KeyCode::Up if plain => Some(A::Up),
        KeyCode::Down if plain => Some(A::Down),
        KeyCode::Left if plain => Some(A::Left),
        KeyCode::Right if plain => Some(A::Right),
        KeyCode::PageUp if plain => Some(A::PageUp),
        KeyCode::PageDown if plain => Some(A::PageDown),
        KeyCode::Home if plain => Some(A::LineStart),
        KeyCode::End if plain => Some(A::LineEnd),
        KeyCode::Enter if plain => Some(A::Yank),
        KeyCode::Escape if plain => Some(A::ClearSelection),
        KeyCode::Space if plain => Some(A::BeginSelection),
        KeyCode::Char(b' ') if plain => Some(A::BeginSelection),
        KeyCode::Char(b'h') if plain => Some(A::Left),
        KeyCode::Char(b'j') if plain => Some(A::Down),
        KeyCode::Char(b'k') if plain => Some(A::Up),
        KeyCode::Char(b'l') if plain => Some(A::Right),
        KeyCode::Char(b'w') if plain => Some(A::WordForward),
        KeyCode::Char(b'e') if plain => Some(A::WordEnd),
        KeyCode::Char(b'b') if plain => Some(A::WordBackward),
        KeyCode::Char(b'0') if plain => Some(A::LineStart),
        KeyCode::Char(b'$') if plain => Some(A::LineEnd),
        KeyCode::Char(b'v') if plain => Some(A::BeginSelection),
        KeyCode::Char(b'V') if plain => Some(A::LineSelection),
        KeyCode::Char(b'v') if shift => Some(A::LineSelection),
        KeyCode::Char(b'y') if plain => Some(A::Yank),
        KeyCode::Char(b'n') if plain => Some(A::SearchNext),
        KeyCode::Char(b'N') if plain => Some(A::SearchPrevious),
        KeyCode::Char(b'n') if shift => Some(A::SearchPrevious),
        KeyCode::Char(b'q') if plain => Some(A::Cancel),
        KeyCode::Char(b'g') if plain => Some(A::HistoryTop),
        KeyCode::Char(b'G') if plain => Some(A::HistoryBottom),
        KeyCode::Char(b'g') if shift => Some(A::HistoryBottom),
        KeyCode::Char(b'H') if plain => Some(A::ScreenTop),
        KeyCode::Char(b'h') if shift => Some(A::ScreenTop),
        KeyCode::Char(b'M') if plain => Some(A::ScreenMiddle),
        KeyCode::Char(b'm') if shift => Some(A::ScreenMiddle),
        KeyCode::Char(b'L') if plain => Some(A::ScreenBottom),
        KeyCode::Char(b'l') if shift => Some(A::ScreenBottom),
        KeyCode::Char(b'v') if ctrl => Some(A::ToggleRectangle),
        KeyCode::Char(b'V') if ctrl => Some(A::ToggleRectangle),
        KeyCode::Char(b'c') if ctrl => Some(A::Cancel),
        KeyCode::Char(b'C') if ctrl => Some(A::Cancel),
        KeyCode::Char(b'b') if ctrl => Some(A::PageUp),
        KeyCode::Char(b'B') if ctrl => Some(A::PageUp),
        KeyCode::Char(b'f') if ctrl => Some(A::PageDown),
        KeyCode::Char(b'F') if ctrl => Some(A::PageDown),
        KeyCode::Char(b'u') if ctrl => Some(A::HalfPageUp),
        KeyCode::Char(b'U') if ctrl => Some(A::HalfPageUp),
        KeyCode::Char(b'd') if ctrl => Some(A::HalfPageDown),
        KeyCode::Char(b'D') if ctrl => Some(A::HalfPageDown),
        _ => None,
    }
}

/// Whether a copy-mode chord opens the local `/` search prompt instead of sending an action.
pub fn opens_search(chord: KeyChord) -> bool {
    chord.mods == Mods::default() && chord.key == KeyCode::Char(b'/')
}

impl CopyMode {
    pub fn new(
        pane_id: u32,
        rows: u16,
        cols: u16,
        cursor_line: usize,
        cursor_col: usize,
        view_top: usize,
    ) -> Self {
        Self {
            pane_id,
            rows,
            cols,
            cursor_line,
            cursor_col,
            view_top,
            selection: None,
            search: None,
        }
    }

    /// Run a new forward search and remember the query for `n`/`N`.
    pub fn search(
        &mut self,
        query: &str,
        scrollback_rows: usize,
        mut lines: impl FnMut(usize) -> Vec<SnapshotCell>,
    ) -> bool {
        if query.is_empty() {
            return false;
        }
        self.search = Some(query.to_string());
        self.search_from(query, true, scrollback_rows, &mut lines)
    }

    pub fn apply(
        &mut self,
        action: CopyModeAction,
        scrollback_rows: usize,
        mut lines: impl FnMut(usize) -> Vec<SnapshotCell>,
    ) -> CopyModeEffect {
        use CopyModeAction as A;
        self.clamp(scrollback_rows);
        let rows = usize::from(self.rows.max(1));
        let cols = usize::from(self.cols.saturating_sub(1));
        let half = (rows / 2).max(1);
        match action {
            A::Up => self.cursor_line = self.cursor_line.saturating_sub(1),
            A::Down => self.cursor_line = self.cursor_line.saturating_add(1),
            A::Left => self.cursor_col = self.cursor_col.saturating_sub(1),
            A::Right => self.cursor_col = self.cursor_col.saturating_add(1),
            A::LineStart => self.cursor_col = 0,
            A::LineEnd => self.cursor_col = cols,
            A::PageUp => {
                self.cursor_line = self.cursor_line.saturating_sub(rows);
                self.view_top = self.view_top.saturating_sub(rows);
            }
            A::PageDown => {
                self.cursor_line = self.cursor_line.saturating_add(rows);
                self.view_top = self.view_top.saturating_add(rows).min(scrollback_rows);
            }
            A::HalfPageUp => {
                self.cursor_line = self.cursor_line.saturating_sub(half);
                self.view_top = self.view_top.saturating_sub(half);
            }
            A::HalfPageDown => {
                self.cursor_line = self.cursor_line.saturating_add(half);
                self.view_top = self.view_top.saturating_add(half).min(scrollback_rows);
            }
            A::HistoryTop => self.cursor_line = 0,
            A::HistoryBottom => self.cursor_line = self.max_line(scrollback_rows),
            A::ScreenTop => self.cursor_line = self.view_top,
            A::ScreenMiddle => {
                self.cursor_line = self.view_top.saturating_add(rows / 2);
            }
            A::ScreenBottom => {
                self.cursor_line = self.view_top.saturating_add(rows.saturating_sub(1));
            }
            A::WordForward => self.word_forward(scrollback_rows, &mut lines),
            A::WordBackward => self.word_backward(scrollback_rows, &mut lines),
            A::WordEnd => self.word_end(scrollback_rows, &mut lines),
            A::SearchNext => {
                if let Some(query) = self.search.clone() {
                    self.search_from(&query, true, scrollback_rows, &mut lines);
                }
            }
            A::SearchPrevious => {
                if let Some(query) = self.search.clone() {
                    self.search_from(&query, false, scrollback_rows, &mut lines);
                }
            }
            A::BeginSelection => {
                self.selection = Some(CopySelection {
                    anchor_line: self.cursor_line,
                    anchor_col: self.cursor_col,
                    mode: CopySelectionMode::Character,
                });
            }
            A::LineSelection => {
                self.selection = Some(CopySelection {
                    anchor_line: self.cursor_line,
                    anchor_col: 0,
                    mode: CopySelectionMode::Line,
                });
            }
            A::ToggleRectangle => match &mut self.selection {
                Some(selection) => {
                    selection.mode = if selection.mode == CopySelectionMode::Rectangle {
                        CopySelectionMode::Character
                    } else {
                        CopySelectionMode::Rectangle
                    };
                }
                None => {
                    self.selection = Some(CopySelection {
                        anchor_line: self.cursor_line,
                        anchor_col: self.cursor_col,
                        mode: CopySelectionMode::Rectangle,
                    });
                }
            },
            A::ClearSelection => {
                if self.selection.take().is_some() {
                    self.clamp(scrollback_rows);
                    return CopyModeEffect::Stay;
                }
                return CopyModeEffect::Exit;
            }
            A::Yank => {
                return if self.selection.is_some() {
                    CopyModeEffect::Yank
                } else {
                    CopyModeEffect::Stay
                };
            }
            A::Cancel => return CopyModeEffect::Exit,
        }
        self.clamp(scrollback_rows);
        CopyModeEffect::Stay
    }

    fn max_line(&self, scrollback_rows: usize) -> usize {
        scrollback_rows.saturating_add(usize::from(self.rows.max(1)).saturating_sub(1))
    }

    fn search_from(
        &mut self,
        query: &str,
        forward: bool,
        scrollback_rows: usize,
        lines: &mut impl FnMut(usize) -> Vec<SnapshotCell>,
    ) -> bool {
        let query: Vec<char> = query.chars().collect();
        if query.is_empty() {
            return false;
        }
        self.clamp(scrollback_rows);
        let max_line = self.max_line(scrollback_rows);
        let line = self.cursor_line.min(max_line);
        let cursor_col = self.cursor_col;
        let current = line_matches(&lines(line), &query);
        if forward {
            if let Some(col) = current.iter().copied().find(|col| *col > cursor_col) {
                return self.move_to_match(line, col, scrollback_rows);
            }
            for next in line.saturating_add(1)..=max_line {
                if let Some(col) = line_matches(&lines(next), &query).first().copied() {
                    return self.move_to_match(next, col, scrollback_rows);
                }
            }
            for next in 0..line {
                if let Some(col) = line_matches(&lines(next), &query).first().copied() {
                    return self.move_to_match(next, col, scrollback_rows);
                }
            }
            if let Some(col) = current.iter().copied().find(|col| *col <= cursor_col) {
                return self.move_to_match(line, col, scrollback_rows);
            }
        } else {
            if let Some(col) = current.iter().copied().rev().find(|col| *col < cursor_col) {
                return self.move_to_match(line, col, scrollback_rows);
            }
            for next in (0..line).rev() {
                if let Some(col) = line_matches(&lines(next), &query).last().copied() {
                    return self.move_to_match(next, col, scrollback_rows);
                }
            }
            if line < max_line {
                for next in (line + 1..=max_line).rev() {
                    if let Some(col) = line_matches(&lines(next), &query).last().copied() {
                        return self.move_to_match(next, col, scrollback_rows);
                    }
                }
            }
            if let Some(col) = current.iter().copied().rev().find(|col| *col >= cursor_col) {
                return self.move_to_match(line, col, scrollback_rows);
            }
        }
        false
    }

    fn move_to_match(&mut self, line: usize, col: usize, scrollback_rows: usize) -> bool {
        self.cursor_line = line;
        self.cursor_col = col;
        self.clamp(scrollback_rows);
        true
    }

    fn word_forward(
        &mut self,
        scrollback_rows: usize,
        lines: &mut impl FnMut(usize) -> Vec<SnapshotCell>,
    ) {
        let cols = usize::from(self.cols.max(1));
        let max_line = self.max_line(scrollback_rows);
        let mut line = self.cursor_line.min(max_line);
        let mut col = self.cursor_col.min(cols - 1);
        let mut cells = lines(line);
        let class = cell_class(&cells, col);
        if class != CellClass::Blank {
            while next_col(&cells, col) < cols && cell_class(&cells, next_col(&cells, col)) == class
            {
                col = next_col(&cells, col);
            }
            col = next_col(&cells, col);
        }
        loop {
            if col >= cols {
                if line >= max_line {
                    self.cursor_line = line;
                    self.cursor_col = lead_col(&cells, cols - 1);
                    return;
                }
                line += 1;
                col = 0;
                cells = lines(line);
            }
            if cell_class(&cells, col) != CellClass::Blank {
                self.cursor_line = line;
                self.cursor_col = lead_col(&cells, col);
                return;
            }
            col = next_col(&cells, col);
        }
    }

    fn word_end(
        &mut self,
        scrollback_rows: usize,
        lines: &mut impl FnMut(usize) -> Vec<SnapshotCell>,
    ) {
        let cols = usize::from(self.cols.max(1));
        let max_line = self.max_line(scrollback_rows);
        let mut line = self.cursor_line.min(max_line);
        let mut col = self.cursor_col.min(cols - 1);
        let mut cells = lines(line);
        let class = cell_class(&cells, col);
        let next = next_col(&cells, col);
        if class != CellClass::Blank && next < cols && cell_class(&cells, next) == class {
            while next_col(&cells, col) < cols && cell_class(&cells, next_col(&cells, col)) == class
            {
                col = next_col(&cells, col);
            }
            self.cursor_line = line;
            self.cursor_col = lead_col(&cells, col);
            return;
        }
        loop {
            col = next_col(&cells, col);
            if col >= cols {
                if line >= max_line {
                    self.cursor_line = line;
                    self.cursor_col = lead_col(&cells, cols - 1);
                    return;
                }
                line += 1;
                col = 0;
                cells = lines(line);
            }
            let class = cell_class(&cells, col);
            if class != CellClass::Blank {
                while next_col(&cells, col) < cols
                    && cell_class(&cells, next_col(&cells, col)) == class
                {
                    col = next_col(&cells, col);
                }
                self.cursor_line = line;
                self.cursor_col = lead_col(&cells, col);
                return;
            }
        }
    }

    fn word_backward(
        &mut self,
        scrollback_rows: usize,
        lines: &mut impl FnMut(usize) -> Vec<SnapshotCell>,
    ) {
        let cols = usize::from(self.cols.max(1));
        let max_line = self.max_line(scrollback_rows);
        let mut line = self.cursor_line.min(max_line);
        let mut col = self.cursor_col.min(cols - 1);
        let mut cells = lines(line);
        col = lead_col(&cells, col);
        loop {
            col = if let Some(previous) = prev_col(&cells, col) {
                previous
            } else if line == 0 {
                self.cursor_line = 0;
                self.cursor_col = 0;
                return;
            } else {
                line -= 1;
                cells = lines(line);
                last_col(&cells, cols)
            };
            let class = cell_class(&cells, col);
            if class == CellClass::Blank {
                continue;
            }
            while let Some(previous) = prev_col(&cells, col) {
                if cell_class(&cells, previous) != class {
                    break;
                }
                col = previous;
            }
            self.cursor_line = line;
            self.cursor_col = col;
            return;
        }
    }

    fn clamp(&mut self, scrollback_rows: usize) {
        self.cursor_line = self.cursor_line.min(self.max_line(scrollback_rows));
        self.cursor_col = self
            .cursor_col
            .min(usize::from(self.cols.saturating_sub(1)));
        let rows = usize::from(self.rows.max(1));
        if self.cursor_line < self.view_top {
            self.view_top = self.cursor_line;
        } else if self.cursor_line >= self.view_top.saturating_add(rows) {
            self.view_top = self.cursor_line.saturating_add(1).saturating_sub(rows);
        }
        self.view_top = self.view_top.min(scrollback_rows);
    }

    /// Inclusive normalized selection bounds in `(line, col)` absolute cell coordinates.
    fn bounds(&self, selection: CopySelection) -> (usize, usize, usize, usize) {
        let end = (self.cursor_line, self.cursor_col);
        let start = (selection.anchor_line, selection.anchor_col);
        match selection.mode {
            CopySelectionMode::Character => {
                if start <= end {
                    (start.0, start.1, end.0, end.1)
                } else {
                    (end.0, end.1, start.0, start.1)
                }
            }
            CopySelectionMode::Line => {
                let first = start.0.min(end.0);
                let last = start.0.max(end.0);
                (first, 0, last, usize::from(self.cols.saturating_sub(1)))
            }
            CopySelectionMode::Rectangle => (
                start.0.min(end.0),
                start.1.min(end.1),
                start.0.max(end.0),
                start.1.max(end.1),
            ),
        }
    }

    /// Visible pane-relative selection row spans `(row, first_col, last_col)` inclusive.
    pub fn selection_spans(&self) -> Vec<(usize, usize, usize)> {
        let Some(selection) = self.selection else {
            return Vec::new();
        };
        let (first_line, first_col, last_line, last_col) = self.bounds(selection);
        let visible_start = self.view_top;
        let visible_end = self
            .view_top
            .saturating_add(usize::from(self.rows.max(1)))
            .saturating_sub(1);
        let mut spans = Vec::new();
        for line in first_line..=last_line {
            if line < visible_start || line > visible_end {
                continue;
            }
            let row = line - visible_start;
            let (from, to) = if selection.mode == CopySelectionMode::Character {
                let from = if line == first_line { first_col } else { 0 };
                let to = if line == last_line {
                    last_col
                } else {
                    usize::from(self.cols.saturating_sub(1))
                };
                (from, to)
            } else {
                (first_col, last_col)
            };
            if from <= to {
                spans.push((row, from, to));
            }
        }
        spans
    }

    pub fn selection_line_range(&self) -> Option<(usize, usize)> {
        let selection = self.selection?;
        Some((
            selection.anchor_line.min(self.cursor_line),
            selection.anchor_line.max(self.cursor_line),
        ))
    }

    /// Format selected rows; `rows[0]` corresponds to `first_line`.
    pub fn extract_text(&self, rows: &[SnapshotRow], first_line: usize) -> String {
        let Some(selection) = self.selection else {
            return String::new();
        };
        let (first, first_col, last, last_col) = self.bounds(selection);
        let cols = usize::from(self.cols.saturating_sub(1));
        let rectangle = selection.mode == CopySelectionMode::Rectangle;
        let mut out = String::new();
        for line in first..=last {
            let Some(row) = rows.get(line.saturating_sub(first_line)) else {
                continue;
            };
            let (from, to) = match selection.mode {
                CopySelectionMode::Character => {
                    let from = if line == first { first_col } else { 0 };
                    let to = if line == last { last_col } else { cols };
                    (from.min(cols), to.min(cols))
                }
                CopySelectionMode::Line => (0, cols),
                CopySelectionMode::Rectangle => (first_col.min(cols), last_col.min(cols)),
            };
            let mut text = String::new();
            if from <= to {
                for col in from..=to {
                    let Some(cell) = row.cells.get(col) else {
                        continue;
                    };
                    if cell.width == 0 {
                        continue;
                    }
                    if cell.text.is_empty() {
                        text.push(' ');
                    } else {
                        text.push_str(&cell.text);
                    }
                }
            }
            // A soft-wrapped row continues on the next row, so only hard line ends trim and
            // emit a newline; square selections always keep one line per row.
            let joins_next = !rectangle && row.wrap && line < last;
            if !rectangle && !joins_next {
                let trimmed = text.trim_end().len();
                text.truncate(trimmed);
            }
            out.push_str(&text);
            if line < last && (rectangle || !row.wrap) {
                out.push('\n');
            }
        }
        out
    }

    /// Highlight selected cells and place the copy cursor in a composed grid.
    pub fn overlay(&self, grid: &mut ComposedGrid, pane: Rect, occluder: Option<Rect>) {
        for (row, first, last) in self.selection_spans() {
            let row = row.min(usize::from(pane.height.saturating_sub(1)));
            let first = first.min(usize::from(pane.width.saturating_sub(1)));
            let last = last.min(usize::from(pane.width.saturating_sub(1)));
            let grid_row = pane.y.saturating_add(row as u16);
            let first_col = pane.x.saturating_add(first as u16);
            let last_col = pane.x.saturating_add(last as u16);
            if grid_row >= grid.rows || first_col >= grid.cols {
                continue;
            }
            let last_col = last_col.min(grid.cols.saturating_sub(1));
            for col in first_col..=last_col {
                if occluder.is_some_and(|rect| rect.contains(col, grid_row)) {
                    continue;
                }
                let index = usize::from(grid_row) * usize::from(grid.cols) + usize::from(col);
                if let Some(cell) = grid.cells.get_mut(index) {
                    cell.attrs |= attrs::SELECTION;
                }
            }
        }
        let visible = self.cursor_line >= self.view_top
            && self.cursor_line < self.view_top.saturating_add(usize::from(self.rows));
        if visible
            && self.cursor_col < usize::from(self.cols)
            && self.cursor_col < usize::from(pane.width)
        {
            let row = self.cursor_line - self.view_top;
            let row = row.min(usize::from(pane.height.saturating_sub(1)));
            let grid_row = pane.y.saturating_add(row as u16);
            let grid_col = pane.x.saturating_add(self.cursor_col as u16);
            if grid_row < grid.rows
                && grid_col < grid.cols
                && !occluder.is_some_and(|rect| rect.contains(grid_col, grid_row))
            {
                grid.cursor = Some(ComposedCursor {
                    row: grid_row,
                    col: grid_col,
                    shape: CursorShape::Block,
                });
            } else {
                grid.cursor = None;
            }
        } else {
            grid.cursor = None;
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CellClass {
    Blank,
    Word,
    Punct,
}

fn cell_class(cells: &[SnapshotCell], col: usize) -> CellClass {
    let Some(cell) = cells.get(col) else {
        return CellClass::Blank;
    };
    if cell.width == 0 {
        return if col == 0 {
            CellClass::Blank
        } else {
            cell_class(cells, col - 1)
        };
    }
    if cell.text.trim().is_empty() {
        CellClass::Blank
    } else if cell
        .text
        .chars()
        .next()
        .is_some_and(|ch| ch.is_alphanumeric() || ch == '_')
    {
        CellClass::Word
    } else {
        CellClass::Punct
    }
}

fn next_col(cells: &[SnapshotCell], col: usize) -> usize {
    col + usize::from(cells.get(col).map_or(1, |cell| cell.width.max(1)))
}

fn prev_col(cells: &[SnapshotCell], col: usize) -> Option<usize> {
    if col == 0 {
        return None;
    }
    let mut col = col - 1;
    while col > 0 && cells.get(col).is_some_and(|cell| cell.width == 0) {
        col -= 1;
    }
    Some(col)
}

fn lead_col(cells: &[SnapshotCell], col: usize) -> usize {
    let mut col = col;
    while col > 0 && cells.get(col).is_some_and(|cell| cell.width == 0) {
        col -= 1;
    }
    col
}

fn last_col(cells: &[SnapshotCell], cols: usize) -> usize {
    lead_col(cells, cols.saturating_sub(1))
}

fn line_matches(cells: &[SnapshotCell], query: &[char]) -> Vec<usize> {
    let (chars, cols) = line_chars(cells);
    if query.is_empty() || query.len() > chars.len() {
        return Vec::new();
    }
    chars
        .windows(query.len())
        .enumerate()
        .filter(|&(_, window)| window == query)
        .map(|(start, _)| cols[start])
        .collect()
}

fn line_chars(cells: &[SnapshotCell]) -> (Vec<char>, Vec<usize>) {
    let mut chars = Vec::new();
    let mut cols = Vec::new();
    for (col, cell) in cells.iter().enumerate() {
        if cell.width == 0 {
            continue;
        }
        if cell.text.is_empty() {
            chars.push(' ');
            cols.push(col);
        } else {
            for ch in cell.text.chars() {
                chars.push(ch);
                cols.push(col);
            }
        }
    }
    while chars.last() == Some(&' ') {
        chars.pop();
        cols.pop();
    }
    (chars, cols)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal::Color;

    fn cell(text: &str) -> SnapshotCell {
        SnapshotCell {
            text: text.to_string(),
            width: 1,
            fg: Color::Default,
            bg: Color::Default,
            attrs: 0,
        }
    }

    fn grid_cell(text: &str) -> sodium_proto::Cell {
        sodium_proto::Cell {
            text: text.to_string(),
            width: 1,
            fg: sodium_proto::Color::Default,
            bg: sodium_proto::Color::Default,
            attrs: 0,
        }
    }

    fn rows(lines: &[&str], cols: usize) -> Vec<Vec<SnapshotCell>> {
        lines
            .iter()
            .map(|line| {
                let mut row: Vec<SnapshotCell> =
                    line.chars().map(|ch| cell(&ch.to_string())).collect();
                row.truncate(cols);
                while row.len() < cols {
                    row.push(cell(" "));
                }
                row
            })
            .collect()
    }

    fn as_snapshot_rows(rows: &[Vec<SnapshotCell>]) -> Vec<SnapshotRow> {
        rows.iter()
            .map(|cells| SnapshotRow {
                cells: cells.clone(),
                wrap: false,
            })
            .collect()
    }

    fn snapshot_rows(lines: &[&str], cols: usize) -> Vec<SnapshotRow> {
        as_snapshot_rows(&rows(lines, cols))
    }

    fn chord(mods: Mods, key: KeyCode) -> KeyChord {
        KeyChord { mods, key }
    }

    fn step(mode: &mut CopyMode, action: CopyModeAction, scrollback_rows: usize) -> CopyModeEffect {
        mode.apply(action, scrollback_rows, |_| Vec::new())
    }

    #[test]
    fn copy_mode_keys_match_tmux_vi_and_gui_shift_forms() {
        assert_eq!(
            chord_action(chord(Mods::default(), KeyCode::Char(b'v'))),
            Some(CopyModeAction::BeginSelection)
        );
        assert_eq!(
            chord_action(chord(Mods::SHIFT, KeyCode::Char(b'v'))),
            Some(CopyModeAction::LineSelection)
        );
        assert_eq!(
            chord_action(chord(Mods::default(), KeyCode::Char(b'V'))),
            Some(CopyModeAction::LineSelection)
        );
        assert_eq!(
            chord_action(chord(Mods::CTRL, KeyCode::Char(b'v'))),
            Some(CopyModeAction::ToggleRectangle)
        );
        assert_eq!(
            chord_action(chord(Mods::default(), KeyCode::Char(b'y'))),
            Some(CopyModeAction::Yank)
        );
        assert!(opens_search(chord(Mods::default(), KeyCode::Char(b'/'))));
        assert!(!opens_search(chord(Mods::CTRL, KeyCode::Char(b'/'))));
        assert_eq!(
            chord_action(chord(Mods::default(), KeyCode::Char(b'n'))),
            Some(CopyModeAction::SearchNext)
        );
        assert_eq!(
            chord_action(chord(Mods::default(), KeyCode::Char(b'N'))),
            Some(CopyModeAction::SearchPrevious)
        );
        assert_eq!(
            chord_action(chord(Mods::SHIFT, KeyCode::Char(b'n'))),
            Some(CopyModeAction::SearchPrevious)
        );
        assert_eq!(
            chord_action(chord(Mods::default(), KeyCode::Enter)),
            Some(CopyModeAction::Yank)
        );
        assert_eq!(
            chord_action(chord(Mods::default(), KeyCode::Escape)),
            Some(CopyModeAction::ClearSelection)
        );
        assert_eq!(
            chord_action(chord(Mods::default(), KeyCode::Char(b'q'))),
            Some(CopyModeAction::Cancel)
        );
        assert_eq!(
            chord_action(chord(Mods::CTRL, KeyCode::Char(b'c'))),
            Some(CopyModeAction::Cancel)
        );
        assert_eq!(
            chord_action(chord(Mods::CTRL, KeyCode::Char(b'u'))),
            Some(CopyModeAction::HalfPageUp)
        );
        assert_eq!(
            chord_action(chord(Mods::default(), KeyCode::Char(b'$'))),
            Some(CopyModeAction::LineEnd)
        );
        for (byte, action) in [
            (b'w', CopyModeAction::WordForward),
            (b'e', CopyModeAction::WordEnd),
            (b'b', CopyModeAction::WordBackward),
        ] {
            assert_eq!(
                chord_action(chord(Mods::default(), KeyCode::Char(byte))),
                Some(action)
            );
        }
    }

    #[test]
    fn copy_mode_search_finds_next_previous_and_wraps() {
        let rows = rows(&["alpha beta", "gamma alpha", "delta", "epsilon"], 16);
        let mut lines = |line: usize| rows.get(line).cloned().unwrap_or_default();
        let mut mode = CopyMode::new(1, 2, 16, 0, 0, 0);
        assert!(mode.search("alpha", 2, &mut lines));
        assert_eq!(
            (mode.cursor_line, mode.cursor_col, mode.view_top),
            (1, 6, 0)
        );
        assert_eq!(mode.search, Some("alpha".to_string()));

        assert_eq!(
            mode.apply(CopyModeAction::SearchNext, 2, &mut lines),
            CopyModeEffect::Stay
        );
        assert_eq!(
            (mode.cursor_line, mode.cursor_col, mode.view_top),
            (0, 0, 0)
        );
        mode.apply(CopyModeAction::SearchNext, 2, &mut lines);
        assert_eq!((mode.cursor_line, mode.cursor_col), (1, 6));

        mode.apply(CopyModeAction::SearchPrevious, 2, &mut lines);
        assert_eq!((mode.cursor_line, mode.cursor_col), (0, 0));
        mode.apply(CopyModeAction::SearchPrevious, 2, &mut lines);
        assert_eq!((mode.cursor_line, mode.cursor_col), (1, 6));

        assert!(mode.search("epsilon", 2, &mut lines));
        assert_eq!(
            (mode.cursor_line, mode.cursor_col, mode.view_top),
            (3, 0, 2)
        );

        assert!(!mode.search("missing", 2, &mut lines));
        assert_eq!(
            (mode.cursor_line, mode.cursor_col, mode.view_top),
            (3, 0, 2)
        );
        assert_eq!(mode.search, Some("missing".to_string()));
        assert!(!mode.search("", 2, &mut lines));
        assert_eq!(mode.search, Some("missing".to_string()));
    }

    #[test]
    fn copy_mode_search_overlaps_and_maps_wide_cells() {
        let mut first: Vec<SnapshotCell> = "aaaa".chars().map(|ch| cell(&ch.to_string())).collect();
        first.resize(6, cell(" "));
        let mut wide = cell("中");
        wide.width = 2;
        let mut continuation = cell("");
        continuation.width = 0;
        let rows = [
            first,
            vec![
                cell("a"),
                wide,
                continuation,
                cell("x"),
                cell(" "),
                cell(" "),
            ],
        ];
        let mut lines = |line: usize| rows.get(line).cloned().unwrap_or_default();
        let mut mode = CopyMode::new(1, 2, 6, 0, 0, 0);
        assert!(mode.search("aa", 0, &mut lines));
        assert_eq!((mode.cursor_line, mode.cursor_col), (0, 1));
        mode.apply(CopyModeAction::SearchNext, 0, &mut lines);
        assert_eq!((mode.cursor_line, mode.cursor_col), (0, 2));
        mode.apply(CopyModeAction::SearchNext, 0, &mut lines);
        assert_eq!((mode.cursor_line, mode.cursor_col), (0, 0));

        mode.cursor_line = 0;
        mode.cursor_col = 0;
        assert!(mode.search("中x", 0, &mut lines));
        assert_eq!((mode.cursor_line, mode.cursor_col), (1, 1));
        mode.cursor_col = 0;
        assert!(mode.search("x", 0, &mut lines));
        assert_eq!((mode.cursor_line, mode.cursor_col), (1, 3));
    }

    #[test]
    fn copy_mode_word_motions_cross_words_punctuation_and_lines() {
        let rows = rows(&["foo.bar baz", "  qux", "", "end"], 12);
        let mut mode = CopyMode::new(1, 4, 12, 0, 0, 0);
        let word = |mode: &mut CopyMode, action: CopyModeAction| {
            let mut lines = |line: usize| rows.get(line).cloned().unwrap_or_default();
            mode.apply(action, 0, &mut lines)
        };
        assert_eq!(
            word(&mut mode, CopyModeAction::WordForward),
            CopyModeEffect::Stay
        );
        assert_eq!((mode.cursor_line, mode.cursor_col), (0, 3));
        assert_eq!(
            word(&mut mode, CopyModeAction::WordForward),
            CopyModeEffect::Stay
        );
        assert_eq!((mode.cursor_line, mode.cursor_col), (0, 4));
        assert_eq!(
            word(&mut mode, CopyModeAction::WordForward),
            CopyModeEffect::Stay
        );
        assert_eq!((mode.cursor_line, mode.cursor_col), (0, 8));
        assert_eq!(
            word(&mut mode, CopyModeAction::WordForward),
            CopyModeEffect::Stay
        );
        assert_eq!((mode.cursor_line, mode.cursor_col), (1, 2));
        assert_eq!(
            word(&mut mode, CopyModeAction::WordForward),
            CopyModeEffect::Stay
        );
        assert_eq!((mode.cursor_line, mode.cursor_col), (3, 0));
        assert_eq!(
            word(&mut mode, CopyModeAction::WordForward),
            CopyModeEffect::Stay
        );
        assert_eq!((mode.cursor_line, mode.cursor_col), (3, 11));

        assert_eq!(
            word(&mut mode, CopyModeAction::WordBackward),
            CopyModeEffect::Stay
        );
        assert_eq!((mode.cursor_line, mode.cursor_col), (3, 0));
        assert_eq!(
            word(&mut mode, CopyModeAction::WordBackward),
            CopyModeEffect::Stay
        );
        assert_eq!((mode.cursor_line, mode.cursor_col), (1, 2));
        assert_eq!(
            word(&mut mode, CopyModeAction::WordBackward),
            CopyModeEffect::Stay
        );
        assert_eq!((mode.cursor_line, mode.cursor_col), (0, 8));
        assert_eq!(
            word(&mut mode, CopyModeAction::WordBackward),
            CopyModeEffect::Stay
        );
        assert_eq!((mode.cursor_line, mode.cursor_col), (0, 4));
        assert_eq!(
            word(&mut mode, CopyModeAction::WordBackward),
            CopyModeEffect::Stay
        );
        assert_eq!((mode.cursor_line, mode.cursor_col), (0, 3));
        assert_eq!(
            word(&mut mode, CopyModeAction::WordBackward),
            CopyModeEffect::Stay
        );
        assert_eq!((mode.cursor_line, mode.cursor_col), (0, 0));

        mode.cursor_col = 0;
        assert_eq!(
            word(&mut mode, CopyModeAction::WordEnd),
            CopyModeEffect::Stay
        );
        assert_eq!((mode.cursor_line, mode.cursor_col), (0, 2));
        assert_eq!(
            word(&mut mode, CopyModeAction::WordEnd),
            CopyModeEffect::Stay
        );
        assert_eq!((mode.cursor_line, mode.cursor_col), (0, 3));
        assert_eq!(
            word(&mut mode, CopyModeAction::WordEnd),
            CopyModeEffect::Stay
        );
        assert_eq!((mode.cursor_line, mode.cursor_col), (0, 6));
        assert_eq!(
            word(&mut mode, CopyModeAction::WordEnd),
            CopyModeEffect::Stay
        );
        assert_eq!((mode.cursor_line, mode.cursor_col), (0, 10));
        assert_eq!(
            word(&mut mode, CopyModeAction::WordEnd),
            CopyModeEffect::Stay
        );
        assert_eq!((mode.cursor_line, mode.cursor_col), (1, 4));

        // Word motions extend an active selection.
        mode.cursor_line = 0;
        mode.cursor_col = 0;
        assert_eq!(
            step(&mut mode, CopyModeAction::BeginSelection, 0),
            CopyModeEffect::Stay
        );
        mode.apply(CopyModeAction::WordForward, 0, |line| {
            rows.get(line).cloned().unwrap_or_default()
        });
        assert_eq!(mode.extract_text(&as_snapshot_rows(&rows), 0), "foo.");
    }

    #[test]
    fn copy_mode_word_motions_treat_wide_cells_as_one_unit() {
        let mut wide = cell("中");
        wide.width = 2;
        let mut continuation = cell("");
        continuation.width = 0;
        let row = vec![cell("a"), wide, continuation, cell(" "), cell("b")];
        let rows = [row];
        let mut mode = CopyMode::new(1, 1, 5, 0, 0, 0);
        let mut lines = |line: usize| rows.get(line).cloned().unwrap_or_default();
        mode.apply(CopyModeAction::WordEnd, 0, &mut lines);
        assert_eq!((mode.cursor_line, mode.cursor_col), (0, 1));
        mode.apply(CopyModeAction::WordForward, 0, &mut lines);
        assert_eq!((mode.cursor_line, mode.cursor_col), (0, 4));
        mode.apply(CopyModeAction::WordBackward, 0, &mut lines);
        assert_eq!((mode.cursor_line, mode.cursor_col), (0, 0));
    }

    #[test]
    fn copy_mode_navigation_clamps_and_scrolls_view() {
        let mut mode = CopyMode::new(1, 3, 5, 5, 2, 5);
        assert_eq!(
            step(&mut mode, CopyModeAction::HistoryTop, 10),
            CopyModeEffect::Stay
        );
        assert_eq!(
            (mode.cursor_line, mode.cursor_col, mode.view_top),
            (0, 2, 0)
        );
        assert_eq!(
            step(&mut mode, CopyModeAction::HistoryBottom, 10),
            CopyModeEffect::Stay
        );
        assert_eq!((mode.cursor_line, mode.view_top), (12, 10));
        assert_eq!(
            step(&mut mode, CopyModeAction::PageUp, 10),
            CopyModeEffect::Stay
        );
        assert_eq!((mode.cursor_line, mode.view_top), (9, 7));
        assert_eq!(
            step(&mut mode, CopyModeAction::LineEnd, 10),
            CopyModeEffect::Stay
        );
        assert_eq!(mode.cursor_col, 4);
        assert_eq!(
            step(&mut mode, CopyModeAction::Right, 10),
            CopyModeEffect::Stay
        );
        assert_eq!(mode.cursor_col, 4);
        assert_eq!(
            step(&mut mode, CopyModeAction::Cancel, 10),
            CopyModeEffect::Exit
        );
    }

    #[test]
    fn copy_mode_selection_formats_character_line_and_rectangle() {
        let rows = snapshot_rows(&["alpha", "bravo", "charlie"], 8);
        let mut mode = CopyMode::new(1, 3, 8, 0, 1, 0);
        assert_eq!(
            step(&mut mode, CopyModeAction::BeginSelection, 0),
            CopyModeEffect::Stay
        );
        mode.cursor_line = 1;
        mode.cursor_col = 3;
        assert_eq!(mode.extract_text(&rows, 0), "lpha\nbrav");
        assert_eq!(mode.selection_spans(), vec![(0, 1, 7), (1, 0, 3)]);

        let mut mode = CopyMode::new(1, 3, 8, 0, 0, 0);
        assert_eq!(
            step(&mut mode, CopyModeAction::LineSelection, 0),
            CopyModeEffect::Stay
        );
        mode.cursor_line = 1;
        assert_eq!(mode.extract_text(&rows, 0), "alpha\nbravo");
        assert_eq!(
            step(&mut mode, CopyModeAction::ClearSelection, 0),
            CopyModeEffect::Stay
        );
        assert_eq!(
            step(&mut mode, CopyModeAction::ClearSelection, 0),
            CopyModeEffect::Exit
        );
        assert_eq!(
            step(
                &mut CopyMode::new(1, 3, 8, 0, 0, 0),
                CopyModeAction::Yank,
                0
            ),
            CopyModeEffect::Stay
        );

        let mut mode = CopyMode::new(1, 3, 5, 0, 1, 0);
        assert_eq!(
            step(&mut mode, CopyModeAction::ToggleRectangle, 0),
            CopyModeEffect::Stay
        );
        mode.cursor_line = 2;
        mode.cursor_col = 3;
        assert_eq!(mode.extract_text(&rows, 0), "lph\nrav\nhar");
        assert_eq!(
            mode.selection_spans(),
            vec![(0, 1, 3), (1, 1, 3), (2, 1, 3)]
        );
    }

    #[test]
    fn copy_mode_rectangle_pads_short_rows() {
        let rows = snapshot_rows(&["ab", "cd"], 4);
        let mut mode = CopyMode::new(1, 2, 4, 0, 1, 0);
        mode.selection = Some(CopySelection {
            anchor_line: 0,
            anchor_col: 1,
            mode: CopySelectionMode::Rectangle,
        });
        mode.cursor_line = 1;
        mode.cursor_col = 3;
        assert_eq!(mode.extract_text(&rows, 0), "b  \nd  ");
    }

    #[test]
    fn copy_mode_extract_joins_soft_wrapped_rows_and_keeps_hard_breaks() {
        let mut rows = snapshot_rows(&["abcde", "fghij", "klmno", "pqrst"], 5);
        rows[0].wrap = true;
        rows[2].wrap = true;
        let mut mode = CopyMode::new(1, 4, 5, 0, 0, 0);
        mode.selection = Some(CopySelection {
            anchor_line: 0,
            anchor_col: 0,
            mode: CopySelectionMode::Character,
        });
        mode.cursor_line = 3;
        mode.cursor_col = 4;
        assert_eq!(mode.extract_text(&rows, 0), "abcdefghij\nklmnopqrst");
        mode.selection.as_mut().unwrap().mode = CopySelectionMode::Line;
        assert_eq!(mode.extract_text(&rows, 0), "abcdefghij\nklmnopqrst");
        // Square selection ignores soft wrap and keeps one line per row.
        mode.selection.as_mut().unwrap().mode = CopySelectionMode::Rectangle;
        assert_eq!(mode.extract_text(&rows, 0), "abcde\nfghij\nklmno\npqrst");
    }

    #[test]
    fn copy_mode_extract_keeps_wrapped_boundary_space() {
        let mut rows = snapshot_rows(&["abcd ", "efgh"], 5);
        rows[0].wrap = true;
        let mut mode = CopyMode::new(1, 2, 5, 0, 0, 0);
        mode.selection = Some(CopySelection {
            anchor_line: 0,
            anchor_col: 0,
            mode: CopySelectionMode::Line,
        });
        mode.cursor_line = 1;
        assert_eq!(mode.extract_text(&rows, 0), "abcd efgh");
    }

    #[test]
    fn copy_mode_overlay_marks_selection_and_places_block_cursor() {
        let mut grid = ComposedGrid {
            cols: 6,
            rows: 2,
            cells: vec![grid_cell(" "); 12],
            cursor: None,
        };
        let mut mode = CopyMode::new(1, 2, 4, 0, 1, 0);
        mode.selection = Some(CopySelection {
            anchor_line: 0,
            anchor_col: 1,
            mode: CopySelectionMode::Rectangle,
        });
        mode.cursor_line = 1;
        mode.cursor_col = 2;
        mode.overlay(
            &mut grid,
            Rect {
                x: 1,
                y: 0,
                width: 4,
                height: 2,
            },
            None,
        );
        for index in [2, 3, 8, 9] {
            assert_ne!(grid.cells[index].attrs & attrs::SELECTION, 0);
        }
        for index in [0, 1, 4, 5, 6, 7, 10, 11] {
            assert_eq!(grid.cells[index].attrs & attrs::SELECTION, 0);
        }
        let cursor = grid.cursor.expect("copy cursor");
        assert_eq!((cursor.row, cursor.col), (1, 3));
        assert_eq!(cursor.shape, CursorShape::Block);

        let mut grid = ComposedGrid {
            cols: 6,
            rows: 2,
            cells: vec![grid_cell(" "); 12],
            cursor: None,
        };
        mode.overlay(
            &mut grid,
            Rect {
                x: 1,
                y: 0,
                width: 4,
                height: 2,
            },
            Some(Rect {
                x: 2,
                y: 0,
                width: 1,
                height: 2,
            }),
        );
        for index in [2, 8] {
            assert_eq!(grid.cells[index].attrs & attrs::SELECTION, 0);
        }
        for index in [3, 9] {
            assert_ne!(grid.cells[index].attrs & attrs::SELECTION, 0);
        }
    }
}
