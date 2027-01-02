//! TUI attach client: handshake, input decoding, keymap, frames and Kitty forwarding.

use std::collections::{BTreeMap, HashSet};
use std::fmt;
use std::io::{self, Write};
use std::time::Duration;

use sodium_core::config::{Config, TabsPosition};
use sodium_core::copy_mode;
use sodium_core::keymap::{KeyChord, KeyMapper, KeyOutcome, Keymap};
use sodium_core::server::{read_client_message, write_client_message};
use sodium_proto::{
    CellMetrics, Command, Error, GraphicsPlace, Hello, HelloOk, KeyCode, Message, Mods,
    PROTOCOL_VERSION, Resize, ViewportMetrics,
};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite};
use tokio::time::Instant;

use crate::kitty::{self, CellRect, PendingImage};
use crate::render::{self, Screen};
use crate::term::{self, Size, TermGuard};

/// A TUI attach failure. Server-visible messages are printed verbatim.
#[derive(Debug)]
pub enum TuiError {
    Server(String),
    ConnectionLost(String),
    Protocol(String),
    Io(io::Error),
}

impl fmt::Display for TuiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TuiError::Server(message) => f.write_str(message),
            TuiError::ConnectionLost(detail) => write!(f, "connection lost: {detail}"),
            TuiError::Protocol(detail) => write!(f, "protocol error: {detail}"),
            TuiError::Io(error) => write!(f, "connection lost: {error}"),
        }
    }
}

impl std::error::Error for TuiError {}

impl From<io::Error> for TuiError {
    fn from(error: io::Error) -> Self {
        TuiError::Io(error)
    }
}

/// One decoded input item, keeping the original bytes for literal forwarding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedKey {
    pub chord: KeyChord,
    pub raw: Vec<u8>,
}

/// Decoder output: a key chord for the keymap or raw bytes that bypass it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecodedInput {
    Key(DecodedKey),
    Bytes(Vec<u8>),
}

enum ParseResult {
    NeedMore,
    Event(DecodedInput, usize),
}

/// Incremental terminal byte-stream decoder (control bytes, ESC alt, CSI/SS3, F-keys, UTF-8).
#[derive(Debug, Default)]
pub struct InputDecoder {
    pending: Vec<u8>,
}

impl InputDecoder {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn feed(&mut self, bytes: &[u8]) -> Vec<DecodedInput> {
        self.pending.extend_from_slice(bytes);
        let mut events = Vec::new();
        loop {
            match self.parse_one() {
                ParseResult::NeedMore => break,
                ParseResult::Event(event, consumed) => {
                    self.pending.drain(..consumed);
                    events.push(event);
                }
            }
        }
        events
    }

    /// True when the only pending input is a lone ESC, which may still be an Alt prefix.
    fn pending_escape(&self) -> bool {
        self.pending.as_slice() == [0x1b]
    }

    /// Resolve a lone pending ESC as Escape after the Alt-chord wait elapsed.
    fn flush_escape(&mut self) -> Option<DecodedInput> {
        if !self.pending_escape() {
            return None;
        }
        self.pending.clear();
        Some(DecodedInput::Key(DecodedKey {
            chord: KeyChord {
                mods: Mods::default(),
                key: KeyCode::Escape,
            },
            raw: vec![0x1b],
        }))
    }

    fn parse_one(&self) -> ParseResult {
        let bytes = &self.pending;
        if bytes.is_empty() {
            return ParseResult::NeedMore;
        }
        let paste_start = sodium_core::keymap::BRACKETED_PASTE_START;
        if bytes.starts_with(paste_start) {
            let rest = &bytes[paste_start.len()..];
            let end = sodium_core::keymap::BRACKETED_PASTE_END;
            if let Some(pos) = find(rest, end) {
                let total = paste_start.len() + pos + end.len();
                return ParseResult::Event(DecodedInput::Bytes(bytes[..total].to_vec()), total);
            }
            return ParseResult::NeedMore;
        }
        let first = bytes[0];
        if first == 0x1b {
            return self.parse_escape();
        }
        if first < 0x20 || first == 0x7f {
            let (chord, consumed) = control_chord(first);
            return ParseResult::Event(
                DecodedInput::Key(DecodedKey {
                    chord,
                    raw: bytes[..consumed].to_vec(),
                }),
                consumed,
            );
        }
        if first < 0x80 {
            let chord = KeyChord {
                mods: Mods::default(),
                key: KeyCode::Char(first),
            };
            return ParseResult::Event(
                DecodedInput::Key(DecodedKey {
                    chord,
                    raw: vec![first],
                }),
                1,
            );
        }
        let length = utf8_length(first);
        if bytes.len() < length {
            return ParseResult::NeedMore;
        }
        ParseResult::Event(DecodedInput::Bytes(bytes[..length].to_vec()), length)
    }

    fn parse_escape(&self) -> ParseResult {
        let bytes = &self.pending;
        if bytes.len() == 1 {
            return ParseResult::NeedMore;
        }
        match bytes[1] {
            b'[' => self.parse_csi(),
            b'O' => {
                if bytes.len() < 3 {
                    return ParseResult::NeedMore;
                }
                let key = match bytes[2] {
                    b'P' => KeyCode::F(1),
                    b'Q' => KeyCode::F(2),
                    b'R' => KeyCode::F(3),
                    b'S' => KeyCode::F(4),
                    b'A' => KeyCode::Up,
                    b'B' => KeyCode::Down,
                    b'C' => KeyCode::Right,
                    b'D' => KeyCode::Left,
                    b'H' => KeyCode::Home,
                    b'F' => KeyCode::End,
                    _ => {
                        return ParseResult::Event(DecodedInput::Bytes(bytes[..3].to_vec()), 3);
                    }
                };
                ParseResult::Event(
                    DecodedInput::Key(DecodedKey {
                        chord: KeyChord {
                            mods: Mods::default(),
                            key,
                        },
                        raw: bytes[..3].to_vec(),
                    }),
                    3,
                )
            }
            0x1b => ParseResult::Event(DecodedInput::Bytes(vec![0x1b]), 1),
            second if second < 0x20 || second == 0x7f => {
                let (mut chord, _) = control_chord(second);
                chord.mods = chord.mods.union(Mods::ALT);
                ParseResult::Event(
                    DecodedInput::Key(DecodedKey {
                        chord,
                        raw: bytes[..2].to_vec(),
                    }),
                    2,
                )
            }
            second if second < 0x80 => ParseResult::Event(
                DecodedInput::Key(DecodedKey {
                    chord: KeyChord {
                        mods: Mods::ALT,
                        key: KeyCode::Char(second),
                    },
                    raw: bytes[..2].to_vec(),
                }),
                2,
            ),
            second => {
                let length = 1 + utf8_length(second);
                if bytes.len() < length {
                    return ParseResult::NeedMore;
                }
                ParseResult::Event(DecodedInput::Bytes(bytes[..length].to_vec()), length)
            }
        }
    }

    fn parse_csi(&self) -> ParseResult {
        let bytes = &self.pending;
        let Some(final_rel) = bytes[2..]
            .iter()
            .position(|byte| (0x40..=0x7e).contains(byte))
        else {
            if bytes.len() > 32 {
                return ParseResult::Event(DecodedInput::Bytes(vec![0x1b]), 1);
            }
            return ParseResult::NeedMore;
        };
        let final_index = 2 + final_rel;
        let total = final_index + 1;
        let params = std::str::from_utf8(&bytes[2..final_index]).unwrap_or("");
        let final_byte = bytes[final_index];
        let raw = bytes[..total].to_vec();
        let with_mods = |key: KeyCode, mods: Mods| {
            ParseResult::Event(
                DecodedInput::Key(DecodedKey {
                    chord: KeyChord { mods, key },
                    raw: raw.clone(),
                }),
                total,
            )
        };
        match final_byte {
            b'A' => with_mods(KeyCode::Up, csi_mods(params)),
            b'B' => with_mods(KeyCode::Down, csi_mods(params)),
            b'C' => with_mods(KeyCode::Right, csi_mods(params)),
            b'D' => with_mods(KeyCode::Left, csi_mods(params)),
            b'H' => with_mods(KeyCode::Home, csi_mods(params)),
            b'F' => with_mods(KeyCode::End, csi_mods(params)),
            b'Z' => with_mods(KeyCode::Tab, Mods::SHIFT),
            b'u' => {
                let mut parts = params.split(';');
                let code = parts
                    .next()
                    .and_then(|part| part.split(':').next())
                    .and_then(|value| value.parse::<u16>().ok());
                let mods = parts
                    .next()
                    .and_then(|part| part.split(':').next())
                    .and_then(|value| value.parse::<u8>().ok())
                    .map(mods_from_param)
                    .unwrap_or_default();
                match code.and_then(kitty_csi_key) {
                    Some((key, shifted)) => {
                        let mods = if shifted {
                            mods.union(Mods::SHIFT)
                        } else {
                            mods
                        };
                        with_mods(key, mods)
                    }
                    None => ParseResult::Event(DecodedInput::Bytes(raw), total),
                }
            }
            b'P' => with_mods(KeyCode::F(1), csi_mods(params)),
            b'Q' => with_mods(KeyCode::F(2), csi_mods(params)),
            b'R' => with_mods(KeyCode::F(3), csi_mods(params)),
            b'S' => with_mods(KeyCode::F(4), csi_mods(params)),
            b'~' => {
                let mut parts = params.split(';');
                let code = parts.next().and_then(|part| part.parse::<u8>().ok());
                let mods = parts
                    .next()
                    .and_then(|part| part.parse::<u8>().ok())
                    .map(mods_from_param)
                    .unwrap_or_default();
                let key = match code {
                    Some(1 | 7) => Some(KeyCode::Home),
                    Some(2) => Some(KeyCode::Insert),
                    Some(3) => Some(KeyCode::Delete),
                    Some(4 | 8) => Some(KeyCode::End),
                    Some(5) => Some(KeyCode::PageUp),
                    Some(6) => Some(KeyCode::PageDown),
                    Some(11) => Some(KeyCode::F(1)),
                    Some(12) => Some(KeyCode::F(2)),
                    Some(13) => Some(KeyCode::F(3)),
                    Some(14) => Some(KeyCode::F(4)),
                    Some(15) => Some(KeyCode::F(5)),
                    Some(17) => Some(KeyCode::F(6)),
                    Some(18) => Some(KeyCode::F(7)),
                    Some(19) => Some(KeyCode::F(8)),
                    Some(20) => Some(KeyCode::F(9)),
                    Some(21) => Some(KeyCode::F(10)),
                    Some(23) => Some(KeyCode::F(11)),
                    Some(24) => Some(KeyCode::F(12)),
                    _ => None,
                };
                match key {
                    Some(key) => with_mods(key, mods),
                    None => ParseResult::Event(DecodedInput::Bytes(raw), total),
                }
            }
            _ => ParseResult::Event(DecodedInput::Bytes(raw), total),
        }
    }
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

fn utf8_length(first: u8) -> usize {
    if first & 0x80 == 0 {
        1
    } else if first & 0xe0 == 0xc0 {
        2
    } else if first & 0xf0 == 0xe0 {
        3
    } else if first & 0xf8 == 0xf0 {
        4
    } else {
        1
    }
}

fn control_chord(byte: u8) -> (KeyChord, usize) {
    let (key, mods) = match byte {
        0x09 => (KeyCode::Tab, Mods::default()),
        0x0d => (KeyCode::Enter, Mods::default()),
        0x7f => (KeyCode::Backspace, Mods::default()),
        0x00 => (KeyCode::Space, Mods::CTRL),
        0x01..=0x1a => (KeyCode::Char(byte - 1 + b'a'), Mods::CTRL),
        other => (KeyCode::Char(other), Mods::default()),
    };
    (KeyChord { mods, key }, 1)
}

/// Decode a Kitty keyboard protocol key code; returns the key and whether the code itself
/// implies Shift (an uppercase letter sent without the unshifted form).
fn kitty_csi_key(code: u16) -> Option<(KeyCode, bool)> {
    let key = match code {
        27 => KeyCode::Escape,
        13 => KeyCode::Enter,
        9 => KeyCode::Tab,
        8 | 127 => KeyCode::Backspace,
        32 => KeyCode::Space,
        33..=126 => {
            let byte = code as u8;
            if byte.is_ascii_uppercase() {
                return Some((KeyCode::Char(byte.to_ascii_lowercase()), true));
            }
            KeyCode::Char(byte)
        }
        _ => return None,
    };
    Some((key, false))
}

fn mods_from_param(param: u8) -> Mods {
    let bits = param.saturating_sub(1);
    let mut mods = Mods::default();
    if bits & 1 != 0 {
        mods = mods.union(Mods::SHIFT);
    }
    if bits & 2 != 0 {
        mods = mods.union(Mods::ALT);
    }
    if bits & 4 != 0 {
        mods = mods.union(Mods::CTRL);
    }
    mods
}

fn csi_mods(params: &str) -> Mods {
    let mut parts = params.split(';');
    match (parts.next(), parts.next()) {
        (Some(_), Some(second)) => second
            .parse::<u8>()
            .map(mods_from_param)
            .unwrap_or_default(),
        (Some(first), None) => {
            if params.contains(';') {
                Mods::default()
            } else {
                first
                    .parse::<u8>()
                    .ok()
                    .filter(|value| *value > 1)
                    .map(mods_from_param)
                    .unwrap_or_default()
            }
        }
        _ => Mods::default(),
    }
}

struct ImageData {
    width_px: u32,
    height_px: u32,
    rgba: Vec<u8>,
}

/// Attach the TUI to a connected stream: handshake before raw mode, then run until detach.
pub async fn attach<S>(stream: S, session: &str, config: &Config) -> Result<(), TuiError>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let mut keymap =
        Keymap::from_config(&config.keys).map_err(|error| TuiError::Protocol(error.to_string()))?;
    let size = term::terminal_size();
    let mut tabs_position = config.tabs.position;
    let (mut reader, mut writer) = tokio::io::split(stream);
    let hello = Message::Hello(Hello {
        version: PROTOCOL_VERSION,
        session: session.to_string(),
        cols: size.cols,
        rows: size.rows,
        cell_metrics: CellMetrics::default(),
        viewport: ViewportMetrics::default(),
        tabs_position: proto_tabs_position(tabs_position),
        // The host query runs after raw mode; unsupported hosts never emit graphics sequences.
        kitty_graphics: true,
    });
    write_client_message(&mut writer, &hello).await?;
    let reply = read_client_message(&mut reader).await?.ok_or_else(|| {
        TuiError::ConnectionLost("connection closed during handshake".to_string())
    })?;
    match reply {
        Message::HelloOk(HelloOk { .. }) => {}
        Message::Error(Error { message, .. }) => return Err(TuiError::Server(message)),
        other => {
            return Err(TuiError::Protocol(format!(
                "unexpected handshake response: {other:?}"
            )));
        }
    }

    let mut guard = TermGuard::enter(io::stdout())?;
    let mut stdin = tokio::io::stdin();
    let mut decoder = InputDecoder::new();
    let (kitty_supported, leftover) = detect_kitty(&mut guard, &mut stdin).await;
    // Feed any input typed during the 100 ms probe through the normal keymap path.
    let mut initial_events = decoder.feed(&leftover);

    let selection_color = sodium_proto::Color::Rgb(
        config.colors.selection.r,
        config.colors.selection.g,
        config.colors.selection.b,
    );
    let mut view = SessionView::new(size, selection_color);
    let mut mapper = KeyMapper::new();
    let mut prompt = PromptState::default();
    let mut copy_mode = false;
    let mut result: Result<(), TuiError> = Ok(());

    let (resize_tx, mut resize_rx) = tokio::sync::mpsc::unbounded_channel::<Size>();
    let resize_task = spawn_resize_watcher(size, resize_tx);
    let mut input_buf = vec![0u8; 8192];

    'outer: loop {
        if view.dirty {
            match view.draw(&mut guard, kitty_supported, tabs_position, &prompt) {
                Ok(()) => {}
                Err(error) => {
                    result = Err(error);
                    break;
                }
            }
        }

        let events = std::mem::take(&mut initial_events);
        if !events.is_empty() {
            match process_events(
                events,
                &keymap,
                &mut mapper,
                &mut prompt,
                &mut copy_mode,
                &mut writer,
            )
            .await
            {
                Ok(EventAction::Continue) => {
                    view.dirty = true;
                    continue;
                }
                Ok(EventAction::Detach) => break 'outer,
                Err(error) => {
                    result = Err(error);
                    break 'outer;
                }
            }
        }

        tokio::select! {
            frame = read_client_message(&mut reader) => {
                match frame {
                    Ok(Some(message)) => match message {
                        Message::CommandResult { ok, message, detach } => {
                            if !message.is_empty() {
                                prompt.notice = Some((message, Instant::now()));
                            } else if ok {
                                prompt.notice = None;
                            }
                            view.dirty = true;
                            if detach {
                                break 'outer;
                            }
                        }
                        Message::SessionRenamed { .. } => {
                            view.dirty = true;
                        }
                        Message::CopyMode { active } => {
                            copy_mode = active;
                            if !active {
                                prompt.close_search();
                            }
                            view.dirty = true;
                        }
                        Message::Yanked { text } => {
                            if !text.is_empty()
                                && let Err(error) = guard.write_all(&osc52_sequence(&text))
                            {
                                result = Err(TuiError::Io(error));
                                break 'outer;
                            }
                        }
                        Message::ReloadConfig => {
                            match Config::load() {
                                Ok(new_config) => match Keymap::from_config(&new_config.keys) {
                                    Ok(new_keymap) => {
                                        keymap = new_keymap;
                                        mapper = KeyMapper::new();
                                        tabs_position = new_config.tabs.position;
                                        let message = Message::TabsPosition {
                                            position: proto_tabs_position(tabs_position),
                                        };
                                        if let Err(error) =
                                            write_client_message(&mut writer, &message).await
                                        {
                                            result = Err(TuiError::Io(error));
                                            break 'outer;
                                        }
                                        prompt.notice = None;
                                    }
                                    Err(error) => {
                                        prompt.notice = Some((error.to_string(), Instant::now()));
                                    }
                                },
                                Err(error) => {
                                    prompt.notice = Some((error.to_string(), Instant::now()));
                                }
                            }
                            view.dirty = true;
                        }
                        other => {
                            match view.apply_message(other, kitty_supported) {
                                Ok(changed) => view.dirty |= changed,
                                Err(error) => {
                                    result = Err(error);
                                    break 'outer;
                                }
                            }
                        }
                    },
                    Ok(None) => {
                        result = Err(TuiError::ConnectionLost("server closed the connection".to_string()));
                        break 'outer;
                    }
                    Err(error) => {
                        result = Err(TuiError::Io(error));
                        break 'outer;
                    }
                }
            }
            read = stdin.read(&mut input_buf) => {
                match read {
                    Ok(0) => break 'outer,
                    Ok(count) => {
                        let events = decoder.feed(&input_buf[..count]);
                        match process_events(
                            events,
                            &keymap,
                            &mut mapper,
                            &mut prompt,
                            &mut copy_mode,
                            &mut writer,
                        )
                        .await
                        {
                            Ok(EventAction::Continue) => {
                                view.dirty = true;
                            }
                            Ok(EventAction::Detach) => break 'outer,
                            Err(error) => {
                                result = Err(error);
                                break 'outer;
                            }
                        }
                    }
                    Err(error) => {
                        result = Err(TuiError::Io(error));
                        break 'outer;
                    }
                }
            }
            _ = tokio::time::sleep(Duration::from_millis(50)), if decoder.pending_escape() => {
                let events: Vec<DecodedInput> =
                    decoder.flush_escape().into_iter().collect();
                match process_events(
                    events,
                    &keymap,
                    &mut mapper,
                    &mut prompt,
                    &mut copy_mode,
                    &mut writer,
                )
                .await
                {
                    Ok(EventAction::Continue) => {
                        view.dirty = true;
                    }
                    Ok(EventAction::Detach) => break 'outer,
                    Err(error) => {
                        result = Err(error);
                        break 'outer;
                    }
                }
            }
            Some(new_size) = resize_rx.recv() => {
                view.host = new_size;
                view.dirty = true;
                let message = Message::Resize(Resize {
                    cols: new_size.cols,
                    rows: new_size.rows,
                    cell_metrics: CellMetrics::default(),
                    viewport: ViewportMetrics::default(),
                });
                if let Err(error) = write_client_message(&mut writer, &message).await {
                    result = Err(TuiError::Io(error));
                    break 'outer;
                }
            }
        }
    }

    resize_task.abort();
    let restored = guard.restore();
    match result {
        Ok(()) => Ok(()),
        Err(error) => Err(error),
    }
    .and_then(|_| restored.map_err(TuiError::Io))
}

fn osc52_sequence(text: &str) -> Vec<u8> {
    let mut out = b"\x1b]52;c;".to_vec();
    out.extend_from_slice(&kitty::base64_encode(text.as_bytes()));
    out.push(0x07);
    out
}

fn proto_tabs_position(position: TabsPosition) -> u8 {
    match position {
        TabsPosition::Top => sodium_proto::tabs_position::TOP,
        TabsPosition::Bottom => sodium_proto::tabs_position::BOTTOM,
    }
}

fn tab_bar_row(screen: &Screen, position: TabsPosition) -> Option<u16> {
    if screen.rows == 0 {
        return None;
    }
    match position {
        TabsPosition::Top => Some(0),
        TabsPosition::Bottom => Some(screen.rows - 1),
    }
}

fn content_grid(screen: &Screen, tab_bar_row: Option<u16>) -> CellRect {
    if screen.rows == 0 || screen.cols == 0 {
        return CellRect {
            x: 0,
            y: 0,
            width: 0,
            height: 0,
        };
    }
    match tab_bar_row {
        Some(0) => CellRect {
            x: 0,
            y: 1,
            width: screen.cols,
            height: screen.rows - 1,
        },
        Some(_) => CellRect {
            x: 0,
            y: 0,
            width: screen.cols,
            height: screen.rows - 1,
        },
        None => CellRect {
            x: 0,
            y: 0,
            width: screen.cols,
            height: screen.rows,
        },
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EventAction {
    Continue,
    Detach,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum PromptKind {
    #[default]
    Command,
    Search,
}

#[derive(Debug, Default)]
struct PromptState {
    input: Option<String>,
    kind: PromptKind,
    notice: Option<(String, Instant)>,
}

impl PromptState {
    fn active(&self) -> bool {
        self.input.is_some()
    }

    fn open(&mut self) {
        self.input = Some(String::new());
        self.kind = PromptKind::Command;
        self.notice = None;
    }

    fn open_search(&mut self) {
        self.input = Some(String::new());
        self.kind = PromptKind::Search;
        self.notice = None;
    }

    fn close(&mut self) {
        self.input = None;
        self.kind = PromptKind::Command;
    }

    fn close_search(&mut self) {
        if self.kind == PromptKind::Search {
            self.close();
        }
    }

    fn take(&mut self) -> Option<(PromptKind, String)> {
        let kind = self.kind;
        let input = self.input.take()?;
        self.kind = PromptKind::Command;
        Some((kind, input))
    }

    fn append_char(&mut self, ch: char) {
        if let Some(input) = self.input.as_mut()
            && input.chars().count() < 512
        {
            input.push(ch);
        }
    }

    fn append_text(&mut self, text: &str) {
        for ch in text.chars() {
            if ch >= ' ' && ch != '\x7f' {
                self.append_char(ch);
            }
        }
    }

    fn backspace(&mut self) {
        if let Some(input) = self.input.as_mut() {
            input.pop();
        }
    }

    fn overlay(
        &self,
        screen: &Screen,
        position: TabsPosition,
    ) -> Option<(u16, Vec<char>, Option<usize>)> {
        if screen.cols == 0 || screen.rows == 0 {
            return None;
        }
        let row = tab_bar_row(screen, position)?;
        if let Some(input) = &self.input {
            let prefix = match self.kind {
                PromptKind::Command => ':',
                PromptKind::Search => '/',
            };
            let text: Vec<char> = format!("{prefix}{input}")
                .chars()
                .take(usize::from(screen.cols))
                .collect();
            let cursor = text.len().min(usize::from(screen.cols).saturating_sub(1));
            Some((row, text, Some(cursor)))
        } else if let Some((notice, at)) = &self.notice
            && at.elapsed() < Duration::from_secs(4)
        {
            let text = notice
                .chars()
                .take(usize::from(screen.cols))
                .collect::<Vec<_>>();
            Some((row, text, None))
        } else {
            None
        }
    }
}

async fn process_events<W: AsyncWrite + Unpin>(
    events: Vec<DecodedInput>,
    keymap: &Keymap,
    mapper: &mut KeyMapper,
    prompt: &mut PromptState,
    copy_mode: &mut bool,
    writer: &mut W,
) -> Result<EventAction, TuiError> {
    for event in events {
        if prompt.active() {
            match event {
                DecodedInput::Bytes(bytes) => {
                    if bytes.starts_with(sodium_core::keymap::BRACKETED_PASTE_START)
                        && bytes.ends_with(sodium_core::keymap::BRACKETED_PASTE_END)
                    {
                        let content = &bytes[sodium_core::keymap::BRACKETED_PASTE_START.len()
                            ..bytes.len() - sodium_core::keymap::BRACKETED_PASTE_END.len()];
                        prompt.append_text(&String::from_utf8_lossy(content));
                    } else {
                        prompt.append_text(&String::from_utf8_lossy(&bytes));
                    }
                }
                DecodedInput::Key(decoded) => {
                    let mods = decoded.chord.mods;
                    let key = decoded.chord.key;
                    if mods == Mods::default() {
                        match key {
                            KeyCode::Enter => {
                                if let Some((kind, input)) = prompt.take() {
                                    match kind {
                                        PromptKind::Command => {
                                            let line = input.trim().to_string();
                                            if !line.is_empty() {
                                                write_client_message(
                                                    writer,
                                                    &Message::CommandLine { line },
                                                )
                                                .await?;
                                            }
                                        }
                                        PromptKind::Search => {
                                            if !input.is_empty() {
                                                write_client_message(
                                                    writer,
                                                    &Message::CopyModeSearch { query: input },
                                                )
                                                .await?;
                                            }
                                        }
                                    }
                                }
                            }
                            KeyCode::Escape => prompt.close(),
                            KeyCode::Backspace => prompt.backspace(),
                            KeyCode::Char(ch) => prompt.append_char(char::from(ch)),
                            KeyCode::Space => prompt.append_char(' '),
                            _ => {}
                        }
                    } else if mods == Mods::CTRL && key == KeyCode::Char(b'c') {
                        prompt.close();
                    } else if mods == Mods::CTRL && key == KeyCode::Char(b'h') {
                        prompt.backspace();
                    }
                }
            }
            continue;
        }
        if *copy_mode {
            if let DecodedInput::Key(decoded) = event {
                if copy_mode::opens_search(decoded.chord) {
                    prompt.open_search();
                } else if let Some(action) = copy_mode::chord_action(decoded.chord) {
                    write_client_message(writer, &Message::CopyModeAction(action)).await?;
                }
            }
            continue;
        }
        match event {
            DecodedInput::Bytes(bytes) => {
                mapper.reset_repeat();
                write_client_message(writer, &Message::Input { bytes }).await?;
            }
            DecodedInput::Key(decoded) => match mapper.feed(keymap, decoded.chord) {
                KeyOutcome::Command(command) => {
                    if command == Command::CopyMode {
                        *copy_mode = true;
                    }
                    write_client_message(writer, &Message::Command(command)).await?;
                    if command == Command::Detach {
                        return Ok(EventAction::Detach);
                    }
                }
                KeyOutcome::Prompt => {
                    prompt.open();
                }
                KeyOutcome::Literal(_) => {
                    let chord = decoded.chord;
                    let plain_text = chord.mods == Mods::default()
                        && matches!(chord.key, KeyCode::Char(_) | KeyCode::Space);
                    if plain_text {
                        write_client_message(writer, &Message::Input { bytes: decoded.raw })
                            .await?;
                    } else {
                        write_client_message(
                            writer,
                            &Message::Key {
                                mods: chord.mods,
                                key: chord.key,
                            },
                        )
                        .await?;
                    }
                }
                KeyOutcome::Discard | KeyOutcome::Waiting => {}
            },
        }
    }
    Ok(EventAction::Continue)
}

struct SessionView {
    screen: Screen,
    host: Size,
    selection_color: sodium_proto::Color,
    images: BTreeMap<u32, ImageData>,
    pending_images: BTreeMap<u32, PendingImage>,
    placements: Vec<GraphicsPlace>,
    uploaded: HashSet<u32>,
    removed_images: Vec<u32>,
    rendered_placements: Vec<(u32, u32)>,
    dirty: bool,
}

impl SessionView {
    fn new(host: Size, selection_color: sodium_proto::Color) -> Self {
        Self {
            screen: Screen::new(),
            host,
            selection_color,
            images: BTreeMap::new(),
            pending_images: BTreeMap::new(),
            placements: Vec::new(),
            uploaded: HashSet::new(),
            removed_images: Vec::new(),
            rendered_placements: Vec::new(),
            dirty: true,
        }
    }

    fn draw<W: Write>(
        &mut self,
        guard: &mut TermGuard<W>,
        kitty_supported: bool,
        position: TabsPosition,
        prompt: &PromptState,
    ) -> Result<(), TuiError> {
        let mut output =
            render::render_body_with_selection(&self.screen, self.host, Some(self.selection_color));
        if kitty_supported {
            for (image_id, placement_id) in self.rendered_placements.drain(..) {
                output.extend_from_slice(&kitty::delete_placement_sequence(image_id, placement_id));
            }
            for image_id in self.removed_images.drain(..) {
                output.extend_from_slice(&kitty::delete_image_sequence(image_id));
            }
            for (image_id, image) in &self.images {
                if self.uploaded.insert(*image_id) {
                    output.extend_from_slice(&kitty::encode_transmit(
                        *image_id,
                        image.width_px,
                        image.height_px,
                        &image.rgba,
                    ));
                }
            }
            let bar_row = tab_bar_row(&self.screen, position);
            let panes = kitty::pane_rects(&self.screen, bar_row);
            let grid = content_grid(&self.screen, bar_row);
            let mut next_placement_ids: BTreeMap<u32, u32> = BTreeMap::new();
            for place in &self.placements {
                let Some(image) = self.images.get(&place.image_id) else {
                    continue;
                };
                if !self.uploaded.contains(&place.image_id) {
                    continue;
                }
                let Some(mut clipped) =
                    kitty::clip_placement(place, &panes, grid, (image.width_px, image.height_px))
                else {
                    continue;
                };
                // Kitty placement ids are unique per image; virtual placeholder rows share the
                // daemon placement id, so assign a fresh local id to each rendered row.
                let next = next_placement_ids.entry(place.image_id).or_insert(1);
                clipped.placement_id = *next;
                *next = next.saturating_add(1);
                output.extend_from_slice(&kitty::place_sequence(&clipped));
                self.rendered_placements
                    .push((place.image_id, clipped.placement_id));
            }
        }
        let visible_cols = usize::from(self.screen.cols.min(self.host.cols));
        let visible_rows = self.screen.rows.min(self.host.rows);
        let overlay = prompt
            .overlay(&self.screen, position)
            .filter(|(row, _, _)| *row < visible_rows && visible_cols > 0)
            .map(|(row, text, cursor_col)| {
                let text: Vec<char> = text.into_iter().take(visible_cols).collect();
                let cursor_col = cursor_col.map(|col| col.min(visible_cols - 1));
                (row, text, cursor_col)
            });
        let cursor = render::cursor_sequence(&self.screen, self.host);
        if let Some((row, text, cursor_col)) = overlay {
            let mut line: Vec<char> = text;
            line.resize(visible_cols, ' ');
            output.extend_from_slice(format!("\x1b[{};1H\x1b[7m", row + 1).as_bytes());
            let mut encoded = String::with_capacity(visible_cols);
            for ch in line {
                encoded.push(ch);
            }
            output.extend_from_slice(encoded.as_bytes());
            output.extend_from_slice(b"\x1b[0m");
            if let Some(col) = cursor_col {
                output.extend_from_slice(
                    format!("\x1b[{};{}H\x1b[?25h", row + 1, col + 1).as_bytes(),
                );
            } else {
                output.extend_from_slice(&cursor);
            }
        } else {
            output.extend_from_slice(&cursor);
        }
        guard.write_all(&output).map_err(TuiError::Io)?;
        self.dirty = false;
        Ok(())
    }

    fn apply_message(&mut self, message: Message, kitty_supported: bool) -> Result<bool, TuiError> {
        match message {
            Message::Full(full) => {
                self.screen.apply_full(&full).map_err(TuiError::Protocol)?;
                Ok(true)
            }
            Message::Cells(cells) => {
                self.screen.apply_cells(&cells);
                Ok(true)
            }
            Message::Cursor(cursor) => {
                self.screen.apply_cursor(&cursor);
                Ok(true)
            }
            Message::GraphicsImage(image) => {
                if !kitty_supported {
                    return Ok(false);
                }
                let complete = {
                    let entry = self
                        .pending_images
                        .entry(image.id)
                        .or_insert_with(|| PendingImage::new(&image));
                    kitty::apply_image_chunk(entry, &image)
                };
                if complete
                    && let Some(pending) = self.pending_images.remove(&image.id)
                    && pending.complete()
                {
                    self.images.insert(
                        image.id,
                        ImageData {
                            width_px: pending.width_px,
                            height_px: pending.height_px,
                            rgba: pending.rgba,
                        },
                    );
                    return Ok(true);
                }
                Ok(false)
            }
            Message::GraphicsPlace(place) => {
                if kitty_supported {
                    if !self.placements.contains(&place) {
                        self.placements.push(place);
                    }
                    Ok(true)
                } else {
                    Ok(false)
                }
            }
            Message::GraphicsRemove(remove) => {
                if !kitty_supported {
                    return Ok(false);
                }
                match remove.placement_id {
                    Some(placement_id) => {
                        self.placements.retain(|place| {
                            place.image_id != remove.image_id || place.placement_id != placement_id
                        });
                    }
                    None => {
                        self.placements
                            .retain(|place| place.image_id != remove.image_id);
                    }
                }
                if remove.remove_image {
                    self.images.remove(&remove.image_id);
                    self.pending_images.remove(&remove.image_id);
                    if self.uploaded.remove(&remove.image_id) {
                        self.removed_images.push(remove.image_id);
                    }
                }
                Ok(true)
            }
            Message::Error(Error { message, .. }) => Err(TuiError::Server(message)),
            _ => Ok(false),
        }
    }
}

async fn detect_kitty<W: Write, R: AsyncRead + Unpin>(
    guard: &mut TermGuard<W>,
    stdin: &mut R,
) -> (bool, Vec<u8>) {
    if guard.write_all(&kitty::query_sequence()).is_err() {
        return (false, Vec::new());
    }
    let deadline = Instant::now() + Duration::from_millis(100);
    let mut collected = Vec::new();
    let mut buffer = [0u8; 1024];
    loop {
        let now = Instant::now();
        if now >= deadline {
            break;
        }
        match tokio::time::timeout(deadline - now, stdin.read(&mut buffer)).await {
            Ok(Ok(0)) => break,
            Ok(Ok(count)) => {
                collected.extend_from_slice(&buffer[..count]);
                if kitty::parse_query_response(&collected) {
                    break;
                }
            }
            _ => break,
        }
    }
    let supported = kitty::parse_query_response(&collected);
    let leftover = if supported {
        strip_kitty_responses(&collected)
    } else {
        collected
    };
    (supported, leftover)
}

fn strip_kitty_responses(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index..].starts_with(b"\x1b_G")
            && let Some(end) = find(&bytes[index..], b"\x1b\\")
        {
            index += end + 2;
            continue;
        }
        out.push(bytes[index]);
        index += 1;
    }
    out
}

fn spawn_resize_watcher(
    initial: Size,
    tx: tokio::sync::mpsc::UnboundedSender<Size>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut last = initial;
        #[cfg(unix)]
        let mut winch =
            match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::window_change()) {
                Ok(signal) => signal,
                Err(_) => return,
            };
        loop {
            #[cfg(unix)]
            {
                if winch.recv().await.is_none() {
                    return;
                }
            }
            #[cfg(not(unix))]
            {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            let size = term::terminal_size();
            if size != last {
                last = size;
                if tx.send(size).is_err() {
                    return;
                }
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chords(decoder: &mut InputDecoder, bytes: &[u8]) -> Vec<DecodedInput> {
        decoder.feed(bytes)
    }

    fn key(mut events: Vec<DecodedInput>) -> KeyChord {
        match events.pop() {
            Some(DecodedInput::Key(decoded)) => decoded.chord,
            other => panic!("expected key, got {other:?}"),
        }
    }

    #[test]
    fn lone_escape_flushes_after_alt_wait() {
        let mut decoder = InputDecoder::new();
        assert!(decoder.feed(b"\x1b").is_empty());
        assert!(decoder.pending_escape());
        assert_eq!(
            decoder.flush_escape(),
            Some(DecodedInput::Key(DecodedKey {
                chord: KeyChord {
                    mods: Mods::default(),
                    key: KeyCode::Escape,
                },
                raw: vec![0x1b],
            }))
        );
        assert!(!decoder.pending_escape());
        assert!(decoder.flush_escape().is_none());

        assert!(decoder.feed(b"\x1b").is_empty());
        assert_eq!(
            key(chords(&mut decoder, b"x")),
            KeyChord {
                mods: Mods::ALT,
                key: KeyCode::Char(b'x')
            }
        );
        assert!(!decoder.pending_escape());
    }

    #[test]
    fn decodes_controls_alt_csi_fkeys_and_utf8() {
        let mut decoder = InputDecoder::new();
        assert_eq!(
            key(chords(&mut decoder, b"\x03")),
            KeyChord {
                mods: Mods::CTRL,
                key: KeyCode::Char(b'c')
            }
        );
        assert_eq!(
            key(chords(&mut decoder, b"\x1bx")),
            KeyChord {
                mods: Mods::ALT,
                key: KeyCode::Char(b'x')
            }
        );
        assert_eq!(
            key(chords(&mut decoder, b"\x1b[A")),
            KeyChord {
                mods: Mods::default(),
                key: KeyCode::Up
            }
        );
        assert_eq!(
            key(chords(&mut decoder, b"\x1b[1;5C")),
            KeyChord {
                mods: Mods::CTRL,
                key: KeyCode::Right
            }
        );
        assert_eq!(
            key(chords(&mut decoder, b"\x1b[1;2D")),
            KeyChord {
                mods: Mods::SHIFT,
                key: KeyCode::Left
            }
        );
        assert_eq!(
            key(chords(&mut decoder, b"\x1b[1;2C")),
            KeyChord {
                mods: Mods::SHIFT,
                key: KeyCode::Right
            }
        );
        assert_eq!(
            key(chords(&mut decoder, b"\x1b[15~")),
            KeyChord {
                mods: Mods::default(),
                key: KeyCode::F(5)
            }
        );
        assert_eq!(
            key(chords(&mut decoder, b"\x1bOP")),
            KeyChord {
                mods: Mods::default(),
                key: KeyCode::F(1)
            }
        );
        assert_eq!(
            key(chords(&mut decoder, b"a")),
            KeyChord {
                mods: Mods::default(),
                key: KeyCode::Char(b'a')
            }
        );
        assert_eq!(
            chords(&mut decoder, "é".as_bytes()),
            vec![DecodedInput::Bytes("é".as_bytes().to_vec())]
        );
        assert_eq!(
            chords(&mut decoder, b"\r"),
            vec![DecodedInput::Key(DecodedKey {
                chord: KeyChord {
                    mods: Mods::default(),
                    key: KeyCode::Enter
                },
                raw: b"\r".to_vec()
            })]
        );
        assert_eq!(
            key(chords(&mut decoder, b"\x1b[13;2u")),
            KeyChord {
                mods: Mods::SHIFT,
                key: KeyCode::Enter
            }
        );
        assert_eq!(
            key(chords(&mut decoder, b"\x1b[27u")),
            KeyChord {
                mods: Mods::default(),
                key: KeyCode::Escape
            }
        );
        assert_eq!(
            key(chords(&mut decoder, b"\x1b[99;5u")),
            KeyChord {
                mods: Mods::CTRL,
                key: KeyCode::Char(b'c')
            }
        );
        assert_eq!(
            chords(&mut decoder, b"\x1b[57441u"),
            vec![DecodedInput::Bytes(b"\x1b[57441u".to_vec())]
        );
    }

    #[tokio::test]
    async fn modified_enter_forwards_as_key_message_for_daemon_encoding() {
        let config = Config::default();
        let keymap = Keymap::from_config(&config.keys).expect("keymap");
        let mut mapper = KeyMapper::new();
        let mut prompt = PromptState::default();
        let mut copy_mode = false;
        let mut writer = Vec::new();
        let mut decoder = InputDecoder::new();

        let events = decoder.feed(b"\x1b[13;2u");
        process_events(
            events,
            &keymap,
            &mut mapper,
            &mut prompt,
            &mut copy_mode,
            &mut writer,
        )
        .await
        .expect("shift+enter");

        let len = u32::from_be_bytes([writer[0], writer[1], writer[2], writer[3]]) as usize;
        let message = sodium_proto::decode_frame(&writer[..4 + len]).expect("frame");
        assert!(matches!(
            message,
            Message::Key { mods, key } if mods == Mods::SHIFT && key == KeyCode::Enter
        ));
    }

    #[test]
    fn bracketed_paste_bypasses_keymap_and_waits_for_end() {
        let mut decoder = InputDecoder::new();
        let paste = b"\x1b[200~hello\x1b[201~";
        assert!(decoder.feed(&paste[..9]).is_empty());
        let events = decoder.feed(&paste[9..]);
        assert_eq!(events, vec![DecodedInput::Bytes(paste.to_vec())]);
    }

    #[test]
    fn leader_state_handles_double_leader_and_unbound_second_key() {
        let config = Config::default();
        let keymap = Keymap::from_config(&config.keys).expect("keymap");
        let mut mapper = KeyMapper::new();
        let leader = keymap.leader();
        assert_eq!(mapper.feed(&keymap, leader), KeyOutcome::Waiting);
        assert_eq!(mapper.feed(&keymap, leader), KeyOutcome::Literal(leader));
        assert_eq!(mapper.feed(&keymap, leader), KeyOutcome::Waiting);
        let unknown = KeyChord {
            mods: Mods::default(),
            key: KeyCode::Char(b'y'),
        };
        assert_eq!(mapper.feed(&keymap, unknown), KeyOutcome::Discard);
        assert_eq!(
            mapper.feed(
                &keymap,
                KeyChord {
                    mods: Mods::default(),
                    key: KeyCode::Char(b'c')
                }
            ),
            KeyOutcome::Literal(KeyChord {
                mods: Mods::default(),
                key: KeyCode::Char(b'c')
            })
        );
        let paste = b"\x1b[200~data\x1b[201~";
        let mut decoder = InputDecoder::new();
        assert_eq!(
            decoder.feed(paste),
            vec![DecodedInput::Bytes(paste.to_vec())]
        );
    }
    #[tokio::test]
    async fn prompt_edits_input_renders_overlay_and_sends_command_line() {
        let config = Config::default();
        let keymap = Keymap::from_config(&config.keys).expect("keymap");
        let mut mapper = KeyMapper::new();
        let mut prompt = PromptState::default();
        let mut copy_mode = false;
        let mut writer = Vec::new();
        let mut decoder = InputDecoder::new();

        // Leader + ':' opens the prompt and does not forward ':' to the pane.
        let open = decoder.feed(b"\x02:");
        assert_eq!(
            process_events(
                open,
                &keymap,
                &mut mapper,
                &mut prompt,
                &mut copy_mode,
                &mut writer
            )
            .await
            .expect("open prompt"),
            EventAction::Continue
        );
        assert!(prompt.active());
        assert!(writer.is_empty());

        let mut screen = Screen::new();
        screen
            .apply_full(&sodium_proto::Full {
                cols: 40,
                rows: 4,
                cells: vec![
                    sodium_proto::Cell::blank(
                        sodium_proto::Color::Default,
                        sodium_proto::Color::Default
                    );
                    160
                ],
            })
            .expect("screen");
        let (row, text, cursor) = prompt
            .overlay(&screen, TabsPosition::Top)
            .expect("prompt overlay");
        assert_eq!(row, 0);
        assert_eq!(text.first(), Some(&':'));
        assert_eq!(cursor, Some(1));

        // Backspace, edit, Enter sends CommandLine and closes the prompt.
        let typed = decoder.feed(b"x\x7frename-tab build\r");
        assert_eq!(
            process_events(
                typed,
                &keymap,
                &mut mapper,
                &mut prompt,
                &mut copy_mode,
                &mut writer
            )
            .await
            .expect("submit prompt"),
            EventAction::Continue
        );
        assert!(!prompt.active());
        let encoded = String::from_utf8_lossy(&writer);
        assert!(encoded.contains("CommandLine") || encoded.contains("rename-tab build"));
        assert!(encoded.contains("rename-tab build"));
    }

    #[tokio::test]
    async fn copy_mode_routes_keys_to_actions_and_yank_uses_osc52() {
        let config = Config::default();
        let keymap = Keymap::from_config(&config.keys).expect("keymap");
        let mut mapper = KeyMapper::new();
        let mut prompt = PromptState::default();
        let mut copy_mode = false;
        let mut writer = Vec::new();
        let mut decoder = InputDecoder::new();

        let open = decoder.feed(b"\x02[");
        process_events(
            open,
            &keymap,
            &mut mapper,
            &mut prompt,
            &mut copy_mode,
            &mut writer,
        )
        .await
        .expect("enter copy mode");
        assert!(copy_mode);

        writer.clear();
        let keys = decoder.feed(b"v\x1b[By");
        process_events(
            keys,
            &keymap,
            &mut mapper,
            &mut prompt,
            &mut copy_mode,
            &mut writer,
        )
        .await
        .expect("copy mode keys");
        let mut bytes = writer.as_slice();
        let mut actions = Vec::new();
        while !bytes.is_empty() {
            let len = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
            let message = sodium_proto::decode_frame(&bytes[..4 + len]).expect("frame");
            if let Message::CopyModeAction(action) = message {
                actions.push(action);
            }
            bytes = &bytes[4 + len..];
        }
        assert_eq!(
            actions,
            vec![
                sodium_proto::CopyModeAction::BeginSelection,
                sodium_proto::CopyModeAction::Down,
                sodium_proto::CopyModeAction::Yank,
            ]
        );
        let osc52 = osc52_sequence("hi");
        let text = String::from_utf8(osc52).expect("utf8");
        assert!(text.starts_with("\x1b]52;c;"));
        assert!(text.contains("aGk="));
        assert!(text.ends_with('\x07'));
    }

    #[tokio::test]
    async fn copy_mode_search_prompt_opens_submits_and_cancels() {
        let config = Config::default();
        let keymap = Keymap::from_config(&config.keys).expect("keymap");
        let mut mapper = KeyMapper::new();
        let mut prompt = PromptState::default();
        let mut copy_mode = false;
        let mut writer = Vec::new();
        let mut decoder = InputDecoder::new();

        let open = decoder.feed(b"\x02[");
        process_events(
            open,
            &keymap,
            &mut mapper,
            &mut prompt,
            &mut copy_mode,
            &mut writer,
        )
        .await
        .expect("enter copy mode");
        assert!(copy_mode);

        writer.clear();
        prompt.open_search();
        let mut screen = Screen::new();
        screen
            .apply_full(&sodium_proto::Full {
                cols: 40,
                rows: 4,
                cells: vec![
                    sodium_proto::Cell::blank(
                        sodium_proto::Color::Default,
                        sodium_proto::Color::Default
                    );
                    160
                ],
            })
            .expect("screen");
        let (_, text, cursor) = prompt
            .overlay(&screen, TabsPosition::Top)
            .expect("search overlay");
        assert_eq!(text.first(), Some(&'/'));
        assert_eq!(cursor, Some(1));
        prompt.close();

        let typed = decoder.feed(b"/target\r");
        process_events(
            typed,
            &keymap,
            &mut mapper,
            &mut prompt,
            &mut copy_mode,
            &mut writer,
        )
        .await
        .expect("submit search");
        assert!(copy_mode);
        assert!(!prompt.active());
        let mut bytes = writer.as_slice();
        let mut queries = Vec::new();
        while !bytes.is_empty() {
            let len = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
            let message = sodium_proto::decode_frame(&bytes[..4 + len]).expect("frame");
            if let Message::CopyModeSearch { query } = message {
                queries.push(query);
            }
            bytes = &bytes[4 + len..];
        }
        assert_eq!(queries, vec!["target".to_string()]);

        let cancel = vec![DecodedInput::Key(DecodedKey {
            chord: KeyChord {
                mods: Mods::default(),
                key: KeyCode::Escape,
            },
            raw: vec![0x1b],
        })];
        let close = decoder.feed(b"/unfinished");
        process_events(
            close,
            &keymap,
            &mut mapper,
            &mut prompt,
            &mut copy_mode,
            &mut writer,
        )
        .await
        .expect("open search");
        assert!(prompt.active());
        process_events(
            cancel,
            &keymap,
            &mut mapper,
            &mut prompt,
            &mut copy_mode,
            &mut writer,
        )
        .await
        .expect("cancel search");
        assert!(!prompt.active());
        assert!(copy_mode);
    }
}
