//! Platform-neutral native client state shared by the Windows and Linux GUI backends:
//! composed grid, selection/copy, keymap actions, mouse reporting, uploads and damage tracking
//! (R15–R18, R21, R23, R31–R33, R40, R41–R46, R64).

use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use sodium_core::config::Config;
use sodium_core::copy_mode;
use sodium_core::keymap::{KeyChord, KeyMapper, Keymap};
use sodium_proto::{
    Cell, CellMetrics, Color, Command, KeyCode, Message, Mods, MouseAction, MouseButton,
    MouseEvent, MouseTracking, PaneView, UploadResult, attrs,
};
use tokio::sync::mpsc::{Receiver, UnboundedSender};

use crate::connection::{ConnectionCommand, ModelUpdate};
use crate::control::ConnectionSpec;
use crate::render::{CellRect, GraphicsState, Grid, Theme};
use crate::selection::{self, Selection};
use crate::{KeyAction, upload};

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Rect {
    pub(crate) left: i32,
    pub(crate) top: i32,
    pub(crate) right: i32,
    pub(crate) bottom: i32,
}

/// Pointer position as a composed-grid cell plus the pixel offset inside that cell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PointerCell {
    pub(crate) row: u16,
    pub(crate) col: u16,
    pub(crate) offset_x_px: u16,
    pub(crate) offset_y_px: u16,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum PromptKind {
    #[default]
    Command,
    Search,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct Padding {
    pub(crate) left: i32,
    pub(crate) top: i32,
    pub(crate) right: i32,
    pub(crate) bottom: i32,
}

impl Padding {
    pub(crate) fn horizontal(self) -> i32 {
        self.left.saturating_add(self.right)
    }

    pub(crate) fn vertical(self) -> i32 {
        self.top.saturating_add(self.bottom)
    }
}

pub(crate) fn grid_cell_at(
    x: i32,
    y: i32,
    left: i32,
    top: i32,
    cell_w: i32,
    cell_h: i32,
) -> (u16, u16) {
    let col = ((x - left) / cell_w.max(1)).clamp(0, i32::from(u16::MAX)) as u16;
    let row = ((y - top) / cell_h.max(1)).clamp(0, i32::from(u16::MAX)) as u16;
    (row, col)
}

/// Map a client pixel position to a composed-grid cell and sub-cell pixel offset, clamped to the
/// grid bounds so pointer positions outside the grid stay in its edge cell.
pub(crate) fn grid_pointer(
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
pub(crate) fn clamp_pointer_to_pane(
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
pub(crate) fn motion_changed(
    last: Option<PointerCell>,
    position: PointerCell,
    pixels: bool,
) -> bool {
    match last {
        None => true,
        Some(last) if pixels => last != position,
        Some(last) => last.row != position.row || last.col != position.col,
    }
}

pub(crate) fn grid_size_for_client(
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

pub(crate) struct ClientState {
    pub(crate) grid: Grid,
    pub(crate) graphics: GraphicsState,
    pub(crate) theme: Theme,
    pub(crate) config: Config,
    pub(crate) keymap: Keymap,
    pub(crate) mapper: KeyMapper,
    pub(crate) remote_ssh: bool,
    pub(crate) current_spec: ConnectionSpec,
    pub(crate) current_id: u64,
    pub(crate) return_stack: Vec<ConnectionSpec>,
    pub(crate) awaiting_switch: bool,
    pub(crate) switch_tx: UnboundedSender<ConnectionCommand>,
    pub(crate) writer_tx: UnboundedSender<(u64, Message)>,
    pub(crate) updates_rx: Receiver<ModelUpdate>,
    pub(crate) selection: Option<Selection>,
    pub(crate) dragging: bool,
    pub(crate) mouse_tracking: MouseTracking,
    pub(crate) pane_layout: Vec<CellRect>,
    pub(crate) pane_views: Vec<PaneView>,
    pub(crate) app_mouse_button: Option<MouseButton>,
    pub(crate) last_mouse_motion: Option<PointerCell>,
    pub(crate) wheel_remainder: i32,
    pub(crate) cell_w: i32,
    pub(crate) cell_h: i32,
    pub(crate) cell_metrics: CellMetrics,
    pub(crate) pending_dialog: Option<String>,
    pub(crate) error: Option<String>,
    pub(crate) should_quit: bool,
    pub(crate) next_upload_id: u32,
    pub(crate) dirty: bool,
    pub(crate) damage_rows: Vec<Option<(u16, u16)>>,
    pub(crate) suppress_char: bool,
    pub(crate) prompt: Option<String>,
    pub(crate) prompt_kind: PromptKind,
    pub(crate) notice: Option<(String, Instant)>,
    pub(crate) window_title: String,
    pub(crate) title_changed: bool,
    pub(crate) copy_mode: bool,
    pub(crate) pending_clipboard: Option<String>,
}

impl ClientState {
    pub(crate) fn new(
        config: Config,
        keymap: Keymap,
        spec: ConnectionSpec,
        writer_tx: UnboundedSender<(u64, Message)>,
        switch_tx: UnboundedSender<ConnectionCommand>,
        updates_rx: Receiver<ModelUpdate>,
    ) -> Self {
        let theme = Theme::from_config(&config);
        let (cw, ch) = theme.cell_size_px();
        let cell_w = i32::from(cw).max(1);
        let cell_h = i32::from(ch).max(1);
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
            cell_w,
            cell_h,
            cell_metrics: CellMetrics::from_px(cell_w as u16, cell_h as u16),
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

    pub(crate) fn tab_bar_row(&self) -> Option<u16> {
        if self.grid.rows == 0 {
            return None;
        }
        match self.config.tabs.position {
            sodium_core::config::TabsPosition::Top => Some(0),
            sodium_core::config::TabsPosition::Bottom => Some(self.grid.rows - 1),
        }
    }

    pub(crate) fn panes(&self) -> &[CellRect] {
        &self.pane_layout
    }

    pub(crate) fn pane_view(&self, pane: CellRect) -> Option<PaneView> {
        self.pane_views.iter().copied().find(|view| {
            view.row == pane.y
                && view.col == pane.x
                && view.rows == pane.height
                && view.cols == pane.width
        })
    }

    pub(crate) fn pane_top(&self, pane: CellRect) -> Option<usize> {
        self.pane_view(pane).map(|view| view.top as usize)
    }

    pub(crate) fn pane_view_mut(&mut self, pane: CellRect) -> Option<&mut PaneView> {
        self.pane_views.iter_mut().find(|view| {
            view.row == pane.y
                && view.col == pane.x
                && view.rows == pane.height
                && view.cols == pane.width
        })
    }

    pub(crate) fn mouse_pane_rect(&self) -> Option<CellRect> {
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

    pub(crate) fn mouse_targets_app(&self, row: u16, col: u16) -> bool {
        self.mouse_pane_rect()
            .is_some_and(|pane| pane.contains(col, row))
    }

    pub(crate) fn padding(&self) -> Padding {
        let padding = self.config.chrome.padding;
        Padding {
            left: i32::try_from(padding.left).unwrap_or(0),
            top: i32::try_from(padding.top).unwrap_or(0),
            right: i32::try_from(padding.right).unwrap_or(0),
            bottom: i32::try_from(padding.bottom).unwrap_or(0),
        }
    }

    pub(crate) fn grid_cell(&self, x: i32, y: i32) -> (u16, u16) {
        let padding = self.padding();
        grid_cell_at(x, y, padding.left, padding.top, self.cell_w, self.cell_h)
    }

    pub(crate) fn in_grid(&self, x: i32, y: i32) -> bool {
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

    pub(crate) fn pointer(&self, x: i32, y: i32) -> PointerCell {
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

    pub(crate) fn clamp_mouse_position(&self, position: PointerCell) -> PointerCell {
        match self.mouse_pane_rect() {
            Some(pane) => clamp_pointer_to_pane(position, pane, self.cell_w, self.cell_h),
            None => position,
        }
    }

    pub(crate) fn send_mouse(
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

    pub(crate) fn content_rect(&self) -> CellRect {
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

    pub(crate) fn apply_message(&mut self, message: Message) {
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
                        self.clear_selection_in();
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

    pub(crate) fn send(&self, message: Message) {
        let _ = self.writer_tx.send((self.current_id, message));
    }

    pub(crate) fn mark_cell_damage(&mut self, row: u16, col: u16, width: u16) {
        if self.dirty {
            return;
        }
        if usize::from(row) >= self.damage_rows.len() {
            self.damage_rows.resize(usize::from(row) + 1, None);
        }
        let end = u32::from(col) + u32::from(width);
        let col = col.min(self.grid.cols);
        let end = end.min(u32::from(self.grid.cols)) as u16;
        if end <= col {
            return;
        }
        let entry = &mut self.damage_rows[usize::from(row)];
        *entry = Some(match *entry {
            Some((start, current_end)) => (start.min(col), current_end.max(end)),
            None => (col, end),
        });
    }

    pub(crate) fn take_damage_rects(
        &mut self,
        padding: Padding,
        cell_w: i32,
        cell_h: i32,
    ) -> Vec<Rect> {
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

    pub(crate) fn begin_return(&mut self) {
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

    pub(crate) fn reset_for_switch(&mut self) {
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

    pub(crate) fn overlay_status(&self) -> Option<(u16, Vec<Cell>)> {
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

    pub(crate) fn handle_paths(&mut self, paths: Vec<PathBuf>) {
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
            let Ok(candidate) = upload::UploadCandidate::for_file(&path) else {
                continue;
            };
            let id = self.next_upload_id;
            self.next_upload_id = self.next_upload_id.wrapping_add(1).max(1);
            for message in upload::upload_messages(id, &candidate) {
                self.send(message);
            }
        }
    }

    pub(crate) fn upload_pasted_image(&mut self, png_bytes: Vec<u8>) {
        let unix_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_millis() as u64)
            .unwrap_or(0);
        if upload::upload_allowed(self.remote_ssh) {
            let candidate = upload::UploadCandidate::for_pasted_image(png_bytes, unix_ms);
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

    pub(crate) fn clear_selection_in(&mut self) {
        let had_selection = self.selection.take().is_some();
        let was_dragging = std::mem::replace(&mut self.dragging, false);
        if had_selection || was_dragging {
            self.dirty = true;
        }
    }

    pub(crate) fn copy_selection(&self) {
        let Some(selection) = self.selection else {
            return;
        };
        let (first_line, first_col, last_line, last_col) = selection::copy_range(selection);
        self.send(Message::CopySelection {
            first_line,
            first_col,
            last_line,
            last_col,
        });
    }

    pub(crate) fn prompt_submit(&mut self) {
        let Some(input) = self.prompt.take() else {
            return;
        };
        let kind = self.prompt_kind;
        self.prompt_kind = PromptKind::Command;
        self.notice = None;
        self.dirty = true;
        match kind {
            PromptKind::Command => {
                let line = input.trim().to_string();
                if !line.is_empty() {
                    self.send(Message::CommandLine { line });
                }
            }
            PromptKind::Search => {
                if !input.is_empty() {
                    self.send(Message::CopyModeSearch { query: input });
                }
            }
        }
    }

    pub(crate) fn prompt_cancel(&mut self) {
        self.prompt = None;
        self.prompt_kind = PromptKind::Command;
        self.dirty = true;
    }

    pub(crate) fn prompt_backspace(&mut self) {
        if let Some(line) = self.prompt.as_mut() {
            line.pop();
            self.dirty = true;
        }
    }

    /// Deliver one composed character: prompt editing, copy-mode swallow or literal terminal input.
    pub(crate) fn type_text(&mut self, character: char) {
        if self.suppress_char {
            self.suppress_char = false;
            return;
        }
        if self.prompt.is_some() {
            if character >= ' '
                && character != '\x7f'
                && self
                    .prompt
                    .as_ref()
                    .is_some_and(|line| line.chars().count() < 512)
                && let Some(line) = self.prompt.as_mut()
            {
                line.push(character);
                self.dirty = true;
            }
        } else if self.copy_mode {
            // Copy-mode keys are consumed on key press; swallow text translation.
        } else if character >= ' ' {
            self.clear_selection_in();
            let mut bytes = [0u8; 4];
            let encoded = character.encode_utf8(&mut bytes);
            self.send(upload::typed_text_message(encoded));
        }
    }

    /// Run a keymap action; returns true when the window must close (detach).
    pub(crate) fn apply_key_action(&mut self, action: KeyAction) -> bool {
        match action {
            KeyAction::Command(command) => {
                if command == Command::Detach && !self.return_stack.is_empty() {
                    self.begin_return();
                    false
                } else {
                    if command == Command::CopyMode {
                        self.copy_mode = true;
                    }
                    self.send(Message::Command(command));
                    command == Command::Detach
                }
            }
            KeyAction::Key(chord) => {
                self.send(Message::Key {
                    mods: chord.mods,
                    key: chord.key,
                });
                false
            }
            KeyAction::Copy => {
                self.copy_selection();
                false
            }
            KeyAction::Prompt => {
                self.clear_selection_in();
                self.prompt = Some(String::new());
                self.prompt_kind = PromptKind::Command;
                self.notice = None;
                self.dirty = true;
                false
            }
            KeyAction::Ignore => false,
        }
    }

    /// Route a copy-mode key chord; returns true when consumed.
    pub(crate) fn copy_mode_chord(&mut self, chord: KeyChord, alt: bool) -> bool {
        let search = copy_mode::opens_search(chord);
        let action = copy_mode::chord_action(chord);
        let printable = matches!(chord.key, KeyCode::Char(_) | KeyCode::Space);
        if printable && !alt {
            self.suppress_char = true;
        }
        if search {
            self.prompt = Some(String::new());
            self.prompt_kind = PromptKind::Search;
            self.notice = None;
            self.dirty = true;
        } else if let Some(action) = action {
            self.send(Message::CopyModeAction(action));
        }
        true
    }

    pub(crate) fn begin_mouse_button(
        &mut self,
        button: MouseButton,
        x: i32,
        y: i32,
        shift: bool,
        mods: Mods,
    ) -> bool {
        if !self.in_grid(x, y) {
            return false;
        }
        let pointer = self.pointer(x, y);
        let (row, col) = (pointer.row, pointer.col);
        let panes = self.pane_layout.clone();
        let status_click =
            self.tab_bar_row() == Some(row) && self.prompt.is_none() && button == MouseButton::Left;
        if status_click || panes.iter().any(|pane| pane.contains(col, row)) {
            self.send(Message::FocusPane { row, col });
        }
        if self.mouse_targets_app(row, col) && !shift {
            self.selection = None;
            self.dragging = false;
            self.app_mouse_button = Some(button);
            self.last_mouse_motion = Some(pointer);
            self.send_mouse(MouseAction::Press, Some(button), mods, pointer);
            self.dirty = true;
            return true;
        }
        if button != MouseButton::Left {
            return false;
        }
        let next = selection::begin(&self.grid, &panes, row, col, |pane| self.pane_top(pane));
        self.selection = next;
        self.dragging = self.selection.is_some();
        self.dirty = true;
        self.dragging
    }

    pub(crate) fn end_mouse_button(&mut self, button: MouseButton, x: i32, y: i32, mods: Mods) {
        if self.app_mouse_button == Some(button) {
            let pointer = self.clamp_mouse_position(self.pointer(x, y));
            self.send_mouse(MouseAction::Release, Some(button), mods, pointer);
            self.app_mouse_button = None;
            self.last_mouse_motion = None;
            self.dirty = true;
        } else if button == MouseButton::Left && self.dragging {
            self.dragging = false;
            self.dirty = true;
        }
    }

    pub(crate) fn move_mouse(&mut self, x: i32, y: i32, mods: Mods, shift: bool) {
        let (row, col) = self.grid_cell(x, y);
        if self.dragging
            && let Some(selection) = self.selection
            && let Some(top) = self.pane_top(selection.pane)
        {
            self.selection = Some(selection::update(selection, row, col, top));
            self.dirty = true;
        }
        let pointer = self.pointer(x, y);
        if let Some(button) = self.app_mouse_button {
            let pointer = self.clamp_mouse_position(pointer);
            if motion_changed(self.last_mouse_motion, pointer, self.mouse_tracking.pixels) {
                self.last_mouse_motion = Some(pointer);
                self.send_mouse(MouseAction::Motion, Some(button), mods, pointer);
            }
            return;
        }
        let hover = self.in_grid(x, y)
            && self.mouse_tracking.enabled
            && self.mouse_tracking.hover
            && !shift
            && !self.dragging
            && self.mouse_targets_app(pointer.row, pointer.col);
        if hover && motion_changed(self.last_mouse_motion, pointer, self.mouse_tracking.pixels) {
            self.last_mouse_motion = Some(pointer);
            self.send_mouse(MouseAction::Motion, None, mods, pointer);
        } else if !hover {
            self.last_mouse_motion = None;
        }
    }

    pub(crate) fn mouse_wheel(&mut self, x: i32, y: i32, delta: i32, mods: Mods, shift: bool) {
        self.wheel_remainder = self.wheel_remainder.saturating_add(delta);
        let notches = self.wheel_remainder / 120;
        self.wheel_remainder %= 120;
        if notches == 0 {
            return;
        }
        let pointer = self.in_grid(x, y).then(|| self.pointer(x, y));
        let to_app = pointer
            .is_some_and(|pointer| self.mouse_targets_app(pointer.row, pointer.col))
            && !shift;
        let direction = notches.signum();
        if to_app {
            let pointer = pointer.expect("in-grid pointer checked above");
            let pointer = self.clamp_mouse_position(pointer);
            let button = if direction > 0 {
                MouseButton::WheelUp
            } else {
                MouseButton::WheelDown
            };
            for _ in 0..notches.abs() {
                self.send_mouse(MouseAction::Press, Some(button), mods, pointer);
            }
        } else {
            let delta_lines = direction * 3 * notches.abs();
            self.send(Message::Scroll { delta_lines });
            let adjusted = if let Some(selection) = self.selection
                && let Some(view) = self.pane_view_mut(selection.pane)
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
                if self.dragging && moved != 0 {
                    let last_line = usize::try_from(
                        scrollback + i64::from(selection.pane.height.saturating_sub(1)),
                    )
                    .unwrap_or(usize::MAX);
                    self.selection = Some(selection::scroll_by(selection, moved, last_line));
                }
                if moved != 0 {
                    self.dirty = true;
                }
            }
        }
    }
}
