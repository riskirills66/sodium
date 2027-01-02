//! Native GTK4 client: plain GTK4 window with the standard title bar (or undecorated with
//! `chrome.enabled = false`), Pango cell rendering, drag selection/copy, clipboard and file-drop
//! uploads, and Kitty graphics compositing (R15–R18, R21, R23, R31–R33, R40, R64).

use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use sodium_core::config::{Config, TabsPosition};
use sodium_core::keymap::{KeyChord, KeyMapper, Keymap, MapperState};
use sodium_core::transport::ClientStream;
use sodium_proto::{
    CellMetrics, Command, KeyCode, Message, Mods, MouseButton, Resize, ViewportMetrics, attrs,
    error_code, tabs_position,
};
use tokio::sync::mpsc::{Receiver, UnboundedSender};
use tokio::sync::mpsc::{channel, unbounded_channel};

use gtk::gdk;
use gtk::gio;
use gtk::glib;
use gtk::graphene;
use gtk::pango;
use gtk::prelude::*;
use gtk::subclass::accessible::AccessibleImpl;
use gtk::subclass::prelude::*;
use gtk4 as gtk;

use crate::client::{ClientState, Padding, grid_size_for_client};
use crate::connection::{
    ConnectionCommand, ConnectionState, ModelUpdate, Wake, run_connections, spawn_reader,
};
use crate::control::ConnectionSpec;
use crate::render::{Theme, dim_color, resolve_color};
use crate::selection;
use crate::upload;
use crate::{GuiError, handle_key_chord};

const ZOOM_STEP: f64 = 1.0;
const MIN_FONT_SIZE: f64 = 6.0;
const MAX_FONT_SIZE: f64 = 72.0;

/// Whether a GTK display is usable; called before the protocol handshake so a headless Linux
/// session falls back to the TUI without consuming the attach stream.
pub(crate) fn init() -> Result<(), GuiError> {
    gtk4::init().map_err(|error| GuiError::Unavailable(format!("GTK4 init failed: {error}")))
}

/// A Pango context backed by the display's default font map (Pango needs the map to shape and
/// measure any text; a bare `pango::Context::new()` has none).
fn new_pango_context() -> pango::Context {
    gtk::Label::new(None).create_pango_context()
}

/// Cell metrics measured with Pango before the window exists, for the first handshake.
pub(crate) fn startup_cell_metrics(config: &Config) -> CellMetrics {
    let theme = Theme::from_config(config);
    let context = new_pango_context();
    measure_font(&context, &theme).cell
}

struct MeasuredFont {
    cell: CellMetrics,
}

fn font_description(
    families: &str,
    font_px: u16,
    bold: bool,
    italic: bool,
) -> pango::FontDescription {
    let mut desc = pango::FontDescription::new();
    desc.set_family(families);
    desc.set_absolute_size(f64::from(font_px) * f64::from(pango::SCALE));
    desc.set_weight(if bold {
        pango::Weight::Bold
    } else {
        pango::Weight::Normal
    });
    desc.set_style(if italic {
        pango::Style::Italic
    } else {
        pango::Style::Normal
    });
    desc
}

fn font_families(theme: &Theme) -> String {
    let families: Vec<String> = theme
        .font_families()
        .into_iter()
        .filter(|family| !family.is_empty())
        .collect();
    if families.is_empty() {
        "monospace".to_string()
    } else {
        families.join(", ")
    }
}

fn measure_font(context: &pango::Context, theme: &Theme) -> MeasuredFont {
    let layout = pango::Layout::new(context);
    let families = font_families(theme);
    let desc = font_description(&families, theme.font_px(), false, false);
    layout.set_font_description(Some(&desc));
    layout.set_text("M");
    let (width, height) = layout.pixel_size();
    let cw = u16::try_from(width.max(1)).unwrap_or(u16::MAX).max(1);
    let ch = u16::try_from(height.max(i32::from(theme.font_px())))
        .unwrap_or(u16::MAX)
        .max(1);
    MeasuredFont {
        cell: CellMetrics::from_px(cw, ch),
    }
}

fn rgba(color: sodium_core::config::Rgb) -> gdk::RGBA {
    gdk::RGBA::new(
        f32::from(color.r) / 255.0,
        f32::from(color.g) / 255.0,
        f32::from(color.b) / 255.0,
        1.0,
    )
}

fn append_layout_at(
    snapshot: &gtk::Snapshot,
    layout: &pango::Layout,
    x: f32,
    y: f32,
    color: &gdk::RGBA,
) {
    use glib::translate::ToGlibPtr;
    // SAFETY: snapshot is a live GtkSnapshot for this draw cycle and the ffi save/restore pair
    // balances the temporary translation transform.
    unsafe {
        let ptr = snapshot.to_glib_none().0;
        gtk::ffi::gtk_snapshot_save(ptr);
        let point = graphene::Point::new(x, y);
        gtk::ffi::gtk_snapshot_translate(ptr, point.to_glib_none().0);
        snapshot.append_layout(layout, color);
        gtk::ffi::gtk_snapshot_restore(ptr);
    }
}

fn fill_rect(snapshot: &gtk::Snapshot, x: f32, y: f32, width: f32, height: f32, color: &gdk::RGBA) {
    if width <= 0.0 || height <= 0.0 {
        return;
    }
    snapshot.append_color(color, &graphene::Rect::new(x, y, width, height));
}

struct ViewState {
    client: ClientState,
    context: pango::Context,
    width: i32,
    height: i32,
    pointer_x: f64,
    pointer_y: f64,
    last_resize: Option<(u16, u16, u32, u32, CellMetrics)>,
}

impl ViewState {
    fn new(client: ClientState) -> Self {
        Self {
            client,
            context: new_pango_context(),
            width: 0,
            height: 0,
            pointer_x: 0.0,
            pointer_y: 0.0,
            last_resize: None,
        }
    }
}

#[derive(Clone)]
struct UiHandles {
    window: gtk::ApplicationWindow,
    view: TerminalView,
}

thread_local! {
    static VIEW: RefCell<Option<ViewState>> = const { RefCell::new(None) };
    static UI: RefCell<Option<UiHandles>> = const { RefCell::new(None) };
}

fn redraw(view: &TerminalView) {
    VIEW.with(|cell| {
        if let Some(state) = cell.borrow_mut().as_mut() {
            state.client.dirty = false;
            state.client.damage_rows.clear();
        }
    });
    view.queue_draw();
}

fn send_resize(state: &mut ViewState) {
    let width = state.width;
    let height = state.height;
    if width <= 0 || height <= 0 {
        return;
    }
    let padding = state.client.padding();
    let cell_w = state.client.cell_w.max(1);
    let cell_h = state.client.cell_h.max(1);
    let usable_w = width.saturating_sub(padding.horizontal()).max(1) as u32;
    let usable_h = height.saturating_sub(padding.vertical()).max(1) as u32;
    let (cols, rows) = grid_size_for_client(width, height, padding, cell_w, cell_h);
    let key = (cols, rows, usable_w, usable_h, state.client.cell_metrics);
    if state.last_resize == Some(key) {
        return;
    }
    state.last_resize = Some(key);
    state.client.send(Message::Resize(Resize {
        cols,
        rows,
        cell_metrics: state.client.cell_metrics,
        viewport: ViewportMetrics {
            width_px: usable_w,
            height_px: usable_h,
        },
    }));
}

fn measure_terminal(orientation: gtk::Orientation) -> i32 {
    VIEW.with(|cell| {
        let borrow = cell.borrow();
        let Some(state) = borrow.as_ref() else {
            return 1;
        };
        let cols = if state.client.grid.cols == 0 {
            80
        } else {
            state.client.grid.cols
        };
        let rows = if state.client.grid.rows == 0 {
            24
        } else {
            state.client.grid.rows
        };
        let padding = state.client.padding();
        let cell_w = state.client.cell_w.max(1);
        let cell_h = state.client.cell_h.max(1);
        match orientation {
            gtk::Orientation::Horizontal => i32::from(cols) * cell_w + padding.horizontal(),
            _ => i32::from(rows) * cell_h + padding.vertical(),
        }
    })
}

fn allocate_terminal(width: i32, height: i32) {
    VIEW.with(|cell| {
        if let Some(state) = cell.borrow_mut().as_mut() {
            let changed = state.width != width || state.height != height;
            state.width = width;
            state.height = height;
            if changed {
                send_resize(state);
            }
        }
    });
}

fn draw_terminal(snapshot: &gtk::Snapshot) {
    VIEW.with(|cell| {
        let borrow = cell.borrow();
        let Some(view) = borrow.as_ref() else {
            return;
        };
        let state = &view.client;
        let width = view.width.max(0);
        let height = view.height.max(0);
        let background = rgba(state.theme.background);
        fill_rect(snapshot, 0.0, 0.0, width as f32, height as f32, &background);
        if width <= 0 || height <= 0 || state.grid.cols == 0 || state.grid.rows == 0 {
            return;
        }
        let theme = &state.theme;
        let padding = state.padding();
        let cell_w = state.cell_w.max(1);
        let cell_h = state.cell_h.max(1);
        let cols = state.grid.cols;
        let rows = state.grid.rows;
        let families = font_families(theme);
        let font_px = theme.font_px();
        let descriptions: [pango::FontDescription; 4] = [
            font_description(&families, font_px, false, false),
            font_description(&families, font_px, false, true),
            font_description(&families, font_px, true, false),
            font_description(&families, font_px, true, true),
        ];
        let spans: Vec<(u16, u16, u16)> = match state.selection {
            Some(selection) => {
                let top = state.pane_top(selection.pane).unwrap_or(0);
                selection::spans(selection, top)
            }
            None => Vec::new(),
        };
        let overlay = state.overlay_status();
        let layout = pango::Layout::new(&view.context);
        for row in 0..rows {
            for col in 0..cols {
                let overlay_cell = overlay.as_ref().and_then(|(overlay_row, cells)| {
                    (*overlay_row == row)
                        .then(|| cells.get(usize::from(col)))
                        .flatten()
                });
                let cell = match overlay_cell {
                    Some(cell) => cell,
                    None => {
                        let Some(cell) = state.grid.cell(row, col) else {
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
                if cell.attrs & attrs::REVERSE != 0 {
                    std::mem::swap(&mut fg, &mut bg);
                }
                if cell.attrs & attrs::DIM != 0 && theme.unfocused_dim > 0.0 {
                    fg = dim_color(fg, theme.background, theme.unfocused_dim);
                    bg = dim_color(bg, theme.background, theme.unfocused_dim);
                }
                let selected = cell.attrs & attrs::SELECTION != 0
                    || (!spans.is_empty()
                        && spans.iter().any(|(span_row, start, end)| {
                            *span_row == row && col >= *start && col <= *end
                        }));
                let bg_color = if selected { theme.selection } else { bg };
                let cells_wide = i32::from(cell.width.max(1));
                let x = padding.left + i32::from(col) * cell_w;
                let y = padding.top + i32::from(row) * cell_h;
                if selected || bg_color != theme.background {
                    let bg_rgba = rgba(bg_color);
                    fill_rect(
                        snapshot,
                        x as f32,
                        y as f32,
                        (cell_w * cells_wide) as f32,
                        cell_h as f32,
                        &bg_rgba,
                    );
                }
                if cell.text.is_empty() || cell.text == " " {
                    continue;
                }
                let bold = cell.attrs & attrs::BOLD != 0;
                let italic = cell.attrs & attrs::ITALIC != 0;
                let index = usize::from(bold) * 2 + usize::from(italic);
                layout.set_font_description(Some(&descriptions[index]));
                layout.set_text(&cell.text);
                let fg_rgba = rgba(fg);
                append_layout_at(snapshot, &layout, x as f32, y as f32, &fg_rgba);
                if cell.attrs & attrs::UNDERLINE != 0 {
                    fill_rect(
                        snapshot,
                        x as f32,
                        (y + cell_h - 1) as f32,
                        (cell_w * cells_wide) as f32,
                        1.0,
                        &fg_rgba,
                    );
                }
                if cell.attrs & attrs::STRIKETHROUGH != 0 {
                    fill_rect(
                        snapshot,
                        x as f32,
                        (y + cell_h / 2) as f32,
                        (cell_w * cells_wide) as f32,
                        1.0,
                        &fg_rgba,
                    );
                }
            }
        }
        draw_graphics(snapshot, state, padding, cell_w, cell_h);
        if let Some(cursor) = state.grid.cursor.as_ref()
            && cursor.visible
            && cursor.row < rows
            && cursor.col < cols
        {
            let x = padding.left + i32::from(cursor.col) * cell_w;
            let y = padding.top + i32::from(cursor.row) * cell_h;
            let cursor_rgba = rgba(theme.cursor);
            match cursor.shape {
                sodium_proto::CursorShape::Block => fill_rect(
                    snapshot,
                    x as f32,
                    y as f32,
                    cell_w as f32,
                    cell_h as f32,
                    &cursor_rgba,
                ),
                sodium_proto::CursorShape::Bar => fill_rect(
                    snapshot,
                    x as f32,
                    y as f32,
                    2_f32.min(cell_w as f32),
                    cell_h as f32,
                    &cursor_rgba,
                ),
                sodium_proto::CursorShape::Underline => fill_rect(
                    snapshot,
                    x as f32,
                    (y + cell_h - 2) as f32,
                    cell_w as f32,
                    2.0,
                    &cursor_rgba,
                ),
            }
        }
    });
}

fn draw_graphics(
    snapshot: &gtk::Snapshot,
    state: &ClientState,
    padding: Padding,
    cell_w: i32,
    cell_h: i32,
) {
    if state.graphics.images.is_empty() {
        return;
    }
    let visible =
        state
            .graphics
            .visible_placements(state.panes(), state.content_rect(), cell_w, cell_h);
    for image in visible {
        let Some(stored) = state.graphics.images.get(&image.image_id) else {
            continue;
        };
        let src_w = stored.width_px as usize;
        let src_h = stored.height_px as usize;
        if src_w == 0
            || src_h == 0
            || stored.bgra.len() < src_w.saturating_mul(src_h).saturating_mul(4)
        {
            continue;
        }
        let crop_x = (image.source.x as usize).min(src_w.saturating_sub(1));
        let crop_y = (image.source.y as usize).min(src_h.saturating_sub(1));
        let crop_w = (image.source.width as usize)
            .max(1)
            .min(src_w.saturating_sub(crop_x));
        let crop_h = (image.source.height as usize)
            .max(1)
            .min(src_h.saturating_sub(crop_y));
        let mut bytes = vec![0u8; crop_w.saturating_mul(crop_h).saturating_mul(4)];
        for dy in 0..crop_h {
            // Stored pixels are bottom-up BGRA; MemoryTexture wants top-down rows.
            let sy = src_h - 1 - (crop_y + dy);
            let src_off = (sy * src_w + crop_x) * 4;
            let dst_off = dy * crop_w * 4;
            bytes[dst_off..dst_off + crop_w * 4]
                .copy_from_slice(&stored.bgra[src_off..src_off + crop_w * 4]);
        }
        let texture = gdk::MemoryTexture::new(
            crop_w as i32,
            crop_h as i32,
            gdk::MemoryFormat::B8g8r8a8,
            &glib::Bytes::from(&bytes),
            crop_w * 4,
        );
        let bounds = graphene::Rect::new(
            (padding.left + image.x_px) as f32,
            (padding.top + image.y_px) as f32,
            image.width_px as f32,
            image.height_px as f32,
        );
        snapshot.append_texture(&texture, &bounds);
    }
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct TerminalView;

    #[glib::object_subclass]
    impl ObjectSubclass for TerminalView {
        const NAME: &'static str = "SodiumTerminalView";
        type Type = super::TerminalView;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for TerminalView {}

    impl WidgetImpl for TerminalView {
        fn measure(&self, orientation: gtk::Orientation, _for_size: i32) -> (i32, i32, i32, i32) {
            (1, measure_terminal(orientation), -1, -1)
        }

        fn size_allocate(&self, width: i32, height: i32, _baseline: i32) {
            allocate_terminal(width, height);
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            draw_terminal(snapshot);
        }
    }

    impl AccessibleImpl for TerminalView {}
}

glib::wrapper! {
    pub struct TerminalView(ObjectSubclass<imp::TerminalView>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

fn mods_from_state(state: gdk::ModifierType) -> (Mods, bool) {
    let ctrl = state.contains(gdk::ModifierType::CONTROL_MASK);
    let alt = state.contains(gdk::ModifierType::ALT_MASK);
    let shift = state.contains(gdk::ModifierType::SHIFT_MASK);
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
    (mods, shift)
}

fn key_chord_for(key: gdk::Key, unicode: Option<char>) -> Option<(KeyCode, bool)> {
    let named = match key {
        gdk::Key::BackSpace => Some(KeyCode::Backspace),
        gdk::Key::Tab | gdk::Key::ISO_Left_Tab => Some(KeyCode::Tab),
        gdk::Key::Return | gdk::Key::KP_Enter => Some(KeyCode::Enter),
        gdk::Key::Escape => Some(KeyCode::Escape),
        gdk::Key::space => Some(KeyCode::Space),
        gdk::Key::Up | gdk::Key::KP_Up => Some(KeyCode::Up),
        gdk::Key::Down | gdk::Key::KP_Down => Some(KeyCode::Down),
        gdk::Key::Left | gdk::Key::KP_Left => Some(KeyCode::Left),
        gdk::Key::Right | gdk::Key::KP_Right => Some(KeyCode::Right),
        gdk::Key::Home | gdk::Key::KP_Home => Some(KeyCode::Home),
        gdk::Key::End | gdk::Key::KP_End => Some(KeyCode::End),
        gdk::Key::Page_Up | gdk::Key::KP_Page_Up => Some(KeyCode::PageUp),
        gdk::Key::Page_Down | gdk::Key::KP_Page_Down => Some(KeyCode::PageDown),
        gdk::Key::Insert => Some(KeyCode::Insert),
        gdk::Key::Delete => Some(KeyCode::Delete),
        gdk::Key::F1 => Some(KeyCode::F(1)),
        gdk::Key::F2 => Some(KeyCode::F(2)),
        gdk::Key::F3 => Some(KeyCode::F(3)),
        gdk::Key::F4 => Some(KeyCode::F(4)),
        gdk::Key::F5 => Some(KeyCode::F(5)),
        gdk::Key::F6 => Some(KeyCode::F(6)),
        gdk::Key::F7 => Some(KeyCode::F(7)),
        gdk::Key::F8 => Some(KeyCode::F(8)),
        gdk::Key::F9 => Some(KeyCode::F(9)),
        gdk::Key::F10 => Some(KeyCode::F(10)),
        gdk::Key::F11 => Some(KeyCode::F(11)),
        gdk::Key::F12 => Some(KeyCode::F(12)),
        _ => None,
    };
    if let Some(code) = named {
        return Some((code, false));
    }
    let ch = unicode?;
    if ch.is_ascii_alphabetic() {
        return Some((KeyCode::Char(ch.to_ascii_lowercase() as u8), false));
    }
    if ch.is_ascii() && ch >= ' ' && ch != '\x7f' {
        return Some((KeyCode::Char(ch as u8), true));
    }
    None
}

fn close_window_for(view: &TerminalView) {
    if let Some(root) = view.root()
        && let Ok(window) = root.downcast::<gtk::ApplicationWindow>()
    {
        window.close();
    }
}

fn on_key_pressed(
    view: &TerminalView,
    key: gdk::Key,
    state: gdk::ModifierType,
) -> glib::Propagation {
    let (base_mods, shift) = mods_from_state(state);
    let ctrl = base_mods.contains(Mods::CTRL);
    let alt = base_mods.contains(Mods::ALT);
    let unicode = key.to_unicode();
    let mut close = false;
    let mut redraw_now = false;
    let mut paste = false;
    let mut zoom = None;

    VIEW.with(|cell| {
        let mut borrow = cell.borrow_mut();
        let Some(view_state) = borrow.as_mut() else {
            return;
        };
        let client = &mut view_state.client;
        if client.prompt.is_some() {
            match key {
                gdk::Key::Return | gdk::Key::KP_Enter => {
                    client.prompt_submit();
                    redraw_now = true;
                }
                gdk::Key::Escape => {
                    client.prompt_cancel();
                    redraw_now = true;
                }
                gdk::Key::BackSpace => {
                    client.prompt_backspace();
                    redraw_now = true;
                }
                gdk::Key::c | gdk::Key::C if ctrl && !alt => {
                    client.prompt_cancel();
                    redraw_now = true;
                }
                _ => {
                    if !ctrl
                        && !alt
                        && let Some(ch) = unicode
                    {
                        client.type_text(ch);
                        redraw_now = true;
                    }
                }
            }
            return;
        }
        if client.copy_mode {
            if let Some((keycode, strip_shift)) = key_chord_for(key, unicode) {
                let mut mods = base_mods;
                if strip_shift {
                    mods = Mods(mods.bits() & !Mods::SHIFT.bits());
                }
                client.copy_mode_chord(KeyChord { mods, key: keycode }, alt);
                redraw_now = true;
            }
            return;
        }
        if ctrl && !alt && shift && matches!(key, gdk::Key::c | gdk::Key::C)
            || ctrl && !alt && key == gdk::Key::Insert
        {
            client.mapper.reset_repeat();
            client.copy_selection();
            redraw_now = true;
            return;
        }
        if ctrl && !alt && matches!(key, gdk::Key::v | gdk::Key::V)
            || !ctrl && !alt && shift && key == gdk::Key::Insert
        {
            client.mapper.reset_repeat();
            client.clear_selection_in();
            paste = true;
            redraw_now = true;
            return;
        }
        if ctrl && !alt && matches!(key, gdk::Key::plus | gdk::Key::equal | gdk::Key::KP_Add) {
            client.mapper.reset_repeat();
            zoom = Some(ZOOM_STEP);
            return;
        }
        if ctrl
            && !alt
            && matches!(
                key,
                gdk::Key::minus | gdk::Key::underscore | gdk::Key::KP_Subtract
            )
        {
            client.mapper.reset_repeat();
            zoom = Some(-ZOOM_STEP);
            return;
        }
        if ctrl && !alt && matches!(key, gdk::Key::_0 | gdk::Key::KP_0) {
            client.mapper.reset_repeat();
            zoom = Some(0.0);
            return;
        }
        let mapping = key_chord_for(key, unicode);
        if let Some((keycode, strip_shift)) = mapping {
            let printable = matches!(keycode, KeyCode::Char(_) | KeyCode::Space);
            let leader_pending = client.mapper.state() == MapperState::Leader;
            if printable && !ctrl && !alt && !leader_pending {
                client.mapper.reset_repeat();
                if let Some(ch) = unicode {
                    client.type_text(ch);
                }
                redraw_now = true;
                return;
            }
            if printable && ctrl && alt && !leader_pending {
                if let Some(ch) = unicode
                    && ch >= ' '
                {
                    client.type_text(ch);
                }
                redraw_now = true;
                return;
            }
            let mut mods = base_mods;
            if strip_shift {
                mods = Mods(mods.bits() & !Mods::SHIFT.bits());
            }
            let chord = KeyChord { mods, key: keycode };
            let action = handle_key_chord(&client.keymap, &mut client.mapper, chord);
            close = client.apply_key_action(action);
            redraw_now = true;
        } else if let Some(ch) = unicode
            && !ctrl
            && !alt
        {
            client.type_text(ch);
            redraw_now = true;
        }
    });

    if let Some(delta) = zoom {
        zoom_font(view, delta);
    }
    if paste {
        paste_clipboard(view);
    }
    if close {
        close_window_for(view);
    }
    if redraw_now {
        redraw(view);
    }
    glib::Propagation::Stop
}

fn apply_font_size(view: &TerminalView, next: f64) {
    let mut resized = false;
    VIEW.with(|cell| {
        if let Some(state) = cell.borrow_mut().as_mut() {
            if (next - state.client.theme.font.size).abs() <= f64::EPSILON {
                return;
            }
            state.client.theme.font.size = next;
            let measured = measure_font(&state.context, &state.client.theme);
            let (cw, ch) = measured.cell.pixels();
            state.client.cell_w = i32::from(cw).max(1);
            state.client.cell_h = i32::from(ch).max(1);
            state.client.cell_metrics = measured.cell;
            state.client.dirty = true;
            state.last_resize = None;
            resized = true;
        }
    });
    if resized {
        VIEW.with(|cell| {
            if let Some(state) = cell.borrow_mut().as_mut() {
                send_resize(state);
            }
        });
        view.queue_draw();
    }
}

fn zoom_font(view: &TerminalView, delta: f64) {
    let next = VIEW.with(|cell| {
        cell.borrow().as_ref().map(|state| {
            if delta == 0.0 {
                state.client.config.font.size
            } else {
                (state.client.theme.font.size + delta).clamp(MIN_FONT_SIZE, MAX_FONT_SIZE)
            }
        })
    });
    if let Some(next) = next {
        apply_font_size(view, next);
    }
}

fn paste_clipboard(view: &TerminalView) {
    let Some(display) = gdk::Display::default() else {
        return;
    };
    let clipboard = display.clipboard();
    let formats = clipboard.formats();
    let has_uri = formats.contain_mime_type("text/uri-list");
    let has_image = formats.contain_mime_type("image/png")
        || formats.contain_mime_type("image/jpeg")
        || formats.contain_mime_type("image/bmp")
        || formats.contain_mime_type("image/tiff");
    let view = view.clone();
    if has_uri {
        clipboard.read_async(
            &["text/uri-list"],
            glib::Priority::DEFAULT_IDLE,
            None::<&gio::Cancellable>,
            move |result| {
                let Ok((stream, _mime)) = result else {
                    return;
                };
                let view = view.clone();
                stream.read_bytes_async(
                    65_536,
                    glib::Priority::DEFAULT_IDLE,
                    None::<&gio::Cancellable>,
                    move |result| {
                        let Ok(bytes) = result else {
                            return;
                        };
                        let text = String::from_utf8_lossy(&bytes).into_owned();
                        let paths: Vec<PathBuf> = text
                            .lines()
                            .map(str::trim)
                            .filter(|line| !line.is_empty() && !line.starts_with('#'))
                            .filter_map(|line| gio::File::for_uri(line).path())
                            .collect();
                        if paths.is_empty() {
                            let view = view.clone();
                            VIEW.with(|cell| {
                                if let Some(state) = cell.borrow_mut().as_mut() {
                                    state.client.send(upload::paste_text_message(&text));
                                }
                            });
                            redraw(&view);
                        } else {
                            VIEW.with(|cell| {
                                if let Some(state) = cell.borrow_mut().as_mut() {
                                    state.client.handle_paths(paths);
                                }
                            });
                        }
                    },
                );
            },
        );
    } else if has_image {
        clipboard.read_texture_async(None::<&gio::Cancellable>, move |result| {
            let Ok(Some(texture)) = result else {
                return;
            };
            let width = texture.width();
            let height = texture.height();
            if width <= 0 || height <= 0 {
                return;
            }
            let mut rgba_pixels = vec![0u8; width as usize * height as usize * 4];
            texture.download(&mut rgba_pixels, width as usize * 4);
            let Ok(png) = upload::encode_png_rgba(width as u32, height as u32, &rgba_pixels) else {
                return;
            };
            VIEW.with(|cell| {
                if let Some(state) = cell.borrow_mut().as_mut() {
                    state.client.upload_pasted_image(png);
                }
            });
        });
    } else {
        clipboard.read_text_async(None::<&gio::Cancellable>, move |result| {
            let Ok(Some(text)) = result else {
                return;
            };
            VIEW.with(|cell| {
                if let Some(state) = cell.borrow_mut().as_mut() {
                    state.client.send(upload::paste_text_message(&text));
                }
            });
        });
    }
}

fn install_controllers(view: &TerminalView) {
    let key = gtk::EventControllerKey::new();
    let key_view = view.clone();
    key.connect_key_pressed(move |_controller, key, _code, state| {
        on_key_pressed(&key_view, key, state)
    });
    view.add_controller(key);

    let motion = gtk::EventControllerMotion::new();
    let motion_view = view.clone();
    motion.connect_motion(move |controller, x, y| {
        let state_mask = controller.current_event_state();
        let (mods, shift) = mods_from_state(state_mask);
        VIEW.with(|cell| {
            if let Some(state) = cell.borrow_mut().as_mut() {
                state.pointer_x = x;
                state.pointer_y = y;
                state
                    .client
                    .move_mouse(x.round() as i32, y.round() as i32, mods, shift);
            }
        });
        redraw(&motion_view);
    });
    view.add_controller(motion);

    let click = gtk::GestureClick::new();
    let click_view = view.clone();
    click.connect_pressed(move |gesture, _n, x, y| {
        let button = match gesture.current_button() {
            1 => MouseButton::Left,
            2 => MouseButton::Middle,
            3 => MouseButton::Right,
            _ => return,
        };
        let (mods, shift) = mods_from_state(gesture.current_event_state());
        VIEW.with(|cell| {
            if let Some(state) = cell.borrow_mut().as_mut() {
                state.client.begin_mouse_button(
                    button,
                    x.round() as i32,
                    y.round() as i32,
                    shift,
                    mods,
                );
            }
        });
        redraw(&click_view);
    });
    let release_view = view.clone();
    click.connect_released(move |gesture, _n, x, y| {
        let button = match gesture.current_button() {
            1 => MouseButton::Left,
            2 => MouseButton::Middle,
            3 => MouseButton::Right,
            _ => return,
        };
        let (mods, _shift) = mods_from_state(gesture.current_event_state());
        VIEW.with(|cell| {
            if let Some(state) = cell.borrow_mut().as_mut() {
                state
                    .client
                    .end_mouse_button(button, x.round() as i32, y.round() as i32, mods);
            }
        });
        redraw(&release_view);
    });
    view.add_controller(click);

    let scroll = gtk::EventControllerScroll::new(
        gtk::EventControllerScrollFlags::VERTICAL | gtk::EventControllerScrollFlags::DISCRETE,
    );
    let scroll_view = view.clone();
    scroll.connect_scroll(move |controller, _dx, dy| {
        let (mods, shift) = mods_from_state(controller.current_event_state());
        let delta = (-(dy * 120.0)).round() as i32;
        VIEW.with(|cell| {
            if let Some(state) = cell.borrow_mut().as_mut() {
                let x = state.pointer_x.round() as i32;
                let y = state.pointer_y.round() as i32;
                state.client.mouse_wheel(x, y, delta, mods, shift);
            }
        });
        redraw(&scroll_view);
        glib::Propagation::Stop
    });
    view.add_controller(scroll);

    let drop = gtk::DropTarget::new(gdk::FileList::static_type(), gdk::DragAction::COPY);
    drop.connect_drop(move |_target, value, _x, _y| {
        let Ok(files) = value.get::<gdk::FileList>() else {
            return false;
        };
        let paths: Vec<PathBuf> = files
            .files()
            .into_iter()
            .filter_map(|file| file.path())
            .collect();
        if paths.is_empty() {
            return false;
        }
        VIEW.with(|cell| {
            if let Some(state) = cell.borrow_mut().as_mut() {
                state.client.handle_paths(paths);
            }
        });
        true
    });
    view.add_controller(drop);
}

#[derive(Default)]
struct UpdateEffects {
    needs_resize: bool,
    style: Option<(bool, f64)>,
    title: Option<String>,
    clipboard: Option<String>,
    dialog: Option<String>,
    quit: bool,
    redraw: bool,
}

fn reload_local_config(view: &mut ViewState) -> (bool, Option<(bool, f64)>) {
    match Config::load() {
        Ok(config) => apply_config(view, config),
        Err(error) => {
            view.client.notice = Some((error.to_string(), Instant::now()));
            view.client.dirty = true;
            (false, None)
        }
    }
}

fn apply_config(view: &mut ViewState, config: Config) -> (bool, Option<(bool, f64)>) {
    let keymap = match Keymap::from_config(&config.keys) {
        Ok(keymap) => keymap,
        Err(error) => {
            view.client.notice = Some((error.to_string(), Instant::now()));
            view.client.dirty = true;
            return (false, None);
        }
    };
    let theme = Theme::from_config(&config);
    let font_changed = theme.font != view.client.theme.font;
    let old_chrome = (view.client.config.chrome.enabled, view.client.theme.opacity);
    let old_padding = view.client.config.chrome.padding;
    let old_tabs = view.client.config.tabs.position;
    view.client.keymap = keymap;
    view.client.mapper = KeyMapper::new();
    view.client.theme = theme;
    if font_changed {
        let measured = measure_font(&view.context, &view.client.theme);
        let (cw, ch) = measured.cell.pixels();
        view.client.cell_w = i32::from(cw).max(1);
        view.client.cell_h = i32::from(ch).max(1);
        view.client.cell_metrics = measured.cell;
        view.last_resize = None;
    }
    let new_chrome = (config.chrome.enabled, view.client.theme.opacity);
    let new_tabs = config.tabs.position;
    let padding_changed = config.chrome.padding != old_padding;
    view.client.config = config;
    let style_changed = new_chrome != old_chrome;
    if new_tabs != old_tabs {
        view.client.send(Message::TabsPosition {
            position: match new_tabs {
                TabsPosition::Top => tabs_position::TOP,
                TabsPosition::Bottom => tabs_position::BOTTOM,
            },
        });
    }
    let _ = view
        .client
        .switch_tx
        .send(ConnectionCommand::Config(Box::new(
            view.client.config.clone(),
        )));
    view.client.dirty = true;
    (
        font_changed || style_changed || padding_changed,
        style_changed.then_some(new_chrome),
    )
}

fn drain_updates(view: &mut ViewState) -> UpdateEffects {
    let mut effects = UpdateEffects::default();
    let mut redraw = false;
    while let Ok(update) = view.client.updates_rx.try_recv() {
        match update {
            ModelUpdate::Message { id, message } => {
                if id != view.client.current_id || view.client.awaiting_switch {
                    continue;
                }
                if let Message::Error(error) = &message
                    && error.code == error_code::SESSION_ENDED
                    && !view.client.return_stack.is_empty()
                {
                    view.client.begin_return();
                    continue;
                }
                match message {
                    Message::ReloadConfig => {
                        let (resize, style) = reload_local_config(view);
                        effects.needs_resize |= resize;
                        if style.is_some() {
                            effects.style = style;
                        }
                        redraw = true;
                    }
                    other => {
                        view.client.apply_message(other);
                        redraw = true;
                    }
                }
            }
            ModelUpdate::Closed { id, result } => {
                if id != view.client.current_id || view.client.awaiting_switch {
                    continue;
                }
                if !view.client.return_stack.is_empty() {
                    view.client.begin_return();
                } else if let Err(detail) = result {
                    view.client.error = Some(detail);
                    view.client.should_quit = true;
                }
            }
            ModelUpdate::Switched {
                id,
                spec,
                return_mode,
            } => {
                let previous = std::mem::replace(&mut view.client.current_spec, spec);
                if !return_mode {
                    view.client.return_stack.push(previous);
                }
                view.client.current_id = id;
                view.client.awaiting_switch = false;
                view.client.remote_ssh = view.client.current_spec.ssh.is_some();
                view.client.reset_for_switch();
                effects.needs_resize = true;
                redraw = true;
            }
            ModelUpdate::SwitchFailed { return_mode, error } => {
                if return_mode {
                    view.client.awaiting_switch = false;
                    view.client.error = Some(error);
                    view.client.should_quit = true;
                }
            }
        }
    }
    if let Some(dialog) = view.client.pending_dialog.take() {
        effects.dialog = Some(dialog);
    }
    if view.client.title_changed {
        view.client.title_changed = false;
        effects.title = Some(view.client.window_title.clone());
    }
    if let Some(text) = view.client.pending_clipboard.take() {
        effects.clipboard = Some(text);
    }
    if view.client.should_quit {
        effects.quit = true;
    }
    if redraw || view.client.dirty {
        view.client.dirty = false;
        view.client.damage_rows.clear();
        effects.redraw = true;
    } else if !view.client.damage_rows.is_empty() {
        let padding = view.client.padding();
        let cell_w = view.client.cell_w.max(1);
        let cell_h = view.client.cell_h.max(1);
        let _ = view.client.take_damage_rects(padding, cell_w, cell_h);
        effects.redraw = true;
    }
    effects
}

fn show_error_dialog(parent: &gtk::ApplicationWindow, text: &str) {
    let dialog = gtk::AlertDialog::builder()
        .message(text)
        .buttons(["OK"])
        .modal(true)
        .build();
    dialog.show(Some(parent));
}

fn apply_effects(effects: UpdateEffects) {
    let handles = UI.with(|cell| cell.borrow().clone());
    let Some(handles) = handles else {
        return;
    };
    if let Some(title) = effects.title {
        handles.window.set_title(Some(&title));
    }
    if let Some(text) = effects.clipboard
        && !text.is_empty()
        && let Some(display) = gdk::Display::default()
    {
        display.clipboard().set_text(&text);
    }
    if let Some((chrome_enabled, opacity)) = effects.style {
        handles.window.set_decorated(chrome_enabled);
        handles.window.set_opacity(opacity);
    }
    if let Some(dialog) = effects.dialog {
        show_error_dialog(&handles.window, &dialog);
    }
    if effects.needs_resize {
        VIEW.with(|cell| {
            if let Some(state) = cell.borrow_mut().as_mut() {
                send_resize(state);
            }
        });
    }
    if effects.redraw {
        handles.view.queue_draw();
    }
    if effects.quit {
        handles.window.close();
    }
}

fn drain_and_apply() {
    let effects = VIEW.with(|cell| {
        let mut borrow = cell.borrow_mut();
        let state = borrow.as_mut()?;
        Some(drain_updates(state))
    });
    if let Some(effects) = effects {
        apply_effects(effects);
    }
}

fn wake_main() {
    let has_ui = UI.with(|cell| cell.borrow().is_some());
    if has_ui {
        drain_and_apply();
    }
}

fn activate(app: &gtk::Application) {
    let (chrome_enabled, opacity, title, cell_w, cell_h, padding) = VIEW.with(|cell| {
        let borrow = cell.borrow();
        let Some(state) = borrow.as_ref() else {
            return (true, 1.0, "sodium".to_string(), 8, 16, Padding::default());
        };
        (
            state.client.config.chrome.enabled,
            state.client.theme.opacity,
            state.client.window_title.clone(),
            state.client.cell_w.max(1),
            state.client.cell_h.max(1),
            state.client.padding(),
        )
    });
    let view = glib::Object::builder::<TerminalView>().build();
    view.set_hexpand(true);
    view.set_vexpand(true);
    view.set_focusable(true);
    view.set_can_focus(true);
    install_controllers(&view);
    let width = cell_w * 80 + padding.horizontal();
    let height = cell_h * 24 + padding.vertical();
    let window = gtk::ApplicationWindow::builder()
        .application(app)
        .title(&title)
        .default_width(width.max(1))
        .default_height(height.max(1))
        .build();
    window.set_child(Some(&view));
    window.set_decorated(chrome_enabled);
    window.set_opacity(opacity);
    window.set_resizable(true);
    let close_view = view.clone();
    window.connect_close_request(move |_window| {
        let _ = &close_view;
        VIEW.with(|cell| {
            if let Some(state) = cell.borrow_mut().as_mut()
                && !state.client.should_quit
            {
                state.client.send(Message::Command(Command::Detach));
                state.client.should_quit = true;
            }
        });
        glib::Propagation::Proceed
    });
    UI.with(|cell| {
        *cell.borrow_mut() = Some(UiHandles {
            window: window.clone(),
            view: view.clone(),
        });
    });
    window.present();
    view.grab_focus();
    drain_and_apply();
}

fn run_window_loop(
    config: Config,
    keymap: Keymap,
    spec: ConnectionSpec,
    writer_tx: UnboundedSender<(u64, Message)>,
    switch_tx: UnboundedSender<ConnectionCommand>,
    updates_rx: Receiver<ModelUpdate>,
) -> Result<(), GuiError> {
    let client = ClientState::new(config, keymap, spec, writer_tx, switch_tx, updates_rx);
    let mut state = ViewState::new(client);
    let measured = measure_font(&state.context, &state.client.theme);
    let (cw, ch) = measured.cell.pixels();
    state.client.cell_w = i32::from(cw).max(1);
    state.client.cell_h = i32::from(ch).max(1);
    state.client.cell_metrics = measured.cell;
    VIEW.with(|cell| *cell.borrow_mut() = Some(state));

    let app = gtk::Application::builder()
        .application_id("org.sodium.gui")
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    app.connect_activate(activate);
    let _ = app.run_with_args::<&str>(&["sodium-gui"]);
    UI.with(|cell| {
        cell.borrow_mut().take();
    });
    let error = VIEW.with(|cell| {
        cell.borrow_mut()
            .take()
            .and_then(|state| state.client.error)
    });
    match error {
        Some(message) => Err(GuiError::Failed(message)),
        None => Ok(()),
    }
}

/// Run the native Linux client window over an already-handshaken connection.
pub(crate) async fn run(
    stream: ClientStream,
    config: Config,
    spec: ConnectionSpec,
) -> Result<(), GuiError> {
    let keymap =
        Keymap::from_config(&config.keys).map_err(|error| GuiError::Failed(error.to_string()))?;
    let (update_tx, update_rx) = channel::<ModelUpdate>(64);
    let (out_tx, out_rx) = unbounded_channel::<(u64, Message)>();
    let (cmd_tx, cmd_rx) = unbounded_channel::<ConnectionCommand>();
    let wake: Wake = Arc::new(|| {
        glib::MainContext::default().invoke(wake_main);
    });
    let (read_half, writer) = tokio::io::split(stream);
    let reader_task = spawn_reader(read_half, 1, update_tx.clone(), wake.clone());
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
        wake,
    ));
    let result = run_window_loop(config, keymap, spec, out_tx, cmd_tx, update_rx);
    supervisor.abort();
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_chord_maps_letters_and_shifted_symbols_like_the_windows_backend() {
        let (letter, strip) = key_chord_for(gdk::Key::C, Some('C')).expect("letter");
        assert_eq!(letter, KeyCode::Char(b'c'));
        assert!(!strip);
        let (symbol, strip) = key_chord_for(gdk::Key::exclam, Some('!')).expect("symbol");
        assert_eq!(symbol, KeyCode::Char(b'!'));
        assert!(strip);
        assert_eq!(
            key_chord_for(gdk::Key::F5, None),
            Some((KeyCode::F(5), false))
        );
        assert_eq!(key_chord_for(gdk::Key::eacute, Some('é')), None);
    }

    #[test]
    fn mods_from_state_maps_ctrl_alt_shift() {
        let state = gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::SHIFT_MASK;
        let (mods, shift) = mods_from_state(state);
        assert!(shift);
        assert!(mods.contains(Mods::CTRL));
        assert!(mods.contains(Mods::SHIFT));
        assert!(!mods.contains(Mods::ALT));
    }
}
