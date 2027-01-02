//! Daemon server: transports, attach clients, control connections, pumping and frame coalescing.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::io;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use sodium_proto::{
    Cell, CellMetrics, Cells, Command, ControlResult, ControlValue, CopyModeAction, Cursor, Error,
    Full, GraphicsImage, GraphicsPlace, GraphicsRemove, Hello, HelloOk, MAX_FRAME_LEN,
    MAX_UPLOAD_CHUNK_LEN, Message, MouseTracking, PROTOCOL_VERSION, PaneRect, PaneView, ProtoError,
    RowUpdate, UploadResult, ViewportMetrics, decode_frame, encode_frame, error_code,
    tabs_position,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt, ReadHalf, WriteHalf};
use tokio::sync::{Mutex, Notify};

use crate::compositor::{ComposedCursor, ComposedGrid};
use crate::config::{Config, ConfigError, TabsPosition, UploadConfig};
use crate::control::{ControlCore, ControlError};
use crate::copy_mode::{CopyMode, CopyModeEffect};
use crate::session::{
    CloseOutcome, FocusDirection, GridClick, PanePump, Session, SessionError, SessionManager,
};
use crate::status::StatusEngine;
use crate::transport::{Listener, Stream};
use crate::upload::{self, UploadError, UploadSink};

const MAX_GRID_CELLS: u32 = 500_000;

static NEXT_VIEWER_ID: AtomicU64 = AtomicU64::new(1);

type SharedWriter = Arc<Mutex<WriteHalf<Stream>>>;

/// The bound daemon server and its shared state.
pub struct Server {
    listener: Listener,
    shared: Shared,
}

impl Server {
    /// Bind the local endpoint and prepare the session manager from loaded config.
    pub fn bind(endpoint: &Path, config: &Config) -> io::Result<Self> {
        Self::bind_with_loader(endpoint, config, Config::load)
    }

    fn bind_with_loader<R>(endpoint: &Path, config: &Config, reload: R) -> io::Result<Self>
    where
        R: Fn() -> Result<Config, ConfigError> + Send + Sync + 'static,
    {
        let listener = Listener::bind(endpoint)?;
        let pump_notify = Arc::new(Notify::new());
        let mut manager = SessionManager::from_config(config)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
        manager.set_pump_wake(pump_notify.clone());
        let shared = Shared {
            sessions: ControlCore::new(manager),
            upload: Arc::new(std::sync::Mutex::new(config.upload.clone())),
            reload: Arc::new(reload),
            attached: Arc::new(std::sync::Mutex::new(HashMap::new())),
            shutdown: Arc::new(Notify::new()),
            had_session: Arc::new(AtomicBool::new(false)),
            status_tick: Arc::new(std::sync::Mutex::new(None)),
            pump_notify,
        };
        Ok(Self { listener, shared })
    }

    pub fn endpoint(&self) -> &Path {
        self.listener.endpoint()
    }

    /// Serve connections and pump PTYs until the last session closes (R77).
    pub async fn run(self) {
        let Server { listener, shared } = self;
        let pump_shared = shared.clone();
        let mut status_tick = tokio::time::interval(Duration::from_millis(500));
        status_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        status_tick.tick().await;
        let mut tasks = tokio::task::JoinSet::new();
        loop {
            tokio::select! {
                accepted = listener.accept() => {
                    match accepted {
                        Ok(stream) => {
                            let connection_shared = shared.clone();
                            tasks.spawn(async move {
                                let _ = handle_connection(stream, connection_shared).await;
                            });
                        }
                        Err(_) => {
                            tokio::time::sleep(Duration::from_millis(2)).await;
                        }
                    }
                }
                Some(_) = tasks.join_next(), if !tasks.is_empty() => {}
                _ = pump_shared.pump_notify.notified() => {
                    pump_shared.pump_all().await;
                }
                _ = status_tick.tick() => {
                    pump_shared.pump_all().await;
                }
                _ = shared.shutdown.notified() => break,
            }
        }
        // Let terminating connections flush their final frames before aborting idle ones.
        let grace = tokio::time::sleep(Duration::from_millis(50));
        tokio::pin!(grace);
        while !tasks.is_empty() {
            tokio::select! {
                _ = &mut grace => break,
                Some(_) = tasks.join_next() => {}
            }
        }
        tasks.abort_all();
        while tasks.join_next().await.is_some() {}
        drop(listener);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ViewerSize {
    cols: u16,
    rows: u16,
    cell_metrics: CellMetrics,
    viewport: ViewportMetrics,
}

struct Viewer {
    id: u64,
    wake: Arc<ClientWake>,
    size: std::sync::Mutex<ViewerSize>,
    tab: AtomicUsize,
    activity: u64,
    removes_seq: AtomicU64,
    copy_pane: AtomicU32,
}

struct UnregisteredViewer {
    was_active: bool,
    fallback: Option<ViewerSize>,
    wakes: Vec<Arc<ClientWake>>,
}

#[derive(Clone)]
struct Shared {
    sessions: ControlCore,
    upload: Arc<std::sync::Mutex<UploadConfig>>,
    reload: Arc<dyn Fn() -> Result<Config, ConfigError> + Send + Sync>,
    attached: Arc<std::sync::Mutex<HashMap<String, Vec<Viewer>>>>,
    shutdown: Arc<Notify>,
    had_session: Arc<AtomicBool>,
    status_tick: Arc<std::sync::Mutex<Option<Instant>>>,
    pump_notify: Arc<Notify>,
}

impl Shared {
    fn register_attached(
        &self,
        name: String,
        wake: Arc<ClientWake>,
        size: ViewerSize,
        tab: usize,
        removes_seq: u64,
    ) -> u64 {
        wake.set_session_name(&name);
        let seq = NEXT_VIEWER_ID.fetch_add(1, Ordering::SeqCst);
        if let Ok(mut map) = self.attached.lock() {
            map.entry(name).or_default().push(Viewer {
                id: seq,
                wake,
                size: std::sync::Mutex::new(size),
                tab: AtomicUsize::new(tab),
                activity: seq,
                removes_seq: AtomicU64::new(removes_seq),
                copy_pane: AtomicU32::new(0),
            });
        }
        seq
    }

    fn viewer_tab(&self, name: &str, viewer_id: u64) -> Option<usize> {
        let map = self.attached.lock().ok()?;
        let viewers = map.get(name)?;
        viewers
            .iter()
            .find(|viewer| viewer.id == viewer_id)
            .map(|viewer| viewer.tab.load(Ordering::SeqCst))
    }

    fn set_viewer_tab(&self, name: &str, viewer_id: u64, tab: usize) {
        if let Ok(map) = self.attached.lock()
            && let Some(viewers) = map.get(name)
            && let Some(viewer) = viewers.iter().find(|viewer| viewer.id == viewer_id)
        {
            viewer.tab.store(tab, Ordering::SeqCst);
        }
    }

    fn remap_viewer_tabs_after_tab_removed(&self, name: &str, removed: usize, new_count: usize) {
        if let Ok(map) = self.attached.lock()
            && let Some(viewers) = map.get(name)
        {
            for viewer in viewers {
                let old = viewer.tab.load(Ordering::SeqCst);
                let mut new = if old > removed { old - 1 } else { old };
                if new >= new_count {
                    new = new_count.saturating_sub(1);
                }
                viewer.tab.store(new, Ordering::SeqCst);
            }
        }
    }

    /// Record a viewer's graphics sequence and return the minimum across the session's viewers.
    fn advance_removes_seq(&self, name: &str, viewer_id: u64, seq: u64) -> u64 {
        let Ok(mut map) = self.attached.lock() else {
            return seq;
        };
        let Some(viewers) = map.get_mut(name) else {
            return seq;
        };
        if let Some(viewer) = viewers.iter().find(|viewer| viewer.id == viewer_id) {
            viewer.removes_seq.store(seq, Ordering::SeqCst);
        }
        viewers
            .iter()
            .map(|viewer| viewer.removes_seq.load(Ordering::SeqCst))
            .min()
            .unwrap_or(seq)
    }

    async fn rename_attached(&self, old: &str, new: &str) {
        let wakes: Vec<Arc<ClientWake>> = if let Ok(mut map) = self.attached.lock() {
            match map.remove(old) {
                Some(viewers) => {
                    for viewer in &viewers {
                        viewer.wake.set_session_name(new);
                    }
                    let wakes = viewers.iter().map(|viewer| viewer.wake.clone()).collect();
                    map.insert(new.to_string(), viewers);
                    wakes
                }
                None => Vec::new(),
            }
        } else {
            Vec::new()
        };
        for wake in wakes {
            let _ = wake
                .write_messages(&[Message::SessionRenamed {
                    name: new.to_string(),
                }])
                .await;
        }
    }

    fn unregister_attached(&self, name: &str, viewer_id: u64) -> Option<UnregisteredViewer> {
        let mut map = self.attached.lock().ok()?;
        let viewers = map.get_mut(name)?;
        let index = viewers.iter().position(|viewer| viewer.id == viewer_id)?;
        let active_id = viewers
            .iter()
            .max_by_key(|viewer| viewer.activity)
            .map(|viewer| viewer.id);
        let was_active = active_id == Some(viewer_id);
        viewers.remove(index);
        let fallback = if was_active {
            viewers
                .iter()
                .max_by_key(|viewer| viewer.activity)
                .and_then(|viewer| viewer.size.lock().ok().map(|size| *size))
        } else {
            None
        };
        let wakes: Vec<Arc<ClientWake>> =
            viewers.iter().map(|viewer| viewer.wake.clone()).collect();
        if viewers.is_empty() {
            map.remove(name);
        }
        Some(UnregisteredViewer {
            was_active,
            fallback,
            wakes,
        })
    }

    /// Record which pane a viewer's copy mode is frozen on (0 = none) and wake the pump on change.
    fn set_viewer_copy_pane(&self, name: &str, viewer_id: u64, pane_id: u32) {
        let changed = self.attached.lock().ok().is_some_and(|map| {
            map.get(name).is_some_and(|viewers| {
                viewers
                    .iter()
                    .find(|viewer| viewer.id == viewer_id)
                    .is_some_and(|viewer| {
                        viewer.copy_pane.swap(pane_id, Ordering::SeqCst) != pane_id
                    })
            })
        });
        if changed {
            self.pump_notify.notify_one();
        }
    }

    fn paused_panes(&self) -> HashSet<(String, u32)> {
        let Ok(map) = self.attached.lock() else {
            return HashSet::new();
        };
        let mut paused = HashSet::new();
        for (name, viewers) in map.iter() {
            for viewer in viewers {
                let pane_id = viewer.copy_pane.load(Ordering::SeqCst);
                if pane_id != 0 {
                    paused.insert((name.clone(), pane_id));
                }
            }
        }
        paused
    }

    fn touch_viewer(&self, name: &str, viewer_id: u64) {
        let Ok(mut map) = self.attached.lock() else {
            return;
        };
        let Some(viewers) = map.get_mut(name) else {
            return;
        };
        let Some(viewer) = viewers.iter_mut().find(|viewer| viewer.id == viewer_id) else {
            return;
        };
        viewer.activity = NEXT_VIEWER_ID.fetch_add(1, Ordering::SeqCst);
    }

    /// Update a viewer's stored window size; returns whether that viewer is the active one.
    fn update_viewer_size(&self, name: &str, viewer_id: u64, size: ViewerSize) -> bool {
        let Ok(mut map) = self.attached.lock() else {
            return false;
        };
        let Some(viewers) = map.get_mut(name) else {
            return false;
        };
        if let Some(viewer) = viewers.iter().find(|viewer| viewer.id == viewer_id)
            && let Ok(mut stored) = viewer.size.lock()
        {
            *stored = size;
        }
        viewers
            .iter()
            .max_by_key(|viewer| viewer.activity)
            .is_some_and(|viewer| viewer.id == viewer_id)
    }

    fn notify_session(&self, name: &str) {
        let wakes: Vec<Arc<ClientWake>> = self
            .attached
            .lock()
            .ok()
            .and_then(|map| {
                map.get(name)
                    .map(|viewers| viewers.iter().map(|viewer| viewer.wake.clone()).collect())
            })
            .unwrap_or_default();
        for wake in wakes {
            wake.wake();
        }
    }

    async fn disconnect_session(&self, name: &str) {
        let wakes: Vec<Arc<ClientWake>> = self
            .attached
            .lock()
            .ok()
            .and_then(|mut map| {
                map.remove(name)
                    .map(|viewers| viewers.into_iter().map(|viewer| viewer.wake).collect())
            })
            .unwrap_or_default();
        for wake in wakes {
            wake.terminate(Message::Error(Error::new(
                error_code::SESSION_ENDED,
                "session ended",
            )))
            .await;
        }
    }

    /// Reload the daemon's config from disk, apply it and tell attached clients to reload theirs.
    async fn reload_config(&self) -> Result<(), String> {
        let config = (self.reload)().map_err(|error| error.to_string())?;
        let status = StatusEngine::from_config(&config)?;
        {
            let mut manager = self.sessions.manager().lock().await;
            manager.apply_config(&config, status);
        }
        if let Ok(mut upload) = self.upload.lock() {
            *upload = config.upload;
        }
        let wakes: Vec<Arc<ClientWake>> = self
            .attached
            .lock()
            .map(|map| {
                map.values()
                    .flat_map(|viewers| viewers.iter().map(|viewer| viewer.wake.clone()))
                    .collect()
            })
            .unwrap_or_default();
        for wake in wakes {
            let _ = wake.write_messages(&[Message::ReloadConfig]).await;
            wake.wake();
        }
        Ok(())
    }

    async fn maybe_shutdown(&self) -> bool {
        if !self.had_session.load(Ordering::SeqCst) {
            return false;
        }
        let empty = self.sessions.manager().lock().await.session_count() == 0;
        if empty {
            self.shutdown.notify_one();
        }
        empty
    }

    async fn pump_all(&self) {
        let mut changed_names: Vec<String> = Vec::new();
        let mut ended_names: Vec<String> = Vec::new();
        let mut pumped_output = false;
        let paused = self.paused_panes();
        let refresh_status = {
            let now = Instant::now();
            match self.status_tick.lock() {
                Ok(mut last) => {
                    let due =
                        last.is_none_or(|at| now.duration_since(at) >= Duration::from_millis(500));
                    if due {
                        *last = Some(now);
                    }
                    due
                }
                Err(_) => false,
            }
        };
        {
            let mut manager = self.sessions.manager().lock().await;
            let names: Vec<String> = manager
                .session_names()
                .into_iter()
                .map(str::to_string)
                .collect();
            for name in names {
                let mut changed = false;
                if refresh_status
                    && let Some(session) = manager.session_mut(&name)
                    && session.refresh_status()
                {
                    changed = true;
                }
                let pane_ids = match manager.session(&name) {
                    Some(session) => session.pane_ids(),
                    None => continue,
                };
                let mut closed = Vec::new();
                for pane_id in pane_ids {
                    if paused.contains(&(name.clone(), pane_id)) {
                        continue;
                    }
                    let Some(pane) = manager
                        .session_mut(&name)
                        .and_then(|session| session.pane_mut(pane_id))
                    else {
                        continue;
                    };
                    match pane.pump_available() {
                        PanePump::Idle => {}
                        PanePump::Output => {
                            changed = true;
                            pumped_output = true;
                        }
                        PanePump::Closed => closed.push(pane_id),
                    }
                }
                for pane_id in closed {
                    let closed_tab = manager.session(&name).and_then(|session| {
                        session
                            .tabs()
                            .iter()
                            .position(|tab| tab.contains_pane(pane_id))
                    });
                    match manager.close_pane(&name, pane_id) {
                        Ok(CloseOutcome::PaneClosed { .. }) => {
                            changed = true;
                        }
                        Ok(CloseOutcome::TabClosed) => {
                            if let Some(tab) = closed_tab {
                                let count = manager
                                    .session(&name)
                                    .map_or(0, |session| session.tab_count());
                                self.remap_viewer_tabs_after_tab_removed(&name, tab, count);
                            }
                            changed = true;
                        }
                        Ok(CloseOutcome::SessionEnded) => {
                            ended_names.push(name.clone());
                            changed = false;
                            break;
                        }
                        Err(_) => {}
                    }
                }
                if manager.session(&name).is_none() {
                    if !ended_names.contains(&name) {
                        ended_names.push(name.clone());
                    }
                } else if changed {
                    changed_names.push(name);
                }
            }
        }
        for name in changed_names {
            self.notify_session(&name);
        }
        for name in &ended_names {
            self.disconnect_session(name).await;
        }
        if !ended_names.is_empty() {
            self.maybe_shutdown().await;
        }
        if pumped_output {
            self.pump_notify.notify_one();
        }
    }
}

struct ClientWake {
    dirty: AtomicBool,
    stopped: AtomicBool,
    notify: Notify,
    writer: SharedWriter,
    name: std::sync::Mutex<String>,
}

impl ClientWake {
    fn new(writer: SharedWriter) -> Self {
        Self {
            dirty: AtomicBool::new(false),
            stopped: AtomicBool::new(false),
            notify: Notify::new(),
            writer,
            name: std::sync::Mutex::new(String::new()),
        }
    }

    fn set_session_name(&self, name: &str) {
        if let Ok(mut current) = self.name.lock() {
            *current = name.to_string();
        }
    }

    fn session_name(&self) -> String {
        self.name
            .lock()
            .map(|name| name.clone())
            .unwrap_or_default()
    }

    fn wake(&self) {
        if self.stopped.load(Ordering::SeqCst) {
            return;
        }
        self.dirty.store(true, Ordering::SeqCst);
        self.notify.notify_one();
    }

    async fn write_messages(&self, messages: &[Message]) -> io::Result<bool> {
        if messages.is_empty() {
            return Ok(!self.stopped.load(Ordering::SeqCst));
        }
        let bytes: Vec<Vec<u8>> = messages.iter().map(encode_frame).collect();
        let mut writer = self.writer.lock().await;
        if self.stopped.load(Ordering::SeqCst) {
            return Ok(false);
        }
        for frame in bytes {
            writer.write_all(&frame).await?;
        }
        writer.flush().await?;
        Ok(true)
    }

    async fn terminate(&self, message: Message) {
        if self.stopped.swap(true, Ordering::SeqCst) {
            return;
        }
        let frame = encode_frame(&message);
        {
            let mut writer = self.writer.lock().await;
            let _ = writer.write_all(&frame).await;
            let _ = writer.flush().await;
            let _ = writer.shutdown().await;
        }
        self.notify.notify_one();
    }
}

struct ClientChrome<'a> {
    title: &'a str,
    panes: &'a [PaneRect],
    views: &'a [PaneView],
}

struct ClientState {
    name: String,
    wake: Arc<ClientWake>,
    viewer_id: u64,
    size: ViewerSize,
    kitty_graphics: bool,
    image_sent: HashMap<u32, u64>,
    removes_seq: u64,
    scroll_top: Option<usize>,
    copy_mode: Option<CopyMode>,
    view_epoch: u64,
    last_grid: Option<ComposedGrid>,
    last_cursor: Option<Cursor>,
    last_places: Vec<GraphicsPlace>,
    last_mouse_tracking: Option<MouseTracking>,
    last_pane_layout: Option<Vec<PaneRect>>,
    last_pane_views: Option<Vec<PaneView>>,
    last_title: Option<String>,
    last_copy_active: bool,
    scratch_grid: ComposedGrid,
    uploads: UploadSink,
}

impl ClientState {
    fn build_messages(
        &self,
        grid: &ComposedGrid,
        removes: Vec<GraphicsRemove>,
        images: Vec<GraphicsImage>,
        places: Vec<GraphicsPlace>,
        mouse_tracking: MouseTracking,
        chrome: ClientChrome<'_>,
    ) -> Vec<Message> {
        let copy_active = self.copy_mode.is_some();
        let mut messages = Vec::new();
        if self.last_pane_layout.as_deref() != Some(chrome.panes) {
            messages.push(Message::PaneLayout {
                panes: chrome.panes.to_vec(),
            });
        }
        if self.last_pane_views.as_deref() != Some(chrome.views) {
            messages.push(Message::PaneViews {
                panes: chrome.views.to_vec(),
            });
        }
        if self.last_title.as_deref() != Some(chrome.title) {
            messages.push(Message::WindowTitle {
                title: chrome.title.to_string(),
            });
        }
        if self.last_copy_active != copy_active {
            messages.push(Message::CopyMode {
                active: copy_active,
            });
        }
        messages.extend(build_view_messages(&ViewUpdate {
            kitty_graphics: self.kitty_graphics,
            last_grid: self.last_grid.as_ref(),
            last_cursor: self.last_cursor.as_ref(),
            last_places: &self.last_places,
            grid,
            removes,
            images,
            places,
        }));
        if self.last_mouse_tracking != Some(mouse_tracking) {
            messages.push(Message::MouseTracking(mouse_tracking));
        }
        messages
    }

    fn apply_state(
        &mut self,
        grid: ComposedGrid,
        places: Vec<GraphicsPlace>,
        mouse_tracking: MouseTracking,
        pane_layout: Vec<PaneRect>,
        pane_views: Vec<PaneView>,
        title: String,
    ) {
        self.last_cursor = Some(cursor_message(&grid));
        self.last_grid = Some(grid);
        self.last_places = if self.kitty_graphics {
            places
        } else {
            Vec::new()
        };
        self.last_mouse_tracking = Some(mouse_tracking);
        self.last_pane_layout = Some(pane_layout);
        self.last_pane_views = Some(pane_views);
        self.last_title = Some(title);
        self.last_copy_active = self.copy_mode.is_some();
    }

    fn apply_swapped_state(
        &mut self,
        places: Vec<GraphicsPlace>,
        mouse_tracking: MouseTracking,
        pane_layout: Vec<PaneRect>,
        pane_views: Vec<PaneView>,
        title: String,
    ) {
        self.last_cursor = Some(cursor_message(&self.scratch_grid));
        self.last_places = if self.kitty_graphics {
            places
        } else {
            Vec::new()
        };
        self.last_mouse_tracking = Some(mouse_tracking);
        self.last_pane_layout = Some(pane_layout);
        self.last_pane_views = Some(pane_views);
        self.last_title = Some(title);
        self.last_copy_active = self.copy_mode.is_some();
        let current = std::mem::replace(
            &mut self.scratch_grid,
            self.last_grid.take().unwrap_or_else(ComposedGrid::empty),
        );
        self.last_grid = Some(current);
    }
}

struct ViewUpdate<'a> {
    kitty_graphics: bool,
    last_grid: Option<&'a ComposedGrid>,
    last_cursor: Option<&'a Cursor>,
    last_places: &'a [GraphicsPlace],
    grid: &'a ComposedGrid,
    removes: Vec<GraphicsRemove>,
    images: Vec<GraphicsImage>,
    places: Vec<GraphicsPlace>,
}

fn build_view_messages(update: &ViewUpdate<'_>) -> Vec<Message> {
    let ViewUpdate {
        kitty_graphics,
        last_grid,
        last_cursor,
        last_places,
        grid,
        removes,
        images,
        places,
    } = update;
    let mut messages = Vec::new();
    let cursor = cursor_message(grid);
    let mut changed_view = false;
    match plan_view(*last_grid, grid) {
        ViewPlan::Full => {
            messages.push(Message::Full(Full {
                cols: grid.cols,
                rows: grid.rows,
                cells: grid.cells.clone(),
            }));
            changed_view = true;
        }
        ViewPlan::Cells(updates) => {
            if !updates.is_empty() {
                messages.push(Message::Cells(Cells { updates }));
                changed_view = true;
            }
        }
    }
    if changed_view || *last_cursor != Some(&cursor) {
        messages.push(Message::Cursor(cursor));
    }
    if *kitty_graphics {
        let old_ids: HashSet<u32> = last_places.iter().map(|p| p.image_id).collect();
        let new_ids: HashSet<u32> = places.iter().map(|p| p.image_id).collect();
        let mut changed_ids: BTreeSet<u32> = BTreeSet::new();
        for id in old_ids.union(&new_ids) {
            let old: Vec<&GraphicsPlace> =
                last_places.iter().filter(|p| p.image_id == *id).collect();
            let new: Vec<&GraphicsPlace> = places.iter().filter(|p| p.image_id == *id).collect();
            if old != new {
                changed_ids.insert(*id);
            }
        }
        let mut removed_ids: HashSet<u32> = HashSet::new();
        for remove in removes.iter().cloned() {
            removed_ids.insert(remove.image_id);
            messages.push(Message::GraphicsRemove(remove));
        }
        for id in &changed_ids {
            if old_ids.contains(id) && !removed_ids.contains(id) {
                messages.push(Message::GraphicsRemove(GraphicsRemove {
                    image_id: *id,
                    placement_id: None,
                    remove_image: false,
                }));
            }
        }
        for image in images.iter().cloned() {
            messages.push(Message::GraphicsImage(image));
        }
        for place in places.iter() {
            if changed_ids.contains(&place.image_id) && !removed_ids.contains(&place.image_id) {
                messages.push(Message::GraphicsPlace(place.clone()));
            }
        }
    }
    messages
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ViewPlan {
    Full,
    Cells(Vec<RowUpdate>),
}

fn plan_view(last: Option<&ComposedGrid>, current: &ComposedGrid) -> ViewPlan {
    let Some(previous) = last else {
        return ViewPlan::Full;
    };
    if previous.cols != current.cols || previous.rows != current.rows {
        return ViewPlan::Full;
    }
    let mut updates = Vec::new();
    for row in 0..current.rows {
        let mut first = None;
        let mut last = 0u16;
        for col in 0..current.cols {
            if previous.cell(row, col) != current.cell(row, col) {
                first.get_or_insert(col);
                last = col;
            }
        }
        if let Some(start) = first {
            while last + 1 < current.cols
                && current.cell(row, last).is_some_and(|cell| cell.width > 1)
            {
                last += 1;
            }
            let mut start = start;
            if start > 0 && current.cell(row, start).is_some_and(|cell| cell.width == 0) {
                start -= 1;
            }
            let cells: Vec<Cell> = (start..=last)
                .map(|col| current.cell(row, col).cloned().unwrap_or_else(blank_cell))
                .collect();
            updates.push(RowUpdate {
                row,
                col: start,
                cells,
            });
        }
    }
    ViewPlan::Cells(updates)
}

fn blank_cell() -> Cell {
    Cell::blank(sodium_proto::Color::Default, sodium_proto::Color::Default)
}

fn cursor_message(grid: &ComposedGrid) -> Cursor {
    let (visible, row, col, shape) = match grid.cursor {
        Some(ComposedCursor { row, col, shape }) => (true, row, col, shape),
        None => (false, 0, 0, sodium_proto::CursorShape::Block),
    };
    Cursor {
        visible,
        row,
        col,
        shape,
    }
}

type ComposedForClient = (
    Vec<GraphicsRemove>,
    Vec<GraphicsImage>,
    Vec<GraphicsPlace>,
    MouseTracking,
    Vec<PaneRect>,
    Vec<PaneView>,
    u64,
    String,
);

struct ComposeRequest<'a> {
    kitty_graphics: bool,
    image_sent: &'a mut HashMap<u32, u64>,
    scroll_top: Option<usize>,
    removes_seq: u64,
    copy: Option<&'a CopyMode>,
    out: &'a mut ComposedGrid,
}

fn compose_for_client(
    session: &mut Session,
    tab: usize,
    request: ComposeRequest<'_>,
) -> Result<ComposedForClient, SessionError> {
    let ComposeRequest {
        kitty_graphics,
        image_sent,
        scroll_top,
        removes_seq,
        copy,
        out,
    } = request;
    session.with_tab(tab, |session| {
        session.compose_at_scroll_into(scroll_top, out)?;
        if let Some(copy) = copy
            && copy.pane_id == session.active_pane_id()
            && let Some(pane) = session.focused_pane_rect()
        {
            copy.overlay(out, pane, session.copy_mode_occluder());
        }
        let (removes, next_removes_seq) = session.graphics_removes_since(removes_seq);
        for remove in &removes {
            if remove.remove_image {
                image_sent.remove(&remove.image_id);
            }
        }
        let images = if kitty_graphics {
            session.graphics_mut().pending_image_frames(image_sent)
        } else {
            Vec::new()
        };
        let places = if kitty_graphics {
            session.graphics().placement_messages()
        } else {
            Vec::new()
        };
        let mouse_tracking = session.mouse_tracking();
        let pane_layout = session
            .visible_pane_rects()
            .into_iter()
            .map(|rect| PaneRect {
                row: rect.y,
                col: rect.x,
                rows: rect.height,
                cols: rect.width,
            })
            .collect();
        let pane_views = session.pane_views();
        let title = session.window_title();
        Ok((
            removes,
            images,
            places,
            mouse_tracking,
            pane_layout,
            pane_views,
            next_removes_seq,
            title,
        ))
    })
}

fn session_error_to_proto(error: &SessionError) -> (u16, String) {
    let message = error.to_string();
    let code = match error {
        SessionError::NoShell => error_code::SHELL_UNAVAILABLE,
        SessionError::Backend(_) => error_code::DAEMON_IO,
        SessionError::NotFound(_) => error_code::SESSION_ENDED,
        SessionError::InvalidName(_)
        | SessionError::Duplicate(_)
        | SessionError::Limit(_)
        | SessionError::Layout(_)
        | SessionError::PaneNotFound { .. }
        | SessionError::TabNotFound { .. }
        | SessionError::InvalidTabTitle(_) => error_code::INVALID_MESSAGE,
    };
    (code, message)
}

fn control_error_response(id: u32, error: ControlError) -> ControlResult {
    ControlResult {
        id,
        ok: false,
        value: ControlValue::None,
        error: Some(error.message()),
    }
}

fn control_session_name(action: &sodium_proto::ControlAction) -> Option<&str> {
    use sodium_proto::ControlAction as A;
    match action {
        A::SessionNew { name } => Some(name),
        A::SessionKill { name } => Some(name),
        A::SessionList => None,
        A::TabList { session }
        | A::TabNew { session }
        | A::TabSelect { session, .. }
        | A::TabClose { session, .. }
        | A::PaneList { session }
        | A::PaneNew { session }
        | A::PaneNewFloating { session }
        | A::PaneZoom { session, .. }
        | A::PaneResize { session, .. }
        | A::PaneSwap { session, .. }
        | A::PaneSelect { session, .. }
        | A::PaneClose { session, .. }
        | A::PaneInput { session, .. }
        | A::PaneKey { session, .. }
        | A::PaneCapture { session, .. } => Some(session),
        A::SessionRename { name, .. } => Some(name),
        A::TabRename { session, .. } | A::Command { session, .. } => Some(session),
    }
}

fn control_is_mutation(action: &sodium_proto::ControlAction) -> bool {
    use sodium_proto::ControlAction as A;
    !matches!(
        action,
        A::SessionList | A::TabList { .. } | A::PaneList { .. } | A::PaneCapture { .. }
    )
}

enum ParseFrame {
    NeedMore,
    Message(Message),
    Bad(ProtoError),
}

fn parse_frame(buffer: &mut Vec<u8>) -> ParseFrame {
    if buffer.len() < 4 {
        return ParseFrame::NeedMore;
    }
    let len = u32::from_be_bytes([buffer[0], buffer[1], buffer[2], buffer[3]]) as usize;
    if len > MAX_FRAME_LEN {
        return ParseFrame::Bad(ProtoError::Oversized);
    }
    if len == 0 {
        return ParseFrame::Bad(ProtoError::InvalidPayload("empty frame body".into()));
    }
    let total = 4 + len;
    if buffer.len() < total {
        return ParseFrame::NeedMore;
    }
    let frame: Vec<u8> = buffer[..total].to_vec();
    buffer.drain(..total);
    match decode_frame(&frame) {
        Ok(message) => ParseFrame::Message(message),
        Err(error) => ParseFrame::Bad(error),
    }
}

enum ReadError {
    Io(io::Error),
    Proto(ProtoError),
}

async fn read_message_blocking(
    read_half: &mut ReadHalf<Stream>,
    buffer: &mut Vec<u8>,
) -> Result<Option<Message>, ReadError> {
    loop {
        match parse_frame(buffer) {
            ParseFrame::NeedMore => {}
            ParseFrame::Message(message) => return Ok(Some(message)),
            ParseFrame::Bad(error) => return Err(ReadError::Proto(error)),
        }
        let mut temp = [0u8; 8192];
        let count = read_half.read(&mut temp).await.map_err(ReadError::Io)?;
        if count == 0 {
            if buffer.is_empty() {
                return Ok(None);
            }
            return Err(ReadError::Proto(ProtoError::Truncated));
        }
        buffer.extend_from_slice(&temp[..count]);
    }
}

async fn write_message(writer: &mut WriteHalf<Stream>, message: &Message) -> io::Result<()> {
    writer.write_all(&encode_frame(message)).await?;
    writer.flush().await
}

async fn send_error(writer: &mut WriteHalf<Stream>, code: u16, message: &str) {
    let _ = write_message(writer, &Message::Error(Error::new(code, message))).await;
}

async fn handle_connection(stream: Stream, shared: Shared) -> io::Result<()> {
    let (mut read_half, mut write_half) = tokio::io::split(stream);
    let mut buffer = Vec::new();
    let first = match read_message_blocking(&mut read_half, &mut buffer).await {
        Ok(Some(message)) => message,
        Ok(None) => return Ok(()),
        Err(ReadError::Proto(error)) => {
            send_error(
                &mut write_half,
                error_code::INVALID_MESSAGE,
                &error.to_string(),
            )
            .await;
            return Ok(());
        }
        Err(ReadError::Io(error)) => return Err(error),
    };
    match first {
        Message::Hello(hello) => handle_attach(read_half, write_half, buffer, hello, shared).await,
        Message::ControlHello { version } => {
            handle_control(read_half, write_half, buffer, version, shared).await
        }
        _ => {
            send_error(
                &mut write_half,
                error_code::INVALID_MESSAGE,
                "expected Hello or ControlHello",
            )
            .await;
            Ok(())
        }
    }
}

async fn handle_attach(
    mut read_half: ReadHalf<Stream>,
    write_half: WriteHalf<Stream>,
    mut buffer: Vec<u8>,
    hello: Hello,
    shared: Shared,
) -> io::Result<()> {
    let writer: SharedWriter = Arc::new(Mutex::new(write_half));
    if hello.version != PROTOCOL_VERSION {
        let wake = ClientWake::new(writer);
        let _ = wake
            .write_messages(&[Message::Error(Error::new(
                error_code::BAD_HANDSHAKE,
                format!("unsupported protocol version {}", hello.version),
            ))])
            .await;
        return Ok(());
    }
    let tabs_position = match hello.tabs_position {
        tabs_position::TOP => TabsPosition::Top,
        tabs_position::BOTTOM => TabsPosition::Bottom,
        _ => {
            let wake = ClientWake::new(writer);
            let _ = wake
                .write_messages(&[Message::Error(Error::new(
                    error_code::INVALID_MESSAGE,
                    "invalid tabs position",
                ))])
                .await;
            return Ok(());
        }
    };
    if hello.cols == 0 || hello.rows == 0 {
        let wake = ClientWake::new(writer);
        let _ = wake
            .write_messages(&[Message::Error(Error::new(
                error_code::INVALID_MESSAGE,
                "terminal dimensions must be non-zero",
            ))])
            .await;
        return Ok(());
    }
    if u32::from(hello.cols) * u32::from(hello.rows) > MAX_GRID_CELLS {
        let wake = ClientWake::new(writer);
        let _ = wake
            .write_messages(&[Message::Error(Error::new(
                error_code::INVALID_MESSAGE,
                "terminal dimensions are too large",
            ))])
            .await;
        return Ok(());
    }

    let wake = Arc::new(ClientWake::new(writer));
    let viewer_size = ViewerSize {
        cols: hello.cols,
        rows: hello.rows,
        cell_metrics: hello.cell_metrics,
        viewport: hello.viewport,
    };
    let mut image_sent = HashMap::new();
    let initial = {
        let mut manager = shared.sessions.manager().lock().await;
        let attached = manager.attach(&hello.session, hello.cols, hello.rows);
        match attached {
            Ok(info) => {
                let initial_tab = manager
                    .session(&hello.session)
                    .map_or(0, Session::active_tab_index);
                let mut grid = ComposedGrid::empty();
                let prepared = {
                    let session = manager
                        .session_mut(&hello.session)
                        .expect("attached session must exist");
                    let removes_seq = session.graphics_removes_latest();
                    session
                        .resize_client_metrics(
                            hello.cols,
                            hello.rows,
                            hello.cell_metrics,
                            hello.viewport,
                        )
                        .and_then(|_| session.set_tabs_position(tabs_position))
                        .and_then(|_| {
                            session.refresh_status();
                            compose_for_client(
                                session,
                                initial_tab,
                                ComposeRequest {
                                    kitty_graphics: hello.kitty_graphics,
                                    image_sent: &mut image_sent,
                                    scroll_top: None,
                                    removes_seq,
                                    copy: None,
                                    out: &mut grid,
                                },
                            )
                        })
                };
                match prepared {
                    Ok((
                        removes,
                        images,
                        places,
                        mouse_tracking,
                        pane_layout,
                        pane_views,
                        removes_seq,
                        title,
                    )) => {
                        let view_epoch = manager
                            .session(&hello.session)
                            .map_or(0, Session::view_epoch);
                        let viewer_id = shared.register_attached(
                            hello.session.clone(),
                            wake.clone(),
                            viewer_size,
                            initial_tab,
                            removes_seq,
                        );
                        shared.notify_session(&hello.session);
                        shared.had_session.store(true, Ordering::SeqCst);
                        Ok((
                            info.created,
                            viewer_id,
                            removes_seq,
                            grid,
                            removes,
                            images,
                            places,
                            mouse_tracking,
                            pane_layout,
                            pane_views,
                            title,
                            view_epoch,
                        ))
                    }
                    Err(error) => {
                        if info.created {
                            let _ = manager.close_session(&hello.session);
                        } else {
                            let _ = manager.detach(&hello.session);
                        }
                        Err(error)
                    }
                }
            }
            Err(error) => Err(error),
        }
    };
    let (
        created,
        viewer_id,
        removes_seq,
        grid,
        removes,
        images,
        places,
        mouse_tracking,
        pane_layout,
        pane_views,
        window_title,
        view_epoch,
    ) = match initial {
        Ok(value) => value,
        Err(error) => {
            let (code, message) = session_error_to_proto(&error);
            let _ = wake
                .write_messages(&[Message::Error(Error::new(code, message))])
                .await;
            return Ok(());
        }
    };
    let upload = shared
        .upload
        .lock()
        .map(|config| config.clone())
        .unwrap_or_else(|poisoned| poisoned.into_inner().clone());
    let mut state = ClientState {
        name: hello.session.clone(),
        wake: wake.clone(),
        viewer_id,
        size: viewer_size,
        kitty_graphics: hello.kitty_graphics,
        image_sent,
        removes_seq,
        scroll_top: None,
        copy_mode: None,
        view_epoch,
        last_grid: None,
        last_cursor: None,
        last_places: Vec::new(),
        last_mouse_tracking: None,
        last_pane_layout: None,
        last_pane_views: None,
        last_title: None,
        last_copy_active: false,
        scratch_grid: ComposedGrid::empty(),
        uploads: UploadSink::new(&upload),
    };
    let mut messages = vec![Message::HelloOk(HelloOk {
        tab_bar_rows: 1,
        warning: None,
    })];
    messages.extend(state.build_messages(
        &grid,
        removes,
        images,
        places.clone(),
        mouse_tracking,
        ClientChrome {
            title: &window_title,
            panes: &pane_layout,
            views: &pane_views,
        },
    ));
    if !wake.write_messages(&messages).await.unwrap_or(false) {
        cleanup_attached(&state.name, state.viewer_id, &shared).await;
        return Ok(());
    }
    state.apply_state(
        grid,
        places,
        mouse_tracking,
        pane_layout,
        pane_views,
        window_title,
    );
    let _ = created;

    let mut temp = [0u8; 8192];
    let mut exit = false;
    while !exit {
        loop {
            match parse_frame(&mut buffer) {
                ParseFrame::NeedMore => break,
                ParseFrame::Bad(error) => {
                    let _ = wake
                        .write_messages(&[Message::Error(Error::new(
                            error_code::INVALID_MESSAGE,
                            error.to_string(),
                        ))])
                        .await;
                    exit = true;
                    break;
                }
                ParseFrame::Message(message) => {
                    match process_attached(&mut state, &shared, message).await {
                        AttachedAction::Continue => {}
                        AttachedAction::Error(code, message)
                            if matches!(
                                code,
                                error_code::SESSION_ENDED | error_code::BAD_HANDSHAKE
                            ) =>
                        {
                            let _ = wake
                                .write_messages(&[Message::Error(Error::new(code, message))])
                                .await;
                            exit = true;
                            break;
                        }
                        AttachedAction::Error(_code, message) => {
                            // Recoverable client actions (layout limits, floating-pane
                            // restrictions, dead-pane I/O) show a status-row notice instead
                            // of closing the viewer; only session loss ends the attachment.
                            let _ = wake
                                .write_messages(&[Message::CommandResult {
                                    ok: false,
                                    message,
                                    detach: false,
                                }])
                                .await;
                        }
                        AttachedAction::Close => {
                            exit = true;
                            break;
                        }
                    }
                }
            }
        }
        if exit || wake.stopped.load(Ordering::SeqCst) {
            break;
        }
        tokio::select! {
            read = read_half.read(&mut temp) => {
                match read {
                    Ok(0) => break,
                    Ok(count) => buffer.extend_from_slice(&temp[..count]),
                    Err(_) => break,
                }
            }
            _ = wake.notify.notified() => {
                if wake.stopped.load(Ordering::SeqCst) {
                    break;
                }
                if wake.dirty.swap(false, Ordering::SeqCst) {
                    if wake.stopped.load(Ordering::SeqCst) {
                        break;
                    }
                    if !refresh_attached(&mut state, &shared).await {
                        break;
                    }
                }
            }
        }
    }
    let cleanup_name = {
        let live = state.wake.session_name();
        if live.is_empty() {
            state.name.clone()
        } else {
            live
        }
    };
    cleanup_attached(&cleanup_name, state.viewer_id, &shared).await;
    if wake.stopped.load(Ordering::SeqCst) {
        shared.maybe_shutdown().await;
    }
    Ok(())
}

async fn cleanup_attached(name: &str, viewer_id: u64, shared: &Shared) {
    remove_viewer(name, viewer_id, shared).await;
}

async fn remove_viewer(name: &str, viewer_id: u64, shared: &Shared) {
    let Some(leaving) = shared.unregister_attached(name, viewer_id) else {
        return;
    };
    {
        let mut manager = shared.sessions.manager().lock().await;
        if let Some(session) = manager.session_mut(name)
            && leaving.was_active
            && let Some(size) = leaving.fallback
        {
            let _ = session.resize_client_metrics(
                size.cols,
                size.rows,
                size.cell_metrics,
                size.viewport,
            );
        }
        let _ = manager.detach(name);
    }
    if leaving.was_active && leaving.fallback.is_some() {
        for wake in leaving.wakes {
            wake.wake();
        }
    }
    shared.pump_notify.notify_one();
}

fn counts_as_activity(message: &Message) -> bool {
    match message {
        Message::Input { .. }
        | Message::Key { .. }
        | Message::Paste { .. }
        | Message::PastePaths { .. }
        | Message::Mouse(_)
        | Message::FocusPane { .. }
        | Message::CommandLine { .. } => true,
        Message::Command(
            Command::ScrollUp | Command::ScrollDown | Command::ScrollTop | Command::ScrollBottom,
        ) => false,
        Message::Command(_) => true,
        _ => false,
    }
}

fn scroll_viewer_by(state: &mut ClientState, scrollback_rows: usize, delta_lines: i64) {
    let current_top = state
        .scroll_top
        .unwrap_or(scrollback_rows)
        .min(scrollback_rows);
    let next_top = (current_top as i64 - delta_lines).clamp(0, scrollback_rows as i64) as usize;
    state.scroll_top = (next_top < scrollback_rows).then_some(next_top);
}

fn scroll_viewer_to(state: &mut ClientState, scrollback_rows: usize, top: usize) {
    let top = top.min(scrollback_rows);
    state.scroll_top = (top < scrollback_rows).then_some(top);
}

fn apply_viewer_size(session: &mut Session, size: ViewerSize) -> Result<(), SessionError> {
    if session.client_geometry() == (size.cols, size.rows, size.cell_metrics, size.viewport) {
        return Ok(());
    }
    session.resize_client_metrics(size.cols, size.rows, size.cell_metrics, size.viewport)
}

async fn resize_to_viewer(
    shared: &Shared,
    name: &str,
    size: ViewerSize,
) -> Result<(), SessionError> {
    let mut manager = shared.sessions.manager().lock().await;
    match manager.session_mut(name) {
        Some(session) => apply_viewer_size(session, size),
        None => Ok(()),
    }
}

async fn refresh_attached(state: &mut ClientState, shared: &Shared) -> bool {
    let live_name = state.wake.session_name();
    if !live_name.is_empty() {
        state.name = live_name;
    }
    let tab = shared.viewer_tab(&state.name, state.viewer_id).unwrap_or(0);
    let composed = {
        let mut manager = shared.sessions.manager().lock().await;
        let Some(session) = manager.session_mut(&state.name) else {
            return false;
        };
        let epoch = session.view_epoch();
        if state.view_epoch != epoch {
            state.scroll_top = None;
            state.copy_mode = None;
            state.view_epoch = epoch;
        }
        if state
            .last_grid
            .as_ref()
            .is_some_and(|grid| (grid.cols, grid.rows) != session.grid_size())
        {
            state.scroll_top = None;
            state.copy_mode = None;
        }
        if let Some(copy) = state.copy_mode.as_ref() {
            state.scroll_top = Some(copy.view_top);
        }
        let scroll_top = state.scroll_top;
        let result = compose_for_client(
            session,
            tab,
            ComposeRequest {
                kitty_graphics: state.kitty_graphics,
                image_sent: &mut state.image_sent,
                scroll_top,
                removes_seq: state.removes_seq,
                copy: state.copy_mode.as_ref(),
                out: &mut state.scratch_grid,
            },
        );
        match result {
            Ok((
                removes,
                images,
                places,
                mouse_tracking,
                pane_layout,
                pane_views,
                next_seq,
                title,
            )) => {
                let min_seq = shared.advance_removes_seq(&state.name, state.viewer_id, next_seq);
                session.prune_graphics_removes(min_seq);
                (
                    removes,
                    images,
                    places,
                    mouse_tracking,
                    pane_layout,
                    pane_views,
                    next_seq,
                    title,
                )
            }
            Err(_) => return false,
        }
    };
    let (removes, images, places, mouse_tracking, pane_layout, pane_views, next_seq, title) =
        composed;
    let messages = state.build_messages(
        &state.scratch_grid,
        removes,
        images,
        places.clone(),
        mouse_tracking,
        ClientChrome {
            title: &title,
            panes: &pane_layout,
            views: &pane_views,
        },
    );
    match state.wake.write_messages(&messages).await {
        Ok(true) => {
            state.apply_swapped_state(places, mouse_tracking, pane_layout, pane_views, title);
            state.removes_seq = next_seq;
            sync_copy_pause(state, shared);
            true
        }
        Ok(false) | Err(_) => false,
    }
}

enum AttachedAction {
    Continue,
    Close,
    Error(u16, String),
}

async fn process_attached(
    state: &mut ClientState,
    shared: &Shared,
    message: Message,
) -> AttachedAction {
    let action = process_attached_message(state, shared, message).await;
    sync_copy_pause(state, shared);
    action
}

fn sync_copy_pause(state: &ClientState, shared: &Shared) {
    let pane_id = state.copy_mode.as_ref().map_or(0, |copy| copy.pane_id);
    shared.set_viewer_copy_pane(&state.name, state.viewer_id, pane_id);
}

fn viewer_tab(shared: &Shared, state: &ClientState) -> usize {
    shared.viewer_tab(&state.name, state.viewer_id).unwrap_or(0)
}

fn move_viewer_to_tab(shared: &Shared, state: &mut ClientState, tab: usize) {
    shared.set_viewer_tab(&state.name, state.viewer_id, tab);
    state.scroll_top = None;
    state.copy_mode = None;
    state.wake.wake();
}

async fn process_attached_message(
    state: &mut ClientState,
    shared: &Shared,
    message: Message,
) -> AttachedAction {
    let live_name = state.wake.session_name();
    if !live_name.is_empty() {
        state.name = live_name;
    }
    let tab = viewer_tab(shared, state);
    if state.copy_mode.is_some()
        && !matches!(
            &message,
            Message::CopyModeAction(_) | Message::CopyModeSearch { .. }
        )
    {
        state.copy_mode = None;
        state.scroll_top = None;
        state.wake.wake();
    }
    if counts_as_activity(&message) {
        shared.touch_viewer(&state.name, state.viewer_id);
        if let Err(error) = resize_to_viewer(shared, &state.name, state.size).await {
            let (code, message) = session_error_to_proto(&error);
            return AttachedAction::Error(code, message);
        }
    }
    if matches!(
        &message,
        Message::Input { .. }
            | Message::Key { .. }
            | Message::Paste { .. }
            | Message::PastePaths { .. }
            | Message::Mouse(_)
            | Message::FocusPane { .. }
    ) {
        state.scroll_top = None;
    }
    match message {
        Message::Input { bytes } => {
            let result = {
                let mut manager = shared.sessions.manager().lock().await;
                match manager.session_mut(&state.name) {
                    Some(session) => session.write_input_for_tab(tab, &bytes).await,
                    None => {
                        return AttachedAction::Error(
                            error_code::SESSION_ENDED,
                            "session ended".to_string(),
                        );
                    }
                }
            };
            match result {
                Ok(()) => {
                    shared.notify_session(&state.name);
                    AttachedAction::Continue
                }
                Err(error) => {
                    let (code, message) = session_error_to_proto(&error);
                    AttachedAction::Error(code, message)
                }
            }
        }
        Message::Key { mods, key } => {
            let result = {
                let mut manager = shared.sessions.manager().lock().await;
                match manager.session_mut(&state.name) {
                    Some(session) => session.key_input_for_tab(tab, mods, key).await,
                    None => {
                        return AttachedAction::Error(
                            error_code::SESSION_ENDED,
                            "session ended".to_string(),
                        );
                    }
                }
            };
            match result {
                Ok(()) => {
                    shared.notify_session(&state.name);
                    AttachedAction::Continue
                }
                Err(error) => {
                    let (code, message) = session_error_to_proto(&error);
                    AttachedAction::Error(code, message)
                }
            }
        }
        Message::Command(command) => handle_command(state, shared, command).await,
        Message::CommandLine { line } => handle_command_line(state, shared, &line).await,
        Message::CopyModeAction(action) => handle_copy_mode_action(state, shared, action).await,
        Message::CopyModeSearch { query } => handle_copy_mode_search(state, shared, &query).await,
        Message::CopySelection {
            first_line,
            first_col,
            last_line,
            last_col,
        } => {
            let result = {
                let mut manager = shared.sessions.manager().lock().await;
                let Some(session) = manager.session_mut(&state.name) else {
                    return AttachedAction::Error(
                        error_code::SESSION_ENDED,
                        "session ended".to_string(),
                    );
                };
                session.with_tab(tab, |session| {
                    session.selection_text(
                        first_line as usize,
                        usize::from(first_col),
                        last_line as usize,
                        usize::from(last_col),
                    )
                })
            };
            match result {
                Ok(text) => {
                    if matches!(
                        state.wake.write_messages(&[Message::Yanked { text }]).await,
                        Ok(true)
                    ) {
                        AttachedAction::Continue
                    } else {
                        AttachedAction::Close
                    }
                }
                Err(error) => {
                    let (code, message) = session_error_to_proto(&error);
                    AttachedAction::Error(code, message)
                }
            }
        }
        Message::Resize(resize) => {
            if resize.cols == 0
                || resize.rows == 0
                || u32::from(resize.cols) * u32::from(resize.rows) > MAX_GRID_CELLS
            {
                return AttachedAction::Error(
                    error_code::INVALID_MESSAGE,
                    "invalid terminal dimensions".to_string(),
                );
            }
            let size = ViewerSize {
                cols: resize.cols,
                rows: resize.rows,
                cell_metrics: resize.cell_metrics,
                viewport: resize.viewport,
            };
            state.size = size;
            if !shared.update_viewer_size(&state.name, state.viewer_id, size) {
                return AttachedAction::Continue;
            }
            let result = {
                let mut manager = shared.sessions.manager().lock().await;
                manager
                    .session_mut(&state.name)
                    .ok_or_else(|| SessionError::NotFound(state.name.clone()))
                    .and_then(|session| {
                        session.resize_client_metrics(
                            size.cols,
                            size.rows,
                            size.cell_metrics,
                            size.viewport,
                        )
                    })
            };
            match result {
                Ok(()) => {
                    shared.notify_session(&state.name);
                    AttachedAction::Continue
                }
                Err(error) => {
                    let (code, message) = session_error_to_proto(&error);
                    shared.notify_session(&state.name);
                    AttachedAction::Error(code, message)
                }
            }
        }
        Message::TabsPosition { position } => {
            let position = match position {
                tabs_position::TOP => TabsPosition::Top,
                tabs_position::BOTTOM => TabsPosition::Bottom,
                _ => {
                    return AttachedAction::Error(
                        error_code::INVALID_MESSAGE,
                        "invalid tabs position".to_string(),
                    );
                }
            };
            let result = {
                let mut manager = shared.sessions.manager().lock().await;
                manager
                    .session_mut(&state.name)
                    .ok_or_else(|| SessionError::NotFound(state.name.clone()))
                    .and_then(|session| session.set_tabs_position(position))
            };
            match result {
                Ok(()) => {
                    shared.notify_session(&state.name);
                    AttachedAction::Continue
                }
                Err(error) => {
                    let (code, message) = session_error_to_proto(&error);
                    AttachedAction::Error(code, message)
                }
            }
        }
        Message::Scroll { delta_lines } => {
            let result = {
                let mut manager = shared.sessions.manager().lock().await;
                let Some(session) = manager.session_mut(&state.name) else {
                    return AttachedAction::Error(
                        error_code::SESSION_ENDED,
                        "session ended".to_string(),
                    );
                };
                session.with_tab(tab, |session| {
                    session
                        .active_pane_mut()
                        .terminal_mut()
                        .scroll_metrics()
                        .map(|(scrollback_rows, _)| scrollback_rows)
                        .map_err(|error| SessionError::Backend(error.to_string()))
                })
            };
            match result {
                Ok(scrollback_rows) => {
                    scroll_viewer_by(state, scrollback_rows, i64::from(delta_lines));
                    state.wake.wake();
                    AttachedAction::Continue
                }
                Err(error) => {
                    let (code, message) = session_error_to_proto(&error);
                    AttachedAction::Error(code, message)
                }
            }
        }
        Message::Paste { text } => {
            let result = {
                let mut manager = shared.sessions.manager().lock().await;
                match manager.session_mut(&state.name) {
                    Some(session) => session.paste_text_for_tab(tab, &text).await,
                    None => {
                        return AttachedAction::Error(
                            error_code::SESSION_ENDED,
                            "session ended".to_string(),
                        );
                    }
                }
            };
            match result {
                Ok(()) => {
                    shared.notify_session(&state.name);
                    AttachedAction::Continue
                }
                Err(error) => {
                    let (code, message) = session_error_to_proto(&error);
                    AttachedAction::Error(code, message)
                }
            }
        }
        Message::PastePaths { paths } => {
            let result = {
                let mut manager = shared.sessions.manager().lock().await;
                match manager.session_mut(&state.name) {
                    Some(session) => session.paste_paths_for_tab(tab, &paths).await,
                    None => {
                        return AttachedAction::Error(
                            error_code::SESSION_ENDED,
                            "session ended".to_string(),
                        );
                    }
                }
            };
            match result {
                Ok(()) => {
                    shared.notify_session(&state.name);
                    AttachedAction::Continue
                }
                Err(error) => {
                    let (code, message) = session_error_to_proto(&error);
                    AttachedAction::Error(code, message)
                }
            }
        }
        Message::FocusPane { row, col } => {
            let result = {
                let mut manager = shared.sessions.manager().lock().await;
                match manager.session_mut(&state.name) {
                    Some(session) => session.click_grid_at_for_viewer(tab, row, col),
                    None => {
                        return AttachedAction::Error(
                            error_code::SESSION_ENDED,
                            "session ended".to_string(),
                        );
                    }
                }
            };
            match result {
                Ok(GridClick::TabSelected(new_tab)) => {
                    move_viewer_to_tab(shared, state, new_tab);
                    shared.notify_session(&state.name);
                    AttachedAction::Continue
                }
                Ok(GridClick::FocusChanged) => {
                    shared.notify_session(&state.name);
                    AttachedAction::Continue
                }
                Ok(GridClick::Unchanged) => AttachedAction::Continue,
                Err(error) => {
                    let (code, message) = session_error_to_proto(&error);
                    AttachedAction::Error(code, message)
                }
            }
        }
        Message::Mouse(event) => {
            let result = {
                let mut manager = shared.sessions.manager().lock().await;
                match manager.session_mut(&state.name) {
                    Some(session) => session.mouse_input_for_tab(tab, event).await,
                    None => {
                        return AttachedAction::Error(
                            error_code::SESSION_ENDED,
                            "session ended".to_string(),
                        );
                    }
                }
            };
            match result {
                Ok(()) => {
                    shared.notify_session(&state.name);
                    AttachedAction::Continue
                }
                Err(error) => {
                    let (code, message) = session_error_to_proto(&error);
                    AttachedAction::Error(code, message)
                }
            }
        }
        Message::MouseTracking(_) => AttachedAction::Error(
            error_code::INVALID_MESSAGE,
            "mouse tracking state is server-owned".to_string(),
        ),
        Message::UploadStart(start) => {
            if let Ok(config) = shared.upload.lock() {
                state.uploads.reconfigure(&config);
            }
            match state
                .uploads
                .start(start.id, &start.name, start.sha256, start.len)
            {
                Ok(()) => AttachedAction::Continue,
                Err(error) => {
                    let result = Message::UploadResult(UploadResult {
                        id: start.id,
                        ok: false,
                        message: upload_failure_message(error),
                    });
                    if matches!(state.wake.write_messages(&[result]).await, Ok(true)) {
                        AttachedAction::Continue
                    } else {
                        AttachedAction::Close
                    }
                }
            }
        }
        Message::UploadChunk { id, bytes } => {
            if bytes.len() > MAX_UPLOAD_CHUNK_LEN {
                return AttachedAction::Error(
                    error_code::INVALID_MESSAGE,
                    "upload chunk too large".to_string(),
                );
            }
            match state.uploads.chunk(id, &bytes) {
                Ok(()) => AttachedAction::Continue,
                Err(error) => {
                    let result = Message::UploadResult(UploadResult {
                        id,
                        ok: false,
                        message: upload_failure_message(error),
                    });
                    if matches!(state.wake.write_messages(&[result]).await, Ok(true)) {
                        AttachedAction::Continue
                    } else {
                        AttachedAction::Close
                    }
                }
            }
        }
        Message::UploadEnd { id } => {
            let finished = match state.uploads.finish(id) {
                Ok(finished) => finished,
                Err(error) => {
                    let result = Message::UploadResult(UploadResult {
                        id,
                        ok: false,
                        message: upload_failure_message(error),
                    });
                    return if matches!(state.wake.write_messages(&[result]).await, Ok(true)) {
                        AttachedAction::Continue
                    } else {
                        AttachedAction::Close
                    };
                }
            };
            let inject = {
                let mut manager = shared.sessions.manager().lock().await;
                match manager.session_mut(&state.name) {
                    Some(session) => {
                        let pane_id = session.with_tab(tab, |session| session.active_pane_id());
                        session.inject_upload_to(pane_id, &finished).await
                    }
                    None => Err(upload::UploadError::Failed("session ended".to_string())),
                }
            };
            let result = match inject {
                Ok(()) => UploadResult {
                    id,
                    ok: true,
                    message: finished.remote_path.to_string_lossy().to_string(),
                },
                Err(error) => UploadResult {
                    id,
                    ok: false,
                    message: upload_failure_message(error),
                },
            };
            if matches!(
                state
                    .wake
                    .write_messages(&[Message::UploadResult(result)])
                    .await,
                Ok(true)
            ) {
                shared.notify_session(&state.name);
                AttachedAction::Continue
            } else {
                AttachedAction::Close
            }
        }
        _ => AttachedAction::Error(
            error_code::INVALID_MESSAGE,
            "unexpected client message".to_string(),
        ),
    }
}

fn upload_failure_message(error: UploadError) -> String {
    error.to_string()
}

const MAX_COPY_SEARCH_CHARS: usize = 512;

async fn handle_copy_mode_search(
    state: &mut ClientState,
    shared: &Shared,
    query: &str,
) -> AttachedAction {
    if state.copy_mode.is_none() || query.is_empty() {
        return AttachedAction::Continue;
    }
    if query.chars().count() > MAX_COPY_SEARCH_CHARS {
        let notice = Message::CommandResult {
            ok: false,
            message: "search query too long".to_string(),
            detach: false,
        };
        if !matches!(state.wake.write_messages(&[notice]).await, Ok(true)) {
            return AttachedAction::Close;
        }
        state.wake.wake();
        return AttachedAction::Continue;
    }
    let Some(mut copy) = state.copy_mode.take() else {
        return AttachedAction::Continue;
    };
    let result = {
        let mut manager = shared.sessions.manager().lock().await;
        let Some(session) = manager.session_mut(&state.name) else {
            return AttachedAction::Error(error_code::SESSION_ENDED, "session ended".to_string());
        };
        session.copy_mode_search(&mut copy, query)
    };
    match result {
        Ok(found) => {
            state.scroll_top = Some(copy.view_top);
            state.copy_mode = Some(copy);
            let message = if found {
                Message::CommandResult {
                    ok: true,
                    message: String::new(),
                    detach: false,
                }
            } else {
                Message::CommandResult {
                    ok: false,
                    message: "pattern not found".to_string(),
                    detach: false,
                }
            };
            if !matches!(state.wake.write_messages(&[message]).await, Ok(true)) {
                return AttachedAction::Close;
            }
            state.wake.wake();
            AttachedAction::Continue
        }
        Err(error) => {
            let (code, message) = session_error_to_proto(&error);
            AttachedAction::Error(code, message)
        }
    }
}

async fn handle_copy_mode_action(
    state: &mut ClientState,
    shared: &Shared,
    action: CopyModeAction,
) -> AttachedAction {
    let Some(mut copy) = state.copy_mode.take() else {
        return AttachedAction::Continue;
    };
    let result: Result<Option<String>, SessionError> = {
        let mut manager = shared.sessions.manager().lock().await;
        let Some(session) = manager.session_mut(&state.name) else {
            return AttachedAction::Error(error_code::SESSION_ENDED, "session ended".to_string());
        };
        let effect = match session.copy_mode_action(&mut copy, action) {
            Ok(effect) => effect,
            Err(error) => {
                let (code, message) = session_error_to_proto(&error);
                return AttachedAction::Error(code, message);
            }
        };
        match effect {
            CopyModeEffect::Stay => {
                state.scroll_top = Some(copy.view_top);
                state.copy_mode = Some(copy);
                Ok(None)
            }
            CopyModeEffect::Exit => {
                state.scroll_top = None;
                Ok(None)
            }
            CopyModeEffect::Yank => {
                state.scroll_top = None;
                session.copy_mode_text(&copy).map(Some)
            }
        }
    };
    match result {
        Ok(Some(text)) => {
            if !matches!(
                state.wake.write_messages(&[Message::Yanked { text }]).await,
                Ok(true)
            ) {
                return AttachedAction::Close;
            }
            state.wake.wake();
        }
        Ok(None) => state.wake.wake(),
        Err(error) => {
            let (code, message) = session_error_to_proto(&error);
            return AttachedAction::Error(code, message);
        }
    }
    AttachedAction::Continue
}

async fn handle_command(
    state: &mut ClientState,
    shared: &Shared,
    command: Command,
) -> AttachedAction {
    let name = state.name.clone();
    let tab = viewer_tab(shared, state);
    match command {
        Command::Detach => {
            remove_viewer(&name, state.viewer_id, shared).await;
            AttachedAction::Close
        }
        Command::NewTab => {
            let result = shared.sessions.manager().lock().await.new_tab(&name);
            match result {
                Ok(info) => {
                    move_viewer_to_tab(shared, state, (info.tab_index - 1) as usize);
                    shared.notify_session(&name);
                    AttachedAction::Continue
                }
                Err(error) => {
                    let (code, message) = session_error_to_proto(&error);
                    AttachedAction::Error(code, message)
                }
            }
        }
        Command::NewPane => {
            let result = {
                let mut manager = shared.sessions.manager().lock().await;
                match manager.session_mut(&name) {
                    Some(session) => session.with_tab(tab, |session| session.new_pane()),
                    None => Err(SessionError::NotFound(name.clone())),
                }
            };
            match result {
                Ok(_) => {
                    shared.notify_session(&name);
                    AttachedAction::Continue
                }
                Err(error) => {
                    let (code, message) = session_error_to_proto(&error);
                    AttachedAction::Error(code, message)
                }
            }
        }
        Command::NewFloatingPane => {
            let result = {
                let mut manager = shared.sessions.manager().lock().await;
                match manager.session_mut(&name) {
                    Some(session) => session.with_tab(tab, |session| session.new_floating_pane()),
                    None => Err(SessionError::NotFound(name.clone())),
                }
            };
            match result {
                Ok(_) => {
                    shared.notify_session(&name);
                    AttachedAction::Continue
                }
                Err(error) => {
                    let (code, message) = session_error_to_proto(&error);
                    AttachedAction::Error(code, message)
                }
            }
        }
        Command::ToggleZoom => {
            let result = {
                let mut manager = shared.sessions.manager().lock().await;
                match manager.session_mut(&name) {
                    Some(session) => {
                        session.with_tab(tab, |session| session.toggle_zoom(None).map(|_| ()))
                    }
                    None => Err(SessionError::NotFound(name.clone())),
                }
            };
            match result {
                Ok(()) => {
                    shared.notify_session(&name);
                    AttachedAction::Continue
                }
                Err(error) => {
                    let (code, message) = session_error_to_proto(&error);
                    AttachedAction::Error(code, message)
                }
            }
        }
        Command::ResizePane { direction, cells } => {
            let result = {
                let mut manager = shared.sessions.manager().lock().await;
                match manager.session_mut(&name) {
                    Some(session) => session.with_tab(tab, |session| {
                        session.resize_pane(None, direction, cells).map(|_| ())
                    }),
                    None => Err(SessionError::NotFound(name.clone())),
                }
            };
            match result {
                Ok(()) => {
                    shared.notify_session(&name);
                    AttachedAction::Continue
                }
                Err(error) => {
                    let (code, message) = session_error_to_proto(&error);
                    AttachedAction::Error(code, message)
                }
            }
        }
        Command::SwapPane { direction } => {
            let result = {
                let mut manager = shared.sessions.manager().lock().await;
                match manager.session_mut(&name) {
                    Some(session) => session.with_tab(tab, |session| {
                        session.swap_pane(None, direction).map(|_| ())
                    }),
                    None => Err(SessionError::NotFound(name.clone())),
                }
            };
            match result {
                Ok(()) => {
                    shared.notify_session(&name);
                    AttachedAction::Continue
                }
                Err(error) => {
                    let (code, message) = session_error_to_proto(&error);
                    AttachedAction::Error(code, message)
                }
            }
        }
        Command::SelectTab(index) => {
            let result = {
                let mut manager = shared.sessions.manager().lock().await;
                match manager.session_mut(&name) {
                    Some(session) => session.activate_viewer_tab(index).map(|_| ()),
                    None => Err(SessionError::NotFound(name.clone())),
                }
            };
            match result {
                Ok(()) => {
                    move_viewer_to_tab(shared, state, (index - 1) as usize);
                    AttachedAction::Continue
                }
                Err(error) => {
                    let (code, message) = session_error_to_proto(&error);
                    AttachedAction::Error(code, message)
                }
            }
        }
        Command::NextTab | Command::PrevTab => {
            let result = {
                let mut manager = shared.sessions.manager().lock().await;
                match manager.session_mut(&name) {
                    Some(session) => {
                        let count = session.tab_count() as u16;
                        let active = tab as u16 + 1;
                        let target = match command {
                            Command::NextTab => {
                                if active >= count {
                                    1
                                } else {
                                    active + 1
                                }
                            }
                            Command::PrevTab => {
                                if active <= 1 {
                                    count
                                } else {
                                    active - 1
                                }
                            }
                            _ => active,
                        };
                        session.activate_viewer_tab(target).map(|_| target)
                    }
                    None => Err(SessionError::NotFound(name.clone())),
                }
            };
            match result {
                Ok(target) => {
                    move_viewer_to_tab(shared, state, (target - 1) as usize);
                    AttachedAction::Continue
                }
                Err(error) => {
                    let (code, message) = session_error_to_proto(&error);
                    AttachedAction::Error(code, message)
                }
            }
        }
        Command::NextPane
        | Command::FocusPaneLeft
        | Command::FocusPaneRight
        | Command::FocusPaneUp
        | Command::FocusPaneDown => {
            let result = {
                let mut manager = shared.sessions.manager().lock().await;
                match manager.session_mut(&name) {
                    Some(session) => session.with_tab(tab, |session| match command {
                        Command::NextPane => session.next_pane().map(|_| ()),
                        Command::FocusPaneLeft => {
                            session.focus_pane_direction(FocusDirection::Left);
                            Ok(())
                        }
                        Command::FocusPaneRight => {
                            session.focus_pane_direction(FocusDirection::Right);
                            Ok(())
                        }
                        Command::FocusPaneUp => {
                            session.focus_pane_direction(FocusDirection::Up);
                            Ok(())
                        }
                        Command::FocusPaneDown => {
                            session.focus_pane_direction(FocusDirection::Down);
                            Ok(())
                        }
                        _ => Ok(()),
                    }),
                    None => Err(SessionError::NotFound(name.clone())),
                }
            };
            match result {
                Ok(()) => {
                    shared.notify_session(&name);
                    AttachedAction::Continue
                }
                Err(error) => {
                    let (code, message) = session_error_to_proto(&error);
                    AttachedAction::Error(code, message)
                }
            }
        }
        Command::CloseTab => {
            let (result, closed) = {
                let mut manager = shared.sessions.manager().lock().await;
                match manager.close_tab(&name, (tab + 1) as u16) {
                    Ok(outcome) => {
                        let closed = (outcome == CloseOutcome::TabClosed).then(|| {
                            let count = manager
                                .session(&name)
                                .map_or(0, |session| session.tab_count());
                            (tab, count)
                        });
                        (Ok(outcome), closed)
                    }
                    Err(error) => (Err(error), None),
                }
            };
            finish_close(state, shared, result, closed).await
        }
        Command::ClosePane => {
            let (result, closed) = {
                let mut manager = shared.sessions.manager().lock().await;
                let pane_id = match manager.session_mut(&name) {
                    Some(session) => Ok(session.with_tab(tab, |session| session.active_pane_id())),
                    None => Err(SessionError::NotFound(name.clone())),
                };
                match pane_id.and_then(|pane_id| manager.close_pane(&name, pane_id)) {
                    Ok(outcome) => {
                        let closed = (outcome == CloseOutcome::TabClosed).then(|| {
                            let count = manager
                                .session(&name)
                                .map_or(0, |session| session.tab_count());
                            (tab, count)
                        });
                        (Ok(outcome), closed)
                    }
                    Err(error) => (Err(error), None),
                }
            };
            finish_close(state, shared, result, closed).await
        }
        Command::CopyMode => {
            let result = {
                let mut manager = shared.sessions.manager().lock().await;
                match manager.session_mut(&name) {
                    Some(session) => session.with_tab(tab, |session| {
                        match session.start_copy_mode(state.scroll_top) {
                            Ok(copy) => Ok((copy, session.view_epoch())),
                            Err(error) => Err(error),
                        }
                    }),
                    None => Err(SessionError::NotFound(name.clone())),
                }
            };
            match result {
                Ok((copy, view_epoch)) => {
                    state.scroll_top = Some(copy.view_top);
                    state.copy_mode = Some(copy);
                    state.view_epoch = view_epoch;
                    state.wake.wake();
                    AttachedAction::Continue
                }
                Err(error) => {
                    let (code, message) = session_error_to_proto(&error);
                    AttachedAction::Error(code, message)
                }
            }
        }
        Command::ScrollUp | Command::ScrollDown | Command::ScrollTop | Command::ScrollBottom => {
            let result: Result<(u16, usize), SessionError> = {
                let mut manager = shared.sessions.manager().lock().await;
                match manager.session_mut(&name) {
                    Some(session) => session.with_tab(tab, |session| {
                        let pane = session.active_pane_mut();
                        let rows = pane.terminal().rows();
                        pane.terminal_mut()
                            .scroll_metrics()
                            .map(|(scrollback_rows, _)| (rows, scrollback_rows))
                            .map_err(|error| SessionError::Backend(error.to_string()))
                    }),
                    None => Err(SessionError::NotFound(name.clone())),
                }
            };
            match result {
                Ok((rows, scrollback_rows)) => {
                    let step = i64::from((rows / 2).max(1));
                    match command {
                        Command::ScrollUp => {
                            scroll_viewer_by(state, scrollback_rows, step);
                        }
                        Command::ScrollDown => {
                            scroll_viewer_by(state, scrollback_rows, -step);
                        }
                        Command::ScrollTop => {
                            scroll_viewer_to(state, scrollback_rows, 0);
                        }
                        Command::ScrollBottom => {
                            scroll_viewer_to(state, scrollback_rows, scrollback_rows);
                        }
                        _ => {}
                    }
                    state.wake.wake();
                    AttachedAction::Continue
                }
                Err(error) => {
                    let (code, message) = session_error_to_proto(&error);
                    AttachedAction::Error(code, message)
                }
            }
        }
    }
}

async fn handle_command_line(
    state: &mut ClientState,
    shared: &Shared,
    line: &str,
) -> AttachedAction {
    let tab = viewer_tab(shared, state);
    let result = {
        let mut manager = shared.sessions.manager().lock().await;
        let result = manager.dispatch_viewer_command(&state.name, line, tab);
        if let Ok(reply) = &result
            && let Some((removed, new_count)) = reply.closed_tab
        {
            shared.remap_viewer_tabs_after_tab_removed(&state.name, removed, new_count);
        }
        result
    };
    let reply = match result {
        Ok(reply) => reply,
        Err(message) => {
            let _ = state
                .wake
                .write_messages(&[Message::CommandResult {
                    ok: false,
                    message,
                    detach: false,
                }])
                .await;
            return AttachedAction::Continue;
        }
    };
    if reply.reload_config
        && let Err(message) = shared.reload_config().await
    {
        let _ = state
            .wake
            .write_messages(&[Message::CommandResult {
                ok: false,
                message,
                detach: false,
            }])
            .await;
        return AttachedAction::Continue;
    }
    if let Some((old, new)) = &reply.renamed_session {
        shared.rename_attached(old, new).await;
        state.name = new.clone();
    }
    if let Some(selected) = reply.selected_tab {
        move_viewer_to_tab(shared, state, (selected - 1) as usize);
    } else if reply.closed_tab.is_some() {
        state.scroll_top = None;
        state.copy_mode = None;
        state.wake.wake();
    }
    {
        let mut manager = shared.sessions.manager().lock().await;
        if let Some(session) = manager.session_mut(&state.name) {
            session.refresh_status();
        }
    }
    let _ = state
        .wake
        .write_messages(&[Message::CommandResult {
            ok: true,
            message: reply.message,
            detach: reply.detach,
        }])
        .await;
    if let Some(ended) = reply.ended_session {
        shared.disconnect_session(&ended).await;
        remove_viewer(&state.name, state.viewer_id, shared).await;
        return AttachedAction::Close;
    }
    if reply.detach {
        remove_viewer(&state.name, state.viewer_id, shared).await;
        return AttachedAction::Close;
    }
    shared.notify_session(&state.name);
    AttachedAction::Continue
}

async fn finish_close(
    state: &mut ClientState,
    shared: &Shared,
    result: Result<CloseOutcome, SessionError>,
    closed: Option<(usize, usize)>,
) -> AttachedAction {
    match result {
        Ok(CloseOutcome::SessionEnded) => {
            shared.disconnect_session(&state.name).await;
            AttachedAction::Close
        }
        Ok(_) => {
            if let Some((removed, new_count)) = closed {
                shared.remap_viewer_tabs_after_tab_removed(&state.name, removed, new_count);
                state.scroll_top = None;
                state.copy_mode = None;
            }
            shared.notify_session(&state.name);
            AttachedAction::Continue
        }
        Err(error) => {
            let (code, message) = session_error_to_proto(&error);
            AttachedAction::Error(code, message)
        }
    }
}

async fn handle_control(
    mut read_half: ReadHalf<Stream>,
    mut write_half: WriteHalf<Stream>,
    mut buffer: Vec<u8>,
    version: u16,
    shared: Shared,
) -> io::Result<()> {
    if version != PROTOCOL_VERSION {
        send_error(
            &mut write_half,
            error_code::BAD_HANDSHAKE,
            &format!("unsupported protocol version {version}"),
        )
        .await;
        return Ok(());
    }
    write_message(
        &mut write_half,
        &Message::ControlOk {
            version: PROTOCOL_VERSION,
        },
    )
    .await?;
    loop {
        let message = match read_message_blocking(&mut read_half, &mut buffer).await {
            Ok(Some(message)) => message,
            Ok(None) => return Ok(()),
            Err(ReadError::Proto(error)) => {
                send_error(
                    &mut write_half,
                    error_code::INVALID_MESSAGE,
                    &error.to_string(),
                )
                .await;
                return Ok(());
            }
            Err(ReadError::Io(error)) => return Err(error),
        };
        let Message::ControlRequest(request) = message else {
            send_error(
                &mut write_half,
                error_code::INVALID_MESSAGE,
                "expected ControlRequest",
            )
            .await;
            return Ok(());
        };
        let id = request.id;
        let target = control_session_name(&request.action).map(str::to_string);
        let mutation = control_is_mutation(&request.action);
        let action = request.action;
        let creates_session = matches!(&action, sodium_proto::ControlAction::SessionNew { .. });
        let result = match shared.sessions.execute(action).await {
            Ok(outcome) => {
                if outcome.reload_config
                    && let Err(message) = shared.reload_config().await
                {
                    let response =
                        control_error_response(id, ControlError::InvalidArgument(message));
                    if write_message(&mut write_half, &Message::ControlResult(response))
                        .await
                        .is_err()
                    {
                        return Ok(());
                    }
                    continue;
                }
                if creates_session {
                    shared.had_session.store(true, Ordering::SeqCst);
                }
                let mut notify_name = target.clone();
                if let Some((old, new)) = &outcome.renamed_session {
                    shared.rename_attached(old, new).await;
                    notify_name = Some(new.clone());
                }
                if let Some(name) = &outcome.ended_session {
                    shared.disconnect_session(name).await;
                }
                if let Some((removed, new_count)) = outcome.closed_tab
                    && let Some(name) = &notify_name
                {
                    shared.remap_viewer_tabs_after_tab_removed(name, removed, new_count);
                }
                if outcome.ended_session.is_none()
                    && mutation
                    && let Some(name) = &notify_name
                {
                    shared.notify_session(name);
                }
                let shutdown = if outcome.ended_session.is_some() {
                    shared.maybe_shutdown().await
                } else {
                    false
                };
                (
                    ControlResult {
                        id,
                        ok: true,
                        value: outcome.value,
                        error: None,
                    },
                    outcome.ended_session.is_some(),
                    shutdown,
                )
            }
            Err(error) => (control_error_response(id, error), false, false),
        };
        let (response, ended, shutdown) = result;
        if write_message(&mut write_half, &Message::ControlResult(response))
            .await
            .is_err()
        {
            return Ok(());
        }
        if ended && shutdown {
            return Ok(());
        }
    }
}

/// Send a protocol frame on a stream (used by tests and the CLI client).
pub async fn write_client_message<S: tokio::io::AsyncWrite + Unpin>(
    stream: &mut S,
    message: &Message,
) -> io::Result<()> {
    stream.write_all(&encode_frame(message)).await?;
    stream.flush().await
}

/// Read one protocol frame from a stream (used by tests and the CLI client).
pub async fn read_client_message<S: tokio::io::AsyncRead + Unpin>(
    stream: &mut S,
) -> io::Result<Option<Message>> {
    let mut len_buf = [0u8; 4];
    match stream.read_exact(&mut len_buf).await {
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(error) => return Err(error),
    }
    let len = u32::from_be_bytes(len_buf) as usize;
    if len > MAX_FRAME_LEN {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            ProtoError::Oversized.to_string(),
        ));
    }
    let mut frame = vec![0u8; 4 + len];
    frame[..4].copy_from_slice(&len_buf);
    stream.read_exact(&mut frame[4..]).await?;
    decode_frame(&frame)
        .map(Some)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport;
    use sha2::{Digest, Sha256};
    use sodium_proto::{
        CellMetrics, ControlAction, KeyCode, Mods, PaneResizeDirection, PaneSwapDirection,
        ViewportMetrics,
    };
    use tokio::io::AsyncWriteExt;

    fn unique_endpoint(tag: &str) -> std::path::PathBuf {
        #[cfg(unix)]
        {
            let dir = std::env::temp_dir().join(format!(
                "sodium-server-{tag}-{}-{}",
                std::process::id(),
                next_id()
            ));
            let _ = std::fs::create_dir_all(&dir);
            dir.join("daemon.sock")
        }
        #[cfg(windows)]
        {
            std::path::PathBuf::from(format!(
                r"\\.\pipe\sodium-server-{tag}-{}-{}",
                std::process::id(),
                next_id()
            ))
        }
    }

    fn next_id() -> u128 {
        use std::sync::atomic::AtomicU64;
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let count = COUNTER.fetch_add(1, Ordering::SeqCst);
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0)
            + u128::from(count)
    }

    fn default_config() -> Config {
        let mut config = Config::default();
        // Server tests need a fast, deterministic shell; shell resolution has its own tests.
        #[cfg(windows)]
        {
            config.shell = Some("cmd.exe".to_string());
        }
        config
    }

    async fn start_server(
        endpoint: &Path,
        config: Config,
    ) -> (tokio::task::JoinHandle<()>, Shared) {
        let server = Server::bind(endpoint, &config).expect("bind server");
        let shared = server.shared.clone();
        let handle = tokio::spawn(server.run());
        (handle, shared)
    }

    async fn connect(endpoint: &Path) -> Stream {
        transport::connect_wait(endpoint, Duration::from_secs(5))
            .await
            .expect("connect")
    }

    async fn send(stream: &mut Stream, message: Message) {
        write_client_message(stream, &message)
            .await
            .expect("send frame");
    }

    async fn recv(stream: &mut Stream) -> Option<Message> {
        tokio::time::timeout(Duration::from_secs(15), read_client_message(stream))
            .await
            .expect("recv timeout")
            .expect("recv frame")
    }

    async fn recv_until<F: Fn(&Message) -> bool>(stream: &mut Stream, predicate: F) -> Message {
        loop {
            let message = recv(stream).await.expect("connection closed");
            if predicate(&message) {
                return message;
            }
        }
    }

    async fn attach(
        stream: &mut Stream,
        session: &str,
        cols: u16,
        rows: u16,
        kitty_graphics: bool,
    ) {
        send(
            stream,
            Message::Hello(Hello {
                version: PROTOCOL_VERSION,
                session: session.to_string(),
                cols,
                rows,
                cell_metrics: CellMetrics::default(),
                viewport: ViewportMetrics::default(),
                tabs_position: tabs_position::TOP,
                kitty_graphics,
            }),
        )
        .await;
        let reply = recv(stream).await.expect("hello reply");
        match reply {
            Message::HelloOk(_) => {}
            Message::Error(error) => panic!("attach failed: {error:?}"),
            other => panic!("unexpected hello reply: {other:?}"),
        }
        let full = recv_until(stream, |m| matches!(m, Message::Full(_))).await;
        assert!(matches!(full, Message::Full(_)));
    }

    #[derive(Default)]
    struct Screen {
        cols: u16,
        rows: u16,
        cells: Vec<Cell>,
    }

    impl Screen {
        fn apply(&mut self, message: &Message) {
            match message {
                Message::Full(full) => {
                    self.cols = full.cols;
                    self.rows = full.rows;
                    self.cells = full.cells.clone();
                }
                Message::Cells(cells) => {
                    if self.cols == 0 || self.rows == 0 {
                        return;
                    }
                    for update in &cells.updates {
                        for (offset, cell) in update.cells.iter().enumerate() {
                            let col = u32::from(update.col) as usize + offset;
                            let row = u32::from(update.row) as usize;
                            if row < self.rows as usize && col < self.cols as usize {
                                let index = row * self.cols as usize + col;
                                if let Some(slot) = self.cells.get_mut(index) {
                                    *slot = cell.clone();
                                }
                            }
                        }
                    }
                }
                _ => {}
            }
        }

        fn text(&self) -> String {
            let cols = self.cols as usize;
            let mut lines = Vec::with_capacity(self.rows as usize);
            for row in 0..self.rows as usize {
                let mut line = String::new();
                for col in 0..cols {
                    if let Some(cell) = self.cells.get(row * cols + col)
                        && cell.width != 0
                    {
                        line.push_str(&cell.text);
                    }
                }
                lines.push(line.trim_end().to_string());
            }
            lines.join("\n")
        }
    }

    struct ViewerClient {
        writer: tokio::io::WriteHalf<Stream>,
        rx: tokio::sync::mpsc::UnboundedReceiver<Message>,
        screen: Screen,
        title: String,
        _task: tokio::task::JoinHandle<()>,
    }

    impl ViewerClient {
        async fn connect(
            endpoint: &Path,
            session: &str,
            cols: u16,
            rows: u16,
            kitty_graphics: bool,
        ) -> Self {
            let mut stream = connect(endpoint).await;
            send(
                &mut stream,
                Message::Hello(Hello {
                    version: PROTOCOL_VERSION,
                    session: session.to_string(),
                    cols,
                    rows,
                    cell_metrics: CellMetrics::default(),
                    viewport: ViewportMetrics::default(),
                    tabs_position: tabs_position::TOP,
                    kitty_graphics,
                }),
            )
            .await;
            match recv(&mut stream).await.expect("hello reply") {
                Message::HelloOk(_) => {}
                Message::Error(error) => panic!("attach failed: {error:?}"),
                other => panic!("unexpected hello reply: {other:?}"),
            }
            let mut screen = Screen::default();
            let mut title = String::new();
            loop {
                let message = recv(&mut stream).await.expect("initial view");
                match &message {
                    Message::Full(_) | Message::Cells(_) => {
                        screen.apply(&message);
                        break;
                    }
                    Message::WindowTitle { title: initial } => title = initial.clone(),
                    _ => {}
                }
            }
            let (mut read_half, write_half) = tokio::io::split(stream);
            let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
            let task = tokio::spawn(async move {
                while let Ok(Some(message)) = read_client_message(&mut read_half).await {
                    if tx.send(message).is_err() {
                        break;
                    }
                }
            });
            Self {
                writer: write_half,
                rx,
                screen,
                title,
                _task: task,
            }
        }

        fn record(&mut self, message: &Message) {
            if matches!(message, Message::Full(_) | Message::Cells(_)) {
                self.screen.apply(message);
            }
            if let Message::WindowTitle { title } = message {
                self.title = title.clone();
            }
        }

        async fn wait_title(&mut self, expected: &str) {
            let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
            while self.title != expected {
                let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
                assert!(
                    !remaining.is_zero(),
                    "timed out waiting for title '{expected}', got '{}'",
                    self.title
                );
                let message = tokio::time::timeout(remaining, self.rx.recv())
                    .await
                    .expect("title timeout");
                let Some(message) = message else {
                    panic!("connection closed while waiting for title '{expected}'");
                };
                self.record(&message);
            }
        }

        async fn recv_view(&mut self) -> String {
            loop {
                let message = self.recv().await.expect("connection closed");
                match message {
                    Message::Full(_) | Message::Cells(_) => {
                        self.screen.apply(&message);
                        return self.screen.text();
                    }
                    _ => {}
                }
            }
        }

        async fn recv_view_with_views(&mut self) -> (String, Vec<PaneView>) {
            let mut views = Vec::new();
            loop {
                let message = self.recv().await.expect("connection closed");
                match message {
                    Message::PaneViews { panes } => views = panes,
                    Message::Full(_) | Message::Cells(_) => {
                        self.screen.apply(&message);
                        return (self.screen.text(), views);
                    }
                    _ => {}
                }
            }
        }

        async fn send(&mut self, message: Message) {
            write_client_message(&mut self.writer, &message)
                .await
                .expect("send frame");
        }

        async fn recv(&mut self) -> Option<Message> {
            let message = tokio::time::timeout(Duration::from_secs(15), self.rx.recv())
                .await
                .expect("recv timeout");
            if let Some(message) = &message {
                self.record(message);
            }
            message
        }

        async fn recv_until<F: Fn(&Message) -> bool>(&mut self, predicate: F) -> Message {
            loop {
                let message = self.recv().await.expect("connection closed");
                if predicate(&message) {
                    return message;
                }
            }
        }

        fn drain(&mut self) -> Vec<Message> {
            let mut messages = Vec::new();
            while let Ok(message) = self.rx.try_recv() {
                messages.push(message);
            }
            messages
        }
    }

    impl Drop for ViewerClient {
        fn drop(&mut self) {
            self._task.abort();
        }
    }

    async fn open_control(endpoint: &Path) -> Stream {
        let mut stream = connect(endpoint).await;
        send(
            &mut stream,
            Message::ControlHello {
                version: PROTOCOL_VERSION,
            },
        )
        .await;
        match recv(&mut stream).await.expect("control ok") {
            Message::ControlOk { version } => assert_eq!(version, PROTOCOL_VERSION),
            other => panic!("unexpected control reply: {other:?}"),
        }
        stream
    }

    async fn control(stream: &mut Stream, id: u32, action: ControlAction) -> ControlResult {
        send(
            stream,
            Message::ControlRequest(sodium_proto::ControlRequest { id, action }),
        )
        .await;
        match recv(stream).await.expect("control result") {
            Message::ControlResult(result) => result,
            other => panic!("expected ControlResult, got {other:?}"),
        }
    }

    async fn control_ok(stream: &mut Stream, id: u32, action: ControlAction) -> ControlValue {
        let result = control(stream, id, action).await;
        assert!(result.ok, "control failed: {:?}", result.error);
        result.value
    }

    fn pane_text(session: &mut Session, pane_id: u32) -> String {
        let snapshot = session
            .pane_mut(pane_id)
            .expect("pane")
            .terminal_mut()
            .snapshot()
            .expect("snapshot");
        let mut text = String::new();
        for row in 0..snapshot.rows {
            for col in 0..snapshot.cols {
                if let Some(cell) = snapshot.cell(row, col)
                    && cell.width != 0
                {
                    text.push_str(&cell.text);
                }
            }
            text.push('\n');
        }
        text
    }

    async fn start_server_with_reload<R>(
        endpoint: &Path,
        config: Config,
        reload: R,
    ) -> (tokio::task::JoinHandle<()>, Shared)
    where
        R: Fn() -> Result<Config, ConfigError> + Send + Sync + 'static,
    {
        let server = Server::bind_with_loader(endpoint, &config, reload).expect("bind server");
        let shared = server.shared.clone();
        let handle = tokio::spawn(server.run());
        (handle, shared)
    }

    fn reload_config_text(status: &str, max_mb: u32) -> String {
        let shell = if cfg!(windows) {
            "shell = \"cmd.exe\"\n"
        } else {
            ""
        };
        format!("{shell}[status]\nleft = \"{status}\"\n[upload]\nmax_mb = {max_mb}\n")
    }

    async fn reload_row_text(shared: &Shared, session: &str) -> String {
        let mut manager = shared.sessions.manager().lock().await;
        let grid = manager
            .session_mut(session)
            .expect("session")
            .compose()
            .expect("compose");
        grid.row_text(0)
    }

    #[tokio::test]
    async fn server_reload_config_applies_daemon_state_and_notifies_clients() {
        let dir = std::env::temp_dir().join(format!(
            "sodium-reload-{}-{}",
            std::process::id(),
            next_id()
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let config_path = dir.join("config.toml");
        std::fs::write(&config_path, reload_config_text("A", 5)).expect("write config");
        let initial = Config::load_from(&config_path).expect("initial config");
        let endpoint = unique_endpoint("reload");
        let loader_path = config_path.clone();
        let (handle, shared) =
            start_server_with_reload(&endpoint, initial, move || Config::load_from(&loader_path))
                .await;
        let mut stream = connect(&endpoint).await;
        attach(&mut stream, "reload", 40, 6, false).await;
        let row = reload_row_text(&shared, "reload").await;
        assert!(row.starts_with('A'), "{row:?}");

        std::fs::write(&config_path, reload_config_text("B", 1)).expect("write config");
        send(
            &mut stream,
            Message::CommandLine {
                line: "reload-config".to_string(),
            },
        )
        .await;
        let mut saw_reload = false;
        let result = loop {
            match recv(&mut stream).await.expect("frame") {
                Message::ReloadConfig => saw_reload = true,
                result @ Message::CommandResult { .. } => break result,
                _ => {}
            }
        };
        assert!(saw_reload, "client was not told to reload its local config");
        match result {
            Message::CommandResult {
                ok,
                message,
                detach,
            } => {
                assert!(ok, "{message}");
                assert_eq!(message, "reloaded configuration");
                assert!(!detach);
            }
            other => panic!("expected CommandResult, got {other:?}"),
        }
        assert_eq!(shared.upload.lock().expect("upload").max_mb, 1);
        let row = reload_row_text(&shared, "reload").await;
        assert!(row.starts_with('B'), "{row:?}");

        send(
            &mut stream,
            Message::TabsPosition {
                position: tabs_position::BOTTOM,
            },
        )
        .await;
        let mut moved = false;
        for _ in 0..200 {
            if shared
                .sessions
                .manager()
                .lock()
                .await
                .session("reload")
                .expect("session")
                .tabs_position()
                == TabsPosition::Bottom
            {
                moved = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(moved, "TabsPosition message was not applied");

        let mut control_stream = open_control(&endpoint).await;
        control_ok(
            &mut control_stream,
            1,
            ControlAction::SessionKill {
                name: "reload".to_string(),
            },
        )
        .await;
        drop(stream);
        tokio::time::timeout(Duration::from_secs(5), handle)
            .await
            .expect("daemon exits")
            .expect("server task");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn server_reload_config_rejects_invalid_config_and_works_via_control() {
        let dir = std::env::temp_dir().join(format!(
            "sodium-reload-control-{}-{}",
            std::process::id(),
            next_id()
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let config_path = dir.join("config.toml");
        std::fs::write(&config_path, reload_config_text("A", 4)).expect("write config");
        let initial = Config::load_from(&config_path).expect("initial config");
        let endpoint = unique_endpoint("reloadcontrol");
        let loader_path = config_path.clone();
        let (handle, shared) =
            start_server_with_reload(&endpoint, initial, move || Config::load_from(&loader_path))
                .await;
        let mut control_stream = open_control(&endpoint).await;
        control_ok(
            &mut control_stream,
            1,
            ControlAction::SessionNew {
                name: "cfg2".to_string(),
            },
        )
        .await;

        std::fs::write(&config_path, reload_config_text("C", 2)).expect("write config");
        let value = control_ok(
            &mut control_stream,
            2,
            ControlAction::Command {
                session: "cfg2".to_string(),
                line: "reload-config".to_string(),
            },
        )
        .await;
        assert_eq!(
            value,
            ControlValue::Text("reloaded configuration\n".to_string())
        );
        assert_eq!(shared.upload.lock().expect("upload").max_mb, 2);
        let row = reload_row_text(&shared, "cfg2").await;
        assert!(row.starts_with('C'), "{row:?}");

        std::fs::write(&config_path, "bogus = 1\n").expect("write invalid config");
        let result = control(
            &mut control_stream,
            3,
            ControlAction::Command {
                session: "cfg2".to_string(),
                line: "reload".to_string(),
            },
        )
        .await;
        assert!(!result.ok);
        assert!(
            result
                .error
                .as_deref()
                .is_some_and(|error| error.contains("config error: unknown key 'bogus'")),
            "{:?}",
            result.error
        );
        assert_eq!(shared.upload.lock().expect("upload").max_mb, 2);
        let row = reload_row_text(&shared, "cfg2").await;
        assert!(row.starts_with('C'), "{row:?}");

        control_ok(
            &mut control_stream,
            4,
            ControlAction::SessionKill {
                name: "cfg2".to_string(),
            },
        )
        .await;
        tokio::time::timeout(Duration::from_secs(5), handle)
            .await
            .expect("daemon exits")
            .expect("server task");
        let _ = std::fs::remove_dir_all(&dir);
    }

    async fn wait_session_attached(endpoint: &Path, name: &str, expected: bool) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
        loop {
            let mut control_stream = open_control(endpoint).await;
            let result = control(&mut control_stream, 1, ControlAction::SessionList).await;
            if result.ok
                && let ControlValue::Sessions(infos) = result.value
            {
                let state = infos
                    .iter()
                    .find(|info| info.name == name)
                    .map(|info| info.attached);
                if state == Some(expected) {
                    return;
                }
                if state.is_none() && !expected {
                    return;
                }
            }
            if tokio::time::Instant::now() >= deadline {
                panic!("timed out waiting for session '{name}' attached={expected}");
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    async fn wait_tabs_state(
        stream: &mut Stream,
        session: &str,
        check: impl Fn(&[sodium_proto::TabInfo]) -> bool,
    ) -> Vec<sodium_proto::TabInfo> {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
        loop {
            if let ControlValue::Tabs(tabs) = control_ok(
                stream,
                900,
                ControlAction::TabList {
                    session: session.to_string(),
                },
            )
            .await
                && check(&tabs)
            {
                return tabs;
            }
            if tokio::time::Instant::now() >= deadline {
                panic!("timed out waiting for tab state in session '{session}'");
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    async fn wait_panes_state(
        stream: &mut Stream,
        session: &str,
        check: impl Fn(&[sodium_proto::PaneInfo]) -> bool,
    ) -> Vec<sodium_proto::PaneInfo> {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
        loop {
            if let ControlValue::Panes(panes) = control_ok(
                stream,
                901,
                ControlAction::PaneList {
                    session: session.to_string(),
                },
            )
            .await
                && check(&panes)
            {
                return panes;
            }
            if tokio::time::Instant::now() >= deadline {
                panic!("timed out waiting for pane state in session '{session}'");
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    async fn wait_text(shared: &Shared, session: &str, pane: Option<u32>, needle: &str) -> String {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
        loop {
            let text = {
                let mut manager = shared.sessions.manager().lock().await;
                let session = manager.session_mut(session).expect("session");
                let pane_id = pane.unwrap_or_else(|| session.active_pane_id());
                pane_text(session, pane_id)
            };
            if text.contains(needle) {
                return text;
            }
            if tokio::time::Instant::now() >= deadline {
                panic!("timed out waiting for '{needle}' in pane output:\n{text}");
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    #[tokio::test]
    async fn server_attach_default_named_resume_busy_and_detach() {
        let endpoint = unique_endpoint("attach");
        let (handle, shared) = start_server(&endpoint, default_config()).await;

        let mut first = connect(&endpoint).await;
        attach(&mut first, "default", 60, 12, false).await;
        // HelloOk + Full were consumed; cursor was emitted after Full but may still be queued.
        send(
            &mut first,
            Message::Input {
                bytes: b"echo server-resume-marker\r".to_vec(),
            },
        )
        .await;
        wait_text(&shared, "default", None, "server-resume-marker").await;
        send(&mut first, Message::Command(Command::Detach)).await;
        drop(first);
        wait_session_attached(&endpoint, "default", false).await;

        // A second viewer attaches alongside the first and both stay attached (R1).
        let mut first = connect(&endpoint).await;
        attach(&mut first, "default", 60, 12, false).await;
        let mut second = connect(&endpoint).await;
        attach(&mut second, "default", 80, 20, false).await;
        send(&mut first, Message::Command(Command::Detach)).await;
        drop(first);
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(
            shared
                .sessions
                .manager()
                .lock()
                .await
                .session("default")
                .unwrap()
                .is_attached()
        );
        drop(second);
        wait_session_attached(&endpoint, "default", false).await;

        // Detach leaves the session running; reattach resumes its output unchanged (R3).
        let mut resumed = connect(&endpoint).await;
        attach(&mut resumed, "default", 80, 20, false).await;
        let control_stream = open_control(&endpoint).await;
        let mut control_stream = control_stream;
        let sessions = control_ok(&mut control_stream, 1, ControlAction::SessionList).await;
        match sessions {
            ControlValue::Sessions(infos) => {
                assert_eq!(infos.len(), 1);
                assert_eq!(infos[0].name, "default");
                assert!(infos[0].attached);
            }
            other => panic!("unexpected sessions: {other:?}"),
        }
        wait_text(&shared, "default", None, "server-resume-marker").await;
        send(&mut resumed, Message::Command(Command::Detach)).await;
        drop(resumed);
        drop(control_stream);

        // A named session creates separately (R2).
        let mut named = connect(&endpoint).await;
        attach(&mut named, "work", 60, 12, false).await;
        let mut c = open_control(&endpoint).await;
        control_ok(
            &mut c,
            2,
            ControlAction::SessionKill {
                name: "default".to_string(),
            },
        )
        .await;
        control_ok(
            &mut c,
            3,
            ControlAction::SessionKill {
                name: "work".to_string(),
            },
        )
        .await;
        tokio::time::timeout(Duration::from_secs(5), handle)
            .await
            .expect("daemon exits")
            .expect("server task");
        #[cfg(unix)]
        assert!(!endpoint.exists(), "daemon removes its socket");
    }

    async fn wait_grid_size(shared: &Shared, name: &str, cols: u16, rows: u16) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            let size = {
                let manager = shared.sessions.manager().lock().await;
                manager.session(name).map(|session| session.grid_size())
            };
            if size == Some((cols, rows)) {
                return;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "timed out waiting for grid {:?} on '{name}', got {size:?}",
                (cols, rows)
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    #[tokio::test]
    async fn server_viewer_registry_latest_activity_and_owner_fallback() {
        let endpoint = unique_endpoint("viewer-sizing");
        let (handle, shared) = start_server(&endpoint, default_config()).await;

        let mut a = ViewerClient::connect(&endpoint, "multi", 80, 24, false).await;
        let mut b = ViewerClient::connect(&endpoint, "multi", 100, 30, false).await;
        wait_grid_size(&shared, "multi", 100, 30).await;

        // The active viewer's resize applies immediately (R6).
        b.send(Message::Resize(sodium_proto::Resize {
            cols: 120,
            rows: 40,
            cell_metrics: CellMetrics::default(),
            viewport: ViewportMetrics::default(),
        }))
        .await;
        wait_grid_size(&shared, "multi", 120, 40).await;

        // An inactive viewer's resize only updates its stored size (R5).
        a.send(Message::Resize(sodium_proto::Resize {
            cols: 90,
            rows: 20,
            cell_metrics: CellMetrics::default(),
            viewport: ViewportMetrics::default(),
        }))
        .await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(
            shared
                .sessions
                .manager()
                .lock()
                .await
                .session("multi")
                .unwrap()
                .grid_size(),
            (120, 40)
        );

        // Activity makes A active and applies A's stored size (R5, R6).
        a.send(Message::Input { bytes: Vec::new() }).await;
        wait_grid_size(&shared, "multi", 90, 20).await;

        let c = ViewerClient::connect(&endpoint, "multi", 70, 18, false).await;
        wait_grid_size(&shared, "multi", 70, 18).await;

        // A non-active viewer leaving leaves the size untouched (R8).
        drop(a);
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(
            shared
                .sessions
                .manager()
                .lock()
                .await
                .session("multi")
                .unwrap()
                .grid_size(),
            (70, 18)
        );

        // The active viewer leaving hands size to the most recently active remaining viewer (R7).
        drop(c);
        wait_grid_size(&shared, "multi", 120, 40).await;

        let mut control_stream = open_control(&endpoint).await;
        control_ok(
            &mut control_stream,
            1,
            ControlAction::SessionKill {
                name: "multi".to_string(),
            },
        )
        .await;
        drop(b);
        tokio::time::timeout(Duration::from_secs(5), handle)
            .await
            .expect("daemon exits")
            .expect("server task");
    }

    #[tokio::test]
    async fn server_copy_selection_reads_scrolled_scrollback() {
        let endpoint = unique_endpoint("selection-copy");
        let (handle, shared) = start_server(&endpoint, default_config()).await;
        let mut viewer = ViewerClient::connect(&endpoint, "select-copy", 20, 6, false).await;

        let pane = {
            let manager = shared.sessions.manager().lock().await;
            manager
                .session("select-copy")
                .expect("session")
                .active_pane_id()
        };
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            let text = {
                let mut manager = shared.sessions.manager().lock().await;
                let session = manager.session_mut("select-copy").expect("session");
                pane_text(session, pane)
            };
            if !text.trim().is_empty() {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "shell prompt timeout"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        viewer.drain();
        {
            let mut manager = shared.sessions.manager().lock().await;
            let session = manager.session_mut("select-copy").expect("session");
            let terminal = session.pane_mut(pane).unwrap().terminal_mut();
            for index in 0..30 {
                terminal.feed(b"\r\n");
                terminal.feed(format!("sel-line-{index:02}").as_bytes());
            }
        }
        shared.notify_session("select-copy");
        let (bottom, views) = viewer.recv_view_with_views().await;
        assert!(bottom.contains("sel-line-29"), "{bottom}");
        let view = views
            .into_iter()
            .find(|view| view.rows == 5)
            .expect("pane view metadata");
        assert!(view.scrollback >= 20, "{view:?}");
        let live_top = view.top;

        viewer.send(Message::Scroll { delta_lines: 4 }).await;
        let (scrolled, views) = viewer.recv_view_with_views().await;
        assert_ne!(scrolled, bottom);
        let scrolled_view = views
            .into_iter()
            .find(|view| view.rows == 5)
            .expect("scrolled pane view metadata");
        assert_eq!(scrolled_view.top, live_top - 4);

        let (first_line, last_line) = (scrolled_view.top - 2, scrolled_view.top + 1);
        viewer
            .send(Message::CopySelection {
                first_line,
                first_col: 0,
                last_line,
                last_col: 4,
            })
            .await;
        let Message::Yanked { text } = viewer
            .recv_until(|message| matches!(message, Message::Yanked { .. }))
            .await
        else {
            unreachable!("recv_until matched Yanked");
        };
        assert!(text.contains("sel-line-"), "{text}");
        let expected = {
            let mut manager = shared.sessions.manager().lock().await;
            manager
                .session_mut("select-copy")
                .expect("session")
                .selection_text(first_line as usize, 0, last_line as usize, 4)
                .expect("selection text")
        };
        assert_eq!(text, expected);

        viewer.send(Message::Command(Command::Detach)).await;
        drop(viewer);
        let mut control = open_control(&endpoint).await;
        control_ok(
            &mut control,
            1,
            ControlAction::SessionKill {
                name: "select-copy".to_string(),
            },
        )
        .await;
        tokio::time::timeout(Duration::from_secs(5), handle)
            .await
            .expect("daemon exits")
            .expect("server task");
    }

    #[tokio::test]
    async fn server_viewer_scroll_isolation_pinning_limits_and_reset() {
        let endpoint = unique_endpoint("viewer-scroll");
        let (handle, shared) = start_server(&endpoint, default_config()).await;

        let mut a = ViewerClient::connect(&endpoint, "scroll", 30, 8, false).await;
        let mut b = ViewerClient::connect(&endpoint, "scroll", 30, 8, false).await;

        // Let the shell finish its startup prompt before feeding deterministic output.
        let pane = {
            let manager = shared.sessions.manager().lock().await;
            let session = manager.session("scroll").expect("session");
            session.active_pane_id()
        };
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            let text = {
                let mut manager = shared.sessions.manager().lock().await;
                let session = manager.session_mut("scroll").expect("session");
                pane_text(session, pane)
            };
            if !text.trim().is_empty() {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "shell prompt timeout"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        a.drain();
        b.drain();
        {
            let mut manager = shared.sessions.manager().lock().await;
            let session = manager.session_mut("scroll").expect("session");
            let terminal = session.pane_mut(pane).unwrap().terminal_mut();
            for index in 0..80 {
                terminal.feed(b"\r\n");
                terminal.feed(format!("scroll-line-{index:02}").as_bytes());
            }
        }
        shared.notify_session("scroll");
        let bottom_a = a.recv_view().await;
        let bottom_b = b.recv_view().await;
        assert!(bottom_a.contains("scroll-line-79"), "{bottom_a}");
        assert_eq!(bottom_a, bottom_b);

        // A one-line scroll moves exactly one line, not to the top of the scrollback.
        a.send(Message::Scroll { delta_lines: 1 }).await;
        let one_line_up = a.recv_view().await;
        assert!(one_line_up.contains("scroll-line-78"), "{one_line_up}");
        assert!(!one_line_up.contains("scroll-line-79"), "{one_line_up}");
        a.send(Message::Scroll { delta_lines: -1 }).await;
        let back_bottom = a.recv_view().await;
        assert!(back_bottom.contains("scroll-line-79"), "{back_bottom}");

        // One viewer scrolls; the other viewer's view is untouched (R13).
        a.send(Message::Scroll { delta_lines: 5 }).await;
        let scrolled_a = a.recv_view().await;
        assert_ne!(scrolled_a, bottom_a);
        assert!(!scrolled_a.contains("scroll-line-79"), "{scrolled_a}");
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(
            b.drain()
                .iter()
                .all(|m| !matches!(m, Message::Cells(_) | Message::Full(_))),
            "scrolling one viewer moved another viewer"
        );

        // Another viewer scrolls to its own offset independently.
        b.send(Message::Scroll { delta_lines: 2 }).await;
        let scrolled_b = b.recv_view().await;
        assert_ne!(scrolled_b, scrolled_a);
        assert_ne!(scrolled_b, bottom_a);

        // New output does not move a scrolled viewer; the pinned rows stay (R14).
        {
            let mut manager = shared.sessions.manager().lock().await;
            let session = manager.session_mut("scroll").expect("session");
            let pane = session.active_pane_id();
            session
                .pane_mut(pane)
                .unwrap()
                .terminal_mut()
                .feed(b"new-output-80\r\n");
        }
        shared.notify_session("scroll");
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(
            a.drain()
                .iter()
                .all(|m| !matches!(m, Message::Cells(_) | Message::Full(_))),
            "new output moved a scrolled viewer"
        );

        // Input returns only the sender to the live bottom (R15).
        a.send(Message::Scroll { delta_lines: -100 }).await;
        let bottom_after = a.recv_view().await;
        assert!(bottom_after.contains("new-output-80"), "{bottom_after}");
        a.send(Message::Scroll { delta_lines: 3 }).await;
        let scrolled_again = a.recv_view().await;
        assert_ne!(scrolled_again, bottom_after);
        a.send(Message::Input { bytes: Vec::new() }).await;
        let live = a.recv_view().await;
        assert!(live.contains("new-output-80"), "{live}");
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(
            b.drain()
                .iter()
                .all(|m| !matches!(m, Message::Cells(_) | Message::Full(_))),
            "sender input reset another viewer's scroll"
        );

        // Scroll is clamped to the available scrollback (R17).
        a.send(Message::Scroll {
            delta_lines: 100_000,
        })
        .await;
        let top = a.recv_view().await;
        assert_ne!(top, live);
        a.send(Message::Scroll { delta_lines: 1 }).await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(
            a.drain()
                .iter()
                .all(|m| !matches!(m, Message::Cells(_) | Message::Full(_))),
            "scroll beyond the top must clamp"
        );
        a.send(Message::Scroll {
            delta_lines: -100_000,
        })
        .await;
        let bottom = a.recv_view().await;
        assert!(bottom.contains("new-output-80"), "{bottom}");
        a.send(Message::Scroll { delta_lines: -1 }).await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(
            a.drain()
                .iter()
                .all(|m| !matches!(m, Message::Cells(_) | Message::Full(_))),
            "scroll below the bottom must clamp"
        );

        // Resize resets every viewer to the live bottom (R16).
        a.send(Message::Scroll { delta_lines: 4 }).await;
        let _ = a.recv_view().await;
        a.send(Message::Resize(sodium_proto::Resize {
            cols: 34,
            rows: 10,
            cell_metrics: CellMetrics::default(),
            viewport: ViewportMetrics::default(),
        }))
        .await;
        let resized_a = a.recv_view().await;
        let resized_b = b.recv_view().await;
        assert!(resized_a.contains("new-output-80"), "{resized_a}");
        assert!(resized_b.contains("new-output-80"), "{resized_b}");

        let mut control_stream = open_control(&endpoint).await;
        control_ok(
            &mut control_stream,
            1,
            ControlAction::SessionKill {
                name: "scroll".to_string(),
            },
        )
        .await;
        drop((a, b));
        tokio::time::timeout(Duration::from_secs(5), handle)
            .await
            .expect("daemon exits")
            .expect("server task");
    }

    async fn wait_prompt(shared: &Shared, session: &str) -> u32 {
        let pane = {
            let manager = shared.sessions.manager().lock().await;
            manager.session(session).expect("session").active_pane_id()
        };
        let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
        loop {
            let text = {
                let mut manager = shared.sessions.manager().lock().await;
                let session = manager.session_mut(session).expect("session");
                pane_text(session, pane)
            };
            if !text.trim().is_empty() {
                return pane;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "shell prompt timeout"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    async fn wait_screen(viewer: &mut ViewerClient, predicate: impl Fn(&str) -> bool) -> String {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
        loop {
            let text = viewer.screen.text();
            if predicate(&text) {
                return text;
            }
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            assert!(
                !remaining.is_zero(),
                "timed out waiting for screen state; current:\n{}",
                viewer.screen.text()
            );
            let message = match tokio::time::timeout(remaining, viewer.rx.recv()).await {
                Ok(Some(message)) => message,
                Ok(None) => panic!("connection closed waiting for screen state"),
                Err(_) => panic!(
                    "timed out waiting for screen update; current:\n{}",
                    viewer.screen.text()
                ),
            };
            viewer.record(&message);
            let text = viewer.screen.text();
            if predicate(&text) {
                return text;
            }
        }
    }

    async fn wait_view_contains(viewer: &mut ViewerClient, needle: &str) -> String {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            assert!(
                !remaining.is_zero(),
                "timed out waiting for view containing '{needle}'"
            );
            match tokio::time::timeout(remaining, viewer.recv_view()).await {
                Ok(text) if text.contains(needle) => return text,
                Ok(_) => {}
                Err(_) => panic!("timed out waiting for view containing '{needle}'"),
            }
        }
    }

    #[tokio::test]
    async fn server_viewer_second_attach_shares_cells_and_input() {
        let endpoint = unique_endpoint("viewer-shared");
        let (handle, shared) = start_server(&endpoint, default_config()).await;

        // Attaching to an absent name creates a session with one tab and one pane (R22).
        let mut a = ViewerClient::connect(&endpoint, "shared", 30, 8, false).await;
        {
            let manager = shared.sessions.manager().lock().await;
            let session = manager.session("shared").expect("created session");
            assert_eq!(session.tab_count(), 1);
            assert_eq!(session.total_panes(), 1);
        }
        let pane = wait_prompt(&shared, "shared").await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        a.drain();

        let mut b = ViewerClient::connect(&endpoint, "shared", 30, 8, false).await;
        b.drain();

        // Both attached viewers render the same cells (R1, R2).
        {
            let mut manager = shared.sessions.manager().lock().await;
            let terminal = manager
                .session_mut("shared")
                .expect("session")
                .pane_mut(pane)
                .expect("pane")
                .terminal_mut();
            terminal.feed(b"\r\nshared-cell-text\r\n");
        }
        shared.notify_session("shared");
        let view_a = a.recv_view().await;
        let view_b = b.recv_view().await;
        assert!(view_a.contains("shared-cell-text"), "{view_a}");
        assert_eq!(view_a, view_b);

        // Input from B is applied once and shown to both viewers (R3).
        b.send(Message::Input {
            bytes: b"echo shared-input-marker\r".to_vec(),
        })
        .await;
        let view_a = wait_view_contains(&mut a, "shared-input-marker").await;
        let view_b = wait_view_contains(&mut b, "shared-input-marker").await;
        assert!(view_a.contains("shared-input-marker"));
        assert!(view_b.contains("shared-input-marker"));

        // Control still works alongside viewers and sees the session attached (R20).
        let mut control_stream = open_control(&endpoint).await;
        match control_ok(&mut control_stream, 1, ControlAction::SessionList).await {
            ControlValue::Sessions(infos) => {
                assert_eq!(infos.len(), 1);
                assert_eq!(infos[0].name, "shared");
                assert!(infos[0].attached);
            }
            other => panic!("unexpected sessions: {other:?}"),
        }
        match control_ok(
            &mut control_stream,
            2,
            ControlAction::PaneList {
                session: "shared".to_string(),
            },
        )
        .await
        {
            ControlValue::Panes(panes) => assert_eq!(panes.len(), 1),
            other => panic!("unexpected panes: {other:?}"),
        }

        control_ok(
            &mut control_stream,
            3,
            ControlAction::SessionKill {
                name: "shared".to_string(),
            },
        )
        .await;
        drop((a, b));
        tokio::time::timeout(Duration::from_secs(5), handle)
            .await
            .expect("daemon exits")
            .expect("server task");
    }

    #[tokio::test]
    async fn server_viewers_keep_independent_active_tabs() {
        let endpoint = unique_endpoint("viewer-tabs");
        let (handle, _shared) = start_server(&endpoint, default_config()).await;

        let mut a = ViewerClient::connect(&endpoint, "tabs", 40, 8, false).await;
        let mut b = ViewerClient::connect(&endpoint, "tabs", 40, 8, false).await;

        a.send(Message::CommandLine {
            line: "rename-tab first".to_string(),
        })
        .await;
        a.wait_title("first").await;
        b.wait_title("first").await;

        // B creates and enters a second tab; A stays on tab 1.
        b.send(Message::Command(Command::NewTab)).await;
        b.send(Message::CommandLine {
            line: "rename-tab second".to_string(),
        })
        .await;
        b.wait_title("second").await;
        let _ = a.recv_view().await;
        assert_eq!(a.title, "first", "A followed B's new tab");

        a.send(Message::Input {
            bytes: b"echo tab-one-marker\r".to_vec(),
        })
        .await;
        let view_a = wait_screen(&mut a, |text| text.contains("tab-one-marker")).await;
        assert!(!view_a.contains("tab-two-marker"), "{view_a}");
        assert_eq!(a.title, "first");
        b.send(Message::Input {
            bytes: b"echo tab-two-marker\r".to_vec(),
        })
        .await;
        let view_b = wait_screen(&mut b, |text| text.contains("tab-two-marker")).await;
        assert!(!view_b.contains("tab-one-marker"), "{view_b}");
        assert_eq!(b.title, "second");

        // Command-line select-tab changes only the requesting viewer.
        a.send(Message::CommandLine {
            line: "select-tab 2".to_string(),
        })
        .await;
        a.wait_title("second").await;
        let view_a = wait_screen(&mut a, |text| text.contains("tab-two-marker")).await;
        assert!(!view_a.contains("tab-one-marker"), "{view_a}");
        b.send(Message::CommandLine {
            line: "select-tab 1".to_string(),
        })
        .await;
        b.wait_title("first").await;
        let view_b = wait_screen(&mut b, |text| text.contains("tab-one-marker")).await;
        assert!(!view_b.contains("tab-two-marker"), "{view_b}");
        assert_eq!(a.title, "second", "B's tab switch moved A");
        assert!(a.screen.text().contains("tab-two-marker"));

        // Next/PrevTab use the sender's tab, not the session default.
        b.send(Message::Command(Command::NextTab)).await;
        b.wait_title("second").await;
        a.send(Message::Command(Command::PrevTab)).await;
        a.wait_title("first").await;
        let view_a = wait_screen(&mut a, |text| text.contains("tab-one-marker")).await;
        assert!(!view_a.contains("tab-two-marker"), "{view_a}");
        assert_eq!(b.title, "second", "A's tab switch moved B");

        // A creates a third tab; closing tab 1 shifts both viewers' indices but keeps
        // each viewer on its own surviving tab.
        a.send(Message::Command(Command::NewTab)).await;
        a.send(Message::CommandLine {
            line: "rename-tab third".to_string(),
        })
        .await;
        a.wait_title("third").await;
        a.send(Message::Input {
            bytes: b"echo tab-three-marker\r".to_vec(),
        })
        .await;
        let view_a = wait_screen(&mut a, |text| text.contains("tab-three-marker")).await;
        assert!(!view_a.contains("tab-two-marker"), "{view_a}");

        let mut control = open_control(&endpoint).await;
        control_ok(
            &mut control,
            1,
            ControlAction::TabClose {
                session: "tabs".to_string(),
                index: 1,
            },
        )
        .await;
        let view_b = wait_screen(&mut b, |text| {
            text.contains("tab-two-marker")
                && text.contains("1:second")
                && !text.contains("1:first")
        })
        .await;
        assert!(!view_b.contains("tab-three-marker"), "{view_b}");
        assert_eq!(b.title, "second");
        let view_a = wait_screen(&mut a, |text| {
            text.contains("tab-three-marker") && text.contains("2:third")
        })
        .await;
        assert!(!view_a.contains("tab-two-marker"), "{view_a}");
        assert_eq!(a.title, "third");

        control_ok(
            &mut control,
            2,
            ControlAction::SessionKill {
                name: "tabs".to_string(),
            },
        )
        .await;
        drop((a, b));
        tokio::time::timeout(Duration::from_secs(5), handle)
            .await
            .expect("daemon exits")
            .expect("server task");
    }

    #[tokio::test]
    async fn server_viewer_tab_row_click_changes_only_clicking_viewer() {
        let mut config = default_config();
        config.tabs.format = Some("I#{index} ".to_string());
        config.tabs.current_format = Some("C#{index} ".to_string());
        let endpoint = unique_endpoint("viewer-tab-click");
        let (handle, _shared) = start_server(&endpoint, config).await;

        let mut a = ViewerClient::connect(&endpoint, "clicktabs", 30, 6, false).await;
        let mut b = ViewerClient::connect(&endpoint, "clicktabs", 30, 6, false).await;

        a.send(Message::CommandLine {
            line: "rename-tab first".to_string(),
        })
        .await;
        a.wait_title("first").await;
        b.wait_title("first").await;

        b.send(Message::Command(Command::NewTab)).await;
        b.send(Message::CommandLine {
            line: "rename-tab second".to_string(),
        })
        .await;
        b.wait_title("second").await;
        let _ = wait_screen(&mut a, |text| text.contains("C1 I2")).await;

        a.send(Message::Command(Command::NewTab)).await;
        a.send(Message::CommandLine {
            line: "rename-tab third".to_string(),
        })
        .await;
        a.wait_title("third").await;
        let _ = wait_screen(&mut a, |text| text.contains("I1 I2 C3")).await;
        let _ = wait_screen(&mut b, |text| text.contains("I1 C2 I3")).await;

        // B clicks tab 1; A stays on its own tab 3.
        b.send(Message::FocusPane { row: 0, col: 0 }).await;
        let view_b = wait_screen(&mut b, |text| text.contains("C1 I2 I3")).await;
        assert!(view_b.contains("C1 I2 I3"), "{view_b}");
        assert_eq!(b.title, "first");
        tokio::time::sleep(Duration::from_millis(50)).await;
        for message in a.drain() {
            a.record(&message);
        }
        assert_eq!(a.title, "third");
        assert!(a.screen.text().contains("I1 I2 C3"), "{}", a.screen.text());

        // A clicks tab 2; B stays on its own tab 1.
        a.send(Message::FocusPane { row: 0, col: 3 }).await;
        let view_a = wait_screen(&mut a, |text| text.contains("I1 C2 I3")).await;
        assert!(view_a.contains("I1 C2 I3"), "{view_a}");
        assert_eq!(a.title, "second");
        tokio::time::sleep(Duration::from_millis(50)).await;
        for message in b.drain() {
            b.record(&message);
        }
        assert_eq!(b.title, "first");
        assert!(b.screen.text().contains("C1 I2 I3"), "{}", b.screen.text());

        let mut control = open_control(&endpoint).await;
        control_ok(
            &mut control,
            1,
            ControlAction::SessionKill {
                name: "clicktabs".to_string(),
            },
        )
        .await;
        drop((a, b));
        tokio::time::timeout(Duration::from_secs(5), handle)
            .await
            .expect("daemon exits")
            .expect("server task");
    }

    #[tokio::test]
    async fn server_viewer_session_end_reaches_every_viewer() {
        let endpoint = unique_endpoint("viewer-end");
        let (handle, _shared) = start_server(&endpoint, default_config()).await;
        let mut a = ViewerClient::connect(&endpoint, "ending", 30, 8, false).await;
        let mut b = ViewerClient::connect(&endpoint, "ending", 30, 8, false).await;

        // Closing the last tab ends the session and disconnects every viewer (R10).
        a.send(Message::Command(Command::CloseTab)).await;
        for viewer in [&mut a, &mut b] {
            match viewer.recv_until(|m| matches!(m, Message::Error(_))).await {
                Message::Error(error) => {
                    assert_eq!(error.code, error_code::SESSION_ENDED);
                    assert_eq!(error.message, "session ended");
                }
                other => panic!("expected session ended error, got {other:?}"),
            }
        }
        drop((a, b));
        tokio::time::timeout(Duration::from_secs(5), handle)
            .await
            .expect("daemon exits")
            .expect("server task");
    }

    #[tokio::test]
    async fn server_viewer_control_list_and_protocol_guard() {
        let endpoint = unique_endpoint("viewer-guard");
        let (handle, _shared) = start_server(&endpoint, default_config()).await;

        let _a = ViewerClient::connect(&endpoint, "guarded", 30, 8, false).await;
        let mut control_stream = open_control(&endpoint).await;
        match control_ok(&mut control_stream, 1, ControlAction::SessionList).await {
            ControlValue::Sessions(infos) => {
                assert_eq!(infos.len(), 1);
                assert_eq!(infos[0].name, "guarded");
                assert!(infos[0].attached);
            }
            other => panic!("unexpected sessions: {other:?}"),
        }
        let _b = ViewerClient::connect(&endpoint, "guarded", 30, 8, false).await;

        // A wrong protocol version is rejected and leaves viewers attached (R21).
        let mut wrong = connect(&endpoint).await;
        send(
            &mut wrong,
            Message::Hello(Hello {
                version: 99,
                session: "guarded".to_string(),
                cols: 30,
                rows: 8,
                cell_metrics: CellMetrics::default(),
                viewport: ViewportMetrics::default(),
                tabs_position: tabs_position::TOP,
                kitty_graphics: false,
            }),
        )
        .await;
        match recv(&mut wrong).await.expect("version error") {
            Message::Error(error) => {
                assert_eq!(error.code, error_code::BAD_HANDSHAKE);
                assert_eq!(error.message, "unsupported protocol version 99");
            }
            other => panic!("expected error, got {other:?}"),
        }
        drop(wrong);
        match control_ok(&mut control_stream, 2, ControlAction::SessionList).await {
            ControlValue::Sessions(infos) => assert!(infos[0].attached),
            other => panic!("unexpected sessions: {other:?}"),
        }
        control_ok(
            &mut control_stream,
            3,
            ControlAction::TabList {
                session: "guarded".to_string(),
            },
        )
        .await;

        // `attached` stays true until the last viewer leaves (R20, R9).
        drop(_a);
        tokio::time::sleep(Duration::from_millis(100)).await;
        match control_ok(&mut control_stream, 4, ControlAction::SessionList).await {
            ControlValue::Sessions(infos) => assert!(infos[0].attached),
            other => panic!("unexpected sessions: {other:?}"),
        }
        drop(_b);
        wait_session_attached(&endpoint, "guarded", false).await;
        control_ok(
            &mut control_stream,
            5,
            ControlAction::SessionKill {
                name: "guarded".to_string(),
            },
        )
        .await;
        tokio::time::timeout(Duration::from_secs(5), handle)
            .await
            .expect("daemon exits")
            .expect("server task");
    }

    #[tokio::test]
    async fn server_viewer_graphics_fanout_pruning_and_late_attach() {
        use crate::graphics::StoredImage;

        let endpoint = unique_endpoint("viewer-graphics");
        let (handle, shared) = start_server(&endpoint, default_config()).await;

        let mut a = ViewerClient::connect(&endpoint, "gfx", 40, 10, true).await;
        let mut b = ViewerClient::connect(&endpoint, "gfx", 40, 10, true).await;

        let pane2 = {
            let mut manager = shared.sessions.manager().lock().await;
            let session = manager.session_mut("gfx").expect("session");
            let pane2 = session.new_pane().expect("second pane");
            assert!(
                session
                    .graphics_mut()
                    .insert_image(StoredImage {
                        id: 7,
                        generation: 1,
                        width_px: 2,
                        height_px: 2,
                        pane_id: pane2,
                        rgba: vec![1, 2, 3, 4],
                    })
                    .is_empty()
            );
            pane2
        };
        shared.notify_session("gfx");

        a.recv_until(|m| matches!(m, Message::GraphicsImage(image) if image.id == 7))
            .await;
        b.recv_until(|m| matches!(m, Message::GraphicsImage(image) if image.id == 7))
            .await;

        // Late viewer receives stored images.
        let mut c = ViewerClient::connect(&endpoint, "gfx", 40, 10, true).await;
        c.recv_until(|m| matches!(m, Message::GraphicsImage(image) if image.id == 7))
            .await;

        // Replacing the image generation in place resends it to every graphics viewer (R18).
        {
            let mut manager = shared.sessions.manager().lock().await;
            let session = manager.session_mut("gfx").expect("session");
            assert!(
                session
                    .graphics_mut()
                    .insert_image(StoredImage {
                        id: 7,
                        generation: 2,
                        width_px: 2,
                        height_px: 2,
                        pane_id: pane2,
                        rgba: vec![9, 9, 9, 9],
                    })
                    .is_empty()
            );
        }
        shared.notify_session("gfx");
        for viewer in [&mut a, &mut b, &mut c] {
            viewer
                .recv_until(|m| matches!(m, Message::GraphicsImage(image) if image.id == 7))
                .await;
        }

        // Non-graphics viewer advances its sequence without receiving graphics messages.
        let mut d = ViewerClient::connect(&endpoint, "gfx", 40, 10, false).await;
        let _ = d.drain();

        // Removing the owning pane logs a removal received by every graphics viewer.
        {
            let mut manager = shared.sessions.manager().lock().await;
            let session = manager.session_mut("gfx").expect("session");
            session.close_pane(pane2).expect("close pane");
        }
        shared.notify_session("gfx");
        for viewer in [&mut a, &mut b, &mut c] {
            viewer
                .recv_until(|m| {
                    matches!(
                        m,
                        Message::GraphicsRemove(remove)
                            if remove.image_id == 7 && remove.remove_image
                    )
                })
                .await;
        }
        d.recv_until(|m| matches!(m, Message::Cells(_) | Message::Full(_)))
            .await;
        assert!(
            d.drain().iter().all(|m| !matches!(
                m,
                Message::GraphicsImage(_) | Message::GraphicsPlace(_) | Message::GraphicsRemove(_)
            )),
            "non-graphics viewer received graphics messages"
        );

        // Every viewer advanced its sequence, so the removal log is pruned.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            let empty = shared
                .sessions
                .manager()
                .lock()
                .await
                .session("gfx")
                .expect("session")
                .graphics_removes_since(0)
                .0
                .is_empty();
            if empty {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "removal log was not pruned while a non-graphics viewer was attached"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }

        let mut control_stream = open_control(&endpoint).await;
        control_ok(
            &mut control_stream,
            1,
            ControlAction::SessionKill {
                name: "gfx".to_string(),
            },
        )
        .await;
        drop((a, b, c, d));
        tokio::time::timeout(Duration::from_secs(5), handle)
            .await
            .expect("daemon exits")
            .expect("server task");
    }

    #[tokio::test]
    async fn server_viewer_activity_applies_metric_only_size_change() {
        let endpoint = unique_endpoint("viewer-metrics");
        let (handle, shared) = start_server(&endpoint, default_config()).await;
        let mut a = ViewerClient::connect(&endpoint, "metric", 40, 10, false).await;
        let mut b = ViewerClient::connect(&endpoint, "metric", 40, 10, false).await;

        let metrics_a = CellMetrics::from_px(8, 16);
        let viewport_a = ViewportMetrics {
            width_px: 320,
            height_px: 160,
        };
        let metrics_b = CellMetrics::from_px(9, 18);
        let viewport_b = ViewportMetrics {
            width_px: 360,
            height_px: 180,
        };

        // The active viewer B resizes with the same grid size but new metrics (R6).
        b.send(Message::Resize(sodium_proto::Resize {
            cols: 40,
            rows: 10,
            cell_metrics: metrics_b,
            viewport: viewport_b,
        }))
        .await;
        wait_client_geometry(&shared, "metric", (40, 10, metrics_b, viewport_b)).await;

        // Inactive viewer A reports new metrics without changing the session (R5).
        a.send(Message::Resize(sodium_proto::Resize {
            cols: 40,
            rows: 10,
            cell_metrics: metrics_a,
            viewport: viewport_a,
        }))
        .await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(
            shared
                .sessions
                .manager()
                .lock()
                .await
                .session("metric")
                .unwrap()
                .client_geometry(),
            (40, 10, metrics_b, viewport_b)
        );

        // A becomes active; its stored metric-only geometry is applied and panes sync (R5, R6).
        a.send(Message::Input { bytes: Vec::new() }).await;
        wait_client_geometry(&shared, "metric", (40, 10, metrics_a, viewport_a)).await;
        let pty = shared
            .sessions
            .manager()
            .lock()
            .await
            .session("metric")
            .unwrap()
            .active_pane()
            .pty()
            .size()
            .expect("pty size");
        assert_eq!(pty, (40, 9));

        let mut control_stream = open_control(&endpoint).await;
        control_ok(
            &mut control_stream,
            1,
            ControlAction::SessionKill {
                name: "metric".to_string(),
            },
        )
        .await;
        drop((a, b));
        tokio::time::timeout(Duration::from_secs(5), handle)
            .await
            .expect("daemon exits")
            .expect("server task");
    }

    async fn wait_client_geometry(
        shared: &Shared,
        name: &str,
        expected: (u16, u16, CellMetrics, ViewportMetrics),
    ) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            let geometry = {
                let manager = shared.sessions.manager().lock().await;
                manager
                    .session(name)
                    .map(|session| session.client_geometry())
            };
            if geometry == Some(expected) {
                return;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "timed out waiting for geometry {expected:?} on '{name}', got {geometry:?}"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    #[tokio::test]
    async fn server_viewer_rename_reload_and_tabs_position_reach_all() {
        let dir = std::env::temp_dir().join(format!(
            "sodium-viewer-reload-{}-{}",
            std::process::id(),
            next_id()
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let config_path = dir.join("config.toml");
        std::fs::write(&config_path, reload_config_text("Z", 3)).expect("write config");
        let initial = Config::load_from(&config_path).expect("initial config");
        let endpoint = unique_endpoint("viewer-reload");
        let loader_path = config_path.clone();
        let (handle, shared) =
            start_server_with_reload(&endpoint, initial, move || Config::load_from(&loader_path))
                .await;

        let mut a = ViewerClient::connect(&endpoint, "alpha", 40, 8, false).await;
        let mut b = ViewerClient::connect(&endpoint, "alpha", 50, 10, false).await;

        // Rename reaches every viewer and keeps both attached (R11).
        a.send(Message::CommandLine {
            line: "rename-session beta".to_string(),
        })
        .await;
        match a
            .recv_until(|m| matches!(m, Message::SessionRenamed { .. }))
            .await
        {
            Message::SessionRenamed { name } => assert_eq!(name, "beta"),
            other => panic!("expected SessionRenamed, got {other:?}"),
        }
        match b
            .recv_until(|m| matches!(m, Message::SessionRenamed { .. }))
            .await
        {
            Message::SessionRenamed { name } => assert_eq!(name, "beta"),
            other => panic!("expected SessionRenamed, got {other:?}"),
        }
        assert!(
            shared
                .sessions
                .manager()
                .lock()
                .await
                .session("beta")
                .unwrap()
                .is_attached()
        );

        // Config reload reaches every viewer (R12).
        std::fs::write(&config_path, reload_config_text("Y", 2)).expect("write config");
        a.send(Message::CommandLine {
            line: "reload-config".to_string(),
        })
        .await;
        a.recv_until(|m| matches!(m, Message::ReloadConfig)).await;
        b.recv_until(|m| matches!(m, Message::ReloadConfig)).await;

        // Tabs position is session-global and wakes every viewer (R19).
        b.send(Message::TabsPosition {
            position: tabs_position::BOTTOM,
        })
        .await;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            let position = shared
                .sessions
                .manager()
                .lock()
                .await
                .session("beta")
                .unwrap()
                .tabs_position();
            if position == TabsPosition::Bottom {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "tabs position not applied"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        a.recv_until(|m| matches!(m, Message::Cells(_) | Message::Full(_)))
            .await;

        let mut control_stream = open_control(&endpoint).await;
        control_ok(
            &mut control_stream,
            1,
            ControlAction::SessionKill {
                name: "beta".to_string(),
            },
        )
        .await;
        drop(a);
        drop(b);
        tokio::time::timeout(Duration::from_secs(5), handle)
            .await
            .expect("daemon exits")
            .expect("server task");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn server_handshake_version_and_errors() {
        let endpoint = unique_endpoint("handshake");
        let (handle, _shared) = start_server(&endpoint, default_config()).await;

        let mut stream = connect(&endpoint).await;
        send(
            &mut stream,
            Message::Hello(Hello {
                version: 99,
                session: "default".to_string(),
                cols: 80,
                rows: 24,
                cell_metrics: CellMetrics::default(),
                viewport: ViewportMetrics::default(),
                tabs_position: tabs_position::TOP,
                kitty_graphics: false,
            }),
        )
        .await;
        match recv(&mut stream).await.expect("version error") {
            Message::Error(error) => {
                assert_eq!(error.code, error_code::BAD_HANDSHAKE);
                assert_eq!(error.message, "unsupported protocol version 99");
            }
            other => panic!("expected error, got {other:?}"),
        }
        drop(stream);

        let mut control_hello = connect(&endpoint).await;
        send(&mut control_hello, Message::ControlHello { version: 42 }).await;
        match recv(&mut control_hello)
            .await
            .expect("control version error")
        {
            Message::Error(error) => {
                assert_eq!(error.code, error_code::BAD_HANDSHAKE);
                assert_eq!(error.message, "unsupported protocol version 42");
            }
            other => panic!("expected error, got {other:?}"),
        }
        drop(control_hello);

        let mut garbage = connect(&endpoint).await;
        let mut frame = Vec::new();
        frame.extend_from_slice(&(MAX_FRAME_LEN as u32 + 1).to_be_bytes());
        let _ = garbage.write_all(&frame).await;
        match recv(&mut garbage).await.expect("oversized error") {
            Message::Error(error) => {
                assert_eq!(error.code, error_code::INVALID_MESSAGE);
                assert_eq!(error.message, "oversized frame");
            }
            other => panic!("expected error, got {other:?}"),
        }
        drop(garbage);

        let mut control_stream = open_control(&endpoint).await;
        let result = control(
            &mut control_stream,
            1,
            ControlAction::PaneList {
                session: "missing".to_string(),
            },
        )
        .await;
        assert!(!result.ok);
        assert_eq!(result.error.as_deref(), Some("session 'missing' not found"));
        let result = control(
            &mut control_stream,
            2,
            ControlAction::SessionNew {
                name: "bad name".to_string(),
            },
        )
        .await;
        assert!(!result.ok);
        assert_eq!(
            result.error.as_deref(),
            Some("session name 'bad name' is invalid")
        );

        // Daemon with no session stays alive until one is created and then closed.
        let mut c = open_control(&endpoint).await;
        control_ok(
            &mut c,
            3,
            ControlAction::SessionNew {
                name: "solo".to_string(),
            },
        )
        .await;
        control_ok(
            &mut c,
            4,
            ControlAction::SessionKill {
                name: "solo".to_string(),
            },
        )
        .await;
        tokio::time::timeout(Duration::from_secs(5), handle)
            .await
            .expect("daemon exits after last session")
            .expect("server task");
    }

    #[tokio::test]
    async fn server_control_actions_and_control_while_attached() {
        let endpoint = unique_endpoint("control");
        let (handle, shared) = start_server(&endpoint, default_config()).await;
        let mut control_stream = open_control(&endpoint).await;
        assert_eq!(
            control_ok(
                &mut control_stream,
                1,
                ControlAction::SessionNew {
                    name: "work".to_string(),
                }
            )
            .await,
            ControlValue::None
        );
        let list = control_ok(&mut control_stream, 2, ControlAction::SessionList).await;
        assert_eq!(
            list,
            ControlValue::Sessions(vec![sodium_proto::SessionInfo {
                name: "work".to_string(),
                panes: 1,
                attached: false,
            }])
        );
        let pane1 = match control_ok(
            &mut control_stream,
            3,
            ControlAction::PaneList {
                session: "work".to_string(),
            },
        )
        .await
        {
            ControlValue::Panes(panes) => panes[0].id,
            other => panic!("expected panes, got {other:?}"),
        };
        let tab_new = control_ok(
            &mut control_stream,
            4,
            ControlAction::TabNew {
                session: "work".to_string(),
            },
        )
        .await;
        let ControlValue::TabPane {
            tab: 2,
            pane: pane2,
        } = tab_new
        else {
            panic!("unexpected tab new: {tab_new:?}");
        };
        let tabs = control_ok(
            &mut control_stream,
            5,
            ControlAction::TabList {
                session: "work".to_string(),
            },
        )
        .await;
        assert_eq!(
            tabs,
            ControlValue::Tabs(vec![
                sodium_proto::TabInfo {
                    index: 1,
                    active: false,
                    panes: 1
                },
                sodium_proto::TabInfo {
                    index: 2,
                    active: true,
                    panes: 1
                },
            ])
        );
        let pane_new = control_ok(
            &mut control_stream,
            6,
            ControlAction::PaneNew {
                session: "work".to_string(),
            },
        )
        .await;
        let ControlValue::Pane(pane3) = pane_new else {
            panic!("expected pane, got {pane_new:?}");
        };
        assert!(pane3 > pane2);

        // Control while an attached client exists; control does not consume the slot.
        let mut attached = connect(&endpoint).await;
        attach(&mut attached, "work", 60, 12, false).await;
        let list = control_ok(&mut control_stream, 7, ControlAction::SessionList).await;
        match list {
            ControlValue::Sessions(infos) => assert!(infos[0].attached),
            other => panic!("unexpected list: {other:?}"),
        }
        assert_eq!(
            control_ok(
                &mut control_stream,
                8,
                ControlAction::PaneSelect {
                    session: "work".to_string(),
                    pane: pane1,
                },
            )
            .await,
            ControlValue::None
        );
        // Control select wakes the attached client with updated frames.
        let _ = recv_until(&mut attached, |m| {
            matches!(m, Message::Full(_) | Message::Cells(_))
        })
        .await;
        // Another viewer can attach alongside `attached`.
        let mut busy = connect(&endpoint).await;
        attach(&mut busy, "work", 60, 12, false).await;
        drop(busy);

        // Pane input run and key through control.
        let run = crate::control::run_input("echo server-control-run");
        assert_eq!(
            control_ok(
                &mut control_stream,
                9,
                ControlAction::PaneInput {
                    session: "work".to_string(),
                    pane: Some(pane1),
                    bytes: run,
                },
            )
            .await,
            ControlValue::None
        );
        wait_text(&shared, "work", Some(pane1), "server-control-run").await;
        control_ok(
            &mut control_stream,
            10,
            ControlAction::PaneInput {
                session: "work".to_string(),
                pane: Some(pane1),
                bytes: b"echo server-control-key".to_vec(),
            },
        )
        .await;
        control_ok(
            &mut control_stream,
            11,
            ControlAction::PaneKey {
                session: "work".to_string(),
                pane: Some(pane1),
                mods: Mods::default(),
                key: KeyCode::Enter,
            },
        )
        .await;
        wait_text(&shared, "work", Some(pane1), "server-control-key").await;

        let result = control(
            &mut control_stream,
            12,
            ControlAction::PaneCapture {
                session: "work".to_string(),
                pane: Some(pane1),
                lines: Some(5),
            },
        )
        .await;
        assert!(result.ok);
        match result.value {
            ControlValue::Text(text) => assert!(text.contains("server-control-key"), "{text}"),
            other => panic!("expected capture text, got {other:?}"),
        }
        let result = control(
            &mut control_stream,
            13,
            ControlAction::PaneCapture {
                session: "work".to_string(),
                pane: Some(pane1),
                lines: Some(0),
            },
        )
        .await;
        assert!(!result.ok);
        assert_eq!(
            result.error.as_deref(),
            Some("capture lines must be between 1 and 10000")
        );

        // Killing the session disconnects the attached client with code 7.
        assert_eq!(
            control_ok(
                &mut control_stream,
                14,
                ControlAction::SessionKill {
                    name: "work".to_string(),
                },
            )
            .await,
            ControlValue::None
        );
        match recv_until(&mut attached, |m| matches!(m, Message::Error(_))).await {
            Message::Error(error) => {
                assert_eq!(error.code, error_code::SESSION_ENDED);
                assert_eq!(error.message, "session ended");
            }
            other => panic!("expected session ended error, got {other:?}"),
        }
        let _ = attached;
        tokio::time::timeout(Duration::from_secs(5), handle)
            .await
            .expect("daemon exits after last session")
            .expect("server task");
        #[cfg(unix)]
        assert!(!endpoint.exists());
    }

    #[test]
    fn server_view_plan_coalesces_dirty_rows_and_falls_back_to_full() {
        let grid = |cells: Vec<&str>| ComposedGrid {
            cols: cells.len() as u16,
            rows: 1,
            cells: cells
                .into_iter()
                .enumerate()
                .map(|(col, text)| Cell {
                    text: text.to_string(),
                    width: 1,
                    fg: sodium_proto::Color::Default,
                    bg: sodium_proto::Color::Default,
                    attrs: col as u16,
                })
                .collect(),
            cursor: None,
        };
        let previous = grid(vec!["a", "b"]);
        let same = grid(vec!["a", "b"]);
        assert_eq!(
            plan_view(Some(&previous), &same),
            ViewPlan::Cells(Vec::new())
        );
        let changed = grid(vec!["a", "c"]);
        assert_eq!(
            plan_view(Some(&previous), &changed),
            ViewPlan::Cells(vec![RowUpdate {
                row: 0,
                col: 1,
                cells: vec![changed.cells[1].clone()],
            }])
        );
        assert_eq!(plan_view(None, &changed), ViewPlan::Full);

        let make_grid = |rows: usize, changed_row: Option<usize>| ComposedGrid {
            cols: 1,
            rows: rows as u16,
            cells: (0..rows)
                .map(|row| Cell {
                    text: if Some(row) == changed_row {
                        "x".to_string()
                    } else {
                        ".".to_string()
                    },
                    width: 1,
                    fg: sodium_proto::Color::Default,
                    bg: sodium_proto::Color::Default,
                    attrs: 0,
                })
                .collect(),
            cursor: None,
        };
        let previous_rows = make_grid(4, None);
        let changed_rows = make_grid(4, Some(1));
        assert_eq!(
            plan_view(Some(&previous_rows), &changed_rows),
            ViewPlan::Cells(vec![RowUpdate {
                row: 1,
                col: 0,
                cells: changed_rows.cells[1..2].to_vec(),
            }])
        );
        let tall = make_grid(6, None);
        assert!(matches!(
            plan_view(Some(&tall), &make_grid(6, Some(0))),
            ViewPlan::Cells(_)
        ));
        // Changed rows stay Cells updates so the client still repaints only dirty rows.
        let mut mutated = tall.clone();
        for row in 0..4 {
            mutated.cells[row].text = "x".to_string();
        }
        assert_eq!(
            plan_view(Some(&tall), &mutated),
            ViewPlan::Cells(
                (0..4)
                    .map(|row| RowUpdate {
                        row,
                        col: 0,
                        cells: vec![mutated.cells[row as usize].clone()],
                    })
                    .collect()
            )
        );
        // Dimension change -> Full fallback.
        assert_eq!(plan_view(Some(&tall), &make_grid(5, None)), ViewPlan::Full);
    }

    #[test]
    fn server_graphics_place_diff_emits_remove_and_replaces() {
        let grid = ComposedGrid {
            cols: 1,
            rows: 1,
            cells: vec![blank_cell()],
            cursor: None,
        };
        let old = vec![GraphicsPlace {
            image_id: 7,
            placement_id: 1,
            row: 1,
            col: 0,
            cols: 2,
            rows: 2,
            off_x_px: 0,
            off_y_px: 0,
            pixel_width: 20,
            pixel_height: 32,
            source_x: 0,
            source_y: 0,
            source_width: 20,
            source_height: 32,
            z: 0,
            layer: sodium_proto::GraphicsLayer::BelowText,
        }];
        let moved = vec![GraphicsPlace {
            image_id: 7,
            placement_id: 1,
            row: 2,
            col: 0,
            cols: 2,
            rows: 2,
            off_x_px: 0,
            off_y_px: 0,
            pixel_width: 20,
            pixel_height: 32,
            source_x: 0,
            source_y: 0,
            source_width: 20,
            source_height: 32,
            z: 0,
            layer: sodium_proto::GraphicsLayer::BelowText,
        }];
        let messages = build_view_messages(&ViewUpdate {
            kitty_graphics: true,
            last_grid: None,
            last_cursor: None,
            last_places: &old,
            grid: &grid,
            removes: Vec::new(),
            images: Vec::new(),
            places: moved,
        });
        assert!(matches!(messages[0], Message::Full(_)));
        assert!(messages.iter().any(|m| matches!(
            m,
            Message::GraphicsRemove(GraphicsRemove {
                image_id: 7,
                placement_id: None,
                remove_image: false
            })
        )));
        assert!(
            messages
                .iter()
                .any(|m| matches!(m, Message::GraphicsPlace(p) if p.row == 2))
        );
        let no_graphics = build_view_messages(&ViewUpdate {
            kitty_graphics: false,
            last_grid: None,
            last_cursor: None,
            last_places: &old,
            grid: &grid,
            removes: Vec::new(),
            images: Vec::new(),
            places: Vec::new(),
        });
        assert!(
            no_graphics
                .iter()
                .all(|m| !matches!(m, Message::GraphicsPlace(_) | Message::GraphicsRemove(_)))
        );
    }

    #[tokio::test]
    async fn server_upload_result_path_and_cap() {
        let endpoint = unique_endpoint("upload");
        let dir = std::env::temp_dir().join(format!("sodium-upload-{}", next_id()));
        std::fs::create_dir_all(&dir).expect("upload dir");
        let mut config = Config::default();
        config.upload.remote_dir = dir.to_string_lossy().to_string();
        config.upload.max_mb = 1;
        let (handle, _shared) = start_server(&endpoint, config).await;
        let mut stream = connect(&endpoint).await;
        attach(&mut stream, "up", 60, 12, false).await;

        let data = b"hello-upload";
        let digest: [u8; 32] = Sha256::digest(data).into();
        send(
            &mut stream,
            Message::UploadStart(sodium_proto::UploadStart {
                id: 1,
                name: "notes.txt".to_string(),
                sha256: digest,
                len: data.len() as u64,
            }),
        )
        .await;
        send(
            &mut stream,
            Message::UploadChunk {
                id: 1,
                bytes: data.to_vec(),
            },
        )
        .await;
        send(&mut stream, Message::UploadEnd { id: 1 }).await;
        let message = recv_until(&mut stream, |m| matches!(m, Message::UploadResult(_))).await;
        let Message::UploadResult(result) = message else {
            unreachable!();
        };
        assert!(result.ok, "upload failed: {}", result.message);
        let path = std::path::PathBuf::from(&result.message);
        assert_eq!(std::fs::read(&path).expect("uploaded file"), data);
        let entries: Vec<_> = std::fs::read_dir(&dir)
            .expect("read dir")
            .filter_map(Result::ok)
            .collect();
        assert_eq!(entries.len(), 1, "temp file must be gone");

        send(
            &mut stream,
            Message::UploadStart(sodium_proto::UploadStart {
                id: 2,
                name: "too-big.bin".to_string(),
                sha256: [0u8; 32],
                len: 2 * 1024 * 1024,
            }),
        )
        .await;
        let message = recv_until(&mut stream, |m| matches!(m, Message::UploadResult(_))).await;
        match message {
            Message::UploadResult(result) => {
                assert!(!result.ok);
                assert_eq!(result.message, "upload too large");
            }
            other => panic!("unexpected: {other:?}"),
        }

        let mut control_stream = open_control(&endpoint).await;
        control_ok(
            &mut control_stream,
            1,
            ControlAction::SessionKill {
                name: "up".to_string(),
            },
        )
        .await;
        tokio::time::timeout(Duration::from_secs(5), handle)
            .await
            .expect("daemon exits")
            .expect("server task");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn server_resize_metrics_apply_before_first_split() {
        let endpoint = unique_endpoint("metrics");
        let (handle, shared) = start_server(&endpoint, default_config()).await;
        let mut stream = connect(&endpoint).await;
        attach(&mut stream, "metrics", 150, 38, false).await;

        send(
            &mut stream,
            Message::Resize(sodium_proto::Resize {
                cols: 150,
                rows: 38,
                cell_metrics: CellMetrics::from_px(9, 18),
                viewport: ViewportMetrics {
                    width_px: 1350,
                    height_px: 697,
                },
            }),
        )
        .await;
        recv_until(&mut stream, |m| {
            matches!(m, Message::Cells(_) | Message::Full(_))
        })
        .await;
        let mut control_stream = open_control(&endpoint).await;
        send(&mut stream, Message::Command(Command::NewPane)).await;
        wait_panes_state(&mut control_stream, "metrics", |panes| panes.len() == 2).await;
        recv_until(&mut stream, |m| {
            matches!(m, Message::Cells(_) | Message::Full(_))
        })
        .await;
        send(&mut stream, Message::Command(Command::NewPane)).await;
        wait_panes_state(&mut control_stream, "metrics", |panes| panes.len() == 3).await;
        recv_until(&mut stream, |m| {
            matches!(m, Message::Cells(_) | Message::Full(_))
        })
        .await;
        {
            let manager = shared.sessions.manager().lock().await;
            let session = manager.session("metrics").expect("session");
            // 150x38 with 9x18 cells in a 1350x697 px viewport: first split is
            // left/right (74 and 75 cols), then the 75x37 right pane's rendered
            // share is 675x678.7 px (portrait), so the second split goes below.
            assert_eq!(session.pane(1).unwrap().pty().size().unwrap(), (74, 37));
            assert_eq!(session.pane(2).unwrap().pty().size().unwrap(), (75, 18));
            assert_eq!(session.pane(3).unwrap().pty().size().unwrap(), (75, 18));
        }
        send(&mut stream, Message::Command(Command::CloseTab)).await;
        match recv_until(&mut stream, |m| matches!(m, Message::Error(_))).await {
            Message::Error(error) => {
                assert_eq!(error.code, error_code::SESSION_ENDED);
            }
            other => panic!("unexpected frame: {other:?}"),
        }
        tokio::time::timeout(Duration::from_secs(5), handle)
            .await
            .expect("daemon exits")
            .expect("server task");
    }

    #[tokio::test]
    async fn server_failed_pane_command_notifies_without_closing_viewer() {
        let endpoint = unique_endpoint("command-notice");
        let (handle, shared) = start_server(&endpoint, default_config()).await;
        let mut viewer = ViewerClient::connect(&endpoint, "tiny", 2, 3, false).await;

        viewer.send(Message::Command(Command::NewPane)).await;
        let result = viewer
            .recv_until(|m| matches!(m, Message::CommandResult { .. }))
            .await;
        let Message::CommandResult {
            ok,
            message,
            detach,
        } = result
        else {
            panic!("expected CommandResult");
        };
        assert!(!ok);
        assert_eq!(message, "no room for a new pane");
        assert!(!detach);

        viewer
            .send(Message::CommandLine {
                line: "rename-tab tiny".to_string(),
            })
            .await;
        let result = viewer
            .recv_until(|m| matches!(m, Message::CommandResult { .. }))
            .await;
        let Message::CommandResult { ok, .. } = result else {
            panic!("expected CommandResult");
        };
        assert!(
            ok,
            "viewer must stay attached after a rejected pane command"
        );
        assert_eq!(
            shared
                .sessions
                .manager()
                .lock()
                .await
                .session("tiny")
                .expect("session")
                .tabs()[0]
                .title(),
            "tiny"
        );

        let mut control_stream = open_control(&endpoint).await;
        control_ok(
            &mut control_stream,
            1,
            ControlAction::SessionKill {
                name: "tiny".to_string(),
            },
        )
        .await;
        drop(viewer);
        tokio::time::timeout(Duration::from_secs(5), handle)
            .await
            .expect("daemon exits")
            .expect("server task");
    }

    #[tokio::test]
    async fn server_resize_scroll_and_commands() {
        let endpoint = unique_endpoint("commands");
        let (handle, shared) = start_server(&endpoint, default_config()).await;
        let mut stream = connect(&endpoint).await;
        attach(&mut stream, "cmd", 40, 10, false).await;

        send(
            &mut stream,
            Message::Resize(sodium_proto::Resize {
                cols: 50,
                rows: 12,
                cell_metrics: CellMetrics::default(),
                viewport: ViewportMetrics::default(),
            }),
        )
        .await;
        let frame = recv_until(
            &mut stream,
            |m| matches!(m, Message::Full(f) if f.cols == 50 && f.rows == 12),
        )
        .await;
        assert!(matches!(frame, Message::Full(_)));

        let mut control_stream = open_control(&endpoint).await;
        send(&mut stream, Message::Command(Command::NewTab)).await;
        let tabs = wait_tabs_state(&mut control_stream, "cmd", |tabs| {
            tabs.len() == 2 && tabs[1].active
        })
        .await;
        assert_eq!(tabs.len(), 2);
        send(&mut stream, Message::Command(Command::NewPane)).await;
        let panes = wait_panes_state(&mut control_stream, "cmd", |panes| {
            panes.len() == 3 && panes.iter().filter(|pane| pane.tab_index == 2).count() == 2
        })
        .await;
        let focused_before = panes
            .iter()
            .find(|pane| pane.tab_index == 2 && pane.focused)
            .unwrap()
            .id;
        send(&mut stream, Message::Command(Command::FocusPaneLeft)).await;
        wait_panes_state(&mut control_stream, "cmd", |panes| {
            panes
                .iter()
                .any(|pane| pane.tab_index == 2 && pane.focused && pane.id != focused_before)
        })
        .await;
        send(&mut stream, Message::Command(Command::FocusPaneRight)).await;
        wait_panes_state(&mut control_stream, "cmd", |panes| {
            panes
                .iter()
                .any(|pane| pane.tab_index == 2 && pane.focused && pane.id == focused_before)
        })
        .await;
        send(&mut stream, Message::Command(Command::NextPane)).await;
        let panes = wait_panes_state(&mut control_stream, "cmd", |panes| {
            panes
                .iter()
                .find(|pane| pane.tab_index == 2 && pane.focused)
                .is_some_and(|pane| pane.id != focused_before)
        })
        .await;
        assert!(panes.iter().any(|pane| pane.tab_index == 2));
        send(&mut stream, Message::Command(Command::PrevTab)).await;
        wait_tabs_state(&mut control_stream, "cmd", |tabs| {
            tabs.len() == 2 && tabs[0].active
        })
        .await;
        send(&mut stream, Message::Command(Command::NextTab)).await;
        wait_tabs_state(&mut control_stream, "cmd", |tabs| {
            tabs.len() == 2 && tabs[1].active
        })
        .await;
        send(&mut stream, Message::Command(Command::SelectTab(1))).await;
        wait_tabs_state(&mut control_stream, "cmd", |tabs| {
            tabs.len() == 2 && tabs[0].active
        })
        .await;
        // Close the single pane of tab 1; tab 2 remains with its two panes.
        send(&mut stream, Message::Command(Command::ClosePane)).await;
        let tabs = wait_tabs_state(&mut control_stream, "cmd", |tabs| {
            tabs.len() == 1 && tabs[0].panes == 2
        })
        .await;
        assert_eq!(tabs[0].panes, 2);

        // Generate scrollback with shell output, scroll the viewport and observe a view update.
        let active_pane = {
            let manager = shared.sessions.manager().lock().await;
            manager.session("cmd").unwrap().active_pane_id()
        };
        for index in 1..=10 {
            control_ok(
                &mut control_stream,
                10 + index,
                ControlAction::PaneInput {
                    session: "cmd".to_string(),
                    pane: Some(active_pane),
                    bytes: crate::control::run_input(&format!("echo scroll-{index}")),
                },
            )
            .await;
        }
        {
            // Keep consuming attached view frames while the shell runs so a slow test reader
            // cannot block the server's attached read loop before the Scroll request arrives.
            let wait = wait_text(&shared, "cmd", Some(active_pane), "scroll-10");
            tokio::pin!(wait);
            loop {
                tokio::select! {
                    biased;
                    _ = &mut wait => break,
                    message = read_client_message(&mut stream) => {
                        if message.is_err() || message.is_ok_and(|message| message.is_none()) {
                            break;
                        }
                    }
                }
            }
        }
        // Wait for the shell to finish the last command and return to its prompt before scrolling;
        // matching only the echoed command text can race with later prompt output resetting the
        // viewport under load.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
        loop {
            let text = {
                let mut manager = shared.sessions.manager().lock().await;
                let session = manager.session_mut("cmd").expect("session");
                pane_text(session, active_pane)
            };
            let output_seen = text.lines().any(|line| line == "scroll-10");
            let prompt_seen = text
                .lines()
                .rev()
                .find(|line| !line.is_empty())
                .is_some_and(|line| {
                    let line = line.trim_end();
                    line.ends_with('>') || line.ends_with('$') || line.ends_with('#')
                });
            if output_seen && prompt_seen {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "timed out waiting for scroll-10 prompt, viewport: {text:?}"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let before = control_ok(
            &mut control_stream,
            30,
            ControlAction::PaneCapture {
                session: "cmd".to_string(),
                pane: Some(active_pane),
                lines: None,
            },
        )
        .await;
        let before = match before {
            ControlValue::Text(text) => text,
            other => panic!("unexpected capture: {other:?}"),
        };
        send(&mut stream, Message::Scroll { delta_lines: 3 }).await;
        let after = control_ok(
            &mut control_stream,
            31,
            ControlAction::PaneCapture {
                session: "cmd".to_string(),
                pane: Some(active_pane),
                lines: None,
            },
        )
        .await;
        assert_eq!(
            after,
            ControlValue::Text(before),
            "per-viewer scroll must leave the shared terminal at the bottom"
        );
        let frame = tokio::time::timeout(
            Duration::from_secs(15),
            recv_until(&mut stream, |m| {
                matches!(m, Message::Cells(_) | Message::Full(_))
            }),
        )
        .await
        .expect("scroll view update");
        assert!(matches!(frame, Message::Cells(_) | Message::Full(_)));

        // Closing the last tab ends the session and sends code 7.
        send(&mut stream, Message::Command(Command::CloseTab)).await;
        match recv_until(&mut stream, |m| matches!(m, Message::Error(_))).await {
            Message::Error(error) => {
                assert_eq!(error.code, error_code::SESSION_ENDED);
                assert_eq!(error.message, "session ended");
            }
            other => panic!("unexpected frame: {other:?}"),
        }
        tokio::time::timeout(Duration::from_secs(5), handle)
            .await
            .expect("daemon exits")
            .expect("server task");
    }

    #[tokio::test]
    async fn server_resize_and_swap_commands_and_control() {
        let endpoint = unique_endpoint("resize-swap");
        let (handle, shared) = start_server(&endpoint, default_config()).await;
        let mut stream = connect(&endpoint).await;
        attach(&mut stream, "rs", 50, 12, false).await;
        let mut control_stream = open_control(&endpoint).await;
        let first = match control_ok(
            &mut control_stream,
            1,
            ControlAction::PaneList {
                session: "rs".to_string(),
            },
        )
        .await
        {
            ControlValue::Panes(panes) => panes[0].id,
            other => panic!("expected Panes, got {other:?}"),
        };
        let second = match control_ok(
            &mut control_stream,
            2,
            ControlAction::PaneNew {
                session: "rs".to_string(),
            },
        )
        .await
        {
            ControlValue::Pane(pane) => pane,
            other => panic!("expected Pane, got {other:?}"),
        };
        let layout_state = {
            let manager = shared.sessions.manager().lock().await;
            let session = manager.session("rs").unwrap();
            (
                session.tab(0).unwrap().layout().leaves(),
                session.pane(first).unwrap().pty().size().unwrap(),
                session.pane(second).unwrap().pty().size().unwrap(),
            )
        };
        assert_eq!(layout_state, (vec![first, second], (24, 11), (25, 11)));

        assert_eq!(
            control_ok(
                &mut control_stream,
                3,
                ControlAction::PaneResize {
                    session: "rs".to_string(),
                    pane: Some(first),
                    direction: PaneResizeDirection::Right,
                    cells: 5,
                },
            )
            .await,
            ControlValue::None
        );
        let resized = {
            let manager = shared.sessions.manager().lock().await;
            let session = manager.session("rs").unwrap();
            (
                session.pane(first).unwrap().pty().size().unwrap(),
                session.pane(second).unwrap().pty().size().unwrap(),
            )
        };
        assert_eq!(resized, ((29, 11), (20, 11)));

        assert_eq!(
            control_ok(
                &mut control_stream,
                4,
                ControlAction::PaneSwap {
                    session: "rs".to_string(),
                    pane: Some(first),
                    direction: PaneSwapDirection::Down,
                },
            )
            .await,
            ControlValue::None
        );
        let swapped = {
            let manager = shared.sessions.manager().lock().await;
            let session = manager.session("rs").unwrap();
            (
                session.tab(0).unwrap().layout().leaves(),
                session.pane(first).unwrap().pty().size().unwrap(),
                session.pane(second).unwrap().pty().size().unwrap(),
            )
        };
        assert_eq!(swapped, (vec![second, first], (20, 11), (29, 11)));

        send(
            &mut stream,
            Message::Command(Command::ResizePane {
                direction: PaneResizeDirection::Left,
                cells: 2,
            }),
        )
        .await;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            let sizes = {
                let manager = shared.sessions.manager().lock().await;
                let session = manager.session("rs").unwrap();
                (
                    session.pane(first).unwrap().pty().size().unwrap(),
                    session.pane(second).unwrap().pty().size().unwrap(),
                )
            };
            if sizes == ((22, 11), (27, 11)) {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "timed out waiting for resize command, sizes: {sizes:?}"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }

        send(
            &mut stream,
            Message::Command(Command::SwapPane {
                direction: PaneSwapDirection::Up,
            }),
        )
        .await;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            let state = {
                let manager = shared.sessions.manager().lock().await;
                let session = manager.session("rs").unwrap();
                (
                    session.tab(0).unwrap().layout().leaves(),
                    session.pane(first).unwrap().pty().size().unwrap(),
                    session.pane(second).unwrap().pty().size().unwrap(),
                )
            };
            if state == (vec![first, second], (27, 11), (22, 11)) {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "timed out waiting for swap command, state: {state:?}"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }

        control_ok(
            &mut control_stream,
            5,
            ControlAction::SessionKill {
                name: "rs".to_string(),
            },
        )
        .await;
        drop(stream);
        drop(control_stream);
        tokio::time::timeout(Duration::from_secs(5), handle)
            .await
            .expect("daemon exits")
            .expect("server task");
    }

    #[tokio::test]
    async fn server_status_row_uses_configured_templates() {
        let mut config = default_config();
        config.status.left = "L".to_string();
        config.status.right = "#{session}:#{tab_index}:#{tab}".to_string();
        let endpoint = unique_endpoint("status");
        let (handle, _shared) = start_server(&endpoint, config).await;
        let mut stream = connect(&endpoint).await;
        send(
            &mut stream,
            Message::Hello(Hello {
                version: PROTOCOL_VERSION,
                session: "stat".to_string(),
                cols: 40,
                rows: 6,
                cell_metrics: CellMetrics::default(),
                viewport: ViewportMetrics::default(),
                tabs_position: tabs_position::TOP,
                kitty_graphics: false,
            }),
        )
        .await;
        let full = match recv(&mut stream).await.expect("hello reply") {
            Message::HelloOk(_) => recv_until(&mut stream, |m| matches!(m, Message::Full(_))).await,
            other => panic!("unexpected hello reply: {other:?}"),
        };
        let Message::Full(full) = full else {
            panic!("expected Full");
        };
        let row: String = full.cells[..40]
            .iter()
            .filter(|cell| cell.width != 0)
            .map(|cell| cell.text.as_str())
            .collect();
        let row = row.trim_end();
        assert!(row.starts_with("L 1:"), "{row:?}");
        assert!(row.contains("stat:1:1:"), "{row:?}");

        let mut control_stream = open_control(&endpoint).await;
        control_ok(
            &mut control_stream,
            1,
            ControlAction::SessionKill {
                name: "stat".to_string(),
            },
        )
        .await;
        drop(stream);
        tokio::time::timeout(Duration::from_secs(5), handle)
            .await
            .expect("daemon exits")
            .expect("server task");
    }

    #[tokio::test]
    async fn server_copy_mode_yank_is_private_and_supports_char_line_and_blocks() {
        use sodium_proto::CopyModeAction as Copy;

        let endpoint = unique_endpoint("copy-mode");
        let (handle, shared) = start_server(&endpoint, default_config()).await;
        let mut viewer = ViewerClient::connect(&endpoint, "copy", 40, 8, false).await;
        let mut other = ViewerClient::connect(&endpoint, "copy", 40, 8, false).await;

        // Wait for the shell's startup output, then install deterministic scrollback.
        let pane = {
            let manager = shared.sessions.manager().lock().await;
            manager.session("copy").expect("session").active_pane_id()
        };
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            let text = {
                let mut manager = shared.sessions.manager().lock().await;
                pane_text(manager.session_mut("copy").expect("session"), pane)
            };
            if !text.trim().is_empty() {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "shell prompt timeout"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        {
            let mut manager = shared.sessions.manager().lock().await;
            let session = manager.session_mut("copy").expect("session");
            session
                .pane_mut(pane)
                .unwrap()
                .terminal_mut()
                .feed(b"\x1b[2J\x1b[Halpha\r\nbravo\r\ncharlie\r\ndelta");
        }
        shared.notify_session("copy");
        let _ = viewer.recv_view().await;
        let _ = other.recv_view().await;

        viewer.send(Message::Command(Command::CopyMode)).await;
        assert_eq!(
            viewer
                .recv_until(|m| matches!(m, Message::CopyMode { .. }))
                .await,
            Message::CopyMode { active: true }
        );
        for action in [
            Copy::HistoryTop,
            Copy::LineStart,
            Copy::BeginSelection,
            Copy::Down,
            Copy::LineEnd,
        ] {
            viewer.send(Message::CopyModeAction(action)).await;
        }
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            let selected = viewer
                .screen
                .cells
                .iter()
                .any(|cell| cell.attrs & sodium_proto::attrs::SELECTION != 0);
            if selected {
                break;
            }
            let message = viewer.recv().await.expect("copy view");
            match message {
                Message::Full(full) => viewer.screen.apply(&Message::Full(full)),
                Message::Cells(cells) => viewer.screen.apply(&Message::Cells(cells)),
                _ => {}
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "selection highlight did not reach the viewer"
            );
        }
        shared.notify_session("copy");
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(
            other
                .drain()
                .iter()
                .all(|m| !matches!(m, Message::CopyMode { active: true })),
            "copy mode leaked to another viewer"
        );
        assert!(
            other
                .screen
                .cells
                .iter()
                .all(|cell| cell.attrs & sodium_proto::attrs::SELECTION == 0)
        );

        viewer.send(Message::CopyModeAction(Copy::Yank)).await;
        assert_eq!(
            viewer
                .recv_until(|m| matches!(m, Message::Yanked { .. }))
                .await,
            Message::Yanked {
                text: "alpha\nbravo".to_string()
            }
        );
        assert!(
            matches!(
                viewer
                    .recv_until(|m| matches!(m, Message::CopyMode { .. }))
                    .await,
                Message::CopyMode { active: false }
            ),
            "yank must leave copy mode"
        );

        // Linewise selection over two rows.
        viewer.send(Message::Command(Command::CopyMode)).await;
        viewer
            .recv_until(|m| matches!(m, Message::CopyMode { active: true }))
            .await;
        for action in [
            Copy::HistoryTop,
            Copy::LineSelection,
            Copy::Down,
            Copy::Yank,
        ] {
            viewer.send(Message::CopyModeAction(action)).await;
        }
        assert_eq!(
            viewer
                .recv_until(|m| matches!(m, Message::Yanked { .. }))
                .await,
            Message::Yanked {
                text: "alpha\nbravo".to_string()
            }
        );

        // Rectangular selection over columns 1..=3 of alpha/bravo.
        viewer.send(Message::Command(Command::CopyMode)).await;
        viewer
            .recv_until(|m| matches!(m, Message::CopyMode { active: true }))
            .await;
        for action in [
            Copy::HistoryTop,
            Copy::LineStart,
            Copy::Right,
            Copy::ToggleRectangle,
            Copy::Down,
            Copy::Right,
            Copy::Right,
            Copy::Yank,
        ] {
            viewer.send(Message::CopyModeAction(action)).await;
        }
        assert_eq!(
            viewer
                .recv_until(|m| matches!(m, Message::Yanked { .. }))
                .await,
            Message::Yanked {
                text: "lph\nrav".to_string()
            }
        );

        // Cancel exits without yanking.
        viewer.send(Message::Command(Command::CopyMode)).await;
        viewer
            .recv_until(|m| matches!(m, Message::CopyMode { active: true }))
            .await;
        viewer.send(Message::CopyModeAction(Copy::Cancel)).await;
        match viewer
            .recv_until(|m| matches!(m, Message::CopyMode { .. }))
            .await
        {
            Message::CopyMode { active } => assert!(!active),
            other => panic!("expected CopyMode, got {other:?}"),
        }
        assert!(
            viewer
                .drain()
                .iter()
                .all(|m| !matches!(m, Message::Yanked { .. }))
        );

        // Word forward from alpha's first cell lands on bravo's first cell.
        viewer.send(Message::Command(Command::CopyMode)).await;
        viewer
            .recv_until(|m| matches!(m, Message::CopyMode { active: true }))
            .await;
        for action in [
            Copy::HistoryTop,
            Copy::LineStart,
            Copy::BeginSelection,
            Copy::WordForward,
            Copy::Yank,
        ] {
            viewer.send(Message::CopyModeAction(action)).await;
        }
        assert_eq!(
            viewer
                .recv_until(|m| matches!(m, Message::Yanked { .. }))
                .await,
            Message::Yanked {
                text: "alpha\nb".to_string()
            }
        );

        let mut control_stream = open_control(&endpoint).await;
        control_ok(
            &mut control_stream,
            1,
            ControlAction::SessionKill {
                name: "copy".to_string(),
            },
        )
        .await;
        drop(viewer);
        drop(other);
        tokio::time::timeout(Duration::from_secs(5), handle)
            .await
            .expect("daemon exits")
            .expect("server task");
    }

    #[tokio::test]
    async fn server_copy_mode_pauses_pane_output_until_exit() {
        let endpoint = unique_endpoint("copy-pause");
        let (handle, shared) = start_server(&endpoint, default_config()).await;
        let mut viewer = ViewerClient::connect(&endpoint, "pause", 40, 8, false).await;
        let mut control_stream = open_control(&endpoint).await;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            let text = {
                let mut manager = shared.sessions.manager().lock().await;
                let session = manager.session_mut("pause").expect("session");
                let pane = session.active_pane_id();
                pane_text(session, pane)
            };
            if !text.trim().is_empty() {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "shell prompt timeout"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;

        viewer.send(Message::Command(Command::CopyMode)).await;
        viewer
            .recv_until(|m| matches!(m, Message::CopyMode { active: true }))
            .await;
        let marker = "copy-pause-marker";
        control_ok(
            &mut control_stream,
            1,
            ControlAction::PaneInput {
                session: "pause".to_string(),
                pane: None,
                bytes: crate::control::run_input(&format!("echo {marker}")),
            },
        )
        .await;
        let deadline = tokio::time::Instant::now() + Duration::from_millis(500);
        loop {
            let text = {
                let mut manager = shared.sessions.manager().lock().await;
                let session = manager.session_mut("pause").expect("session");
                let pane = session.active_pane_id();
                pane_text(session, pane)
            };
            assert!(
                !text.contains(marker),
                "pane output must stay paused during copy mode:\n{text}"
            );
            if tokio::time::Instant::now() >= deadline {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }

        viewer
            .send(Message::CopyModeAction(CopyModeAction::Cancel))
            .await;
        match viewer
            .recv_until(|m| matches!(m, Message::CopyMode { .. }))
            .await
        {
            Message::CopyMode { active } => assert!(!active),
            other => panic!("expected CopyMode, got {other:?}"),
        }
        wait_text(&shared, "pause", None, marker).await;

        control_ok(
            &mut control_stream,
            2,
            ControlAction::SessionKill {
                name: "pause".to_string(),
            },
        )
        .await;
        drop(viewer);
        tokio::time::timeout(Duration::from_secs(5), handle)
            .await
            .expect("daemon exits")
            .expect("server task");
    }

    #[tokio::test]
    async fn server_copy_mode_search_wraps_repeats_notifies_and_isolates_viewers() {
        use sodium_proto::CopyModeAction as Copy;

        let endpoint = unique_endpoint("copy-search");
        let (handle, shared) = start_server(&endpoint, default_config()).await;
        let mut viewer = ViewerClient::connect(&endpoint, "search", 40, 8, false).await;
        let mut other = ViewerClient::connect(&endpoint, "search", 40, 8, false).await;

        let pane = {
            let manager = shared.sessions.manager().lock().await;
            manager.session("search").expect("session").active_pane_id()
        };
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            let text = {
                let mut manager = shared.sessions.manager().lock().await;
                pane_text(manager.session_mut("search").expect("session"), pane)
            };
            if !text.trim().is_empty() {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "shell prompt timeout"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        {
            let mut manager = shared.sessions.manager().lock().await;
            let session = manager.session_mut("search").expect("session");
            session
                .pane_mut(pane)
                .unwrap()
                .terminal_mut()
                .feed(b"\x1b[2J\x1b[Hfirst\r\ntarget one\r\nmiddle\r\ntarget two");
        }
        shared.notify_session("search");
        let _ = viewer.recv_view().await;
        let _ = other.recv_view().await;

        let enter = |viewer: ViewerClient| async move {
            let mut viewer = viewer;
            viewer.send(Message::Command(Command::CopyMode)).await;
            assert_eq!(
                viewer
                    .recv_until(|m| matches!(m, Message::CopyMode { .. }))
                    .await,
                Message::CopyMode { active: true }
            );
            viewer
        };
        let found = |viewer: ViewerClient| async move {
            let mut viewer = viewer;
            assert_eq!(
                viewer
                    .recv_until(|m| matches!(m, Message::CommandResult { .. }))
                    .await,
                Message::CommandResult {
                    ok: true,
                    message: String::new(),
                    detach: false,
                }
            );
            viewer
        };
        let yank = |viewer: ViewerClient, expected: &'static str| async move {
            let mut viewer = viewer;
            viewer
                .send(Message::CopyModeAction(Copy::BeginSelection))
                .await;
            viewer.send(Message::CopyModeAction(Copy::LineEnd)).await;
            viewer.send(Message::CopyModeAction(Copy::Yank)).await;
            assert_eq!(
                viewer
                    .recv_until(|m| matches!(m, Message::Yanked { .. }))
                    .await,
                Message::Yanked {
                    text: expected.to_string()
                }
            );
            assert_eq!(
                viewer
                    .recv_until(|m| matches!(m, Message::CopyMode { .. }))
                    .await,
                Message::CopyMode { active: false }
            );
            viewer
        };

        viewer = enter(viewer).await;
        viewer.send(Message::CopyModeAction(Copy::HistoryTop)).await;
        viewer.send(Message::CopyModeAction(Copy::LineStart)).await;
        viewer
            .send(Message::CopyModeSearch {
                query: "target".to_string(),
            })
            .await;
        viewer = found(viewer).await;
        viewer.send(Message::CopyModeAction(Copy::SearchNext)).await;
        viewer = yank(viewer, "target two").await;

        // R3: N wraps backward to the previous match.
        viewer = enter(viewer).await;
        viewer.send(Message::CopyModeAction(Copy::HistoryTop)).await;
        viewer.send(Message::CopyModeAction(Copy::LineStart)).await;
        viewer
            .send(Message::CopyModeSearch {
                query: "target".to_string(),
            })
            .await;
        viewer = found(viewer).await;
        viewer
            .send(Message::CopyModeAction(Copy::SearchPrevious))
            .await;
        viewer = yank(viewer, "target two").await;

        // R2: search wraps from the bottom to the oldest matching row.
        viewer = enter(viewer).await;
        viewer
            .send(Message::CopyModeAction(Copy::HistoryBottom))
            .await;
        viewer
            .send(Message::CopyModeSearch {
                query: "first".to_string(),
            })
            .await;
        viewer = found(viewer).await;
        viewer = yank(viewer, "first").await;

        // R4: a missing pattern notices and leaves the cursor in copy mode.
        viewer = enter(viewer).await;
        viewer.send(Message::CopyModeAction(Copy::HistoryTop)).await;
        viewer.send(Message::CopyModeAction(Copy::LineStart)).await;
        viewer
            .send(Message::CopyModeSearch {
                query: "missing".to_string(),
            })
            .await;
        assert_eq!(
            viewer
                .recv_until(|m| matches!(m, Message::CommandResult { .. }))
                .await,
            Message::CommandResult {
                ok: false,
                message: "pattern not found".to_string(),
                detach: false,
            }
        );
        viewer = yank(viewer, "first").await;

        // Query length is bounded and does not cancel copy mode.
        viewer = enter(viewer).await;
        viewer
            .send(Message::CopyModeSearch {
                query: "x".repeat(513),
            })
            .await;
        assert_eq!(
            viewer
                .recv_until(|m| matches!(m, Message::CommandResult { .. }))
                .await,
            Message::CommandResult {
                ok: false,
                message: "search query too long".to_string(),
                detach: false,
            }
        );
        viewer.send(Message::CopyModeAction(Copy::Cancel)).await;
        assert_eq!(
            viewer
                .recv_until(|m| matches!(m, Message::CopyMode { .. }))
                .await,
            Message::CopyMode { active: false }
        );

        // R6: the other viewer never enters copy mode or receives matches.
        assert!(
            other.drain().iter().all(|message| !matches!(
                message,
                Message::CopyMode { active: true } | Message::Yanked { .. }
            )),
            "search state leaked to another viewer"
        );

        let mut control_stream = open_control(&endpoint).await;
        control_ok(
            &mut control_stream,
            1,
            ControlAction::SessionKill {
                name: "search".to_string(),
            },
        )
        .await;
        drop(viewer);
        drop(other);
        tokio::time::timeout(Duration::from_secs(5), handle)
            .await
            .expect("daemon exits")
            .expect("server task");
    }

    #[tokio::test]
    async fn server_window_title_follows_active_tab_and_osc_title() {
        let endpoint = unique_endpoint("window-title");
        let (handle, shared) = start_server(&endpoint, default_config()).await;
        let mut stream = connect(&endpoint).await;
        send(
            &mut stream,
            Message::Hello(Hello {
                version: PROTOCOL_VERSION,
                session: "titles".to_string(),
                cols: 40,
                rows: 6,
                cell_metrics: CellMetrics::default(),
                viewport: ViewportMetrics::default(),
                tabs_position: tabs_position::TOP,
                kitty_graphics: false,
            }),
        )
        .await;
        assert!(matches!(
            recv(&mut stream).await.expect("hello reply"),
            Message::HelloOk(_)
        ));
        let initial = recv_until(&mut stream, |m| matches!(m, Message::WindowTitle { .. })).await;
        let Message::WindowTitle { title } = initial else {
            panic!("expected WindowTitle");
        };
        let expected = shared
            .sessions
            .manager()
            .lock()
            .await
            .session("titles")
            .unwrap()
            .window_title();
        assert_eq!(title, expected);
        assert!(!title.is_empty());

        {
            let mut manager = shared.sessions.manager().lock().await;
            let session = manager.session_mut("titles").unwrap();
            session
                .active_pane_mut()
                .terminal_mut()
                .feed(b"\x1b]2;build logs\x07");
        }
        shared.notify_session("titles");
        let title = recv_until(&mut stream, |m| matches!(m, Message::WindowTitle { .. })).await;
        assert_eq!(
            title,
            Message::WindowTitle {
                title: "build logs".to_string()
            }
        );

        send(
            &mut stream,
            Message::CommandLine {
                line: "rename-tab manual".to_string(),
            },
        )
        .await;
        let title = recv_until(&mut stream, |m| matches!(m, Message::WindowTitle { .. })).await;
        assert_eq!(
            title,
            Message::WindowTitle {
                title: "manual".to_string()
            }
        );

        send(&mut stream, Message::Command(Command::NewTab)).await;
        let title = recv_until(&mut stream, |m| matches!(m, Message::WindowTitle { .. })).await;
        assert_ne!(
            title,
            Message::WindowTitle {
                title: "manual".to_string()
            }
        );
        {
            let mut manager = shared.sessions.manager().lock().await;
            let session = manager.session_mut("titles").unwrap();
            session
                .active_pane_mut()
                .terminal_mut()
                .feed(b"\x1b]2;editor\x07");
        }
        shared.notify_session("titles");
        let title = recv_until(&mut stream, |m| matches!(m, Message::WindowTitle { .. })).await;
        assert_eq!(
            title,
            Message::WindowTitle {
                title: "editor".to_string()
            }
        );

        send(&mut stream, Message::Command(Command::SelectTab(1))).await;
        let title = recv_until(&mut stream, |m| matches!(m, Message::WindowTitle { .. })).await;
        assert_eq!(
            title,
            Message::WindowTitle {
                title: "manual".to_string()
            }
        );

        let mut control_stream = open_control(&endpoint).await;
        control_ok(
            &mut control_stream,
            1,
            ControlAction::SessionKill {
                name: "titles".to_string(),
            },
        )
        .await;
        drop(stream);
        tokio::time::timeout(Duration::from_secs(5), handle)
            .await
            .expect("daemon exits")
            .expect("server task");
    }

    #[tokio::test]
    async fn server_keyboard_scroll_moves_only_the_viewer() {
        let endpoint = unique_endpoint("keyboard-scroll");
        let (handle, shared) = start_server(&endpoint, default_config()).await;
        let mut a = ViewerClient::connect(&endpoint, "keyscroll", 30, 8, false).await;
        let mut b = ViewerClient::connect(&endpoint, "keyscroll", 40, 10, false).await;
        wait_grid_size(&shared, "keyscroll", 40, 10).await;

        let pane = {
            let manager = shared.sessions.manager().lock().await;
            manager
                .session("keyscroll")
                .expect("session")
                .active_pane_id()
        };
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            let text = {
                let mut manager = shared.sessions.manager().lock().await;
                pane_text(manager.session_mut("keyscroll").expect("session"), pane)
            };
            if !text.trim().is_empty() {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "shell prompt timeout"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        {
            let mut manager = shared.sessions.manager().lock().await;
            let terminal = manager
                .session_mut("keyscroll")
                .unwrap()
                .pane_mut(pane)
                .unwrap()
                .terminal_mut();
            terminal.feed(b"\x1b[2J\x1b[H");
            for index in 0..20 {
                if index > 0 {
                    terminal.feed(b"\r\n");
                }
                terminal.feed(format!("line-{index:02}").as_bytes());
            }
        }
        shared.notify_session("keyscroll");
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let text = b.recv_view().await;
                if text.contains("line-19") {
                    break;
                }
            }
        })
        .await
        .expect("bottom view");

        a.send(Message::Command(Command::ScrollTop)).await;
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let text = a.recv_view().await;
                if text.contains("line-00") {
                    break;
                }
            }
        })
        .await
        .expect("top view");
        assert_eq!(
            shared
                .sessions
                .manager()
                .lock()
                .await
                .session("keyscroll")
                .unwrap()
                .grid_size(),
            (40, 10)
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(
            b.drain()
                .iter()
                .all(|m| !matches!(m, Message::Cells(_) | Message::Full(_))),
            "scrolling one viewer moved another viewer"
        );

        a.send(Message::Command(Command::ScrollDown)).await;
        let down = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let text = a.recv_view().await;
                if !text.contains("line-00") && text.contains("line-04") {
                    return text;
                }
            }
        })
        .await
        .expect("half-page down view");
        assert!(!down.contains("line-00"));

        a.send(Message::Command(Command::ScrollBottom)).await;
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if a.recv_view().await.contains("line-19") {
                    break;
                }
            }
        })
        .await
        .expect("bottom view");

        a.send(Message::Command(Command::ScrollUp)).await;
        let up = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let text = a.recv_view().await;
                if !text.contains("line-19") {
                    return text;
                }
            }
        })
        .await
        .expect("half-page up view");
        assert!(up.contains("line-07"));
        assert!(!up.contains("line-19"));

        let mut control_stream = open_control(&endpoint).await;
        control_ok(
            &mut control_stream,
            1,
            ControlAction::SessionKill {
                name: "keyscroll".to_string(),
            },
        )
        .await;
        drop(a);
        drop(b);
        tokio::time::timeout(Duration::from_secs(5), handle)
            .await
            .expect("daemon exits")
            .expect("server task");
    }

    #[tokio::test]
    async fn server_command_line_renames_tabs_and_sessions_and_keeps_connection() {
        let endpoint = unique_endpoint("cmdline");
        let (handle, shared) = start_server(&endpoint, default_config()).await;
        let mut stream = connect(&endpoint).await;
        attach(&mut stream, "cmd", 40, 10, false).await;

        send(
            &mut stream,
            Message::CommandLine {
                line: "rename-tab build logs".to_string(),
            },
        )
        .await;
        let result = recv_until(&mut stream, |m| matches!(m, Message::CommandResult { .. })).await;
        let Message::CommandResult {
            ok,
            message,
            detach,
        } = result
        else {
            panic!("expected CommandResult");
        };
        assert!(ok, "{message}");
        assert!(!detach);
        assert!(message.contains("build logs"));
        {
            let manager = shared.sessions.manager().lock().await;
            assert_eq!(
                manager.session("cmd").unwrap().tabs()[0].title(),
                "build logs"
            );
        }

        send(
            &mut stream,
            Message::CommandLine {
                line: "unknown-command".to_string(),
            },
        )
        .await;
        let result = recv_until(&mut stream, |m| matches!(m, Message::CommandResult { .. })).await;
        let Message::CommandResult { ok, message, .. } = result else {
            panic!("expected CommandResult");
        };
        assert!(!ok);
        assert!(message.contains("unknown command"), "{message}");

        send(
            &mut stream,
            Message::CommandLine {
                line: "rename-session renamed".to_string(),
            },
        )
        .await;
        let mut renamed_seen = false;
        let result = loop {
            let message = recv(&mut stream).await.expect("frame");
            match message {
                Message::SessionRenamed { name } => {
                    assert_eq!(name, "renamed");
                    renamed_seen = true;
                }
                Message::CommandResult { .. } => break message,
                _ => {}
            }
        };
        assert!(renamed_seen);
        let Message::CommandResult { ok, .. } = result else {
            panic!("expected CommandResult");
        };
        assert!(ok);
        {
            let manager = shared.sessions.manager().lock().await;
            assert!(manager.session("cmd").is_none());
            let session = manager.session("renamed").expect("renamed session");
            assert!(session.is_attached());
            assert_eq!(session.tabs()[0].title(), "build logs");
        }

        // The attached connection continues to target the renamed session.
        send(
            &mut stream,
            Message::CommandLine {
                line: "rename-tab 1 final".to_string(),
            },
        )
        .await;
        let result = recv_until(&mut stream, |m| matches!(m, Message::CommandResult { .. })).await;
        let Message::CommandResult { ok, .. } = result else {
            panic!("expected CommandResult");
        };
        assert!(ok);
        {
            let manager = shared.sessions.manager().lock().await;
            assert_eq!(
                manager.session("renamed").unwrap().tabs()[0].title(),
                "final"
            );
        }

        let mut control_stream = open_control(&endpoint).await;
        control_ok(
            &mut control_stream,
            1,
            ControlAction::SessionKill {
                name: "renamed".to_string(),
            },
        )
        .await;
        drop(stream);
        tokio::time::timeout(Duration::from_secs(5), handle)
            .await
            .expect("daemon exits")
            .expect("server task");
    }

    #[tokio::test]
    async fn server_slow_client_does_not_block_pty_or_control() {
        let endpoint = unique_endpoint("slow");
        let (handle, shared) = start_server(&endpoint, default_config()).await;
        let mut slow = connect(&endpoint).await;
        attach(&mut slow, "slow", 60, 20, false).await;
        // Keep the attached client from reading while generating many changes and a final marker.
        for round in 0..200usize {
            {
                let mut manager = shared.sessions.manager().lock().await;
                let session = manager.session_mut("slow").expect("session");
                let pane = session.active_pane_id();
                let terminal = session.pane_mut(pane).unwrap().terminal_mut();
                terminal.feed(format!("\r\nround-{round}-{}", "x".repeat(200)).as_bytes());
            }
            shared.notify_session("slow");
            if round % 10 == 0 {
                tokio::task::yield_now().await;
            }
        }
        {
            let mut manager = shared.sessions.manager().lock().await;
            let session = manager.session_mut("slow").expect("session");
            let pane = session.active_pane_id();
            session
                .pane_mut(pane)
                .unwrap()
                .terminal_mut()
                .feed(b"\r\nslow-final-marker");
        }
        shared.notify_session("slow");

        let mut control_stream = tokio::time::timeout(Duration::from_secs(5), async {
            let mut control_stream = open_control(&endpoint).await;
            // PTY pumping must still work while the slow client is blocked writing.
            control_ok(
                &mut control_stream,
                1,
                ControlAction::PaneInput {
                    session: "slow".to_string(),
                    pane: None,
                    bytes: crate::control::run_input("echo slow-pty-marker"),
                },
            )
            .await;
            control_stream
        })
        .await
        .expect("control responsive while slow client is blocked");
        wait_text(&shared, "slow", None, "slow-pty-marker").await;
        let capture = control_ok(
            &mut control_stream,
            2,
            ControlAction::PaneCapture {
                session: "slow".to_string(),
                pane: None,
                lines: Some(50),
            },
        )
        .await;
        match capture {
            ControlValue::Text(text) => assert!(text.contains("slow-pty-marker"), "{text:?}"),
            other => panic!("unexpected capture: {other:?}"),
        }
        drop(slow);
        control_ok(
            &mut control_stream,
            3,
            ControlAction::SessionKill {
                name: "slow".to_string(),
            },
        )
        .await;
        tokio::time::timeout(Duration::from_secs(5), handle)
            .await
            .expect("daemon exits")
            .expect("server task");
    }

    #[tokio::test]
    async fn server_shell_exit_ends_session_and_fresh_daemon_restores_nothing() {
        let endpoint = unique_endpoint("exit");
        let (handle, shared) = start_server(&endpoint, default_config()).await;
        let mut stream = connect(&endpoint).await;
        attach(&mut stream, "resume", 40, 10, false).await;
        {
            let mut manager = shared.sessions.manager().lock().await;
            let session = manager.session_mut("resume").expect("session");
            let pane = session.active_pane_id();
            session
                .pane_mut(pane)
                .unwrap()
                .terminal_mut()
                .feed(b"old-daemon-marker");
        }
        let mut control_stream = open_control(&endpoint).await;
        control_ok(
            &mut control_stream,
            0,
            ControlAction::PaneInput {
                session: "resume".to_string(),
                pane: None,
                bytes: crate::control::run_input("echo ready-before-exit"),
            },
        )
        .await;
        wait_text(&shared, "resume", None, "ready-before-exit").await;
        control_ok(
            &mut control_stream,
            1,
            ControlAction::PaneInput {
                session: "resume".to_string(),
                pane: None,
                bytes: crate::control::run_input("exit"),
            },
        )
        .await;
        match recv_until(&mut stream, |m| matches!(m, Message::Error(_))).await {
            Message::Error(error) => {
                assert_eq!(error.code, error_code::SESSION_ENDED);
                assert_eq!(error.message, "session ended");
            }
            other => panic!("unexpected frame: {other:?}"),
        }
        drop(stream);
        drop(control_stream);
        tokio::time::timeout(Duration::from_secs(10), handle)
            .await
            .expect("daemon exits after shell exit")
            .expect("server task");

        // A fresh daemon restores nothing: attaching the same name creates a new session (R47).
        let (handle, shared) = start_server(&endpoint, default_config()).await;
        let mut reattached = connect(&endpoint).await;
        attach(&mut reattached, "resume", 40, 10, false).await;
        let mut control_stream = open_control(&endpoint).await;
        let text = control_ok(
            &mut control_stream,
            1,
            ControlAction::PaneCapture {
                session: "resume".to_string(),
                pane: None,
                lines: Some(100),
            },
        )
        .await;
        match text {
            ControlValue::Text(text) => assert!(!text.contains("old-daemon-marker")),
            other => panic!("unexpected capture: {other:?}"),
        }
        let _ = &shared;
        control_ok(
            &mut control_stream,
            2,
            ControlAction::SessionKill {
                name: "resume".to_string(),
            },
        )
        .await;
        tokio::time::timeout(Duration::from_secs(5), handle)
            .await
            .expect("daemon exits")
            .expect("server task");
    }

    #[tokio::test]
    async fn server_bridge_stream_carries_control_protocol() {
        let endpoint = unique_endpoint("bridge-control");
        let (handle, _shared) = start_server(&endpoint, default_config()).await;
        let (mut client, bridge_side) = tokio::io::duplex(8192);
        let bridge_endpoint = endpoint.clone();
        tokio::spawn(async move {
            let _ = transport::bridge_stream(bridge_side, &bridge_endpoint).await;
        });
        write_client_message(
            &mut client,
            &Message::ControlHello {
                version: PROTOCOL_VERSION,
            },
        )
        .await
        .expect("bridge hello");
        match read_client_message(&mut client)
            .await
            .expect("bridge reply")
        {
            Some(Message::ControlOk { version }) => assert_eq!(version, PROTOCOL_VERSION),
            other => panic!("unexpected bridge reply: {other:?}"),
        }
        write_client_message(
            &mut client,
            &Message::ControlRequest(sodium_proto::ControlRequest {
                id: 1,
                action: ControlAction::SessionNew {
                    name: "remote".to_string(),
                },
            }),
        )
        .await
        .expect("bridge request");
        match read_client_message(&mut client)
            .await
            .expect("bridge result")
        {
            Some(Message::ControlResult(result)) => {
                assert!(result.ok, "{:?}", result.error);
                assert_eq!(result.value, ControlValue::None);
            }
            other => panic!("unexpected bridge result: {other:?}"),
        }
        write_client_message(
            &mut client,
            &Message::ControlRequest(sodium_proto::ControlRequest {
                id: 2,
                action: ControlAction::SessionKill {
                    name: "remote".to_string(),
                },
            }),
        )
        .await
        .expect("bridge kill");
        match read_client_message(&mut client)
            .await
            .expect("bridge kill result")
        {
            Some(Message::ControlResult(result)) => assert!(result.ok),
            other => panic!("unexpected bridge result: {other:?}"),
        }
        tokio::time::timeout(Duration::from_secs(5), handle)
            .await
            .expect("daemon exits")
            .expect("server task");
    }
}
