//! Length-prefixed wire protocol shared by the daemon, clients and headless control.
//!
//! Std-only and synchronous. A frame is a 4-byte big-endian body length (maximum
//! [`MAX_FRAME_LEN`]), a 1-byte message tag and the payload.

use std::fmt;

pub const PROTOCOL_VERSION: u16 = 19;
pub const MAX_FRAME_LEN: usize = 16 * 1024 * 1024;
pub const MAX_CELL_TEXT_LEN: usize = 16 * 1024;
pub const MAX_UPLOAD_CHUNK_LEN: usize = 64 * 1024;
pub const TAB_BAR_ROWS: u8 = 1;

/// Error envelope codes.
pub mod error_code {
    pub const BAD_HANDSHAKE: u16 = 1;
    pub const INVALID_MESSAGE: u16 = 3;
    pub const UPLOAD_FAILED: u16 = 4;
    pub const SHELL_UNAVAILABLE: u16 = 5;
    pub const DAEMON_IO: u16 = 6;
    pub const SESSION_ENDED: u16 = 7;
}

/// `Hello.tabs_position` values.
pub mod tabs_position {
    pub const TOP: u8 = 0;
    pub const BOTTOM: u8 = 1;
}

/// Cell attribute bits.
pub mod attrs {
    pub const BOLD: u16 = 1 << 0;
    pub const ITALIC: u16 = 1 << 1;
    pub const UNDERLINE: u16 = 1 << 2;
    pub const REVERSE: u16 = 1 << 3;
    pub const STRIKETHROUGH: u16 = 1 << 4;
    pub const BLINK: u16 = 1 << 5;
    pub const DIM: u16 = 1 << 6;
    pub const SELECTION: u16 = 1 << 7;
}

/// Client-reported terminal cell size in thousandths of a pixel, preserving
/// fractional rendered cell metrics through DPI-aware measurement.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CellMetrics {
    pub width_milli_px: u32,
    pub height_milli_px: u32,
}

impl CellMetrics {
    pub const fn from_px(width: u16, height: u16) -> Self {
        Self {
            width_milli_px: width as u32 * 1000,
            height_milli_px: height as u32 * 1000,
        }
    }

    pub const fn from_milli_px(width_milli_px: u32, height_milli_px: u32) -> Self {
        Self {
            width_milli_px,
            height_milli_px,
        }
    }

    /// Pixel cell dimensions rounded to the nearest integer (zero stays zero).
    pub const fn pixels(self) -> (u16, u16) {
        (
            round_milli(self.width_milli_px),
            round_milli(self.height_milli_px),
        )
    }
}

const fn round_milli(value: u32) -> u16 {
    let whole = value / 1000;
    let rounded = whole + if value % 1000 >= 500 { 1 } else { 0 };
    if rounded > u16::MAX as u32 {
        u16::MAX
    } else {
        rounded as u16
    }
}

/// Padded client grid area in physical pixels, including any sub-cell remainder.
/// Split orientation uses this with the cell grid dimensions to measure the
/// actual rendered share of each pane.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ViewportMetrics {
    pub width_px: u32,
    pub height_px: u32,
}

/// Direction for keyboard/CLI pane resize.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaneResizeDirection {
    Left,
    Right,
    Up,
    Down,
}

impl PaneResizeDirection {
    pub const fn as_u8(self) -> u8 {
        match self {
            Self::Left => 0,
            Self::Right => 1,
            Self::Up => 2,
            Self::Down => 3,
        }
    }

    pub const fn from_u8(value: u8) -> Option<Self> {
        match value {
            0 => Some(Self::Left),
            1 => Some(Self::Right),
            2 => Some(Self::Up),
            3 => Some(Self::Down),
            _ => None,
        }
    }
}

/// Direction for layout-order pane swapping.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaneSwapDirection {
    Up,
    Down,
}

impl PaneSwapDirection {
    pub const fn as_u8(self) -> u8 {
        match self {
            Self::Up => 0,
            Self::Down => 1,
        }
    }

    pub const fn from_u8(value: u8) -> Option<Self> {
        match value {
            0 => Some(Self::Up),
            1 => Some(Self::Down),
            _ => None,
        }
    }
}

/// Modifier bits carried by `Key` and `PaneKey`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Mods(pub u8);

impl Mods {
    pub const CTRL: Mods = Mods(1 << 0);
    pub const ALT: Mods = Mods(1 << 1);
    pub const SHIFT: Mods = Mods(1 << 2);
    pub const MASK: u8 = 0b111;

    pub const fn bits(self) -> u8 {
        self.0
    }

    pub const fn contains(self, other: Mods) -> bool {
        self.0 & other.0 == other.0
    }

    pub const fn union(self, other: Mods) -> Mods {
        Mods(self.0 | other.0)
    }
}

/// Mouse event action sent to a mouse-reporting terminal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseAction {
    Press,
    Release,
    Motion,
}

/// Mouse buttons understood by the native client and terminal encoder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseButton {
    Left,
    Right,
    Middle,
    WheelUp,
    WheelDown,
}

/// One mouse event for the focused pane.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MouseEvent {
    pub action: MouseAction,
    pub button: Option<MouseButton>,
    pub mods: Mods,
    pub row: u16,
    pub col: u16,
    /// Horizontal pixel offset inside the cell (0..cell width).
    pub offset_x_px: u16,
    /// Vertical pixel offset inside the cell (0..cell height).
    pub offset_y_px: u16,
}

/// Active pane mouse-reporting state and pane rectangle in composed cells.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MouseTracking {
    pub enabled: bool,
    /// Any-event tracking (DEC 1003): the client may send hover motion with no button.
    pub hover: bool,
    /// SGR-Pixels format (DEC 1016): sub-cell offsets are meaningful and motion is per pixel.
    pub pixels: bool,
    pub row: u16,
    pub col: u16,
    pub rows: u16,
    pub cols: u16,
}

/// One visible pane's inner rectangle in composed-grid cells.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PaneRect {
    pub row: u16,
    pub col: u16,
    pub rows: u16,
    pub cols: u16,
}

/// One visible pane's inner rectangle and absolute scroll view in composed-grid cells.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PaneView {
    pub row: u16,
    pub col: u16,
    pub rows: u16,
    pub cols: u16,
    /// Absolute line shown at `row` (0 is the oldest scrollback line).
    pub top: u32,
    /// Total scrollback lines available for this pane.
    pub scrollback: u32,
}

/// One key token from the reduced chord grammar plus the protocol keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyCode {
    Char(u8),
    Enter,
    Tab,
    Backspace,
    Escape,
    Space,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
    Insert,
    Delete,
    F(u8),
}

impl KeyCode {
    pub const F1: KeyCode = KeyCode::F(1);
    pub const F12: KeyCode = KeyCode::F(12);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Color {
    Default,
    Indexed(u8),
    Rgb(u8, u8, u8),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cell {
    /// Empty for a wide-character spacer.
    pub text: String,
    /// 0, 1 or 2 cells wide.
    pub width: u8,
    pub fg: Color,
    pub bg: Color,
    pub attrs: u16,
}

impl Cell {
    pub fn blank(fg: Color, bg: Color) -> Self {
        Self {
            text: String::new(),
            width: 1,
            fg,
            bg,
            attrs: 0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CursorShape {
    Block,
    Bar,
    Underline,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowUpdate {
    pub row: u16,
    pub col: u16,
    pub cells: Vec<Cell>,
}

/// Client keymap actions that map to protocol commands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    NewTab,
    NewPane,
    SelectTab(u16),
    CloseTab,
    NextPane,
    FocusPaneLeft,
    FocusPaneRight,
    FocusPaneUp,
    FocusPaneDown,
    ClosePane,
    Detach,
    NextTab,
    PrevTab,
    ToggleZoom,
    NewFloatingPane,
    ResizePane {
        direction: PaneResizeDirection,
        cells: u16,
    },
    SwapPane {
        direction: PaneSwapDirection,
    },
    CopyMode,
    ScrollUp,
    ScrollDown,
    ScrollTop,
    ScrollBottom,
}

/// One client copy-mode command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CopyModeAction {
    Up,
    Down,
    Left,
    Right,
    LineStart,
    LineEnd,
    PageUp,
    PageDown,
    HalfPageUp,
    HalfPageDown,
    HistoryTop,
    HistoryBottom,
    ScreenTop,
    ScreenMiddle,
    ScreenBottom,
    BeginSelection,
    LineSelection,
    ToggleRectangle,
    ClearSelection,
    Yank,
    Cancel,
    WordForward,
    WordBackward,
    WordEnd,
    SearchNext,
    SearchPrevious,
}

impl CopyModeAction {
    fn as_u8(self) -> u8 {
        match self {
            Self::Up => 0,
            Self::Down => 1,
            Self::Left => 2,
            Self::Right => 3,
            Self::LineStart => 4,
            Self::LineEnd => 5,
            Self::PageUp => 6,
            Self::PageDown => 7,
            Self::HalfPageUp => 8,
            Self::HalfPageDown => 9,
            Self::HistoryTop => 10,
            Self::HistoryBottom => 11,
            Self::ScreenTop => 12,
            Self::ScreenMiddle => 13,
            Self::ScreenBottom => 14,
            Self::BeginSelection => 15,
            Self::LineSelection => 16,
            Self::ToggleRectangle => 17,
            Self::ClearSelection => 18,
            Self::Yank => 19,
            Self::Cancel => 20,
            Self::WordForward => 21,
            Self::WordBackward => 22,
            Self::WordEnd => 23,
            Self::SearchNext => 24,
            Self::SearchPrevious => 25,
        }
    }

    fn from_u8(value: u8) -> Option<Self> {
        Some(match value {
            0 => Self::Up,
            1 => Self::Down,
            2 => Self::Left,
            3 => Self::Right,
            4 => Self::LineStart,
            5 => Self::LineEnd,
            6 => Self::PageUp,
            7 => Self::PageDown,
            8 => Self::HalfPageUp,
            9 => Self::HalfPageDown,
            10 => Self::HistoryTop,
            11 => Self::HistoryBottom,
            12 => Self::ScreenTop,
            13 => Self::ScreenMiddle,
            14 => Self::ScreenBottom,
            15 => Self::BeginSelection,
            16 => Self::LineSelection,
            17 => Self::ToggleRectangle,
            18 => Self::ClearSelection,
            19 => Self::Yank,
            20 => Self::Cancel,
            21 => Self::WordForward,
            22 => Self::WordBackward,
            23 => Self::WordEnd,
            24 => Self::SearchNext,
            25 => Self::SearchPrevious,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hello {
    pub version: u16,
    pub session: String,
    pub cols: u16,
    pub rows: u16,
    pub cell_metrics: CellMetrics,
    pub viewport: ViewportMetrics,
    pub tabs_position: u8,
    pub kitty_graphics: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HelloOk {
    pub tab_bar_rows: u8,
    pub warning: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Full {
    pub cols: u16,
    pub rows: u16,
    pub cells: Vec<Cell>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cells {
    pub updates: Vec<RowUpdate>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cursor {
    pub visible: bool,
    pub row: u16,
    pub col: u16,
    pub shape: CursorShape,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resize {
    pub cols: u16,
    pub rows: u16,
    pub cell_metrics: CellMetrics,
    pub viewport: ViewportMetrics,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UploadStart {
    pub id: u32,
    pub name: String,
    pub sha256: [u8; 32],
    pub len: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GraphicsImage {
    pub id: u32,
    pub width_px: u32,
    pub height_px: u32,
    pub total_len: u32,
    pub offset: u32,
    pub bytes: Vec<u8>,
    pub done: bool,
}

/// Kitty graphics draw layer, mirroring libghostty's render-state image layers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GraphicsLayer {
    #[default]
    BelowBackground,
    BelowText,
    AboveText,
}

impl GraphicsLayer {
    pub const fn as_u8(self) -> u8 {
        match self {
            Self::BelowBackground => 0,
            Self::BelowText => 1,
            Self::AboveText => 2,
        }
    }

    pub const fn from_u8(value: u8) -> Option<Self> {
        match value {
            0 => Some(Self::BelowBackground),
            1 => Some(Self::BelowText),
            2 => Some(Self::AboveText),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GraphicsPlace {
    pub image_id: u32,
    pub placement_id: u32,
    pub row: i32,
    pub col: i32,
    pub cols: u32,
    pub rows: u32,
    pub off_x_px: i32,
    pub off_y_px: i32,
    pub pixel_width: u32,
    pub pixel_height: u32,
    pub source_x: u32,
    pub source_y: u32,
    pub source_width: u32,
    pub source_height: u32,
    pub z: i32,
    pub layer: GraphicsLayer,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GraphicsRemove {
    pub image_id: u32,
    pub placement_id: Option<u32>,
    pub remove_image: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UploadResult {
    pub id: u32,
    pub ok: bool,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error {
    pub code: u16,
    pub message: String,
}

impl Error {
    pub fn new(code: u16, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ControlRequest {
    pub id: u32,
    pub action: ControlAction,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ControlAction {
    SessionNew {
        name: String,
    },
    SessionList,
    SessionKill {
        name: String,
    },
    TabList {
        session: String,
    },
    TabNew {
        session: String,
    },
    TabSelect {
        session: String,
        index: u16,
    },
    TabClose {
        session: String,
        index: u16,
    },
    PaneList {
        session: String,
    },
    PaneNew {
        session: String,
    },
    PaneNewFloating {
        session: String,
    },
    PaneZoom {
        session: String,
        pane: Option<u32>,
    },
    PaneResize {
        session: String,
        pane: Option<u32>,
        direction: PaneResizeDirection,
        cells: u16,
    },
    PaneSwap {
        session: String,
        pane: Option<u32>,
        direction: PaneSwapDirection,
    },
    PaneSelect {
        session: String,
        pane: u32,
    },
    PaneClose {
        session: String,
        pane: u32,
    },
    PaneInput {
        session: String,
        pane: Option<u32>,
        bytes: Vec<u8>,
    },
    PaneKey {
        session: String,
        pane: Option<u32>,
        mods: Mods,
        key: KeyCode,
    },
    PaneCapture {
        session: String,
        pane: Option<u32>,
        lines: Option<u32>,
    },
    SessionRename {
        name: String,
        new_name: String,
    },
    TabRename {
        session: String,
        index: Option<u16>,
        title: String,
    },
    Command {
        session: String,
        line: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionInfo {
    pub name: String,
    pub panes: u16,
    pub attached: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TabInfo {
    pub index: u16,
    pub active: bool,
    pub panes: u16,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaneInfo {
    pub id: u32,
    pub tab_index: u16,
    pub focused: bool,
    pub pid: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ControlValue {
    None,
    Pane(u32),
    TabPane { tab: u16, pane: u32 },
    Sessions(Vec<SessionInfo>),
    Tabs(Vec<TabInfo>),
    Panes(Vec<PaneInfo>),
    Text(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ControlResult {
    pub id: u32,
    pub ok: bool,
    pub value: ControlValue,
    pub error: Option<String>,
}

/// Every message in both directions. Tags are unique across the whole protocol.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Message {
    Hello(Hello),
    Input {
        bytes: Vec<u8>,
    },
    Key {
        mods: Mods,
        key: KeyCode,
    },
    Command(Command),
    Resize(Resize),
    Scroll {
        delta_lines: i32,
    },
    Paste {
        text: String,
    },
    PastePaths {
        paths: Vec<String>,
    },
    FocusPane {
        row: u16,
        col: u16,
    },
    Mouse(MouseEvent),
    MouseTracking(MouseTracking),
    CommandLine {
        line: String,
    },
    CommandResult {
        ok: bool,
        message: String,
        detach: bool,
    },
    SessionRenamed {
        name: String,
    },
    ReloadConfig,
    TabsPosition {
        position: u8,
    },
    WindowTitle {
        title: String,
    },
    CopyModeAction(CopyModeAction),
    CopyModeSearch {
        query: String,
    },
    CopyMode {
        active: bool,
    },
    Yanked {
        text: String,
    },
    PaneLayout {
        panes: Vec<PaneRect>,
    },
    PaneViews {
        panes: Vec<PaneView>,
    },
    CopySelection {
        first_line: u32,
        first_col: u16,
        last_line: u32,
        last_col: u16,
    },
    UploadStart(UploadStart),
    UploadChunk {
        id: u32,
        bytes: Vec<u8>,
    },
    UploadEnd {
        id: u32,
    },
    HelloOk(HelloOk),
    Full(Full),
    Cells(Cells),
    Cursor(Cursor),
    GraphicsImage(GraphicsImage),
    GraphicsPlace(GraphicsPlace),
    GraphicsRemove(GraphicsRemove),
    UploadResult(UploadResult),
    ControlHello {
        version: u16,
    },
    ControlOk {
        version: u16,
    },
    ControlRequest(ControlRequest),
    ControlResult(ControlResult),
    Error(Error),
}

impl Message {
    fn tag(&self) -> u8 {
        match self {
            Message::Hello(_) => 1,
            Message::Input { .. } => 2,
            Message::Key { .. } => 3,
            Message::Command(_) => 4,
            Message::Resize(_) => 5,
            Message::Scroll { .. } => 6,
            Message::Paste { .. } => 23,
            Message::PastePaths { .. } => 24,
            Message::FocusPane { .. } => 25,
            Message::Mouse(_) => 26,
            Message::MouseTracking(_) => 27,
            Message::CommandLine { .. } => 28,
            Message::CommandResult { .. } => 29,
            Message::SessionRenamed { .. } => 30,
            Message::ReloadConfig => 31,
            Message::TabsPosition { .. } => 32,
            Message::WindowTitle { .. } => 33,
            Message::CopyModeAction(_) => 34,
            Message::CopyModeSearch { .. } => 40,
            Message::CopyMode { .. } => 35,
            Message::Yanked { .. } => 36,
            Message::PaneLayout { .. } => 37,
            Message::CopySelection { .. } => 38,
            Message::PaneViews { .. } => 39,
            Message::UploadStart(_) => 7,
            Message::UploadChunk { .. } => 8,
            Message::UploadEnd { .. } => 9,
            Message::HelloOk(_) => 10,
            Message::Full(_) => 11,
            Message::Cells(_) => 12,
            Message::Cursor(_) => 13,
            Message::GraphicsImage(_) => 14,
            Message::GraphicsPlace(_) => 15,
            Message::GraphicsRemove(_) => 16,
            Message::UploadResult(_) => 17,
            Message::ControlHello { .. } => 18,
            Message::ControlOk { .. } => 19,
            Message::ControlRequest(_) => 20,
            Message::ControlResult(_) => 21,
            Message::Error(_) => 22,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProtoError {
    Truncated,
    Oversized,
    TrailingBytes,
    UnknownTag(u8),
    InvalidPayload(String),
}

impl fmt::Display for ProtoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ProtoError::Truncated => write!(f, "truncated frame"),
            ProtoError::Oversized => write!(f, "oversized frame"),
            ProtoError::TrailingBytes => write!(f, "trailing bytes"),
            ProtoError::UnknownTag(tag) => write!(f, "unknown message tag {tag}"),
            ProtoError::InvalidPayload(detail) => write!(f, "invalid payload: {detail}"),
        }
    }
}

impl std::error::Error for ProtoError {}

/// Encode a message body (tag + payload, without the frame length prefix).
pub fn encode_body(message: &Message) -> Vec<u8> {
    let mut writer = Writer::default();
    writer.u8(message.tag());
    match message {
        Message::Hello(hello) => {
            writer.u16(hello.version);
            writer.string(&hello.session);
            writer.u16(hello.cols);
            writer.u16(hello.rows);
            writer.u32(hello.cell_metrics.width_milli_px);
            writer.u32(hello.cell_metrics.height_milli_px);
            writer.u32(hello.viewport.width_px);
            writer.u32(hello.viewport.height_px);
            writer.u8(hello.tabs_position);
            writer.bool(hello.kitty_graphics);
        }
        Message::Input { bytes } => writer.bytes(bytes),
        Message::Key { mods, key } => {
            writer.u8(mods.bits());
            writer.key(*key);
        }
        Message::Command(command) => writer.command(*command),
        Message::Resize(resize) => {
            writer.u16(resize.cols);
            writer.u16(resize.rows);
            writer.u32(resize.cell_metrics.width_milli_px);
            writer.u32(resize.cell_metrics.height_milli_px);
            writer.u32(resize.viewport.width_px);
            writer.u32(resize.viewport.height_px);
        }
        Message::Scroll { delta_lines } => writer.i32(*delta_lines),
        Message::Paste { text } => writer.string(text),
        Message::PastePaths { paths } => {
            writer.u32(paths.len() as u32);
            for path in paths {
                writer.string(path);
            }
        }
        Message::FocusPane { row, col } => {
            writer.u16(*row);
            writer.u16(*col);
        }
        Message::Mouse(event) => {
            writer.u8(match event.action {
                MouseAction::Press => 0,
                MouseAction::Release => 1,
                MouseAction::Motion => 2,
            });
            writer.u8(match event.button {
                None => 0,
                Some(MouseButton::Left) => 1,
                Some(MouseButton::Right) => 2,
                Some(MouseButton::Middle) => 3,
                Some(MouseButton::WheelUp) => 4,
                Some(MouseButton::WheelDown) => 5,
            });
            writer.u8(event.mods.bits());
            writer.u16(event.row);
            writer.u16(event.col);
            writer.u16(event.offset_x_px);
            writer.u16(event.offset_y_px);
        }
        Message::MouseTracking(tracking) => {
            writer.bool(tracking.enabled);
            writer.bool(tracking.hover);
            writer.bool(tracking.pixels);
            writer.u16(tracking.row);
            writer.u16(tracking.col);
            writer.u16(tracking.rows);
            writer.u16(tracking.cols);
        }
        Message::CommandLine { line } => writer.string(line),
        Message::CommandResult {
            ok,
            message,
            detach,
        } => {
            writer.bool(*ok);
            writer.string(message);
            writer.bool(*detach);
        }
        Message::SessionRenamed { name } => writer.string(name),
        Message::ReloadConfig => {}
        Message::TabsPosition { position } => writer.u8(*position),
        Message::WindowTitle { title } => writer.string(title),
        Message::CopyModeAction(action) => writer.u8(action.as_u8()),
        Message::CopyModeSearch { query } => writer.string(query),
        Message::CopyMode { active } => writer.bool(*active),
        Message::Yanked { text } => writer.string(text),
        Message::PaneLayout { panes } => {
            writer.u16(panes.len() as u16);
            for pane in panes {
                writer.u16(pane.row);
                writer.u16(pane.col);
                writer.u16(pane.rows);
                writer.u16(pane.cols);
            }
        }
        Message::PaneViews { panes } => {
            writer.u16(panes.len() as u16);
            for pane in panes {
                writer.u16(pane.row);
                writer.u16(pane.col);
                writer.u16(pane.rows);
                writer.u16(pane.cols);
                writer.u32(pane.top);
                writer.u32(pane.scrollback);
            }
        }
        Message::CopySelection {
            first_line,
            first_col,
            last_line,
            last_col,
        } => {
            writer.u32(*first_line);
            writer.u16(*first_col);
            writer.u32(*last_line);
            writer.u16(*last_col);
        }
        Message::UploadStart(start) => {
            writer.u32(start.id);
            writer.string(&start.name);
            writer.raw(&start.sha256);
            writer.u64(start.len);
        }
        Message::UploadChunk { id, bytes } => {
            writer.u32(*id);
            writer.bytes(bytes);
        }
        Message::UploadEnd { id } => writer.u32(*id),
        Message::HelloOk(ok) => {
            writer.u8(ok.tab_bar_rows);
            writer.opt_string(ok.warning.as_deref());
        }
        Message::Full(full) => {
            writer.u16(full.cols);
            writer.u16(full.rows);
            writer.u32(full.cells.len() as u32);
            for cell in &full.cells {
                writer.cell(cell);
            }
        }
        Message::Cells(cells) => {
            writer.u32(cells.updates.len() as u32);
            for update in &cells.updates {
                writer.u16(update.row);
                writer.u16(update.col);
                writer.u32(update.cells.len() as u32);
                for cell in &update.cells {
                    writer.cell(cell);
                }
            }
        }
        Message::Cursor(cursor) => {
            writer.bool(cursor.visible);
            writer.u16(cursor.row);
            writer.u16(cursor.col);
            writer.u8(match cursor.shape {
                CursorShape::Block => 0,
                CursorShape::Bar => 1,
                CursorShape::Underline => 2,
            });
        }
        Message::GraphicsImage(image) => {
            writer.u32(image.id);
            writer.u32(image.width_px);
            writer.u32(image.height_px);
            writer.u32(image.total_len);
            writer.u32(image.offset);
            writer.bytes(&image.bytes);
            writer.bool(image.done);
        }
        Message::GraphicsPlace(place) => {
            writer.u32(place.image_id);
            writer.u32(place.placement_id);
            writer.i32(place.row);
            writer.i32(place.col);
            writer.u32(place.cols);
            writer.u32(place.rows);
            writer.i32(place.off_x_px);
            writer.i32(place.off_y_px);
            writer.u32(place.pixel_width);
            writer.u32(place.pixel_height);
            writer.u32(place.source_x);
            writer.u32(place.source_y);
            writer.u32(place.source_width);
            writer.u32(place.source_height);
            writer.i32(place.z);
            writer.u8(place.layer.as_u8());
        }
        Message::GraphicsRemove(remove) => {
            writer.u32(remove.image_id);
            writer.opt_u32(remove.placement_id);
            writer.bool(remove.remove_image);
        }
        Message::UploadResult(result) => {
            writer.u32(result.id);
            writer.bool(result.ok);
            writer.string(&result.message);
        }
        Message::ControlHello { version } | Message::ControlOk { version } => {
            writer.u16(*version);
        }
        Message::ControlRequest(request) => {
            writer.u32(request.id);
            writer.control_action(&request.action);
        }
        Message::ControlResult(result) => {
            writer.u32(result.id);
            writer.bool(result.ok);
            writer.control_value(&result.value);
            writer.opt_string(result.error.as_deref());
        }
        Message::Error(error) => {
            writer.u16(error.code);
            writer.string(&error.message);
        }
    }
    writer.into_inner()
}

/// Decode a message body (tag + payload, without the frame length prefix).
pub fn decode_body(body: &[u8]) -> Result<Message, ProtoError> {
    let mut reader = Reader::new(body);
    let tag = reader.u8()?;
    let message = match tag {
        1 => Message::Hello(Hello {
            version: reader.u16()?,
            session: reader.string()?,
            cols: reader.u16()?,
            rows: reader.u16()?,
            cell_metrics: CellMetrics {
                width_milli_px: reader.u32()?,
                height_milli_px: reader.u32()?,
            },
            viewport: ViewportMetrics {
                width_px: reader.u32()?,
                height_px: reader.u32()?,
            },
            tabs_position: reader.u8()?,
            kitty_graphics: reader.bool()?,
        }),
        2 => Message::Input {
            bytes: reader.bytes()?,
        },
        3 => Message::Key {
            mods: reader.mods()?,
            key: reader.key()?,
        },
        4 => Message::Command(reader.command()?),
        5 => Message::Resize(Resize {
            cols: reader.u16()?,
            rows: reader.u16()?,
            cell_metrics: CellMetrics {
                width_milli_px: reader.u32()?,
                height_milli_px: reader.u32()?,
            },
            viewport: ViewportMetrics {
                width_px: reader.u32()?,
                height_px: reader.u32()?,
            },
        }),
        6 => Message::Scroll {
            delta_lines: reader.i32()?,
        },
        23 => Message::Paste {
            text: reader.string()?,
        },
        24 => {
            let count = reader.u32()? as usize;
            let mut paths = Vec::new();
            paths
                .try_reserve_exact(count)
                .map_err(|_| ProtoError::InvalidPayload("path count too large".into()))?;
            for _ in 0..count {
                paths.push(reader.string()?);
            }
            Message::PastePaths { paths }
        }
        25 => Message::FocusPane {
            row: reader.u16()?,
            col: reader.u16()?,
        },
        26 => {
            let action = match reader.u8()? {
                0 => MouseAction::Press,
                1 => MouseAction::Release,
                2 => MouseAction::Motion,
                other => {
                    return Err(ProtoError::InvalidPayload(format!(
                        "unknown mouse action {other}"
                    )));
                }
            };
            let button = match reader.u8()? {
                0 => None,
                1 => Some(MouseButton::Left),
                2 => Some(MouseButton::Right),
                3 => Some(MouseButton::Middle),
                4 => Some(MouseButton::WheelUp),
                5 => Some(MouseButton::WheelDown),
                other => {
                    return Err(ProtoError::InvalidPayload(format!(
                        "unknown mouse button {other}"
                    )));
                }
            };
            let mods = reader.mods()?;
            let row = reader.u16()?;
            let col = reader.u16()?;
            let offset_x_px = reader.u16()?;
            let offset_y_px = reader.u16()?;
            Message::Mouse(MouseEvent {
                action,
                button,
                mods,
                row,
                col,
                offset_x_px,
                offset_y_px,
            })
        }
        27 => Message::MouseTracking(MouseTracking {
            enabled: reader.bool()?,
            hover: reader.bool()?,
            pixels: reader.bool()?,
            row: reader.u16()?,
            col: reader.u16()?,
            rows: reader.u16()?,
            cols: reader.u16()?,
        }),
        28 => Message::CommandLine {
            line: reader.string()?,
        },
        29 => Message::CommandResult {
            ok: reader.bool()?,
            message: reader.string()?,
            detach: reader.bool()?,
        },
        30 => Message::SessionRenamed {
            name: reader.string()?,
        },
        31 => Message::ReloadConfig,
        32 => Message::TabsPosition {
            position: reader.u8()?,
        },
        33 => Message::WindowTitle {
            title: reader.string()?,
        },
        34 => {
            Message::CopyModeAction(CopyModeAction::from_u8(reader.u8()?).ok_or_else(|| {
                ProtoError::InvalidPayload("unknown copy mode action".to_string())
            })?)
        }
        35 => Message::CopyMode {
            active: reader.bool()?,
        },
        40 => Message::CopyModeSearch {
            query: reader.string()?,
        },
        36 => Message::Yanked {
            text: reader.string()?,
        },
        37 => {
            let count = usize::from(reader.u16()?);
            if count > 256 {
                return Err(ProtoError::InvalidPayload(
                    "too many pane rects".to_string(),
                ));
            }
            let mut panes = Vec::with_capacity(count);
            for _ in 0..count {
                panes.push(PaneRect {
                    row: reader.u16()?,
                    col: reader.u16()?,
                    rows: reader.u16()?,
                    cols: reader.u16()?,
                });
            }
            Message::PaneLayout { panes }
        }
        38 => Message::CopySelection {
            first_line: reader.u32()?,
            first_col: reader.u16()?,
            last_line: reader.u32()?,
            last_col: reader.u16()?,
        },
        39 => {
            let count = usize::from(reader.u16()?);
            if count > 256 {
                return Err(ProtoError::InvalidPayload(
                    "too many pane views".to_string(),
                ));
            }
            let mut panes = Vec::with_capacity(count);
            for _ in 0..count {
                panes.push(PaneView {
                    row: reader.u16()?,
                    col: reader.u16()?,
                    rows: reader.u16()?,
                    cols: reader.u16()?,
                    top: reader.u32()?,
                    scrollback: reader.u32()?,
                });
            }
            Message::PaneViews { panes }
        }
        7 => Message::UploadStart(UploadStart {
            id: reader.u32()?,
            name: reader.string()?,
            sha256: reader.array32()?,
            len: reader.u64()?,
        }),
        8 => Message::UploadChunk {
            id: reader.u32()?,
            bytes: reader.bytes()?,
        },
        9 => Message::UploadEnd { id: reader.u32()? },
        10 => Message::HelloOk(HelloOk {
            tab_bar_rows: reader.u8()?,
            warning: reader.opt_string()?,
        }),
        11 => {
            let cols = reader.u16()?;
            let rows = reader.u16()?;
            let count = reader.u32()? as usize;
            let cells = reader.cells(count)?;
            Message::Full(Full { cols, rows, cells })
        }
        12 => {
            let count = reader.u32()? as usize;
            let mut updates = Vec::new();
            updates
                .try_reserve_exact(count)
                .map_err(|_| ProtoError::InvalidPayload("row update count too large".into()))?;
            for _ in 0..count {
                let row = reader.u16()?;
                let col = reader.u16()?;
                let cell_count = reader.u32()? as usize;
                let cells = reader.cells(cell_count)?;
                updates.push(RowUpdate { row, col, cells });
            }
            Message::Cells(Cells { updates })
        }
        13 => Message::Cursor(Cursor {
            visible: reader.bool()?,
            row: reader.u16()?,
            col: reader.u16()?,
            shape: reader.cursor_shape()?,
        }),
        14 => {
            let id = reader.u32()?;
            let width_px = reader.u32()?;
            let height_px = reader.u32()?;
            let total_len = reader.u32()?;
            let offset = reader.u32()?;
            let bytes = reader.bytes()?;
            let done = reader.bool()?;
            Message::GraphicsImage(GraphicsImage {
                id,
                width_px,
                height_px,
                total_len,
                offset,
                bytes,
                done,
            })
        }
        15 => Message::GraphicsPlace(GraphicsPlace {
            image_id: reader.u32()?,
            placement_id: reader.u32()?,
            row: reader.i32()?,
            col: reader.i32()?,
            cols: reader.u32()?,
            rows: reader.u32()?,
            off_x_px: reader.i32()?,
            off_y_px: reader.i32()?,
            pixel_width: reader.u32()?,
            pixel_height: reader.u32()?,
            source_x: reader.u32()?,
            source_y: reader.u32()?,
            source_width: reader.u32()?,
            source_height: reader.u32()?,
            z: reader.i32()?,
            layer: GraphicsLayer::from_u8(reader.u8()?)
                .ok_or_else(|| ProtoError::InvalidPayload("unknown graphics layer".to_string()))?,
        }),
        16 => Message::GraphicsRemove(GraphicsRemove {
            image_id: reader.u32()?,
            placement_id: reader.opt_u32()?,
            remove_image: reader.bool()?,
        }),
        17 => Message::UploadResult(UploadResult {
            id: reader.u32()?,
            ok: reader.bool()?,
            message: reader.string()?,
        }),
        18 => Message::ControlHello {
            version: reader.u16()?,
        },
        19 => Message::ControlOk {
            version: reader.u16()?,
        },
        20 => Message::ControlRequest(ControlRequest {
            id: reader.u32()?,
            action: reader.control_action()?,
        }),
        21 => Message::ControlResult(ControlResult {
            id: reader.u32()?,
            ok: reader.bool()?,
            value: reader.control_value()?,
            error: reader.opt_string()?,
        }),
        22 => Message::Error(Error {
            code: reader.u16()?,
            message: reader.string()?,
        }),
        other => return Err(ProtoError::UnknownTag(other)),
    };
    reader.finish()?;
    Ok(message)
}

/// Encode a complete frame: 4-byte big-endian body length + tag + payload.
pub fn encode_frame(message: &Message) -> Vec<u8> {
    let body = encode_body(message);
    assert!(
        body.len() <= MAX_FRAME_LEN,
        "protocol frame exceeds MAX_FRAME_LEN"
    );
    let mut frame = Vec::with_capacity(4 + body.len());
    frame.extend_from_slice(&(body.len() as u32).to_be_bytes());
    frame.extend_from_slice(&body);
    frame
}

/// Decode exactly one complete frame, rejecting truncation, oversize and trailing bytes.
pub fn decode_frame(frame: &[u8]) -> Result<Message, ProtoError> {
    if frame.len() < 4 {
        return Err(ProtoError::Truncated);
    }
    let len = u32::from_be_bytes([frame[0], frame[1], frame[2], frame[3]]) as usize;
    if len > MAX_FRAME_LEN {
        return Err(ProtoError::Oversized);
    }
    if len == 0 {
        return Err(ProtoError::InvalidPayload("empty frame body".into()));
    }
    let total = 4usize.checked_add(len).ok_or(ProtoError::Oversized)?;
    if frame.len() < total {
        return Err(ProtoError::Truncated);
    }
    if frame.len() > total {
        return Err(ProtoError::TrailingBytes);
    }
    decode_body(&frame[4..])
}

#[derive(Default)]
struct Writer {
    buf: Vec<u8>,
}

impl Writer {
    fn into_inner(self) -> Vec<u8> {
        self.buf
    }

    fn raw(&mut self, bytes: &[u8]) {
        self.buf.extend_from_slice(bytes);
    }

    fn u8(&mut self, value: u8) {
        self.buf.push(value);
    }

    fn bool(&mut self, value: bool) {
        self.u8(u8::from(value));
    }

    fn u16(&mut self, value: u16) {
        self.raw(&value.to_be_bytes());
    }

    fn u32(&mut self, value: u32) {
        self.raw(&value.to_be_bytes());
    }

    fn u64(&mut self, value: u64) {
        self.raw(&value.to_be_bytes());
    }

    fn i32(&mut self, value: i32) {
        self.raw(&value.to_be_bytes());
    }

    fn bytes(&mut self, value: &[u8]) {
        self.u32(value.len() as u32);
        self.raw(value);
    }

    fn string(&mut self, value: &str) {
        self.bytes(value.as_bytes());
    }

    fn opt_string(&mut self, value: Option<&str>) {
        match value {
            Some(text) => {
                self.u8(1);
                self.string(text);
            }
            None => self.u8(0),
        }
    }

    fn opt_u32(&mut self, value: Option<u32>) {
        match value {
            Some(number) => {
                self.u8(1);
                self.u32(number);
            }
            None => self.u8(0),
        }
    }

    fn color(&mut self, color: Color) {
        match color {
            Color::Default => self.u8(0),
            Color::Indexed(index) => {
                self.u8(1);
                self.u8(index);
            }
            Color::Rgb(r, g, b) => {
                self.u8(2);
                self.u8(r);
                self.u8(g);
                self.u8(b);
            }
        }
    }

    fn cell(&mut self, cell: &Cell) {
        self.string(&cell.text);
        self.u8(cell.width);
        self.color(cell.fg);
        self.color(cell.bg);
        self.u16(cell.attrs);
    }

    fn key(&mut self, key: KeyCode) {
        match key {
            KeyCode::Char(byte) => {
                self.u8(0);
                self.u8(byte);
            }
            KeyCode::Enter => self.u8(1),
            KeyCode::Tab => self.u8(2),
            KeyCode::Backspace => self.u8(3),
            KeyCode::Escape => self.u8(4),
            KeyCode::Space => self.u8(5),
            KeyCode::Up => self.u8(6),
            KeyCode::Down => self.u8(7),
            KeyCode::Left => self.u8(8),
            KeyCode::Right => self.u8(9),
            KeyCode::Home => self.u8(10),
            KeyCode::End => self.u8(11),
            KeyCode::PageUp => self.u8(12),
            KeyCode::PageDown => self.u8(13),
            KeyCode::Insert => self.u8(14),
            KeyCode::Delete => self.u8(15),
            KeyCode::F(number) => {
                self.u8(16);
                self.u8(number);
            }
        }
    }

    fn command(&mut self, command: Command) {
        match command {
            Command::NewTab => self.u8(0),
            Command::NewPane => self.u8(1),
            Command::SelectTab(index) => {
                self.u8(2);
                self.u16(index);
            }
            Command::CloseTab => self.u8(3),
            Command::NextPane => self.u8(4),
            Command::ClosePane => self.u8(5),
            Command::Detach => self.u8(6),
            Command::NextTab => self.u8(7),
            Command::PrevTab => self.u8(8),
            Command::FocusPaneLeft => self.u8(9),
            Command::FocusPaneRight => self.u8(10),
            Command::FocusPaneUp => self.u8(11),
            Command::FocusPaneDown => self.u8(12),
            Command::ToggleZoom => self.u8(13),
            Command::NewFloatingPane => self.u8(14),
            Command::ResizePane { direction, cells } => {
                self.u8(15);
                self.u8(direction.as_u8());
                self.u16(cells);
            }
            Command::SwapPane { direction } => {
                self.u8(16);
                self.u8(direction.as_u8());
            }
            Command::CopyMode => self.u8(17),
            Command::ScrollUp => self.u8(18),
            Command::ScrollDown => self.u8(19),
            Command::ScrollTop => self.u8(20),
            Command::ScrollBottom => self.u8(21),
        }
    }

    fn control_action(&mut self, action: &ControlAction) {
        match action {
            ControlAction::SessionNew { name } => {
                self.u8(0);
                self.string(name);
            }
            ControlAction::SessionList => self.u8(1),
            ControlAction::SessionKill { name } => {
                self.u8(2);
                self.string(name);
            }
            ControlAction::TabList { session } => {
                self.u8(3);
                self.string(session);
            }
            ControlAction::TabNew { session } => {
                self.u8(4);
                self.string(session);
            }
            ControlAction::TabSelect { session, index } => {
                self.u8(5);
                self.string(session);
                self.u16(*index);
            }
            ControlAction::TabClose { session, index } => {
                self.u8(6);
                self.string(session);
                self.u16(*index);
            }
            ControlAction::PaneList { session } => {
                self.u8(7);
                self.string(session);
            }
            ControlAction::PaneNew { session } => {
                self.u8(8);
                self.string(session);
            }
            ControlAction::PaneNewFloating { session } => {
                self.u8(17);
                self.string(session);
            }
            ControlAction::PaneZoom { session, pane } => {
                self.u8(18);
                self.string(session);
                self.opt_u32(*pane);
            }
            ControlAction::PaneResize {
                session,
                pane,
                direction,
                cells,
            } => {
                self.u8(19);
                self.string(session);
                self.opt_u32(*pane);
                self.u8(direction.as_u8());
                self.u16(*cells);
            }
            ControlAction::PaneSwap {
                session,
                pane,
                direction,
            } => {
                self.u8(20);
                self.string(session);
                self.opt_u32(*pane);
                self.u8(direction.as_u8());
            }
            ControlAction::PaneSelect { session, pane } => {
                self.u8(9);
                self.string(session);
                self.u32(*pane);
            }
            ControlAction::PaneClose { session, pane } => {
                self.u8(10);
                self.string(session);
                self.u32(*pane);
            }
            ControlAction::PaneInput {
                session,
                pane,
                bytes,
            } => {
                self.u8(11);
                self.string(session);
                self.opt_u32(*pane);
                self.bytes(bytes);
            }
            ControlAction::PaneKey {
                session,
                pane,
                mods,
                key,
            } => {
                self.u8(12);
                self.string(session);
                self.opt_u32(*pane);
                self.u8(mods.bits());
                self.key(*key);
            }
            ControlAction::PaneCapture {
                session,
                pane,
                lines,
            } => {
                self.u8(13);
                self.string(session);
                self.opt_u32(*pane);
                match lines {
                    Some(lines) => {
                        self.u8(1);
                        self.u32(*lines);
                    }
                    None => self.u8(0),
                }
            }
            ControlAction::SessionRename { name, new_name } => {
                self.u8(14);
                self.string(name);
                self.string(new_name);
            }
            ControlAction::TabRename {
                session,
                index,
                title,
            } => {
                self.u8(15);
                self.string(session);
                match index {
                    Some(index) => {
                        self.u8(1);
                        self.u16(*index);
                    }
                    None => self.u8(0),
                }
                self.string(title);
            }
            ControlAction::Command { session, line } => {
                self.u8(16);
                self.string(session);
                self.string(line);
            }
        }
    }

    fn control_value(&mut self, value: &ControlValue) {
        match value {
            ControlValue::None => self.u8(0),
            ControlValue::Pane(pane) => {
                self.u8(1);
                self.u32(*pane);
            }
            ControlValue::TabPane { tab, pane } => {
                self.u8(2);
                self.u16(*tab);
                self.u32(*pane);
            }
            ControlValue::Sessions(sessions) => {
                self.u8(3);
                self.u32(sessions.len() as u32);
                for info in sessions {
                    self.string(&info.name);
                    self.u16(info.panes);
                    self.bool(info.attached);
                }
            }
            ControlValue::Tabs(tabs) => {
                self.u8(4);
                self.u32(tabs.len() as u32);
                for info in tabs {
                    self.u16(info.index);
                    self.bool(info.active);
                    self.u16(info.panes);
                }
            }
            ControlValue::Panes(panes) => {
                self.u8(5);
                self.u32(panes.len() as u32);
                for info in panes {
                    self.u32(info.id);
                    self.u16(info.tab_index);
                    self.bool(info.focused);
                    self.u32(info.pid);
                }
            }
            ControlValue::Text(text) => {
                self.u8(6);
                self.string(text);
            }
        }
    }
}

struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn finish(&self) -> Result<(), ProtoError> {
        if self.pos == self.data.len() {
            Ok(())
        } else {
            Err(ProtoError::TrailingBytes)
        }
    }

    fn take(&mut self, len: usize) -> Result<&'a [u8], ProtoError> {
        let end = self.pos.checked_add(len).ok_or(ProtoError::Truncated)?;
        if end > self.data.len() {
            return Err(ProtoError::Truncated);
        }
        let slice = &self.data[self.pos..end];
        self.pos = end;
        Ok(slice)
    }

    fn u8(&mut self) -> Result<u8, ProtoError> {
        Ok(self.take(1)?[0])
    }

    fn bool(&mut self) -> Result<bool, ProtoError> {
        match self.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            other => Err(ProtoError::InvalidPayload(format!(
                "invalid boolean byte {other}"
            ))),
        }
    }

    fn u16(&mut self) -> Result<u16, ProtoError> {
        let bytes = self.take(2)?;
        Ok(u16::from_be_bytes([bytes[0], bytes[1]]))
    }

    fn u32(&mut self) -> Result<u32, ProtoError> {
        let bytes = self.take(4)?;
        Ok(u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    fn u64(&mut self) -> Result<u64, ProtoError> {
        let bytes = self.take(8)?;
        Ok(u64::from_be_bytes([
            bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
        ]))
    }

    fn i32(&mut self) -> Result<i32, ProtoError> {
        let bytes = self.take(4)?;
        Ok(i32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    fn array32(&mut self) -> Result<[u8; 32], ProtoError> {
        let bytes = self.take(32)?;
        let mut array = [0u8; 32];
        array.copy_from_slice(bytes);
        Ok(array)
    }

    fn bytes(&mut self) -> Result<Vec<u8>, ProtoError> {
        let len = self.u32()? as usize;
        Ok(self.take(len)?.to_vec())
    }

    fn string(&mut self) -> Result<String, ProtoError> {
        let bytes = self.bytes()?;
        String::from_utf8(bytes)
            .map_err(|_| ProtoError::InvalidPayload("invalid UTF-8 string".into()))
    }

    fn opt_string(&mut self) -> Result<Option<String>, ProtoError> {
        match self.u8()? {
            0 => Ok(None),
            1 => Ok(Some(self.string()?)),
            other => Err(ProtoError::InvalidPayload(format!(
                "invalid option flag {other}"
            ))),
        }
    }

    fn opt_u32(&mut self) -> Result<Option<u32>, ProtoError> {
        match self.u8()? {
            0 => Ok(None),
            1 => Ok(Some(self.u32()?)),
            other => Err(ProtoError::InvalidPayload(format!(
                "invalid option flag {other}"
            ))),
        }
    }

    fn mods(&mut self) -> Result<Mods, ProtoError> {
        let bits = self.u8()?;
        if bits & !Mods::MASK != 0 {
            return Err(ProtoError::InvalidPayload(format!(
                "unknown modifier bits {bits:#04x}"
            )));
        }
        Ok(Mods(bits))
    }

    fn color(&mut self) -> Result<Color, ProtoError> {
        match self.u8()? {
            0 => Ok(Color::Default),
            1 => Ok(Color::Indexed(self.u8()?)),
            2 => Ok(Color::Rgb(self.u8()?, self.u8()?, self.u8()?)),
            other => Err(ProtoError::InvalidPayload(format!(
                "unknown color tag {other}"
            ))),
        }
    }

    fn cell(&mut self) -> Result<Cell, ProtoError> {
        let text = self.string()?;
        if text.len() > MAX_CELL_TEXT_LEN {
            return Err(ProtoError::InvalidPayload("cell text too long".into()));
        }
        let width = self.u8()?;
        if width > 2 {
            return Err(ProtoError::InvalidPayload(format!(
                "invalid cell width {width}"
            )));
        }
        let fg = self.color()?;
        let bg = self.color()?;
        let attrs = self.u16()?;
        Ok(Cell {
            text,
            width,
            fg,
            bg,
            attrs,
        })
    }

    fn cells(&mut self, count: usize) -> Result<Vec<Cell>, ProtoError> {
        if count.saturating_mul(7) > self.data.len() - self.pos {
            return Err(ProtoError::Truncated);
        }
        let mut cells = Vec::new();
        cells
            .try_reserve_exact(count)
            .map_err(|_| ProtoError::InvalidPayload("cell count too large".into()))?;
        for _ in 0..count {
            cells.push(self.cell()?);
        }
        Ok(cells)
    }

    fn key(&mut self) -> Result<KeyCode, ProtoError> {
        match self.u8()? {
            0 => Ok(KeyCode::Char(self.u8()?)),
            1 => Ok(KeyCode::Enter),
            2 => Ok(KeyCode::Tab),
            3 => Ok(KeyCode::Backspace),
            4 => Ok(KeyCode::Escape),
            5 => Ok(KeyCode::Space),
            6 => Ok(KeyCode::Up),
            7 => Ok(KeyCode::Down),
            8 => Ok(KeyCode::Left),
            9 => Ok(KeyCode::Right),
            10 => Ok(KeyCode::Home),
            11 => Ok(KeyCode::End),
            12 => Ok(KeyCode::PageUp),
            13 => Ok(KeyCode::PageDown),
            14 => Ok(KeyCode::Insert),
            15 => Ok(KeyCode::Delete),
            16 => {
                let number = self.u8()?;
                if !(1..=12).contains(&number) {
                    return Err(ProtoError::InvalidPayload(format!(
                        "invalid function key F{number}"
                    )));
                }
                Ok(KeyCode::F(number))
            }
            other => Err(ProtoError::UnknownTag(other)),
        }
    }

    fn cursor_shape(&mut self) -> Result<CursorShape, ProtoError> {
        match self.u8()? {
            0 => Ok(CursorShape::Block),
            1 => Ok(CursorShape::Bar),
            2 => Ok(CursorShape::Underline),
            other => Err(ProtoError::InvalidPayload(format!(
                "unknown cursor shape {other}"
            ))),
        }
    }

    fn command(&mut self) -> Result<Command, ProtoError> {
        match self.u8()? {
            0 => Ok(Command::NewTab),
            1 => Ok(Command::NewPane),
            2 => Ok(Command::SelectTab(self.u16()?)),
            3 => Ok(Command::CloseTab),
            4 => Ok(Command::NextPane),
            5 => Ok(Command::ClosePane),
            6 => Ok(Command::Detach),
            7 => Ok(Command::NextTab),
            8 => Ok(Command::PrevTab),
            9 => Ok(Command::FocusPaneLeft),
            10 => Ok(Command::FocusPaneRight),
            11 => Ok(Command::FocusPaneUp),
            12 => Ok(Command::FocusPaneDown),
            13 => Ok(Command::ToggleZoom),
            14 => Ok(Command::NewFloatingPane),
            15 => {
                let direction = PaneResizeDirection::from_u8(self.u8()?).ok_or_else(|| {
                    ProtoError::InvalidPayload("invalid resize direction".to_string())
                })?;
                let cells = self.u16()?;
                Ok(Command::ResizePane { direction, cells })
            }
            16 => {
                let direction = PaneSwapDirection::from_u8(self.u8()?).ok_or_else(|| {
                    ProtoError::InvalidPayload("invalid swap direction".to_string())
                })?;
                Ok(Command::SwapPane { direction })
            }
            17 => Ok(Command::CopyMode),
            18 => Ok(Command::ScrollUp),
            19 => Ok(Command::ScrollDown),
            20 => Ok(Command::ScrollTop),
            21 => Ok(Command::ScrollBottom),
            other => Err(ProtoError::UnknownTag(other)),
        }
    }

    fn control_action(&mut self) -> Result<ControlAction, ProtoError> {
        match self.u8()? {
            0 => Ok(ControlAction::SessionNew {
                name: self.string()?,
            }),
            1 => Ok(ControlAction::SessionList),
            2 => Ok(ControlAction::SessionKill {
                name: self.string()?,
            }),
            3 => Ok(ControlAction::TabList {
                session: self.string()?,
            }),
            4 => Ok(ControlAction::TabNew {
                session: self.string()?,
            }),
            5 => Ok(ControlAction::TabSelect {
                session: self.string()?,
                index: self.u16()?,
            }),
            6 => Ok(ControlAction::TabClose {
                session: self.string()?,
                index: self.u16()?,
            }),
            7 => Ok(ControlAction::PaneList {
                session: self.string()?,
            }),
            8 => Ok(ControlAction::PaneNew {
                session: self.string()?,
            }),
            17 => Ok(ControlAction::PaneNewFloating {
                session: self.string()?,
            }),
            18 => Ok(ControlAction::PaneZoom {
                session: self.string()?,
                pane: self.opt_u32()?,
            }),
            19 => Ok(ControlAction::PaneResize {
                session: self.string()?,
                pane: self.opt_u32()?,
                direction: PaneResizeDirection::from_u8(self.u8()?).ok_or_else(|| {
                    ProtoError::InvalidPayload("invalid resize direction".to_string())
                })?,
                cells: self.u16()?,
            }),
            20 => Ok(ControlAction::PaneSwap {
                session: self.string()?,
                pane: self.opt_u32()?,
                direction: PaneSwapDirection::from_u8(self.u8()?).ok_or_else(|| {
                    ProtoError::InvalidPayload("invalid swap direction".to_string())
                })?,
            }),
            9 => Ok(ControlAction::PaneSelect {
                session: self.string()?,
                pane: self.u32()?,
            }),
            10 => Ok(ControlAction::PaneClose {
                session: self.string()?,
                pane: self.u32()?,
            }),
            11 => Ok(ControlAction::PaneInput {
                session: self.string()?,
                pane: self.opt_u32()?,
                bytes: self.bytes()?,
            }),
            12 => {
                let session = self.string()?;
                if self.data.len() - self.pos < 2 {
                    return Err(ProtoError::Truncated);
                }
                let pane = self.opt_u32()?;
                let mods = self.mods()?;
                let key = self.key()?;
                Ok(ControlAction::PaneKey {
                    session,
                    pane,
                    mods,
                    key,
                })
            }
            13 => {
                let session = self.string()?;
                let pane = self.opt_u32()?;
                let lines = match self.u8()? {
                    0 => None,
                    1 => Some(self.u32()?),
                    other => {
                        return Err(ProtoError::InvalidPayload(format!(
                            "invalid option flag {other}"
                        )));
                    }
                };
                Ok(ControlAction::PaneCapture {
                    session,
                    pane,
                    lines,
                })
            }
            14 => Ok(ControlAction::SessionRename {
                name: self.string()?,
                new_name: self.string()?,
            }),
            15 => {
                let session = self.string()?;
                let index = match self.u8()? {
                    0 => None,
                    1 => Some(self.u16()?),
                    other => {
                        return Err(ProtoError::InvalidPayload(format!(
                            "invalid option flag {other}"
                        )));
                    }
                };
                let title = self.string()?;
                Ok(ControlAction::TabRename {
                    session,
                    index,
                    title,
                })
            }
            16 => Ok(ControlAction::Command {
                session: self.string()?,
                line: self.string()?,
            }),
            other => Err(ProtoError::UnknownTag(other)),
        }
    }

    fn control_value(&mut self) -> Result<ControlValue, ProtoError> {
        match self.u8()? {
            0 => Ok(ControlValue::None),
            1 => Ok(ControlValue::Pane(self.u32()?)),
            2 => Ok(ControlValue::TabPane {
                tab: self.u16()?,
                pane: self.u32()?,
            }),
            3 => {
                let count = self.u32()? as usize;
                let mut sessions = Vec::new();
                sessions
                    .try_reserve_exact(count)
                    .map_err(|_| ProtoError::InvalidPayload("session count too large".into()))?;
                for _ in 0..count {
                    sessions.push(SessionInfo {
                        name: self.string()?,
                        panes: self.u16()?,
                        attached: self.bool()?,
                    });
                }
                Ok(ControlValue::Sessions(sessions))
            }
            4 => {
                let count = self.u32()? as usize;
                let mut tabs = Vec::new();
                tabs.try_reserve_exact(count)
                    .map_err(|_| ProtoError::InvalidPayload("tab count too large".into()))?;
                for _ in 0..count {
                    tabs.push(TabInfo {
                        index: self.u16()?,
                        active: self.bool()?,
                        panes: self.u16()?,
                    });
                }
                Ok(ControlValue::Tabs(tabs))
            }
            5 => {
                let count = self.u32()? as usize;
                let mut panes = Vec::new();
                panes
                    .try_reserve_exact(count)
                    .map_err(|_| ProtoError::InvalidPayload("pane count too large".into()))?;
                for _ in 0..count {
                    panes.push(PaneInfo {
                        id: self.u32()?,
                        tab_index: self.u16()?,
                        focused: self.bool()?,
                        pid: self.u32()?,
                    });
                }
                Ok(ControlValue::Panes(panes))
            }
            6 => Ok(ControlValue::Text(self.string()?)),
            other => Err(ProtoError::UnknownTag(other)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roundtrip(message: Message) {
        let frame = encode_frame(&message);
        let len = u32::from_be_bytes([frame[0], frame[1], frame[2], frame[3]]) as usize;
        assert_eq!(len, frame.len() - 4);
        assert_eq!(decode_frame(&frame), Ok(message));
    }

    fn sample_cell() -> Cell {
        Cell {
            text: "é".to_string(),
            width: 2,
            fg: Color::Indexed(200),
            bg: Color::Rgb(1, 2, 3),
            attrs: attrs::BOLD | attrs::ITALIC | attrs::UNDERLINE | attrs::REVERSE,
        }
    }

    #[test]
    fn roundtrips_every_message() {
        roundtrip(Message::Hello(Hello {
            version: PROTOCOL_VERSION,
            session: "default".to_string(),
            cols: 120,
            rows: 40,
            cell_metrics: CellMetrics::from_px(9, 18),
            viewport: ViewportMetrics {
                width_px: 1350,
                height_px: 697,
            },
            tabs_position: tabs_position::BOTTOM,
            kitty_graphics: true,
        }));
        roundtrip(Message::Input {
            bytes: vec![0, 1, 2, 255],
        });
        roundtrip(Message::Key {
            mods: Mods::CTRL.union(Mods::ALT).union(Mods::SHIFT),
            key: KeyCode::Char(b'c'),
        });
        roundtrip(Message::Key {
            mods: Mods::default(),
            key: KeyCode::F(12),
        });
        for command in [
            Command::NewTab,
            Command::NewPane,
            Command::SelectTab(9),
            Command::CloseTab,
            Command::NextPane,
            Command::FocusPaneLeft,
            Command::FocusPaneRight,
            Command::FocusPaneUp,
            Command::FocusPaneDown,
            Command::ClosePane,
            Command::Detach,
            Command::NextTab,
            Command::PrevTab,
            Command::ToggleZoom,
            Command::NewFloatingPane,
            Command::ResizePane {
                direction: PaneResizeDirection::Left,
                cells: 5,
            },
            Command::SwapPane {
                direction: PaneSwapDirection::Down,
            },
            Command::CopyMode,
            Command::ScrollUp,
            Command::ScrollDown,
            Command::ScrollTop,
            Command::ScrollBottom,
        ] {
            roundtrip(Message::Command(command));
        }
        roundtrip(Message::Resize(Resize {
            cols: 80,
            rows: 24,
            cell_metrics: CellMetrics::from_milli_px(8600, 23000),
            viewport: ViewportMetrics {
                width_px: 720,
                height_px: 552,
            },
        }));
        roundtrip(Message::Scroll { delta_lines: -17 });
        roundtrip(Message::Scroll { delta_lines: 0 });
        roundtrip(Message::Paste {
            text: "hello\nworld".to_string(),
        });
        roundtrip(Message::PastePaths {
            paths: vec!["C:\\Temp\\a b.txt".to_string(), "/tmp/c".to_string()],
        });
        roundtrip(Message::FocusPane { row: 4, col: 9 });
        roundtrip(Message::Mouse(MouseEvent {
            action: MouseAction::Press,
            button: Some(MouseButton::Left),
            mods: Mods::CTRL.union(Mods::SHIFT),
            row: 4,
            col: 9,
            offset_x_px: 3,
            offset_y_px: 7,
        }));
        roundtrip(Message::Mouse(MouseEvent {
            action: MouseAction::Motion,
            button: None,
            mods: Mods::default(),
            row: 0,
            col: 0,
            offset_x_px: 0,
            offset_y_px: 0,
        }));
        roundtrip(Message::CommandLine {
            line: "rename-tab build".to_string(),
        });
        roundtrip(Message::CommandResult {
            ok: true,
            message: "renamed".to_string(),
            detach: false,
        });
        roundtrip(Message::CommandResult {
            ok: false,
            message: "unknown command 'x'".to_string(),
            detach: true,
        });
        roundtrip(Message::SessionRenamed {
            name: "renamed".to_string(),
        });
        roundtrip(Message::ReloadConfig);
        roundtrip(Message::TabsPosition {
            position: tabs_position::BOTTOM,
        });
        roundtrip(Message::WindowTitle {
            title: "build logs".to_string(),
        });
        roundtrip(Message::CopyMode { active: true });
        roundtrip(Message::CopyMode { active: false });
        roundtrip(Message::CopyModeSearch {
            query: "alpha beta".to_string(),
        });
        roundtrip(Message::Yanked {
            text: "alpha\nbravo".to_string(),
        });
        roundtrip(Message::PaneLayout {
            panes: vec![
                PaneRect {
                    row: 1,
                    col: 0,
                    rows: 20,
                    cols: 40,
                },
                PaneRect {
                    row: 1,
                    col: 41,
                    rows: 20,
                    cols: 39,
                },
            ],
        });
        roundtrip(Message::PaneViews {
            panes: vec![PaneView {
                row: 1,
                col: 41,
                rows: 20,
                cols: 39,
                top: 7,
                scrollback: 42,
            }],
        });
        roundtrip(Message::CopySelection {
            first_line: 12,
            first_col: 3,
            last_line: 40,
            last_col: 17,
        });
        roundtrip(Message::MouseTracking(MouseTracking {
            enabled: true,
            hover: true,
            pixels: true,
            row: 1,
            col: 0,
            rows: 20,
            cols: 80,
        }));
        roundtrip(Message::UploadStart(UploadStart {
            id: 42,
            name: "file.txt".to_string(),
            sha256: [7u8; 32],
            len: 123_456_789_012,
        }));
        roundtrip(Message::UploadChunk {
            id: 42,
            bytes: vec![1, 2, 3, 4],
        });
        roundtrip(Message::UploadEnd { id: 42 });
        roundtrip(Message::HelloOk(HelloOk {
            tab_bar_rows: TAB_BAR_ROWS,
            warning: None,
        }));
        roundtrip(Message::HelloOk(HelloOk {
            tab_bar_rows: TAB_BAR_ROWS,
            warning: Some("configured shell missing".to_string()),
        }));
        roundtrip(Message::Full(Full {
            cols: 2,
            rows: 2,
            cells: vec![
                sample_cell(),
                Cell::blank(Color::Default, Color::Rgb(0, 0, 0)),
                Cell {
                    text: String::new(),
                    width: 0,
                    fg: Color::Rgb(255, 255, 255),
                    bg: Color::Indexed(3),
                    attrs: attrs::STRIKETHROUGH | attrs::BLINK | attrs::DIM,
                },
                sample_cell(),
            ],
        }));
        roundtrip(Message::Cells(Cells {
            updates: vec![
                RowUpdate {
                    row: 0,
                    col: 1,
                    cells: vec![sample_cell()],
                },
                RowUpdate {
                    row: 39,
                    col: 0,
                    cells: vec![Cell::blank(Color::Default, Color::Default)],
                },
            ],
        }));
        for shape in [CursorShape::Block, CursorShape::Bar, CursorShape::Underline] {
            roundtrip(Message::Cursor(Cursor {
                visible: true,
                row: 12,
                col: 4,
                shape,
            }));
        }
        roundtrip(Message::Cursor(Cursor {
            visible: false,
            row: 0,
            col: 0,
            shape: CursorShape::Block,
        }));
        roundtrip(Message::GraphicsImage(GraphicsImage {
            id: 3,
            width_px: 320,
            height_px: 200,
            total_len: 256_000,
            offset: 65_536,
            bytes: vec![9; 100],
            done: false,
        }));
        roundtrip(Message::GraphicsPlace(GraphicsPlace {
            image_id: 3,
            placement_id: 8,
            row: -5,
            col: 10,
            cols: 20,
            rows: 7,
            off_x_px: -3,
            off_y_px: 12,
            pixel_width: 200,
            pixel_height: 70,
            source_x: 5,
            source_y: 6,
            source_width: 180,
            source_height: 60,
            z: -1,
            layer: GraphicsLayer::BelowText,
        }));
        roundtrip(Message::GraphicsRemove(GraphicsRemove {
            image_id: 3,
            placement_id: Some(8),
            remove_image: false,
        }));
        roundtrip(Message::GraphicsRemove(GraphicsRemove {
            image_id: 3,
            placement_id: None,
            remove_image: true,
        }));
        roundtrip(Message::UploadResult(UploadResult {
            id: 42,
            ok: true,
            message: String::new(),
        }));
        roundtrip(Message::UploadResult(UploadResult {
            id: 42,
            ok: false,
            message: "upload too large".to_string(),
        }));
        roundtrip(Message::ControlHello {
            version: PROTOCOL_VERSION,
        });
        roundtrip(Message::ControlOk {
            version: PROTOCOL_VERSION,
        });
        roundtrip(Message::Error(Error::new(
            error_code::SESSION_ENDED,
            "session ended",
        )));
        assert_eq!(error_code::SESSION_ENDED, 7);
    }

    #[test]
    fn roundtrips_every_keycode_and_mod_bits() {
        for key in [
            KeyCode::Char(b'a'),
            KeyCode::Char(b'0'),
            KeyCode::Enter,
            KeyCode::Tab,
            KeyCode::Backspace,
            KeyCode::Escape,
            KeyCode::Space,
            KeyCode::Up,
            KeyCode::Down,
            KeyCode::Left,
            KeyCode::Right,
            KeyCode::Home,
            KeyCode::End,
            KeyCode::PageUp,
            KeyCode::PageDown,
            KeyCode::Insert,
            KeyCode::Delete,
            KeyCode::F(1),
            KeyCode::F(12),
        ] {
            roundtrip(Message::Key {
                mods: Mods(Mods::MASK),
                key,
            });
        }
        for bits in 0..=Mods::MASK {
            let frame = encode_frame(&Message::Key {
                mods: Mods(bits),
                key: KeyCode::Enter,
            });
            assert_eq!(
                decode_frame(&frame),
                Ok(Message::Key {
                    mods: Mods(bits),
                    key: KeyCode::Enter
                })
            );
        }
    }

    #[test]
    fn roundtrips_every_control_action_and_result() {
        let actions = vec![
            ControlAction::SessionNew {
                name: "work".to_string(),
            },
            ControlAction::SessionList,
            ControlAction::SessionKill {
                name: "work".to_string(),
            },
            ControlAction::TabList {
                session: "work".to_string(),
            },
            ControlAction::TabNew {
                session: "work".to_string(),
            },
            ControlAction::TabSelect {
                session: "work".to_string(),
                index: 3,
            },
            ControlAction::TabClose {
                session: "work".to_string(),
                index: 3,
            },
            ControlAction::PaneList {
                session: "work".to_string(),
            },
            ControlAction::PaneNew {
                session: "work".to_string(),
            },
            ControlAction::PaneNewFloating {
                session: "work".to_string(),
            },
            ControlAction::PaneZoom {
                session: "work".to_string(),
                pane: None,
            },
            ControlAction::PaneZoom {
                session: "work".to_string(),
                pane: Some(7),
            },
            ControlAction::PaneResize {
                session: "work".to_string(),
                pane: Some(7),
                direction: PaneResizeDirection::Up,
                cells: 5,
            },
            ControlAction::PaneSwap {
                session: "work".to_string(),
                pane: None,
                direction: PaneSwapDirection::Down,
            },
            ControlAction::PaneSelect {
                session: "work".to_string(),
                pane: 7,
            },
            ControlAction::PaneClose {
                session: "work".to_string(),
                pane: 7,
            },
            ControlAction::PaneInput {
                session: "work".to_string(),
                pane: None,
                bytes: b"echo hi\r".to_vec(),
            },
            ControlAction::PaneInput {
                session: "work".to_string(),
                pane: Some(7),
                bytes: b"text".to_vec(),
            },
            ControlAction::PaneKey {
                session: "work".to_string(),
                pane: Some(7),
                mods: Mods::CTRL,
                key: KeyCode::Char(b'c'),
            },
            ControlAction::PaneCapture {
                session: "work".to_string(),
                pane: None,
                lines: None,
            },
            ControlAction::PaneCapture {
                session: "work".to_string(),
                pane: Some(2),
                lines: Some(10_000),
            },
            ControlAction::SessionRename {
                name: "work".to_string(),
                new_name: "renamed".to_string(),
            },
            ControlAction::TabRename {
                session: "work".to_string(),
                index: None,
                title: "active".to_string(),
            },
            ControlAction::TabRename {
                session: "work".to_string(),
                index: Some(2),
                title: "second".to_string(),
            },
            ControlAction::Command {
                session: "work".to_string(),
                line: "rename-tab build".to_string(),
            },
        ];
        for action in &actions {
            roundtrip(Message::ControlRequest(ControlRequest {
                id: 99,
                action: action.clone(),
            }));
        }

        let values = vec![
            ControlValue::None,
            ControlValue::Pane(5),
            ControlValue::TabPane { tab: 2, pane: 5 },
            ControlValue::Sessions(vec![
                SessionInfo {
                    name: "a".to_string(),
                    panes: 2,
                    attached: true,
                },
                SessionInfo {
                    name: "b".to_string(),
                    panes: 0,
                    attached: false,
                },
            ]),
            ControlValue::Tabs(vec![
                TabInfo {
                    index: 1,
                    active: true,
                    panes: 2,
                },
                TabInfo {
                    index: 2,
                    active: false,
                    panes: 1,
                },
            ]),
            ControlValue::Panes(vec![PaneInfo {
                id: 5,
                tab_index: 1,
                focused: true,
                pid: 4321,
            }]),
            ControlValue::Text("hello\nworld".to_string()),
        ];
        for value in values {
            roundtrip(Message::ControlResult(ControlResult {
                id: 99,
                ok: true,
                value: value.clone(),
                error: None,
            }));
            roundtrip(Message::ControlResult(ControlResult {
                id: 99,
                ok: false,
                value: ControlValue::None,
                error: Some("boom".to_string()),
            }));
        }
    }

    #[test]
    fn rejects_truncated_and_bad_length_frames() {
        assert_eq!(decode_frame(&[]), Err(ProtoError::Truncated));
        assert_eq!(decode_frame(&[0, 0, 0]), Err(ProtoError::Truncated));

        let frame = encode_frame(&Message::Scroll { delta_lines: 4 });
        for cut in 0..frame.len() {
            assert_eq!(decode_frame(&frame[..cut]), Err(ProtoError::Truncated));
        }

        let bad_len = [0, 0, 0, 10, 1];
        assert_eq!(decode_frame(&bad_len), Err(ProtoError::Truncated));

        let empty_body = [0, 0, 0, 0];
        assert!(matches!(
            decode_frame(&empty_body),
            Err(ProtoError::InvalidPayload(_))
        ));
    }

    #[test]
    fn rejects_oversized_frames() {
        let mut frame = vec![0u8; 4];
        frame.copy_from_slice(&((MAX_FRAME_LEN as u32) + 1).to_be_bytes());
        frame.push(1);
        assert_eq!(decode_frame(&frame), Err(ProtoError::Oversized));

        let exactly_max = u32::try_from(MAX_FRAME_LEN).unwrap();
        let mut frame = exactly_max.to_be_bytes().to_vec();
        frame.push(0);
        assert_eq!(decode_frame(&frame), Err(ProtoError::Truncated));
    }

    #[test]
    fn rejects_unknown_tags_and_trailing_bytes() {
        let unknown = [0, 0, 0, 1, 250];
        assert_eq!(decode_frame(&unknown), Err(ProtoError::UnknownTag(250)));

        let unknown_zero = [0, 0, 0, 1, 0];
        assert_eq!(decode_frame(&unknown_zero), Err(ProtoError::UnknownTag(0)));

        let mut frame = encode_frame(&Message::UploadEnd { id: 1 });
        frame.push(0);
        assert_eq!(decode_frame(&frame), Err(ProtoError::TrailingBytes));

        let body = encode_body(&Message::Input { bytes: vec![1] });
        let mut padded = body.clone();
        padded.push(9);
        assert_eq!(decode_body(&padded), Err(ProtoError::TrailingBytes));
    }

    fn frame_from_body(body: &[u8]) -> Vec<u8> {
        let mut frame = (body.len() as u32).to_be_bytes().to_vec();
        frame.extend_from_slice(body);
        frame
    }

    #[test]
    fn rejects_invalid_payload_encodings() {
        // Key with unknown modifier bits.
        let frame = frame_from_body(&[3, 0x80, 1]);
        assert!(matches!(
            decode_frame(&frame),
            Err(ProtoError::InvalidPayload(_))
        ));

        // Cursor with an invalid boolean byte.
        let frame = frame_from_body(&[13, 2, 0, 0, 0, 0, 0]);
        assert!(matches!(
            decode_frame(&frame),
            Err(ProtoError::InvalidPayload(_))
        ));

        // Invalid UTF-8 in a string field: Error { code: 1, message: [0xff] }.
        let frame = frame_from_body(&[22, 0, 1, 0, 0, 0, 1, 0xff]);
        assert!(matches!(
            decode_frame(&frame),
            Err(ProtoError::InvalidPayload(_))
        ));

        // Invalid function key number.
        let frame = frame_from_body(&[3, 0, 16, 13]);
        assert!(matches!(
            decode_frame(&frame),
            Err(ProtoError::InvalidPayload(_))
        ));

        // Invalid option flag in HelloOk warning.
        let frame = frame_from_body(&[10, 1, 2]);
        assert!(matches!(
            decode_frame(&frame),
            Err(ProtoError::InvalidPayload(_))
        ));

        // Invalid cell width 3 in a one-cell Full frame.
        let frame = frame_from_body(&[11, 0, 1, 0, 1, 0, 0, 0, 1, 0, 0, 0, 0, 3, 0, 0]);
        assert!(matches!(
            decode_frame(&frame),
            Err(ProtoError::InvalidPayload(_))
        ));

        // Invalid cursor shape.
        let frame = frame_from_body(&[13, 1, 0, 0, 0, 0, 9]);
        assert!(matches!(
            decode_frame(&frame),
            Err(ProtoError::InvalidPayload(_))
        ));

        // Invalid color tag in a cell.
        let frame = frame_from_body(&[11, 0, 1, 0, 1, 0, 0, 0, 1, 0, 0, 0, 0, 1, 9, 0, 0]);
        assert!(matches!(
            decode_frame(&frame),
            Err(ProtoError::InvalidPayload(_))
        ));
    }

    #[test]
    fn frame_length_prefix_is_big_endian_body_length() {
        let msg = Message::ControlHello {
            version: PROTOCOL_VERSION,
        };
        let frame = encode_frame(&msg);
        assert_eq!(&frame[..4], &[0, 0, 0, 3]);
        assert_eq!(frame[4], 18);
        assert_eq!(&frame[5..], &[0, PROTOCOL_VERSION as u8]);
    }

    #[test]
    fn command_select_tab_roundtrips_max_index() {
        roundtrip(Message::Command(Command::SelectTab(u16::MAX)));
    }

    #[test]
    fn command_tags_keep_existing_values_and_append_tab_navigation() {
        let cases = [
            (Command::NewTab, 0u8),
            (Command::NewPane, 1),
            (Command::SelectTab(1), 2),
            (Command::CloseTab, 3),
            (Command::NextPane, 4),
            (Command::ClosePane, 5),
            (Command::Detach, 6),
            (Command::NextTab, 7),
            (Command::PrevTab, 8),
            (Command::FocusPaneLeft, 9),
            (Command::FocusPaneRight, 10),
            (Command::FocusPaneUp, 11),
            (Command::FocusPaneDown, 12),
            (Command::ToggleZoom, 13),
            (Command::NewFloatingPane, 14),
            (
                Command::ResizePane {
                    direction: PaneResizeDirection::Right,
                    cells: 1,
                },
                15,
            ),
            (
                Command::SwapPane {
                    direction: PaneSwapDirection::Up,
                },
                16,
            ),
            (Command::CopyMode, 17),
            (Command::ScrollUp, 18),
            (Command::ScrollDown, 19),
            (Command::ScrollTop, 20),
            (Command::ScrollBottom, 21),
        ];
        for (command, tag) in cases {
            let body = encode_body(&Message::Command(command));
            assert_eq!(body[0], 4);
            assert_eq!(body[1], tag, "command tag for {command:?}");
            assert_eq!(decode_body(&body), Ok(Message::Command(command)));
        }
    }

    #[test]
    fn copy_mode_actions_roundtrip() {
        for action in [
            CopyModeAction::Up,
            CopyModeAction::Down,
            CopyModeAction::Left,
            CopyModeAction::Right,
            CopyModeAction::LineStart,
            CopyModeAction::LineEnd,
            CopyModeAction::PageUp,
            CopyModeAction::PageDown,
            CopyModeAction::HalfPageUp,
            CopyModeAction::HalfPageDown,
            CopyModeAction::HistoryTop,
            CopyModeAction::HistoryBottom,
            CopyModeAction::ScreenTop,
            CopyModeAction::ScreenMiddle,
            CopyModeAction::ScreenBottom,
            CopyModeAction::BeginSelection,
            CopyModeAction::LineSelection,
            CopyModeAction::ToggleRectangle,
            CopyModeAction::ClearSelection,
            CopyModeAction::Yank,
            CopyModeAction::Cancel,
            CopyModeAction::WordForward,
            CopyModeAction::WordBackward,
            CopyModeAction::WordEnd,
            CopyModeAction::SearchNext,
            CopyModeAction::SearchPrevious,
        ] {
            roundtrip(Message::CopyModeAction(action));
        }
    }
}
