//! Per-pane terminal state backed by libghostty.

pub use termina_ghostty_sys::{
    Color, CursorShape, Snapshot, SnapshotCell, SnapshotCursor, SnapshotImage, SnapshotPlacement,
};
use termina_ghostty_sys::{InitError, Terminal};

/// One pane's libghostty terminal state.
pub struct TerminalState {
    inner: Terminal,
}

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

    pub fn bracketed_paste(&self) -> bool {
        self.inner.bracketed_paste()
    }

    pub fn application_cursor_keys(&self) -> bool {
        self.inner.application_cursor_keys()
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
}

#[cfg(test)]
mod tests {
    use super::*;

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
