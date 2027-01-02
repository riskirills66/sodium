//! Per-pane terminal state backed by libghostty.

pub use sodium_ghostty_sys::{
    Color, CursorShape, MouseCell, Snapshot, SnapshotCell, SnapshotCursor, SnapshotImage,
    SnapshotPlacement,
};
use std::fmt;

use sodium_ghostty_sys::{
    InitError, MouseAction as SysMouseAction, MouseButton as SysMouseButton,
    MouseMods as SysMouseMods, Terminal,
};
use sodium_proto::{KeyCode, Mods, MouseAction, MouseButton};

/// A pane capture failed because the terminal snapshot failed or the line limit was invalid.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CaptureError {
    Terminal(String),
    InvalidLines,
}

impl fmt::Display for CaptureError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CaptureError::Terminal(detail) => f.write_str(detail),
            CaptureError::InvalidLines => f.write_str("capture lines must be between 1 and 10000"),
        }
    }
}

impl std::error::Error for CaptureError {}

impl From<InitError> for CaptureError {
    fn from(error: InitError) -> Self {
        CaptureError::Terminal(error.to_string())
    }
}

/// One absolute terminal history row captured for copy extraction.
pub struct SnapshotRow {
    pub cells: Vec<SnapshotCell>,
    /// True when this row soft-wraps into the next row, so extraction joins them without a newline.
    pub wrap: bool,
}

/// One pane's libghostty terminal state.
pub struct TerminalState {
    inner: Terminal,
}

// SAFETY: a TerminalState is only ever accessed through `&mut self`, serialized by the
// session mutex; the libghostty handle and response sink are heap-owned with no thread affinity.
unsafe impl Send for TerminalState {}

impl TerminalState {
    pub fn new(cols: u16, rows: u16) -> Result<Self, InitError> {
        Ok(Self {
            inner: Terminal::new(cols, rows)?,
        })
    }

    pub fn cols(&self) -> u16 {
        self.inner.cols()
    }

    pub fn rows(&self) -> u16 {
        self.inner.rows()
    }

    /// Current terminal title set by OSC 0/2, or empty when unset.
    pub fn title(&self) -> String {
        self.inner.title()
    }

    /// Feed PTY output bytes into the terminal.
    pub fn feed(&mut self, bytes: &[u8]) {
        self.inner.feed(bytes);
    }

    /// Take query/mode responses that should be written back to the PTY.
    pub fn take_responses(&mut self) -> Vec<u8> {
        self.inner.take_responses()
    }

    pub fn resize(
        &mut self,
        cols: u16,
        rows: u16,
        cell_w_px: u16,
        cell_h_px: u16,
    ) -> Result<(), InitError> {
        self.inner.resize(cols, rows, cell_w_px, cell_h_px)
    }

    pub fn snapshot(&mut self) -> Result<Snapshot, InitError> {
        self.inner.snapshot()
    }

    pub fn snapshot_into(&mut self, out: &mut Snapshot) -> Result<(), InitError> {
        self.inner.snapshot_into(out)
    }

    pub fn bracketed_paste(&self) -> bool {
        self.inner.bracketed_paste()
    }

    pub fn application_cursor_keys(&self) -> bool {
        self.inner.application_cursor_keys()
    }

    /// Whether the terminal application enabled any mouse tracking mode.
    pub fn mouse_tracking(&self) -> bool {
        self.inner.mouse_tracking()
    }

    /// Whether any-event mouse tracking (DEC 1003) is enabled, so hover motion is reported.
    pub fn mouse_hover(&self) -> bool {
        self.inner.mode_enabled(1003, false)
    }

    /// Whether SGR-Pixels mouse reporting (DEC 1016) is enabled.
    pub fn mouse_pixels(&self) -> bool {
        self.inner.mode_enabled(1016, false)
    }

    /// Encode a mouse event for the terminal's current tracking mode and output format.
    pub fn encode_mouse(
        &self,
        action: MouseAction,
        button: Option<MouseButton>,
        mods: Mods,
        cell: MouseCell,
    ) -> Vec<u8> {
        let action = match action {
            MouseAction::Press => SysMouseAction::Press,
            MouseAction::Release => SysMouseAction::Release,
            MouseAction::Motion => SysMouseAction::Motion,
        };
        let button = button.map(|button| match button {
            MouseButton::Left => SysMouseButton::Left,
            MouseButton::Right => SysMouseButton::Right,
            MouseButton::Middle => SysMouseButton::Middle,
            MouseButton::WheelUp => SysMouseButton::WheelUp,
            MouseButton::WheelDown => SysMouseButton::WheelDown,
        });
        let mods = SysMouseMods {
            shift: mods.contains(Mods::SHIFT),
            ctrl: mods.contains(Mods::CTRL),
            alt: mods.contains(Mods::ALT),
        };
        self.inner.encode_mouse(action, button, mods, cell)
    }

    pub fn cursor_visible(&self) -> bool {
        self.inner.cursor_visible()
    }

    pub fn scroll_viewport(&mut self, delta_lines: i32) {
        self.inner.scroll_viewport(delta_lines);
    }

    pub fn scroll_to_bottom(&mut self) {
        self.inner.scroll_to_bottom();
    }

    /// Current viewport scroll metrics as `(scrollback_rows, scrollbar_offset)`.
    pub fn scroll_metrics(&mut self) -> Result<(usize, usize), CaptureError> {
        let snapshot = self.inner.snapshot()?;
        Ok((snapshot.scrollback_rows, snapshot.scrollbar_offset))
    }

    /// Capture the pane's visible viewport or the last `lines` output lines including
    /// scrollback, without changing the current scroll offset (R60, R79).
    pub fn capture_text(&mut self, lines: Option<u32>) -> Result<String, CaptureError> {
        if let Some(count) = lines
            && !(1..=crate::control::MAX_CAPTURE_LINES).contains(&count)
        {
            return Err(CaptureError::InvalidLines);
        }
        let original = self.inner.snapshot()?;
        let Some(want) = lines else {
            return Ok(format_capture(snapshot_lines(&original)));
        };
        let want = want as usize;
        let original_offset = original.scrollbar_offset;
        let scrollback = original.scrollback_rows;
        self.inner.scroll_to_bottom();
        let bottom = self.inner.snapshot()?;
        let mut collected: Vec<String> = Vec::new();
        let row_count = bottom.rows as usize;
        let mut skip_leading_blanks = true;
        collect_capture_rows(
            &bottom,
            row_count,
            want,
            &mut skip_leading_blanks,
            &mut collected,
        );
        let mut offset = bottom.scrollbar_offset;
        while collected.len() < want && offset > 0 {
            let step = row_count.min(offset);
            self.inner.scroll_viewport(step as i32);
            let snapshot = self.inner.snapshot()?;
            let next_offset = snapshot.scrollbar_offset;
            let newly = offset.saturating_sub(next_offset);
            if newly == 0 {
                break;
            }
            collect_capture_rows(
                &snapshot,
                newly,
                want,
                &mut skip_leading_blanks,
                &mut collected,
            );
            offset = next_offset;
        }
        collected.reverse();
        self.inner.scroll_to_bottom();
        if original_offset < scrollback {
            self.inner
                .scroll_viewport((scrollback - original_offset) as i32);
        }
        Ok(format_capture(collected))
    }

    /// Snapshot an absolute inclusive row range of the terminal history, restoring the
    /// previous scroll offset afterward.
    pub fn snapshot_row_range(
        &mut self,
        first_line: usize,
        last_line: usize,
    ) -> Result<Vec<SnapshotRow>, CaptureError> {
        if first_line > last_line {
            return Ok(Vec::new());
        }
        let original = self.inner.snapshot()?;
        let original_offset = original.scrollbar_offset;
        let scrollback = original.scrollback_rows;
        let total = scrollback.saturating_add(original.rows as usize);
        if total == 0 {
            return Ok(Vec::new());
        }
        let first = first_line.min(total - 1);
        let last = last_line.min(total - 1);
        let mut collected: Vec<SnapshotRow> = (first..=last)
            .map(|_| SnapshotRow {
                cells: Vec::new(),
                wrap: false,
            })
            .collect();
        self.inner.scroll_to_bottom();
        loop {
            let snapshot = self.inner.snapshot()?;
            let top = snapshot.scrollbar_offset;
            let count = snapshot.rows as usize;
            let end = top.saturating_add(count);
            if end > first && top <= last {
                let from = first.max(top);
                let to = last.min(end.saturating_sub(1));
                let cols = usize::from(snapshot.cols);
                for line in from..=to {
                    let row = line - top;
                    let start = row * cols;
                    if let Some(source) = snapshot.cells.get(start..start + cols) {
                        collected[line - first] = SnapshotRow {
                            cells: source.to_vec(),
                            wrap: snapshot.row_wrap.get(row).copied().unwrap_or(false),
                        };
                    }
                }
            }
            if top == 0 || top <= first {
                break;
            }
            let step = count.min(top).max(1);
            self.inner.scroll_viewport(step as i32);
            if self.inner.snapshot()?.scrollbar_offset >= top {
                break;
            }
        }
        self.inner.scroll_to_bottom();
        if original_offset < scrollback {
            self.inner
                .scroll_viewport((scrollback - original_offset) as i32);
        }
        Ok(collected)
    }

    /// Snapshot one absolute history line, restoring the previous scroll offset afterward.
    pub fn snapshot_line(&mut self, line: usize) -> Result<Vec<SnapshotCell>, CaptureError> {
        let original = self.inner.snapshot()?;
        let original_offset = original.scrollbar_offset;
        let scrollback = original.scrollback_rows;
        let rows = usize::from(original.rows);
        let cols = usize::from(original.cols);
        if cols == 0 || line >= scrollback.saturating_add(rows) {
            return Ok(Vec::new());
        }
        if line >= original_offset && line < original_offset.saturating_add(rows) {
            let start = (line - original_offset) * cols;
            return Ok(original
                .cells
                .get(start..start + cols)
                .map(<[SnapshotCell]>::to_vec)
                .unwrap_or_default());
        }
        self.inner.scroll_to_bottom();
        let bottom = self.inner.snapshot()?;
        let bottom_top = bottom.scrollbar_offset;
        let cells = if line >= bottom_top {
            let start = (line - bottom_top) * usize::from(bottom.cols);
            bottom
                .cells
                .get(start..start + cols)
                .map(<[SnapshotCell]>::to_vec)
                .unwrap_or_default()
        } else {
            self.inner.scroll_viewport((bottom_top - line) as i32);
            let target = self.inner.snapshot()?;
            let row = line.saturating_sub(target.scrollbar_offset);
            let start = row * usize::from(target.cols);
            target
                .cells
                .get(start..start + cols)
                .map(<[SnapshotCell]>::to_vec)
                .unwrap_or_default()
        };
        self.inner.scroll_to_bottom();
        if original_offset < scrollback {
            self.inner
                .scroll_viewport((scrollback - original_offset) as i32);
        }
        Ok(cells)
    }
}

/// Encode one key chord using the terminal's active cursor-key mode (R59).
pub fn encode_key(mods: Mods, key: KeyCode, application_cursor_keys: bool) -> Vec<u8> {
    let ctrl = mods.contains(Mods::CTRL);
    let alt = mods.contains(Mods::ALT);
    let shift = mods.contains(Mods::SHIFT);
    match key {
        KeyCode::Char(byte) => {
            let mut value = byte;
            if shift && value.is_ascii_lowercase() {
                value = value.to_ascii_uppercase();
            }
            let encoded = if ctrl { control_byte(value) } else { value };
            if alt {
                vec![0x1b, encoded]
            } else {
                vec![encoded]
            }
        }
        KeyCode::Space => {
            let encoded = if ctrl { 0 } else { b' ' };
            if alt {
                vec![0x1b, encoded]
            } else {
                vec![encoded]
            }
        }
        KeyCode::Enter => prefixed(b'\r', alt),
        KeyCode::Tab => {
            if shift {
                b"\x1b[Z".to_vec()
            } else {
                prefixed(b'\t', alt)
            }
        }
        KeyCode::Backspace => prefixed(if ctrl { 0x08 } else { 0x7f }, alt),
        KeyCode::Escape => prefixed(0x1b, alt),
        KeyCode::Up => cursor_key(b'A', mods, application_cursor_keys),
        KeyCode::Down => cursor_key(b'B', mods, application_cursor_keys),
        KeyCode::Right => cursor_key(b'C', mods, application_cursor_keys),
        KeyCode::Left => cursor_key(b'D', mods, application_cursor_keys),
        KeyCode::Home => cursor_key(b'H', mods, application_cursor_keys),
        KeyCode::End => cursor_key(b'F', mods, application_cursor_keys),
        KeyCode::Insert => tilde_key(2, mods),
        KeyCode::Delete => tilde_key(3, mods),
        KeyCode::PageUp => tilde_key(5, mods),
        KeyCode::PageDown => tilde_key(6, mods),
        KeyCode::F(number) => function_key(number, mods),
    }
}

fn prefixed(byte: u8, alt: bool) -> Vec<u8> {
    if alt { vec![0x1b, byte] } else { vec![byte] }
}

fn modifier_param(mods: Mods) -> u8 {
    1 + u8::from(mods.contains(Mods::SHIFT))
        + 2 * u8::from(mods.contains(Mods::ALT))
        + 4 * u8::from(mods.contains(Mods::CTRL))
}

fn control_byte(byte: u8) -> u8 {
    match byte.to_ascii_lowercase() {
        b'a'..=b'z' => byte.to_ascii_lowercase() - b'a' + 1,
        b'@' | b' ' => 0,
        b'[' => 0x1b,
        b'\\' => 0x1c,
        b']' => 0x1d,
        b'^' => 0x1e,
        b'_' => 0x1f,
        b'?' => 0x7f,
        other => other & 0x1f,
    }
}

fn cursor_key(final_byte: u8, mods: Mods, application_cursor_keys: bool) -> Vec<u8> {
    if mods == Mods::default() {
        let mut bytes = if application_cursor_keys {
            vec![0x1b, b'O']
        } else {
            vec![0x1b, b'[']
        };
        bytes.push(final_byte);
        return bytes;
    }
    format!("\x1b[1;{}{}", modifier_param(mods), final_byte as char).into_bytes()
}

fn tilde_key(code: u8, mods: Mods) -> Vec<u8> {
    if mods == Mods::default() {
        format!("\x1b[{code}~").into_bytes()
    } else {
        format!("\x1b[{code};{}~", modifier_param(mods)).into_bytes()
    }
}

fn function_key(number: u8, mods: Mods) -> Vec<u8> {
    if (1..=4).contains(&number) {
        let final_byte = b'P' + (number - 1);
        if mods == Mods::default() {
            vec![0x1b, b'O', final_byte]
        } else {
            format!("\x1b[1;{}{}", modifier_param(mods), final_byte as char).into_bytes()
        }
    } else {
        let code = match number {
            5 => 15,
            6 => 17,
            7 => 18,
            8 => 19,
            9 => 20,
            10 => 21,
            11 => 23,
            12 => 24,
            _ => return Vec::new(),
        };
        if mods == Mods::default() {
            format!("\x1b[{code}~").into_bytes()
        } else {
            format!("\x1b[{code};{}~", modifier_param(mods)).into_bytes()
        }
    }
}

/// Collect rows from the end of a viewport snapshot in reverse order.
fn collect_capture_rows(
    snapshot: &Snapshot,
    row_count: usize,
    want: usize,
    skip_leading_blanks: &mut bool,
    collected: &mut Vec<String>,
) {
    let rows = row_count.min(snapshot.rows as usize);
    for row in (0..rows).rev() {
        let line = snapshot_line(snapshot, row as u16);
        if *skip_leading_blanks && line.is_empty() {
            continue;
        }
        *skip_leading_blanks = false;
        collected.push(line);
        if collected.len() >= want {
            return;
        }
    }
}

fn snapshot_line(snapshot: &Snapshot, row: u16) -> String {
    let mut line = String::new();
    for col in 0..snapshot.cols {
        if let Some(cell) = snapshot.cell(row, col)
            && cell.width != 0
        {
            line.push_str(&cell.text);
        }
    }
    line.trim_end().to_string()
}

fn snapshot_lines(snapshot: &Snapshot) -> Vec<String> {
    (0..snapshot.rows)
        .map(|row| snapshot_line(snapshot, row))
        .collect()
}

fn format_capture(mut lines: Vec<String>) -> String {
    while lines.last().is_some_and(String::is_empty) {
        lines.pop();
    }
    if lines.is_empty() {
        String::new()
    } else {
        let mut text = lines.join("\n");
        text.push('\n');
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_capture_handles_scrollback_and_trimming() {
        let mut state = TerminalState::new(6, 3).expect("terminal");
        for index in 1..=10 {
            if index > 1 {
                state.feed(b"\r\n");
            }
            state.feed(format!("{index}").as_bytes());
        }
        assert_eq!(state.capture_text(Some(2)).unwrap(), "9\n10\n");
        assert_eq!(
            state.capture_text(Some(100)).unwrap(),
            "1\n2\n3\n4\n5\n6\n7\n8\n9\n10\n"
        );
        assert_eq!(state.capture_text(None).unwrap(), "8\n9\n10\n");
        state.feed(b"\r\n   \r\n");
        assert_eq!(state.capture_text(None).unwrap(), "10\n");
        assert!(state.capture_text(Some(0)).is_err());
        assert!(state.capture_text(Some(10001)).is_err());
    }

    #[test]
    fn terminal_snapshot_row_range_reports_soft_wrapped_rows() {
        let mut state = TerminalState::new(5, 3).expect("terminal");
        state.feed(b"abcdefgh");
        let rows = state.snapshot_row_range(0, 1).unwrap();
        assert_eq!(rows.len(), 2);
        assert!(rows[0].wrap);
        assert!(!rows[1].wrap);
        assert_eq!(
            rows[1]
                .cells
                .iter()
                .filter(|cell| cell.width != 0)
                .map(|cell| cell.text.as_str())
                .collect::<String>(),
            "fgh"
        );
    }

    #[test]
    fn terminal_snapshot_row_range_reads_scrollback_and_restores_offset() {
        let mut state = TerminalState::new(6, 3).expect("terminal");
        for index in 1..=10 {
            if index > 1 {
                state.feed(b"\r\n");
            }
            state.feed(format!("{index}").as_bytes());
        }
        state.scroll_viewport(2);
        let before = state.scroll_metrics().unwrap();
        let rows = state.snapshot_row_range(1, 8).unwrap();
        let lines: Vec<String> = rows
            .iter()
            .map(|row| {
                row.cells
                    .iter()
                    .filter(|cell| cell.width != 0)
                    .map(|cell| cell.text.as_str())
                    .collect::<String>()
                    .trim_end()
                    .to_string()
            })
            .collect();
        assert_eq!(lines, vec!["2", "3", "4", "5", "6", "7", "8", "9"]);
        assert!(rows.iter().all(|row| !row.wrap));
        assert_eq!(state.scroll_metrics().unwrap(), before);
        let line: String = state
            .snapshot_line(4)
            .unwrap()
            .iter()
            .filter(|cell| cell.width != 0)
            .map(|cell| cell.text.as_str())
            .collect();
        assert_eq!(line.trim_end(), "5");
        assert_eq!(state.scroll_metrics().unwrap(), before);
    }

    #[test]
    fn terminal_mouse_tracking_encodes_sgr_events() {
        let cell = |col, row| MouseCell {
            col,
            row,
            cell_w_px: 10,
            cell_h_px: 20,
            offset_x_px: 0,
            offset_y_px: 0,
        };
        let mut state = TerminalState::new(20, 5).expect("terminal");
        assert!(!state.mouse_tracking());
        assert!(
            state
                .encode_mouse(
                    MouseAction::Press,
                    Some(MouseButton::Left),
                    Mods::default(),
                    cell(0, 0),
                )
                .is_empty()
        );
        state.feed(b"\x1b[?1000h\x1b[?1006h");
        assert!(state.mouse_tracking());
        assert_eq!(
            state.encode_mouse(
                MouseAction::Press,
                Some(MouseButton::Left),
                Mods::default(),
                cell(0, 0),
            ),
            b"\x1b[<0;1;1M"
        );
        assert_eq!(
            state.encode_mouse(
                MouseAction::Release,
                Some(MouseButton::Left),
                Mods::default(),
                cell(0, 0),
            ),
            b"\x1b[<0;1;1m"
        );
        state.feed(b"\x1b[?1002h");
        assert_eq!(
            state.encode_mouse(
                MouseAction::Motion,
                Some(MouseButton::Left),
                Mods::default(),
                cell(1, 0),
            ),
            b"\x1b[<32;2;1M"
        );
        assert_eq!(
            state.encode_mouse(
                MouseAction::Press,
                Some(MouseButton::WheelUp),
                Mods::default(),
                cell(0, 0),
            ),
            b"\x1b[<64;1;1M"
        );
        assert_eq!(
            state.encode_mouse(
                MouseAction::Press,
                Some(MouseButton::Left),
                Mods::CTRL.union(Mods::SHIFT),
                cell(0, 0),
            ),
            b"\x1b[<20;1;1M"
        );
        state.feed(b"\x1b[?1002l\x1b[?1000l");
        assert!(!state.mouse_tracking());
    }

    #[test]
    fn terminal_mouse_reports_hover_and_pixel_offsets() {
        let cell = |col, row, offset_x_px, offset_y_px| MouseCell {
            col,
            row,
            cell_w_px: 10,
            cell_h_px: 20,
            offset_x_px,
            offset_y_px,
        };
        let mut state = TerminalState::new(20, 5).expect("terminal");
        state.feed(b"\x1b[?1003h\x1b[?1016h");
        assert!(state.mouse_tracking());
        assert!(state.mouse_hover());
        assert!(state.mouse_pixels());
        // Hover motion with no button: motion bit 32 + no-button code 3 = 35.
        // Position is pixel-accurate: col 2 * 10 + 3 = 23, row 1 * 20 + 7 = 27.
        assert_eq!(
            state.encode_mouse(MouseAction::Motion, None, Mods::default(), cell(2, 1, 3, 7),),
            b"\x1b[<35;23;27M"
        );
        assert_eq!(
            state.encode_mouse(
                MouseAction::Press,
                Some(MouseButton::Left),
                Mods::default(),
                cell(0, 0, 5, 6),
            ),
            b"\x1b[<0;5;6M"
        );
        // Offsets beyond the cell clamp to its last pixel.
        assert_eq!(
            state.encode_mouse(
                MouseAction::Press,
                Some(MouseButton::Left),
                Mods::default(),
                cell(2, 1, 50, 50),
            ),
            b"\x1b[<0;29;39M"
        );

        // Cell-format reporting ignores offsets and drops motion in normal tracking,
        // while any-event tracking reports hover motion at cell granularity.
        let mut cells = TerminalState::new(20, 5).expect("cells");
        cells.feed(b"\x1b[?1000h\x1b[?1006h");
        assert!(cells.mouse_tracking());
        assert!(!cells.mouse_hover());
        assert!(!cells.mouse_pixels());
        assert!(
            cells
                .encode_mouse(MouseAction::Motion, None, Mods::default(), cell(2, 1, 5, 7),)
                .is_empty()
        );
        assert_eq!(
            cells.encode_mouse(
                MouseAction::Press,
                Some(MouseButton::Left),
                Mods::default(),
                cell(2, 1, 5, 7),
            ),
            b"\x1b[<0;3;2M"
        );
        cells.feed(b"\x1b[?1003h");
        assert!(cells.mouse_hover());
        assert_eq!(
            cells.encode_mouse(MouseAction::Motion, None, Mods::default(), cell(2, 1, 5, 7),),
            b"\x1b[<35;3;2M"
        );
        cells.feed(b"\x1b[?1003l");
        assert!(!cells.mouse_hover());
    }

    #[test]
    fn terminal_key_encoding_respects_modes() {
        assert_eq!(
            encode_key(Mods::default(), KeyCode::Char(b'a'), false),
            b"a"
        );
        assert_eq!(
            encode_key(Mods::CTRL, KeyCode::Char(b'c'), false),
            vec![0x03]
        );
        assert_eq!(
            encode_key(Mods::ALT, KeyCode::Char(b'x'), false),
            vec![0x1b, b'x']
        );
        assert_eq!(encode_key(Mods::SHIFT, KeyCode::Char(b'a'), false), b"A");
        assert_eq!(encode_key(Mods::default(), KeyCode::Up, false), b"\x1b[A");
        assert_eq!(encode_key(Mods::default(), KeyCode::Up, true), b"\x1bOA");
        assert_eq!(encode_key(Mods::CTRL, KeyCode::Up, true), b"\x1b[1;5A");
        assert_eq!(encode_key(Mods::default(), KeyCode::Enter, false), b"\r");
        assert_eq!(encode_key(Mods::default(), KeyCode::F1, false), b"\x1bOP");
        assert_eq!(
            encode_key(Mods::default(), KeyCode::F12, false),
            b"\x1b[24~"
        );
        assert_eq!(encode_key(Mods::SHIFT, KeyCode::Tab, false), b"\x1b[Z");
    }

    #[test]
    fn terminal_state_feeds_snapshots_and_modes() {
        let mut state = TerminalState::new(12, 4).expect("terminal");
        assert_eq!(state.cols(), 12);
        assert_eq!(state.rows(), 4);
        state.feed(b"hi");
        let snapshot = state.snapshot().expect("snapshot");
        assert_eq!(snapshot.cell(0, 0).unwrap().text, "h");
        assert_eq!(snapshot.cell(0, 1).unwrap().text, "i");
        assert!(snapshot.cursor.visible);
        state.feed(b"\x1b[?2004h");
        assert!(state.bracketed_paste());
        state.resize(20, 5, 8, 16).expect("resize");
        let snapshot = state.snapshot().expect("snapshot");
        assert_eq!(snapshot.cols, 20);
        assert_eq!(snapshot.rows, 5);
    }
}
