//! Safe wrapper around the pinned libghostty-vt C library.
//!
//! `bindings.rs` is generated from the pinned Ghostty header; this module is the only
//! place that calls the C API. Every terminal operation is synchronous and serialized
//! through `&mut self`.

pub mod bindings;

use std::collections::HashSet;
use std::ffi::c_void;
use std::fmt;
use std::mem::size_of;
use std::sync::Mutex;

use bindings as ffi;

const KITTY_IMAGE_STORAGE_LIMIT: u64 = 64 * 1024 * 1024;

/// An error creating or operating on a libghostty terminal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InitError {
    detail: String,
}

impl InitError {
    fn new(detail: impl Into<String>) -> Self {
        Self {
            detail: detail.into(),
        }
    }
}

impl fmt::Display for InitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "libghostty init failed: {}", self.detail)
    }
}

impl std::error::Error for InitError {}

/// Normalized mouse event action for the libghostty mouse encoder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseAction {
    Press,
    Release,
    Motion,
}

/// Mouse buttons supported by terminal mouse reporting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseButton {
    Left,
    Right,
    Middle,
    WheelUp,
    WheelDown,
}

/// Modifier flags for a mouse event.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MouseMods {
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
}

/// Normalized key for the libghostty key encoder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Char(u8),
    Space,
    Enter,
    Tab,
    Backspace,
    Escape,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    Insert,
    Delete,
    PageUp,
    PageDown,
    Function(u8),
}

/// Modifier flags for a key event.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct KeyMods {
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
}

/// Zero-based local terminal cell, its rendered pixel size and the pointer's pixel
/// offset inside the cell.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MouseCell {
    pub col: u16,
    pub row: u16,
    pub cell_w_px: u16,
    pub cell_h_px: u16,
    pub offset_x_px: u16,
    pub offset_y_px: u16,
}

/// A colour from libghostty's cell style.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Color {
    Default,
    Indexed(u8),
    Rgb(u8, u8, u8),
}

/// One composed terminal cell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotCell {
    pub text: String,
    /// 0 for the trailing cell of a wide character, 1 for normal, 2 for a wide lead cell.
    pub width: u8,
    pub fg: Color,
    pub bg: Color,
    pub attrs: u16,
}

/// Cell attribute bits matching the wire protocol.
pub mod attrs {
    pub const BOLD: u16 = 1 << 0;
    pub const ITALIC: u16 = 1 << 1;
    pub const UNDERLINE: u16 = 1 << 2;
    pub const REVERSE: u16 = 1 << 3;
    pub const STRIKETHROUGH: u16 = 1 << 4;
    pub const BLINK: u16 = 1 << 5;
    pub const DIM: u16 = 1 << 6;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CursorShape {
    Block,
    Bar,
    Underline,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SnapshotCursor {
    pub visible: bool,
    pub row: u16,
    pub col: u16,
    pub shape: CursorShape,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageLayer {
    BelowBackground,
    BelowText,
    AboveText,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlacementKind {
    Fixed,
    Virtual,
    Relative,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotImage {
    pub id: u32,
    pub generation: u64,
    pub width_px: u32,
    pub height_px: u32,
    /// Always decoded RGBA8.
    pub rgba: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotPlacement {
    pub image_id: u32,
    pub placement_id: u32,
    pub viewport_row: i32,
    pub viewport_col: i32,
    /// Row in the terminal's absolute scrollback/screen coordinate space.
    pub absolute_row: i64,
    pub grid_cols: u32,
    pub grid_rows: u32,
    pub offset_x_px: u32,
    pub offset_y_px: u32,
    pub pixel_width: u32,
    pub pixel_height: u32,
    pub source_x: u32,
    pub source_y: u32,
    pub source_width: u32,
    pub source_height: u32,
    pub z: i32,
    pub layer: ImageLayer,
    pub kind: PlacementKind,
    pub generation: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snapshot {
    pub cols: u16,
    pub rows: u16,
    /// Row-major cells of the visible viewport (`rows * cols` entries).
    pub cells: Vec<SnapshotCell>,
    /// Whether each visible row soft-wraps into the following row (`rows` entries).
    pub row_wrap: Vec<bool>,
    pub cursor: SnapshotCursor,
    pub scrollback_rows: usize,
    pub total_rows: usize,
    pub scrollbar_offset: usize,
    pub images: Vec<SnapshotImage>,
    pub placements: Vec<SnapshotPlacement>,
}

impl Snapshot {
    pub fn empty() -> Self {
        Snapshot {
            cols: 0,
            rows: 0,
            cells: Vec::new(),
            row_wrap: Vec::new(),
            cursor: SnapshotCursor {
                visible: false,
                row: 0,
                col: 0,
                shape: CursorShape::Block,
            },
            scrollback_rows: 0,
            total_rows: 0,
            scrollbar_offset: 0,
            images: Vec::new(),
            placements: Vec::new(),
        }
    }

    pub fn cell(&self, row: u16, col: u16) -> Option<&SnapshotCell> {
        if row >= self.rows || col >= self.cols {
            return None;
        }
        self.cells
            .get(row as usize * self.cols as usize + col as usize)
    }
}

struct ResponseSink {
    bytes: Mutex<Vec<u8>>,
    size: Mutex<SizeReport>,
}

#[derive(Debug, Clone, Copy, Default)]
struct SizeReport {
    rows: u16,
    columns: u16,
    cell_width: u32,
    cell_height: u32,
}

unsafe extern "C" fn size_report_callback(
    _terminal: ffi::GhosttyTerminal,
    userdata: *mut c_void,
    out_size: *mut ffi::GhosttySizeReportSize,
) -> bool {
    if userdata.is_null() || out_size.is_null() {
        return false;
    }
    let sink = unsafe { &*(userdata as *const ResponseSink) };
    let Ok(size) = sink.size.lock() else {
        return false;
    };
    if size.rows == 0 || size.columns == 0 || size.cell_width == 0 || size.cell_height == 0 {
        return false;
    }
    unsafe {
        *out_size = ffi::GhosttySizeReportSize {
            rows: size.rows,
            columns: size.columns,
            cell_width: size.cell_width,
            cell_height: size.cell_height,
        };
    }
    true
}

unsafe extern "C" fn write_pty_callback(
    _terminal: ffi::GhosttyTerminal,
    userdata: *mut c_void,
    data: *const u8,
    len: usize,
) {
    if userdata.is_null() || (data.is_null() && len != 0) {
        return;
    }
    let sink = unsafe { &*(userdata as *const ResponseSink) };
    let slice = if len == 0 {
        &[]
    } else {
        unsafe { std::slice::from_raw_parts(data, len) }
    };
    if let Ok(mut guard) = sink.bytes.lock() {
        guard.extend_from_slice(slice);
    }
}

/// A live libghostty terminal instance.
pub struct Terminal {
    handle: ffi::GhosttyTerminal,
    cols: u16,
    rows: u16,
    sink: *mut ResponseSink,
}

impl Terminal {
    pub fn new(cols: u16, rows: u16) -> Result<Self, InitError> {
        if cols == 0 || rows == 0 {
            return Err(InitError::new("terminal dimensions must be non-zero"));
        }
        ensure_png_decoder();
        let mut handle: ffi::GhosttyTerminal = std::ptr::null_mut();
        let result =
            unsafe { ffi::ghostty_terminal_new(std::ptr::null(), &mut handle, cols, rows) };
        if result != ffi::GHOSTTY_SUCCESS || handle.is_null() {
            return Err(InitError::new(format!(
                "ghostty_terminal_new failed with code {result}"
            )));
        }
        let sink = Box::into_raw(Box::new(ResponseSink {
            bytes: Mutex::new(Vec::new()),
            size: Mutex::new(SizeReport {
                rows,
                columns: cols,
                cell_width: 0,
                cell_height: 0,
            }),
        }));
        let terminal = Self {
            handle,
            cols,
            rows,
            sink,
        };
        terminal.set_option(ffi::GHOSTTY_TERMINAL_OPT_USERDATA, sink as *const c_void)?;
        terminal.set_option(
            ffi::GHOSTTY_TERMINAL_OPT_WRITE_PTY,
            write_pty_callback as *const () as *const c_void,
        )?;
        terminal.set_option(
            ffi::GHOSTTY_TERMINAL_OPT_SIZE,
            size_report_callback as *const () as *const c_void,
        )?;
        let limit = KITTY_IMAGE_STORAGE_LIMIT;
        terminal.set_option(
            ffi::GHOSTTY_TERMINAL_OPT_KITTY_IMAGE_STORAGE_LIMIT,
            (&limit as *const u64).cast::<c_void>(),
        )?;
        Ok(terminal)
    }

    fn set_option(
        &self,
        option: ffi::GhosttyTerminalOption,
        value: *const c_void,
    ) -> Result<(), InitError> {
        let result = unsafe { ffi::ghostty_terminal_set(self.handle, option, value) };
        if result == ffi::GHOSTTY_SUCCESS {
            Ok(())
        } else {
            Err(InitError::new(format!(
                "ghostty_terminal_set failed with code {result}"
            )))
        }
    }

    pub fn cols(&self) -> u16 {
        self.cols
    }

    pub fn rows(&self) -> u16 {
        self.rows
    }

    /// Current terminal title set by OSC 0/2, or empty when unset.
    pub fn title(&self) -> String {
        let mut title = ffi::GhosttyString {
            ptr: std::ptr::null(),
            len: 0,
        };
        if !self.terminal_get(ffi::GHOSTTY_TERMINAL_DATA_TITLE, &mut title)
            || title.ptr.is_null()
            || title.len == 0
            || title.len > 4096
        {
            return String::new();
        }
        // SAFETY: the terminal returns a pointer valid until the next feed/resize call.
        let bytes = unsafe { std::slice::from_raw_parts(title.ptr, title.len) };
        String::from_utf8_lossy(bytes).into_owned()
    }

    /// Feed raw VT bytes into the terminal.
    pub fn feed(&mut self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        unsafe { ffi::ghostty_terminal_vt_write(self.handle, bytes.as_ptr(), bytes.len()) };
    }

    /// Drain bytes the terminal wrote back (query and mode reports) for the PTY.
    pub fn take_responses(&mut self) -> Vec<u8> {
        let sink = unsafe { &*self.sink };
        match sink.bytes.lock() {
            Ok(mut guard) => std::mem::take(&mut *guard),
            Err(poisoned) => {
                let mut guard = poisoned.into_inner();
                std::mem::take(&mut *guard)
            }
        }
    }

    pub fn resize(
        &mut self,
        cols: u16,
        rows: u16,
        cell_w_px: u16,
        cell_h_px: u16,
    ) -> Result<(), InitError> {
        if cols == 0 || rows == 0 {
            return Err(InitError::new("terminal dimensions must be non-zero"));
        }
        if let Ok(mut size) = unsafe { &*self.sink }.size.lock() {
            size.rows = rows;
            size.columns = cols;
            size.cell_width = u32::from(cell_w_px);
            size.cell_height = u32::from(cell_h_px);
        }
        let result = unsafe {
            ffi::ghostty_terminal_resize(
                self.handle,
                cols,
                rows,
                u32::from(cell_w_px),
                u32::from(cell_h_px),
            )
        };
        if result != ffi::GHOSTTY_SUCCESS {
            return Err(InitError::new(format!(
                "ghostty_terminal_resize failed with code {result}"
            )));
        }
        self.cols = cols;
        self.rows = rows;
        Ok(())
    }

    /// Query an ANSI or DEC private mode.
    pub fn mode_enabled(&self, mode: u16, ansi: bool) -> bool {
        let mut config = ffi::GhosttyTerminalModeConfig {
            mode: mode | (u16::from(ansi) << 15),
            value: false,
        };
        let result = unsafe {
            ffi::ghostty_terminal_get(
                self.handle,
                ffi::GHOSTTY_TERMINAL_DATA_MODE,
                (&mut config as *mut ffi::GhosttyTerminalModeConfig).cast::<c_void>(),
            )
        };
        result == ffi::GHOSTTY_SUCCESS && config.value
    }

    pub fn bracketed_paste(&self) -> bool {
        self.mode_enabled(2004, false)
    }

    pub fn application_cursor_keys(&self) -> bool {
        self.mode_enabled(1, false)
    }

    /// Whether any terminal mouse tracking mode is active.
    pub fn mouse_tracking(&self) -> bool {
        let mut active = false;
        let result = unsafe {
            ffi::ghostty_terminal_get(
                self.handle,
                ffi::GHOSTTY_TERMINAL_DATA_MOUSE_TRACKING,
                (&mut active as *mut bool).cast::<c_void>(),
            )
        };
        result == ffi::GHOSTTY_SUCCESS && active
    }

    /// Encode one mouse event for the terminal's active tracking mode and format.
    ///
    /// `col` and `row` are zero-based local cell coordinates inside this terminal.
    pub fn encode_mouse(
        &self,
        action: MouseAction,
        button: Option<MouseButton>,
        mods: MouseMods,
        cell: MouseCell,
    ) -> Vec<u8> {
        let cell_w = u32::from(cell.cell_w_px.max(1));
        let cell_h = u32::from(cell.cell_h_px.max(1));
        // SAFETY: the encoder and event handles are created and freed in this call.
        unsafe {
            let mut encoder: ffi::GhosttyMouseEncoder = std::ptr::null_mut();
            if ffi::ghostty_mouse_encoder_new(std::ptr::null(), &mut encoder)
                != ffi::GHOSTTY_SUCCESS
                || encoder.is_null()
            {
                return Vec::new();
            }
            let mut event: ffi::GhosttyMouseEvent = std::ptr::null_mut();
            if ffi::ghostty_mouse_event_new(std::ptr::null(), &mut event) != ffi::GHOSTTY_SUCCESS
                || event.is_null()
            {
                ffi::ghostty_mouse_encoder_free(encoder);
                return Vec::new();
            }
            ffi::ghostty_mouse_encoder_setopt_from_terminal(encoder, self.handle);
            let size = ffi::GhosttyMouseEncoderSize {
                size: size_of::<ffi::GhosttyMouseEncoderSize>(),
                screen_width: u32::from(self.cols).saturating_mul(cell_w),
                screen_height: u32::from(self.rows).saturating_mul(cell_h),
                cell_width: cell_w,
                cell_height: cell_h,
                padding_top: 0,
                padding_bottom: 0,
                padding_right: 0,
                padding_left: 0,
            };
            ffi::ghostty_mouse_encoder_setopt(
                encoder,
                ffi::GHOSTTY_MOUSE_ENCODER_OPT_SIZE,
                (&size as *const ffi::GhosttyMouseEncoderSize).cast::<c_void>(),
            );
            let any_button_pressed = matches!(action, MouseAction::Press)
                || button.is_some() && action != MouseAction::Release;
            ffi::ghostty_mouse_encoder_setopt(
                encoder,
                ffi::GHOSTTY_MOUSE_ENCODER_OPT_ANY_BUTTON_PRESSED,
                (&any_button_pressed as *const bool).cast::<c_void>(),
            );
            ffi::ghostty_mouse_event_set_action(
                event,
                match action {
                    MouseAction::Press => ffi::GHOSTTY_MOUSE_ACTION_PRESS,
                    MouseAction::Release => ffi::GHOSTTY_MOUSE_ACTION_RELEASE,
                    MouseAction::Motion => ffi::GHOSTTY_MOUSE_ACTION_MOTION,
                },
            );
            match button {
                Some(MouseButton::Left) => {
                    ffi::ghostty_mouse_event_set_button(event, ffi::GHOSTTY_MOUSE_BUTTON_LEFT);
                }
                Some(MouseButton::Right) => {
                    ffi::ghostty_mouse_event_set_button(event, ffi::GHOSTTY_MOUSE_BUTTON_RIGHT);
                }
                Some(MouseButton::Middle) => {
                    ffi::ghostty_mouse_event_set_button(event, ffi::GHOSTTY_MOUSE_BUTTON_MIDDLE);
                }
                Some(MouseButton::WheelUp) => {
                    ffi::ghostty_mouse_event_set_button(event, ffi::GHOSTTY_MOUSE_BUTTON_FOUR);
                }
                Some(MouseButton::WheelDown) => {
                    ffi::ghostty_mouse_event_set_button(event, ffi::GHOSTTY_MOUSE_BUTTON_FIVE);
                }
                None => ffi::ghostty_mouse_event_clear_button(event),
            }
            let mods_bits = ffi::GhosttyMods::from(
                u16::from(mods.shift) | (u16::from(mods.ctrl) << 1) | (u16::from(mods.alt) << 2),
            );
            ffi::ghostty_mouse_event_set_mods(event, mods_bits);
            let max_offset_x = (cell_w.saturating_sub(1)).min(u32::from(u16::MAX)) as u16;
            let max_offset_y = (cell_h.saturating_sub(1)).min(u32::from(u16::MAX)) as u16;
            let offset_x = cell.offset_x_px.min(max_offset_x);
            let offset_y = cell.offset_y_px.min(max_offset_y);
            ffi::ghostty_mouse_event_set_position(
                event,
                ffi::GhosttyMousePosition {
                    x: f32::from(cell.col) * cell_w as f32 + f32::from(offset_x),
                    y: f32::from(cell.row) * cell_h as f32 + f32::from(offset_y),
                },
            );
            let mut out = [0u8; 256];
            let mut written = 0usize;
            let result = ffi::ghostty_mouse_encoder_encode(
                encoder,
                event,
                out.as_mut_ptr().cast::<std::os::raw::c_char>(),
                out.len(),
                &mut written,
            );
            ffi::ghostty_mouse_event_free(event);
            ffi::ghostty_mouse_encoder_free(encoder);
            if result == ffi::GHOSTTY_SUCCESS && written <= out.len() {
                out[..written].to_vec()
            } else {
                Vec::new()
            }
        }
    }

    /// Encode one key press for the terminal's active keyboard protocol modes
    /// (cursor-key mode, xterm modifyOtherKeys and Kitty keyboard protocol flags).
    ///
    /// `text` is the UTF-8 text the key produces (empty for non-text keys) and
    /// `unshifted_codepoint` is the physical key's unshifted codepoint (0 if unknown).
    pub fn encode_key(
        &self,
        key: Key,
        mods: KeyMods,
        text: &[u8],
        unshifted_codepoint: u32,
    ) -> Vec<u8> {
        let key_code = match key {
            Key::Char(byte) => match byte.to_ascii_lowercase() {
                letter @ b'a'..=b'z' => ffi::GHOSTTY_KEY_A + i32::from(letter - b'a'),
                digit @ b'0'..=b'9' => ffi::GHOSTTY_KEY_DIGIT_0 + i32::from(digit - b'0'),
                b'`' => ffi::GHOSTTY_KEY_BACKQUOTE,
                b'\\' => ffi::GHOSTTY_KEY_BACKSLASH,
                b'[' => ffi::GHOSTTY_KEY_BRACKET_LEFT,
                b']' => ffi::GHOSTTY_KEY_BRACKET_RIGHT,
                b',' => ffi::GHOSTTY_KEY_COMMA,
                b'=' => ffi::GHOSTTY_KEY_EQUAL,
                b'-' => ffi::GHOSTTY_KEY_MINUS,
                b'.' => ffi::GHOSTTY_KEY_PERIOD,
                b'\'' => ffi::GHOSTTY_KEY_QUOTE,
                b';' => ffi::GHOSTTY_KEY_SEMICOLON,
                b'/' => ffi::GHOSTTY_KEY_SLASH,
                _ => ffi::GHOSTTY_KEY_UNIDENTIFIED,
            },
            Key::Space => ffi::GHOSTTY_KEY_SPACE,
            Key::Enter => ffi::GHOSTTY_KEY_ENTER,
            Key::Tab => ffi::GHOSTTY_KEY_TAB,
            Key::Backspace => ffi::GHOSTTY_KEY_BACKSPACE,
            Key::Escape => ffi::GHOSTTY_KEY_ESCAPE,
            Key::Up => ffi::GHOSTTY_KEY_ARROW_UP,
            Key::Down => ffi::GHOSTTY_KEY_ARROW_DOWN,
            Key::Left => ffi::GHOSTTY_KEY_ARROW_LEFT,
            Key::Right => ffi::GHOSTTY_KEY_ARROW_RIGHT,
            Key::Home => ffi::GHOSTTY_KEY_HOME,
            Key::End => ffi::GHOSTTY_KEY_END,
            Key::Insert => ffi::GHOSTTY_KEY_INSERT,
            Key::Delete => ffi::GHOSTTY_KEY_DELETE,
            Key::PageUp => ffi::GHOSTTY_KEY_PAGE_UP,
            Key::PageDown => ffi::GHOSTTY_KEY_PAGE_DOWN,
            Key::Function(number) => ffi::GHOSTTY_KEY_F1 + i32::from(number.saturating_sub(1)),
        };
        // SAFETY: the encoder and event handles are created and freed in this call, and
        // `text` stays alive until encoding finishes because the event does not copy it.
        unsafe {
            let mut encoder: ffi::GhosttyKeyEncoder = std::ptr::null_mut();
            if ffi::ghostty_key_encoder_new(std::ptr::null(), &mut encoder) != ffi::GHOSTTY_SUCCESS
                || encoder.is_null()
            {
                return Vec::new();
            }
            let mut event: ffi::GhosttyKeyEvent = std::ptr::null_mut();
            if ffi::ghostty_key_event_new(std::ptr::null(), &mut event) != ffi::GHOSTTY_SUCCESS
                || event.is_null()
            {
                ffi::ghostty_key_encoder_free(encoder);
                return Vec::new();
            }
            ffi::ghostty_key_encoder_setopt_from_terminal(encoder, self.handle);
            ffi::ghostty_key_event_set_action(event, ffi::GHOSTTY_KEY_ACTION_PRESS);
            ffi::ghostty_key_event_set_key(event, key_code);
            let mods_bits = ffi::GhosttyMods::from(
                u16::from(mods.shift) | (u16::from(mods.ctrl) << 1) | (u16::from(mods.alt) << 2),
            );
            ffi::ghostty_key_event_set_mods(event, mods_bits);
            ffi::ghostty_key_event_set_utf8(
                event,
                if text.is_empty() {
                    std::ptr::null()
                } else {
                    text.as_ptr().cast::<std::os::raw::c_char>()
                },
                text.len(),
            );
            ffi::ghostty_key_event_set_unshifted_codepoint(event, unshifted_codepoint);
            let mut out = [0u8; 64];
            let mut written = 0usize;
            let mut result = ffi::ghostty_key_encoder_encode(
                encoder,
                event,
                out.as_mut_ptr().cast::<std::os::raw::c_char>(),
                out.len(),
                &mut written,
            );
            let mut encoded = Vec::new();
            if result == ffi::GHOSTTY_OUT_OF_SPACE && written > out.len() {
                let mut dynamic = vec![0u8; written];
                result = ffi::ghostty_key_encoder_encode(
                    encoder,
                    event,
                    dynamic.as_mut_ptr().cast::<std::os::raw::c_char>(),
                    dynamic.len(),
                    &mut written,
                );
                if result == ffi::GHOSTTY_SUCCESS && written <= dynamic.len() {
                    dynamic.truncate(written);
                    encoded = dynamic;
                }
            } else if result == ffi::GHOSTTY_SUCCESS && written <= out.len() {
                encoded.extend_from_slice(&out[..written]);
            }
            ffi::ghostty_key_event_free(event);
            ffi::ghostty_key_encoder_free(encoder);
            encoded
        }
    }

    pub fn cursor_visible(&self) -> bool {
        let mut visible = false;
        let result = unsafe {
            ffi::ghostty_terminal_get(
                self.handle,
                ffi::GHOSTTY_TERMINAL_DATA_CURSOR_VISIBLE,
                (&mut visible as *mut bool).cast::<c_void>(),
            )
        };
        result == ffi::GHOSTTY_SUCCESS && visible
    }

    pub fn scrollback_rows(&self) -> usize {
        let mut rows: usize = 0;
        let result = unsafe {
            ffi::ghostty_terminal_get(
                self.handle,
                ffi::GHOSTTY_TERMINAL_DATA_SCROLLBACK_ROWS,
                (&mut rows as *mut usize).cast::<c_void>(),
            )
        };
        if result == ffi::GHOSTTY_SUCCESS {
            rows
        } else {
            0
        }
    }

    /// Scroll the viewport by `delta_lines`; positive moves into older scrollback.
    pub fn scroll_viewport(&mut self, delta_lines: i32) {
        if delta_lines == 0 {
            return;
        }
        let delta = -(delta_lines as isize);
        let behavior = ffi::GhosttyTerminalScrollViewport {
            tag: ffi::GHOSTTY_SCROLL_VIEWPORT_DELTA,
            value: ffi::GhosttyTerminalScrollViewportValue { delta },
        };
        unsafe { ffi::ghostty_terminal_scroll_viewport(self.handle, behavior) };
    }

    /// Return the viewport to the active area (bottom).
    pub fn scroll_to_bottom(&mut self) {
        let behavior = ffi::GhosttyTerminalScrollViewport {
            tag: ffi::GHOSTTY_SCROLL_VIEWPORT_BOTTOM,
            value: ffi::GhosttyTerminalScrollViewportValue { delta: 0 },
        };
        unsafe { ffi::ghostty_terminal_scroll_viewport(self.handle, behavior) };
    }

    /// Snapshot visible cells, cursor, scrollbar and Kitty graphics.
    pub fn snapshot(&mut self) -> Result<Snapshot, InitError> {
        let mut snapshot = Snapshot::empty();
        self.snapshot_into(&mut snapshot)?;
        Ok(snapshot)
    }

    /// Fill `out` with a fresh snapshot, reusing its cell buffers and string storage.
    pub fn snapshot_into(&mut self, out: &mut Snapshot) -> Result<(), InitError> {
        let mut state: ffi::GhosttyRenderState = std::ptr::null_mut();
        let result = unsafe { ffi::ghostty_render_state_new(std::ptr::null(), &mut state) };
        if result != ffi::GHOSTTY_SUCCESS || state.is_null() {
            return Err(InitError::new(format!(
                "ghostty_render_state_new failed with code {result}"
            )));
        }
        let result = self.snapshot_with_state_into(state, out);
        unsafe { ffi::ghostty_render_state_free(state) };
        result
    }

    fn snapshot_with_state_into(
        &mut self,
        state: ffi::GhosttyRenderState,
        out: &mut Snapshot,
    ) -> Result<(), InitError> {
        check_result(
            unsafe { ffi::ghostty_render_state_update(state, self.handle) },
            "ghostty_render_state_update",
        )?;

        let mut cols = self.cols;
        let mut rows = self.rows;
        self.render_get(state, ffi::GHOSTTY_RENDER_STATE_DATA_COLS, &mut cols)?;
        self.render_get(state, ffi::GHOSTTY_RENDER_STATE_DATA_ROWS, &mut rows)?;

        let mut cursor_info: ffi::GhosttyRenderStateCursor = unsafe { std::mem::zeroed() };
        cursor_info.size = size_of::<ffi::GhosttyRenderStateCursor>();
        let cursor_ok = unsafe {
            ffi::ghostty_render_state_get(
                state,
                ffi::GHOSTTY_RENDER_STATE_DATA_CURSOR,
                (&mut cursor_info as *mut ffi::GhosttyRenderStateCursor).cast::<c_void>(),
            )
        } == ffi::GHOSTTY_SUCCESS;
        let cursor = if cursor_ok && cursor_info.visible && cursor_info.viewport_has_value {
            SnapshotCursor {
                visible: true,
                row: cursor_info.viewport_y,
                col: cursor_info.viewport_x,
                shape: match cursor_info.visual_style {
                    ffi::GHOSTTY_RENDER_STATE_CURSOR_VISUAL_STYLE_BAR => CursorShape::Bar,
                    ffi::GHOSTTY_RENDER_STATE_CURSOR_VISUAL_STYLE_UNDERLINE => {
                        CursorShape::Underline
                    }
                    _ => CursorShape::Block,
                },
            }
        } else {
            SnapshotCursor {
                visible: false,
                row: 0,
                col: 0,
                shape: CursorShape::Block,
            }
        };

        self.read_cells_into(state, cols, rows, &mut out.cells, &mut out.row_wrap)?;
        let mut scrollbar = ffi::GhosttyTerminalScrollbar {
            total: 0,
            offset: 0,
            len: 0,
        };
        let has_scrollbar = self.terminal_get(ffi::GHOSTTY_TERMINAL_DATA_SCROLLBAR, &mut scrollbar);
        let scrollback_rows = self.scrollback_rows();
        let total_rows = if has_scrollbar && scrollbar.total > 0 {
            scrollbar.total as usize
        } else {
            scrollback_rows + rows as usize
        };
        let scrollbar_offset = if has_scrollbar {
            scrollbar.offset as usize
        } else {
            scrollback_rows
        };

        let (images, placements) = self.read_graphics(state, scrollbar_offset as i64)?;

        out.cols = cols;
        out.rows = rows;
        out.cursor = cursor;
        out.scrollback_rows = scrollback_rows;
        out.total_rows = total_rows;
        out.scrollbar_offset = scrollbar_offset;
        out.images = images;
        out.placements = placements;
        Ok(())
    }

    fn read_cells_into(
        &self,
        state: ffi::GhosttyRenderState,
        cols: u16,
        rows: u16,
        cells: &mut Vec<SnapshotCell>,
        row_wrap: &mut Vec<bool>,
    ) -> Result<(), InitError> {
        row_wrap.clear();
        row_wrap.resize(rows as usize, false);
        let count = cols as usize * rows as usize;
        if cells.len() != count {
            cells.clear();
            cells.reserve(count);
            cells.resize_with(count, || SnapshotCell {
                text: String::new(),
                width: 1,
                fg: Color::Default,
                bg: Color::Default,
                attrs: 0,
            });
        }
        for cell in cells.iter_mut() {
            cell.text.clear();
            cell.width = 1;
            cell.fg = Color::Default;
            cell.bg = Color::Default;
            cell.attrs = 0;
        }

        let mut row_iter: ffi::GhosttyRenderStateRowIterator = std::ptr::null_mut();
        check_result(
            unsafe { ffi::ghostty_render_state_row_iterator_new(std::ptr::null(), &mut row_iter) },
            "ghostty_render_state_row_iterator_new",
        )?;
        let mut cells_iter: ffi::GhosttyRenderStateRowCells = std::ptr::null_mut();
        let cells_new =
            unsafe { ffi::ghostty_render_state_row_cells_new(std::ptr::null(), &mut cells_iter) };
        if cells_new != ffi::GHOSTTY_SUCCESS {
            unsafe { ffi::ghostty_render_state_row_iterator_free(row_iter) };
            return Err(InitError::new(format!(
                "ghostty_render_state_row_cells_new failed with code {cells_new}"
            )));
        }

        let result = (|| -> Result<(), InitError> {
            check_result(
                unsafe {
                    ffi::ghostty_render_state_get(
                        state,
                        ffi::GHOSTTY_RENDER_STATE_DATA_ROW_ITERATOR,
                        (&mut row_iter as *mut ffi::GhosttyRenderStateRowIterator).cast::<c_void>(),
                    )
                },
                "ghostty_render_state_get row iterator",
            )?;

            while unsafe { ffi::ghostty_render_state_row_iterator_next(row_iter) } {
                let mut viewport_y: i32 = 0;
                let y_result = unsafe {
                    ffi::ghostty_render_state_row_get(
                        row_iter,
                        ffi::GHOSTTY_RENDER_STATE_ROW_DATA_VIEWPORT_Y,
                        (&mut viewport_y as *mut i32).cast::<c_void>(),
                    )
                };
                if y_result != ffi::GHOSTTY_SUCCESS
                    || viewport_y < 0
                    || viewport_y >= i32::from(rows)
                {
                    continue;
                }
                let mut raw_row: ffi::GhosttyRow = 0;
                let raw_result = unsafe {
                    ffi::ghostty_render_state_row_get(
                        row_iter,
                        ffi::GHOSTTY_RENDER_STATE_ROW_DATA_RAW,
                        (&mut raw_row as *mut ffi::GhosttyRow).cast::<c_void>(),
                    )
                };
                let mut wrap = false;
                if raw_result == ffi::GHOSTTY_SUCCESS
                    && unsafe {
                        ffi::ghostty_row_get(
                            raw_row,
                            ffi::GHOSTTY_ROW_DATA_WRAP,
                            (&mut wrap as *mut bool).cast::<c_void>(),
                        )
                    } == ffi::GHOSTTY_SUCCESS
                {
                    row_wrap[viewport_y as usize] = wrap;
                }
                let row_base = viewport_y as usize * cols as usize;
                let cells_result = unsafe {
                    ffi::ghostty_render_state_row_get(
                        row_iter,
                        ffi::GHOSTTY_RENDER_STATE_ROW_DATA_CELLS,
                        (&mut cells_iter as *mut ffi::GhosttyRenderStateRowCells).cast::<c_void>(),
                    )
                };
                if cells_result != ffi::GHOSTTY_SUCCESS {
                    continue;
                }
                let mut col = 0usize;
                while unsafe { ffi::ghostty_render_state_row_cells_next(cells_iter) } {
                    if col >= cols as usize {
                        col += 1;
                        continue;
                    }
                    read_cell_into(cells_iter, &mut cells[row_base + col]);
                    col += 1;
                }
            }
            Ok(())
        })();

        unsafe {
            ffi::ghostty_render_state_row_cells_free(cells_iter);
            ffi::ghostty_render_state_row_iterator_free(row_iter);
        }
        result
    }

    fn read_graphics(
        &self,
        state: ffi::GhosttyRenderState,
        scrollbar_offset: i64,
    ) -> Result<(Vec<SnapshotImage>, Vec<SnapshotPlacement>), InitError> {
        let mut image_iter: ffi::GhosttyRenderStateImageIterator = std::ptr::null_mut();
        check_result(
            unsafe {
                ffi::ghostty_render_state_image_iterator_new(std::ptr::null(), &mut image_iter)
            },
            "ghostty_render_state_image_iterator_new",
        )?;
        let result = (|| -> Result<(Vec<SnapshotImage>, Vec<SnapshotPlacement>), InitError> {
            check_result(
                unsafe {
                    ffi::ghostty_render_state_get(
                        state,
                        ffi::GHOSTTY_RENDER_STATE_DATA_IMAGE_ITERATOR,
                        (&mut image_iter as *mut ffi::GhosttyRenderStateImageIterator)
                            .cast::<c_void>(),
                    )
                },
                "ghostty_render_state_get image iterator",
            )?;

            let mut placements = Vec::new();
            let mut images = Vec::new();
            let mut seen = HashSet::new();
            while unsafe { ffi::ghostty_render_state_image_iterator_next(image_iter) } {
                let mut protocol: ffi::GhosttyImageProtocol = 0;
                if !self.image_get(
                    image_iter,
                    ffi::GHOSTTY_RENDER_STATE_IMAGE_DATA_PROTOCOL,
                    &mut protocol,
                ) || protocol != ffi::GHOSTTY_IMAGE_PROTOCOL_KITTY
                {
                    continue;
                }

                let mut image_id: u32 = 0;
                let mut generation: u64 = 0;
                let mut placement_id: u32 = 0;
                let mut layer: ffi::GhosttyRenderStateImageLayer = 0;
                let mut z: i32 = 0;
                let mut col: i32 = 0;
                let mut row: i32 = 0;
                let mut grid_cols: u32 = 0;
                let mut grid_rows: u32 = 0;
                let mut offset_x: u32 = 0;
                let mut offset_y: u32 = 0;
                let mut pixel_width: u32 = 0;
                let mut pixel_height: u32 = 0;
                let mut source_x: u32 = 0;
                let mut source_y: u32 = 0;
                let mut source_width: u32 = 0;
                let mut source_height: u32 = 0;
                let mut kind: ffi::GhosttyRenderStateKittyPlacementKind = 0;

                let ok = self.image_get(
                    image_iter,
                    ffi::GHOSTTY_RENDER_STATE_IMAGE_DATA_IMAGE_ID,
                    &mut image_id,
                ) && self.image_get(
                    image_iter,
                    ffi::GHOSTTY_RENDER_STATE_IMAGE_DATA_IMAGE_GENERATION,
                    &mut generation,
                ) && self.image_get(
                    image_iter,
                    ffi::GHOSTTY_RENDER_STATE_IMAGE_DATA_KITTY_PLACEMENT_ID,
                    &mut placement_id,
                ) && self.image_get(
                    image_iter,
                    ffi::GHOSTTY_RENDER_STATE_IMAGE_DATA_LAYER,
                    &mut layer,
                ) && self.image_get(
                    image_iter,
                    ffi::GHOSTTY_RENDER_STATE_IMAGE_DATA_Z,
                    &mut z,
                ) && self.image_get(
                    image_iter,
                    ffi::GHOSTTY_RENDER_STATE_IMAGE_DATA_VIEWPORT_COL,
                    &mut col,
                ) && self.image_get(
                    image_iter,
                    ffi::GHOSTTY_RENDER_STATE_IMAGE_DATA_VIEWPORT_ROW,
                    &mut row,
                ) && self.image_get(
                    image_iter,
                    ffi::GHOSTTY_RENDER_STATE_IMAGE_DATA_GRID_COLS,
                    &mut grid_cols,
                ) && self.image_get(
                    image_iter,
                    ffi::GHOSTTY_RENDER_STATE_IMAGE_DATA_GRID_ROWS,
                    &mut grid_rows,
                ) && self.image_get(
                    image_iter,
                    ffi::GHOSTTY_RENDER_STATE_IMAGE_DATA_CELL_OFFSET_X,
                    &mut offset_x,
                ) && self.image_get(
                    image_iter,
                    ffi::GHOSTTY_RENDER_STATE_IMAGE_DATA_CELL_OFFSET_Y,
                    &mut offset_y,
                ) && self.image_get(
                    image_iter,
                    ffi::GHOSTTY_RENDER_STATE_IMAGE_DATA_PIXEL_WIDTH,
                    &mut pixel_width,
                ) && self.image_get(
                    image_iter,
                    ffi::GHOSTTY_RENDER_STATE_IMAGE_DATA_PIXEL_HEIGHT,
                    &mut pixel_height,
                ) && self.image_get(
                    image_iter,
                    ffi::GHOSTTY_RENDER_STATE_IMAGE_DATA_SOURCE_X,
                    &mut source_x,
                ) && self.image_get(
                    image_iter,
                    ffi::GHOSTTY_RENDER_STATE_IMAGE_DATA_SOURCE_Y,
                    &mut source_y,
                ) && self.image_get(
                    image_iter,
                    ffi::GHOSTTY_RENDER_STATE_IMAGE_DATA_SOURCE_WIDTH,
                    &mut source_width,
                ) && self.image_get(
                    image_iter,
                    ffi::GHOSTTY_RENDER_STATE_IMAGE_DATA_SOURCE_HEIGHT,
                    &mut source_height,
                ) && self.image_get(
                    image_iter,
                    ffi::GHOSTTY_RENDER_STATE_IMAGE_DATA_KITTY_KIND,
                    &mut kind,
                );
                if !ok {
                    continue;
                }

                placements.push(SnapshotPlacement {
                    image_id,
                    placement_id,
                    viewport_row: row,
                    viewport_col: col,
                    absolute_row: scrollbar_offset + i64::from(row),
                    grid_cols,
                    grid_rows,
                    offset_x_px: offset_x,
                    offset_y_px: offset_y,
                    pixel_width,
                    pixel_height,
                    source_x,
                    source_y,
                    source_width,
                    source_height,
                    z,
                    layer: match layer {
                        ffi::GHOSTTY_RENDER_STATE_IMAGE_LAYER_BELOW_BACKGROUND => {
                            ImageLayer::BelowBackground
                        }
                        ffi::GHOSTTY_RENDER_STATE_IMAGE_LAYER_BELOW_TEXT => ImageLayer::BelowText,
                        _ => ImageLayer::AboveText,
                    },
                    kind: if kind == ffi::GHOSTTY_RENDER_STATE_KITTY_PLACEMENT_KIND_VIRTUAL {
                        PlacementKind::Virtual
                    } else if kind == ffi::GHOSTTY_RENDER_STATE_KITTY_PLACEMENT_KIND_RELATIVE {
                        PlacementKind::Relative
                    } else {
                        PlacementKind::Fixed
                    },
                    generation,
                });

                if seen.insert(image_id)
                    && let Some(image) = self.read_kitty_image(image_id, generation)
                {
                    images.push(image);
                }
            }
            Ok((images, placements))
        })();
        unsafe { ffi::ghostty_render_state_image_iterator_free(image_iter) };
        result
    }

    fn read_kitty_image(&self, image_id: u32, generation: u64) -> Option<SnapshotImage> {
        let mut graphics: ffi::GhosttyKittyGraphics = std::ptr::null_mut();
        if !self.terminal_get(ffi::GHOSTTY_TERMINAL_DATA_KITTY_GRAPHICS, &mut graphics)
            || graphics.is_null()
        {
            return None;
        }
        let image = unsafe { ffi::ghostty_kitty_graphics_image(graphics, image_id) };
        if image.is_null() {
            return None;
        }
        let mut width: u32 = 0;
        let mut height: u32 = 0;
        let mut format: ffi::GhosttyKittyImageFormat = 0;
        let mut data_ptr: *const u8 = std::ptr::null();
        let mut data_len: usize = 0;
        let ok = kitty_image_get(image, ffi::GHOSTTY_KITTY_IMAGE_DATA_WIDTH, &mut width)
            && kitty_image_get(image, ffi::GHOSTTY_KITTY_IMAGE_DATA_HEIGHT, &mut height)
            && kitty_image_get(image, ffi::GHOSTTY_KITTY_IMAGE_DATA_FORMAT, &mut format)
            && kitty_image_get(image, ffi::GHOSTTY_KITTY_IMAGE_DATA_DATA_PTR, &mut data_ptr)
            && kitty_image_get(image, ffi::GHOSTTY_KITTY_IMAGE_DATA_DATA_LEN, &mut data_len);
        if !ok || data_ptr.is_null() || data_len == 0 {
            return None;
        }
        let raw = unsafe { std::slice::from_raw_parts(data_ptr, data_len) };
        let rgba = convert_to_rgba(raw, width, height, format)?;
        Some(SnapshotImage {
            id: image_id,
            generation,
            width_px: width,
            height_px: height,
            rgba,
        })
    }

    fn terminal_get<T>(&self, data: ffi::GhosttyTerminalData, out: &mut T) -> bool {
        unsafe {
            ffi::ghostty_terminal_get(self.handle, data, (out as *mut T).cast::<c_void>())
                == ffi::GHOSTTY_SUCCESS
        }
    }

    fn render_get<T>(
        &self,
        state: ffi::GhosttyRenderState,
        data: ffi::GhosttyRenderStateData,
        out: &mut T,
    ) -> Result<(), InitError> {
        check_result(
            unsafe { ffi::ghostty_render_state_get(state, data, (out as *mut T).cast::<c_void>()) },
            "ghostty_render_state_get",
        )
    }

    fn image_get<T>(
        &self,
        iterator: ffi::GhosttyRenderStateImageIterator,
        data: ffi::GhosttyRenderStateImageData,
        out: &mut T,
    ) -> bool {
        unsafe {
            ffi::ghostty_render_state_image_get(iterator, data, (out as *mut T).cast::<c_void>())
                == ffi::GHOSTTY_SUCCESS
        }
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        unsafe {
            ffi::ghostty_terminal_free(self.handle);
            drop(Box::from_raw(self.sink));
        }
    }
}

fn check_result(result: ffi::GhosttyResult, what: &str) -> Result<(), InitError> {
    if result == ffi::GHOSTTY_SUCCESS {
        Ok(())
    } else {
        Err(InitError::new(format!("{what} failed with code {result}")))
    }
}

fn kitty_image_get<T>(
    image: ffi::GhosttyKittyGraphicsImage,
    data: ffi::GhosttyKittyGraphicsImageData,
    out: &mut T,
) -> bool {
    unsafe {
        ffi::ghostty_kitty_graphics_image_get(image, data, (out as *mut T).cast::<c_void>())
            == ffi::GHOSTTY_SUCCESS
    }
}

fn ensure_png_decoder() {
    static INIT: std::sync::Once = std::sync::Once::new();
    INIT.call_once(|| {
        let callback = decode_png_callback as *const () as *const c_void;
        let _ = unsafe { ffi::ghostty_sys_set(ffi::GHOSTTY_SYS_OPT_DECODE_PNG, callback) };
    });
}

unsafe extern "C" fn decode_png_callback(
    _userdata: *mut c_void,
    allocator: *const ffi::GhosttyAllocator,
    data: *const u8,
    data_len: usize,
    out: *mut ffi::GhosttySysImage,
) -> bool {
    if allocator.is_null() || data.is_null() || out.is_null() || data_len == 0 {
        return false;
    }
    let input = unsafe { std::slice::from_raw_parts(data, data_len) };
    let Some((width, height, rgba)) = decode_png_rgba(input) else {
        return false;
    };
    let pixel_len = rgba.len();
    let pixels = unsafe { ffi::ghostty_alloc(allocator, pixel_len) };
    if pixels.is_null() {
        return false;
    }
    unsafe {
        std::ptr::copy_nonoverlapping(rgba.as_ptr(), pixels, pixel_len);
        (*out).width = width;
        (*out).height = height;
        (*out).data = pixels;
        (*out).data_len = pixel_len;
    }
    true
}

fn decode_png_rgba(input: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(input));
    decoder.set_transformations(
        png::Transformations::EXPAND | png::Transformations::STRIP_16 | png::Transformations::ALPHA,
    );
    let mut reader = decoder.read_info().ok()?;
    let buffer_size = reader.output_buffer_size()?;
    let mut buffer = vec![0u8; buffer_size];
    let info = reader.next_frame(&mut buffer).ok()?;
    if info.bit_depth != png::BitDepth::Eight || info.width == 0 || info.height == 0 {
        return None;
    }
    let pixels = (info.width as usize).checked_mul(info.height as usize)?;
    let raw = &buffer[..info.buffer_size()];
    let rgba = match info.color_type {
        png::ColorType::Rgba => {
            let needed = pixels.checked_mul(4)?;
            if raw.len() < needed {
                return None;
            }
            raw[..needed].to_vec()
        }
        png::ColorType::GrayscaleAlpha => {
            let needed = pixels.checked_mul(2)?;
            if raw.len() < needed {
                return None;
            }
            let mut rgba = Vec::with_capacity(pixels.checked_mul(4)?);
            for index in 0..pixels {
                let offset = index * 2;
                let gray = raw[offset];
                rgba.extend_from_slice(&[gray, gray, gray, raw[offset + 1]]);
            }
            rgba
        }
        _ => return None,
    };
    Some((info.width, info.height, rgba))
}

fn convert_to_rgba(
    raw: &[u8],
    width: u32,
    height: u32,
    format: ffi::GhosttyKittyImageFormat,
) -> Option<Vec<u8>> {
    let pixels = width as usize * height as usize;
    if format == ffi::GHOSTTY_KITTY_IMAGE_FORMAT_RGBA {
        if raw.len() < pixels * 4 {
            return None;
        }
        return Some(raw[..pixels * 4].to_vec());
    }
    if format == ffi::GHOSTTY_KITTY_IMAGE_FORMAT_RGB {
        if raw.len() < pixels * 3 {
            return None;
        }
        let mut out = Vec::with_capacity(pixels * 4);
        for index in 0..pixels {
            let offset = index * 3;
            out.extend_from_slice(&raw[offset..offset + 3]);
            out.push(255);
        }
        return Some(out);
    }
    if format == ffi::GHOSTTY_KITTY_IMAGE_FORMAT_GRAY_ALPHA {
        if raw.len() < pixels * 2 {
            return None;
        }
        let mut out = Vec::with_capacity(pixels * 4);
        for index in 0..pixels {
            let offset = index * 2;
            let gray = raw[offset];
            out.extend_from_slice(&[gray, gray, gray, raw[offset + 1]]);
        }
        return Some(out);
    }
    if format == ffi::GHOSTTY_KITTY_IMAGE_FORMAT_GRAY {
        if raw.len() < pixels {
            return None;
        }
        let mut out = Vec::with_capacity(pixels * 4);
        for &gray in &raw[..pixels] {
            out.extend_from_slice(&[gray, gray, gray, 255]);
        }
        return Some(out);
    }
    None
}

fn read_cell_into(cells: ffi::GhosttyRenderStateRowCells, out: &mut SnapshotCell) {
    out.text.clear();
    out.width = 1;
    out.fg = Color::Default;
    out.bg = Color::Default;
    out.attrs = 0;
    let mut raw: ffi::GhosttyCell = 0;
    let mut style: ffi::GhosttyStyle = unsafe { std::mem::zeroed() };
    style.size = size_of::<ffi::GhosttyStyle>();
    let mut utf8 = [0u8; 64];
    let mut text_buffer = ffi::GhosttyBuffer {
        ptr: utf8.as_mut_ptr(),
        cap: utf8.len(),
        len: 0,
    };
    let keys = [
        ffi::GHOSTTY_RENDER_STATE_ROW_CELLS_DATA_RAW,
        ffi::GHOSTTY_RENDER_STATE_ROW_CELLS_DATA_STYLE,
        ffi::GHOSTTY_RENDER_STATE_ROW_CELLS_DATA_GRAPHEMES_UTF8,
    ];
    let mut values = [
        (&mut raw as *mut ffi::GhosttyCell).cast::<c_void>(),
        (&mut style as *mut ffi::GhosttyStyle).cast::<c_void>(),
        (&mut text_buffer as *mut ffi::GhosttyBuffer).cast::<c_void>(),
    ];
    let mut written = 0usize;
    let result = unsafe {
        ffi::ghostty_render_state_row_cells_get_multi(
            cells,
            keys.len(),
            keys.as_ptr(),
            values.as_mut_ptr(),
            &mut written,
        )
    };
    if result != ffi::GHOSTTY_SUCCESS && written == 0 {
        return;
    }

    let mut wide: ffi::GhosttyCellWide = ffi::GHOSTTY_CELL_WIDE_NARROW;
    let _ = unsafe {
        ffi::ghostty_cell_get(
            raw,
            ffi::GHOSTTY_CELL_DATA_WIDE,
            (&mut wide as *mut ffi::GhosttyCellWide).cast::<c_void>(),
        )
    };

    let mut attrs = 0u16;
    if style.bold {
        attrs |= attrs::BOLD;
    }
    if style.italic {
        attrs |= attrs::ITALIC;
    }
    if style.underline != 0 {
        attrs |= attrs::UNDERLINE;
    }
    if style.inverse {
        attrs |= attrs::REVERSE;
    }
    if style.strikethrough {
        attrs |= attrs::STRIKETHROUGH;
    }
    if style.blink {
        attrs |= attrs::BLINK;
    }
    if style.faint {
        attrs |= attrs::DIM;
    }

    let fg = color_of(style.fg_color);
    let bg = color_of(style.bg_color);
    out.fg = fg;
    out.bg = bg;
    out.attrs = attrs;

    let spacer =
        wide == ffi::GHOSTTY_CELL_WIDE_SPACER_TAIL || wide == ffi::GHOSTTY_CELL_WIDE_SPACER_HEAD;
    if spacer {
        out.width = 0;
        return;
    }

    let width = if wide == ffi::GHOSTTY_CELL_WIDE_WIDE {
        2
    } else {
        1
    };
    out.width = width;

    let mut kitty_placeholder = false;
    if result == ffi::GHOSTTY_SUCCESS {
        let len = text_buffer.len.min(utf8.len());
        if let Ok(text) = std::str::from_utf8(&utf8[..len]) {
            out.text.push_str(text);
        }
        kitty_placeholder = out.text.contains('\u{10EEEE}');
    } else {
        let mut grapheme_len: u32 = 0;
        let _ = unsafe {
            ffi::ghostty_render_state_row_cells_get(
                cells,
                ffi::GHOSTTY_RENDER_STATE_ROW_CELLS_DATA_GRAPHEMES_LEN,
                (&mut grapheme_len as *mut u32).cast::<c_void>(),
            )
        };
        if grapheme_len > 0 {
            let len = grapheme_len as usize;
            let read = |buffer: &mut [u32]| unsafe {
                ffi::ghostty_render_state_row_cells_get(
                    cells,
                    ffi::GHOSTTY_RENDER_STATE_ROW_CELLS_DATA_GRAPHEMES_BUF,
                    buffer.as_mut_ptr().cast::<c_void>(),
                )
            };
            let mut push = |codepoint: u32| {
                if codepoint == 0x10EEEE {
                    kitty_placeholder = true;
                } else if let Some(ch) = char::from_u32(codepoint) {
                    out.text.push(ch);
                }
            };
            if len <= 8 {
                let mut buffer = [0u32; 8];
                if read(&mut buffer[..len]) == ffi::GHOSTTY_SUCCESS {
                    for codepoint in buffer[..len].iter().copied() {
                        push(codepoint);
                    }
                }
            } else {
                let mut buffer = vec![0u32; len];
                if read(&mut buffer) == ffi::GHOSTTY_SUCCESS {
                    for codepoint in buffer {
                        push(codepoint);
                    }
                }
            }
        }
    }
    if kitty_placeholder {
        // Kitty virtual placeholders are drawn by Kitty graphics placements, not as glyphs.
        out.text.clear();
        out.fg = Color::Default;
        out.attrs = 0;
    }
}

fn color_of(color: ffi::GhosttyStyleColor) -> Color {
    if color.tag == ffi::GHOSTTY_STYLE_COLOR_RGB {
        let rgb = unsafe { color.value.rgb };
        Color::Rgb(rgb.r, rgb.g, rgb.b)
    } else if color.tag == ffi::GHOSTTY_STYLE_COLOR_PALETTE {
        Color::Indexed(unsafe { color.value.palette })
    } else {
        Color::Default
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row_text(snapshot: &Snapshot, row: u16) -> String {
        let mut text = String::new();
        for col in 0..snapshot.cols {
            if let Some(cell) = snapshot.cell(row, col)
                && cell.width != 0
            {
                text.push_str(&cell.text);
            }
        }
        text.trim_end().to_string()
    }

    #[test]
    fn reports_the_osc_window_title() {
        let mut terminal = Terminal::new(20, 4).expect("terminal");
        assert_eq!(terminal.title(), "");
        terminal.feed(b"\x1b]2;build logs\x07");
        assert_eq!(terminal.title(), "build logs");
        terminal.feed(b"\x1b]0;zsh\x07");
        assert_eq!(terminal.title(), "zsh");
    }

    #[test]
    fn snapshot_into_reuses_buffers_and_clears_stale_cells() {
        let mut terminal = Terminal::new(5, 2).expect("terminal");
        let mut snapshot = Snapshot::empty();
        terminal.feed(b"abcde");
        terminal.snapshot_into(&mut snapshot).expect("snapshot");
        assert_eq!(row_text(&snapshot, 0), "abcde");
        assert_eq!(snapshot.cells.len(), 10);
        terminal.feed(b"\x1b[2J\x1b[Hxy");
        terminal.snapshot_into(&mut snapshot).expect("snapshot");
        assert_eq!(row_text(&snapshot, 0), "xy");
        assert_eq!(row_text(&snapshot, 1), "");
        assert_eq!(snapshot.cells.len(), 10);
    }

    #[test]
    fn creates_terminal_and_reports_dimensions() {
        let terminal = Terminal::new(12, 4).expect("terminal");
        assert_eq!(terminal.cols(), 12);
        assert_eq!(terminal.rows(), 4);
        assert!(!terminal.bracketed_paste());
        assert!(!terminal.application_cursor_keys());
        match Terminal::new(0, 4) {
            Ok(_) => panic!("zero-sized terminal must fail"),
            Err(err) => assert!(err.to_string().starts_with("libghostty init failed: ")),
        }
    }

    #[test]
    fn feeds_text_and_snapshots_cells_and_cursor() {
        let mut terminal = Terminal::new(20, 5).expect("terminal");
        terminal.feed(b"hello\r\nworld");
        let snapshot = terminal.snapshot().expect("snapshot");
        assert_eq!(snapshot.cols, 20);
        assert_eq!(snapshot.rows, 5);
        assert_eq!(snapshot.cells.len(), 100);
        assert_eq!(row_text(&snapshot, 0), "hello");
        assert_eq!(row_text(&snapshot, 1), "world");
        assert_eq!(snapshot.cell(0, 0).unwrap().text, "h");
        assert_eq!(snapshot.cell(0, 0).unwrap().width, 1);
        assert!(snapshot.cursor.visible);
        assert_eq!(snapshot.cursor.row, 1);
        assert_eq!(snapshot.cursor.col, 5);
        assert_eq!(snapshot.cursor.shape, CursorShape::Block);
    }

    #[test]
    fn snapshots_styles_and_wide_cells() {
        let mut terminal = Terminal::new(20, 3).expect("terminal");
        terminal.feed(b"\x1b[1;31mA\x1b[0m \xf0\x9f\x98\x80");
        let snapshot = terminal.snapshot().expect("snapshot");
        let styled = snapshot.cell(0, 0).unwrap();
        assert_eq!(styled.text, "A");
        assert_eq!(styled.fg, Color::Indexed(1));
        assert_eq!(styled.attrs & attrs::BOLD, attrs::BOLD);
        let wide = snapshot.cell(0, 2).unwrap();
        assert_eq!(wide.text, "\u{1f600}");
        assert_eq!(wide.width, 2);
        let spacer = snapshot.cell(0, 3).unwrap();
        assert_eq!(spacer.width, 0);
        assert_eq!(spacer.text, "");
        let cleared = terminal.snapshot();
        assert!(cleared.is_ok());
    }

    #[test]
    fn resizes_terminal_and_preserves_content() {
        let mut terminal = Terminal::new(10, 3).expect("terminal");
        terminal.resize(10, 3, 8, 16).expect("resize px");
        terminal.feed(b"abcdef");
        terminal.resize(30, 8, 8, 16).expect("grow");
        assert_eq!(terminal.cols(), 30);
        assert_eq!(terminal.rows(), 8);
        let snapshot = terminal.snapshot().expect("snapshot");
        assert_eq!(snapshot.cols, 30);
        assert_eq!(snapshot.rows, 8);
        assert_eq!(row_text(&snapshot, 0), "abcdef");
        terminal.resize(4, 3, 8, 16).expect("shrink");
        let snapshot = terminal.snapshot().expect("snapshot after shrink");
        assert_eq!(snapshot.cols, 4);
        assert_eq!(snapshot.rows, 3);
        assert!(terminal.resize(0, 3, 8, 16).is_err());
    }

    #[test]
    fn reports_bracketed_paste_and_application_cursor_modes() {
        let mut terminal = Terminal::new(10, 3).expect("terminal");
        assert!(!terminal.bracketed_paste());
        terminal.feed(b"\x1b[?2004h");
        assert!(terminal.bracketed_paste());
        terminal.feed(b"\x1b[?2004l");
        assert!(!terminal.bracketed_paste());

        assert!(!terminal.application_cursor_keys());
        terminal.feed(b"\x1b[?1h");
        assert!(terminal.application_cursor_keys());
        terminal.feed(b"\x1b[?1l");
        assert!(!terminal.application_cursor_keys());
    }

    #[test]
    fn tracks_scrollback_and_viewport_scrolling() {
        let mut terminal = Terminal::new(10, 3).expect("terminal");
        terminal.resize(10, 3, 8, 16).expect("resize");
        terminal.feed(b"\x1b[?2004l");
        for index in 0..10 {
            terminal.feed(format!("line{index}\r\n").as_bytes());
        }
        let snapshot = terminal.snapshot().expect("snapshot");
        assert!(snapshot.scrollback_rows >= 8);
        assert_eq!(
            snapshot.total_rows,
            snapshot.scrollback_rows + snapshot.rows as usize
        );
        assert_eq!(snapshot.scrollbar_offset, snapshot.scrollback_rows);
        assert_eq!(row_text(&snapshot, 1), "line9");

        terminal.scroll_viewport(2);
        let scrolled = terminal.snapshot().expect("scrolled snapshot");
        assert!(scrolled.scrollbar_offset < snapshot.scrollbar_offset);
        assert_eq!(scrolled.scrollbar_offset + 2, snapshot.scrollbar_offset);
        terminal.scroll_to_bottom();
        let bottom = terminal.snapshot().expect("bottom snapshot");
        assert_eq!(bottom.scrollbar_offset, snapshot.scrollbar_offset);
    }

    #[test]
    fn reports_cell_size_for_xtwinops_queries() {
        let mut terminal = Terminal::new(10, 5).expect("terminal");
        terminal.resize(10, 5, 10, 22).expect("resize");
        terminal.feed(b"\x1b[16t");
        assert_eq!(terminal.take_responses(), b"\x1b[6;22;10t");
        terminal.feed(b"\x1b[14t");
        assert_eq!(terminal.take_responses(), b"\x1b[4;110;100t");
        terminal.feed(b"\x1b[18t");
        assert_eq!(terminal.take_responses(), b"\x1b[8;5;10t");
    }

    #[test]
    fn observes_kitty_virtual_placeholders_without_rendering_placeholder_glyphs() {
        let mut terminal = Terminal::new(10, 5).expect("terminal");
        terminal.resize(10, 5, 10, 10).expect("resize");
        terminal.feed(b"\x1b_Ga=T,t=d,f=24,i=1,p=1,s=1,v=2,U=1,c=2,r=1,q=2;////////\x1b\\");
        terminal.feed("\x1b[2;4H\x1b[38;5;1;58;5;1m\u{10EEEE}\u{10EEEE}".as_bytes());
        let snapshot = terminal.snapshot().expect("snapshot");
        assert_eq!(snapshot.images.len(), 1);
        assert_eq!(snapshot.placements.len(), 1);
        let placement = &snapshot.placements[0];
        assert_eq!(placement.kind, PlacementKind::Virtual);
        assert_eq!(placement.image_id, 1);
        assert_eq!(placement.placement_id, 1);
        assert_eq!(placement.viewport_col, 3);
        assert_eq!(placement.viewport_row, 1);
        assert_eq!(placement.grid_cols, 2);
        assert_eq!(placement.grid_rows, 1);
        assert!(placement.pixel_width > 0);
        assert!(placement.pixel_height > 0);
        assert!(placement.source_width > 0);
        assert!(placement.source_height > 0);
        assert_eq!(snapshot.cell(1, 3).expect("cell").text, "");
        assert_eq!(snapshot.cell(1, 4).expect("cell").text, "");
    }

    #[test]
    fn observes_omp_style_upload_then_placeholder_placement() {
        let mut terminal = Terminal::new(16, 6).expect("terminal");
        terminal.resize(16, 6, 10, 20).expect("resize");
        // omp uploads PNG bytes with a=t, then places the image with a separate
        // unicode-placeholder virtual placement (a=p,U=1,i=,p=,c=,r=) and writes
        // cells carrying the image id in fg, placement id in underline color and
        // row/column diacritics after each U+10EEEE placeholder.
        let png = encode_png(2, 2, png::ColorType::Rgba, &[255; 16]);
        let encoded = base64_encode(&png);
        let image_id = 1337u32;
        let placement_id = 2u32;
        terminal.feed(format!("\x1b_Ga=t,f=100,q=2,i={image_id};{encoded}\x1b\\").as_bytes());
        terminal.feed(
            format!("\x1b_Ga=p,U=1,q=2,i={image_id},p={placement_id},c=3,r=2\x1b\\").as_bytes(),
        );
        let diacritics = [773u32, 781, 782];
        for row in 0..2 {
            let mut cells = format!("\x1b[{};3H\x1b[38;2;0;5;57m\x1b[58:2::0:0:2m", 2 + row);
            for col in 0..3 {
                cells.push('\u{10EEEE}');
                cells.push(char::from_u32(diacritics[row]).expect("row diacritic"));
                cells.push(char::from_u32(diacritics[col]).expect("col diacritic"));
            }
            terminal.feed(cells.as_bytes());
        }
        let snapshot = terminal.snapshot().expect("snapshot");
        assert_eq!(snapshot.images.len(), 1);
        assert_eq!(snapshot.images[0].id, image_id);
        assert!(!snapshot.placements.is_empty());
        let mut rows = std::collections::BTreeSet::new();
        for placement in &snapshot.placements {
            assert_eq!(placement.kind, PlacementKind::Virtual);
            assert_eq!(placement.image_id, image_id);
            assert_eq!(placement.placement_id, placement_id);
            assert_eq!(placement.viewport_col, 2);
            assert_eq!(placement.grid_cols, 3);
            assert!(placement.pixel_width > 0 && placement.pixel_height > 0);
            assert!(placement.source_width > 0 && placement.source_height > 0);
            rows.insert(placement.viewport_row);
        }
        assert_eq!(rows.into_iter().collect::<Vec<_>>(), vec![1, 2]);
        assert_eq!(snapshot.cell(1, 2).expect("cell").text, "");
        assert_eq!(snapshot.cell(2, 4).expect("cell").text, "");
    }

    #[test]
    fn observes_kitty_image_and_placement() {
        let mut terminal = Terminal::new(20, 5).expect("terminal");
        terminal.resize(20, 5, 8, 16).expect("resize");
        // 1x1 red RGBA pixel with explicit placement action a=T, id=7.
        terminal.feed(b"\x1b_Ga=T,f=32,s=1,v=1,i=7,q=2;/wAA/w==\x1b\\");
        let snapshot = terminal.snapshot().expect("snapshot");
        assert_eq!(snapshot.images.len(), 1);
        let image = &snapshot.images[0];
        assert_eq!(image.id, 7);
        assert_eq!(image.width_px, 1);
        assert_eq!(image.height_px, 1);
        assert_eq!(image.rgba, vec![255, 0, 0, 255]);
        assert_eq!(snapshot.placements.len(), 1);
        let placement = &snapshot.placements[0];
        assert_eq!(placement.image_id, 7);
        assert_eq!(placement.viewport_col, 0);
        assert_eq!(placement.viewport_row, 0);
        assert_eq!(placement.absolute_row, i64::from(placement.viewport_row));
        assert_eq!(placement.kind, PlacementKind::Fixed);
        assert!(placement.grid_cols >= 1);
        assert!(placement.grid_rows >= 1);
    }

    fn encode_png(width: u32, height: u32, color: png::ColorType, pixels: &[u8]) -> Vec<u8> {
        let mut output = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut output, width, height);
            encoder.set_color(color);
            encoder.set_depth(png::BitDepth::Eight);
            let mut writer = encoder.write_header().expect("png header");
            writer.write_image_data(pixels).expect("png data");
            writer.finish().expect("png finish");
        }
        output
    }

    fn base64_encode(data: &[u8]) -> String {
        const TABLE: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::new();
        for chunk in data.chunks(3) {
            let b0 = chunk[0];
            let b1 = chunk.get(1).copied().unwrap_or(0);
            let b2 = chunk.get(2).copied().unwrap_or(0);
            out.push(TABLE[(b0 >> 2) as usize] as char);
            out.push(TABLE[(((b0 & 0x03) << 4) | (b1 >> 4)) as usize] as char);
            if chunk.len() > 1 {
                out.push(TABLE[(((b1 & 0x0f) << 2) | (b2 >> 6)) as usize] as char);
            } else {
                out.push('=');
            }
            if chunk.len() > 2 {
                out.push(TABLE[(b2 & 0x3f) as usize] as char);
            } else {
                out.push('=');
            }
        }
        out
    }

    fn kitty_png_command(id: u32, png_bytes: &[u8]) -> Vec<u8> {
        let encoded = base64_encode(png_bytes);
        let mut command = format!("\x1b_Ga=T,f=100,i={id},q=2;").into_bytes();
        command.extend_from_slice(encoded.as_bytes());
        command.extend_from_slice(b"\x1b\\");
        command
    }

    #[test]
    fn decodes_png_kitty_images_into_rgba_pixels() {
        let mut terminal = Terminal::new(20, 5).expect("terminal");
        terminal.resize(20, 5, 8, 16).expect("resize");
        let png = encode_png(1, 1, png::ColorType::Rgba, &[255, 0, 0, 255]);
        let command = kitty_png_command(42, &png);
        terminal.feed(&command);
        let snapshot = terminal.snapshot().expect("snapshot");
        assert_eq!(
            snapshot.images.len(),
            1,
            "PNG Kitty image should be accepted"
        );
        let image = &snapshot.images[0];
        assert_eq!(image.id, 42);
        assert_eq!(image.width_px, 1);
        assert_eq!(image.height_px, 1);
        assert_eq!(image.rgba, vec![255, 0, 0, 255]);
        assert_eq!(snapshot.placements.len(), 1);
        assert_eq!(snapshot.placements[0].image_id, 42);

        // Grayscale + alpha PNG is expanded to RGBA as well.
        let gray_png = encode_png(1, 1, png::ColorType::GrayscaleAlpha, &[128, 200]);
        let gray_command = kitty_png_command(43, &gray_png);
        terminal.feed(&gray_command);
        let snapshot = terminal.snapshot().expect("snapshot gray");
        let gray = snapshot
            .images
            .iter()
            .find(|image| image.id == 43)
            .expect("grayscale image accepted");
        assert_eq!(gray.rgba, vec![128, 128, 128, 200]);
    }

    #[test]
    fn rejects_malformed_png_kitty_images() {
        let mut terminal = Terminal::new(20, 5).expect("terminal");
        terminal.resize(20, 5, 8, 16).expect("resize");
        terminal.feed(b"\x1b_Ga=T,f=100,i=9,q=2;bm90LWEtcG5n\x1b\\");
        let snapshot = terminal.snapshot().expect("snapshot");
        assert!(snapshot.images.is_empty(), "malformed PNG must be rejected");
        assert!(snapshot.placements.is_empty());
        // A second terminal malformed PNG also returns without crashing.
        let mut other = Terminal::new(10, 3).expect("other");
        other.feed(b"\x1b_Ga=T,f=100,i=9,q=2;AAAA\x1b\\");
        let snapshot = other.snapshot().expect("snapshot other");
        assert!(snapshot.images.is_empty());
    }

    #[test]
    fn key_encoding_follows_terminal_keyboard_modes() {
        let mut terminal = Terminal::new(10, 3).expect("terminal");
        assert_eq!(
            terminal.encode_key(Key::Enter, KeyMods::default(), b"", 0),
            b"\r"
        );
        assert_eq!(
            terminal.encode_key(
                Key::Enter,
                KeyMods {
                    shift: true,
                    ..KeyMods::default()
                },
                b"",
                0,
            ),
            b"\x1b[27;2;13~"
        );
        assert_eq!(
            terminal.encode_key(
                Key::Char(b'c'),
                KeyMods {
                    ctrl: true,
                    ..KeyMods::default()
                },
                b"c",
                u32::from(b'c'),
            ),
            vec![0x03]
        );

        // Kitty keyboard protocol push enables CSI u encoding until popped.
        terminal.feed(b"\x1b[>1u");
        assert_eq!(
            terminal.encode_key(
                Key::Enter,
                KeyMods {
                    shift: true,
                    ..KeyMods::default()
                },
                b"",
                0,
            ),
            b"\x1b[13;2u"
        );
        assert_eq!(
            terminal.encode_key(Key::Enter, KeyMods::default(), b"", 0),
            b"\r"
        );
        terminal.feed(b"\x1b[<u");
        assert_eq!(
            terminal.encode_key(
                Key::Enter,
                KeyMods {
                    shift: true,
                    ..KeyMods::default()
                },
                b"",
                0,
            ),
            b"\x1b[27;2;13~"
        );

        // xterm modifyOtherKeys=2 disambiguates modified backspace.
        terminal.feed(b"\x1b[>4;2m");
        assert_eq!(
            terminal.encode_key(
                Key::Backspace,
                KeyMods {
                    shift: true,
                    ..KeyMods::default()
                },
                b"",
                0,
            ),
            b"\x1b[27;2;127~"
        );
    }

    #[test]
    fn takes_terminal_responses() {
        let mut terminal = Terminal::new(10, 3).expect("terminal");
        terminal.feed(b"\x1b[c");
        let responses = terminal.take_responses();
        assert!(!responses.is_empty());
        assert!(terminal.take_responses().is_empty());
    }
}
