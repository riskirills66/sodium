//! Per-pane terminal state backed by libghostty.

pub use sodium_ghostty_sys::{
    Color, CursorShape, MouseCell, Snapshot, SnapshotCell, SnapshotCursor, SnapshotImage,
    SnapshotPlacement,
};
use std::fmt;

use sodium_ghostty_sys::{
    InitError, Key as SysKey, KeyMods as SysKeyMods, MouseAction as SysMouseAction,
    MouseButton as SysMouseButton, MouseMods as SysMouseMods, Terminal,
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

    /// Encode one key chord using the terminal's active keyboard modes.
    pub fn encode_key(&self, mods: Mods, key: KeyCode) -> Vec<u8> {
        let (sys_key, text, unshifted) = match key {
            KeyCode::Char(byte) => {
                let text = if mods.contains(Mods::SHIFT) && byte.is_ascii_lowercase() {
                    byte.to_ascii_uppercase()
                } else {
                    byte
                };
                let unshifted = if byte.is_ascii_uppercase() {
                    byte.to_ascii_lowercase()
                } else {
                    byte
                };
                (SysKey::Char(byte), vec![text], u32::from(unshifted))
            }
            KeyCode::Space => (SysKey::Space, vec![b' '], u32::from(b' ')),
            KeyCode::Enter => (SysKey::Enter, Vec::new(), 0),
            KeyCode::Tab => (SysKey::Tab, Vec::new(), 0),
            KeyCode::Backspace => (SysKey::Backspace, Vec::new(), 0),
            KeyCode::Escape => (SysKey::Escape, Vec::new(), 0),
            KeyCode::Up => (SysKey::Up, Vec::new(), 0),
            KeyCode::Down => (SysKey::Down, Vec::new(), 0),
            KeyCode::Left => (SysKey::Left, Vec::new(), 0),
            KeyCode::Right => (SysKey::Right, Vec::new(), 0),
            KeyCode::Home => (SysKey::Home, Vec::new(), 0),
            KeyCode::End => (SysKey::End, Vec::new(), 0),
            KeyCode::Insert => (SysKey::Insert, Vec::new(), 0),
            KeyCode::Delete => (SysKey::Delete, Vec::new(), 0),
            KeyCode::PageUp => (SysKey::PageUp, Vec::new(), 0),
            KeyCode::PageDown => (SysKey::PageDown, Vec::new(), 0),
            KeyCode::F(number) => (SysKey::Function(number), Vec::new(), 0),
        };
        let sys_mods = SysKeyMods {
            shift: mods.contains(Mods::SHIFT),
            ctrl: mods.contains(Mods::CTRL),
            alt: mods.contains(Mods::ALT),
        };
        self.inner.encode_key(sys_key, sys_mods, &text, unshifted)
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
        let mut state = TerminalState::new(80, 24).expect("terminal");
        assert_eq!(state.encode_key(Mods::default(), KeyCode::Char(b'a')), b"a");
        assert_eq!(
            state.encode_key(Mods::CTRL, KeyCode::Char(b'c')),
            vec![0x03]
        );
        assert_eq!(
            state.encode_key(Mods::ALT, KeyCode::Char(b'x')),
            vec![0x1b, b'x']
        );
        assert_eq!(state.encode_key(Mods::SHIFT, KeyCode::Char(b'a')), b"A");
        assert_eq!(state.encode_key(Mods::default(), KeyCode::Space), b" ");
        assert_eq!(state.encode_key(Mods::CTRL, KeyCode::Space), vec![0]);
        assert_eq!(state.encode_key(Mods::default(), KeyCode::Enter), b"\r");
        assert_eq!(
            state.encode_key(Mods::SHIFT, KeyCode::Enter),
            b"\x1b[27;2;13~"
        );
        assert_eq!(state.encode_key(Mods::default(), KeyCode::F1), b"\x1bOP");
        assert_eq!(state.encode_key(Mods::default(), KeyCode::F12), b"\x1b[24~");
        assert_eq!(state.encode_key(Mods::SHIFT, KeyCode::Tab), b"\x1b[Z");
        assert_eq!(
            state.encode_key(Mods::default(), KeyCode::Backspace),
            vec![0x7f]
        );
        assert_eq!(state.encode_key(Mods::CTRL, KeyCode::Backspace), vec![0x08]);
        assert_eq!(state.encode_key(Mods::default(), KeyCode::Up), b"\x1b[A");
        assert_eq!(state.encode_key(Mods::CTRL, KeyCode::Up), b"\x1b[1;5A");

        // Application cursor mode switches unmodified navigation keys to SS3.
        state.feed(b"\x1b[?1h");
        assert_eq!(state.encode_key(Mods::default(), KeyCode::Up), b"\x1bOA");
        assert_eq!(state.encode_key(Mods::CTRL, KeyCode::Up), b"\x1b[1;5A");
        state.feed(b"\x1b[?1l");

        // Kitty keyboard protocol: modified Enter and chords use CSI u; plain Enter stays CR.
        state.feed(b"\x1b[>1u");
        assert_eq!(state.encode_key(Mods::SHIFT, KeyCode::Enter), b"\x1b[13;2u");
        assert_eq!(
            state.encode_key(Mods::CTRL, KeyCode::Char(b'c')),
            b"\x1b[99;5u"
        );
        assert_eq!(state.encode_key(Mods::default(), KeyCode::Enter), b"\r");
        assert_eq!(state.encode_key(Mods::default(), KeyCode::Char(b'a')), b"a");
        state.feed(b"\x1b[<u");

        // xterm modifyOtherKeys=2 without Kitty flags.
        state.feed(b"\x1b[>4;2m");
        assert_eq!(
            state.encode_key(Mods::SHIFT, KeyCode::Enter),
            b"\x1b[27;2;13~"
        );
        assert_eq!(
            state.encode_key(Mods::SHIFT, KeyCode::Backspace),
            b"\x1b[27;2;127~"
        );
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
