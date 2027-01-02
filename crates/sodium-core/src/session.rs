//! In-memory sessions, tabs, BSP panes and lifecycle (R1–R9, R35, R47, R65–R69, R74, R82).

use std::collections::HashMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use tokio::sync::Notify;

use sodium_ghostty_sys::InitError;
use sodium_proto::{
    CellMetrics, CopyModeAction, KeyCode, Mods, MouseEvent, MouseTracking, PaneResizeDirection,
    PaneSwapDirection, PaneView, ViewportMetrics,
};

use crate::compositor::{
    self, ComposeOptions, ComposeParams, ComposedGrid, PaneSnapshot, content_rect,
};
use crate::config::{BorderLines, Config, Rgb, TabsPosition};
use crate::copy_mode::{CopyMode, CopyModeEffect};
use crate::graphics::GraphicsStore;
use crate::layout::{LayoutError, PaneRect, Rect, placeholder_pane_id};
use crate::pty::{PtyError, PtyPoll, PtyProcess};
use crate::shell::{self, ResolvedShell, ShellError};
use crate::status::{StatusContext, StatusEngine, StatusLine, current_host, current_user};
use crate::tabs::{Tab, check_pane_limit, check_tab_limit};
use crate::terminal::{Snapshot, TerminalState};
use crate::upload::{self, FinishedUpload, ShellFamily, UploadError};

pub use crate::tabs::{MAX_PANES_PER_SESSION, MAX_TABS};

pub const DEFAULT_SESSION: &str = "default";
pub const MAX_SESSION_NAME_LEN: usize = 64;
const MAX_PUMP_BYTES_PER_CYCLE: usize = 64 * 1024;
const MAX_PUMP_CHUNKS_PER_CYCLE: usize = 64;

/// Result of clicking the composed grid for one viewer's active tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GridClick {
    Unchanged,
    FocusChanged,
    TabSelected(usize),
}

/// Direction for spatial pane focus movement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FocusDirection {
    Left,
    Right,
    Up,
    Down,
}

/// A session operation failed with a user-visible message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionError {
    InvalidName(String),
    NotFound(String),
    Duplicate(String),
    NoShell,
    Limit(usize),
    Layout(LayoutError),
    PaneNotFound { pane: u32, session: String },
    TabNotFound { index: u16, session: String },
    InvalidTabTitle(String),
    Backend(String),
}

impl fmt::Display for SessionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SessionError::InvalidName(name) => write!(f, "session name '{name}' is invalid"),
            SessionError::NotFound(name) => write!(f, "session '{name}' not found"),
            SessionError::Duplicate(name) => write!(f, "session '{name}' already exists"),
            SessionError::NoShell => f.write_str(shell::NO_USABLE_SHELL),
            SessionError::Limit(limit) => write!(f, "session limit reached: {limit}"),
            SessionError::Layout(error) => write!(f, "{error}"),
            SessionError::PaneNotFound { pane, session } => {
                write!(f, "pane {pane} not found in session '{session}'")
            }
            SessionError::TabNotFound { index, session } => {
                write!(f, "tab {index} not found in session '{session}'")
            }
            SessionError::InvalidTabTitle(detail) => write!(f, "invalid tab title: {detail}"),
            SessionError::Backend(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for SessionError {}

impl From<ShellError> for SessionError {
    fn from(_: ShellError) -> Self {
        SessionError::NoShell
    }
}

impl From<InitError> for SessionError {
    fn from(error: InitError) -> Self {
        SessionError::Backend(error.to_string())
    }
}

impl From<PtyError> for SessionError {
    fn from(error: PtyError) -> Self {
        SessionError::Backend(error.to_string())
    }
}

impl From<LayoutError> for SessionError {
    fn from(error: LayoutError) -> Self {
        SessionError::Layout(error)
    }
}

/// Validate a session name against `[A-Za-z0-9][A-Za-z0-9._-]{0,63}` (R74).
pub fn is_valid_session_name(name: &str) -> bool {
    if name.is_empty() || name.len() > MAX_SESSION_NAME_LEN {
        return false;
    }
    let bytes = name.as_bytes();
    if !bytes[0].is_ascii_alphanumeric() {
        return false;
    }
    bytes[1..]
        .iter()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}

pub fn validate_session_name(name: &str) -> Result<(), SessionError> {
    if is_valid_session_name(name) {
        Ok(())
    } else {
        Err(SessionError::InvalidName(name.to_string()))
    }
}

/// One pane: a terminal state and its live process.
pub struct Pane {
    id: u32,
    terminal: TerminalState,
    pty: PtyProcess,
    shell_family: ShellFamily,
    shell_name: String,
    cwd: String,
    cwd_from_osc: bool,
    osc_tail: Vec<u8>,
    snapshot: Snapshot,
}

impl Pane {
    pub fn id(&self) -> u32 {
        self.id
    }

    pub fn pid(&self) -> u32 {
        self.pty.process_id().unwrap_or(0)
    }

    pub fn process_id(&self) -> Option<u32> {
        self.pty.process_id()
    }

    pub fn terminal(&self) -> &TerminalState {
        &self.terminal
    }

    pub fn terminal_mut(&mut self) -> &mut TerminalState {
        &mut self.terminal
    }

    pub fn pty(&self) -> &PtyProcess {
        &self.pty
    }

    pub fn shell_family(&self) -> ShellFamily {
        self.shell_family
    }

    pub fn cwd(&self) -> &str {
        &self.cwd
    }

    fn stored_cwd(&self) -> Option<PathBuf> {
        (!self.cwd.is_empty()).then(|| PathBuf::from(&self.cwd))
    }

    /// OSC-reported cwd when present, else the live shell/foreground process cwd, else the pane's
    /// start cwd.
    fn resolved_cwd(&self) -> Option<PathBuf> {
        if self.cwd_from_osc {
            self.stored_cwd()
        } else {
            self.process_id()
                .and_then(pane_cwd)
                .or_else(|| self.stored_cwd())
        }
    }

    /// Directory for a new pane or tab: a foreground child's cwd wins over the shell's stale cwd,
    /// while a shell-reported OSC cwd wins when the shell itself changed directory.
    fn inheritance_cwd(&self) -> Option<PathBuf> {
        let pid = self.process_id();
        let osc = if self.cwd_from_osc {
            self.stored_cwd()
        } else {
            None
        };
        let stored = if self.cwd_from_osc {
            None
        } else {
            self.stored_cwd()
        };
        select_inheritance_cwd(
            osc,
            pid.and_then(process_cwd),
            pid.and_then(foreground_cwd),
            stored,
        )
    }

    fn observe_cwd(&mut self, bytes: &[u8]) {
        self.osc_tail.extend_from_slice(bytes);
        if self.osc_tail.len() > 8192 {
            let keep_from = self.osc_tail.len() - 4096;
            self.osc_tail.drain(..keep_from);
        }
        loop {
            let Some((start, prefix_len, osc7)) = find_cwd_sequence(&self.osc_tail) else {
                // Keep a short tail in case a sequence was split across reads.
                if self.osc_tail.len() > 8 {
                    let keep_from = self.osc_tail.len() - 8;
                    self.osc_tail.drain(..keep_from);
                }
                return;
            };
            let after = &self.osc_tail[start + prefix_len..];
            let Some(end) = find_osc_terminator(after) else {
                if start > 0 {
                    self.osc_tail.drain(..start);
                }
                return;
            };
            let payload = &after[..end.0];
            if let Ok(text) = std::str::from_utf8(payload)
                && let Some(path) = parse_cwd_payload(text, osc7)
            {
                self.cwd = path;
                self.cwd_from_osc = true;
            }
            let consume = start + prefix_len + end.1;
            self.osc_tail.drain(..consume);
        }
    }

    /// Feed one PTY output chunk into the terminal and answer terminal queries.
    pub async fn pump_once(&mut self) -> bool {
        let Some(bytes) = self.pty.read().await else {
            return false;
        };
        self.observe_cwd(&bytes);
        self.terminal.feed(&bytes);
        let responses = self.terminal.take_responses();
        if !responses.is_empty() {
            let _ = self.pty.write(&responses).await;
        }
        true
    }

    pub async fn write_input(&mut self, bytes: &[u8]) -> Result<(), SessionError> {
        self.pty.write(bytes).await?;
        Ok(())
    }

    pub fn write_input_blocking(&mut self, bytes: &[u8]) -> Result<(), SessionError> {
        self.pty.write_blocking(bytes)?;
        Ok(())
    }

    /// Drain already-buffered PTY output into the terminal without awaiting.
    ///
    /// A continuous writer can keep the PTY channel non-empty forever; cap each
    /// cycle so the daemon yields, sends a frame and remains controllable.
    pub fn pump_available(&mut self) -> PanePump {
        let mut changed = false;
        let mut bytes_pumped = 0usize;
        let mut chunks_pumped = 0usize;
        loop {
            match self.pty.try_read() {
                PtyPoll::Data(bytes) => {
                    bytes_pumped = bytes_pumped.saturating_add(bytes.len());
                    chunks_pumped += 1;
                    self.observe_cwd(&bytes);
                    self.terminal.feed(&bytes);
                    changed = true;
                    if bytes_pumped >= MAX_PUMP_BYTES_PER_CYCLE
                        || chunks_pumped >= MAX_PUMP_CHUNKS_PER_CYCLE
                    {
                        let responses = self.terminal.take_responses();
                        if !responses.is_empty() {
                            let _ = self.pty.write_blocking(&responses);
                        }
                        return PanePump::Output;
                    }
                }
                PtyPoll::Empty => {
                    let responses = self.terminal.take_responses();
                    if !responses.is_empty() {
                        let _ = self.pty.write_blocking(&responses);
                    }
                    if !self.pty.is_running() {
                        return PanePump::Closed;
                    }
                    return if changed {
                        PanePump::Output
                    } else {
                        PanePump::Idle
                    };
                }
                PtyPoll::Closed => {
                    let responses = self.terminal.take_responses();
                    if !responses.is_empty() {
                        let _ = self.pty.write_blocking(&responses);
                    }
                    return PanePump::Closed;
                }
            }
        }
    }
}

/// Non-blocking pane output pump result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PanePump {
    Idle,
    Output,
    Closed,
}

/// Outcome of closing a pane or tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseOutcome {
    PaneClosed { focused_pane: u32 },
    TabClosed,
    SessionEnded,
}

/// Result of creating a new tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NewTabInfo {
    pub tab_index: u16,
    pub pane_id: u32,
}

/// What an attach did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AttachInfo {
    pub pane_id: u32,
    pub created: bool,
}

type ShellResolver = Arc<dyn Fn(Option<&str>) -> Result<ResolvedShell, ShellError> + Send + Sync>;

#[derive(Clone)]
struct PaneFactory {
    configured_shell: Option<String>,
    resolver: ShellResolver,
    next_pane_id: Arc<AtomicU32>,
    wake: Option<Arc<Notify>>,
}

impl PaneFactory {
    fn new(configured_shell: Option<String>) -> Self {
        Self::with_resolver(configured_shell, shell::resolve)
    }

    fn with_resolver<R>(configured_shell: Option<String>, resolver: R) -> Self
    where
        R: Fn(Option<&str>) -> Result<ResolvedShell, ShellError> + Send + Sync + 'static,
    {
        Self {
            configured_shell,
            resolver: Arc::new(resolver),
            next_pane_id: Arc::new(AtomicU32::new(0)),
            wake: None,
        }
    }

    fn allocate_pane_id(&self) -> Result<u32, SessionError> {
        let mut current = self.next_pane_id.load(Ordering::SeqCst);
        loop {
            let next = current
                .checked_add(1)
                .ok_or_else(|| SessionError::Backend("pane id space exhausted".to_string()))?;
            match self.next_pane_id.compare_exchange(
                current,
                next,
                Ordering::SeqCst,
                Ordering::SeqCst,
            ) {
                Ok(_) => return Ok(next),
                Err(actual) => current = actual,
            }
        }
    }

    fn create_pane(
        &self,
        session_name: &str,
        id: u32,
        cols: u16,
        rows: u16,
        cell_metrics: CellMetrics,
        cwd: Option<&Path>,
    ) -> Result<Pane, SessionError> {
        if cols == 0 || rows == 0 {
            return Err(SessionError::Backend(
                "terminal dimensions must be non-zero".to_string(),
            ));
        }
        let resolved = (self.resolver)(self.configured_shell.as_deref())?;
        if let Some(warning) = &resolved.warning {
            eprintln!("{warning}");
        }
        let shell_name = resolved
            .path
            .file_stem()
            .map(|stem| stem.to_string_lossy().into_owned())
            .unwrap_or_default();
        let (cell_w_px, cell_h_px) = cell_metrics.pixels();
        let mut terminal = TerminalState::new(cols, rows)?;
        terminal.resize(cols, rows, cell_w_px, cell_h_px)?;
        let pane_id = id.to_string();
        // Kitty-graphics clients (omp, yazi) detect an image-capable terminal from
        // KITTY_WINDOW_ID when TERM_PROGRAM is unset; keep the id unique per daemon and pane.
        let kitty_window_id = ((u64::from(std::process::id()) << 32) | u64::from(id)).to_string();
        let envs = [
            ("SODIUM", "1"),
            ("SODIUM_SESSION", session_name),
            ("SODIUM_PANE", pane_id.as_str()),
            ("KITTY_WINDOW_ID", kitty_window_id.as_str()),
        ];
        let start_cwd = cwd
            .filter(|path| path.is_dir())
            .map(Path::to_path_buf)
            .or_else(|| std::env::current_dir().ok());
        let pty = PtyProcess::spawn_shell_env(
            &resolved.path,
            cols,
            rows,
            &envs,
            start_cwd.as_deref(),
            self.wake.clone(),
        )?;
        let cwd = start_cwd
            .map(|path| path.to_string_lossy().into_owned())
            .unwrap_or_default();
        Ok(Pane {
            id,
            terminal,
            pty,
            shell_family: upload::shell_family_for(&resolved.path),
            shell_name,
            cwd,
            cwd_from_osc: false,
            osc_tail: Vec::new(),
            snapshot: Snapshot::empty(),
        })
    }
}

/// A live session with its tabs, panes and attach state.
pub struct Session {
    name: String,
    tabs: Vec<Tab>,
    panes: HashMap<u32, Pane>,
    active_tab: usize,
    viewers: u32,
    view_epoch: u64,
    grid_cols: u16,
    grid_rows: u16,
    cell_metrics: CellMetrics,
    viewport: ViewportMetrics,
    tabs_position: TabsPosition,
    factory: PaneFactory,
    status: Arc<StatusEngine>,
    status_lines: Vec<StatusLine>,
    dim_unfocused: bool,
    border_lines: BorderLines,
    pane_active_border: Option<Rgb>,
    graphics: GraphicsStore,
    graphics_removes: Vec<(u64, sodium_proto::GraphicsRemove)>,
    graphics_removes_seq: u64,
}

impl Session {
    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn is_attached(&self) -> bool {
        self.viewers > 0
    }

    /// Monotonic epoch bumped whenever the viewed tab/pane/layout/size changes.
    pub fn view_epoch(&self) -> u64 {
        self.view_epoch
    }

    fn bump_view(&mut self) {
        self.view_epoch = self.view_epoch.wrapping_add(1);
    }

    pub fn tab_count(&self) -> usize {
        self.tabs.len()
    }

    /// Zero-based default/headless active tab index.
    pub fn active_tab_index(&self) -> usize {
        self.active_tab
    }

    /// Temporarily run `f` with `tab` as the active tab, restoring the default afterward.
    pub fn with_tab<R>(&mut self, tab: usize, f: impl FnOnce(&mut Self) -> R) -> R {
        let previous = self.begin_tab(tab);
        let result = f(self);
        self.end_tab(previous);
        result
    }

    fn begin_tab(&mut self, tab: usize) -> usize {
        let previous = self.active_tab;
        if !self.tabs.is_empty() {
            self.active_tab = tab.min(self.tabs.len() - 1);
        }
        previous
    }

    fn end_tab(&mut self, previous: usize) {
        if !self.tabs.is_empty() {
            self.active_tab = previous.min(self.tabs.len() - 1);
        }
    }

    pub fn tabs(&self) -> &[Tab] {
        &self.tabs
    }

    pub fn tab_titles(&self) -> Vec<String> {
        self.tabs
            .iter()
            .map(|tab| tab.effective_title().to_string())
            .collect()
    }

    /// Window title for clients: the active tab's effective title, else `sodium`.
    pub fn window_title(&self) -> String {
        let title = self.tabs[self.active_tab].effective_title();
        if title.is_empty() {
            "sodium".to_string()
        } else {
            title.to_string()
        }
    }

    /// Rename one tab (1-based index, or the active tab when `None`).
    pub fn rename_tab(&mut self, index: Option<u16>, title: &str) -> Result<u16, SessionError> {
        let title = validate_tab_title(title)?;
        let index0 = match index {
            Some(index) => self.validate_tab_index(index)?,
            None => self.active_tab,
        };
        self.tabs[index0].set_title(title);
        Ok(index0 as u16 + 1)
    }

    fn set_name(&mut self, name: String) {
        self.name = name;
    }

    pub fn status_context(&self) -> StatusContext {
        self.status_context_for(self.active_tab)
    }

    pub fn status_context_for(&self, tab_index: usize) -> StatusContext {
        let index = tab_index.min(self.tabs.len().saturating_sub(1));
        let tab = &self.tabs[index];
        let pane = self.panes.get(&tab.focused_pane_id());
        StatusContext {
            session: self.name.clone(),
            tab_index: index as u16 + 1,
            tab_title: tab.effective_title().to_string(),
            cwd: pane.and_then(|pane| pane.resolved_cwd()),
            user: current_user(),
            host: current_host(),
        }
    }

    pub fn status_line_for(&self, tab_index: usize) -> StatusLine {
        self.status_lines
            .get(tab_index)
            .cloned()
            .unwrap_or_default()
    }

    /// Recompute the configured status rows and automatic tab titles; true when either changed.
    pub fn refresh_status(&mut self) -> bool {
        let titles_changed = self.refresh_auto_titles();
        let titles = self.tab_titles();
        if self.status_lines.len() != self.tabs.len() {
            self.status_lines
                .resize(self.tabs.len(), StatusLine::default());
        }
        let mut line_changed = false;
        for index in 0..self.tabs.len() {
            let ctx = self.status_context_for(index);
            let line = self.status.render_with_tabs(&ctx, &titles);
            if line != self.status_lines[index] {
                self.status_lines[index] = line;
                line_changed = true;
            }
        }
        line_changed || titles_changed
    }

    fn refresh_auto_titles(&mut self) -> bool {
        let mut changed = false;
        let panes = &self.panes;
        for tab in &mut self.tabs {
            let auto = panes
                .get(&tab.focused_pane_id())
                .map(pane_auto_title)
                .unwrap_or_default();
            changed |= tab.set_auto_title(auto);
        }
        changed
    }

    /// Apply reloaded daemon-owned settings to this live session.
    fn apply_config(&mut self, config: &Config, status: Arc<StatusEngine>) {
        self.factory.configured_shell = config.shell.clone();
        self.status = status;
        self.dim_unfocused = config.colors.unfocused_dim > 0.0;
        self.border_lines = config.panes.border_lines;
        self.pane_active_border = config.panes.active_border_color;
        self.refresh_status();
    }

    pub fn tab(&self, index: usize) -> Option<&Tab> {
        self.tabs.get(index)
    }

    pub fn tabs_position(&self) -> TabsPosition {
        self.tabs_position
    }

    pub fn grid_size(&self) -> (u16, u16) {
        (self.grid_cols, self.grid_rows)
    }

    /// Client geometry applied to the composed grid and its panes.
    pub fn client_geometry(&self) -> (u16, u16, CellMetrics, ViewportMetrics) {
        (
            self.grid_cols,
            self.grid_rows,
            self.cell_metrics,
            self.viewport,
        )
    }

    pub fn content_rect(&self) -> Rect {
        content_rect(self.grid_cols, self.grid_rows, self.tabs_position)
    }

    fn split_cell_metrics(&self) -> CellMetrics {
        if self.viewport.width_px > 0
            && self.viewport.height_px > 0
            && self.grid_cols > 0
            && self.grid_rows > 0
        {
            let width = u64::from(self.viewport.width_px) * 1000 / u64::from(self.grid_cols);
            let height = u64::from(self.viewport.height_px) * 1000 / u64::from(self.grid_rows);
            return CellMetrics::from_milli_px(
                width.clamp(1000, u64::from(u32::MAX)) as u32,
                height.clamp(1000, u64::from(u32::MAX)) as u32,
            );
        }
        let width = self.cell_metrics.width_milli_px;
        let height = self.cell_metrics.height_milli_px;
        match (width, height) {
            (0, 0) => CellMetrics::from_px(1, 2),
            (0, height) => CellMetrics::from_milli_px(1000, height),
            (width, 0) => CellMetrics::from_milli_px(width, 1000),
            (width, height) => CellMetrics::from_milli_px(width, height),
        }
    }

    pub fn graphics(&self) -> &GraphicsStore {
        &self.graphics
    }

    pub fn graphics_mut(&mut self) -> &mut GraphicsStore {
        &mut self.graphics
    }

    /// Graphics removal events after `seq`, with the session's latest sequence number.
    pub fn graphics_removes_since(&self, seq: u64) -> (Vec<sodium_proto::GraphicsRemove>, u64) {
        let removes = self
            .graphics_removes
            .iter()
            .filter(|(at, _)| *at > seq)
            .map(|(_, remove)| remove.clone())
            .collect();
        (removes, self.graphics_removes_seq)
    }

    /// Latest graphics removal sequence number.
    pub fn graphics_removes_latest(&self) -> u64 {
        self.graphics_removes_seq
    }

    /// Drop removal events that every attached viewer has already seen.
    pub fn prune_graphics_removes(&mut self, below_seq: u64) {
        self.graphics_removes.retain(|(seq, _)| *seq > below_seq);
    }

    fn push_graphics_removes(&mut self, removes: Vec<sodium_proto::GraphicsRemove>) {
        for remove in removes {
            self.graphics_removes_seq += 1;
            self.graphics_removes
                .push((self.graphics_removes_seq, remove));
        }
    }

    pub fn pane_ids(&self) -> Vec<u32> {
        let mut ids: Vec<u32> = self.panes.keys().copied().collect();
        ids.sort_unstable();
        ids
    }

    pub fn pane(&self, pane_id: u32) -> Option<&Pane> {
        self.panes.get(&pane_id)
    }

    pub fn pane_mut(&mut self, pane_id: u32) -> Option<&mut Pane> {
        self.panes.get_mut(&pane_id)
    }

    pub fn total_panes(&self) -> usize {
        self.panes.len()
    }

    pub fn active_pane_id(&self) -> u32 {
        self.tabs[self.active_tab].focused_pane_id()
    }

    pub fn active_pane(&self) -> &Pane {
        let id = self.active_pane_id();
        self.panes
            .get(&id)
            .expect("active tab's focused pane must exist")
    }

    pub fn active_pane_mut(&mut self) -> &mut Pane {
        let id = self.active_pane_id();
        self.panes
            .get_mut(&id)
            .expect("active tab's focused pane must exist")
    }

    /// Recompute pane rectangles and resize each pane's terminal and PTY for one tab (R68).
    fn sync_tab_sizes(&mut self, tab_index: usize) -> Result<(), SessionError> {
        let Some(tab) = self.tabs.get(tab_index) else {
            return Ok(());
        };
        let area = self.content_rect();
        let geometry = tab.geometry(area);
        let (cell_w_px, cell_h_px) = self.cell_metrics.pixels();
        for pane_rect in geometry.panes {
            if pane_rect.rect.is_empty() {
                continue;
            }
            let Some(pane) = self.panes.get_mut(&pane_rect.pane_id) else {
                continue;
            };
            pane.terminal.resize(
                pane_rect.rect.width,
                pane_rect.rect.height,
                cell_w_px,
                cell_h_px,
            )?;
            pane.pty
                .resize(pane_rect.rect.width, pane_rect.rect.height)?;
        }
        Ok(())
    }

    fn sync_active_tab_sizes(&mut self) -> Result<(), SessionError> {
        self.sync_tab_sizes(self.active_tab)
    }

    fn sync_all_tab_sizes(&mut self) -> Result<(), SessionError> {
        for index in 0..self.tabs.len() {
            self.sync_tab_sizes(index)?;
        }
        Ok(())
    }

    /// Resize the composed grid for a new client size (R4, R68).
    pub fn resize(&mut self, cols: u16, rows: u16) -> Result<(), SessionError> {
        self.resize_px(cols, rows, 0, 0)
    }

    pub fn resize_px(
        &mut self,
        cols: u16,
        rows: u16,
        cell_w_px: u16,
        cell_h_px: u16,
    ) -> Result<(), SessionError> {
        self.resize_metrics(cols, rows, CellMetrics::from_px(cell_w_px, cell_h_px))
    }

    /// Resize the composed grid with client-reported subpixel cell metrics.
    pub fn resize_metrics(
        &mut self,
        cols: u16,
        rows: u16,
        cell_metrics: CellMetrics,
    ) -> Result<(), SessionError> {
        self.resize_client_metrics(cols, rows, cell_metrics, ViewportMetrics::default())
    }

    /// Resize the composed grid with cell metrics and the rendered viewport pixels.
    pub fn resize_client_metrics(
        &mut self,
        cols: u16,
        rows: u16,
        cell_metrics: CellMetrics,
        viewport: ViewportMetrics,
    ) -> Result<(), SessionError> {
        if cols == 0 || rows == 0 {
            return Err(SessionError::Backend(
                "terminal dimensions must be non-zero".to_string(),
            ));
        }
        let changed = self.grid_cols != cols
            || self.grid_rows != rows
            || self.cell_metrics != cell_metrics
            || self.viewport != viewport;
        self.grid_cols = cols;
        self.grid_rows = rows;
        self.cell_metrics = cell_metrics;
        self.viewport = viewport;
        if changed {
            self.bump_view();
        }
        self.sync_all_tab_sizes()
    }

    pub fn set_tabs_position(&mut self, position: TabsPosition) -> Result<(), SessionError> {
        if self.tabs_position != position {
            self.tabs_position = position;
            self.bump_view();
        }
        self.sync_all_tab_sizes()
    }

    pub async fn pump_once(&mut self) -> bool {
        self.active_pane_mut().pump_once().await
    }

    pub async fn write_input(&mut self, bytes: &[u8]) -> Result<(), SessionError> {
        self.active_pane_mut().write_input(bytes).await
    }

    pub async fn write_input_for_tab(
        &mut self,
        tab: usize,
        bytes: &[u8],
    ) -> Result<(), SessionError> {
        let previous = self.begin_tab(tab);
        let result = self.write_input(bytes).await;
        self.end_tab(previous);
        result
    }

    pub async fn key_input_for_tab(
        &mut self,
        tab: usize,
        mods: Mods,
        key: KeyCode,
    ) -> Result<(), SessionError> {
        let previous = self.begin_tab(tab);
        let result = {
            let pane = self.active_pane_mut();
            let bytes = pane.terminal().encode_key(mods, key);
            pane.write_input(&bytes).await
        };
        self.end_tab(previous);
        result
    }

    /// Paste text into the focused pane, framing it as bracketed paste when the terminal
    /// requested that mode.
    pub async fn paste_text(&mut self, text: &str) -> Result<(), SessionError> {
        let pane = self.active_pane_mut();
        let bytes = crate::keymap::bypass_paste(text.as_bytes(), pane.terminal.bracketed_paste());
        pane.write_input(&bytes).await
    }

    pub async fn paste_text_for_tab(&mut self, tab: usize, text: &str) -> Result<(), SessionError> {
        let previous = self.begin_tab(tab);
        let result = self.paste_text(text).await;
        self.end_tab(previous);
        result
    }

    /// Paste one or more local paths into the focused pane as shell-quoted arguments.
    pub async fn paste_paths(&mut self, paths: &[String]) -> Result<(), SessionError> {
        if paths.is_empty() {
            return Ok(());
        }
        let pane = self.active_pane_mut();
        let paths: Vec<std::path::PathBuf> = paths.iter().map(std::path::PathBuf::from).collect();
        let bytes = upload::injection_paths_bytes(
            pane.shell_family,
            &paths,
            pane.terminal.bracketed_paste(),
        );
        pane.write_input(&bytes).await
    }

    pub async fn paste_paths_for_tab(
        &mut self,
        tab: usize,
        paths: &[String],
    ) -> Result<(), SessionError> {
        let previous = self.begin_tab(tab);
        let result = self.paste_paths(paths).await;
        self.end_tab(previous);
        result
    }

    /// Handle a composed-grid click: select the status-row tab under the cell, otherwise focus the pane containing it.
    pub fn click_grid_at(&mut self, row: u16, col: u16) -> Result<bool, SessionError> {
        if compositor::tab_bar_row(self.grid_rows, self.tabs_position) == Some(row) {
            let titles = self.tab_titles();
            let status = self.status_line_for(self.active_tab);
            let Some(index) = compositor::status_bar_tab_at(
                self.grid_cols,
                self.tabs.len(),
                self.active_tab,
                &titles,
                &status,
                col,
            ) else {
                return Ok(false);
            };
            if index == self.active_tab || index >= self.tabs.len() {
                return Ok(false);
            }
            self.select_tab(index as u16 + 1)?;
            return Ok(true);
        }
        self.focus_pane_at(row, col)
    }

    /// Grid click for a viewer's tab: tab-row clicks select only that viewer's tab.
    pub fn click_grid_at_for_viewer(
        &mut self,
        tab: usize,
        row: u16,
        col: u16,
    ) -> Result<GridClick, SessionError> {
        let tab = tab.min(self.tabs.len().saturating_sub(1));
        if compositor::tab_bar_row(self.grid_rows, self.tabs_position) == Some(row) {
            let titles = self.tab_titles();
            let status = self.status_line_for(tab);
            let Some(index) = compositor::status_bar_tab_at(
                self.grid_cols,
                self.tabs.len(),
                tab,
                &titles,
                &status,
                col,
            ) else {
                return Ok(GridClick::Unchanged);
            };
            if index == tab || index >= self.tabs.len() {
                return Ok(GridClick::Unchanged);
            }
            self.activate_viewer_tab(index as u16 + 1)?;
            return Ok(GridClick::TabSelected(index));
        }
        let changed = self.with_tab(tab, |session| session.focus_pane_at(row, col))?;
        Ok(if changed {
            GridClick::FocusChanged
        } else {
            GridClick::Unchanged
        })
    }

    /// Move focus to the pane containing a composed-grid cell. Returns whether focus changed.
    pub fn focus_pane_at(&mut self, row: u16, col: u16) -> Result<bool, SessionError> {
        let area = self.content_rect();
        let tab = &self.tabs[self.active_tab];
        let floating = tab
            .floating_rects(area)
            .filter(|(outer, _)| outer.contains(col, row))
            .and_then(|_| tab.floating_pane_id());
        let pane = match floating {
            Some(pane) => pane,
            None => {
                let geometry = tab.geometry(area);
                let Some(pane) = geometry
                    .panes
                    .iter()
                    .find(|pane| pane.rect.contains(col, row))
                    .map(|pane| pane.pane_id)
                else {
                    return Ok(false);
                };
                pane
            }
        };
        if pane == self.active_pane_id() {
            return Ok(false);
        }
        self.select_pane(pane)?;
        Ok(true)
    }

    /// Mouse reporting state and focused pane rectangle for the attached client.
    pub fn mouse_tracking(&self) -> MouseTracking {
        let focused = self.active_pane_id();
        let area = self.content_rect();
        let rect = self.tabs[self.active_tab]
            .geometry(area)
            .panes
            .into_iter()
            .find(|pane| pane.pane_id == focused)
            .map(|pane| pane.rect);
        let Some(rect) = rect else {
            return MouseTracking::default();
        };
        let (enabled, hover, pixels) =
            self.panes
                .get(&focused)
                .map_or((false, false, false), |pane| {
                    (
                        pane.terminal.mouse_tracking(),
                        pane.terminal.mouse_hover(),
                        pane.terminal.mouse_pixels(),
                    )
                });
        MouseTracking {
            enabled,
            hover: enabled && hover,
            pixels: enabled && pixels,
            row: rect.y,
            col: rect.x,
            rows: rect.height,
            cols: rect.width,
        }
    }

    /// Encode and deliver a mouse event to the focused pane when it enabled mouse reporting.
    pub async fn mouse_input_for_tab(
        &mut self,
        tab: usize,
        event: MouseEvent,
    ) -> Result<(), SessionError> {
        let previous = self.begin_tab(tab);
        let result = self.mouse_input(event).await;
        self.end_tab(previous);
        result
    }

    pub async fn mouse_input(&mut self, event: MouseEvent) -> Result<(), SessionError> {
        let MouseEvent {
            action,
            button,
            mods,
            row,
            col,
            offset_x_px,
            offset_y_px,
        } = event;
        let focused = self.active_pane_id();
        let area = self.content_rect();
        if let Some((outer, _)) = self.tabs[self.active_tab].floating_rects(area)
            && self.tabs[self.active_tab].floating_pane_id() != Some(focused)
            && outer.contains(col, row)
        {
            return Ok(());
        }
        let Some(rect) = self.tabs[self.active_tab]
            .geometry(area)
            .panes
            .into_iter()
            .find(|pane| pane.pane_id == focused)
            .map(|pane| pane.rect)
        else {
            return Ok(());
        };
        if !rect.contains(col, row) {
            return Ok(());
        }
        let Some(pane) = self.panes.get_mut(&focused) else {
            return Ok(());
        };
        if !pane.terminal.mouse_tracking() {
            return Ok(());
        }
        let (cell_w_px, cell_h_px) = self.cell_metrics.pixels();
        let bytes = pane.terminal.encode_mouse(
            action,
            button,
            mods,
            crate::terminal::MouseCell {
                col: col - rect.x,
                row: row - rect.y,
                cell_w_px,
                cell_h_px,
                offset_x_px,
                offset_y_px,
            },
        );
        if !bytes.is_empty() {
            pane.write_input(&bytes).await?;
        }
        Ok(())
    }

    pub fn snapshot_active(&mut self) -> Result<Snapshot, SessionError> {
        Ok(self.active_pane_mut().terminal.snapshot()?)
    }

    /// Inject the completed upload path into the focused pane's PTY (R22).
    pub async fn inject_upload(&mut self, finished: &FinishedUpload) -> Result<(), UploadError> {
        let pane_id = self.active_pane_id();
        self.inject_upload_to(pane_id, finished).await
    }

    /// Inject the completed upload path into a specific pane, failing if it closed meanwhile.
    pub async fn inject_upload_to(
        &mut self,
        pane_id: u32,
        finished: &FinishedUpload,
    ) -> Result<(), UploadError> {
        let Some(pane) = self.panes.get_mut(&pane_id) else {
            return Err(UploadError::Failed(format!("pane {pane_id} not found")));
        };
        let bracketed = pane.terminal().bracketed_paste();
        let bytes = upload::injection_bytes(pane.shell_family(), &finished.remote_path, bracketed);
        pane.pty()
            .write(&bytes)
            .await
            .map_err(|error| UploadError::Failed(error.to_string()))?;
        Ok(())
    }

    /// Start copy mode on the focused pane, from the viewer's current scroll top or the
    /// terminal cursor when at the live bottom.
    pub fn start_copy_mode(&mut self, view_top: Option<usize>) -> Result<CopyMode, SessionError> {
        let pane_id = self.active_pane_id();
        let session = self.name.clone();
        let pane = self
            .panes
            .get_mut(&pane_id)
            .ok_or(SessionError::PaneNotFound {
                pane: pane_id,
                session,
            })?;
        let snapshot = pane
            .terminal_mut()
            .snapshot()
            .map_err(|error| SessionError::Backend(error.to_string()))?;
        let rows = snapshot.rows.max(1);
        let cols = snapshot.cols.max(1);
        let scrollback = snapshot.scrollback_rows;
        let (cursor_line, cursor_col, view_top) = match view_top {
            Some(top) => {
                let top = top.min(scrollback);
                (top, 0, top)
            }
            None => {
                let row = usize::from(snapshot.cursor.row.min(snapshot.rows.saturating_sub(1)));
                let col = usize::from(snapshot.cursor.col.min(snapshot.cols.saturating_sub(1)));
                (scrollback.saturating_add(row), col, scrollback)
            }
        };
        Ok(CopyMode::new(
            pane_id,
            rows,
            cols,
            cursor_line,
            cursor_col,
            view_top,
        ))
    }

    /// Apply one copy-mode action to the pane's terminal, reading word rows on demand.
    pub fn copy_mode_action(
        &mut self,
        copy: &mut CopyMode,
        action: CopyModeAction,
    ) -> Result<CopyModeEffect, SessionError> {
        let session = self.name.clone();
        let pane = self
            .panes
            .get_mut(&copy.pane_id)
            .ok_or(SessionError::PaneNotFound {
                pane: copy.pane_id,
                session,
            })?;
        let scrollback = pane
            .terminal_mut()
            .scroll_metrics()
            .map(|(scrollback, _)| scrollback)
            .map_err(|error| SessionError::Backend(error.to_string()))?;
        Ok(copy.apply(action, scrollback, |line| {
            pane.terminal_mut().snapshot_line(line).unwrap_or_default()
        }))
    }

    /// Run a forward copy-mode search and remember its query for repeats.
    pub fn copy_mode_search(
        &mut self,
        copy: &mut CopyMode,
        query: &str,
    ) -> Result<bool, SessionError> {
        let session = self.name.clone();
        let pane = self
            .panes
            .get_mut(&copy.pane_id)
            .ok_or(SessionError::PaneNotFound {
                pane: copy.pane_id,
                session,
            })?;
        let scrollback = pane
            .terminal_mut()
            .scroll_metrics()
            .map(|(scrollback, _)| scrollback)
            .map_err(|error| SessionError::Backend(error.to_string()))?;
        Ok(copy.search(query, scrollback, |line| {
            pane.terminal_mut().snapshot_line(line).unwrap_or_default()
        }))
    }

    pub fn copy_mode_text(&mut self, copy: &CopyMode) -> Result<String, SessionError> {
        let Some((first, last)) = copy.selection_line_range() else {
            return Ok(String::new());
        };
        let session = self.name.clone();
        let pane = self
            .panes
            .get_mut(&copy.pane_id)
            .ok_or(SessionError::PaneNotFound {
                pane: copy.pane_id,
                session,
            })?;
        let rows = pane
            .terminal_mut()
            .snapshot_row_range(first, last)
            .map_err(|error| SessionError::Backend(error.to_string()))?;
        Ok(copy.extract_text(&rows, first))
    }

    /// Extract a native drag selection from the focused pane: absolute inclusive line range,
    /// terminal-relative column bounds, trailing blanks trimmed per line.
    pub fn selection_text(
        &mut self,
        first_line: usize,
        first_col: usize,
        last_line: usize,
        last_col: usize,
    ) -> Result<String, SessionError> {
        if first_line > last_line {
            return Ok(String::new());
        }
        let session = self.name.clone();
        let pane_id = self.active_pane_id();
        let pane = self
            .panes
            .get_mut(&pane_id)
            .ok_or(SessionError::PaneNotFound {
                pane: pane_id,
                session,
            })?;
        let snapshot = pane
            .terminal_mut()
            .snapshot()
            .map_err(|error| SessionError::Backend(error.to_string()))?;
        let cols = usize::from(snapshot.cols);
        let total = snapshot
            .scrollback_rows
            .saturating_add(usize::from(snapshot.rows));
        if cols == 0 || total == 0 {
            return Ok(String::new());
        }
        let first = first_line.min(total - 1);
        let last = last_line.min(total - 1);
        let max_col = cols - 1;
        let first_col = first_col.min(max_col);
        let last_col = last_col.min(max_col);
        let rows = pane
            .terminal_mut()
            .snapshot_row_range(first, last)
            .map_err(|error| SessionError::Backend(error.to_string()))?;
        let mut out = String::new();
        for (offset, row) in rows.iter().enumerate() {
            let line = first + offset;
            let from = if line == first { first_col } else { 0 };
            let to = if line == last { last_col } else { max_col };
            let mut text = String::new();
            if from <= to {
                for cell in row.cells.iter().take(to + 1).skip(from) {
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
            // Soft-wrapped rows continue without a newline; keep boundary blanks intact.
            let joins_next = row.wrap && line < last;
            if !joins_next {
                let trimmed = text.trim_end().len();
                text.truncate(trimmed);
            }
            out.push_str(&text);
            if line < last && !row.wrap {
                out.push('\n');
            }
        }
        Ok(out)
    }

    /// Visible pane rectangles with each pane's current absolute scroll view.
    pub fn pane_views(&self) -> Vec<PaneView> {
        let Some(tab) = self.tabs.get(self.active_tab) else {
            return Vec::new();
        };
        let geometry = tab.geometry(self.content_rect());
        geometry
            .panes
            .iter()
            .filter_map(|pane_rect| {
                let pane = self.panes.get(&pane_rect.pane_id)?;
                Some(PaneView {
                    row: pane_rect.rect.y,
                    col: pane_rect.rect.x,
                    rows: pane_rect.rect.height,
                    cols: pane_rect.rect.width,
                    top: pane.snapshot.scrollbar_offset.min(u32::MAX as usize) as u32,
                    scrollback: pane.snapshot.scrollback_rows.min(u32::MAX as usize) as u32,
                })
            })
            .collect()
    }

    /// Composed-grid rectangle of the focused pane in the active tab.
    pub fn focused_pane_rect(&self) -> Option<Rect> {
        let tab = self.tabs.get(self.active_tab)?;
        let focused = tab.focused_pane_id();
        tab.geometry(self.content_rect()).pane(focused)
    }

    /// Inner rectangles of every visible pane in the active tab, in overlay order.
    pub fn visible_pane_rects(&self) -> Vec<Rect> {
        let Some(tab) = self.tabs.get(self.active_tab) else {
            return Vec::new();
        };
        tab.geometry(self.content_rect())
            .panes
            .into_iter()
            .map(|pane| pane.rect)
            .collect()
    }

    /// Outer rectangle of a visible floating pane covering a non-focused tile pane.
    pub fn copy_mode_occluder(&self) -> Option<Rect> {
        let tab = self.tabs.get(self.active_tab)?;
        let floating = tab.floating_pane_id()?;
        if floating == tab.focused_pane_id() {
            return None;
        }
        tab.floating_rects(self.content_rect())
            .map(|(outer, _)| outer)
    }

    /// Compose the active tab at a viewer's absolute scroll top, restoring the shared
    /// terminal to the live bottom afterwards.
    pub fn compose_at_scroll(
        &mut self,
        scroll_top: Option<usize>,
    ) -> Result<ComposedGrid, SessionError> {
        let mut out = ComposedGrid::empty();
        self.compose_at_scroll_into(scroll_top, &mut out)?;
        Ok(out)
    }

    pub fn compose_at_scroll_into(
        &mut self,
        scroll_top: Option<usize>,
        out: &mut ComposedGrid,
    ) -> Result<(), SessionError> {
        let Some(top) = scroll_top else {
            return self.compose_into(out);
        };
        let focused = self.active_pane_id();
        let (scrollback_rows, _) = self
            .active_pane_mut()
            .terminal_mut()
            .scroll_metrics()
            .map_err(|error| SessionError::Backend(error.to_string()))?;
        let top = top.min(scrollback_rows);
        let delta = scrollback_rows.saturating_sub(top).min(i32::MAX as usize) as i32;
        if let Some(pane) = self.panes.get_mut(&focused) {
            pane.terminal.scroll_to_bottom();
            if delta > 0 {
                pane.terminal.scroll_viewport(delta);
            }
        }
        let result = self.compose_into(out);
        if let Some(pane) = self.panes.get_mut(&focused) {
            pane.terminal.scroll_to_bottom();
        }
        result
    }

    /// Compose the active tab into a cell grid (R9, R35, R66, R67).
    pub fn compose(&mut self) -> Result<ComposedGrid, SessionError> {
        let mut out = ComposedGrid::empty();
        self.compose_into(&mut out)?;
        Ok(out)
    }

    pub fn compose_into(&mut self, out: &mut ComposedGrid) -> Result<(), SessionError> {
        self.refresh_auto_titles();
        let area = self.content_rect();
        let geometry = {
            let tab = &self.tabs[self.active_tab];
            tab.geometry(area)
        };
        let pane_ids: Vec<u32> = geometry.panes.iter().map(|pane| pane.pane_id).collect();
        for pane_id in &pane_ids {
            let Some(pane) = self.panes.get_mut(pane_id) else {
                continue;
            };
            pane.terminal
                .snapshot_into(&mut pane.snapshot)
                .map_err(|error| SessionError::Backend(error.to_string()))?;
        }
        self.graphics.set_visible_panes(&pane_ids);
        let mut removes_all = Vec::new();
        for pane_rect in &geometry.panes {
            let Some(pane) = self.panes.get(&pane_rect.pane_id) else {
                continue;
            };
            let removes =
                self.graphics
                    .sync_pane(pane_rect.pane_id, pane_rect.rect, &pane.snapshot);
            removes_all.extend(removes);
        }
        self.push_graphics_removes(removes_all);
        let tab = &self.tabs[self.active_tab];
        if let Some((outer, _)) = tab.floating_rects(area)
            && let Some(floating) = tab.floating_pane_id()
        {
            self.graphics.occlude_placements(outer, floating);
        }
        let refs: Vec<PaneSnapshot<'_>> = pane_ids
            .iter()
            .filter_map(|pane_id| {
                self.panes.get(pane_id).map(|pane| PaneSnapshot {
                    pane_id: *pane_id,
                    snapshot: &pane.snapshot,
                })
            })
            .collect();
        let tab = &self.tabs[self.active_tab];
        let focused = tab.focused_pane_id();
        let options = ComposeOptions {
            dim_unfocused: self.dim_unfocused,
            tab_titles: self.tab_titles(),
            status: self.status_line_for(self.active_tab),
            border_lines: self.border_lines,
            pane_active_border: self.pane_active_border,
        };
        compositor::compose_into(
            &ComposeParams {
                cols: self.grid_cols,
                rows: self.grid_rows,
                position: self.tabs_position,
                tab_count: self.tabs.len(),
                active_tab_index: self.active_tab,
                layout: tab.layout(),
                focused_pane: focused,
                zoomed_pane: tab.zoomed_pane_id(),
                floating_pane: tab.floating_pane_id(),
            },
            &refs,
            &options,
            out,
        );
        Ok(())
    }

    /// Create a tab with one pane running the resolved shell and activate it (R5, R82).
    pub fn new_tab(&mut self) -> Result<NewTabInfo, SessionError> {
        if let Err(limit) = check_tab_limit(self.tabs.len()) {
            return Err(SessionError::Limit(limit));
        }
        if let Err(limit) = check_pane_limit(self.panes.len()) {
            return Err(SessionError::Limit(limit));
        }
        let area = self.content_rect();
        if area.is_empty() {
            return Err(SessionError::Layout(LayoutError::NoRoom));
        }
        let pane_id = self.factory.allocate_pane_id()?;
        let cwd = self.active_pane().inheritance_cwd();
        let pane = self.factory.create_pane(
            &self.name,
            pane_id,
            area.width,
            area.height,
            self.cell_metrics,
            cwd.as_deref(),
        )?;
        self.tabs.push(Tab::new(pane_id));
        self.panes.insert(pane_id, pane);
        self.active_tab = self.tabs.len() - 1;
        self.sync_active_tab_sizes()?;
        self.refresh_status();
        self.bump_view();
        Ok(NewTabInfo {
            tab_index: self.active_tab as u16 + 1,
            pane_id,
        })
    }

    /// Split the focused pane, focus the new pane and resize affected PTYs (R66, R69, R82).
    pub fn new_pane(&mut self) -> Result<u32, SessionError> {
        if let Err(limit) = check_pane_limit(self.panes.len()) {
            return Err(SessionError::Limit(limit));
        }
        let area = self.content_rect();
        let split_metrics = self.split_cell_metrics();
        let (_, new_rect) = self.tabs[self.active_tab]
            .split_preview_with_cell_metrics(placeholder_pane_id(), area, split_metrics)
            .map_err(SessionError::Layout)?;
        if new_rect.is_empty() {
            return Err(SessionError::Layout(LayoutError::NoRoom));
        }
        let pane_id = self.factory.allocate_pane_id()?;
        let cwd = self.active_pane().inheritance_cwd();
        let pane = self.factory.create_pane(
            &self.name,
            pane_id,
            new_rect.width,
            new_rect.height,
            self.cell_metrics,
            cwd.as_deref(),
        )?;
        self.tabs[self.active_tab]
            .add_pane_with_cell_metrics(pane_id, area, split_metrics)
            .map_err(SessionError::Layout)?;
        self.panes.insert(pane_id, pane);
        self.sync_active_tab_sizes()?;
        self.refresh_status();
        self.bump_view();
        Ok(pane_id)
    }

    /// Create a centered floating pane above the tiled layout and focus it.
    pub fn new_floating_pane(&mut self) -> Result<u32, SessionError> {
        if let Err(limit) = check_pane_limit(self.panes.len()) {
            return Err(SessionError::Limit(limit));
        }
        let area = self.content_rect();
        let inner = self.tabs[self.active_tab]
            .planned_floating_rect(area)
            .map_err(SessionError::Layout)?;
        if inner.is_empty() {
            return Err(SessionError::Layout(LayoutError::NoRoomFloating));
        }
        let pane_id = self.factory.allocate_pane_id()?;
        let cwd = self.active_pane().inheritance_cwd();
        let pane = self.factory.create_pane(
            &self.name,
            pane_id,
            inner.width,
            inner.height,
            self.cell_metrics,
            cwd.as_deref(),
        )?;
        self.tabs[self.active_tab]
            .add_floating_pane(pane_id, area)
            .map_err(SessionError::Layout)?;
        self.panes.insert(pane_id, pane);
        self.sync_active_tab_sizes()?;
        self.refresh_status();
        self.bump_view();
        Ok(pane_id)
    }

    /// Toggle zoom on the active pane or on a targeted pane (selecting its tab).
    pub fn toggle_zoom(&mut self, pane: Option<u32>) -> Result<bool, SessionError> {
        let pane_id = match pane {
            Some(pane_id) => {
                let Some(tab_index) = self.tabs.iter().position(|tab| tab.contains_pane(pane_id))
                else {
                    return Err(SessionError::PaneNotFound {
                        pane: pane_id,
                        session: self.name.clone(),
                    });
                };
                self.active_tab = tab_index;
                if !self.tabs[tab_index].focus(pane_id) {
                    return Err(SessionError::PaneNotFound {
                        pane: pane_id,
                        session: self.name.clone(),
                    });
                }
                pane_id
            }
            None => self.active_pane_id(),
        };
        let zoomed = self.tabs[self.active_tab]
            .toggle_zoom(pane_id)
            .map_err(SessionError::Layout)?;
        self.sync_active_tab_sizes()?;
        self.refresh_status();
        self.bump_view();
        Ok(zoomed)
    }

    /// Resize a tiled pane's nearest border in `direction` by `cells`.
    pub fn resize_pane(
        &mut self,
        pane: Option<u32>,
        direction: PaneResizeDirection,
        cells: u16,
    ) -> Result<bool, SessionError> {
        let pane_id = match pane {
            Some(pane_id) => {
                self.select_pane(pane_id)?;
                pane_id
            }
            None => self.active_pane_id(),
        };
        let area = self.content_rect();
        let changed = self.tabs[self.active_tab]
            .resize_pane(pane_id, direction, cells, area)
            .map_err(SessionError::Layout)?;
        if changed {
            self.sync_active_tab_sizes()?;
            self.bump_view();
        }
        Ok(changed)
    }

    /// Swap a tiled pane with its previous (`Up`) or next (`Down`) pane in layout order.
    pub fn swap_pane(
        &mut self,
        pane: Option<u32>,
        direction: PaneSwapDirection,
    ) -> Result<bool, SessionError> {
        let pane_id = match pane {
            Some(pane_id) => {
                self.select_pane(pane_id)?;
                pane_id
            }
            None => self.active_pane_id(),
        };
        let changed = self.tabs[self.active_tab]
            .swap_pane(pane_id, direction)
            .map_err(SessionError::Layout)?;
        if changed {
            self.sync_active_tab_sizes()?;
            self.bump_view();
        }
        Ok(changed)
    }

    /// Select a 1-based tab index, resizing its panes to the current grid (R6, R68).
    pub fn select_tab(&mut self, index: u16) -> Result<u32, SessionError> {
        let index = self.validate_tab_index(index)?;
        let changed = index != self.active_tab;
        self.active_tab = index;
        self.sync_active_tab_sizes()?;
        self.refresh_status();
        if changed {
            self.bump_view();
        }
        Ok(self.active_pane_id())
    }

    /// Select a viewer's tab without bumping the shared view epoch; only that viewer resets
    /// scroll/copy state, and the tab also becomes the default for new viewers/headless control.
    pub fn activate_viewer_tab(&mut self, index: u16) -> Result<u32, SessionError> {
        let index = self.validate_tab_index(index)?;
        self.active_tab = index;
        self.sync_active_tab_sizes()?;
        Ok(self.active_pane_id())
    }

    fn validate_tab_index(&self, index: u16) -> Result<usize, SessionError> {
        if index == 0 || index as usize > self.tabs.len() {
            return Err(SessionError::TabNotFound {
                index,
                session: self.name.clone(),
            });
        }
        Ok(index as usize - 1)
    }

    fn remove_tab_at(&mut self, index0: usize) -> CloseOutcome {
        let tab = self.tabs.remove(index0);
        for pane_id in tab.pane_ids() {
            self.panes.remove(&pane_id);
            let removes = self.graphics.remove_pane(pane_id);
            self.push_graphics_removes(removes);
        }
        self.bump_view();
        if self.tabs.is_empty() {
            self.active_tab = 0;
            return CloseOutcome::SessionEnded;
        }
        if index0 < self.active_tab {
            self.active_tab -= 1;
        } else if index0 == self.active_tab {
            self.active_tab = index0.min(self.tabs.len() - 1);
        }
        CloseOutcome::TabClosed
    }

    /// Close a 1-based tab and all its panes (R7, R8).
    pub fn close_tab(&mut self, index: u16) -> Result<CloseOutcome, SessionError> {
        let index0 = self.validate_tab_index(index)?;
        let outcome = self.remove_tab_at(index0);
        if outcome == CloseOutcome::TabClosed {
            self.sync_active_tab_sizes()?;
            self.refresh_status();
        }
        Ok(outcome)
    }

    /// Close a pane, collapsing the layout; the last pane closes its tab (R56).
    pub fn close_pane(&mut self, pane_id: u32) -> Result<CloseOutcome, SessionError> {
        let Some(tab_index) = self.tabs.iter().position(|tab| tab.contains_pane(pane_id)) else {
            return Err(SessionError::PaneNotFound {
                pane: pane_id,
                session: self.name.clone(),
            });
        };
        let remaining = self.tabs[tab_index]
            .close_pane(pane_id)
            .map_err(SessionError::Layout)?;
        self.panes.remove(&pane_id);
        let removes = self.graphics.remove_pane(pane_id);
        self.push_graphics_removes(removes);
        match remaining {
            Some(focused_pane) => {
                self.sync_tab_sizes(tab_index)?;
                self.refresh_status();
                self.bump_view();
                Ok(CloseOutcome::PaneClosed { focused_pane })
            }
            None => {
                let outcome = self.remove_tab_at(tab_index);
                if outcome == CloseOutcome::TabClosed {
                    self.sync_active_tab_sizes()?;
                    self.refresh_status();
                }
                Ok(outcome)
            }
        }
    }

    /// Select the tab containing `pane_id` and focus that pane (R55, R65).
    pub fn select_pane(&mut self, pane_id: u32) -> Result<(u16, u32), SessionError> {
        let Some(tab_index) = self.tabs.iter().position(|tab| tab.contains_pane(pane_id)) else {
            return Err(SessionError::PaneNotFound {
                pane: pane_id,
                session: self.name.clone(),
            });
        };
        let before_tab = self.active_tab;
        let before_pane = self.active_pane_id();
        self.tabs[tab_index].focus(pane_id);
        self.active_tab = tab_index;
        self.sync_active_tab_sizes()?;
        self.refresh_status();
        if before_tab != self.active_tab || before_pane != pane_id {
            self.bump_view();
        }
        Ok((self.active_tab as u16 + 1, pane_id))
    }

    /// Cycle focus in the active tab in depth-first layout order (R67).
    pub fn next_pane(&mut self) -> Result<u32, SessionError> {
        let before = self.active_pane_id();
        let was_zoomed = self.tabs[self.active_tab].zoomed_pane_id().is_some();
        let focused = self.tabs[self.active_tab].next_pane();
        if was_zoomed && self.tabs[self.active_tab].zoomed_pane_id().is_none() {
            self.sync_active_tab_sizes()?;
        }
        if focused != before {
            self.bump_view();
        }
        Ok(focused)
    }

    /// Focus the adjacent pane in the given spatial direction, if one exists.
    pub fn focus_pane_direction(&mut self, direction: FocusDirection) -> Option<u32> {
        let current_id = self.active_pane_id();
        let tab = &self.tabs[self.active_tab];
        let floating = tab.floating_pane_id();
        if floating == Some(current_id) {
            return None;
        }
        let area = self.content_rect();
        let geometry = tab.geometry(area);
        let target = directional_neighbor(&geometry.panes, current_id, direction, floating)?;
        let changed = self.tabs[self.active_tab].focus(target);
        if changed {
            self.bump_view();
        }
        changed.then_some(target)
    }

    /// 1-based tab list information for control output (R70).
    pub fn tab_infos(&self) -> Vec<(u16, bool, u16)> {
        self.tabs
            .iter()
            .enumerate()
            .map(|(index, tab)| {
                (
                    index as u16 + 1,
                    index == self.active_tab,
                    tab.pane_ids().len() as u16,
                )
            })
            .collect()
    }
}

/// The daemon's in-memory session table.
pub struct SessionManager {
    sessions: HashMap<String, Session>,
    factory: PaneFactory,
    status: Arc<StatusEngine>,
    dim_unfocused: bool,
    border_lines: BorderLines,
    pane_active_border: Option<Rgb>,
}

impl Default for SessionManager {
    fn default() -> Self {
        Self::new(None)
    }
}

impl SessionManager {
    pub fn new(configured_shell: Option<String>) -> Self {
        Self {
            sessions: HashMap::new(),
            factory: PaneFactory::new(configured_shell),
            status: StatusEngine::default_engine(),
            dim_unfocused: true,
            border_lines: BorderLines::Single,
            pane_active_border: None,
        }
    }

    /// Build a manager from a validated configuration, loading Lua plugins once.
    pub fn from_config(config: &Config) -> Result<Self, String> {
        let status = StatusEngine::from_config(config)?;
        Ok(Self {
            sessions: HashMap::new(),
            factory: PaneFactory::new(config.shell.clone()),
            status,
            dim_unfocused: config.colors.unfocused_dim > 0.0,
            border_lines: config.panes.border_lines,
            pane_active_border: config.panes.active_border_color,
        })
    }

    /// Wake the daemon pump when a pane's PTY produces or closes its output.
    pub(crate) fn set_pump_wake(&mut self, wake: Arc<Notify>) {
        self.factory.wake = Some(wake);
    }

    /// Apply updated daemon-owned configuration to the manager and every live session.
    pub fn apply_config(&mut self, config: &Config, status: Arc<StatusEngine>) {
        self.factory.configured_shell = config.shell.clone();
        self.status = status.clone();
        self.dim_unfocused = config.colors.unfocused_dim > 0.0;
        self.border_lines = config.panes.border_lines;
        self.pane_active_border = config.panes.active_border_color;
        for session in self.sessions.values_mut() {
            session.apply_config(config, status.clone());
        }
    }

    /// Create a manager with an injected shell resolver for tests.
    pub fn with_resolver<R>(configured_shell: Option<String>, resolver: R) -> Self
    where
        R: Fn(Option<&str>) -> Result<ResolvedShell, ShellError> + Send + Sync + 'static,
    {
        Self {
            sessions: HashMap::new(),
            factory: PaneFactory::with_resolver(configured_shell, resolver),
            status: StatusEngine::default_engine(),
            dim_unfocused: true,
            border_lines: BorderLines::Single,
            pane_active_border: None,
        }
    }

    pub fn session(&self, name: &str) -> Option<&Session> {
        self.sessions.get(name)
    }

    pub fn session_mut(&mut self, name: &str) -> Option<&mut Session> {
        self.sessions.get_mut(name)
    }

    pub fn session_count(&self) -> usize {
        self.sessions.len()
    }

    pub fn session_names(&self) -> Vec<&str> {
        let mut names: Vec<&str> = self.sessions.keys().map(String::as_str).collect();
        names.sort_unstable();
        names
    }

    fn session_mut_named(&mut self, name: &str) -> Result<&mut Session, SessionError> {
        self.sessions
            .get_mut(name)
            .ok_or_else(|| SessionError::NotFound(name.to_string()))
    }

    /// Attach to a session, creating it with one tab and pane when absent (R1, R2).
    pub fn attach(&mut self, name: &str, cols: u16, rows: u16) -> Result<AttachInfo, SessionError> {
        validate_session_name(name)?;
        if cols == 0 || rows == 0 {
            return Err(SessionError::Backend(
                "terminal dimensions must be non-zero".to_string(),
            ));
        }
        if let Some(session) = self.sessions.get_mut(name) {
            session.resize(cols, rows)?;
            session.viewers = session.viewers.saturating_add(1);
            return Ok(AttachInfo {
                pane_id: session.active_pane_id(),
                created: false,
            });
        }

        let pane_id = self.create_session_storage(name, cols, rows, 1)?;
        Ok(AttachInfo {
            pane_id,
            created: true,
        })
    }

    /// Create a detached session with one tab and pane running the resolved shell (R50).
    pub fn new_session(&mut self, name: &str, cols: u16, rows: u16) -> Result<u32, SessionError> {
        validate_session_name(name)?;
        if self.sessions.contains_key(name) {
            return Err(SessionError::Duplicate(name.to_string()));
        }
        if cols == 0 || rows == 0 {
            return Err(SessionError::Backend(
                "terminal dimensions must be non-zero".to_string(),
            ));
        }
        self.create_session_storage(name, cols, rows, 0)
    }

    fn create_session_storage(
        &mut self,
        name: &str,
        cols: u16,
        rows: u16,
        viewers: u32,
    ) -> Result<u32, SessionError> {
        let area = content_rect(cols, rows, TabsPosition::Top);
        let pane_cols = area.width.max(1);
        let pane_rows = area.height.max(1);
        let pane_id = self.factory.allocate_pane_id()?;
        let pane = self.factory.create_pane(
            name,
            pane_id,
            pane_cols,
            pane_rows,
            CellMetrics::default(),
            None,
        )?;
        let mut session = Session {
            name: name.to_string(),
            tabs: vec![Tab::new(pane_id)],
            panes: HashMap::from([(pane_id, pane)]),
            active_tab: 0,
            viewers,
            grid_cols: cols,
            grid_rows: rows,
            cell_metrics: CellMetrics::default(),
            viewport: ViewportMetrics::default(),
            tabs_position: TabsPosition::Top,
            factory: self.factory.clone(),
            status: self.status.clone(),
            status_lines: Vec::new(),
            dim_unfocused: self.dim_unfocused,
            border_lines: self.border_lines,
            pane_active_border: self.pane_active_border,
            graphics: GraphicsStore::default(),
            graphics_removes: Vec::new(),
            graphics_removes_seq: 0,
            view_epoch: 0,
        };
        session.refresh_status();
        self.sessions.insert(name.to_string(), session);
        Ok(pane_id)
    }

    /// Rename a session, preserving its panes and attached state.
    pub fn rename_session(&mut self, old: &str, new: &str) -> Result<(), SessionError> {
        validate_session_name(new)?;
        if old == new {
            if self.sessions.contains_key(old) {
                return Ok(());
            }
            return Err(SessionError::NotFound(old.to_string()));
        }
        if self.sessions.contains_key(new) {
            return Err(SessionError::Duplicate(new.to_string()));
        }
        let mut session = self
            .sessions
            .remove(old)
            .ok_or_else(|| SessionError::NotFound(old.to_string()))?;
        session.set_name(new.to_string());
        self.sessions.insert(new.to_string(), session);
        Ok(())
    }

    /// Rename a tab in a session (1-based index, or active when `None`).
    pub fn rename_tab(
        &mut self,
        name: &str,
        index: Option<u16>,
        title: &str,
    ) -> Result<u16, SessionError> {
        self.session_mut_named(name)?.rename_tab(index, title)
    }

    pub fn status_engine(&self) -> &Arc<StatusEngine> {
        &self.status
    }

    /// Execute a tmux-like command line against a session (prompt and CLI control).
    pub fn dispatch_command(
        &mut self,
        session: &str,
        line: &str,
    ) -> Result<crate::command::CommandReply, String> {
        crate::command::dispatch(self, session, line)
    }

    /// Execute a command line for an attached viewer's active zero-based tab.
    pub fn dispatch_viewer_command(
        &mut self,
        session: &str,
        line: &str,
        viewer_tab: usize,
    ) -> Result<crate::command::CommandReply, String> {
        crate::command::dispatch_for_viewer(self, session, line, viewer_tab)
    }

    /// Release one attached viewer while keeping the session's processes alive (R9).
    pub fn detach(&mut self, name: &str) -> Result<(), SessionError> {
        let session = self.session_mut_named(name)?;
        session.viewers = session.viewers.saturating_sub(1);
        Ok(())
    }

    /// Close a session and terminate all its pane processes.
    pub fn close_session(&mut self, name: &str) -> Result<(), SessionError> {
        let session = self
            .sessions
            .remove(name)
            .ok_or_else(|| SessionError::NotFound(name.to_string()))?;
        drop(session);
        Ok(())
    }

    /// Create a new tab in a session (R5).
    pub fn new_tab(&mut self, name: &str) -> Result<NewTabInfo, SessionError> {
        self.session_mut_named(name)?.new_tab()
    }

    /// Split a pane in a session (R66).
    pub fn new_pane(&mut self, name: &str) -> Result<u32, SessionError> {
        self.session_mut_named(name)?.new_pane()
    }

    /// Create a floating pane above the active tab's tiles.
    pub fn new_floating_pane(&mut self, name: &str) -> Result<u32, SessionError> {
        self.session_mut_named(name)?.new_floating_pane()
    }

    /// Toggle zoom on the active pane or a targeted pane.
    pub fn toggle_zoom(&mut self, name: &str, pane: Option<u32>) -> Result<bool, SessionError> {
        self.session_mut_named(name)?.toggle_zoom(pane)
    }

    /// Resize a tiled pane in a session.
    pub fn resize_pane(
        &mut self,
        name: &str,
        pane: Option<u32>,
        direction: PaneResizeDirection,
        cells: u16,
    ) -> Result<bool, SessionError> {
        self.session_mut_named(name)?
            .resize_pane(pane, direction, cells)
    }

    /// Swap a tiled pane's layout position in a session.
    pub fn swap_pane(
        &mut self,
        name: &str,
        pane: Option<u32>,
        direction: PaneSwapDirection,
    ) -> Result<bool, SessionError> {
        self.session_mut_named(name)?.swap_pane(pane, direction)
    }

    /// Select a tab in a session (R6).
    pub fn select_tab(&mut self, name: &str, index: u16) -> Result<u32, SessionError> {
        self.session_mut_named(name)?.select_tab(index)
    }

    /// Close a tab, removing the session when it was the last tab (R7, R8).
    pub fn close_tab(&mut self, name: &str, index: u16) -> Result<CloseOutcome, SessionError> {
        let outcome = self.session_mut_named(name)?.close_tab(index)?;
        if outcome == CloseOutcome::SessionEnded {
            self.sessions.remove(name);
        }
        Ok(outcome)
    }

    /// Close a pane in a session, removing the session when it was the last pane.
    pub fn close_pane(&mut self, name: &str, pane_id: u32) -> Result<CloseOutcome, SessionError> {
        let outcome = self.session_mut_named(name)?.close_pane(pane_id)?;
        if outcome == CloseOutcome::SessionEnded {
            self.sessions.remove(name);
        }
        Ok(outcome)
    }

    /// Select the tab and focus of a pane (R55).
    pub fn select_pane(&mut self, name: &str, pane_id: u32) -> Result<(u16, u32), SessionError> {
        self.session_mut_named(name)?.select_pane(pane_id)
    }

    /// Cycle pane focus in the active tab (R67).
    pub fn next_pane(&mut self, name: &str) -> Result<u32, SessionError> {
        self.session_mut_named(name)?.next_pane()
    }
}

fn directional_neighbor(
    panes: &[PaneRect],
    current_id: u32,
    direction: FocusDirection,
    excluded: Option<u32>,
) -> Option<u32> {
    let current = panes.iter().find(|pane| pane.pane_id == current_id)?.rect;
    let current_x = u32::from(current.x);
    let current_y = u32::from(current.y);
    let current_right = current_x + u32::from(current.width);
    let current_bottom = current_y + u32::from(current.height);
    let mut best: Option<(u32, u32, u32)> = None;
    for pane in panes {
        if pane.pane_id == current_id || Some(pane.pane_id) == excluded || pane.rect.is_empty() {
            continue;
        }
        let rect = pane.rect;
        let x = u32::from(rect.x);
        let y = u32::from(rect.y);
        let right = x + u32::from(rect.width);
        let bottom = y + u32::from(rect.height);
        let overlap = match direction {
            FocusDirection::Left | FocusDirection::Right => {
                y < current_bottom && current_y < bottom
            }
            FocusDirection::Up | FocusDirection::Down => x < current_right && current_x < right,
        };
        if !overlap {
            continue;
        }
        let (distance, orth_distance) = match direction {
            FocusDirection::Left if right <= current_x => (
                current_x - right,
                center_distance(
                    2 * y + u32::from(rect.height),
                    2 * current_y + u32::from(current.height),
                ),
            ),
            FocusDirection::Right if x >= current_right => (
                x - current_right,
                center_distance(
                    2 * y + u32::from(rect.height),
                    2 * current_y + u32::from(current.height),
                ),
            ),
            FocusDirection::Up if bottom <= current_y => (
                current_y - bottom,
                center_distance(
                    2 * x + u32::from(rect.width),
                    2 * current_x + u32::from(current.width),
                ),
            ),
            FocusDirection::Down if y >= current_bottom => (
                y - current_bottom,
                center_distance(
                    2 * x + u32::from(rect.width),
                    2 * current_x + u32::from(current.width),
                ),
            ),
            _ => continue,
        };
        let candidate = (distance, orth_distance, pane.pane_id);
        if best.is_none_or(|best| candidate < best) {
            best = Some(candidate);
        }
    }
    best.map(|(_, _, pane_id)| pane_id)
}

fn center_distance(a: u32, b: u32) -> u32 {
    a.abs_diff(b)
}

/// Automatic tab title: the focused pane's OSC title when set, else its shell name.
fn pane_auto_title(pane: &Pane) -> String {
    let title = sanitize_auto_title(&pane.terminal.title());
    if title.is_empty() {
        pane.shell_name.clone()
    } else {
        title
    }
}

fn sanitize_auto_title(raw: &str) -> String {
    let cleaned: String = raw.chars().filter(|ch| !ch.is_control()).collect();
    let trimmed = cleaned.trim();
    let normalized = executable_basename(trimmed).unwrap_or(trimmed);
    normalized.chars().take(64).collect()
}

/// ConPTY and shells often publish the shell executable path as the OSC title;
/// show just the program name (`pwsh`, `zsh`) without directory or `.exe`.
fn executable_basename(title: &str) -> Option<&str> {
    let bytes = title.as_bytes();
    let drive_path = bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/');
    let exe_suffix =
        title.len() >= 4 && title.as_bytes()[title.len() - 4..].eq_ignore_ascii_case(b".exe");
    let path_like = drive_path || title.starts_with("\\\\") || title.starts_with('/');
    if !path_like && !exe_suffix {
        return None;
    }
    let base = title.rsplit(['/', '\\']).next()?;
    let base = if base.len() >= 4 && base.as_bytes()[base.len() - 4..].eq_ignore_ascii_case(b".exe")
    {
        &base[..base.len() - 4]
    } else {
        base
    };
    (!base.is_empty()).then_some(base)
}

fn validate_tab_title(title: &str) -> Result<String, SessionError> {
    let title = title.trim();
    if title.is_empty() {
        return Err(SessionError::InvalidTabTitle(
            "title must not be empty".to_string(),
        ));
    }
    if title.chars().count() > 64 {
        return Err(SessionError::InvalidTabTitle(
            "title must be at most 64 characters".to_string(),
        ));
    }
    if title.chars().any(|ch| ch.is_control()) {
        return Err(SessionError::InvalidTabTitle(
            "title must not contain control characters".to_string(),
        ));
    }
    Ok(title.to_string())
}

fn find_cwd_sequence(bytes: &[u8]) -> Option<(usize, usize, bool)> {
    const OSC7: &[u8] = b"\x1b]7;";
    const OSC99: &[u8] = b"\x1b]9;9;";
    let mut best: Option<(usize, usize, bool)> = None;
    for (needle, osc7) in [(OSC7, true), (OSC99, false)] {
        if let Some(pos) = bytes
            .windows(needle.len())
            .position(|window| window == needle)
        {
            let candidate = (pos, needle.len(), osc7);
            if best.is_none_or(|current| candidate.0 < current.0) {
                best = Some(candidate);
            }
        }
    }
    best
}

fn find_osc_terminator(bytes: &[u8]) -> Option<(usize, usize)> {
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            0x07 => return Some((index, 1)),
            0x1b if bytes.get(index + 1) == Some(&b'\\') => return Some((index, 2)),
            _ => index += 1,
        }
    }
    None
}

fn parse_cwd_payload(payload: &str, osc7: bool) -> Option<String> {
    let raw = if osc7 {
        let rest = payload.strip_prefix("file://")?;
        let slash = rest.find('/')?;
        &rest[slash..]
    } else {
        payload
    };
    let decoded = percent_decode(raw)?;
    if decoded.is_empty() || decoded.contains('\0') {
        return None;
    }
    let candidate = if cfg!(windows) {
        let without_leading = decoded
            .strip_prefix('/')
            .filter(|rest| {
                let bytes = rest.as_bytes();
                bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
            })
            .unwrap_or(&decoded);
        without_leading.replace('/', "\\")
    } else {
        decoded
    };
    let path = PathBuf::from(&candidate);
    if !path.is_absolute() {
        return None;
    }
    Some(candidate)
}

fn percent_decode(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            if index + 2 >= bytes.len() {
                return None;
            }
            let hex = std::str::from_utf8(&bytes[index + 1..index + 3]).ok()?;
            let value = u8::from_str_radix(hex, 16).ok()?;
            out.push(value);
            index += 3;
        } else {
            out.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn foreground_cwd(pid: u32) -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        windows_descendant_cwd(pid)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = pid;
        None
    }
}

fn pane_cwd(pid: u32) -> Option<PathBuf> {
    foreground_cwd(pid).or_else(|| process_cwd(pid))
}

fn select_inheritance_cwd(
    osc: Option<PathBuf>,
    shell: Option<PathBuf>,
    foreground: Option<PathBuf>,
    stored: Option<PathBuf>,
) -> Option<PathBuf> {
    if let Some(osc) = osc {
        if shell.as_deref().is_some_and(|shell| !same_cwd(shell, &osc)) {
            return Some(osc);
        }
        return foreground.or(Some(osc));
    }
    foreground.or(shell).or(stored)
}

fn same_cwd(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}

fn select_descendant_cwd(
    root: u32,
    entries: &[(u32, u32)],
    mut read_cwd: impl FnMut(u32) -> Option<PathBuf>,
) -> Option<PathBuf> {
    let mut visited = vec![root];
    let mut pending = vec![(root, 0usize)];
    let mut best: Option<(usize, PathBuf)> = None;
    let mut checked = 0usize;
    while let Some((parent, depth)) = pending.pop() {
        for &(entry_parent, child) in entries {
            if entry_parent != parent || visited.contains(&child) {
                continue;
            }
            visited.push(child);
            let next_depth = depth + 1;
            if let Some(cwd) = read_cwd(child)
                && best
                    .as_ref()
                    .is_none_or(|(best_depth, _)| next_depth >= *best_depth)
            {
                best = Some((next_depth, cwd));
            }
            pending.push((child, next_depth));
            checked += 1;
            if checked >= 4096 {
                return best.map(|(_, cwd)| cwd);
            }
        }
    }
    best.map(|(_, cwd)| cwd)
}

#[cfg(target_os = "windows")]
fn windows_descendant_cwd(root_pid: u32) -> Option<PathBuf> {
    use std::ffi::c_void;
    type Handle = *mut c_void;
    const TH32CS_SNAPPROCESS: u32 = 0x0000_0002;
    const INVALID_HANDLE_VALUE: Handle = -1isize as Handle;

    #[repr(C)]
    struct ProcessEntry32W {
        dw_size: u32,
        cnt_usage: u32,
        th32_process_id: u32,
        th32_default_heap_id: usize,
        th32_module_id: u32,
        cnt_threads: u32,
        th32_parent_process_id: u32,
        pc_pri_class_base: i32,
        dw_flags: u32,
        sz_exe_file: [u16; 260],
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> Handle;
        fn Process32FirstW(snapshot: Handle, entry: *mut ProcessEntry32W) -> i32;
        fn Process32NextW(snapshot: Handle, entry: *mut ProcessEntry32W) -> i32;
        fn CloseHandle(handle: Handle) -> i32;
    }

    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snapshot == INVALID_HANDLE_VALUE {
        return None;
    }
    let mut entries = Vec::new();
    let mut entry: ProcessEntry32W = unsafe { std::mem::zeroed() };
    entry.dw_size = std::mem::size_of::<ProcessEntry32W>() as u32;
    unsafe {
        if Process32FirstW(snapshot, &mut entry) != 0 {
            loop {
                entries.push((entry.th32_parent_process_id, entry.th32_process_id));
                if Process32NextW(snapshot, &mut entry) == 0 {
                    break;
                }
            }
        }
        CloseHandle(snapshot);
    }
    select_descendant_cwd(root_pid, &entries, windows_process_cwd)
}

/// Read the live working directory of a pane's shell process where the OS exposes it.
fn process_cwd(pid: u32) -> Option<PathBuf> {
    #[cfg(target_os = "linux")]
    {
        let path = std::fs::read_link(format!("/proc/{pid}/cwd")).ok()?;
        path.is_absolute().then_some(path)
    }
    #[cfg(target_os = "windows")]
    {
        windows_process_cwd(pid)
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    {
        let _ = pid;
        None
    }
}

// PEB/ProcessParameters offsets are architecture-specific; x64 is the v0.1 Windows target.
#[cfg(all(target_os = "windows", target_arch = "x86_64"))]
fn windows_process_cwd(pid: u32) -> Option<PathBuf> {
    use std::ffi::c_void;
    type Handle = *mut c_void;
    const PROCESS_QUERY_INFORMATION: u32 = 0x0400;
    const PROCESS_VM_READ: u32 = 0x0010;
    const PEB_PROCESS_PARAMETERS: usize = 0x20;
    const PROCESS_PARAMETERS_CURRENT_DIRECTORY: usize = 0x38;
    const MAX_PATH_BYTES: usize = 32 * 1024 * 2;

    #[repr(C)]
    struct ProcessBasicInformation {
        exit_status: i32,
        peb_base_address: *mut c_void,
        affinity_mask: usize,
        base_priority: i32,
        unique_process_id: usize,
        inherited_from_unique_process_id: usize,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> Handle;
        fn CloseHandle(handle: Handle) -> i32;
        fn ReadProcessMemory(
            process: Handle,
            base: *const c_void,
            buffer: *mut c_void,
            size: usize,
            read: *mut usize,
        ) -> i32;
    }

    #[link(name = "ntdll")]
    unsafe extern "system" {
        fn NtQueryInformationProcess(
            process: Handle,
            class: u32,
            info: *mut c_void,
            len: u32,
            returned: *mut u32,
        ) -> i32;
    }

    unsafe fn read_bytes(handle: Handle, address: usize, buffer: &mut [u8]) -> bool {
        let mut read = 0usize;
        // SAFETY: the caller supplies a live process handle and address; the buffer is valid.
        unsafe {
            ReadProcessMemory(
                handle,
                address as *const c_void,
                buffer.as_mut_ptr().cast::<c_void>(),
                buffer.len(),
                &mut read,
            ) != 0
                && read == buffer.len()
        }
    }

    // SAFETY: the process handle is opened for read access, every pointer is validated through
    // ReadProcessMemory failures, and the handle is always closed before returning.
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_INFORMATION | PROCESS_VM_READ, 0, pid);
        if handle.is_null() {
            return None;
        }
        let mut result = None;
        let mut info: ProcessBasicInformation = std::mem::zeroed();
        let mut returned = 0u32;
        let status = NtQueryInformationProcess(
            handle,
            0,
            (&mut info as *mut ProcessBasicInformation).cast::<c_void>(),
            std::mem::size_of::<ProcessBasicInformation>() as u32,
            &mut returned,
        );
        if status >= 0 && !info.peb_base_address.is_null() {
            let mut pointer = [0u8; std::mem::size_of::<usize>()];
            if read_bytes(
                handle,
                info.peb_base_address as usize + PEB_PROCESS_PARAMETERS,
                &mut pointer,
            ) {
                let parameters = usize::from_ne_bytes(pointer);
                if parameters != 0 {
                    let mut directory = [0u8; 16];
                    if read_bytes(
                        handle,
                        parameters + PROCESS_PARAMETERS_CURRENT_DIRECTORY,
                        &mut directory,
                    ) {
                        let byte_len =
                            usize::from(u16::from_ne_bytes([directory[0], directory[1]]));
                        let buffer_ptr =
                            usize::from_ne_bytes(directory[8..16].try_into().expect("8 bytes"));
                        if byte_len > 0 && byte_len <= MAX_PATH_BYTES && buffer_ptr != 0 {
                            let mut utf16 = vec![0u8; byte_len];
                            if read_bytes(handle, buffer_ptr, &mut utf16) {
                                let (pairs, _) = utf16.as_chunks::<2>();
                                let units: Vec<u16> =
                                    pairs.iter().map(|pair| u16::from_ne_bytes(*pair)).collect();
                                let text = String::from_utf16_lossy(&units);
                                let text = text.trim_end_matches('\0');
                                if !text.is_empty() {
                                    result = Some(PathBuf::from(text));
                                }
                            }
                        }
                    }
                }
            }
        }
        CloseHandle(handle);
        result
    }
}

#[cfg(all(target_os = "windows", not(target_arch = "x86_64")))]
fn windows_process_cwd(_pid: u32) -> Option<PathBuf> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tabs::Tab;
    use std::time::Duration;

    fn snapshot_text(session: &mut Session) -> String {
        let snapshot = session.snapshot_active().expect("snapshot");
        let mut lines = Vec::new();
        for row in 0..snapshot.rows {
            let mut line = String::new();
            for col in 0..snapshot.cols {
                if let Some(cell) = snapshot.cell(row, col)
                    && cell.width != 0
                {
                    line.push_str(&cell.text);
                }
            }
            lines.push(line.trim_end().to_string());
        }
        lines.join("\n")
    }

    async fn wait_for_text(session: &mut Session, needle: &str) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
        loop {
            let seen = snapshot_text(session);
            if seen.contains(needle) {
                return;
            }
            let now = tokio::time::Instant::now();
            if now >= deadline {
                panic!("expected '{needle}' in session output, got:\n{seen}");
            }
            let remaining = deadline - now;
            match tokio::time::timeout(remaining, session.pump_once()).await {
                Ok(true) => {}
                Ok(false) => panic!("PTY closed before '{needle}' appeared; got:\n{seen}"),
                Err(_) => panic!("timed out waiting for '{needle}'; got:\n{seen}"),
            }
        }
    }

    fn process_alive(pid: u32) -> bool {
        // cfg(windows): tasklist reports the running process table on Windows.
        #[cfg(windows)]
        {
            let output = std::process::Command::new("tasklist")
                .args(["/FI", &format!("PID eq {pid}"), "/NH", "/FO", "CSV"])
                .output()
                .expect("tasklist");
            let stdout = String::from_utf8_lossy(&output.stdout);
            stdout.contains(&format!("\"{pid}\""))
        }
        // cfg(unix): kill -0 probes liveness without delivering a signal.
        #[cfg(unix)]
        {
            std::process::Command::new("kill")
                .args(["-0", &pid.to_string()])
                .status()
                .map(|status| status.success())
                .unwrap_or(false)
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = pid;
            false
        }
    }

    #[test]
    fn validates_session_names() {
        for good in ["default", "work", "a", "A1._-", "name_1-2.3"] {
            assert!(is_valid_session_name(good), "{good} should be valid");
            assert!(validate_session_name(good).is_ok());
        }
        let too_long = "a".repeat(65);
        for bad in [
            "",
            "-bad",
            ".bad",
            "_bad",
            "has space",
            "has/slash",
            "has\\slash",
            "dollar$",
            "caf\u{e9}",
            too_long.as_str(),
        ] {
            assert!(!is_valid_session_name(bad), "{bad:?} should be invalid");
            let error = validate_session_name(bad).unwrap_err();
            assert_eq!(
                error.to_string(),
                format!("session name '{bad}' is invalid")
            );
        }
        assert!(is_valid_session_name(&"a".repeat(64)));
        assert!(is_valid_session_name(&format!("a{}", "b".repeat(63))));
    }

    #[tokio::test]
    async fn default_and_named_sessions_are_created() {
        let mut manager = SessionManager::new(None);
        let default = manager.attach(DEFAULT_SESSION, 80, 24).expect("default");
        assert!(default.created);
        assert_eq!(default.pane_id, 1);
        let named = manager.attach("work", 80, 24).expect("named");
        assert!(named.created);
        assert_eq!(named.pane_id, 2);
        assert_eq!(manager.session_count(), 2);
        assert_eq!(manager.session_names(), vec!["default", "work"]);
        assert_eq!(manager.session("default").unwrap().tab_count(), 1);
        assert_eq!(manager.session("default").unwrap().active_pane_id(), 1);
        assert!(manager.session("default").unwrap().is_attached());
        manager.close_session("default").expect("close default");
        manager.close_session("work").expect("close work");
        assert!(manager.session("default").is_none());
    }

    #[tokio::test]
    async fn session_multi_attach_and_detach_counts() {
        let mut manager = SessionManager::new(None);
        let first = manager.attach("work", 80, 24).expect("attach");
        let second = manager.attach("work", 100, 30).expect("second attach");
        assert!(!second.created);
        assert_eq!(second.pane_id, first.pane_id);
        assert!(manager.session("work").unwrap().is_attached());
        let snapshot = manager
            .session_mut("work")
            .unwrap()
            .snapshot_active()
            .unwrap();
        assert_eq!((snapshot.cols, snapshot.rows), (100, 29));

        manager.detach("work").expect("detach first viewer");
        assert!(manager.session("work").unwrap().is_attached());
        manager.detach("work").expect("detach last viewer");
        assert!(!manager.session("work").unwrap().is_attached());
        manager.detach("work").expect("detach below zero");
        assert!(!manager.session("work").unwrap().is_attached());

        let third = manager.attach("work", 100, 30).expect("reattach");
        assert!(!third.created);
        assert_eq!(third.pane_id, first.pane_id);
        assert!(manager.session("work").unwrap().is_attached());

        // Control-created sessions start unattached and are not viewers (R20).
        manager
            .new_session("control", 80, 24)
            .expect("control session");
        assert!(!manager.session("control").unwrap().is_attached());
        manager.close_session("work").expect("close");
        manager.close_session("control").expect("close");
    }

    #[tokio::test]
    async fn detach_keeps_state_and_fresh_manager_restores_nothing() {
        let mut manager = SessionManager::new(None);
        let first = manager.attach("resume", 80, 24).expect("attach");
        {
            let session = manager.session_mut("resume").unwrap();
            session
                .write_input(b"echo sodium-resume-marker\r\n")
                .await
                .expect("write");
            wait_for_text(session, "sodium-resume-marker").await;
        }
        manager.detach("resume").expect("detach");
        {
            let session = manager.session_mut("resume").unwrap();
            assert!(snapshot_text(session).contains("sodium-resume-marker"));
        }
        let second = manager.attach("resume", 80, 24).expect("reattach");
        assert_eq!(second.pane_id, first.pane_id);
        assert!(
            snapshot_text(manager.session_mut("resume").unwrap()).contains("sodium-resume-marker")
        );
        manager.close_session("resume").expect("close");

        let mut fresh = SessionManager::new(None);
        let recreated = fresh.attach("resume", 80, 24).expect("fresh attach");
        assert!(recreated.created);
        assert_eq!(recreated.pane_id, 1);
        let text = snapshot_text(fresh.session_mut("resume").unwrap());
        assert!(!text.contains("sodium-resume-marker"));
        fresh.close_session("resume").expect("close fresh");
    }

    #[tokio::test]
    async fn resize_forwards_to_terminal_and_pty() {
        let mut manager = SessionManager::new(None);
        manager.attach("work", 80, 24).expect("attach");
        let session = manager.session_mut("work").unwrap();
        let snapshot = session.snapshot_active().unwrap();
        assert_eq!((snapshot.cols, snapshot.rows), (80, 23));
        assert_eq!(session.active_pane().pty().size().unwrap(), (80, 23));

        session.resize(120, 40).expect("resize");
        let snapshot = session.snapshot_active().unwrap();
        assert_eq!((snapshot.cols, snapshot.rows), (120, 39));
        assert_eq!(session.active_pane().pty().size().unwrap(), (120, 39));

        assert!(session.resize(0, 40).is_err());
        manager.close_session("work").expect("close");
    }

    #[tokio::test]
    async fn shell_failure_leaves_session_table_unchanged() {
        let mut manager =
            SessionManager::with_resolver(Some("missing".to_string()), |_| Err(ShellError));
        let error = manager.attach("work", 80, 24).unwrap_err();
        assert_eq!(error, SessionError::NoShell);
        assert_eq!(error.to_string(), "no usable shell found");
        assert_eq!(manager.session_count(), 0);
        assert!(manager.session("work").is_none());
    }

    #[tokio::test]
    async fn configured_shell_is_spawned_and_close_terminates_child() {
        let resolved = shell::resolve(None).expect("real shell").path;
        let configured = resolved.to_string_lossy().to_string();
        let mut manager = SessionManager::new(Some(configured));
        let info = manager.attach("term", 80, 24).expect("attach");
        let pid = manager.session("term").unwrap().active_pane().pid();
        assert_ne!(pid, 0);
        assert!(process_alive(pid), "spawned shell should be running");
        let session = manager.session_mut("term").unwrap();
        session
            .write_input(b"echo sodium-close-marker\r\n")
            .await
            .expect("write");
        wait_for_text(session, "sodium-close-marker").await;

        manager.close_session("term").expect("close");
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while process_alive(pid) && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(
            !process_alive(pid),
            "closing the session must terminate the child"
        );

        let next = manager.attach("term", 80, 24).expect("new session");
        assert!(next.created);
        assert!(next.pane_id > info.pane_id, "pane ids are never reused");
        manager.close_session("term").expect("close");
    }

    #[tokio::test]
    async fn unknown_detach_or_close_is_not_found() {
        let mut manager = SessionManager::new(None);
        assert_eq!(
            manager.detach("ghost").unwrap_err().to_string(),
            "session 'ghost' not found"
        );
        assert_eq!(
            manager.close_session("ghost").unwrap_err().to_string(),
            "session 'ghost' not found"
        );
    }

    #[tokio::test]
    async fn layout_tab_lifecycle_new_select_close() {
        let mut manager = SessionManager::new(None);
        manager.attach("work", 80, 24).expect("attach");
        let second = manager.new_tab("work").expect("new tab");
        assert_eq!(second.tab_index, 2);
        assert_eq!(second.pane_id, 2);
        assert_eq!(manager.session("work").unwrap().tab_count(), 2);
        assert_eq!(manager.session("work").unwrap().active_tab_index(), 1);

        let first = manager.select_tab("work", 1).expect("select 1");
        assert_eq!(first, 1);
        assert_eq!(manager.session("work").unwrap().active_tab_index(), 0);
        assert_eq!(manager.session("work").unwrap().active_pane_id(), 1);

        // The second tab keeps its own terminal state.
        {
            let session = manager.session_mut("work").unwrap();
            let pane2 = session.pane_mut(2).expect("pane 2");
            pane2.terminal_mut().feed(b"second-tab-text");
        }
        manager.select_tab("work", 2).expect("select 2");
        let session = manager.session_mut("work").unwrap();
        assert_eq!(session.active_pane_id(), 2);
        let snap = session.snapshot_active().unwrap();
        let mut text = String::new();
        for row in 0..snap.rows {
            for col in 0..snap.cols {
                if let Some(cell) = snap.cell(row, col)
                    && cell.width != 0
                {
                    text.push_str(&cell.text);
                }
            }
        }
        assert!(text.contains("second-tab-text"));

        // Closing the last tab ends the session.
        let outcome = manager.close_tab("work", 1).expect("close tab 1");
        assert_eq!(outcome, CloseOutcome::TabClosed);
        let outcome = manager.close_tab("work", 1).expect("close last tab");
        assert_eq!(outcome, CloseOutcome::SessionEnded);
        assert!(manager.session("work").is_none());
    }

    #[tokio::test]
    async fn layout_pane_new_splits_and_resizes_each_pty() {
        let mut manager = SessionManager::new(None);
        manager.attach("work", 80, 24).expect("attach");
        manager
            .session_mut("work")
            .unwrap()
            .resize_px(80, 24, 10, 22)
            .expect("cell metrics");
        let pane2 = manager.new_pane("work").expect("new pane");
        assert_eq!(pane2, 2);
        let session = manager.session_mut("work").unwrap();
        assert_eq!(session.total_panes(), 2);
        // Content 80x23 -> left 39x23, divider at col 39, right 40x23.
        assert_eq!(session.pane(1).unwrap().pty().size().unwrap(), (39, 23));
        assert_eq!(session.pane(2).unwrap().pty().size().unwrap(), (40, 23));
        let snap1 = session
            .pane_mut(1)
            .unwrap()
            .terminal_mut()
            .snapshot()
            .unwrap();
        let snap2 = session
            .pane_mut(2)
            .unwrap()
            .terminal_mut()
            .snapshot()
            .unwrap();
        assert_eq!((snap1.cols, snap1.rows), (39, 23));
        assert_eq!((snap2.cols, snap2.rows), (40, 23));
        assert_eq!(session.active_pane_id(), 2);

        // Pane 2 is 40x23 cells = 400x506 px: portrait, so pane 3 goes below.
        let pane3 = manager.new_pane("work").expect("third pane");
        assert_eq!(pane3, 3);
        let session = manager.session_mut("work").unwrap();
        assert_eq!(session.pane(1).unwrap().pty().size().unwrap(), (39, 23));
        assert_eq!(session.pane(2).unwrap().pty().size().unwrap(), (40, 11));
        assert_eq!(session.pane(3).unwrap().pty().size().unwrap(), (40, 11));
        assert_eq!(session.active_pane_id(), 3);

        // Resize grid: left column 29x13, right column split into two 30x6 panes.
        session.resize(60, 14).expect("resize");
        let sizes: Vec<(u16, u16)> = (1..=3)
            .map(|id| session.pane(id).unwrap().pty().size().unwrap())
            .collect();
        assert_eq!(sizes, vec![(29, 13), (30, 6), (30, 6)]);
        manager.close_session("work").expect("close");
    }

    #[tokio::test]
    async fn layout_pane_failure_and_close_affect_state_and_processes() {
        let mut manager = SessionManager::new(None);
        manager.attach("tiny", 2, 3).expect("attach tiny");
        let error = manager.new_pane("tiny").unwrap_err();
        assert_eq!(error.to_string(), "no room for a new pane");
        assert_eq!(error, SessionError::Layout(LayoutError::NoRoom));
        assert_eq!(manager.session("tiny").unwrap().total_panes(), 1);
        assert_eq!(manager.session("tiny").unwrap().tab_count(), 1);
        assert_eq!(manager.session("tiny").unwrap().active_pane_id(), 1);

        manager.close_session("tiny").expect("close tiny");
        let attached = manager.attach("work", 80, 24).expect("attach work");
        let pane1 = attached.pane_id;
        let pane2 = manager.new_pane("work").expect("second pane");
        let pane2_pid = manager.session("work").unwrap().pane(pane2).unwrap().pid();
        assert!(process_alive(pane2_pid));
        let outcome = manager.close_pane("work", pane1).expect("close first pane");
        assert_eq!(
            outcome,
            CloseOutcome::PaneClosed {
                focused_pane: pane2
            }
        );
        assert_eq!(manager.session("work").unwrap().active_pane_id(), pane2);
        assert_eq!(manager.session("work").unwrap().total_panes(), 1);
        assert!(process_alive(pane2_pid), "surviving pane stays alive");

        let outcome = manager.close_pane("work", pane2).expect("close last pane");
        assert_eq!(outcome, CloseOutcome::SessionEnded);
        assert!(manager.session("work").is_none());
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while process_alive(pane2_pid) && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(!process_alive(pane2_pid), "last pane process terminated");

        assert_eq!(
            manager.new_pane("ghost").unwrap_err().to_string(),
            "session 'ghost' not found"
        );
        manager.attach("other", 20, 10).expect("attach other");
        let pane_not_found = manager.close_pane("other", 999).unwrap_err();
        assert_eq!(
            pane_not_found.to_string(),
            "pane 999 not found in session 'other'"
        );
        let tab_not_found = manager.select_tab("other", 7).unwrap_err();
        assert_eq!(
            tab_not_found.to_string(),
            "tab 7 not found in session 'other'"
        );
        manager.close_session("other").expect("close other");
    }

    #[tokio::test]
    async fn focus_pane_direction_moves_to_spatial_neighbor() {
        let mut manager = SessionManager::new(None);
        manager.attach("dirs", 60, 20).expect("attach");
        let first = manager.session("dirs").unwrap().active_pane_id();
        let second = manager.new_pane("dirs").expect("split right");
        let session = manager.session_mut("dirs").unwrap();
        assert_eq!(session.active_pane_id(), second);
        assert_eq!(
            session.focus_pane_direction(FocusDirection::Left),
            Some(first)
        );
        assert_eq!(session.focus_pane_direction(FocusDirection::Left), None);
        assert_eq!(
            session.focus_pane_direction(FocusDirection::Right),
            Some(second)
        );
        assert_eq!(session.focus_pane_direction(FocusDirection::Up), None);
        assert_eq!(session.focus_pane_direction(FocusDirection::Down), None);
        let third = manager.new_pane("dirs").expect("split below second");
        let session = manager.session_mut("dirs").unwrap();
        assert_eq!(session.active_pane_id(), third);
        assert_eq!(
            session.focus_pane_direction(FocusDirection::Up),
            Some(second)
        );
        assert_eq!(
            session.focus_pane_direction(FocusDirection::Down),
            Some(third)
        );
        manager.close_session("dirs").expect("close");
    }

    #[tokio::test]
    async fn layout_select_and_next_pane_cycle_focus() {
        let mut manager = SessionManager::new(None);
        manager.attach("work", 60, 20).expect("attach");
        manager.new_pane("work").expect("pane 2");
        manager.new_pane("work").expect("pane 3");
        let session = manager.session_mut("work").unwrap();
        assert_eq!(session.active_pane_id(), 3);
        assert_eq!(manager.next_pane("work").unwrap(), 1);
        assert_eq!(manager.next_pane("work").unwrap(), 2);
        assert_eq!(manager.next_pane("work").unwrap(), 3);
        let (tab, focused) = manager.select_pane("work", 1).expect("select pane 1");
        assert_eq!((tab, focused), (1, 1));
        assert_eq!(manager.session("work").unwrap().active_pane_id(), 1);
        let session = manager.session_mut("work").unwrap();
        assert_eq!(
            (session.mouse_tracking().row, session.mouse_tracking().col),
            (1, 0)
        );
        assert_eq!(
            (session.mouse_tracking().rows, session.mouse_tracking().cols),
            (19, 29)
        );
        assert!(!session.mouse_tracking().enabled);
        assert!(!session.focus_pane_at(2, 5).expect("already focused"));
        assert!(!session.focus_pane_at(2, 29).expect("divider is not a pane"));
        session
            .active_pane_mut()
            .terminal_mut()
            .feed(b"\x1b[?1000h\x1b[?1006h");
        assert!(session.mouse_tracking().enabled);
        assert!(session.focus_pane_at(12, 31).expect("focus right pane"));
        assert_eq!(session.active_pane_id(), 3);
        assert!(!session.mouse_tracking().enabled);
        assert_eq!(
            (session.mouse_tracking().row, session.mouse_tracking().col),
            (11, 30)
        );
        manager.close_session("work").expect("close");
    }

    #[tokio::test]
    async fn mouse_tracking_reports_hover_and_sgr_pixel_modes() {
        let mut manager = SessionManager::new(None);
        manager.attach("mouse", 80, 24).expect("attach");
        let session = manager.session_mut("mouse").unwrap();
        let tracking = session.mouse_tracking();
        assert!(!tracking.enabled && !tracking.hover && !tracking.pixels);
        session
            .active_pane_mut()
            .terminal_mut()
            .feed(b"\x1b[?1000h\x1b[?1006h");
        let tracking = session.mouse_tracking();
        assert!(tracking.enabled);
        assert!(!tracking.hover);
        assert!(!tracking.pixels);
        session
            .active_pane_mut()
            .terminal_mut()
            .feed(b"\x1b[?1003h\x1b[?1016h");
        let tracking = session.mouse_tracking();
        assert!(tracking.enabled);
        assert!(tracking.hover);
        assert!(tracking.pixels);
        manager.close_session("mouse").expect("close");
    }

    #[tokio::test]
    async fn layout_split_uses_rendered_viewport_pixels_for_portrait_tiles() {
        let mut manager = SessionManager::new(None);
        manager.attach("shots", 150, 38).expect("attach");
        manager
            .session_mut("shots")
            .unwrap()
            .resize_client_metrics(
                150,
                38,
                CellMetrics::from_px(9, 18),
                ViewportMetrics {
                    width_px: 1350,
                    height_px: 697,
                },
            )
            .expect("apply viewport");
        let first = manager.session("shots").unwrap().active_pane_id();
        let right = manager.new_pane("shots").expect("split right");
        {
            let session = manager.session_mut("shots").unwrap();
            assert_eq!(session.pane(first).unwrap().pty().size().unwrap(), (74, 37));
            assert_eq!(session.pane(right).unwrap().pty().size().unwrap(), (75, 37));
        }
        // The 75x37 right pane holds 675x678.7 px of the rendered viewport (the
        // sub-cell remainder is real screen space), so it is portrait and splits below.
        let below = manager.new_pane("shots").expect("split below");
        let session = manager.session_mut("shots").unwrap();
        assert_eq!(session.pane(right).unwrap().pty().size().unwrap(), (75, 18));
        assert_eq!(session.pane(below).unwrap().pty().size().unwrap(), (75, 18));
        manager.close_session("shots").expect("close");
    }

    #[test]
    fn selection_text_reads_scrollback_bounds_and_trims() {
        let mut manager = SessionManager::new(None);
        manager.attach("select", 10, 4).expect("attach");
        let session = manager.session_mut("select").unwrap();
        let pane = session.active_pane_id();
        session
            .pane_mut(pane)
            .unwrap()
            .terminal_mut()
            .feed(b"l0\r\nl1\r\nl2\r\nl3\r\nl4\r\nl5   ");
        assert_eq!(
            session.selection_text(0, 0, 5, 9).unwrap(),
            "l0\nl1\nl2\nl3\nl4\nl5"
        );
        assert_eq!(session.selection_text(1, 1, 3, 1).unwrap(), "1\nl2\nl3");
        assert_eq!(
            session.selection_text(0, 0, 99, 99).unwrap(),
            "l0\nl1\nl2\nl3\nl4\nl5"
        );
        assert_eq!(session.selection_text(2, 0, 1, 0).unwrap(), "");
        manager.close_session("select").expect("close");
    }

    #[test]
    fn selection_text_joins_soft_wrapped_rows_and_keeps_hard_breaks() {
        let mut manager = SessionManager::new(None);
        manager.attach("wrapsel", 10, 4).expect("attach");
        let session = manager.session_mut("wrapsel").unwrap();
        let pane = session.active_pane_id();
        let cols = usize::from(session.pane(pane).unwrap().terminal().cols());
        let text: String = (0..cols + 3)
            .map(|i| char::from(b'a' + (i % 26) as u8))
            .collect();
        session
            .pane_mut(pane)
            .unwrap()
            .terminal_mut()
            .feed(format!("{text}\r\nend").as_bytes());
        let last_col = text.len() - cols - 1;
        assert_eq!(session.selection_text(0, 0, 1, last_col).unwrap(), text);
        assert_eq!(
            session.selection_text(0, 0, 2, 2).unwrap(),
            format!("{text}\nend")
        );
        manager.close_session("wrapsel").expect("close");
    }

    #[tokio::test]
    async fn layout_split_uses_fractional_metrics_applied_before_first_split() {
        let mut manager = SessionManager::new(None);
        manager.attach("tall", 157, 31).expect("attach");
        manager
            .session_mut("tall")
            .unwrap()
            .resize_metrics(157, 31, CellMetrics::from_milli_px(8600, 23000))
            .expect("apply metrics");
        let first = manager.session("tall").unwrap().active_pane_id();
        let right = manager.new_pane("tall").expect("split right");
        {
            let session = manager.session_mut("tall").unwrap();
            // Content 157x30 with tall cells: left 78x30, divider, right 78x30.
            assert_eq!(session.pane(first).unwrap().pty().size().unwrap(), (78, 30));
            assert_eq!(session.pane(right).unwrap().pty().size().unwrap(), (78, 30));
        }
        let below = manager.new_pane("tall").expect("split below");
        let session = manager.session_mut("tall").unwrap();
        // The 78x30 right pane is 670.8 x 690 px, so the new pane goes below.
        assert_eq!(session.pane(right).unwrap().pty().size().unwrap(), (78, 14));
        assert_eq!(session.pane(below).unwrap().pty().size().unwrap(), (78, 15));
        manager.close_session("tall").expect("close");
    }

    #[tokio::test]
    async fn layout_zoom_resizes_focused_pane_and_restores_tiles() {
        let mut manager = SessionManager::new(None);
        manager.attach("work", 60, 20).expect("attach");
        let first = manager.session("work").unwrap().active_pane_id();
        let second = manager.new_pane("work").expect("split");
        let session = manager.session_mut("work").unwrap();
        assert_eq!(session.pane(first).unwrap().pty().size().unwrap(), (29, 19));
        assert_eq!(
            session.pane(second).unwrap().pty().size().unwrap(),
            (30, 19)
        );

        assert!(session.toggle_zoom(None).expect("zoom"));
        assert_eq!(session.tab(0).unwrap().zoomed_pane_id(), Some(second));
        assert_eq!(
            session.pane(second).unwrap().pty().size().unwrap(),
            (60, 19)
        );
        assert_eq!(session.pane(first).unwrap().pty().size().unwrap(), (29, 19));

        session.resize(80, 24).expect("resize while zoomed");
        assert_eq!(
            session.pane(second).unwrap().pty().size().unwrap(),
            (80, 23)
        );
        assert_eq!(session.pane(first).unwrap().pty().size().unwrap(), (29, 19));
        assert!(!session.toggle_zoom(None).expect("unzoom"));
        assert_eq!(session.pane(first).unwrap().pty().size().unwrap(), (39, 23));
        assert_eq!(
            session.pane(second).unwrap().pty().size().unwrap(),
            (40, 23)
        );

        assert!(session.toggle_zoom(Some(first)).expect("zoom first"));
        assert_eq!(session.active_pane_id(), first);
        assert_eq!(session.pane(first).unwrap().pty().size().unwrap(), (80, 23));
        assert_eq!(session.next_pane().expect("next pane"), second);
        assert_eq!(session.tab(0).unwrap().zoomed_pane_id(), None);
        assert_eq!(session.pane(first).unwrap().pty().size().unwrap(), (39, 23));
        assert_eq!(
            session.pane(second).unwrap().pty().size().unwrap(),
            (40, 23)
        );
        manager.close_session("work").expect("close");
    }

    #[tokio::test]
    async fn layout_resize_updates_ratios_ptys_zoom_and_window_resizes() {
        let mut manager = SessionManager::new(None);
        manager.attach("work", 60, 20).expect("attach");
        let first = manager.session("work").unwrap().active_pane_id();
        let second = manager.new_pane("work").expect("split");
        let session = manager.session_mut("work").unwrap();
        assert_eq!(session.pane(first).unwrap().pty().size().unwrap(), (29, 19));
        assert_eq!(
            session.pane(second).unwrap().pty().size().unwrap(),
            (30, 19)
        );

        assert!(
            session
                .resize_pane(None, PaneResizeDirection::Left, 5)
                .expect("resize")
        );
        assert_eq!(session.pane(first).unwrap().pty().size().unwrap(), (24, 19));
        assert_eq!(
            session.pane(second).unwrap().pty().size().unwrap(),
            (35, 19)
        );
        assert!(
            session
                .resize_pane(None, PaneResizeDirection::Right, 5)
                .expect("shrink second")
        );
        assert_eq!(session.pane(first).unwrap().pty().size().unwrap(), (29, 19));
        assert_eq!(
            session.pane(second).unwrap().pty().size().unwrap(),
            (30, 19)
        );
        assert!(
            session
                .resize_pane(None, PaneResizeDirection::Left, 5)
                .expect("grow second")
        );
        assert_eq!(session.pane(first).unwrap().pty().size().unwrap(), (24, 19));
        assert_eq!(
            session.pane(second).unwrap().pty().size().unwrap(),
            (35, 19)
        );

        // Resizing while zoomed updates the hidden ratio and keeps zoom active.
        assert!(session.toggle_zoom(None).expect("zoom"));
        assert_eq!(
            session.pane(second).unwrap().pty().size().unwrap(),
            (60, 19)
        );
        assert!(
            session
                .resize_pane(None, PaneResizeDirection::Left, 5)
                .expect("resize while zoomed")
        );
        assert_eq!(session.tab(0).unwrap().zoomed_pane_id(), Some(second));
        assert_eq!(
            session.pane(second).unwrap().pty().size().unwrap(),
            (60, 19)
        );
        assert_eq!(session.pane(first).unwrap().pty().size().unwrap(), (24, 19));
        assert!(!session.toggle_zoom(None).expect("unzoom"));
        assert_eq!(session.pane(first).unwrap().pty().size().unwrap(), (19, 19));
        assert_eq!(
            session.pane(second).unwrap().pty().size().unwrap(),
            (40, 19)
        );

        session.resize(80, 24).expect("window resize");
        assert_eq!(session.pane(first).unwrap().pty().size().unwrap(), (25, 23));
        assert_eq!(
            session.pane(second).unwrap().pty().size().unwrap(),
            (54, 23)
        );
        // Targeting a pane focuses it and its tab before resizing.
        assert!(
            session
                .resize_pane(Some(first), PaneResizeDirection::Right, 5)
                .expect("resize first")
        );
        assert_eq!(session.active_pane_id(), first);
        assert_eq!(session.pane(first).unwrap().pty().size().unwrap(), (30, 23));
        assert_eq!(
            session.pane(second).unwrap().pty().size().unwrap(),
            (49, 23)
        );
        assert!(
            session
                .resize_pane(Some(first), PaneResizeDirection::Left, 1)
                .expect("shrink first")
        );
        assert_eq!(session.pane(first).unwrap().pty().size().unwrap(), (29, 23));
        assert_eq!(
            session.pane(second).unwrap().pty().size().unwrap(),
            (50, 23)
        );
        manager.close_session("work").expect("close");
    }

    #[tokio::test]
    async fn layout_swap_panes_cycles_order_wraps_and_moves_ptys() {
        let mut manager = SessionManager::new(None);
        manager.attach("work", 80, 24).expect("attach");
        let first = manager.session("work").unwrap().active_pane_id();
        let second = manager.new_pane("work").expect("split");
        let third = manager.new_pane("work").expect("split");
        let session = manager.session_mut("work").unwrap();
        assert_eq!(
            session.tab(0).unwrap().layout().leaves(),
            vec![first, second, third]
        );
        assert_eq!(session.pane(first).unwrap().pty().size().unwrap(), (39, 23));
        let second_size = session.pane(second).unwrap().pty().size().unwrap();
        let third_size = session.pane(third).unwrap().pty().size().unwrap();
        assert_eq!(second_size, (40, 11));
        assert_eq!(third_size, (40, 11));

        assert!(
            session
                .swap_pane(None, PaneSwapDirection::Up)
                .expect("swap with second")
        );
        assert_eq!(session.active_pane_id(), third);
        assert_eq!(
            session.tab(0).unwrap().layout().leaves(),
            vec![first, third, second]
        );
        assert_eq!(
            session.pane(second).unwrap().pty().size().unwrap(),
            third_size
        );
        assert_eq!(
            session.pane(third).unwrap().pty().size().unwrap(),
            second_size
        );

        assert!(
            session
                .swap_pane(None, PaneSwapDirection::Up)
                .expect("swap with first")
        );
        assert_eq!(
            session.tab(0).unwrap().layout().leaves(),
            vec![third, first, second]
        );
        assert_eq!(session.active_pane_id(), third);
        assert_eq!(session.pane(third).unwrap().pty().size().unwrap(), (39, 23));
        assert_eq!(
            session.pane(first).unwrap().pty().size().unwrap(),
            second_size
        );
        assert_eq!(
            session.pane(second).unwrap().pty().size().unwrap(),
            third_size
        );

        // Wrapping from the first leaf moves the pane to the last position.
        assert!(
            session
                .swap_pane(None, PaneSwapDirection::Up)
                .expect("wrap swap")
        );
        assert_eq!(
            session.tab(0).unwrap().layout().leaves(),
            vec![second, first, third]
        );
        assert_eq!(session.active_pane_id(), third);
        assert_eq!(
            session.pane(third).unwrap().pty().size().unwrap(),
            third_size
        );
        manager.close_session("work").expect("close");

        manager.attach("solo", 60, 20).expect("attach solo");
        let session = manager.session_mut("solo").unwrap();
        assert_eq!(session.swap_pane(None, PaneSwapDirection::Down), Ok(false));
        assert_eq!(
            session.resize_pane(None, PaneResizeDirection::Left, 1),
            Ok(false)
        );
        manager.close_session("solo").expect("close");
    }

    #[tokio::test]
    async fn layout_floating_pane_overlays_tiles_and_promotes_after_last_tile_closes() {
        let mut manager = SessionManager::new(None);
        manager.attach("work", 80, 24).expect("attach");
        let pane1 = manager.session("work").unwrap().active_pane_id();
        let pane2 = manager.new_pane("work").expect("split");
        let floating = manager.new_floating_pane("work").expect("floating");
        let session = manager.session_mut("work").unwrap();
        assert_eq!(session.active_pane_id(), floating);
        assert_eq!(session.total_panes(), 3);
        assert_eq!(session.tab(0).unwrap().floating_pane_id(), Some(floating));
        assert_eq!(
            session.pane(floating).unwrap().pty().size().unwrap(),
            (58, 15)
        );
        assert_eq!(session.pane(pane1).unwrap().pty().size().unwrap(), (39, 23));
        assert_eq!(session.pane(pane2).unwrap().pty().size().unwrap(), (40, 23));
        let tracking = session.mouse_tracking();
        assert_eq!(
            (tracking.row, tracking.col, tracking.rows, tracking.cols),
            (5, 11, 15, 58)
        );

        // Clicking the floating box focuses it; clicking a tile outside focuses that tile.
        assert!(!session.focus_pane_at(5, 11).expect("floating focused"));
        assert!(session.focus_pane_at(1, 0).expect("focus tile"));
        assert_eq!(session.active_pane_id(), pane1);
        assert!(session.focus_pane_at(5, 11).expect("focus floating"));
        assert_eq!(session.active_pane_id(), floating);

        let error = session.new_pane().unwrap_err();
        assert_eq!(
            error.to_string(),
            "cannot split a floating pane; focus a tiled pane first"
        );
        assert_eq!(session.total_panes(), 3);
        let error = session.new_floating_pane().unwrap_err();
        assert_eq!(error.to_string(), "tab already has a floating pane");
        assert_eq!(session.total_panes(), 3);
        let error = session
            .resize_pane(None, PaneResizeDirection::Left, 1)
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "cannot resize a floating pane; focus a tiled pane first"
        );
        let error = session.swap_pane(None, PaneSwapDirection::Up).unwrap_err();
        assert_eq!(
            error.to_string(),
            "cannot swap a floating pane; focus a tiled pane first"
        );
        assert_eq!(
            session.pane(floating).unwrap().pty().size().unwrap(),
            (58, 15)
        );

        let grid = session.compose().expect("compose");
        assert_eq!(grid.cell(4, 10).unwrap().text, "┌");
        assert_eq!(grid.cell(5, 10).unwrap().text, "│");

        let outcome = manager.close_pane("work", pane1).expect("close tile1");
        assert_eq!(
            outcome,
            CloseOutcome::PaneClosed {
                focused_pane: floating
            }
        );
        let outcome = manager.close_pane("work", pane2).expect("close tile2");
        assert_eq!(
            outcome,
            CloseOutcome::PaneClosed {
                focused_pane: floating
            }
        );
        let session = manager.session_mut("work").unwrap();
        assert_eq!(session.total_panes(), 1);
        assert_eq!(session.tab(0).unwrap().floating_pane_id(), None);
        assert_eq!(session.active_pane_id(), floating);
        assert_eq!(
            session.pane(floating).unwrap().pty().size().unwrap(),
            (80, 23)
        );
        manager.close_session("work").expect("close");
    }

    #[tokio::test]
    async fn layout_compose_tab_bar_dividers_and_tabs_position() {
        let mut manager = SessionManager::new(None);
        manager.attach("work", 40, 12).expect("attach");
        {
            let session = manager.session_mut("work").unwrap();
            let composed = session.compose().expect("compose");
            let row = composed.row_text(0);
            assert!(
                row.starts_with("1:") && !row[2..].trim().is_empty(),
                "auto title expected: {row:?}"
            );
            assert_eq!(
                composed.cell(0, 0).unwrap().attrs,
                sodium_proto::attrs::REVERSE
            );
            assert!(composed.cursor.is_some());
        }
        manager.new_pane("work").expect("pane 2");
        {
            let session = manager.session_mut("work").unwrap();
            let composed = session.compose().expect("compose");
            assert!(composed.row_text(0).starts_with("1:"));
            let divider_col = (0..composed.cols)
                .find(|col| {
                    composed
                        .cell(1, *col)
                        .map(|cell| cell.text == "│")
                        .unwrap_or(false)
                })
                .expect("vertical divider present");
            assert!(divider_col > 0);
            let cursor = composed.cursor.expect("focused cursor");
            assert!(cursor.col > divider_col);
        }
        manager.new_tab("work").expect("tab 2");
        {
            let session = manager.session_mut("work").unwrap();
            let composed = session.compose().expect("compose");
            let row = composed.row_text(0);
            let labels: Vec<&str> = row.split(' ').collect();
            assert_eq!(labels.len(), 2, "{row:?}");
            assert!(labels[0].starts_with("1:") && labels[1].starts_with("2:"));
            assert_eq!(composed.cell(0, 0).unwrap().attrs, 0);
            let active_col = labels[0].chars().count() + 1;
            assert_eq!(
                composed.cell(0, active_col as u16).unwrap().attrs,
                sodium_proto::attrs::REVERSE
            );
        }
        manager
            .session_mut("work")
            .unwrap()
            .set_tabs_position(TabsPosition::Bottom)
            .expect("bottom");
        {
            let session = manager.session_mut("work").unwrap();
            let composed = session.compose().expect("compose bottom");
            let row = composed.row_text(11);
            assert!(
                row.starts_with("1:") && row.contains(" 2:"),
                "two auto-titled tabs expected at the bottom edge: {row:?}"
            );
        }
        manager.close_session("work").expect("close");
    }

    #[tokio::test]
    async fn graphics_session_tab_close_cleans_store() {
        let mut manager = SessionManager::new(None);
        manager.attach("work", 20, 6).expect("attach");
        manager
            .session_mut("work")
            .unwrap()
            .resize_px(20, 6, 8, 16)
            .expect("resize px");
        manager.new_tab("work").expect("tab 2");
        {
            let session = manager.session_mut("work").unwrap();
            let pane = session.pane_mut(2).expect("pane 2");
            pane.terminal_mut()
                .feed(b"\x1b_Ga=T,f=32,s=1,v=1,i=7,q=2;/wAA/w==\x1b\\");
            let composed = session.compose().expect("compose");
            assert_eq!(composed.cols, 20);
            assert_eq!(session.graphics().image_count(), 1);
            assert_eq!(session.graphics().placements().len(), 1);
            let placement = &session.graphics().placements()[0];
            assert_eq!(placement.pane_id, 2);
            assert_eq!(placement.image_id, 7);
            assert_eq!(placement.row, 1);
            assert_eq!(placement.col, 0);
            assert_eq!(placement.clip, crate::layout::Rect::new(0, 1, 1, 1));
        }
        manager.close_tab("work", 2).expect("close tab 2");
        let session = manager.session_mut("work").unwrap();
        assert_eq!(session.graphics().image_count(), 0);
        assert!(session.graphics().placements().is_empty());
        manager.close_session("work").expect("close");
    }

    #[tokio::test]
    async fn session_scroll_pins_rows_clamps_and_restores_bottom() {
        let mut manager = SessionManager::new(None);
        manager.attach("scroll", 30, 8).expect("attach");
        let session = manager.session_mut("scroll").unwrap();
        let pane = session.active_pane_id();
        for index in 0..60 {
            session
                .pane_mut(pane)
                .unwrap()
                .terminal_mut()
                .feed(format!("scroll-line-{index:02}\r\n").as_bytes());
        }
        let (scrollback_rows, _) = session
            .active_pane_mut()
            .terminal_mut()
            .scroll_metrics()
            .expect("scroll metrics");
        assert!(
            scrollback_rows > 10,
            "expected scrollback, got {scrollback_rows}"
        );

        let grid_text = |grid: &ComposedGrid| {
            (0..grid.rows)
                .map(|row| grid.row_text(row))
                .collect::<Vec<_>>()
                .join("\n")
        };
        let bottom = grid_text(&session.compose_at_scroll(None).expect("bottom compose"));
        let top_row = scrollback_rows / 2;
        let pinned = grid_text(
            &session
                .compose_at_scroll(Some(top_row))
                .expect("scrolled compose"),
        );
        assert_ne!(pinned, bottom);
        // The shared terminal is restored to the live bottom after composing a scrolled view.
        let (_, offset) = session
            .active_pane_mut()
            .terminal_mut()
            .scroll_metrics()
            .expect("scroll metrics");
        assert_eq!(
            offset, scrollback_rows,
            "compose must restore the shared terminal to the bottom"
        );

        // New output does not move an absolute top line (R14).
        session
            .pane_mut(pane)
            .unwrap()
            .terminal_mut()
            .feed(b"scroll-line-60\r\nscroll-line-61\r\n");
        let pinned_again = grid_text(
            &session
                .compose_at_scroll(Some(top_row))
                .expect("scrolled compose after output"),
        );
        assert_eq!(
            pinned, pinned_again,
            "pinned rows must not move on new output"
        );
        let new_bottom = grid_text(&session.compose_at_scroll(None).expect("bottom compose"));
        assert!(new_bottom.contains("scroll-line-61"), "{new_bottom}");

        // A top line beyond the scrollback clamps to the bottom view (R17).
        let (scrollback_rows, _) = session
            .active_pane_mut()
            .terminal_mut()
            .scroll_metrics()
            .expect("scroll metrics");
        let clamped = grid_text(
            &session
                .compose_at_scroll(Some(scrollback_rows + 100))
                .expect("clamped compose"),
        );
        assert_eq!(clamped, new_bottom);

        // View changes bump the epoch; a same-size resize does not (R16).
        let epoch = session.view_epoch();
        session
            .resize_client_metrics(30, 8, CellMetrics::default(), ViewportMetrics::default())
            .expect("same-size resize");
        assert_eq!(session.view_epoch(), epoch);
        session
            .resize_client_metrics(40, 10, CellMetrics::default(), ViewportMetrics::default())
            .expect("resize");
        assert!(session.view_epoch() > epoch);
        let epoch = session.view_epoch();
        session
            .set_tabs_position(TabsPosition::Bottom)
            .expect("tabs bottom");
        assert!(session.view_epoch() > epoch);
        let epoch = session.view_epoch();
        let second = session.new_tab().expect("new tab");
        assert!(session.view_epoch() > epoch);
        let epoch = session.view_epoch();
        session.select_tab(1).expect("select tab 1");
        assert!(session.view_epoch() > epoch);
        let epoch = session.view_epoch();
        session
            .select_tab(second.tab_index)
            .expect("select new tab");
        assert!(session.view_epoch() > epoch);
        manager.close_session("scroll").expect("close");
    }

    #[tokio::test]
    async fn spawn_shell_receives_sodium_environment_markers() {
        let mut manager = SessionManager::new(None);
        let info = manager.attach("marker", 200, 24).expect("attach");
        let session = manager.session_mut("marker").unwrap();
        #[cfg(windows)]
        let command = "echo \"M=$($env:SODIUM) S=$($env:SODIUM_SESSION) P=$($env:SODIUM_PANE) K=$($env:KITTY_WINDOW_ID)\"\r\n";
        #[cfg(not(windows))]
        let command = "echo \"M=$SODIUM S=$SODIUM_SESSION P=$SODIUM_PANE K=$KITTY_WINDOW_ID\"\r\n";
        session
            .write_input(command.as_bytes())
            .await
            .expect("write");
        let kitty_window_id = (u64::from(std::process::id()) << 32) | u64::from(info.pane_id);
        wait_for_text(
            session,
            &format!("M=1 S=marker P={} K={kitty_window_id}", info.pane_id),
        )
        .await;
        manager.close_session("marker").expect("close");
    }

    #[tokio::test]
    async fn layout_tab_cap_rejects_without_state_change() {
        let factory = PaneFactory::new(None);
        let mut session = Session {
            name: "capped".to_string(),
            tabs: (1..=MAX_TABS as u32).map(Tab::new).collect(),
            panes: HashMap::new(),
            active_tab: 0,
            viewers: 0,
            grid_cols: 80,
            grid_rows: 24,
            cell_metrics: CellMetrics::default(),
            viewport: ViewportMetrics::default(),
            tabs_position: TabsPosition::Top,
            factory,
            status: StatusEngine::default_engine(),
            status_lines: Vec::new(),
            dim_unfocused: true,
            border_lines: BorderLines::Single,
            pane_active_border: None,
            graphics: GraphicsStore::default(),
            graphics_removes: Vec::new(),
            graphics_removes_seq: 0,
            view_epoch: 0,
        };
        let error = session.new_tab().unwrap_err();
        assert_eq!(error, SessionError::Limit(MAX_TABS));
        assert_eq!(error.to_string(), "session limit reached: 32");
        assert_eq!(session.tab_count(), MAX_TABS);
        assert_eq!(session.active_tab_index(), 0);
        assert_eq!(check_pane_limit(MAX_PANES_PER_SESSION), Err(64));
    }
    #[tokio::test]
    async fn auto_tab_title_prefers_terminal_title_then_shell_name() {
        let mut manager = SessionManager::new(None);
        let info = manager.attach("titles", 80, 24).expect("attach");
        let session = manager.session_mut("titles").unwrap();
        session.refresh_status();
        let shell_title = session.tab_titles()[0].clone();
        assert!(!shell_title.is_empty());
        let terminal = &mut session.pane_mut(info.pane_id).unwrap().terminal_mut();
        terminal.feed(b"\x1b]2;C:\\Program Files\\PowerShell\\7\\pwsh.exe\x07");
        session.refresh_status();
        assert_eq!(session.tab_titles(), vec!["pwsh".to_string()]);
        let terminal = &mut session.pane_mut(info.pane_id).unwrap().terminal_mut();
        terminal.feed(b"\x1b]2;/usr/bin/zsh\x07");
        session.refresh_status();
        assert_eq!(session.tab_titles(), vec!["zsh".to_string()]);
        let terminal = &mut session.pane_mut(info.pane_id).unwrap().terminal_mut();
        terminal.feed(b"\x1b]2;build logs\x07");
        session.refresh_status();
        assert_eq!(session.tab_titles(), vec!["build logs".to_string()]);
        assert_eq!(session.status_context().tab_title, "build logs");
        let grid = session.compose().expect("compose");
        assert!(
            grid.row_text(0).contains("1:build logs"),
            "{:?}",
            grid.row_text(0)
        );
        session.rename_tab(None, "manual").expect("rename");
        session
            .pane_mut(info.pane_id)
            .unwrap()
            .terminal_mut()
            .feed(b"\x1b]2;other\x07");
        session.refresh_status();
        assert_eq!(session.tab_titles(), vec!["manual".to_string()]);
        manager.close_session("titles").expect("close");
    }

    #[tokio::test]
    async fn apply_config_updates_live_session_status_shell_and_dim() {
        let mut manager = SessionManager::new(None);
        manager.attach("cfg", 80, 24).expect("attach");
        let mut config = Config::default();
        config.status.left = "R".to_string();
        config.shell = Some("custom-shell".to_string());
        config.colors.unfocused_dim = 0.0;
        config.panes.border_lines = BorderLines::Double;
        config.panes.active_border_color = Some(Rgb::new(0xeb, 0x6f, 0x92));
        let status = StatusEngine::from_config(&config).expect("status engine");
        manager.apply_config(&config, status);
        assert_eq!(
            manager.factory.configured_shell.as_deref(),
            Some("custom-shell")
        );
        let session = manager.session("cfg").unwrap();
        assert_eq!(
            session.factory.configured_shell.as_deref(),
            Some("custom-shell")
        );
        assert!(!session.dim_unfocused);
        assert!(!manager.dim_unfocused);
        assert_eq!(session.border_lines, BorderLines::Double);
        assert_eq!(manager.border_lines, BorderLines::Double);
        assert_eq!(session.pane_active_border, Some(Rgb::new(0xeb, 0x6f, 0x92)));
        assert_eq!(manager.pane_active_border, Some(Rgb::new(0xeb, 0x6f, 0x92)));
        let grid = manager
            .session_mut("cfg")
            .unwrap()
            .compose()
            .expect("compose");
        assert!(grid.row_text(0).starts_with('R'), "{:?}", grid.row_text(0));
        manager.close_session("cfg").expect("close");
    }

    #[tokio::test]
    async fn visible_pane_rects_track_split_and_floating_layout() {
        let mut manager = SessionManager::new(None);
        manager.attach("rects", 40, 12).expect("attach");
        let session = manager.session_mut("rects").unwrap();
        let area = session.content_rect();
        assert_eq!(session.visible_pane_rects(), vec![area]);

        manager.new_pane("rects").expect("split");
        let session = manager.session_mut("rects").unwrap();
        let split = session.visible_pane_rects();
        assert_eq!(split.len(), 2);
        assert!(split.iter().all(|rect| !rect.is_empty()));
        assert_eq!(split[0].width + split[1].width + 1, area.width);
        assert_eq!(split[0].height, area.height);
        assert_eq!(split[1].height, area.height);

        manager.new_floating_pane("rects").expect("floating");
        let session = manager.session_mut("rects").unwrap();
        let panes = session.visible_pane_rects();
        assert_eq!(panes.len(), 3);
        let (_, inner) = session.tabs[session.active_tab]
            .floating_rects(area)
            .expect("floating rect");
        assert_eq!(panes.last().copied(), Some(inner));
        manager.close_session("rects").expect("close");
    }

    #[tokio::test]
    async fn click_grid_at_selects_tab_from_status_row() {
        let mut manager = SessionManager::new(None);
        manager.attach("clicks", 20, 5).expect("attach");
        let mut config = Config::default();
        config.tabs.format = Some("I#{index} ".to_string());
        config.tabs.current_format = Some("C#{index} ".to_string());
        config.status.left = "L ".to_string();
        config.status.right = " R".to_string();
        let status = StatusEngine::from_config(&config).expect("status engine");
        manager.apply_config(&config, status);
        manager.new_tab("clicks").expect("tab 2");
        manager.new_tab("clicks").expect("tab 3");
        let session = manager.session_mut("clicks").unwrap();
        assert_eq!(session.active_tab_index(), 2);
        assert!(!session.click_grid_at(0, 2).expect("separator is not a tab"));
        assert!(
            !session
                .click_grid_at(0, 19)
                .expect("right status is not a tab")
        );
        assert!(session.click_grid_at(0, 4).expect("click tab 1"));
        assert_eq!(session.active_tab_index(), 0);
        assert!(
            session
                .compose()
                .expect("compose")
                .row_text(0)
                .contains("C1")
        );
        assert!(!session.click_grid_at(0, 4).expect("active tab is a no-op"));
        session
            .set_tabs_position(TabsPosition::Bottom)
            .expect("bottom");
        assert!(
            !session
                .click_grid_at(0, 6)
                .expect("content row is not a tab")
        );
        assert!(session.click_grid_at(4, 6).expect("click tab 2 at bottom"));
        assert_eq!(session.active_tab_index(), 1);
        manager.close_session("clicks").expect("close");
    }

    #[tokio::test]
    async fn select_and_close_tab_refresh_status_indicator_immediately() {
        let mut manager = SessionManager::new(None);
        manager.attach("tab-status", 20, 4).expect("attach");
        let mut config = Config::default();
        config.tabs.format = Some("I#{index} ".to_string());
        config.tabs.current_format = Some("C#{index} ".to_string());
        let status = StatusEngine::from_config(&config).expect("status engine");
        manager.apply_config(&config, status);
        manager.new_tab("tab-status").expect("tab 2");
        let session = manager.session_mut("tab-status").unwrap();
        assert_eq!(
            session.compose().expect("compose").row_text(0).trim_end(),
            "I1 C2"
        );
        session.select_tab(1).expect("select tab 1");
        assert_eq!(
            session.compose().expect("compose").row_text(0).trim_end(),
            "C1 I2"
        );
        session.select_tab(2).expect("select tab 2");
        session.close_tab(2).expect("close tab 2");
        assert_eq!(
            session.compose().expect("compose").row_text(0).trim_end(),
            "C1"
        );
        manager.close_session("tab-status").expect("close");
    }

    #[tokio::test]
    async fn new_pane_and_tab_inherit_focused_pane_cwd() {
        let base = std::env::temp_dir().join(format!(
            "sodium-inherit-cwd-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or(0)
        ));
        let first = base.join("first");
        let second = base.join("second");
        std::fs::create_dir_all(&first).expect("first dir");
        std::fs::create_dir_all(&second).expect("second dir");
        let canonical = |path: &Path| path.canonicalize().unwrap_or_else(|_| path.to_path_buf());

        let mut manager = SessionManager::new(None);
        manager.attach("inherit", 80, 24).expect("attach");
        {
            let pane = manager.session_mut("inherit").unwrap().active_pane_mut();
            pane.cwd = first.to_string_lossy().into_owned();
            pane.cwd_from_osc = true;
        }
        let split = manager.new_pane("inherit").expect("split");
        {
            let session = manager.session_mut("inherit").unwrap();
            let pane = session.pane(split).expect("split pane");
            assert_eq!(pane.cwd(), first.to_string_lossy().as_ref());
            if let Some(actual) = process_cwd(pane.pid()) {
                assert_eq!(canonical(&actual), canonical(&first));
            }
            let pane = session.pane_mut(split).expect("split pane");
            pane.cwd = second.to_string_lossy().into_owned();
            pane.cwd_from_osc = true;
        }
        let tab = manager.new_tab("inherit").expect("new tab");
        {
            let session = manager.session_mut("inherit").unwrap();
            let pane = session.pane(tab.pane_id).expect("tab pane");
            assert_eq!(pane.cwd(), second.to_string_lossy().as_ref());
            if let Some(actual) = process_cwd(pane.pid()) {
                assert_eq!(canonical(&actual), canonical(&second));
            }
            let pane = session.active_pane_mut();
            pane.cwd = base.join("gone").to_string_lossy().into_owned();
            pane.cwd_from_osc = true;
        }
        let fallback = manager.new_pane("inherit").expect("fallback split");
        {
            let session = manager.session_mut("inherit").unwrap();
            let expected = std::env::current_dir().expect("daemon cwd");
            assert_eq!(
                session.pane(fallback).expect("fallback pane").cwd(),
                expected.to_string_lossy().as_ref()
            );
        }
        manager.close_session("inherit").expect("close");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn inheritance_cwd_prefers_foreground_child_and_shell_osc() {
        let home = PathBuf::from("C:/home");
        let repo = PathBuf::from("C:/repo");
        assert_eq!(
            select_inheritance_cwd(
                Some(home.clone()),
                Some(home.clone()),
                Some(repo.clone()),
                None
            ),
            Some(repo.clone())
        );
        assert_eq!(
            select_inheritance_cwd(
                Some(repo.clone()),
                Some(home.clone()),
                Some(home.clone()),
                None
            ),
            Some(repo.clone())
        );
        assert_eq!(
            select_inheritance_cwd(None, Some(home.clone()), Some(repo.clone()), None),
            Some(repo.clone())
        );
        assert_eq!(
            select_inheritance_cwd(None, Some(home.clone()), None, Some(repo.clone())),
            Some(home.clone())
        );
        assert_eq!(
            select_inheritance_cwd(Some(repo.clone()), Some(repo.clone()), None, None),
            Some(repo)
        );
        assert_eq!(
            select_inheritance_cwd(None, None, None, Some(home.clone())),
            Some(home)
        );
    }

    #[tokio::test]
    async fn new_pane_and_tab_inherit_shell_location_after_cd() {
        let base = std::env::temp_dir().join(format!(
            "sodium-shell-cd-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or(0)
        ));
        let target = base.join("target");
        std::fs::create_dir_all(&target).expect("target dir");

        let mut manager = SessionManager::new(None);
        manager.attach("shell-cd", 120, 24).expect("attach");
        {
            let session = manager.session_mut("shell-cd").unwrap();
            let command = format!("cd \"{}\"\r\n", target.display());
            session
                .write_input(command.as_bytes())
                .await
                .expect("write cd");
        }
        let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
        loop {
            let reached = {
                let session = manager.session_mut("shell-cd").unwrap();
                let pane = session.active_pane();
                pane.cwd_from_osc && same_cwd(Path::new(pane.cwd()), &target)
            };
            if reached {
                break;
            }
            let session = manager.session_mut("shell-cd").unwrap();
            let now = tokio::time::Instant::now();
            assert!(
                now < deadline,
                "shell did not report cwd {}",
                target.display()
            );
            match tokio::time::timeout(deadline - now, session.pump_once()).await {
                Ok(true) => {}
                Ok(false) => panic!("shell exited before cd"),
                Err(_) => panic!("timed out waiting for shell cd"),
            }
        }

        let split = manager.new_pane("shell-cd").expect("split");
        {
            let session = manager.session_mut("shell-cd").unwrap();
            let pane = session.pane(split).expect("split pane");
            assert!(
                same_cwd(Path::new(pane.cwd()), &target),
                "split cwd {:?} != {:?}",
                pane.cwd(),
                target
            );
            if let Some(actual) = process_cwd(pane.pid()) {
                assert!(same_cwd(&actual, &target), "{actual:?} != {target:?}");
            }
        }
        let tab = manager.new_tab("shell-cd").expect("new tab");
        {
            let session = manager.session_mut("shell-cd").unwrap();
            let pane = session.pane(tab.pane_id).expect("tab pane");
            assert!(
                same_cwd(Path::new(pane.cwd()), &target),
                "tab cwd {:?} != {:?}",
                pane.cwd(),
                target
            );
            if let Some(actual) = process_cwd(pane.pid()) {
                assert!(same_cwd(&actual, &target), "{actual:?} != {target:?}");
            }
        }
        manager.close_session("shell-cd").expect("close");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[cfg(target_os = "windows")]
    #[tokio::test]
    async fn foreground_child_cwd_inherited_when_shell_did_not_move() {
        let base = std::env::temp_dir().join(format!(
            "sodium-child-cwd-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or(0)
        ));
        let target = base.join("target");
        std::fs::create_dir_all(&target).expect("target dir");

        let mut manager = SessionManager::new(None);
        manager.attach("child-cwd", 120, 24).expect("attach");
        {
            let session = manager.session_mut("child-cwd").unwrap();
            let script = format!(
                "[Environment]::CurrentDirectory = '{}'; Start-Sleep -Seconds 30",
                target.display()
            );
            let parent = crate::shell::resolve(None).expect("parent shell").path;
            let parent_stem = parent
                .file_stem()
                .and_then(|stem| stem.to_str())
                .unwrap_or_default()
                .to_ascii_lowercase();
            let child = crate::shell::resolve(Some("powershell.exe"))
                .map(|resolved| resolved.path)
                .unwrap_or_else(|_| PathBuf::from("powershell.exe"));
            let child = child.display().to_string().replace('\'', "''");
            let command = if parent_stem == "pwsh" || parent_stem == "powershell" {
                format!("& '{child}' -NoLogo -NoProfile -NoExit -Command \"{script}\"\r\n")
            } else {
                format!("\"{child}\" -NoLogo -NoProfile -NoExit -Command \"{script}\"\r\n")
            };
            session
                .write_input(command.as_bytes())
                .await
                .expect("write child command");
        }
        let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
        loop {
            let reached = {
                let session = manager.session_mut("child-cwd").unwrap();
                session
                    .active_pane()
                    .inheritance_cwd()
                    .as_deref()
                    .is_some_and(|cwd| same_cwd(cwd, &target))
            };
            if reached {
                break;
            }
            let session = manager.session_mut("child-cwd").unwrap();
            let now = tokio::time::Instant::now();
            assert!(
                now < deadline,
                "foreground child did not report cwd {}",
                target.display()
            );
            match tokio::time::timeout(deadline - now, session.pump_once()).await {
                Ok(true) => {}
                Ok(false) => panic!("shell exited before foreground child ran"),
                Err(_) => panic!("timed out waiting for foreground child cwd"),
            }
        }

        let split = manager.new_pane("child-cwd").expect("split");
        {
            let session = manager.session_mut("child-cwd").unwrap();
            let pane = session.pane(split).expect("split pane");
            assert!(same_cwd(Path::new(pane.cwd()), &target));
        }
        manager.close_session("child-cwd").expect("close");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn process_cwd_reports_this_process_directory() {
        let expected = std::env::current_dir().expect("current dir");
        let actual = process_cwd(std::process::id()).expect("process cwd");
        assert_eq!(
            actual.canonicalize().unwrap_or_else(|_| actual.clone()),
            expected.canonicalize().unwrap_or_else(|_| expected.clone())
        );
    }

    #[test]
    fn descendant_cwd_prefers_the_deepest_child() {
        let entries = [(1, 2), (2, 3), (1, 4)];
        let programs = PathBuf::from("C:/Programs");
        let repo = PathBuf::from("C:/repo");
        let cwd = select_descendant_cwd(1, &entries, |pid| match pid {
            2 | 4 => Some(programs.clone()),
            3 => Some(repo.clone()),
            _ => None,
        });
        assert_eq!(cwd, Some(repo));
        assert_eq!(
            select_descendant_cwd(1, &[], |_| Some(programs.clone())),
            None
        );
    }
}
