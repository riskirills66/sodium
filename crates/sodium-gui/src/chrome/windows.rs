//! Minimal Win32 native client: plain window with the standard title bar (or borderless when
//! chrome is disabled), GDI cell rendering, Kitty RGBA compositing clipped per pane, drag
//! selection/copy, drop and clipboard uploads (R15–R18, R21, R23, R31–R33, R40, R64).

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::ffi::c_void;
use std::ops::Range;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use sodium_core::config::{Config, Rgb, TabsPosition};
use sodium_core::copy_mode;
use sodium_core::keymap::{KeyChord, KeyMapper, Keymap, MapperState};
use sodium_core::server::{read_client_message, write_client_message};
use sodium_core::transport::{ClientStream, Listener};
use sodium_proto::{
    Cell, CellMetrics, Color, Command, KeyCode, Message, Mods, MouseAction, MouseButton,
    MouseEvent, MouseTracking, PaneView, Resize, UploadResult, ViewportMetrics, attrs, error_code,
    tabs_position,
};
use tokio::io::{ReadHalf, WriteHalf};
use tokio::sync::mpsc::{Receiver, UnboundedReceiver, UnboundedSender, channel, unbounded_channel};
use tokio::task::JoinHandle;

use crate::chrome::{self, layered_alpha};
use crate::control::{self, ConnectionSpec};
use crate::render::{CellRect, GraphicsState, Grid, Theme, dim_color, resolve_color};
use crate::selection::{self, Selection};
use crate::upload::{self, UploadCandidate};
use crate::{GuiError, KeyAction, handle_key_chord};

type Hwnd = *mut c_void;
type Hinstance = *mut c_void;
type Hdc = *mut c_void;
type Hgdiobj = *mut c_void;
type Hrgn = *mut c_void;
type Hbrush = *mut c_void;
type Hfont = *mut c_void;
type Hdrop = *mut c_void;
type Hglobal = *mut c_void;
type Wparam = usize;
type Lparam = isize;
type Lresult = isize;

const ICON_16: &[u8] = include_bytes!("../../assets/sodium-16.png");
const ICON_24: &[u8] = include_bytes!("../../assets/sodium-24.png");
const ICON_32: &[u8] = include_bytes!("../../assets/sodium-32.png");
const ICON_48: &[u8] = include_bytes!("../../assets/sodium-48.png");
const ICON_256: &[u8] = include_bytes!("../../assets/sodium-256.png");

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Point {
    x: i32,
    y: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct AbcFloat {
    a: f32,
    b: f32,
    c: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Rect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Size {
    cx: i32,
    cy: i32,
}

#[repr(C)]
struct Msg {
    hwnd: Hwnd,
    message: u32,
    wparam: Wparam,
    lparam: Lparam,
    time: u32,
    pt: Point,
}

#[repr(C)]
struct WndClassW {
    style: u32,
    wnd_proc: unsafe extern "system" fn(Hwnd, u32, Wparam, Lparam) -> Lresult,
    class_extra: i32,
    window_extra: i32,
    instance: Hinstance,
    icon: *mut c_void,
    cursor: *mut c_void,
    background: *mut c_void,
    menu_name: *const u16,
    class_name: *const u16,
}

#[repr(C)]
struct PaintStruct {
    hdc: Hdc,
    erase: i32,
    paint: Rect,
    restore: i32,
    inc_update: i32,
    reserved: [u8; 32],
}

#[repr(C)]
struct BitmapInfoHeader {
    size: u32,
    width: i32,
    height: i32,
    planes: u16,
    bit_count: u16,
    compression: u32,
    size_image: u32,
    x_pels_per_meter: i32,
    y_pels_per_meter: i32,
    clr_used: u32,
    clr_important: u32,
}

#[repr(C)]
struct BitmapInfo {
    header: BitmapInfoHeader,
    colors: [u32; 1],
}

#[repr(C)]
struct RgnDataHeader {
    header_size: u32,
    kind: u32,
    count: u32,
    bytes: u32,
    bounds: Rect,
}

const SW_SHOW: i32 = 5;
const CS_HREDRAW: u32 = 0x0002;
const CS_VREDRAW: u32 = 0x0001;
const IDC_ARROW: u32 = 32512;
const WM_DESTROY: u32 = 0x0002;
const WM_SIZE: u32 = 0x0005;
const WM_PAINT: u32 = 0x000F;
const WM_CLOSE: u32 = 0x0010;
const WM_KEYDOWN: u32 = 0x0100;
const WM_CHAR: u32 = 0x0102;
const WM_SYSKEYDOWN: u32 = 0x0104;
const WM_SYSCHAR: u32 = 0x0106;
const WM_APP_UPDATE: u32 = 0x8001;
const WM_MOUSEMOVE: u32 = 0x0200;
const WM_LBUTTONDOWN: u32 = 0x0201;
const WM_LBUTTONUP: u32 = 0x0202;
const WM_RBUTTONDOWN: u32 = 0x0204;
const WM_RBUTTONUP: u32 = 0x0205;
const WM_MBUTTONDOWN: u32 = 0x0207;
const WM_MBUTTONUP: u32 = 0x0208;
const WM_MOUSEWHEEL: u32 = 0x020A;
const WM_DROPFILES: u32 = 0x0233;
const WM_ERASEBKGND: u32 = 0x0014;
const WM_SETICON: u32 = 0x0080;
const ICON_SMALL: Wparam = 0;
const ICON_BIG: Wparam = 1;
const SM_CXICON: i32 = 11;
const SM_CYICON: i32 = 12;
const SM_CXSMICON: i32 = 49;
const SM_CYSMICON: i32 = 50;
const VK_SHIFT: i32 = 0x10;
const VK_CONTROL: i32 = 0x11;
const VK_MENU: i32 = 0x12;
const VK_BACK: i32 = 0x08;
const VK_TAB: i32 = 0x09;
const VK_RETURN: i32 = 0x0D;
const VK_ESCAPE: i32 = 0x1B;
const VK_SPACE: i32 = 0x20;
const VK_PRIOR: i32 = 0x21;
const VK_NEXT: i32 = 0x22;
const VK_END: i32 = 0x23;
const VK_HOME: i32 = 0x24;
const VK_LEFT: i32 = 0x25;
const VK_UP: i32 = 0x26;
const VK_RIGHT: i32 = 0x27;
const VK_DOWN: i32 = 0x28;
const VK_INSERT: i32 = 0x2D;
const VK_DELETE: i32 = 0x2E;
const VK_F1: i32 = 0x70;
const VK_F12: i32 = 0x7B;
const VK_0: i32 = 0x30;
const VK_C: i32 = 0x43;
const VK_V: i32 = 0x56;
const VK_OEM_1: i32 = 0xBA;
const VK_OEM_PLUS: i32 = 0xBB;
const VK_OEM_COMMA: i32 = 0xBC;
const VK_OEM_MINUS: i32 = 0xBD;
const VK_OEM_PERIOD: i32 = 0xBE;
const VK_OEM_2: i32 = 0xBF;
const VK_OEM_3: i32 = 0xC0;
const VK_OEM_4: i32 = 0xDB;
const VK_OEM_5: i32 = 0xDC;
const VK_OEM_6: i32 = 0xDD;
const VK_OEM_7: i32 = 0xDE;
const VK_ADD: i32 = 0x6B;
const VK_SUBTRACT: i32 = 0x6D;
const CF_DIB: u32 = 8;
const CF_UNICODETEXT: u32 = 13;
const CF_HDROP: u32 = 15;
const CF_DIBV5: u32 = 17;
const GMEM_MOVEABLE: u32 = 0x0002;
const TRANSPARENT: i32 = 1;
const DIB_RGB_COLORS: u32 = 0;
const SRCCOPY: u32 = 0x00CC_0020;
const GGI_MARK_NONEXISTING_GLYPH: u32 = 1;
const MB_OK: u32 = 0x0000_0000;
const MB_ICONERROR: u32 = 0x0000_0010;
const LWA_ALPHA: u32 = 0x0000_0002;
const SW_HIDE: i32 = 0;
const FIXED_PITCH: u32 = 0x01;
const FF_MODERN: u32 = 0x30;
const CLEARTYPE_QUALITY: u32 = 5;
const WINDOWS_MONOSPACE_FAMILIES: [&str; 4] =
    ["Cascadia Mono", "Consolas", "Lucida Console", "Courier New"];
const ZOOM_STEP: f64 = 1.0;
const MIN_FONT_SIZE: f64 = 4.0;
const MAX_FONT_SIZE: f64 = 72.0;
const LOGPIXELSY: i32 = 90;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetModuleHandleW(name: *const u16) -> Hinstance;
    fn GlobalAlloc(flags: u32, bytes: usize) -> Hglobal;
    fn GlobalLock(handle: Hglobal) -> *mut c_void;
    fn GlobalUnlock(handle: Hglobal) -> i32;
    fn GlobalFree(handle: Hglobal) -> Hglobal;
    fn GlobalSize(handle: Hglobal) -> usize;
    fn FreeConsole() -> i32;
    fn GetConsoleProcessList(process_list: *mut u32, process_count: u32) -> u32;
}

#[link(name = "user32")]
unsafe extern "system" {
    fn RegisterClassW(class: *const WndClassW) -> u16;
    fn CreateWindowExW(
        ex_style: u32,
        class_name: *const u16,
        window_name: *const u16,
        style: u32,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        parent: Hwnd,
        menu: *mut c_void,
        instance: Hinstance,
        param: *mut c_void,
    ) -> Hwnd;
    fn DefWindowProcW(hwnd: Hwnd, msg: u32, wparam: Wparam, lparam: Lparam) -> Lresult;
    fn ShowWindow(hwnd: Hwnd, cmd: i32) -> i32;
    fn UpdateWindow(hwnd: Hwnd) -> i32;
    fn DestroyWindow(hwnd: Hwnd) -> i32;
    fn PostQuitMessage(code: i32);
    fn GetMessageW(msg: *mut Msg, hwnd: Hwnd, min: u32, max: u32) -> i32;
    fn TranslateMessage(msg: *const Msg) -> i32;
    fn DispatchMessageW(msg: *const Msg) -> Lresult;
    fn PostMessageW(hwnd: Hwnd, message: u32, wparam: Wparam, lparam: Lparam) -> i32;
    fn InvalidateRect(hwnd: Hwnd, rect: *const Rect, erase: i32) -> i32;
    fn BeginPaint(hwnd: Hwnd, paint: *mut PaintStruct) -> Hdc;
    fn EndPaint(hwnd: Hwnd, paint: *const PaintStruct) -> i32;
    fn GetClientRect(hwnd: Hwnd, rect: *mut Rect) -> i32;
    fn ScreenToClient(hwnd: Hwnd, point: *mut Point) -> i32;
    fn GetDC(hwnd: Hwnd) -> Hdc;
    fn ReleaseDC(hwnd: Hwnd, hdc: Hdc) -> i32;
    fn LoadCursorW(instance: Hinstance, name: *const u16) -> *mut c_void;
    fn MessageBoxW(hwnd: Hwnd, text: *const u16, caption: *const u16, kind: u32) -> i32;
    fn GetConsoleWindow() -> Hwnd;
    fn GetKeyState(vk: i32) -> i16;
    fn SetCapture(hwnd: Hwnd) -> Hwnd;
    fn ReleaseCapture() -> i32;
    fn OpenClipboard(hwnd: Hwnd) -> i32;
    fn CloseClipboard() -> i32;
    fn EmptyClipboard() -> i32;
    fn GetClipboardData(format: u32) -> Hglobal;
    fn SetClipboardData(format: u32, memory: Hglobal) -> Hglobal;
    fn IsClipboardFormatAvailable(format: u32) -> i32;
    fn RegisterClipboardFormatW(name: *const u16) -> u32;
    fn SetLayeredWindowAttributes(hwnd: Hwnd, key: u32, alpha: u8, flags: u32) -> i32;
    fn SetWindowLongW(hwnd: Hwnd, index: i32, value: i32) -> i32;
    fn SetWindowPos(hwnd: Hwnd, after: Hwnd, x: i32, y: i32, cx: i32, cy: i32, flags: u32) -> i32;
    fn SetWindowTextW(hwnd: Hwnd, text: *const u16) -> i32;
    fn SendMessageW(hwnd: Hwnd, message: u32, wparam: Wparam, lparam: Lparam) -> Lresult;
    fn GetSystemMetrics(index: i32) -> i32;
    fn CreateIconFromResourceEx(
        bits: *const u8,
        size: u32,
        icon: i32,
        version: u32,
        width: i32,
        height: i32,
        flags: u32,
    ) -> *mut c_void;
    fn SetProcessDPIAware() -> i32;
}

#[link(name = "gdi32")]
unsafe extern "system" {
    fn CreateSolidBrush(color: u32) -> Hbrush;
    fn DeleteObject(object: Hgdiobj) -> i32;
    fn CreateFontW(
        height: i32,
        width: i32,
        escapement: i32,
        orientation: i32,
        weight: i32,
        italic: u32,
        underline: u32,
        strike_out: u32,
        charset: u32,
        out_precision: u32,
        clip_precision: u32,
        quality: u32,
        pitch_and_family: u32,
        face: *const u16,
    ) -> Hfont;
    fn CreateCompatibleDC(hdc: Hdc) -> Hdc;
    fn DeleteDC(hdc: Hdc) -> i32;
    fn GetDeviceCaps(hdc: Hdc, index: i32) -> i32;
    fn GetCharABCWidthsFloatW(hdc: Hdc, first: u32, last: u32, abc: *mut AbcFloat) -> i32;
    fn CreateDIBSection(
        hdc: Hdc,
        info: *const BitmapInfo,
        usage: u32,
        bits: *mut *mut c_void,
        section: *mut c_void,
        offset: u32,
    ) -> Hgdiobj;
    fn GdiFlush() -> i32;
    fn BitBlt(
        dest: Hdc,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        source: Hdc,
        x_src: i32,
        y_src: i32,
        rop: u32,
    ) -> i32;
    fn SelectObject(hdc: Hdc, object: Hgdiobj) -> Hgdiobj;
    fn SetBkMode(hdc: Hdc, mode: i32) -> i32;
    fn SetTextColor(hdc: Hdc, color: u32) -> u32;
    fn TextOutW(hdc: Hdc, x: i32, y: i32, text: *const u16, count: i32) -> i32;
    fn GetGlyphIndicesW(
        hdc: Hdc,
        text: *const u16,
        count: i32,
        glyphs: *mut u16,
        flags: u32,
    ) -> u32;
    fn GetTextFaceW(hdc: Hdc, count: i32, face: *mut u16) -> i32;
    fn GetTextExtentPoint32W(hdc: Hdc, text: *const u16, count: i32, size: *mut Size) -> i32;
    fn FillRect(hdc: Hdc, rect: *const Rect, brush: Hbrush) -> i32;
    fn CreateRectRgn(left: i32, top: i32, right: i32, bottom: i32) -> Hrgn;
    fn GetUpdateRgn(hwnd: Hwnd, rgn: Hrgn, erase: i32) -> i32;
    fn GetRegionData(rgn: Hrgn, count: u32, data: *mut RgnDataHeader) -> u32;
    fn StretchDIBits(
        hdc: Hdc,
        x_dest: i32,
        y_dest: i32,
        w_dest: i32,
        h_dest: i32,
        x_src: i32,
        y_src: i32,
        w_src: i32,
        h_src: i32,
        bits: *const c_void,
        info: *const BitmapInfo,
        usage: u32,
        rop: u32,
    ) -> i32;
}

#[link(name = "shell32")]
unsafe extern "system" {
    fn DragAcceptFiles(hwnd: Hwnd, accept: i32);
    fn DragQueryFileW(hdrop: Hdrop, file: u32, buffer: *mut u16, size: u32) -> u32;
    fn DragFinish(hdrop: Hdrop);
}

#[derive(Debug)]
enum ModelUpdate {
    Message {
        id: u64,
        message: Message,
    },
    Closed {
        id: u64,
        result: Result<(), String>,
    },
    Switched {
        id: u64,
        spec: ConnectionSpec,
        return_mode: bool,
    },
    SwitchFailed {
        return_mode: bool,
        error: String,
    },
}

enum ConnectionCommand {
    Switch {
        spec: ConnectionSpec,
        return_mode: bool,
        reply: Option<tokio::sync::oneshot::Sender<Result<(), String>>>,
    },
    Renamed {
        old: String,
        new: String,
    },
    Config(Box<Config>),
}

struct ConnectionState {
    id: u64,
    spec: ConnectionSpec,
    writer: WriteHalf<ClientStream>,
    reader_task: JoinHandle<()>,
}

impl Drop for ConnectionState {
    fn drop(&mut self) {
        self.reader_task.abort();
    }
}

#[derive(Default)]
struct IpcHandle {
    session: Option<String>,
    task: Option<JoinHandle<()>>,
}

impl Drop for IpcHandle {
    fn drop(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

struct BackBuffer {
    dc: Hdc,
    bitmap: Hgdiobj,
    previous: Hgdiobj,
    width: i32,
    height: i32,
    bits: *mut u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct GlyphKey {
    font: usize,
    fg: u32,
    bg: u32,
    ch: u32,
    width: u16,
}

struct GlyphBitmap {
    width: usize,
    height: usize,
    pixels: Vec<u32>,
}

const GLYPH_CACHE_LIMIT: usize = 4096;
const GLYPH_CACHE_MAX_BYTES: usize = 16 * 1024 * 1024;

#[derive(Clone, Copy)]
struct DibTarget {
    bits: *mut u32,
    width: usize,
    height: usize,
}

impl DibTarget {
    /// Fill a rectangle, clipping to the backbuffer. Safe when a resize paint
    /// still has a grid from the previous client size.
    fn fill_rect(&self, x: usize, y: usize, width: usize, height: usize, color: u32) {
        let x0 = x.min(self.width);
        let y0 = y.min(self.height);
        let x1 = x.saturating_add(width).min(self.width);
        let y1 = y.saturating_add(height).min(self.height);
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        let len = x1 - x0;
        for row in y0..y1 {
            let start = row * self.width + x0;
            // SAFETY: clipped coordinates stay inside the DIB allocation.
            unsafe {
                std::slice::from_raw_parts_mut(self.bits.add(start), len).fill(color);
            }
        }
    }

    /// Copy a glyph bitmap, clipping to the backbuffer. Safe when a resize paint
    /// still has a grid from the previous client size.
    fn copy_glyph(&self, x: usize, y: usize, glyph: &GlyphBitmap) {
        if x >= self.width || y >= self.height || glyph.width == 0 || glyph.height == 0 {
            return;
        }
        let copy_w = glyph.width.min(self.width - x);
        let copy_h = glyph.height.min(self.height - y);
        for row in 0..copy_h {
            let source = &glyph.pixels[row * glyph.width..row * glyph.width + copy_w];
            let start = (y + row) * self.width + x;
            // SAFETY: clipped coordinates stay inside the DIB allocation.
            unsafe {
                std::slice::from_raw_parts_mut(self.bits.add(start), copy_w)
                    .copy_from_slice(source);
            }
        }
    }
}

impl Drop for BackBuffer {
    fn drop(&mut self) {
        // SAFETY: handles were created by CreateCompatibleDC/CreateDIBSection.
        unsafe {
            if !self.previous.is_null() {
                SelectObject(self.dc, self.previous);
            }
            DeleteDC(self.dc);
            DeleteObject(self.bitmap);
        }
    }
}

/// Pointer position as a composed-grid cell plus the pixel offset inside that cell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PointerCell {
    row: u16,
    col: u16,
    offset_x_px: u16,
    offset_y_px: u16,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum PromptKind {
    #[default]
    Command,
    Search,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct Padding {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

impl Padding {
    fn horizontal(self) -> i32 {
        self.left.saturating_add(self.right)
    }

    fn vertical(self) -> i32 {
        self.top.saturating_add(self.bottom)
    }
}

struct WindowState {
    grid: Grid,
    graphics: GraphicsState,
    theme: Theme,
    config: Config,
    keymap: Keymap,
    mapper: KeyMapper,
    remote_ssh: bool,
    current_spec: ConnectionSpec,
    current_id: u64,
    return_stack: Vec<ConnectionSpec>,
    awaiting_switch: bool,
    switch_tx: UnboundedSender<ConnectionCommand>,
    writer_tx: UnboundedSender<(u64, Message)>,
    updates_rx: Receiver<ModelUpdate>,
    selection: Option<Selection>,
    dragging: bool,
    mouse_tracking: MouseTracking,
    pane_layout: Vec<CellRect>,
    pane_views: Vec<PaneView>,
    app_mouse_button: Option<MouseButton>,
    last_mouse_motion: Option<PointerCell>,
    wheel_remainder: i32,
    pending_high_surrogate: Option<u16>,
    cell_w: i32,
    cell_h: i32,
    cell_metrics: CellMetrics,
    font_px: u16,
    fonts: BTreeMap<String, Hfont>,
    glyph_fonts: Vec<Hfont>,
    glyph_cache: HashMap<GlyphKey, GlyphBitmap>,
    glyph_cache_bytes: usize,
    backbuffer: Option<BackBuffer>,
    pending_dialog: Option<String>,
    error: Option<String>,
    should_quit: bool,
    next_upload_id: u32,
    dirty: bool,
    damage_rows: Vec<Option<(u16, u16)>>,
    suppress_char: bool,
    prompt: Option<String>,
    prompt_kind: PromptKind,
    notice: Option<(String, Instant)>,
    window_title: String,
    title_changed: bool,
    copy_mode: bool,
    pending_clipboard: Option<String>,
}

impl WindowState {
    fn new(
        config: Config,
        keymap: Keymap,
        spec: ConnectionSpec,
        writer_tx: UnboundedSender<(u64, Message)>,
        switch_tx: UnboundedSender<ConnectionCommand>,
        updates_rx: Receiver<ModelUpdate>,
    ) -> Self {
        let theme = Theme::from_config(&config);
        let measured = measure_font(&theme).unwrap_or_else(|| fallback_font(&theme));
        let (cw, ch) = measured.cell.pixels();
        let remote_ssh = spec.ssh.is_some();
        Self {
            grid: Grid::default(),
            graphics: GraphicsState::default(),
            theme,
            config,
            keymap,
            mapper: KeyMapper::new(),
            remote_ssh,
            current_spec: spec,
            current_id: 1,
            return_stack: Vec::new(),
            awaiting_switch: false,
            switch_tx,
            writer_tx,
            updates_rx,
            selection: None,
            dragging: false,
            mouse_tracking: MouseTracking::default(),
            pane_layout: Vec::new(),
            pane_views: Vec::new(),
            app_mouse_button: None,
            last_mouse_motion: None,
            wheel_remainder: 0,
            pending_high_surrogate: None,
            cell_w: i32::from(cw).max(1),
            cell_h: i32::from(ch).max(1),
            cell_metrics: measured.cell,
            font_px: measured.font_px,
            fonts: BTreeMap::new(),
            glyph_fonts: vec![std::ptr::null_mut(); 65_536],
            glyph_cache: HashMap::new(),
            glyph_cache_bytes: 0,
            backbuffer: None,
            pending_dialog: None,
            error: None,
            should_quit: false,
            next_upload_id: 1,
            dirty: true,
            damage_rows: Vec::new(),
            suppress_char: false,
            prompt: None,
            prompt_kind: PromptKind::Command,
            notice: None,
            window_title: "sodium".to_string(),
            title_changed: false,
            copy_mode: false,
            pending_clipboard: None,
        }
    }

    fn tab_bar_row(&self) -> Option<u16> {
        if self.grid.rows == 0 {
            return None;
        }
        match self.config.tabs.position {
            TabsPosition::Top => Some(0),
            TabsPosition::Bottom => Some(self.grid.rows - 1),
        }
    }

    fn panes(&self) -> &[CellRect] {
        &self.pane_layout
    }

    fn pane_view(&self, pane: CellRect) -> Option<PaneView> {
        self.pane_views.iter().copied().find(|view| {
            view.row == pane.y
                && view.col == pane.x
                && view.rows == pane.height
                && view.cols == pane.width
        })
    }

    fn pane_top(&self, pane: CellRect) -> Option<usize> {
        self.pane_view(pane).map(|view| view.top as usize)
    }

    fn pane_view_mut(&mut self, pane: CellRect) -> Option<&mut PaneView> {
        self.pane_views.iter_mut().find(|view| {
            view.row == pane.y
                && view.col == pane.x
                && view.rows == pane.height
                && view.cols == pane.width
        })
    }

    fn mouse_pane_rect(&self) -> Option<CellRect> {
        if !self.mouse_tracking.enabled {
            return None;
        }
        Some(CellRect {
            x: self.mouse_tracking.col,
            y: self.mouse_tracking.row,
            width: self.mouse_tracking.cols,
            height: self.mouse_tracking.rows,
        })
    }

    fn mouse_targets_app(&self, row: u16, col: u16) -> bool {
        self.mouse_pane_rect()
            .is_some_and(|pane| pane.contains(col, row))
    }

    fn padding(&self) -> Padding {
        let padding = self.config.chrome.padding;
        Padding {
            left: i32::try_from(padding.left).unwrap_or(0),
            top: i32::try_from(padding.top).unwrap_or(0),
            right: i32::try_from(padding.right).unwrap_or(0),
            bottom: i32::try_from(padding.bottom).unwrap_or(0),
        }
    }

    fn grid_cell(&self, x: i32, y: i32) -> (u16, u16) {
        let padding = self.padding();
        grid_cell_at(x, y, padding.left, padding.top, self.cell_w, self.cell_h)
    }

    fn in_grid(&self, x: i32, y: i32) -> bool {
        let padding = self.padding();
        let width = i32::from(self.grid.cols) * self.cell_w.max(1);
        let height = i32::from(self.grid.rows) * self.cell_h.max(1);
        x >= padding.left
            && y >= padding.top
            && x < padding.left + width
            && y < padding.top + height
            && self.grid.cols > 0
            && self.grid.rows > 0
    }

    fn pointer(&self, x: i32, y: i32) -> PointerCell {
        grid_pointer(
            x,
            y,
            self.padding(),
            self.cell_w,
            self.cell_h,
            self.grid.cols,
            self.grid.rows,
        )
    }

    fn clamp_mouse_position(&self, position: PointerCell) -> PointerCell {
        match self.mouse_pane_rect() {
            Some(pane) => clamp_pointer_to_pane(position, pane, self.cell_w, self.cell_h),
            None => position,
        }
    }

    fn send_mouse(
        &self,
        action: MouseAction,
        button: Option<MouseButton>,
        mods: Mods,
        position: PointerCell,
    ) {
        self.send(Message::Mouse(MouseEvent {
            action,
            button,
            mods,
            row: position.row,
            col: position.col,
            offset_x_px: position.offset_x_px,
            offset_y_px: position.offset_y_px,
        }));
    }

    fn content_rect(&self) -> CellRect {
        if self.grid.cols == 0 || self.grid.rows == 0 {
            return CellRect {
                x: 0,
                y: 0,
                width: 0,
                height: 0,
            };
        }
        let bar = self.tab_bar_row();
        let height = if bar.is_some() {
            self.grid.rows.saturating_sub(1)
        } else {
            self.grid.rows
        };
        let y = if bar == Some(0) { 1 } else { 0 };
        CellRect {
            x: 0,
            y,
            width: self.grid.cols,
            height,
        }
    }

    fn apply_message(&mut self, message: Message) {
        match message {
            Message::Full(full) => {
                if self.grid.apply_full(&full).is_ok() {
                    self.selection = None;
                    self.dirty = true;
                    self.damage_rows.clear();
                }
            }
            Message::Cells(cells) => {
                self.grid.apply_cells(&cells);
                for update in &cells.updates {
                    let width = u16::try_from(update.cells.len()).unwrap_or(u16::MAX);
                    self.mark_cell_damage(update.row, update.col, width);
                }
            }
            Message::Cursor(cursor) => {
                let old = self
                    .grid
                    .cursor
                    .as_ref()
                    .filter(|cursor| cursor.visible)
                    .map(|cursor| (cursor.row, cursor.col));
                if let Some((row, col)) = old {
                    self.mark_cell_damage(row, col, 1);
                }
                self.grid.apply_cursor(&cursor);
                if cursor.visible {
                    self.mark_cell_damage(cursor.row, cursor.col, 1);
                }
            }
            Message::GraphicsImage(image) => {
                if self.graphics.apply_image(&image) {
                    self.dirty = true;
                }
            }
            Message::GraphicsPlace(place) => {
                self.graphics.apply_place(place);
                self.dirty = true;
            }
            Message::GraphicsRemove(remove) => {
                self.graphics.apply_remove(&remove);
                self.dirty = true;
            }
            Message::MouseTracking(tracking) => {
                self.mouse_tracking = tracking;
                self.last_mouse_motion = None;
                if !tracking.enabled {
                    self.app_mouse_button = None;
                }
            }
            Message::PaneLayout { panes } => {
                self.pane_layout = panes
                    .into_iter()
                    .map(|pane| CellRect {
                        x: pane.col,
                        y: pane.row,
                        width: pane.cols,
                        height: pane.rows,
                    })
                    .collect();
            }
            Message::PaneViews { panes } => {
                let old_top = self
                    .selection
                    .and_then(|selection| self.pane_view(selection.pane))
                    .map(|view| view.top);
                self.pane_views = panes;
                if let Some(selection) = self.selection {
                    if let Some(view) = self.pane_view(selection.pane) {
                        if Some(view.top) != old_top {
                            let end_row = selection.pane.y.saturating_add(selection.pane.height);
                            for row in selection.pane.y..end_row {
                                self.mark_cell_damage(row, selection.pane.x, selection.pane.width);
                            }
                        }
                    } else {
                        clear_selection_in(self);
                    }
                }
            }
            Message::CommandResult {
                ok,
                message,
                detach,
            } => {
                if !message.is_empty() {
                    self.notice = Some((message, Instant::now()));
                } else if ok {
                    self.notice = None;
                }
                if detach {
                    if !self.return_stack.is_empty() {
                        self.begin_return();
                    } else {
                        self.should_quit = true;
                    }
                }
                self.dirty = true;
            }
            Message::SessionRenamed { name } => {
                let old = self.current_spec.session.clone();
                if old != name {
                    for previous in &mut self.return_stack {
                        if previous.session == old {
                            previous.session = name.clone();
                        }
                    }
                    self.current_spec.session = name.clone();
                    let _ = self
                        .switch_tx
                        .send(ConnectionCommand::Renamed { old, new: name });
                }
            }
            Message::WindowTitle { title } => {
                let title = if title.is_empty() {
                    "sodium".to_string()
                } else {
                    title
                };
                if self.window_title != title {
                    self.window_title = title;
                    self.title_changed = true;
                }
            }
            Message::CopyMode { active } => {
                self.copy_mode = active;
                if active {
                    self.selection = None;
                    self.dragging = false;
                    self.dirty = true;
                } else if self.prompt_kind == PromptKind::Search {
                    self.prompt = None;
                    self.prompt_kind = PromptKind::Command;
                    self.dirty = true;
                }
            }
            Message::Yanked { text } => {
                self.pending_clipboard = Some(text);
            }
            Message::UploadResult(UploadResult {
                ok: false, message, ..
            }) => {
                self.pending_dialog = Some(upload::upload_failure_text(&message));
            }
            Message::Error(error) => {
                self.error = Some(error.message);
                self.should_quit = true;
            }
            _ => {}
        }
    }

    fn send(&self, message: Message) {
        let _ = self.writer_tx.send((self.current_id, message));
    }

    fn mark_cell_damage(&mut self, row: u16, col: u16, width: u16) {
        if self.grid.rows == 0 || self.grid.cols == 0 {
            self.dirty = true;
            return;
        }
        if row >= self.grid.rows || col >= self.grid.cols {
            return;
        }
        if self.damage_rows.len() != usize::from(self.grid.rows) {
            self.damage_rows.clear();
            self.damage_rows.resize(usize::from(self.grid.rows), None);
        }
        let end = u32::from(col)
            .saturating_add(u32::from(width.max(1)))
            .min(u32::from(self.grid.cols)) as u16;
        if end <= col {
            return;
        }
        let entry = &mut self.damage_rows[usize::from(row)];
        *entry = Some(match *entry {
            Some((start, current_end)) => (start.min(col), current_end.max(end)),
            None => (col, end),
        });
    }

    fn take_damage_rects(&mut self, padding: Padding, cell_w: i32, cell_h: i32) -> Vec<Rect> {
        let rows = usize::from(self.grid.rows).min(self.damage_rows.len());
        let mut rects = Vec::new();
        let mut row = 0usize;
        while row < rows {
            let Some((mut min_col, mut max_col)) = self.damage_rows[row] else {
                row += 1;
                continue;
            };
            let start = row;
            row += 1;
            while row < rows {
                let Some((col_start, col_end)) = self.damage_rows[row] else {
                    break;
                };
                min_col = min_col.min(col_start);
                max_col = max_col.max(col_end);
                row += 1;
            }
            let left = padding.left + i32::from(min_col) * cell_w;
            let top = padding.top + i32::try_from(start).unwrap_or(0) * cell_h;
            let right = padding.left + i32::from(max_col) * cell_w;
            let bottom = padding.top + i32::try_from(row).unwrap_or(0) * cell_h;
            if right > left && bottom > top {
                rects.push(Rect {
                    left,
                    top,
                    right,
                    bottom,
                });
            }
        }
        self.damage_rows.clear();
        rects
    }

    fn begin_return(&mut self) {
        let Some(previous) = self.return_stack.pop() else {
            return;
        };
        self.awaiting_switch = true;
        if self
            .switch_tx
            .send(ConnectionCommand::Switch {
                spec: previous,
                return_mode: true,
                reply: None,
            })
            .is_err()
        {
            self.awaiting_switch = false;
            self.error = Some("connection lost: GUI supervisor stopped".to_string());
            self.should_quit = true;
        }
    }

    fn reset_for_switch(&mut self) {
        self.grid = Grid::default();
        self.graphics = GraphicsState::default();
        self.selection = None;
        self.dragging = false;
        self.mouse_tracking = MouseTracking::default();
        self.pane_layout.clear();
        self.pane_views.clear();
        self.app_mouse_button = None;
        self.last_mouse_motion = None;
        self.wheel_remainder = 0;
        self.pending_high_surrogate = None;
        self.mapper = KeyMapper::new();
        self.pending_dialog = None;
        self.error = None;
        self.should_quit = false;
        self.next_upload_id = 1;
        self.suppress_char = false;
        self.prompt = None;
        self.prompt_kind = PromptKind::Command;
        self.notice = None;
        self.window_title = "sodium".to_string();
        self.title_changed = true;
        self.copy_mode = false;
        self.pending_clipboard = None;
        self.dirty = true;
        self.damage_rows.clear();
    }

    fn overlay_status(&self) -> Option<(u16, Vec<Cell>)> {
        if self.grid.cols == 0 {
            return None;
        }
        let bar_row = self.tab_bar_row()?;
        let cols = usize::from(self.grid.cols);
        let (text, prompt) = if let Some(input) = &self.prompt {
            let prefix = match self.prompt_kind {
                PromptKind::Command => ':',
                PromptKind::Search => '/',
            };
            (format!("{prefix}{input}"), true)
        } else if let Some((notice, at)) = &self.notice
            && at.elapsed() < Duration::from_secs(4)
        {
            (notice.clone(), false)
        } else {
            return None;
        };
        let chars: Vec<char> = text.chars().take(cols).collect();
        let mut cells = vec![
            Cell {
                text: " ".to_string(),
                width: 1,
                fg: Color::Default,
                bg: Color::Default,
                attrs: attrs::REVERSE,
            };
            cols
        ];
        for (index, ch) in chars.iter().enumerate() {
            cells[index].text = ch.to_string();
        }
        if prompt {
            let cursor = chars.len().min(cols.saturating_sub(1));
            cells[cursor].attrs = 0;
            cells[cursor].text = " ".to_string();
        }
        Some((bar_row, cells))
    }

    fn resize_client(&mut self, hwnd: Hwnd) {
        let mut rect = Rect::default();
        // SAFETY: rect is a valid out pointer.
        if unsafe { GetClientRect(hwnd, &mut rect) } == 0 {
            return;
        }
        let padding = self.padding();
        let client_w = (rect.right - rect.left).max(0);
        let client_h = (rect.bottom - rect.top).max(0);
        let usable_w = client_w.saturating_sub(padding.horizontal()).max(1);
        let usable_h = client_h.saturating_sub(padding.vertical()).max(1);
        let (cols, rows) =
            grid_size_for_client(client_w, client_h, padding, self.cell_w, self.cell_h);
        self.send(Message::Resize(Resize {
            cols,
            rows,
            cell_metrics: self.cell_metrics,
            viewport: ViewportMetrics {
                width_px: usable_w as u32,
                height_px: usable_h as u32,
            },
        }));
    }

    fn ensure_backbuffer(&mut self, reference: Hdc, width: i32, height: i32) -> bool {
        if self
            .backbuffer
            .as_ref()
            .is_some_and(|backbuffer| backbuffer.width == width && backbuffer.height == height)
        {
            return true;
        }
        self.backbuffer = None;
        // SAFETY: reference is a valid DC for the paint cycle.
        let dc = unsafe { CreateCompatibleDC(reference) };
        if dc.is_null() {
            return false;
        }
        let info = BitmapInfo {
            header: BitmapInfoHeader {
                size: std::mem::size_of::<BitmapInfoHeader>() as u32,
                width,
                height: -height,
                planes: 1,
                bit_count: 32,
                compression: 0,
                size_image: 0,
                x_pels_per_meter: 0,
                y_pels_per_meter: 0,
                clr_used: 0,
                clr_important: 0,
            },
            colors: [0],
        };
        let mut bits: *mut c_void = std::ptr::null_mut();
        // SAFETY: reference is a valid DC, info is a valid DIB header and bits receives the pixel pointer.
        let bitmap = unsafe {
            CreateDIBSection(
                reference,
                &info,
                DIB_RGB_COLORS,
                &mut bits,
                std::ptr::null_mut(),
                0,
            )
        };
        if bitmap.is_null() || bits.is_null() {
            // SAFETY: dc was created above; bitmap may need deletion.
            unsafe {
                if !bitmap.is_null() {
                    DeleteObject(bitmap);
                }
                DeleteDC(dc);
            }
            return false;
        }
        // SAFETY: dc and bitmap are valid GDI handles.
        let previous = unsafe { SelectObject(dc, bitmap) };
        self.backbuffer = Some(BackBuffer {
            dc,
            bitmap,
            previous,
            width,
            height,
            bits: bits.cast::<u32>(),
        });
        true
    }

    /// Apply a freshly loaded local config; returns (needs resize, new window style).
    fn apply_config(&mut self, config: Config) -> (bool, Option<(bool, f64)>) {
        let keymap = match Keymap::from_config(&config.keys) {
            Ok(keymap) => keymap,
            Err(error) => {
                self.notice = Some((error.to_string(), Instant::now()));
                self.dirty = true;
                return (false, None);
            }
        };
        let theme = Theme::from_config(&config);
        let font_changed = theme.font != self.theme.font;
        let old_chrome = (self.config.chrome.enabled, self.theme.opacity);
        let old_padding = self.config.chrome.padding;
        let old_tabs = self.config.tabs.position;
        self.keymap = keymap;
        self.mapper = KeyMapper::new();
        self.theme = theme;
        if font_changed {
            let measured = measure_font(&self.theme).unwrap_or_else(|| fallback_font(&self.theme));
            let (cw, ch) = measured.cell.pixels();
            self.cell_w = i32::from(cw).max(1);
            self.cell_h = i32::from(ch).max(1);
            self.cell_metrics = measured.cell;
            self.font_px = measured.font_px;
            self.clear_fonts();
        }
        let new_chrome = (config.chrome.enabled, self.theme.opacity);
        let new_tabs = config.tabs.position;
        let padding_changed = config.chrome.padding != old_padding;
        self.config = config;
        let style_changed = new_chrome != old_chrome;
        if new_tabs != old_tabs {
            self.send(Message::TabsPosition {
                position: match new_tabs {
                    TabsPosition::Top => tabs_position::TOP,
                    TabsPosition::Bottom => tabs_position::BOTTOM,
                },
            });
        }
        let _ = self
            .switch_tx
            .send(ConnectionCommand::Config(Box::new(self.config.clone())));
        self.dirty = true;
        (
            font_changed || style_changed || padding_changed,
            style_changed.then_some(new_chrome),
        )
    }

    fn reload_local_config(&mut self) -> (bool, Option<(bool, f64)>) {
        match Config::load() {
            Ok(config) => self.apply_config(config),
            Err(error) => {
                self.notice = Some((error.to_string(), Instant::now()));
                self.dirty = true;
                (false, None)
            }
        }
    }

    fn clear_fonts(&mut self) {
        self.glyph_fonts.fill(std::ptr::null_mut());
        self.glyph_cache.clear();
        self.glyph_cache_bytes = 0;
        for font in self.fonts.values().copied() {
            if !font.is_null() {
                // SAFETY: every cached font handle came from CreateFontW and is not selected.
                unsafe {
                    DeleteObject(font);
                }
            }
        }
        self.fonts.clear();
    }

    fn handle_paths(&mut self, paths: Vec<PathBuf>) {
        if !self.remote_ssh {
            let paths: Vec<String> = paths
                .into_iter()
                .filter(|path| !path.as_os_str().is_empty())
                .map(|path| path.to_string_lossy().into_owned())
                .collect();
            if !paths.is_empty() {
                self.send(Message::PastePaths { paths });
            }
            return;
        }
        if !upload::upload_allowed(self.remote_ssh) {
            return;
        }
        for path in upload::filter_file_paths(paths) {
            let Ok(candidate) = UploadCandidate::for_file(&path) else {
                continue;
            };
            let id = self.next_upload_id;
            self.next_upload_id = self.next_upload_id.wrapping_add(1).max(1);
            for message in upload::upload_messages(id, &candidate) {
                self.send(message);
            }
        }
    }

    fn upload_pasted_image(&mut self, png_bytes: Vec<u8>) {
        let unix_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_millis() as u64)
            .unwrap_or(0);
        if upload::upload_allowed(self.remote_ssh) {
            let candidate = UploadCandidate::for_pasted_image(png_bytes, unix_ms);
            let id = self.next_upload_id;
            self.next_upload_id = self.next_upload_id.wrapping_add(1).max(1);
            for message in upload::upload_messages(id, &candidate) {
                self.send(message);
            }
            return;
        }
        match upload::write_pasted_image(&png_bytes, unix_ms) {
            Ok(path) => {
                let path = path.to_string_lossy().into_owned();
                self.send(Message::PastePaths { paths: vec![path] });
            }
            Err(error) => {
                self.pending_dialog = Some(error.to_string());
            }
        }
    }
}

thread_local! {
    static WINDOW_STATE: RefCell<Option<WindowState>> = const { RefCell::new(None) };
}

static WINDOW_HWND: AtomicIsize = AtomicIsize::new(0);
static UPDATE_POSTED: AtomicBool = AtomicBool::new(false);

fn wake_window() {
    let hwnd = WINDOW_HWND.load(Ordering::Acquire);
    if hwnd == 0 {
        return;
    }
    if !UPDATE_POSTED.swap(true, Ordering::AcqRel) {
        // SAFETY: hwnd is checked non-null and the custom message needs no storage.
        let posted = unsafe { PostMessageW(hwnd as Hwnd, WM_APP_UPDATE, 0, 0) };
        if posted == 0 {
            UPDATE_POSTED.store(false, Ordering::Release);
        }
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn create_named_font(family: &str, font_height: i32) -> Hfont {
    let face = wide(family);
    // SAFETY: face is a NUL-terminated wide string valid for the call.
    unsafe {
        CreateFontW(
            font_height,
            0,
            0,
            0,
            400,
            0,
            0,
            0,
            1,
            0,
            0,
            CLEARTYPE_QUALITY,
            FIXED_PITCH | FF_MODERN,
            face.as_ptr(),
        )
    }
}

fn face_matches(hdc: Hdc, family: &str) -> bool {
    let mut actual = [0u16; 64];
    // SAFETY: actual is a valid buffer for 64 UTF-16 units.
    let face_len = unsafe { GetTextFaceW(hdc, actual.len() as i32, actual.as_mut_ptr()) };
    if face_len <= 0 {
        return false;
    }
    let end = actual
        .iter()
        .position(|&unit| unit == 0)
        .unwrap_or(actual.len());
    String::from_utf16_lossy(&actual[..end]).eq_ignore_ascii_case(family)
}

#[derive(Clone, Copy)]
struct MeasuredFont {
    cell: CellMetrics,
    font_px: u16,
}

fn fallback_font(theme: &Theme) -> MeasuredFont {
    let (width, height) = theme.cell_size_px();
    MeasuredFont {
        cell: CellMetrics::from_px(width, height),
        font_px: theme.font_px(),
    }
}

fn font_px_for_dpi(theme: &Theme, dpi: i32) -> u16 {
    let dpi = if dpi > 0 { f64::from(dpi) } else { 96.0 };
    ((theme.font.size * dpi / 72.0).round() as i64).clamp(1, 4096) as u16
}

/// Make GDI report and render at the display's real DPI instead of being DPI-virtualized.
pub(crate) fn init_dpi_awareness() {
    // SAFETY: SetProcessDPIAware has no arguments and is safe to call more than once.
    unsafe {
        SetProcessDPIAware();
    }
}

/// Accurate fractional cell metrics for the initial handshake, before any window exists.
pub(crate) fn startup_cell_metrics(config: &Config) -> CellMetrics {
    let theme = Theme::from_config(config);
    measure_font(&theme)
        .map(|measured| measured.cell)
        .unwrap_or_else(|| fallback_font(&theme).cell)
}

fn measure_font(theme: &Theme) -> Option<MeasuredFont> {
    let families = effective_font_families(theme);
    // SAFETY: CreateCompatibleDC returns a memory DC or null.
    let dc = unsafe { CreateCompatibleDC(std::ptr::null_mut()) };
    if dc.is_null() {
        return None;
    }
    // SAFETY: the screen DC is owned by this function and released below.
    let screen_dc = unsafe { GetDC(std::ptr::null_mut()) };
    let dpi = if screen_dc.is_null() {
        96
    } else {
        // SAFETY: screen_dc is a valid DC; LOGPIXELSY is a documented GDI index.
        let dpi = unsafe { GetDeviceCaps(screen_dc, LOGPIXELSY) };
        // SAFETY: screen_dc was returned by GetDC above.
        unsafe {
            ReleaseDC(std::ptr::null_mut(), screen_dc);
        }
        dpi
    };
    let font_px = font_px_for_dpi(theme, dpi);
    let font_height = -i32::from(font_px);
    let mut measured = None;
    for family in &families {
        let font = create_named_font(family, font_height);
        if font.is_null() {
            continue;
        }
        // SAFETY: dc and font are valid GDI handles; previous is restored before deletion.
        unsafe {
            let previous = SelectObject(dc, font);
            if face_matches(dc, family) {
                let sample = b'M' as u16;
                let mut size = Size::default();
                if GetTextExtentPoint32W(dc, &sample, 1, &mut size) != 0
                    && size.cx > 0
                    && size.cy > 0
                {
                    let mut abc = AbcFloat::default();
                    let advance = if GetCharABCWidthsFloatW(
                        dc,
                        u32::from(sample),
                        u32::from(sample),
                        &mut abc,
                    ) != 0
                    {
                        let total = abc.a + abc.b + abc.c;
                        if total.is_finite() && total > 0.0 {
                            total
                        } else {
                            size.cx as f32
                        }
                    } else {
                        size.cx as f32
                    };
                    let width_milli = (f64::from(advance) * 1000.0)
                        .round()
                        .clamp(1.0, f64::from(u32::MAX))
                        as u32;
                    let height_milli = size.cy.clamp(1, i32::from(u16::MAX)) as u32 * 1000;
                    measured = Some(MeasuredFont {
                        cell: CellMetrics::from_milli_px(width_milli, height_milli),
                        font_px,
                    });
                }
            }
            SelectObject(dc, previous);
            DeleteObject(font);
        }
        if measured.is_some() {
            break;
        }
    }
    // SAFETY: dc is owned by this function.
    unsafe {
        DeleteDC(dc);
    }
    measured
}

fn zoomed_font_size(current: f64, delta: f64) -> f64 {
    (current + delta).clamp(MIN_FONT_SIZE, MAX_FONT_SIZE)
}

fn apply_font_size(hwnd: Hwnd, next: f64) {
    let changed = WINDOW_STATE.with(|cell| {
        let mut borrow = cell.borrow_mut();
        let Some(state) = borrow.as_mut() else {
            return false;
        };
        if (next - state.theme.font.size).abs() <= f64::EPSILON {
            return false;
        }
        state.theme.font.size = next;
        let measured = measure_font(&state.theme).unwrap_or_else(|| fallback_font(&state.theme));
        let (cw, ch) = measured.cell.pixels();
        state.cell_w = i32::from(cw).max(1);
        state.cell_h = i32::from(ch).max(1);
        state.cell_metrics = measured.cell;
        state.font_px = measured.font_px;
        state.clear_fonts();
        true
    });
    if changed {
        resize_and_send(hwnd);
        // SAFETY: hwnd is a valid window while handling input.
        unsafe {
            let _ = InvalidateRect(hwnd, std::ptr::null(), 0);
        }
    }
}

fn zoom_font(hwnd: Hwnd, delta: f64) {
    let next = WINDOW_STATE.with(|cell| {
        cell.borrow()
            .as_ref()
            .map(|state| zoomed_font_size(state.theme.font.size, delta))
    });
    if let Some(next) = next {
        apply_font_size(hwnd, next);
    }
}

fn reset_zoom_font(hwnd: Hwnd) {
    let next = WINDOW_STATE.with(|cell| cell.borrow().as_ref().map(|state| state.config.font.size));
    if let Some(next) = next {
        apply_font_size(hwnd, next);
    }
}

fn detach_exclusive_console() {
    let mut processes = [0u32; 2];
    // SAFETY: processes is a valid buffer for up to two process ids.
    let count = unsafe { GetConsoleProcessList(processes.as_mut_ptr(), processes.len() as u32) };
    if count != 1 {
        return;
    }
    // SAFETY: this process owns the console exclusively; hide and release it so the GUI runs on
    // its own instead of leaving a console window attached.
    unsafe {
        let console = GetConsoleWindow();
        if !console.is_null() {
            let _ = ShowWindow(console, SW_HIDE);
        }
        let _ = FreeConsole();
    }
}

fn effective_font_families(theme: &Theme) -> Vec<String> {
    let mut families = Vec::new();
    for family in theme.font_families() {
        if family.eq_ignore_ascii_case("monospace") {
            for candidate in WINDOWS_MONOSPACE_FAMILIES {
                push_family(&mut families, candidate);
            }
        } else {
            push_family(&mut families, &family);
        }
    }
    for candidate in WINDOWS_MONOSPACE_FAMILIES {
        push_family(&mut families, candidate);
    }
    families
}

fn push_family(families: &mut Vec<String>, family: &str) {
    if !families
        .iter()
        .any(|existing| existing.eq_ignore_ascii_case(family))
    {
        families.push(family.to_string());
    }
}

fn rgb_ref(color: sodium_core::config::Rgb) -> u32 {
    u32::from(color.r) | (u32::from(color.g) << 8) | (u32::from(color.b) << 16)
}

struct PendingSwitch {
    spec: ConnectionSpec,
    return_mode: bool,
    reply: Option<tokio::sync::oneshot::Sender<Result<(), String>>>,
}

fn spawn_reader(
    mut reader: ReadHalf<ClientStream>,
    id: u64,
    updates_tx: tokio::sync::mpsc::Sender<ModelUpdate>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            let (update, closed) = match read_client_message(&mut reader).await {
                Ok(Some(message)) => (ModelUpdate::Message { id, message }, false),
                Ok(None) => (
                    ModelUpdate::Closed {
                        id,
                        result: Err("connection lost: server closed the connection".to_string()),
                    },
                    true,
                ),
                Err(error) => (
                    ModelUpdate::Closed {
                        id,
                        result: Err(format!("connection lost: {error}")),
                    },
                    true,
                ),
            };
            if updates_tx.send(update).await.is_err() {
                break;
            }
            wake_window();
            if closed {
                break;
            }
        }
    })
}

async fn wait_open(
    receiver: &mut Option<UnboundedReceiver<Result<ClientStream, String>>>,
) -> Result<ClientStream, String> {
    match receiver.as_mut() {
        Some(receiver) => receiver
            .recv()
            .await
            .unwrap_or_else(|| Err("connection task failed".to_string())),
        None => Err("no pending connection".to_string()),
    }
}

async fn sync_ipc(
    ipc: &mut IpcHandle,
    spec: &ConnectionSpec,
    cmd_tx: &UnboundedSender<ConnectionCommand>,
) {
    let desired = spec.ssh.is_none().then(|| spec.session.clone());
    if ipc.session == desired {
        return;
    }
    if let Some(task) = ipc.task.take() {
        task.abort();
        let _ = task.await;
    }
    ipc.session = desired.clone();
    let Some(session) = desired else {
        return;
    };
    let endpoint = control::control_endpoint(&session);
    match Listener::bind(&endpoint) {
        Ok(listener) => {
            ipc.task = Some(tokio::spawn(accept_control(listener, cmd_tx.clone())));
        }
        Err(_) => {
            ipc.session = None;
        }
    }
}

async fn accept_control(listener: Listener, cmd_tx: UnboundedSender<ConnectionCommand>) {
    loop {
        let stream = match listener.accept().await {
            Ok(stream) => stream,
            Err(_) => {
                tokio::time::sleep(Duration::from_millis(2)).await;
                continue;
            }
        };
        let tx = cmd_tx.clone();
        tokio::spawn(async move {
            let mut stream = stream;
            let Ok(target) = control::read_request(&mut stream).await else {
                return;
            };
            let (reply_tx, reply_rx) = tokio::sync::oneshot::channel();
            if tx
                .send(ConnectionCommand::Switch {
                    spec: target,
                    return_mode: false,
                    reply: Some(reply_tx),
                })
                .is_err()
            {
                return;
            }
            let result = match reply_rx.await {
                Ok(result) => result,
                Err(_) => Err("GUI control channel closed".to_string()),
            };
            let _ = control::write_response(&mut stream, &result).await;
        });
    }
}

async fn run_connections(
    mut current: ConnectionState,
    mut out_rx: UnboundedReceiver<(u64, Message)>,
    mut cmd_rx: UnboundedReceiver<ConnectionCommand>,
    updates_tx: tokio::sync::mpsc::Sender<ModelUpdate>,
    mut config: Config,
    cmd_tx: UnboundedSender<ConnectionCommand>,
) {
    let mut ipc = IpcHandle::default();
    sync_ipc(&mut ipc, &current.spec, &cmd_tx).await;
    let mut open_rx: Option<UnboundedReceiver<Result<ClientStream, String>>> = None;
    let mut pending: Option<PendingSwitch> = None;
    loop {
        tokio::select! {
            message = out_rx.recv() => {
                let Some((id, message)) = message else {
                    break;
                };
                if id != current.id {
                    continue;
                }
                if let Err(error) = write_client_message(&mut current.writer, &message).await {
                    let _ = updates_tx
                        .send(ModelUpdate::Closed {
                            id: current.id,
                            result: Err(format!("connection lost: {error}")),
                        })
                        .await;
                    wake_window();
                }
            }
            command = cmd_rx.recv() => {
                let Some(command) = command else {
                    break;
                };
                match command {
                    ConnectionCommand::Config(new_config) => {
                        config = *new_config;
                        continue;
                    }
                    ConnectionCommand::Renamed { old, new } => {
                        if current.spec.session == old {
                            current.spec.session = new;
                            sync_ipc(&mut ipc, &current.spec, &cmd_tx).await;
                        }
                        continue;
                    }
                    ConnectionCommand::Switch {
                        spec,
                        return_mode,
                        reply,
                    } => {
                if pending.is_some() {
                    let error = "switch already in progress".to_string();
                    if let Some(reply) = reply {
                        let _ = reply.send(Err(error.clone()));
                    }
                    if return_mode {
                        let _ = updates_tx
                            .send(ModelUpdate::SwitchFailed { return_mode: true, error })
                            .await;
                        wake_window();
                    }
                    continue;
                }
                if !return_mode && spec == current.spec {
                    if let Some(reply) = reply {
                        let _ = reply.send(Ok(()));
                    }
                    continue;
                }
                let (tx, rx) = unbounded_channel();
                let target = spec.clone();
                let cfg = config.clone();
                tokio::spawn(async move {
                    let _ = tx.send(crate::open_connection(&target, &cfg).await);
                });
                open_rx = Some(rx);
                pending = Some(PendingSwitch {
                    spec,
                    return_mode,
                    reply,
                });
                    }
                }
            }
            result = wait_open(&mut open_rx), if pending.is_some() => {
                let pending = pending.take().expect("pending switch");
                open_rx = None;
                match result {
                    Ok(new_stream) => {
                        let _ = tokio::time::timeout(
                            Duration::from_millis(500),
                            write_client_message(
                                &mut current.writer,
                                &Message::Command(Command::Detach),
                            ),
                        )
                        .await;
                        current.reader_task.abort();
                        let next_id = current.id + 1;
                        let (read_half, writer) = tokio::io::split(new_stream);
                        let _ = updates_tx
                            .send(ModelUpdate::Switched {
                                id: next_id,
                                spec: pending.spec.clone(),
                                return_mode: pending.return_mode,
                            })
                            .await;
                        let reader_task =
                            spawn_reader(read_half, next_id, updates_tx.clone());
                        current = ConnectionState {
                            id: next_id,
                            spec: pending.spec,
                            writer,
                            reader_task,
                        };
                        sync_ipc(&mut ipc, &current.spec, &cmd_tx).await;
                        if let Some(reply) = pending.reply {
                            let _ = reply.send(Ok(()));
                        }
                        wake_window();
                    }
                    Err(error) => {
                        if let Some(reply) = pending.reply {
                            let _ = reply.send(Err(error.clone()));
                        }
                        if pending.return_mode {
                            let _ = updates_tx
                                .send(ModelUpdate::SwitchFailed {
                                    return_mode: true,
                                    error,
                                })
                                .await;
                            wake_window();
                        }
                    }
                }
            }
        }
    }
}

/// Run the native client window over an already-handshaken connection.
pub async fn run(
    stream: ClientStream,
    config: Config,
    spec: ConnectionSpec,
) -> Result<(), GuiError> {
    let keymap =
        Keymap::from_config(&config.keys).map_err(|error| GuiError::Failed(error.to_string()))?;
    let (update_tx, update_rx) = channel::<ModelUpdate>(64);
    let (out_tx, out_rx) = unbounded_channel::<(u64, Message)>();
    let (cmd_tx, cmd_rx) = unbounded_channel::<ConnectionCommand>();
    let (read_half, writer) = tokio::io::split(stream);
    let reader_task = spawn_reader(read_half, 1, update_tx.clone());
    let initial = ConnectionState {
        id: 1,
        spec: spec.clone(),
        writer,
        reader_task,
    };
    let supervisor = tokio::spawn(run_connections(
        initial,
        out_rx,
        cmd_rx,
        update_tx,
        config.clone(),
        cmd_tx.clone(),
    ));
    let result = run_window_loop(config, keymap, spec, out_tx, cmd_tx, update_rx);
    supervisor.abort();
    result
}

fn run_window_loop(
    config: Config,
    keymap: Keymap,
    spec: ConnectionSpec,
    writer_tx: UnboundedSender<(u64, Message)>,
    switch_tx: UnboundedSender<ConnectionCommand>,
    updates_rx: Receiver<ModelUpdate>,
) -> Result<(), GuiError> {
    let state = WindowState::new(config, keymap, spec, writer_tx, switch_tx, updates_rx);
    let (cw, ch) = (state.cell_w, state.cell_h);
    WINDOW_STATE.with(|cell| *cell.borrow_mut() = Some(state));

    let class_name = wide("SodiumNativeWindow");
    let title = wide("sodium");
    let class = WndClassW {
        style: CS_HREDRAW | CS_VREDRAW,
        wnd_proc: window_proc,
        class_extra: 0,
        window_extra: 0,
        // SAFETY: null module handle means the current process image.
        instance: unsafe { GetModuleHandleW(std::ptr::null()) },
        icon: std::ptr::null_mut(),
        cursor: unsafe { LoadCursorW(std::ptr::null_mut(), IDC_ARROW as *const u16) },
        background: std::ptr::null_mut(),
        menu_name: std::ptr::null(),
        class_name: class_name.as_ptr(),
    };
    unsafe {
        let _ = RegisterClassW(&class);
    }
    let (chrome_enabled, opacity) = {
        WINDOW_STATE.with(|cell| {
            let borrow = cell.borrow();
            let state = borrow.as_ref().expect("state installed");
            (state.config.chrome.enabled, state.theme.opacity)
        })
    };
    let style = chrome::win32_style(chrome_enabled) | chrome::WS_VISIBLE;
    let ex_style = chrome::win32_ex_style(chrome_enabled, opacity);
    let padding = WINDOW_STATE.with(|cell| {
        cell.borrow()
            .as_ref()
            .map(WindowState::padding)
            .unwrap_or_default()
    });
    let width = cw * 80 + padding.horizontal();
    let height = ch * 24 + padding.vertical();
    // SAFETY: class_name/title are NUL-terminated wide strings; widths are positive.
    let hwnd = unsafe {
        CreateWindowExW(
            ex_style,
            class_name.as_ptr(),
            title.as_ptr(),
            style,
            100,
            100,
            width.max(1),
            height.max(1),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            GetModuleHandleW(std::ptr::null()),
            std::ptr::null_mut(),
        )
    };
    if hwnd.is_null() {
        WINDOW_STATE.with(|cell| {
            cell.borrow_mut().take();
        });
        return Err(GuiError::Unavailable(
            "native window init failed".to_string(),
        ));
    }
    WINDOW_HWND.store(hwnd as isize, Ordering::Release);
    set_window_icons(hwnd);
    detach_exclusive_console();
    unsafe {
        if ex_style & chrome::WS_EX_LAYERED != 0 {
            let _ = SetLayeredWindowAttributes(hwnd, 0, layered_alpha(opacity), LWA_ALPHA);
        }
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = UpdateWindow(hwnd);
        DragAcceptFiles(hwnd, 1);
    }
    resize_and_send(hwnd);
    wake_window();

    let mut msg = Msg {
        hwnd: std::ptr::null_mut(),
        message: 0,
        wparam: 0,
        lparam: 0,
        time: 0,
        pt: Point::default(),
    };
    // SAFETY: standard Win32 message pump; msg is valid for the loop.
    unsafe {
        while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
            let _ = TranslateMessage(&msg);
            let _ = DispatchMessageW(&msg);
        }
    }
    let error = WINDOW_STATE.with(|cell| cell.borrow_mut().take().and_then(|state| state.error));
    match error {
        Some(message) => Err(GuiError::Failed(message)),
        None => Ok(()),
    }
}

fn apply_window_title(hwnd: Hwnd, title: &str) {
    let title = wide(title);
    // SAFETY: hwnd is valid while the window procedure handles updates; title is NUL-terminated.
    unsafe {
        let _ = SetWindowTextW(hwnd, title.as_ptr());
    }
}

fn apply_window_style(hwnd: Hwnd, chrome_enabled: bool, opacity: f64) {
    const GWL_STYLE: i32 = -16;
    const GWL_EXSTYLE: i32 = -20;
    const SWP_NOSIZE: u32 = 0x0001;
    const SWP_NOMOVE: u32 = 0x0002;
    const SWP_NOZORDER: u32 = 0x0004;
    const SWP_NOACTIVATE: u32 = 0x0010;
    const SWP_FRAMECHANGED: u32 = 0x0020;
    let style = chrome::win32_style(chrome_enabled) | chrome::WS_VISIBLE;
    let ex_style = chrome::win32_ex_style(chrome_enabled, opacity);
    // SAFETY: hwnd is a live window and the style values come from the chrome helpers.
    unsafe {
        SetWindowLongW(hwnd, GWL_STYLE, style as i32);
        SetWindowLongW(hwnd, GWL_EXSTYLE, ex_style as i32);
        if ex_style & chrome::WS_EX_LAYERED != 0 {
            let _ = SetLayeredWindowAttributes(hwnd, 0, layered_alpha(opacity), LWA_ALPHA);
        }
        SetWindowPos(
            hwnd,
            std::ptr::null_mut(),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
        );
    }
}

fn icon_for_size(system_size: i32) -> *mut c_void {
    let bytes = match system_size {
        ..=16 => ICON_16,
        17..=24 => ICON_24,
        25..=32 => ICON_32,
        33..=48 => ICON_48,
        _ => ICON_256,
    };
    // SAFETY: bytes are static PNG data; the returned HICON is owned by the window.
    unsafe { CreateIconFromResourceEx(bytes.as_ptr(), bytes.len() as u32, 1, 0x0003_0000, 0, 0, 0) }
}

fn set_window_icons(hwnd: Hwnd) {
    // SAFETY: hwnd is a live window; HICONs stay valid for the window's lifetime.
    unsafe {
        let small = icon_for_size(GetSystemMetrics(SM_CXSMICON).max(GetSystemMetrics(SM_CYSMICON)));
        if !small.is_null() {
            SendMessageW(hwnd, WM_SETICON, ICON_SMALL, small as Lparam);
        }
        let big = icon_for_size(GetSystemMetrics(SM_CXICON).max(GetSystemMetrics(SM_CYICON)));
        if !big.is_null() {
            SendMessageW(hwnd, WM_SETICON, ICON_BIG, big as Lparam);
        }
    }
}

fn resize_and_send(hwnd: Hwnd) {
    WINDOW_STATE.with(|cell| {
        let mut borrow = cell.borrow_mut();
        if let Some(state) = borrow.as_mut() {
            state.resize_client(hwnd);
        }
    });
}

fn apply_pending_updates(hwnd: Hwnd) -> Option<String> {
    UPDATE_POSTED.store(false, Ordering::Release);
    let mut show_dialog = None;
    let mut should_quit = false;
    let mut needs_resize = false;
    let mut style_change = None;
    let mut title_change = None;
    let mut clipboard_text = None;
    WINDOW_STATE.with(|cell| {
        let mut borrow = cell.borrow_mut();
        let Some(state) = borrow.as_mut() else {
            return;
        };
        while let Ok(update) = state.updates_rx.try_recv() {
            match update {
                ModelUpdate::Message { id, message } => {
                    if id != state.current_id || state.awaiting_switch {
                        continue;
                    }
                    if let Message::Error(error) = &message
                        && error.code == error_code::SESSION_ENDED
                        && !state.return_stack.is_empty()
                    {
                        state.begin_return();
                        continue;
                    }
                    match message {
                        Message::ReloadConfig => {
                            let (resize, style) = state.reload_local_config();
                            needs_resize |= resize;
                            if style.is_some() {
                                style_change = style;
                            }
                        }
                        other => state.apply_message(other),
                    }
                }
                ModelUpdate::Closed { id, result } => {
                    if id != state.current_id || state.awaiting_switch {
                        continue;
                    }
                    if !state.return_stack.is_empty() {
                        state.begin_return();
                    } else if let Err(detail) = result {
                        state.error = Some(detail);
                        state.should_quit = true;
                    }
                }
                ModelUpdate::Switched {
                    id,
                    spec,
                    return_mode,
                } => {
                    let previous = std::mem::replace(&mut state.current_spec, spec);
                    if !return_mode {
                        state.return_stack.push(previous);
                    }
                    state.current_id = id;
                    state.awaiting_switch = false;
                    state.remote_ssh = state.current_spec.ssh.is_some();
                    state.reset_for_switch();
                    needs_resize = true;
                }
                ModelUpdate::SwitchFailed { return_mode, error } => {
                    if return_mode {
                        state.awaiting_switch = false;
                        state.error = Some(error);
                        state.should_quit = true;
                    }
                }
            }
        }
        if let Some(dialog) = state.pending_dialog.take() {
            show_dialog = Some(dialog);
        }
        if state.title_changed {
            state.title_changed = false;
            title_change = Some(state.window_title.clone());
        }
        if let Some(text) = state.pending_clipboard.take() {
            clipboard_text = Some(text);
        }
        if state.should_quit {
            should_quit = true;
        } else if state.dirty {
            state.dirty = false;
            state.damage_rows.clear();
            // SAFETY: hwnd is valid while the window procedure runs.
            unsafe {
                InvalidateRect(hwnd, std::ptr::null(), 0);
            }
        } else if !state.damage_rows.is_empty() {
            let padding = state.padding();
            let cell_w = state.cell_w.max(1);
            let cell_h = state.cell_h.max(1);
            let rects = state.take_damage_rects(padding, cell_w, cell_h);
            for rect in rects {
                // SAFETY: hwnd is valid while the window procedure runs.
                unsafe {
                    let _ = InvalidateRect(hwnd, &rect, 0);
                }
            }
        }
    });
    if let Some(title) = title_change {
        apply_window_title(hwnd, &title);
    }
    if let Some(text) = clipboard_text {
        copy_text_to_clipboard(hwnd, &text);
    }
    if let Some((chrome_enabled, opacity)) = style_change {
        apply_window_style(hwnd, chrome_enabled, opacity);
        needs_resize = true;
    }
    if needs_resize {
        resize_and_send(hwnd);
    }
    if should_quit {
        // SAFETY: hwnd is valid while the window procedure runs.
        unsafe {
            DestroyWindow(hwnd);
        }
    }
    show_dialog
}

unsafe extern "system" fn window_proc(
    hwnd: Hwnd,
    message: u32,
    wparam: Wparam,
    lparam: Lparam,
) -> Lresult {
    unsafe {
        match message {
            WM_CLOSE => {
                WINDOW_STATE.with(|cell| {
                    let mut borrow = cell.borrow_mut();
                    if let Some(state) = borrow.as_mut() {
                        state.send(Message::Command(Command::Detach));
                        state.should_quit = true;
                    }
                });
                DestroyWindow(hwnd);
                0
            }
            WM_DESTROY => {
                WINDOW_HWND.store(0, Ordering::Release);
                UPDATE_POSTED.store(false, Ordering::Release);
                PostQuitMessage(0);
                0
            }
            WM_ERASEBKGND => 1,
            WM_SIZE => {
                WINDOW_STATE.with(|cell| {
                    if let Some(state) = cell.borrow_mut().as_mut() {
                        state.dirty = true;
                        state.damage_rows.clear();
                    }
                });
                resize_and_send(hwnd);
                InvalidateRect(hwnd, std::ptr::null(), 0);
                0
            }
            WM_APP_UPDATE => {
                if let Some(dialog) = apply_pending_updates(hwnd) {
                    let title = wide("sodium");
                    let text = wide(&dialog);
                    MessageBoxW(hwnd, text.as_ptr(), title.as_ptr(), MB_OK | MB_ICONERROR);
                }
                0
            }
            WM_PAINT => {
                paint_window(hwnd);
                0
            }
            WM_LBUTTONDOWN => {
                let (x, y) = mouse_xy(lparam);
                begin_mouse_button(hwnd, MouseButton::Left, x, y);
                wake_window();
                0
            }
            WM_RBUTTONDOWN => {
                let (x, y) = mouse_xy(lparam);
                begin_mouse_button(hwnd, MouseButton::Right, x, y);
                wake_window();
                0
            }
            WM_MBUTTONDOWN => {
                let (x, y) = mouse_xy(lparam);
                begin_mouse_button(hwnd, MouseButton::Middle, x, y);
                wake_window();
                0
            }
            WM_MOUSEMOVE => {
                let (x, y) = mouse_xy(lparam);
                move_mouse(x, y);
                wake_window();
                0
            }
            WM_LBUTTONUP => {
                let (x, y) = mouse_xy(lparam);
                end_mouse_button(MouseButton::Left, x, y);
                wake_window();
                0
            }
            WM_RBUTTONUP => {
                let (x, y) = mouse_xy(lparam);
                end_mouse_button(MouseButton::Right, x, y);
                wake_window();
                0
            }
            WM_MBUTTONUP => {
                let (x, y) = mouse_xy(lparam);
                end_mouse_button(MouseButton::Middle, x, y);
                wake_window();
                0
            }
            WM_MOUSEWHEEL => {
                handle_mouse_wheel(hwnd, wparam, lparam);
                0
            }
            WM_KEYDOWN | WM_SYSKEYDOWN => {
                let posted = handle_keydown(hwnd, wparam as i32);
                if posted {
                    wake_window();
                    0
                } else {
                    DefWindowProcW(hwnd, message, wparam, lparam)
                }
            }
            WM_SYSCHAR => 0,
            WM_CHAR => {
                WINDOW_STATE.with(|cell| {
                    if let Some(state) = cell.borrow_mut().as_mut() {
                        if state.suppress_char {
                            state.suppress_char = false;
                            return;
                        }
                        let unit = wparam as u16;
                        let character = if (0xD800..=0xDBFF).contains(&unit) {
                            state.pending_high_surrogate = Some(unit);
                            None
                        } else if (0xDC00..=0xDFFF).contains(&unit) {
                            state.pending_high_surrogate.take().and_then(|high| {
                                let code = 0x1_0000
                                    + ((u32::from(high - 0xD800)) << 10)
                                    + u32::from(unit - 0xDC00);
                                char::from_u32(code)
                            })
                        } else {
                            state.pending_high_surrogate = None;
                            char::from_u32(u32::from(unit))
                        };
                        if let Some(character) = character {
                            if state.prompt.is_some() {
                                if character >= ' '
                                    && character != '\x7f'
                                    && state
                                        .prompt
                                        .as_ref()
                                        .is_some_and(|line| line.chars().count() < 512)
                                    && let Some(line) = state.prompt.as_mut()
                                {
                                    line.push(character);
                                    state.dirty = true;
                                }
                            } else if state.copy_mode {
                                // Copy-mode keys are consumed on keydown; swallow translation.
                            } else if character >= ' ' {
                                clear_selection_in(state);
                                let mut bytes = [0u8; 4];
                                let encoded = character.encode_utf8(&mut bytes);
                                state.send(upload::typed_text_message(encoded));
                            }
                        }
                    }
                });
                wake_window();
                0
            }
            WM_DROPFILES => {
                let hdrop = wparam as Hdrop;
                let paths = hdrop_paths(hdrop);
                DragFinish(hdrop);
                WINDOW_STATE.with(|cell| {
                    if let Some(state) = cell.borrow_mut().as_mut() {
                        state.handle_paths(paths);
                    }
                });
                0
            }
            _ => DefWindowProcW(hwnd, message, wparam, lparam),
        }
    }
}

fn begin_mouse_button(hwnd: Hwnd, button: MouseButton, x: i32, y: i32) -> bool {
    let shift = key_down(VK_SHIFT);
    let mods = current_mods();
    let capture = WINDOW_STATE.with(|cell| {
        let mut borrow = cell.borrow_mut();
        let Some(state) = borrow.as_mut() else {
            return false;
        };
        if !state.in_grid(x, y) {
            return false;
        }
        let pointer = state.pointer(x, y);
        let (row, col) = (pointer.row, pointer.col);
        let panes = state.pane_layout.clone();
        let status_click = state.tab_bar_row() == Some(row)
            && state.prompt.is_none()
            && button == MouseButton::Left;
        if status_click || panes.iter().any(|pane| pane.contains(col, row)) {
            state.send(Message::FocusPane { row, col });
        }
        if state.mouse_targets_app(row, col) && !shift {
            state.selection = None;
            state.dragging = false;
            state.app_mouse_button = Some(button);
            state.last_mouse_motion = Some(pointer);
            state.send_mouse(MouseAction::Press, Some(button), mods, pointer);
            state.dirty = true;
            return true;
        }
        if button != MouseButton::Left {
            return false;
        }
        let next = selection::begin(&state.grid, &panes, row, col, |pane| state.pane_top(pane));
        state.selection = next;
        state.dragging = state.selection.is_some();
        state.dirty = true;
        state.dragging
    });
    if capture {
        // SAFETY: hwnd is valid while the mouse message is handled.
        unsafe {
            SetCapture(hwnd);
        }
    }
    capture
}

fn end_mouse_button(button: MouseButton, x: i32, y: i32) {
    let mods = current_mods();
    WINDOW_STATE.with(|cell| {
        let mut borrow = cell.borrow_mut();
        let Some(state) = borrow.as_mut() else {
            return;
        };
        if state.app_mouse_button == Some(button) {
            let pointer = state.clamp_mouse_position(state.pointer(x, y));
            state.send_mouse(MouseAction::Release, Some(button), mods, pointer);
            state.app_mouse_button = None;
            state.last_mouse_motion = None;
            state.dirty = true;
        } else if button == MouseButton::Left && state.dragging {
            state.dragging = false;
            state.dirty = true;
        }
    });
    // SAFETY: ReleaseCapture is safe even when this window was not capturing.
    unsafe {
        ReleaseCapture();
    }
}

fn move_mouse(x: i32, y: i32) {
    let mods = current_mods();
    let shift = key_down(VK_SHIFT);
    WINDOW_STATE.with(|cell| {
        let mut borrow = cell.borrow_mut();
        let Some(state) = borrow.as_mut() else {
            return;
        };
        let (row, col) = state.grid_cell(x, y);
        if state.dragging
            && let Some(selection) = state.selection
            && let Some(top) = state.pane_top(selection.pane)
        {
            state.selection = Some(selection::update(selection, row, col, top));
            state.dirty = true;
        }
        let pointer = state.pointer(x, y);
        if let Some(button) = state.app_mouse_button {
            let pointer = state.clamp_mouse_position(pointer);
            if motion_changed(
                state.last_mouse_motion,
                pointer,
                state.mouse_tracking.pixels,
            ) {
                state.last_mouse_motion = Some(pointer);
                state.send_mouse(MouseAction::Motion, Some(button), mods, pointer);
            }
            return;
        }
        let hover = state.in_grid(x, y)
            && state.mouse_tracking.enabled
            && state.mouse_tracking.hover
            && !shift
            && !state.dragging
            && state.mouse_targets_app(pointer.row, pointer.col);
        if hover
            && motion_changed(
                state.last_mouse_motion,
                pointer,
                state.mouse_tracking.pixels,
            )
        {
            state.last_mouse_motion = Some(pointer);
            state.send_mouse(MouseAction::Motion, None, mods, pointer);
        } else if !hover {
            state.last_mouse_motion = None;
        }
    });
}

fn handle_mouse_wheel(hwnd: Hwnd, wparam: Wparam, lparam: Lparam) {
    let delta = ((wparam >> 16) & 0xFFFF) as u16 as i16 as i32;
    let (mut x, mut y) = mouse_xy(lparam);
    let mut point = Point { x, y };
    // SAFETY: hwnd is valid and point receives the converted screen coordinates.
    unsafe {
        if ScreenToClient(hwnd, &mut point) != 0 {
            x = point.x;
            y = point.y;
        }
    }
    let mods = current_mods();
    let shift = key_down(VK_SHIFT);
    WINDOW_STATE.with(|cell| {
        let mut borrow = cell.borrow_mut();
        let Some(state) = borrow.as_mut() else {
            return;
        };
        state.wheel_remainder = state.wheel_remainder.saturating_add(delta);
        let notches = state.wheel_remainder / 120;
        state.wheel_remainder %= 120;
        if notches == 0 {
            return;
        }
        let pointer = state.in_grid(x, y).then(|| state.pointer(x, y));
        let to_app = pointer
            .is_some_and(|pointer| state.mouse_targets_app(pointer.row, pointer.col))
            && !shift;
        let direction = notches.signum();
        if to_app {
            let pointer = pointer.expect("in-grid pointer checked above");
            let pointer = state.clamp_mouse_position(pointer);
            let button = if direction > 0 {
                MouseButton::WheelUp
            } else {
                MouseButton::WheelDown
            };
            for _ in 0..notches.abs() {
                state.send_mouse(MouseAction::Press, Some(button), mods, pointer);
            }
        } else {
            let delta_lines = direction * 3 * notches.abs();
            state.send(Message::Scroll { delta_lines });
            let adjusted = if let Some(selection) = state.selection
                && let Some(view) = state.pane_view_mut(selection.pane)
            {
                let old_top = i64::from(view.top);
                let scrollback = i64::from(view.scrollback);
                let new_top = (old_top - i64::from(delta_lines)).clamp(0, scrollback);
                let moved = new_top - old_top;
                view.top = new_top as u32;
                Some((selection, scrollback, moved))
            } else {
                None
            };
            if let Some((selection, scrollback, moved)) = adjusted {
                if state.dragging && moved != 0 {
                    let last_line = usize::try_from(
                        scrollback + i64::from(selection.pane.height.saturating_sub(1)),
                    )
                    .unwrap_or(usize::MAX);
                    state.selection = Some(selection::scroll_by(selection, moved, last_line));
                }
                if moved != 0 {
                    state.dirty = true;
                }
            }
        }
    });
}

fn current_mods() -> Mods {
    let mut mods = Mods::default();
    if key_down(VK_CONTROL) {
        mods = mods.union(Mods::CTRL);
    }
    if key_down(VK_MENU) {
        mods = mods.union(Mods::ALT);
    }
    if key_down(VK_SHIFT) {
        mods = mods.union(Mods::SHIFT);
    }
    mods
}

fn mouse_xy(lparam: Lparam) -> (i32, i32) {
    let x = (lparam & 0xFFFF) as u16 as i16 as i32;
    let y = ((lparam >> 16) & 0xFFFF) as u16 as i16 as i32;
    (x, y)
}

fn key_down(vk: i32) -> bool {
    // SAFETY: GetKeyState is valid for any virtual-key code.
    if (unsafe { GetKeyState(vk) } as u16 & 0x8000) != 0 {
        return true;
    }
    // Generic modifier keys can miss the right-side variants on Windows.
    let sides: &[i32] = match vk {
        VK_SHIFT => &[0xA0, 0xA1],
        VK_CONTROL => &[0xA2, 0xA3],
        VK_MENU => &[0xA4, 0xA5],
        _ => &[],
    };
    sides
        .iter()
        .any(|code| (unsafe { GetKeyState(*code) } as u16 & 0x8000) != 0)
}

fn vk_to_key(vk: i32, shift: bool, direct_mod: bool) -> Option<(KeyCode, bool)> {
    let key = match vk {
        VK_BACK => KeyCode::Backspace,
        VK_TAB => KeyCode::Tab,
        VK_RETURN => KeyCode::Enter,
        VK_ESCAPE => KeyCode::Escape,
        VK_SPACE => KeyCode::Space,
        VK_PRIOR => KeyCode::PageUp,
        VK_NEXT => KeyCode::PageDown,
        VK_END => KeyCode::End,
        VK_HOME => KeyCode::Home,
        VK_LEFT => KeyCode::Left,
        VK_UP => KeyCode::Up,
        VK_RIGHT => KeyCode::Right,
        VK_DOWN => KeyCode::Down,
        VK_INSERT => KeyCode::Insert,
        VK_DELETE => KeyCode::Delete,
        VK_F1..=VK_F12 => KeyCode::F((vk - VK_F1 + 1) as u8),
        0x41..=0x5A => KeyCode::Char((vk as u8) + (b'a' - b'A')),
        0x30..=0x39 => {
            if shift && !direct_mod {
                let symbol = match vk {
                    0x31 => b'!',
                    0x32 => b'@',
                    0x33 => b'#',
                    0x34 => b'$',
                    0x35 => b'%',
                    0x36 => b'^',
                    0x37 => b'&',
                    0x38 => b'*',
                    0x39 => b'(',
                    _ => b')',
                };
                return Some((KeyCode::Char(symbol), true));
            }
            KeyCode::Char(vk as u8)
        }
        VK_OEM_1 => {
            return Some((KeyCode::Char(if shift { b':' } else { b';' }), true));
        }
        VK_OEM_PLUS => {
            return Some((KeyCode::Char(if shift { b'+' } else { b'=' }), true));
        }
        VK_OEM_COMMA => {
            return Some((KeyCode::Char(if shift { b'<' } else { b',' }), true));
        }
        VK_OEM_MINUS => {
            return Some((KeyCode::Char(if shift { b'_' } else { b'-' }), true));
        }
        VK_OEM_PERIOD => {
            return Some((KeyCode::Char(if shift { b'>' } else { b'.' }), true));
        }
        VK_OEM_2 => {
            return Some((KeyCode::Char(if shift { b'?' } else { b'/' }), true));
        }
        VK_OEM_3 => {
            return Some((KeyCode::Char(if shift { b'~' } else { b'`' }), true));
        }
        VK_OEM_4 => {
            return Some((KeyCode::Char(if shift { b'{' } else { b'[' }), true));
        }
        VK_OEM_5 => {
            return Some((KeyCode::Char(if shift { b'|' } else { b'\\' }), true));
        }
        VK_OEM_6 => {
            return Some((KeyCode::Char(if shift { b'}' } else { b']' }), true));
        }
        VK_OEM_7 => {
            return Some((KeyCode::Char(if shift { b'"' } else { b'\'' }), true));
        }
        _ => return None,
    };
    Some((key, false))
}

fn plain_key_bypasses_keymap(printable: bool, ctrl: bool, alt: bool, leader_pending: bool) -> bool {
    printable && !ctrl && !alt && !leader_pending
}

fn prompt_text_key(vk: i32, ctrl: bool, alt: bool) -> bool {
    if ctrl || alt {
        return false;
    }
    matches!(
        vk,
        0x30..=0x39
            | 0x41..=0x5A
            | VK_SPACE
            | VK_OEM_1
            | VK_OEM_PLUS
            | VK_OEM_COMMA
            | VK_OEM_MINUS
            | VK_OEM_PERIOD
            | VK_OEM_2
            | VK_OEM_3
            | 0xDB..=0xDF
    )
}

fn handle_prompt_keydown(vk: i32, ctrl: bool, alt: bool) -> bool {
    match vk {
        VK_RETURN => {
            WINDOW_STATE.with(|cell| {
                if let Some(state) = cell.borrow_mut().as_mut() {
                    let Some(input) = state.prompt.take() else {
                        return;
                    };
                    let kind = state.prompt_kind;
                    state.prompt_kind = PromptKind::Command;
                    state.notice = None;
                    state.dirty = true;
                    match kind {
                        PromptKind::Command => {
                            let line = input.trim().to_string();
                            if !line.is_empty() {
                                state.send(Message::CommandLine { line });
                            }
                        }
                        PromptKind::Search => {
                            if !input.is_empty() {
                                state.send(Message::CopyModeSearch { query: input });
                            }
                        }
                    }
                }
            });
            true
        }
        VK_ESCAPE => {
            WINDOW_STATE.with(|cell| {
                if let Some(state) = cell.borrow_mut().as_mut() {
                    state.prompt = None;
                    state.prompt_kind = PromptKind::Command;
                    state.dirty = true;
                }
            });
            true
        }
        VK_BACK => {
            WINDOW_STATE.with(|cell| {
                if let Some(state) = cell.borrow_mut().as_mut()
                    && let Some(line) = state.prompt.as_mut()
                {
                    line.pop();
                    state.dirty = true;
                }
            });
            true
        }
        VK_C if ctrl && !alt => {
            WINDOW_STATE.with(|cell| {
                if let Some(state) = cell.borrow_mut().as_mut() {
                    state.prompt = None;
                    state.prompt_kind = PromptKind::Command;
                    state.dirty = true;
                }
            });
            true
        }
        _ => !prompt_text_key(vk, ctrl, alt),
    }
}

fn handle_keydown(hwnd: Hwnd, vk: i32) -> bool {
    let ctrl = key_down(VK_CONTROL);
    let alt = key_down(VK_MENU);
    let shift = key_down(VK_SHIFT);
    let prompt_active = WINDOW_STATE.with(|cell| {
        cell.borrow()
            .as_ref()
            .is_some_and(|state| state.prompt.is_some())
    });
    if prompt_active {
        return handle_prompt_keydown(vk, ctrl, alt);
    }
    let mut mods = Mods::default();
    if ctrl {
        mods = mods.union(Mods::CTRL);
    }
    if alt {
        mods = mods.union(Mods::ALT);
    }
    if shift {
        mods = mods.union(Mods::SHIFT);
    }
    let Some((key, strip_shift)) = vk_to_key(vk, shift, ctrl || alt) else {
        return false;
    };
    if strip_shift {
        mods = Mods(mods.bits() & !Mods::SHIFT.bits());
    }
    let chord = KeyChord { mods, key };
    let copy_mode_active =
        WINDOW_STATE.with(|cell| cell.borrow().as_ref().is_some_and(|state| state.copy_mode));
    if copy_mode_active {
        let search = copy_mode::opens_search(chord);
        let action = copy_mode::chord_action(chord);
        let printable = matches!(key, KeyCode::Char(_) | KeyCode::Space);
        WINDOW_STATE.with(|cell| {
            if let Some(state) = cell.borrow_mut().as_mut() {
                if printable && !alt {
                    state.suppress_char = true;
                }
                if search {
                    state.prompt = Some(String::new());
                    state.prompt_kind = PromptKind::Search;
                    state.notice = None;
                    state.dirty = true;
                } else if let Some(action) = action {
                    state.send(Message::CopyModeAction(action));
                }
            }
        });
        return true;
    }
    if ctrl && !alt && vk == VK_C && shift {
        clear_repeat_state();
        copy_selection();
        return true;
    }
    if ctrl && !alt && vk == VK_INSERT {
        clear_repeat_state();
        copy_selection();
        return true;
    }
    if ctrl && !alt && vk == VK_V {
        clear_repeat_state();
        clear_selection();
        paste_clipboard(hwnd);
        return true;
    }
    if !ctrl && !alt && shift && vk == VK_INSERT {
        clear_repeat_state();
        clear_selection();
        paste_clipboard(hwnd);
        return true;
    }
    if ctrl && !alt && (vk == VK_OEM_PLUS || vk == VK_ADD) {
        clear_repeat_state();
        zoom_font(hwnd, ZOOM_STEP);
        return true;
    }
    if ctrl && !alt && (vk == VK_OEM_MINUS || vk == VK_SUBTRACT) {
        clear_repeat_state();
        zoom_font(hwnd, -ZOOM_STEP);
        return true;
    }
    if ctrl && !alt && vk == VK_0 {
        clear_repeat_state();
        reset_zoom_font(hwnd);
        return true;
    }
    // Any non-copy key dismisses a native selection before it reaches the terminal or keymap.
    clear_selection();
    let printable = matches!(key, KeyCode::Char(_) | KeyCode::Space);
    let leader_pending = WINDOW_STATE.with(|cell| {
        cell.borrow()
            .as_ref()
            .is_some_and(|state| state.mapper.state() == MapperState::Leader)
    });
    if plain_key_bypasses_keymap(printable, ctrl, alt, leader_pending) {
        // Plain typing is delivered through WM_CHAR as literal input.
        clear_repeat_state();
        wake_window();
        return false;
    }
    if printable && ctrl && alt && !leader_pending {
        // AltGr reports Ctrl+Alt; let WM_CHAR deliver the composed character once.
        return true;
    }
    let mut detach = false;
    WINDOW_STATE.with(|cell| {
        if let Some(state) = cell.borrow_mut().as_mut() {
            if printable && !alt {
                // The keymap consumes this key; swallow its translated WM_CHAR (Ctrl+Space space).
                state.suppress_char = true;
            }
            match handle_key_chord(&state.keymap, &mut state.mapper, chord) {
                KeyAction::Command(command) => {
                    if command == Command::Detach && !state.return_stack.is_empty() {
                        state.begin_return();
                    } else {
                        if command == Command::CopyMode {
                            state.copy_mode = true;
                        }
                        state.send(Message::Command(command));
                        if command == Command::Detach {
                            detach = true;
                        }
                    }
                }
                KeyAction::Key(chord) => {
                    state.send(Message::Key {
                        mods: chord.mods,
                        key: chord.key,
                    });
                }
                KeyAction::Copy => {
                    copy_selection();
                }
                KeyAction::Prompt => {
                    clear_selection_in(state);
                    state.prompt = Some(String::new());
                    state.prompt_kind = PromptKind::Command;
                    state.notice = None;
                    state.dirty = true;
                }
                KeyAction::Ignore => {}
            }
        }
    });
    if detach {
        unsafe {
            DestroyWindow(hwnd);
        }
    }
    true
}

fn clear_repeat_state() {
    WINDOW_STATE.with(|cell| {
        if let Some(state) = cell.borrow_mut().as_mut() {
            state.mapper.reset_repeat();
        }
    });
}

fn clear_selection_in(state: &mut WindowState) {
    let had_selection = state.selection.take().is_some();
    let was_dragging = std::mem::replace(&mut state.dragging, false);
    if had_selection || was_dragging {
        state.dirty = true;
    }
}

fn clear_selection() {
    WINDOW_STATE.with(|cell| {
        if let Some(state) = cell.borrow_mut().as_mut() {
            clear_selection_in(state);
        }
    });
}

fn copy_selection() {
    WINDOW_STATE.with(|cell| {
        let borrow = cell.borrow();
        let Some(state) = borrow.as_ref() else {
            return;
        };
        let Some(selection) = state.selection else {
            return;
        };
        let (first_line, first_col, last_line, last_col) = selection::copy_range(selection);
        state.send(Message::CopySelection {
            first_line,
            first_col,
            last_line,
            last_col,
        });
    });
}

fn copy_text_to_clipboard(hwnd: Hwnd, text: &str) {
    if text.is_empty() {
        return;
    }
    let utf16 = selection::clipboard_utf16(text);
    let mut units = utf16;
    units.push(0);
    let bytes = units.len() * 2;
    // SAFETY: clipboard ownership is taken and released within this function.
    unsafe {
        if OpenClipboard(hwnd) == 0 {
            return;
        }
        let memory = GlobalAlloc(GMEM_MOVEABLE, bytes);
        if memory.is_null() {
            CloseClipboard();
            return;
        }
        let pointer = GlobalLock(memory) as *mut u16;
        if pointer.is_null() {
            GlobalFree(memory);
            CloseClipboard();
            return;
        }
        std::ptr::copy_nonoverlapping(units.as_ptr(), pointer, units.len());
        GlobalUnlock(memory);
        EmptyClipboard();
        if SetClipboardData(CF_UNICODETEXT, memory).is_null() {
            GlobalFree(memory);
            CloseClipboard();
            return;
        }
        CloseClipboard();
    }
}

enum ClipboardContent {
    Text(String),
    Image(Vec<u8>),
    Paths(Vec<PathBuf>),
    None,
}

fn paste_clipboard(hwnd: Hwnd) {
    let mut content = ClipboardContent::None;
    // SAFETY: clipboard is opened/closed within this call; handles are checked for null.
    unsafe {
        if OpenClipboard(hwnd) == 0 {
            return;
        }
        if IsClipboardFormatAvailable(CF_UNICODETEXT) != 0
            && let Some(text) = clipboard_text()
        {
            content = ClipboardContent::Text(text);
        }
        if matches!(content, ClipboardContent::None)
            && let Some(png_bytes) = clipboard_image()
        {
            content = ClipboardContent::Image(png_bytes);
        }
        if matches!(content, ClipboardContent::None) && IsClipboardFormatAvailable(CF_HDROP) != 0 {
            let handle = GetClipboardData(CF_HDROP);
            let paths = if handle.is_null() {
                Vec::new()
            } else {
                hdrop_paths(handle)
            };
            content = ClipboardContent::Paths(paths);
        }
        CloseClipboard();
    }
    WINDOW_STATE.with(|cell| {
        if let Some(state) = cell.borrow_mut().as_mut() {
            match content {
                ClipboardContent::Text(text) => state.send(upload::paste_text_message(&text)),
                ClipboardContent::Image(png_bytes) => state.upload_pasted_image(png_bytes),
                ClipboardContent::Paths(paths) => state.handle_paths(paths),
                ClipboardContent::None => {}
            }
        }
    });
}

fn clipboard_text() -> Option<String> {
    // SAFETY: the caller holds the clipboard open; handles are checked for null.
    unsafe {
        let handle = GetClipboardData(CF_UNICODETEXT);
        if handle.is_null() {
            return None;
        }
        let pointer = GlobalLock(handle) as *const u16;
        if pointer.is_null() {
            return None;
        }
        let units = GlobalSize(handle) / 2;
        let slice = std::slice::from_raw_parts(pointer, units);
        let end = slice
            .iter()
            .position(|&unit| unit == 0)
            .unwrap_or(slice.len());
        let text = String::from_utf16_lossy(&slice[..end]);
        GlobalUnlock(handle);
        Some(text)
    }
}

fn clipboard_bytes(format: u32) -> Option<Vec<u8>> {
    // SAFETY: the caller holds the clipboard open; handles are checked for null.
    unsafe {
        let handle = GetClipboardData(format);
        if handle.is_null() {
            return None;
        }
        let pointer = GlobalLock(handle) as *const u8;
        if pointer.is_null() {
            return None;
        }
        let size = GlobalSize(handle);
        let bytes = if size == 0 {
            Vec::new()
        } else {
            std::slice::from_raw_parts(pointer, size).to_vec()
        };
        GlobalUnlock(handle);
        Some(bytes)
    }
}

fn clipboard_image() -> Option<Vec<u8>> {
    // SAFETY: the caller holds the clipboard open; handles are checked for null.
    unsafe {
        let png_format = RegisterClipboardFormatW(wide("PNG").as_ptr());
        if png_format != 0
            && IsClipboardFormatAvailable(png_format) != 0
            && let Some(bytes) = clipboard_bytes(png_format)
            && bytes.starts_with(b"\x89PNG\r\n\x1a\n")
        {
            return Some(bytes);
        }
        for format in [CF_DIB, CF_DIBV5] {
            if IsClipboardFormatAvailable(format) != 0
                && let Some(bytes) = clipboard_bytes(format)
                && let Ok(png_bytes) = upload::dib_to_png(&bytes)
            {
                return Some(png_bytes);
            }
        }
    }
    None
}

fn hdrop_paths(hdrop: Hdrop) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    // SAFETY: hdrop is a valid HDROP for the duration of this call.
    let count = unsafe { DragQueryFileW(hdrop, u32::MAX, std::ptr::null_mut(), 0) };
    for index in 0..count {
        // SAFETY: index is within the list; null buffer queries the required length.
        let length = unsafe { DragQueryFileW(hdrop, index, std::ptr::null_mut(), 0) };
        if length == 0 {
            continue;
        }
        let mut buffer = vec![0u16; length as usize + 1];
        // SAFETY: buffer is large enough for length units plus terminator.
        let copied = unsafe { DragQueryFileW(hdrop, index, buffer.as_mut_ptr(), length + 1) };
        if copied == 0 {
            continue;
        }
        let path = String::from_utf16_lossy(&buffer[..copied as usize]);
        paths.push(PathBuf::from(path));
    }
    paths
}

fn update_region_rects(hwnd: Hwnd) -> Vec<Rect> {
    let region = unsafe { CreateRectRgn(0, 0, 0, 0) };
    if region.is_null() {
        return Vec::new();
    }
    let kind = unsafe { GetUpdateRgn(hwnd, region, 0) };
    let mut rects = Vec::new();
    if kind > 1 {
        let size = unsafe { GetRegionData(region, 0, std::ptr::null_mut()) };
        if size > 0 {
            let mut buffer = vec![0u32; (size as usize).div_ceil(4)];
            let got = unsafe {
                GetRegionData(
                    region,
                    (buffer.len() * 4) as u32,
                    buffer.as_mut_ptr().cast::<RgnDataHeader>(),
                )
            };
            if got > 0 {
                // SAFETY: GetRegionData wrote an RGNDATAHEADER followed by its RECT array.
                let base = buffer.as_ptr().cast::<u8>();
                let header = unsafe { &*base.cast::<RgnDataHeader>() };
                let offset = header.header_size as usize;
                let count = header.count as usize;
                if offset <= got as usize
                    && count <= (got as usize - offset) / std::mem::size_of::<Rect>()
                {
                    let entries = unsafe { base.add(offset).cast::<Rect>() };
                    for index in 0..count {
                        let rect = unsafe { *entries.add(index) };
                        if rect.right > rect.left && rect.bottom > rect.top {
                            rects.push(rect);
                        }
                    }
                }
            }
        }
    }
    // SAFETY: region was created by CreateRectRgn.
    unsafe {
        DeleteObject(region);
    }
    rects
}

fn paint_region_for(
    state: &WindowState,
    rect: Rect,
    padding: Padding,
    cell_w: i32,
    cell_h: i32,
    client_w: i32,
    client_h: i32,
) -> Option<(Rect, Range<u16>, Range<u16>)> {
    let left = rect.left.max(0).min(client_w);
    let top = rect.top.max(0).min(client_h);
    let right = rect.right.max(0).min(client_w);
    let bottom = rect.bottom.max(0).min(client_h);
    if right <= left || bottom <= top {
        return None;
    }
    let clamped = Rect {
        left,
        top,
        right,
        bottom,
    };
    let cols = state.grid.cols;
    let rows = state.grid.rows;
    if cols == 0 || rows == 0 || cell_w <= 0 || cell_h <= 0 {
        return Some((clamped, 0..0, 0..0));
    }
    let grid_left = padding.left;
    let grid_top = padding.top;
    let grid_right = padding
        .left
        .saturating_add(i32::from(cols).saturating_mul(cell_w));
    let grid_bottom = padding
        .top
        .saturating_add(i32::from(rows).saturating_mul(cell_h));
    let ix0 = left.max(grid_left);
    let iy0 = top.max(grid_top);
    let ix1 = right.min(grid_right);
    let iy1 = bottom.min(grid_bottom);
    if ix0 >= ix1 || iy0 >= iy1 {
        return Some((clamped, 0..0, 0..0));
    }
    let mut col_start = (((ix0 - grid_left) / cell_w).max(0) as u32).min(u32::from(cols)) as u16;
    let mut col_end =
        ((((ix1 - grid_left) + cell_w - 1) / cell_w).max(0) as u32).min(u32::from(cols)) as u16;
    let row_start = (((iy0 - grid_top) / cell_h).max(0) as u32).min(u32::from(rows)) as u16;
    let row_end =
        ((((iy1 - grid_top) + cell_h - 1) / cell_h).max(0) as u32).min(u32::from(rows)) as u16;
    if col_end <= col_start || row_end <= row_start {
        return Some((clamped, 0..0, 0..0));
    }
    loop {
        let mut expanded = false;
        if col_start > 0
            && (row_start..row_end).any(|row| {
                state
                    .grid
                    .cell(row, col_start)
                    .is_some_and(|cell| cell.width == 0)
            })
        {
            col_start -= 1;
            expanded = true;
        }
        if !expanded && col_end < cols {
            let mut add = 0u16;
            for row in row_start..row_end {
                if let Some(cell) = state.grid.cell(row, col_end - 1)
                    && cell.width > 1
                {
                    add = add.max(u16::from(cell.width - 1));
                }
            }
            if add > 0 {
                col_end = (u32::from(col_end) + u32::from(add)).min(u32::from(cols)) as u16;
                expanded = true;
            }
        }
        if !expanded {
            break;
        }
    }
    let snap_left = padding.left + i32::from(col_start) * cell_w;
    let snap_top = padding.top + i32::from(row_start) * cell_h;
    let snap_right = padding.left + i32::from(col_end) * cell_w;
    let snap_bottom = padding.top + i32::from(row_end) * cell_h;
    let fill = Rect {
        left: left.min(snap_left.max(0)),
        top: top.min(snap_top.max(0)),
        right: right.max(snap_right.min(client_w)),
        bottom: bottom.max(snap_bottom.min(client_h)),
    };
    Some((fill, row_start..row_end, col_start..col_end))
}

fn paint_window(hwnd: Hwnd) {
    let update_rects = update_region_rects(hwnd);
    let mut paint = PaintStruct {
        hdc: std::ptr::null_mut(),
        erase: 0,
        paint: Rect::default(),
        restore: 0,
        inc_update: 0,
        reserved: [0; 32],
    };
    // SAFETY: BeginPaint returns a valid HDC for the paint cycle.
    let hdc = unsafe { BeginPaint(hwnd, &mut paint) };
    if hdc.is_null() {
        return;
    }
    let mut client = Rect::default();
    // SAFETY: client is a valid out pointer.
    let (width, height) = if unsafe { GetClientRect(hwnd, &mut client) } != 0 {
        (
            (client.right - client.left).max(1),
            (client.bottom - client.top).max(1),
        )
    } else {
        (1, 1)
    };
    WINDOW_STATE.with(|cell| {
        let mut borrow = cell.borrow_mut();
        let Some(state) = borrow.as_mut() else {
            return;
        };
        let mut regions: Vec<(Rect, Range<u16>, Range<u16>)> = Vec::new();
        if state.graphics.images.is_empty() && !update_rects.is_empty() {
            let padding = state.padding();
            let cell_w = state.cell_w.max(1);
            let cell_h = state.cell_h.max(1);
            for rect in update_rects {
                if let Some(region) =
                    paint_region_for(state, rect, padding, cell_w, cell_h, width, height)
                {
                    regions.push(region);
                }
            }
        }
        if regions.is_empty() {
            regions.push((
                Rect {
                    left: 0,
                    top: 0,
                    right: width,
                    bottom: height,
                },
                0..state.grid.rows,
                0..state.grid.cols,
            ));
        }
        if state.ensure_backbuffer(hdc, width, height) {
            let (memory, dib) = match state.backbuffer.as_ref() {
                Some(backbuffer) => (
                    backbuffer.dc,
                    Some(DibTarget {
                        bits: backbuffer.bits,
                        width: backbuffer.width.max(1) as usize,
                        height: backbuffer.height.max(1) as usize,
                    }),
                ),
                None => (hdc, None),
            };
            for (fill, rows, cols) in regions {
                paint_state(memory, state, dib, fill, rows, cols);
                // SAFETY: both DCs and rectangle are valid for this paint cycle.
                unsafe {
                    GdiFlush();
                    let w = fill.right - fill.left;
                    let h = fill.bottom - fill.top;
                    if w > 0 && h > 0 {
                        let _ = BitBlt(
                            hdc, fill.left, fill.top, w, h, memory, fill.left, fill.top, SRCCOPY,
                        );
                    }
                }
            }
        } else {
            for (fill, rows, cols) in regions {
                paint_state(hdc, state, None, fill, rows, cols);
            }
        }
    });
    unsafe {
        EndPaint(hwnd, &paint);
    }
}

fn glyph_font(
    theme: &Theme,
    font_px: u16,
    fonts: &mut BTreeMap<String, Hfont>,
    glyph_fonts: &mut [Hfont],
    hdc: Hdc,
    first: u16,
) -> Hfont {
    if let Some(cached) = glyph_fonts.get(first as usize).copied()
        && !cached.is_null()
    {
        return cached;
    }
    let families = effective_font_families(theme);
    let font_height = -i32::from(font_px);
    let mut resolved: Hfont = std::ptr::null_mut();
    for family in &families {
        let font = *fonts
            .entry(family.clone())
            .or_insert_with(|| create_named_font(family, font_height));
        if font.is_null() {
            continue;
        }
        // SAFETY: font and hdc are valid GDI handles; first is a single UTF-16 unit.
        unsafe {
            let previous = SelectObject(hdc, font);
            let mut glyph = 0u16;
            let result = if face_matches(hdc, family) {
                GetGlyphIndicesW(hdc, &first, 1, &mut glyph, GGI_MARK_NONEXISTING_GLYPH)
            } else {
                u32::MAX
            };
            SelectObject(hdc, previous);
            if result != u32::MAX && glyph != 0xFFFF {
                resolved = font;
                break;
            }
        }
    }
    glyph_fonts[first as usize] = resolved;
    resolved
}

fn rgb_dib(color: Rgb) -> u32 {
    u32::from(color.b) | (u32::from(color.g) << 8) | (u32::from(color.r) << 16)
}

fn render_glyph_bitmap(
    hdc: Hdc,
    font: Hfont,
    ch: char,
    width: i32,
    height: i32,
    fg: u32,
    bg: u32,
) -> Option<GlyphBitmap> {
    if width <= 0 || height <= 0 {
        return None;
    }
    // SAFETY: hdc is a valid DC for CreateCompatibleDC.
    let dc = unsafe { CreateCompatibleDC(hdc) };
    if dc.is_null() {
        return None;
    }
    let info = BitmapInfo {
        header: BitmapInfoHeader {
            size: std::mem::size_of::<BitmapInfoHeader>() as u32,
            width,
            height: -height,
            planes: 1,
            bit_count: 32,
            compression: 0,
            size_image: 0,
            x_pels_per_meter: 0,
            y_pels_per_meter: 0,
            clr_used: 0,
            clr_important: 0,
        },
        colors: [0],
    };
    let mut bits: *mut c_void = std::ptr::null_mut();
    // SAFETY: dc is a memory DC and info describes a valid top-down DIB.
    let bitmap = unsafe {
        CreateDIBSection(
            hdc,
            &info,
            DIB_RGB_COLORS,
            &mut bits,
            std::ptr::null_mut(),
            0,
        )
    };
    if bitmap.is_null() || bits.is_null() {
        // SAFETY: dc was created above; bitmap is null.
        unsafe {
            if !bitmap.is_null() {
                DeleteObject(bitmap);
            }
            DeleteDC(dc);
        }
        return None;
    }
    let mut encoded = [0u16; 2];
    let units = ch.encode_utf16(&mut encoded);
    // SAFETY: dc, bitmap, font and encoded text are valid GDI inputs for this render.
    let result = unsafe {
        let previous_bitmap = SelectObject(dc, bitmap);
        let brush = CreateSolidBrush(bg);
        let rect = Rect {
            left: 0,
            top: 0,
            right: width,
            bottom: height,
        };
        FillRect(dc, &rect, brush);
        DeleteObject(brush);
        SetBkMode(dc, TRANSPARENT);
        SetTextColor(dc, fg);
        let previous_font = SelectObject(dc, font);
        TextOutW(dc, 0, 0, units.as_ptr(), units.len() as i32);
        GdiFlush();
        let pixels =
            std::slice::from_raw_parts(bits.cast::<u32>(), width as usize * height as usize)
                .to_vec();
        if !previous_font.is_null() {
            SelectObject(dc, previous_font);
        }
        if !previous_bitmap.is_null() {
            SelectObject(dc, previous_bitmap);
        }
        DeleteObject(bitmap);
        DeleteDC(dc);
        pixels
    };
    Some(GlyphBitmap {
        width: width as usize,
        height: height as usize,
        pixels: result,
    })
}

fn paint_state(
    hdc: Hdc,
    state: &mut WindowState,
    dib: Option<DibTarget>,
    fill: Rect,
    cell_rows: Range<u16>,
    cell_cols: Range<u16>,
) {
    let background = rgb_ref(state.theme.background);
    let cursor_color = rgb_ref(state.theme.cursor);
    // SAFETY: hdc and fill are valid for this paint cycle.
    unsafe {
        let brush = CreateSolidBrush(background);
        FillRect(hdc, &fill, brush);
        DeleteObject(brush);
        SetBkMode(hdc, TRANSPARENT);
        if dib.is_some() {
            GdiFlush();
        }
    }
    let spans: Vec<(u16, u16, u16)> = match state.selection {
        Some(selection) => {
            let top = state.pane_top(selection.pane).unwrap_or(0);
            selection::spans(selection, top)
        }
        None => Vec::new(),
    };
    let padding = state.padding();
    let cell_w = state.cell_w.max(1);
    let cell_h = state.cell_h.max(1);
    let cols = state.grid.cols;
    let rows = state.grid.rows;
    let paint_cols = drawable_cells(dib, cols, cell_w, false, padding.horizontal());
    let paint_rows = drawable_cells(dib, rows, cell_h, true, padding.vertical());
    let row_start = cell_rows.start.min(paint_rows);
    let row_end = cell_rows.end.min(paint_rows);
    let col_start = cell_cols.start.min(paint_cols);
    let col_end = cell_cols.end.min(paint_cols);
    let overlay = state.overlay_status();
    let show_cursor = state.prompt.is_none();
    let cursor_in_region = show_cursor
        && state.grid.cursor.as_ref().is_some_and(|cursor| {
            cursor.visible
                && cursor.row >= row_start
                && cursor.row < row_end
                && cursor.col >= col_start
                && cursor.col < col_end
        });
    {
        let WindowState {
            grid,
            theme,
            font_px,
            fonts,
            glyph_fonts,
            glyph_cache,
            glyph_cache_bytes,
            ..
        } = state;
        let mut selected_font: Hfont = std::ptr::null_mut();
        let mut previous_font: Hfont = std::ptr::null_mut();
        let mut last_color = u32::MAX;
        for row in row_start..row_end {
            for col in col_start..col_end {
                let overlay_cell = overlay.as_ref().and_then(|(overlay_row, cells)| {
                    (*overlay_row == row)
                        .then(|| cells.get(usize::from(col)))
                        .flatten()
                });
                let cell = match overlay_cell {
                    Some(cell) => cell,
                    None => {
                        let Some(cell) = grid.cell(row, col) else {
                            continue;
                        };
                        if cell.width == 0 {
                            continue;
                        }
                        cell
                    }
                };
                let mut fg = resolve_color(cell.fg, &theme.palette, theme.foreground);
                let mut bg = resolve_color(cell.bg, &theme.palette, theme.background);
                if cell.attrs & sodium_proto::attrs::REVERSE != 0 {
                    std::mem::swap(&mut fg, &mut bg);
                }
                if cell.attrs & sodium_proto::attrs::DIM != 0 && theme.unfocused_dim > 0.0 {
                    fg = dim_color(fg, theme.background, theme.unfocused_dim);
                    bg = dim_color(bg, theme.background, theme.unfocused_dim);
                }
                let selected = cell.attrs & sodium_proto::attrs::SELECTION != 0
                    || (!spans.is_empty()
                        && spans.iter().any(|(span_row, start, end)| {
                            *span_row == row && col >= *start && col <= *end
                        }));
                let bg_color = if selected { theme.selection } else { bg };
                let x = padding.left + i32::from(col) * cell_w;
                let y = padding.top + i32::from(row) * cell_h;
                if selected || bg_color != theme.background {
                    if let Some(dib) = dib {
                        dib.fill_rect(
                            x as usize,
                            y as usize,
                            cell_w as usize * usize::from(cell.width.max(1)),
                            cell_h as usize,
                            rgb_dib(bg_color),
                        );
                    } else {
                        let rect = Rect {
                            left: x,
                            top: y,
                            right: x + cell_w * i32::from(cell.width.max(1)),
                            bottom: y + cell_h,
                        };
                        // SAFETY: GDI handles and rect are valid for the paint cycle.
                        unsafe {
                            let brush = CreateSolidBrush(rgb_ref(bg_color));
                            FillRect(hdc, &rect, brush);
                            DeleteObject(brush);
                        }
                    }
                }
                if cell.text.is_empty() || cell.text == " " {
                    continue;
                }
                let mut chars = cell.text.chars();
                let first_char = chars.next();
                let single = first_char.is_some() && chars.next().is_none();
                if dib.is_some() && single {
                    let ch = first_char.expect("checked above");
                    let mut encoded = [0u16; 2];
                    let units = ch.encode_utf16(&mut encoded);
                    let font = glyph_font(theme, *font_px, fonts, glyph_fonts, hdc, units[0]);
                    if !font.is_null() {
                        let fg_ref = rgb_ref(fg);
                        let bg_ref = rgb_ref(bg_color);
                        let key = GlyphKey {
                            font: font as usize,
                            fg: fg_ref,
                            bg: bg_ref,
                            ch: ch as u32,
                            width: u16::from(cell.width),
                        };
                        if let Some(glyph) = glyph_cache.get(&key) {
                            if let Some(dib) = dib {
                                dib.copy_glyph(x as usize, y as usize, glyph);
                            }
                            continue;
                        }
                        let bytes = usize::from(cell.width.max(1))
                            .saturating_mul(cell_w as usize)
                            .saturating_mul(cell_h as usize)
                            .saturating_mul(4);
                        if glyph_cache.len() < GLYPH_CACHE_LIMIT
                            && *glyph_cache_bytes + bytes <= GLYPH_CACHE_MAX_BYTES
                            && let Some(glyph) = render_glyph_bitmap(
                                hdc,
                                font,
                                ch,
                                cell_w.saturating_mul(i32::from(cell.width.max(1))),
                                cell_h,
                                fg_ref,
                                bg_ref,
                            )
                        {
                            if let Some(dib) = dib {
                                dib.copy_glyph(x as usize, y as usize, &glyph);
                            }
                            *glyph_cache_bytes += glyph.pixels.len() * 4;
                            glyph_cache.insert(key, glyph);
                            continue;
                        }
                    }
                }
                let first = cell.text.encode_utf16().next().unwrap_or(b' ' as u16);
                let font = glyph_font(theme, *font_px, fonts, glyph_fonts, hdc, first);
                let color = rgb_ref(fg);
                // SAFETY: hdc and the RGB color are valid for the paint cycle.
                unsafe {
                    if color != last_color {
                        SetTextColor(hdc, color);
                        last_color = color;
                    }
                    if !font.is_null() && font != selected_font {
                        let previous = SelectObject(hdc, font);
                        if selected_font.is_null() {
                            previous_font = previous;
                        }
                        selected_font = font;
                    }
                    let mut stack = [0u16; 32];
                    let mut len = 0usize;
                    let mut overflow = false;
                    for unit in cell.text.encode_utf16() {
                        if len == stack.len() {
                            overflow = true;
                            break;
                        }
                        stack[len] = unit;
                        len += 1;
                    }
                    if overflow {
                        let units: Vec<u16> = cell.text.encode_utf16().collect();
                        TextOutW(hdc, x, y, units.as_ptr(), units.len() as i32);
                    } else {
                        TextOutW(hdc, x, y, stack.as_ptr(), len as i32);
                    }
                }
            }
        }
        if !selected_font.is_null() {
            // SAFETY: previous_font is the DC's selection before font switching.
            unsafe {
                SelectObject(hdc, previous_font);
            }
        }
    }
    // Kitty graphics composited at cell coordinates, clipped to each pane rectangle.
    if state.graphics.images.is_empty() {
        if cursor_in_region {
            paint_cursor(hdc, state, cell_w, cell_h, rows, cols, cursor_color);
        }
        return;
    }
    let panes = state.panes();
    let content = state.content_rect();
    let visible = state
        .graphics
        .visible_placements(panes, content, cell_w, cell_h);
    for image in visible {
        let Some(stored) = state.graphics.images.get(&image.image_id) else {
            continue;
        };
        let width = stored.width_px as usize;
        let height = stored.height_px as usize;
        if width == 0
            || height == 0
            || stored.bgra.len() < width.saturating_mul(height).saturating_mul(4)
        {
            continue;
        }
        let dest_x = padding.left + image.x_px;
        let dest_y = padding.top + image.y_px;
        let dest_w = image.width_px as i32;
        let dest_h = image.height_px as i32;
        let src_x = (image.source.x as usize).min(width.saturating_sub(1));
        let src_y_top = (image.source.y as usize).min(height.saturating_sub(1));
        let src_w = (image.source.width as usize).max(1).min(width - src_x);
        let src_h = (image.source.height as usize)
            .max(1)
            .min(height - src_y_top);
        let src_y = height - src_y_top - src_h;
        let info = BitmapInfo {
            header: BitmapInfoHeader {
                size: std::mem::size_of::<BitmapInfoHeader>() as u32,
                width: width as i32,
                height: height as i32,
                planes: 1,
                bit_count: 32,
                compression: 0,
                size_image: 0,
                x_pels_per_meter: 0,
                y_pels_per_meter: 0,
                clr_used: 0,
                clr_important: 0,
            },
            colors: [0],
        };
        // SAFETY: bgra matches the DIB dimensions and source crop is within the image.
        unsafe {
            StretchDIBits(
                hdc,
                dest_x,
                dest_y,
                dest_w,
                dest_h,
                src_x as i32,
                src_y as i32,
                src_w as i32,
                src_h as i32,
                stored.bgra.as_ptr().cast(),
                &info,
                DIB_RGB_COLORS,
                SRCCOPY,
            );
        }
    }
    if cursor_in_region {
        paint_cursor(hdc, state, cell_w, cell_h, rows, cols, cursor_color);
    }
}

fn drawable_cells(
    dib: Option<DibTarget>,
    cells: u16,
    cell_px: i32,
    vertical: bool,
    inset: i32,
) -> u16 {
    let Some(dib) = dib else {
        return cells;
    };
    let extent = if vertical { dib.height } else { dib.width };
    let inset = usize::try_from(inset).unwrap_or(0);
    let limit = extent.saturating_sub(inset);
    (limit / cell_px.max(1) as usize).min(usize::from(cells)) as u16
}

fn grid_cell_at(x: i32, y: i32, left: i32, top: i32, cell_w: i32, cell_h: i32) -> (u16, u16) {
    let col = ((x - left) / cell_w.max(1)).clamp(0, i32::from(u16::MAX)) as u16;
    let row = ((y - top) / cell_h.max(1)).clamp(0, i32::from(u16::MAX)) as u16;
    (row, col)
}

/// Map a client pixel position to a composed-grid cell and sub-cell pixel offset, clamped to the
/// grid bounds so pointer positions outside the grid stay in its edge cell.
fn grid_pointer(
    x: i32,
    y: i32,
    padding: Padding,
    cell_w: i32,
    cell_h: i32,
    cols: u16,
    rows: u16,
) -> PointerCell {
    let cw = cell_w.max(1);
    let ch = cell_h.max(1);
    let grid_w = i32::from(cols).saturating_mul(cw).max(1);
    let grid_h = i32::from(rows).saturating_mul(ch).max(1);
    let gx = (x - padding.left).clamp(0, grid_w - 1);
    let gy = (y - padding.top).clamp(0, grid_h - 1);
    PointerCell {
        row: (gy / ch).min(i32::from(u16::MAX)) as u16,
        col: (gx / cw).min(i32::from(u16::MAX)) as u16,
        offset_x_px: (gx % cw).min(i32::from(u16::MAX)) as u16,
        offset_y_px: (gy % ch).min(i32::from(u16::MAX)) as u16,
    }
}

/// Clamp a pointer position into the focused pane rectangle, snapping the pixel offset to the
/// pane edge cell when the cell was clamped.
fn clamp_pointer_to_pane(
    mut position: PointerCell,
    pane: CellRect,
    cell_w: i32,
    cell_h: i32,
) -> PointerCell {
    if pane.width == 0 || pane.height == 0 {
        return position;
    }
    let max_col = pane.x.saturating_add(pane.width - 1);
    let max_row = pane.y.saturating_add(pane.height - 1);
    let last_x = cell_w.max(1).saturating_sub(1).min(i32::from(u16::MAX)) as u16;
    let last_y = cell_h.max(1).saturating_sub(1).min(i32::from(u16::MAX)) as u16;
    if position.col < pane.x {
        position.col = pane.x;
        position.offset_x_px = 0;
    } else if position.col > max_col {
        position.col = max_col;
        position.offset_x_px = last_x;
    }
    if position.row < pane.y {
        position.row = pane.y;
        position.offset_y_px = 0;
    } else if position.row > max_row {
        position.row = max_row;
        position.offset_y_px = last_y;
    }
    position
}

/// Cell formats dedupe motion by cell; SGR-Pixels reports every pointer pixel change.
fn motion_changed(last: Option<PointerCell>, position: PointerCell, pixels: bool) -> bool {
    match last {
        None => true,
        Some(last) if pixels => last != position,
        Some(last) => last.row != position.row || last.col != position.col,
    }
}

fn grid_size_for_client(
    width: i32,
    height: i32,
    padding: Padding,
    cell_w: i32,
    cell_h: i32,
) -> (u16, u16) {
    let usable_w = width.saturating_sub(padding.horizontal()).max(1);
    let usable_h = height.saturating_sub(padding.vertical()).max(1);
    let cols = (usable_w / cell_w.max(1)).clamp(1, i32::from(u16::MAX)) as u16;
    let rows = (usable_h / cell_h.max(1)).clamp(1, i32::from(u16::MAX)) as u16;
    (cols, rows)
}

fn paint_cursor(
    hdc: Hdc,
    state: &WindowState,
    cell_w: i32,
    cell_h: i32,
    rows: u16,
    cols: u16,
    cursor_color: u32,
) {
    if let Some(cursor) = state.grid.cursor.as_ref()
        && cursor.visible
        && cursor.row < rows
        && cursor.col < cols
    {
        let padding = state.padding();
        let x = padding.left + i32::from(cursor.col) * cell_w;
        let y = padding.top + i32::from(cursor.row) * cell_h;
        let rect = match cursor.shape {
            sodium_proto::CursorShape::Block => Rect {
                left: x,
                top: y,
                right: x + cell_w,
                bottom: y + cell_h,
            },
            sodium_proto::CursorShape::Bar => Rect {
                left: x,
                top: y,
                right: x + 2.min(cell_w),
                bottom: y + cell_h,
            },
            sodium_proto::CursorShape::Underline => Rect {
                left: x,
                top: y + cell_h - 2,
                right: x + cell_w,
                bottom: y + cell_h,
            },
        };
        // SAFETY: GDI brush is created and deleted in the same paint cycle.
        unsafe {
            let brush = CreateSolidBrush(cursor_color);
            FillRect(hdc, &rect, brush);
            DeleteObject(brush);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sodium_core::config::{ChromePadding, Config};

    #[test]
    fn grid_pointer_reports_cell_and_subcell_offsets() {
        let padding = Padding {
            left: 2,
            top: 2,
            ..Padding::default()
        };
        assert_eq!(
            grid_pointer(2 + 25, 2 + 41, padding, 10, 20, 80, 24),
            PointerCell {
                row: 2,
                col: 2,
                offset_x_px: 5,
                offset_y_px: 1,
            }
        );
        assert_eq!(
            grid_pointer(-10, -10, padding, 10, 20, 80, 24),
            PointerCell {
                row: 0,
                col: 0,
                offset_x_px: 0,
                offset_y_px: 0,
            }
        );
        assert_eq!(
            grid_pointer(2 + 80 * 10, 2 + 24 * 20, padding, 10, 20, 80, 24),
            PointerCell {
                row: 23,
                col: 79,
                offset_x_px: 9,
                offset_y_px: 19,
            }
        );
    }

    #[test]
    fn clamp_pointer_to_pane_keeps_offsets_and_snaps_edges() {
        let pane = CellRect {
            x: 10,
            y: 1,
            width: 20,
            height: 10,
        };
        let inside = PointerCell {
            row: 5,
            col: 12,
            offset_x_px: 4,
            offset_y_px: 7,
        };
        assert_eq!(clamp_pointer_to_pane(inside, pane, 10, 20), inside);
        let left = PointerCell {
            row: 5,
            col: 3,
            offset_x_px: 8,
            offset_y_px: 7,
        };
        assert_eq!(
            clamp_pointer_to_pane(left, pane, 10, 20),
            PointerCell {
                row: 5,
                col: 10,
                offset_x_px: 0,
                offset_y_px: 7,
            }
        );
        let right = PointerCell {
            row: 5,
            col: 40,
            offset_x_px: 2,
            offset_y_px: 7,
        };
        assert_eq!(
            clamp_pointer_to_pane(right, pane, 10, 20),
            PointerCell {
                row: 5,
                col: 29,
                offset_x_px: 9,
                offset_y_px: 7,
            }
        );
        let below = PointerCell {
            row: 20,
            col: 12,
            offset_x_px: 4,
            offset_y_px: 3,
        };
        assert_eq!(
            clamp_pointer_to_pane(below, pane, 10, 20),
            PointerCell {
                row: 10,
                col: 12,
                offset_x_px: 4,
                offset_y_px: 19,
            }
        );
    }

    #[test]
    fn motion_changed_is_per_cell_unless_sgr_pixels() {
        let a = PointerCell {
            row: 1,
            col: 2,
            offset_x_px: 1,
            offset_y_px: 1,
        };
        let b = PointerCell {
            row: 1,
            col: 2,
            offset_x_px: 2,
            offset_y_px: 1,
        };
        let c = PointerCell {
            row: 1,
            col: 3,
            offset_x_px: 0,
            offset_y_px: 0,
        };
        assert!(motion_changed(None, a, false));
        assert!(!motion_changed(Some(a), b, false));
        assert!(motion_changed(Some(a), b, true));
        assert!(motion_changed(Some(a), c, false));
    }

    #[test]
    fn local_pasted_image_writes_temp_png_and_pastes_path() {
        let config = Config::default();
        let keymap = Keymap::from_config(&config.keys).expect("keymap");
        let (writer_tx, mut writer_rx) = unbounded_channel();
        let (switch_tx, _switch_rx) = unbounded_channel();
        let (_updates_tx, updates_rx) = channel(1);
        let mut state = WindowState::new(
            config,
            keymap,
            ConnectionSpec {
                session: "test".to_string(),
                ssh: None,
            },
            writer_tx,
            switch_tx,
            updates_rx,
        );
        let bytes = b"\x89PNG\r\n\x1a\nlocal-paste".to_vec();
        state.upload_pasted_image(bytes.clone());
        let (_, message) = writer_rx.try_recv().expect("paste paths message");
        let Message::PastePaths { paths } = message else {
            panic!("expected PastePaths, got {message:?}");
        };
        assert_eq!(paths.len(), 1);
        let path = PathBuf::from(&paths[0]);
        assert_eq!(std::fs::read(&path).expect("pasted file"), bytes);
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("");
        assert!(name.starts_with("pasted-image-") && name.ends_with(".png"));
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn copy_mode_messages_update_state_and_queue_clipboard_text() {
        let config = Config::default();
        let keymap = Keymap::from_config(&config.keys).expect("keymap");
        let (writer_tx, _writer_rx) = unbounded_channel();
        let (switch_tx, _switch_rx) = unbounded_channel();
        let (_updates_tx, updates_rx) = channel(1);
        let mut state = WindowState::new(
            config,
            keymap,
            ConnectionSpec {
                session: "test".to_string(),
                ssh: None,
            },
            writer_tx,
            switch_tx,
            updates_rx,
        );
        state.apply_message(Message::PaneLayout {
            panes: vec![
                sodium_proto::PaneRect {
                    row: 1,
                    col: 0,
                    rows: 20,
                    cols: 40,
                },
                sodium_proto::PaneRect {
                    row: 1,
                    col: 41,
                    rows: 20,
                    cols: 39,
                },
            ],
        });
        assert_eq!(
            state.panes(),
            &[
                CellRect {
                    x: 0,
                    y: 1,
                    width: 40,
                    height: 20,
                },
                CellRect {
                    x: 41,
                    y: 1,
                    width: 39,
                    height: 20,
                },
            ]
        );
        assert!(!state.copy_mode);
        state.apply_message(Message::CopyMode { active: true });
        assert!(state.copy_mode);
        state.apply_message(Message::Yanked {
            text: "alpha\nbravo".to_string(),
        });
        assert_eq!(state.pending_clipboard.as_deref(), Some("alpha\nbravo"));
        state.reset_for_switch();
        assert!(!state.copy_mode);
        assert!(state.pending_clipboard.is_none());
        assert!(state.panes().is_empty());
    }

    #[test]
    fn copy_mode_search_prompt_uses_slash_prefix_and_closes_on_exit() {
        let config = Config::default();
        let keymap = Keymap::from_config(&config.keys).expect("keymap");
        let (writer_tx, _writer_rx) = unbounded_channel();
        let (switch_tx, _switch_rx) = unbounded_channel();
        let (_updates_tx, updates_rx) = channel(1);
        let mut state = WindowState::new(
            config,
            keymap,
            ConnectionSpec {
                session: "test".to_string(),
                ssh: None,
            },
            writer_tx,
            switch_tx,
            updates_rx,
        );
        state.grid.cols = 20;
        state.grid.rows = 2;
        state.copy_mode = true;
        state.prompt = Some("target".to_string());
        state.prompt_kind = PromptKind::Search;
        let (_, cells) = state.overlay_status().expect("search prompt overlay");
        let text: String = cells
            .iter()
            .take(7)
            .map(|cell| cell.text.as_str())
            .collect();
        assert_eq!(text, "/target");
        state.apply_message(Message::CopyMode { active: false });
        assert!(state.prompt.is_none());
        assert_eq!(state.prompt_kind, PromptKind::Command);
        assert!(!state.copy_mode);
    }

    #[test]
    fn window_title_message_updates_state_and_falls_back_to_sodium() {
        let config = Config::default();
        let keymap = Keymap::from_config(&config.keys).expect("keymap");
        let (writer_tx, _writer_rx) = unbounded_channel();
        let (switch_tx, _switch_rx) = unbounded_channel();
        let (_updates_tx, updates_rx) = channel(1);
        let mut state = WindowState::new(
            config,
            keymap,
            ConnectionSpec {
                session: "test".to_string(),
                ssh: None,
            },
            writer_tx,
            switch_tx,
            updates_rx,
        );
        assert_eq!(state.window_title, "sodium");
        state.apply_message(Message::WindowTitle {
            title: "build logs".to_string(),
        });
        assert_eq!(state.window_title, "build logs");
        assert!(state.title_changed);
        state.title_changed = false;
        state.apply_message(Message::WindowTitle {
            title: "build logs".to_string(),
        });
        assert!(!state.title_changed);
        state.apply_message(Message::WindowTitle {
            title: String::new(),
        });
        assert_eq!(state.window_title, "sodium");
        assert!(state.title_changed);
    }

    #[test]
    fn damage_rows_coalesce_and_full_frame_resets_them() {
        let mut config = Config::default();
        config.chrome.padding = ChromePadding {
            top: 2,
            right: 16,
            bottom: 8,
            left: 4,
        };
        let keymap = Keymap::from_config(&config.keys).expect("keymap");
        let (writer_tx, _writer_rx) = unbounded_channel();
        let (switch_tx, _switch_rx) = unbounded_channel();
        let (_updates_tx, updates_rx) = channel(1);
        let mut state = WindowState::new(
            config,
            keymap,
            ConnectionSpec {
                session: "test".to_string(),
                ssh: None,
            },
            writer_tx,
            switch_tx,
            updates_rx,
        );
        state.grid.cols = 10;
        state.grid.rows = 6;
        state.grid.cells = vec![Cell::blank(Color::Default, Color::Default); 60];
        state.dirty = false;
        state.damage_rows.clear();

        state.apply_message(Message::Cells(sodium_proto::Cells {
            updates: vec![sodium_proto::RowUpdate {
                row: 1,
                col: 2,
                cells: vec![Cell::blank(Color::Default, Color::Default); 2],
            }],
        }));
        assert!(!state.dirty);
        let padding = state.padding();
        assert_eq!(
            padding,
            Padding {
                left: 4,
                top: 2,
                right: 16,
                bottom: 8,
            }
        );
        assert_eq!(
            state.take_damage_rects(padding, 10, 20),
            vec![Rect {
                left: 24,
                top: 22,
                right: 44,
                bottom: 42,
            }]
        );

        let cursor = |col| {
            Message::Cursor(sodium_proto::Cursor {
                visible: true,
                row: 0,
                col,
                shape: sodium_proto::CursorShape::Block,
            })
        };
        state.apply_message(cursor(5));
        state.apply_message(cursor(6));
        assert_eq!(
            state.take_damage_rects(padding, 10, 20),
            vec![Rect {
                left: 54,
                top: 2,
                right: 74,
                bottom: 22,
            }]
        );

        state.apply_message(Message::Cells(sodium_proto::Cells {
            updates: vec![sodium_proto::RowUpdate {
                row: 2,
                col: 0,
                cells: vec![Cell::blank(Color::Default, Color::Default); 10],
            }],
        }));
        state.apply_message(Message::Full(sodium_proto::Full {
            cols: 10,
            rows: 6,
            cells: vec![Cell::blank(Color::Default, Color::Default); 60],
        }));
        assert!(state.dirty);
        assert!(state.damage_rows.is_empty());
    }

    #[test]
    fn paint_region_snaps_to_full_cells() {
        let config = Config::default();
        let keymap = Keymap::from_config(&config.keys).expect("keymap");
        let (writer_tx, _writer_rx) = unbounded_channel();
        let (switch_tx, _switch_rx) = unbounded_channel();
        let (_updates_tx, updates_rx) = channel(1);
        let mut state = WindowState::new(
            config,
            keymap,
            ConnectionSpec {
                session: "test".to_string(),
                ssh: None,
            },
            writer_tx,
            switch_tx,
            updates_rx,
        );
        state.grid.cols = 10;
        state.grid.rows = 6;
        let (fill, rows, cols) = paint_region_for(
            &state,
            Rect {
                left: 25,
                top: 25,
                right: 26,
                bottom: 26,
            },
            Padding {
                left: 4,
                top: 4,
                right: 4,
                bottom: 4,
            },
            10,
            20,
            200,
            200,
        )
        .expect("paint region");
        assert_eq!(rows, 1..2);
        assert_eq!(cols, 2..3);
        assert_eq!(
            fill,
            Rect {
                left: 24,
                top: 24,
                right: 34,
                bottom: 44,
            }
        );
    }

    #[test]
    fn monospace_alias_expands_to_windows_monospace_fonts() {
        let theme = Theme::from_config(&Config::default());
        let families = effective_font_families(&theme);
        assert_eq!(families[0], "Cascadia Mono");
        assert!(families.iter().any(|family| family == "Consolas"));
        assert!(
            families
                .iter()
                .all(|family| !family.eq_ignore_ascii_case("monospace"))
        );
    }

    #[test]
    fn leader_pending_plain_key_stays_with_keymap() {
        assert!(!plain_key_bypasses_keymap(true, false, false, true));
        assert!(plain_key_bypasses_keymap(true, false, false, false));
        assert!(!plain_key_bypasses_keymap(true, true, false, false));
        assert!(!plain_key_bypasses_keymap(false, false, false, false));
    }

    #[test]
    fn shifted_semicolon_maps_to_colon_for_leader_prompt() {
        assert_eq!(
            vk_to_key(VK_OEM_1, false, false),
            Some((KeyCode::Char(b';'), true))
        );
        assert_eq!(
            vk_to_key(VK_OEM_1, true, false),
            Some((KeyCode::Char(b':'), true))
        );
        assert!(prompt_text_key(VK_OEM_1, false, false));
        assert!(!prompt_text_key(VK_OEM_1, true, false));
    }

    #[test]
    fn shifted_digits_and_punctuation_map_to_leader_tokens() {
        assert_eq!(
            vk_to_key(0x35, true, false),
            Some((KeyCode::Char(b'%'), true))
        );
        assert_eq!(
            vk_to_key(0x37, true, false),
            Some((KeyCode::Char(b'&'), true))
        );
        assert_eq!(
            vk_to_key(0x35, true, true),
            Some((KeyCode::Char(b'5'), false))
        );
        assert_eq!(
            vk_to_key(VK_OEM_4, true, false),
            Some((KeyCode::Char(b'{'), true))
        );
        assert_eq!(
            vk_to_key(VK_OEM_7, true, false),
            Some((KeyCode::Char(b'"'), true))
        );
    }

    #[test]
    fn grid_coordinates_and_client_size_respect_padding() {
        assert_eq!(grid_cell_at(0, 0, 8, 8, 10, 20), (0, 0));
        assert_eq!(grid_cell_at(8, 8, 8, 8, 10, 20), (0, 0));
        assert_eq!(grid_cell_at(18, 28, 8, 8, 10, 20), (1, 1));
        // left and top shift the grid origin independently
        assert_eq!(grid_cell_at(14, 26, 4, 20, 10, 10), (0, 1));
        let uniform = Padding {
            left: 8,
            top: 8,
            right: 8,
            bottom: 8,
        };
        assert_eq!(grid_size_for_client(116, 66, uniform, 10, 20), (10, 2));
        let zero = Padding::default();
        assert_eq!(grid_size_for_client(100, 50, zero, 10, 20), (10, 2));
        assert_eq!(grid_size_for_client(20, 20, uniform, 10, 20), (1, 1));
        let asymmetric = Padding {
            left: 4,
            top: 2,
            right: 12,
            bottom: 6,
        };
        // 116 - (4+12) = 100 -> 10 cols; 48 - (2+6) = 40 -> 2 rows
        assert_eq!(grid_size_for_client(116, 48, asymmetric, 10, 20), (10, 2));
    }

    #[test]
    fn zoom_steps_clamp_temporary_font_size() {
        assert_eq!(zoomed_font_size(13.0, ZOOM_STEP), 14.0);
        assert_eq!(zoomed_font_size(13.0, -ZOOM_STEP), 12.0);
        assert_eq!(zoomed_font_size(MAX_FONT_SIZE, ZOOM_STEP), MAX_FONT_SIZE);
        assert_eq!(zoomed_font_size(MIN_FONT_SIZE, -ZOOM_STEP), MIN_FONT_SIZE);
    }

    #[test]
    fn startup_metrics_are_usable_before_the_window_exists() {
        let metrics = startup_cell_metrics(&Config::default());
        assert!(metrics.width_milli_px > 0);
        assert!(metrics.height_milli_px > 0);
        assert!(metrics.pixels().0 > 0);
        assert!(metrics.pixels().1 > 0);
    }

    #[test]
    fn measured_cell_height_fits_the_default_font() {
        let theme = Theme::from_config(&Config::default());
        let measured = measure_font(&theme).expect("GDI font measurement");
        let (width, height) = measured.cell.pixels();
        assert!(width > 0);
        assert!(height >= measured.font_px);
        assert!(measured.cell.width_milli_px > 0);
        assert!(measured.cell.height_milli_px > 0);
    }

    #[test]
    fn dib_writes_clip_to_backbuffer_when_grid_is_stale() {
        let mut pixels = vec![0u32; 4 * 3 + 16];
        let guard_start = 4 * 3;
        let dib = DibTarget {
            bits: pixels.as_mut_ptr(),
            width: 4,
            height: 3,
        };
        assert_eq!(drawable_cells(Some(dib), 20, 10, false, 0), 0);
        let larger = DibTarget {
            bits: pixels.as_mut_ptr(),
            width: 100,
            height: 50,
        };
        assert_eq!(drawable_cells(Some(larger), 200, 10, false, 0), 10);
        assert_eq!(drawable_cells(Some(larger), 100, 22, true, 0), 2);
        assert_eq!(drawable_cells(Some(larger), 200, 10, false, 16), 8);
        assert_eq!(drawable_cells(Some(larger), 100, 22, true, 16), 1);
        assert_eq!(drawable_cells(Some(larger), 200, 10, false, 20), 8);
        assert_eq!(drawable_cells(Some(larger), 100, 22, true, 12), 1);
        dib.fill_rect(2, 2, 100, 100, 0x00ff_00ff);
        assert_eq!(pixels[2 * 4 + 2], 0x00ff_00ff);
        assert_eq!(pixels[2 * 4 + 3], 0x00ff_00ff);
        let glyph = GlyphBitmap {
            width: 4,
            height: 2,
            pixels: vec![0x00aa_0000; 8],
        };
        dib.copy_glyph(3, 2, &glyph);
        assert_eq!(pixels[2 * 4 + 3], 0x00aa_0000);
        assert!(pixels[guard_start..].iter().all(|pixel| *pixel == 0));
    }

    #[test]
    fn glyph_bitmap_renders_foreground_and_background() {
        let theme = Theme::from_config(&Config::default());
        let measured = measure_font(&theme).expect("GDI font measurement");
        let (cell_w, cell_h) = measured.cell.pixels();
        // SAFETY: a memory DC and a font handle are created and released in this test.
        let dc = unsafe { CreateCompatibleDC(std::ptr::null_mut()) };
        assert!(!dc.is_null());
        let family = effective_font_families(&theme)
            .into_iter()
            .next()
            .expect("font families are never empty");
        let font = create_named_font(&family, -i32::from(measured.font_px));
        assert!(!font.is_null());
        let glyph = render_glyph_bitmap(
            dc,
            font,
            'M',
            i32::from(cell_w),
            i32::from(cell_h),
            rgb_ref(theme.foreground),
            rgb_ref(theme.background),
        )
        .expect("glyph bitmap");
        assert_eq!(glyph.width, usize::from(cell_w));
        assert_eq!(glyph.height, usize::from(cell_h));
        assert_eq!(glyph.pixels.len(), glyph.width * glyph.height);
        assert!(
            glyph
                .pixels
                .iter()
                .any(|pixel| *pixel != rgb_dib(theme.background)),
            "glyph pixels must differ from the background"
        );
        // SAFETY: dc and font are owned handles created above and no longer selected.
        unsafe {
            DeleteObject(font);
            DeleteDC(dc);
        }
    }

    #[test]
    fn configured_family_keeps_priority_and_defaults_backstop() {
        let mut config = Config::default();
        config.font.family = "JetBrains Mono".to_string();
        config.font.fallback = vec!["Consolas".to_string()];
        let theme = Theme::from_config(&config);
        let families = effective_font_families(&theme);
        assert_eq!(families[0], "JetBrains Mono");
        assert_eq!(families[1], "Consolas");
        assert_eq!(families.last().map(String::as_str), Some("Courier New"));
    }
}
