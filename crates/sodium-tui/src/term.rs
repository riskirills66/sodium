//! Host terminal modes: raw mode, alternate screen, bracketed paste and restore guard (R13).

use std::io::{self, Write};

/// Enter the alternate screen, hide the host cursor, enable bracketed paste and push the
/// Kitty keyboard protocol's disambiguate flag so modified Enter/Tab/Escape chords reach us.
pub const ENTER_SEQUENCE: &[u8] = b"\x1b[?1049h\x1b[?25l\x1b[?2004h\x1b[>1u";
/// Pop the Kitty keyboard flags, disable bracketed paste, show the host cursor and leave the
/// alternate screen (flags pop before leaving so the alt-screen stack is the one restored).
pub const LEAVE_SEQUENCE: &[u8] = b"\x1b[<u\x1b[?2004l\x1b[?25h\x1b[?1049l";

/// A character-cell terminal size.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Size {
    pub cols: u16,
    pub rows: u16,
}

impl Default for Size {
    fn default() -> Self {
        Self { cols: 80, rows: 24 }
    }
}

/// Owns the host terminal while the TUI is active and restores it on drop.
pub struct TermGuard<W: Write> {
    out: W,
    raw: Option<RawState>,
    restored: bool,
}

impl<W: Write> TermGuard<W> {
    /// Put the host terminal into raw mode and switch to the alternate screen.
    pub fn enter(mut out: W) -> io::Result<Self> {
        let raw = enable_raw()?;
        if let Err(error) = out.write_all(ENTER_SEQUENCE).and_then(|_| out.flush()) {
            if let Some(raw) = raw {
                restore_raw(raw);
            }
            return Err(error);
        }
        Ok(Self {
            out,
            raw,
            restored: false,
        })
    }

    /// A guard with no host mode changes, used by tests with a fake writer.
    pub fn passive(out: W) -> Self {
        Self {
            out,
            raw: None,
            restored: false,
        }
    }

    pub fn write_all(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.out.write_all(bytes)?;
        self.out.flush()
    }

    pub fn writer(&self) -> &W {
        &self.out
    }

    /// Restore modes and cursor exactly once. Safe to call explicitly before printing an error.
    pub fn restore(&mut self) -> io::Result<()> {
        if self.restored {
            return Ok(());
        }
        self.restored = true;
        let written = self
            .out
            .write_all(LEAVE_SEQUENCE)
            .and_then(|_| self.out.flush());
        if let Some(raw) = self.raw.take() {
            restore_raw(raw);
        }
        written
    }
}

impl<W: Write> Drop for TermGuard<W> {
    fn drop(&mut self) {
        let _ = self.restore();
    }
}

/// Query the host terminal's character grid.
pub fn terminal_size() -> Size {
    let measured = platform_size();
    if let Some((cols, rows)) = measured
        && cols > 0
        && rows > 0
    {
        return Size { cols, rows };
    }
    let cols = std::env::var("COLUMNS")
        .ok()
        .and_then(|value| value.parse::<u16>().ok())
        .filter(|value| *value > 0)
        .unwrap_or(80);
    let rows = std::env::var("LINES")
        .ok()
        .and_then(|value| value.parse::<u16>().ok())
        .filter(|value| *value > 0)
        .unwrap_or(24);
    Size { cols, rows }
}

#[cfg(target_os = "linux")]
mod platform {
    use std::io;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Termios {
        c_iflag: u32,
        c_oflag: u32,
        c_cflag: u32,
        c_lflag: u32,
        c_line: u8,
        c_cc: [u8; 32],
        c_ispeed: u32,
        c_ospeed: u32,
    }

    #[repr(C)]
    struct Winsize {
        ws_row: u16,
        ws_col: u16,
        ws_xpixel: u16,
        ws_ypixel: u16,
    }

    unsafe extern "C" {
        fn tcgetattr(fd: i32, termios: *mut Termios) -> i32;
        fn tcsetattr(fd: i32, actions: i32, termios: *const Termios) -> i32;
        fn ioctl(fd: i32, request: u64, ...) -> i32;
    }

    const ICANON: u32 = 0x0002;
    const ECHO: u32 = 0x0008;
    const ISIG: u32 = 0x0001;
    const IEXTEN: u32 = 0x8000;
    const IXON: u32 = 0x0400;
    const ICRNL: u32 = 0x0100;
    const BRKINT: u32 = 0x0002;
    const INPCK: u32 = 0x0010;
    const ISTRIP: u32 = 0x0020;
    const OPOST: u32 = 0x0001;
    const CS8: u32 = 0x0030;
    const VMIN: usize = 6;
    const VTIME: usize = 5;
    const TCSANOW: i32 = 0;
    const TIOCGWINSZ: u64 = 0x5413;

    pub(super) struct RawState {
        saved: Termios,
    }

    pub(super) fn enable_raw_impl() -> io::Result<RawState> {
        let mut saved = std::mem::MaybeUninit::<Termios>::zeroed();
        // SAFETY: tcgetattr writes one Termios into the pointed buffer.
        if unsafe { tcgetattr(0, saved.as_mut_ptr()) } != 0 {
            return Err(io::Error::last_os_error());
        }
        let saved = unsafe { saved.assume_init() };
        let mut raw = saved;
        raw.c_lflag &= !(ICANON | ECHO | ISIG | IEXTEN);
        raw.c_iflag &= !(IXON | ICRNL | BRKINT | INPCK | ISTRIP);
        raw.c_oflag &= !OPOST;
        raw.c_cflag |= CS8;
        raw.c_cc[VMIN] = 1;
        raw.c_cc[VTIME] = 0;
        // SAFETY: raw is a valid Termios value.
        if unsafe { tcsetattr(0, TCSANOW, &raw) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(RawState { saved })
    }

    pub(super) fn restore_raw_impl(state: RawState) {
        // SAFETY: saved came from tcgetattr on the same fd.
        unsafe {
            tcsetattr(0, TCSANOW, &state.saved);
        }
    }

    pub(super) fn size() -> Option<(u16, u16)> {
        let mut size = Winsize {
            ws_row: 0,
            ws_col: 0,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        // SAFETY: ioctl fills Winsize for TIOCGWINSZ on stdout.
        let result = unsafe { ioctl(1, TIOCGWINSZ, &mut size) };
        if result == 0 {
            Some((size.ws_col, size.ws_row))
        } else {
            None
        }
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use std::io;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Termios {
        c_iflag: u64,
        c_oflag: u64,
        c_cflag: u64,
        c_lflag: u64,
        c_cc: [u8; 20],
        c_ispeed: u64,
        c_ospeed: u64,
    }

    #[repr(C)]
    struct Winsize {
        ws_row: u16,
        ws_col: u16,
        ws_xpixel: u16,
        ws_ypixel: u16,
    }

    unsafe extern "C" {
        fn tcgetattr(fd: i32, termios: *mut Termios) -> i32;
        fn tcsetattr(fd: i32, actions: i32, termios: *const Termios) -> i32;
        fn ioctl(fd: i32, request: u64, ...) -> i32;
    }

    const ICANON: u64 = 0x0100;
    const ECHO: u64 = 0x0008;
    const ISIG: u64 = 0x0080;
    const IEXTEN: u64 = 0x0400;
    const IXON: u64 = 0x0200;
    const ICRNL: u64 = 0x0100;
    const BRKINT: u64 = 0x0002;
    const INPCK: u64 = 0x0010;
    const ISTRIP: u64 = 0x0020;
    const OPOST: u64 = 0x0001;
    const CS8: u64 = 0x0300;
    const VMIN: usize = 16;
    const VTIME: usize = 17;
    const TCSANOW: i32 = 0;
    const TIOCGWINSZ: u64 = 0x4008_7468;

    pub(super) struct RawState {
        saved: Termios,
    }

    pub(super) fn enable_raw_impl() -> io::Result<RawState> {
        let mut saved = std::mem::MaybeUninit::<Termios>::zeroed();
        // SAFETY: tcgetattr writes one Termios into the pointed buffer.
        if unsafe { tcgetattr(0, saved.as_mut_ptr()) } != 0 {
            return Err(io::Error::last_os_error());
        }
        let saved = unsafe { saved.assume_init() };
        let mut raw = saved;
        raw.c_lflag &= !(ICANON | ECHO | ISIG | IEXTEN);
        raw.c_iflag &= !(IXON | ICRNL | BRKINT | INPCK | ISTRIP);
        raw.c_oflag &= !OPOST;
        raw.c_cflag |= CS8;
        raw.c_cc[VMIN] = 1;
        raw.c_cc[VTIME] = 0;
        // SAFETY: raw is a valid Termios value.
        if unsafe { tcsetattr(0, TCSANOW, &raw) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(RawState { saved })
    }

    pub(super) fn restore_raw_impl(state: RawState) {
        // SAFETY: saved came from tcgetattr on the same fd.
        unsafe {
            tcsetattr(0, TCSANOW, &state.saved);
        }
    }

    pub(super) fn size() -> Option<(u16, u16)> {
        let mut size = Winsize {
            ws_row: 0,
            ws_col: 0,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        // SAFETY: ioctl fills Winsize for TIOCGWINSZ on stdout.
        let result = unsafe { ioctl(1, TIOCGWINSZ, &mut size) };
        if result == 0 {
            Some((size.ws_col, size.ws_row))
        } else {
            None
        }
    }
}

#[cfg(all(unix, not(any(target_os = "linux", target_os = "macos"))))]
mod platform {
    use std::io;

    pub(super) struct RawState;

    pub(super) fn enable_raw_impl() -> io::Result<RawState> {
        Ok(RawState)
    }

    pub(super) fn restore_raw_impl(_state: RawState) {}

    pub(super) fn size() -> Option<(u16, u16)> {
        None
    }
}

#[cfg(windows)]
mod platform {
    use std::ffi::c_void;
    use std::io;

    type Handle = *mut c_void;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Coord {
        x: i16,
        y: i16,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct SmallRect {
        left: i16,
        top: i16,
        right: i16,
        bottom: i16,
    }

    #[repr(C)]
    struct ConsoleScreenBufferInfo {
        size: Coord,
        cursor_position: Coord,
        attributes: u16,
        window: SmallRect,
        maximum_window_size: Coord,
    }

    unsafe extern "system" {
        fn GetStdHandle(which: u32) -> Handle;
        fn GetConsoleMode(handle: Handle, mode: *mut u32) -> i32;
        fn SetConsoleMode(handle: Handle, mode: u32) -> i32;
        fn GetConsoleScreenBufferInfo(handle: Handle, info: *mut ConsoleScreenBufferInfo) -> i32;
        fn SetConsoleOutputCP(code: u32) -> i32;
        fn GetConsoleOutputCP() -> u32;
    }

    const STD_INPUT_HANDLE: u32 = (-10i32) as u32;
    const STD_OUTPUT_HANDLE: u32 = (-11i32) as u32;
    const ENABLE_PROCESSED_INPUT: u32 = 0x0001;
    const ENABLE_LINE_INPUT: u32 = 0x0002;
    const ENABLE_ECHO_INPUT: u32 = 0x0004;
    const ENABLE_VIRTUAL_TERMINAL_INPUT: u32 = 0x0200;
    const ENABLE_VIRTUAL_TERMINAL_PROCESSING: u32 = 0x0004;

    pub(super) struct RawState {
        input: Handle,
        input_mode: u32,
        output: Handle,
        output_mode: u32,
        code_page: u32,
    }

    pub(super) fn enable_raw_impl() -> io::Result<RawState> {
        // SAFETY: plain Win32 console calls with valid handle constants.
        unsafe {
            let input = GetStdHandle(STD_INPUT_HANDLE);
            let output = GetStdHandle(STD_OUTPUT_HANDLE);
            let mut input_mode = 0u32;
            let mut output_mode = 0u32;
            if GetConsoleMode(input, &mut input_mode) == 0
                || GetConsoleMode(output, &mut output_mode) == 0
            {
                return Err(io::Error::last_os_error());
            }
            let code_page = GetConsoleOutputCP();
            SetConsoleOutputCP(65001);
            let new_input = (input_mode
                & !(ENABLE_PROCESSED_INPUT | ENABLE_LINE_INPUT | ENABLE_ECHO_INPUT))
                | ENABLE_VIRTUAL_TERMINAL_INPUT;
            let new_output = output_mode | ENABLE_VIRTUAL_TERMINAL_PROCESSING;
            if SetConsoleMode(input, new_input) == 0 || SetConsoleMode(output, new_output) == 0 {
                let error = io::Error::last_os_error();
                SetConsoleMode(input, input_mode);
                SetConsoleMode(output, output_mode);
                SetConsoleOutputCP(code_page);
                return Err(error);
            }
            Ok(RawState {
                input,
                input_mode,
                output,
                output_mode,
                code_page,
            })
        }
    }

    pub(super) fn restore_raw_impl(state: RawState) {
        // SAFETY: handles and modes were saved from this console.
        unsafe {
            SetConsoleMode(state.input, state.input_mode);
            SetConsoleMode(state.output, state.output_mode);
            SetConsoleOutputCP(state.code_page);
        }
    }

    pub(super) fn size() -> Option<(u16, u16)> {
        let mut info = std::mem::MaybeUninit::<ConsoleScreenBufferInfo>::zeroed();
        // SAFETY: GetConsoleScreenBufferInfo initializes the structure on success.
        unsafe {
            let output = GetStdHandle(STD_OUTPUT_HANDLE);
            if GetConsoleScreenBufferInfo(output, info.as_mut_ptr()) == 0 {
                return None;
            }
            let info = info.assume_init();
            let cols = info.window.right - info.window.left + 1;
            let rows = info.window.bottom - info.window.top + 1;
            (cols > 0 && rows > 0).then_some((cols as u16, rows as u16))
        }
    }
}

struct RawState(platform::RawState);

fn enable_raw() -> io::Result<Option<RawState>> {
    platform::enable_raw_impl().map(|state| Some(RawState(state)))
}

fn restore_raw(state: RawState) {
    let RawState(inner) = state;
    platform::restore_raw_impl(inner);
}

fn platform_size() -> Option<(u16, u16)> {
    platform::size()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restore_guard_writes_leave_sequence_on_fake_writer() {
        let mut guard = TermGuard::passive(Vec::new());
        guard.write_all(b"frame").expect("write frame");
        guard.restore().expect("restore");
        assert_eq!(
            guard.writer(),
            b"frame\x1b[<u\x1b[?2004l\x1b[?25h\x1b[?1049l"
        );
        guard.restore().expect("second restore is a no-op");
        assert_eq!(
            guard.writer(),
            b"frame\x1b[<u\x1b[?2004l\x1b[?25h\x1b[?1049l"
        );
    }

    #[test]
    fn drop_restores_on_fake_writer() {
        use std::cell::RefCell;
        use std::rc::Rc;

        struct Shared(Rc<RefCell<Vec<u8>>>);
        impl Write for Shared {
            fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
                self.0.borrow_mut().extend_from_slice(buf);
                Ok(buf.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }

        let bytes = Rc::new(RefCell::new(Vec::new()));
        {
            let mut guard = TermGuard::passive(Shared(bytes.clone()));
            guard.write_all(ENTER_SEQUENCE).expect("enter");
        }
        let text = String::from_utf8(bytes.borrow().clone()).expect("utf8");
        assert!(text.contains("?1049h"));
        assert!(text.contains("?25l"));
        assert!(text.contains("?2004h"));
        assert!(text.contains(">1u"));
        assert!(text.contains("<u"));
        assert!(text.contains("?2004l"));
        assert!(text.contains("?25h"));
        assert!(text.contains("?1049l"));
    }
}
