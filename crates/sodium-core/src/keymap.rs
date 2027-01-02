//! Chord grammar, default keybindings and the client keymap state machine (R30, R41–R46, R59).

use std::collections::BTreeMap;
use std::fmt;

use sodium_proto::{Command, KeyCode, Mods, PaneResizeDirection, PaneSwapDirection};

use crate::config::{DEFAULT_LEADER, KeysConfig};

pub const BRACKETED_PASTE_START: &[u8] = b"\x1b[200~";
pub const BRACKETED_PASTE_END: &[u8] = b"\x1b[201~";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeymapError {
    message: String,
}

impl KeymapError {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl fmt::Display for KeymapError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for KeymapError {}

/// One parsed chord: modifier bits plus a single key token.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyChord {
    pub mods: Mods,
    pub key: KeyCode,
}

/// A configured binding before resolution against the leader chord.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Binding {
    Direct(KeyChord),
    Leader(KeyChord),
}

/// Client-side key actions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Action {
    NewTab,
    NewPane,
    NextTab,
    PrevTab,
    SelectTab(u8),
    CloseTab,
    NextPane,
    FocusLeft,
    FocusRight,
    FocusUp,
    FocusDown,
    ClosePane,
    ToggleZoom,
    NewFloatingPane,
    ResizeLeft(u16),
    ResizeRight(u16),
    ResizeUp(u16),
    ResizeDown(u16),
    SwapPaneUp,
    SwapPaneDown,
    Detach,
    CommandPrompt,
    CopyMode,
    ScrollUp,
    ScrollDown,
    ScrollTop,
    ScrollBottom,
}

impl Action {
    pub fn name(self) -> String {
        match self {
            Action::NewTab => "new-tab".to_string(),
            Action::NewPane => "new-pane".to_string(),
            Action::NextTab => "next-tab".to_string(),
            Action::PrevTab => "prev-tab".to_string(),
            Action::SelectTab(index) => format!("select-tab-{index}"),
            Action::CloseTab => "close-tab".to_string(),
            Action::NextPane => "next-pane".to_string(),
            Action::FocusLeft => "focus-left".to_string(),
            Action::FocusRight => "focus-right".to_string(),
            Action::FocusUp => "focus-up".to_string(),
            Action::FocusDown => "focus-down".to_string(),
            Action::ClosePane => "close-pane".to_string(),
            Action::ToggleZoom => "zoom-pane".to_string(),
            Action::NewFloatingPane => "new-floating-pane".to_string(),
            Action::ResizeLeft(cells) => format!("resize-left-{cells}"),
            Action::ResizeRight(cells) => format!("resize-right-{cells}"),
            Action::ResizeUp(cells) => format!("resize-up-{cells}"),
            Action::ResizeDown(cells) => format!("resize-down-{cells}"),
            Action::SwapPaneUp => "swap-pane-up".to_string(),
            Action::SwapPaneDown => "swap-pane-down".to_string(),
            Action::Detach => "detach".to_string(),
            Action::CommandPrompt => "command-prompt".to_string(),
            Action::CopyMode => "copy-mode".to_string(),
            Action::ScrollUp => "scroll-up".to_string(),
            Action::ScrollDown => "scroll-down".to_string(),
            Action::ScrollTop => "scroll-top".to_string(),
            Action::ScrollBottom => "scroll-bottom".to_string(),
        }
    }

    pub fn from_name(name: &str) -> Option<Action> {
        match name {
            "new-tab" => Some(Action::NewTab),
            "new-pane" => Some(Action::NewPane),
            "next-tab" => Some(Action::NextTab),
            "prev-tab" => Some(Action::PrevTab),
            "close-tab" => Some(Action::CloseTab),
            "next-pane" => Some(Action::NextPane),
            "focus-left" => Some(Action::FocusLeft),
            "focus-right" => Some(Action::FocusRight),
            "focus-up" => Some(Action::FocusUp),
            "focus-down" => Some(Action::FocusDown),
            "close-pane" => Some(Action::ClosePane),
            "zoom-pane" => Some(Action::ToggleZoom),
            "new-floating-pane" => Some(Action::NewFloatingPane),
            "swap-pane-up" => Some(Action::SwapPaneUp),
            "swap-pane-down" => Some(Action::SwapPaneDown),
            "detach" => Some(Action::Detach),
            "command-prompt" => Some(Action::CommandPrompt),
            "copy-mode" => Some(Action::CopyMode),
            "scroll-up" => Some(Action::ScrollUp),
            "scroll-down" => Some(Action::ScrollDown),
            "scroll-top" => Some(Action::ScrollTop),
            "scroll-bottom" => Some(Action::ScrollBottom),
            _ => {
                let resize_actions = [
                    ("resize-left-", Action::ResizeLeft as fn(u16) -> Action),
                    ("resize-right-", Action::ResizeRight),
                    ("resize-up-", Action::ResizeUp),
                    ("resize-down-", Action::ResizeDown),
                ];
                for (prefix, make) in resize_actions {
                    if let Some(suffix) = name.strip_prefix(prefix) {
                        let cells = suffix.parse::<u16>().ok()?;
                        if (1..=1000).contains(&cells) {
                            return Some(make(cells));
                        }
                        return None;
                    }
                }
                let suffix = name.strip_prefix("select-tab-")?;
                if suffix.len() == 1 {
                    let digit = suffix.as_bytes()[0];
                    if (b'1'..=b'9').contains(&digit) {
                        return Some(Action::SelectTab(digit - b'0'));
                    }
                }
                None
            }
        }
    }

    fn is_repeatable(self) -> bool {
        matches!(
            self,
            Action::ResizeLeft(_)
                | Action::ResizeRight(_)
                | Action::ResizeUp(_)
                | Action::ResizeDown(_)
        )
    }

    fn is_scroll(self) -> bool {
        matches!(
            self,
            Action::ScrollUp | Action::ScrollDown | Action::ScrollTop | Action::ScrollBottom
        )
    }

    /// Protocol command for this action, or `None` for client-local actions such as the prompt.
    pub fn to_command(self) -> Option<Command> {
        Some(match self {
            Action::NewTab => Command::NewTab,
            Action::NewPane => Command::NewPane,
            Action::NextTab => Command::NextTab,
            Action::PrevTab => Command::PrevTab,
            Action::SelectTab(index) => Command::SelectTab(u16::from(index)),
            Action::CloseTab => Command::CloseTab,
            Action::NextPane => Command::NextPane,
            Action::FocusLeft => Command::FocusPaneLeft,
            Action::FocusRight => Command::FocusPaneRight,
            Action::FocusUp => Command::FocusPaneUp,
            Action::FocusDown => Command::FocusPaneDown,
            Action::ClosePane => Command::ClosePane,
            Action::ToggleZoom => Command::ToggleZoom,
            Action::NewFloatingPane => Command::NewFloatingPane,
            Action::ResizeLeft(cells) => Command::ResizePane {
                direction: PaneResizeDirection::Left,
                cells,
            },
            Action::ResizeRight(cells) => Command::ResizePane {
                direction: PaneResizeDirection::Right,
                cells,
            },
            Action::ResizeUp(cells) => Command::ResizePane {
                direction: PaneResizeDirection::Up,
                cells,
            },
            Action::ResizeDown(cells) => Command::ResizePane {
                direction: PaneResizeDirection::Down,
                cells,
            },
            Action::SwapPaneUp => Command::SwapPane {
                direction: PaneSwapDirection::Up,
            },
            Action::SwapPaneDown => Command::SwapPane {
                direction: PaneSwapDirection::Down,
            },
            Action::Detach => Command::Detach,
            Action::CommandPrompt => return None,
            Action::CopyMode => Command::CopyMode,
            Action::ScrollUp => Command::ScrollUp,
            Action::ScrollDown => Command::ScrollDown,
            Action::ScrollTop => Command::ScrollTop,
            Action::ScrollBottom => Command::ScrollBottom,
        })
    }
}

/// Resolved keymap with direct chords and leader-second-key lookups.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Keymap {
    leader: KeyChord,
    direct: BTreeMap<u32, Action>,
    leader_keys: BTreeMap<u32, Action>,
}

impl Default for Keymap {
    fn default() -> Self {
        Self::from_config(&KeysConfig {
            leader: DEFAULT_LEADER.to_string(),
            bind: BTreeMap::new(),
        })
        .expect("default keymap must be valid")
    }
}

impl Keymap {
    /// Build and validate an effective keymap from raw config values.
    pub fn from_config(keys: &KeysConfig) -> Result<Keymap, KeymapError> {
        let leader = parse_direct_chord(&keys.leader).map_err(|error| {
            KeymapError::new(format!("invalid leader '{}': {error}", keys.leader))
        })?;

        let mut specs: BTreeMap<Action, Binding> = default_specs();
        for (name, raw) in &keys.bind {
            let action = Action::from_name(name)
                .ok_or_else(|| KeymapError::new(format!("unknown action '{name}'")))?;
            let binding = parse_binding(name, raw)?;
            specs.insert(action, binding);
        }

        let mut direct: BTreeMap<u32, Action> = BTreeMap::new();
        let mut leader_keys: BTreeMap<u32, Action> = BTreeMap::new();
        for (action, binding) in specs {
            match binding {
                Binding::Direct(chord) => {
                    if chord == leader {
                        return Err(KeymapError::new(format!(
                            "action '{}' direct chord conflicts with the leader chord",
                            action.name()
                        )));
                    }
                    let code = chord_code(chord);
                    if let Some(existing) = direct.insert(code, action) {
                        return Err(KeymapError::new(format!(
                            "duplicate direct chord for actions '{}' and '{}'",
                            existing.name(),
                            action.name()
                        )));
                    }
                }
                Binding::Leader(chord) => {
                    let code = chord_code(chord);
                    if let Some(existing) = leader_keys.insert(code, action) {
                        return Err(KeymapError::new(format!(
                            "duplicate leader sequence for actions '{}' and '{}'",
                            existing.name(),
                            action.name()
                        )));
                    }
                }
            }
        }
        Ok(Keymap {
            leader,
            direct,
            leader_keys,
        })
    }

    pub fn leader(&self) -> KeyChord {
        self.leader
    }

    pub fn direct_action(&self, chord: KeyChord) -> Option<Action> {
        self.direct.get(&chord_code(chord)).copied()
    }

    pub fn leader_action(&self, key: KeyCode) -> Option<Action> {
        self.leader_chord_action(KeyChord {
            mods: Mods::default(),
            key,
        })
    }

    pub fn leader_chord_action(&self, chord: KeyChord) -> Option<Action> {
        self.leader_keys.get(&chord_code(chord)).copied()
    }
}

/// Validate config key tables without keeping the keymap (wired into config load).
pub fn validate_keys(keys: &KeysConfig) -> Result<(), KeymapError> {
    Keymap::from_config(keys).map(|_| ())
}

fn default_specs() -> BTreeMap<Action, Binding> {
    let leader_binding = |byte: u8| {
        Binding::Leader(KeyChord {
            mods: Mods::default(),
            key: KeyCode::Char(byte),
        })
    };
    let leader_chord = |mods: Mods, key: KeyCode| Binding::Leader(KeyChord { mods, key });
    let mut specs = BTreeMap::new();
    specs.insert(Action::NewTab, leader_binding(b'c'));
    specs.insert(Action::NewPane, leader_binding(b's'));
    specs.insert(Action::NextTab, leader_binding(b'n'));
    specs.insert(Action::PrevTab, leader_binding(b'p'));
    for index in 1u8..=9 {
        specs.insert(Action::SelectTab(index), leader_binding(b'0' + index));
    }
    specs.insert(Action::CloseTab, leader_binding(b'x'));
    specs.insert(Action::NextPane, leader_binding(b'o'));
    specs.insert(Action::ClosePane, leader_binding(b'k'));
    specs.insert(Action::ToggleZoom, leader_binding(b'z'));
    specs.insert(Action::NewFloatingPane, leader_binding(b'f'));
    specs.insert(
        Action::ResizeLeft(1),
        leader_chord(Mods::CTRL, KeyCode::Left),
    );
    specs.insert(
        Action::ResizeLeft(5),
        leader_chord(Mods::ALT, KeyCode::Left),
    );
    specs.insert(
        Action::ResizeRight(1),
        leader_chord(Mods::CTRL, KeyCode::Right),
    );
    specs.insert(
        Action::ResizeRight(5),
        leader_chord(Mods::ALT, KeyCode::Right),
    );
    specs.insert(Action::ResizeUp(1), leader_chord(Mods::CTRL, KeyCode::Up));
    specs.insert(Action::ResizeUp(5), leader_chord(Mods::ALT, KeyCode::Up));
    specs.insert(
        Action::ResizeDown(1),
        leader_chord(Mods::CTRL, KeyCode::Down),
    );
    specs.insert(
        Action::ResizeDown(5),
        leader_chord(Mods::ALT, KeyCode::Down),
    );
    specs.insert(Action::SwapPaneUp, leader_binding(b'{'));
    specs.insert(Action::SwapPaneDown, leader_binding(b'}'));
    specs.insert(Action::Detach, leader_binding(b'd'));
    specs.insert(Action::CommandPrompt, leader_binding(b':'));
    specs.insert(Action::CopyMode, leader_binding(b'['));
    specs.insert(
        Action::ScrollUp,
        leader_chord(Mods::CTRL, KeyCode::Char(b'u')),
    );
    specs.insert(
        Action::ScrollDown,
        leader_chord(Mods::CTRL, KeyCode::Char(b'd')),
    );
    specs.insert(Action::ScrollTop, leader_binding(b'g'));
    specs.insert(
        Action::ScrollBottom,
        leader_chord(Mods::SHIFT, KeyCode::Char(b'g')),
    );
    specs
}

fn parse_binding(action: &str, raw: &str) -> Result<Binding, KeymapError> {
    let tokens: Vec<&str> = raw.split_whitespace().collect();
    if tokens
        .first()
        .map(|token| token.eq_ignore_ascii_case("leader"))
        .unwrap_or(false)
    {
        if tokens.len() != 2 {
            return Err(KeymapError::new(format!(
                "action '{action}' leader binding '{raw}' must be 'leader <key>'"
            )));
        }
        let chord = parse_leader_chord(tokens[1]).map_err(|error| {
            KeymapError::new(format!(
                "action '{action}' leader binding '{raw}' is invalid: {error}"
            ))
        })?;
        Ok(Binding::Leader(chord))
    } else {
        let chord = parse_direct_chord(raw)?;
        Ok(Binding::Direct(chord))
    }
}

fn parse_leader_chord(raw: &str) -> Result<KeyChord, KeymapError> {
    if raw == "+" {
        return Ok(KeyChord {
            mods: Mods::default(),
            key: KeyCode::Char(b'+'),
        });
    }
    let bytes = raw.as_bytes();
    if bytes.len() == 1 && bytes[0].is_ascii_uppercase() {
        return Ok(KeyChord {
            mods: Mods::SHIFT,
            key: KeyCode::Char(bytes[0].to_ascii_lowercase()),
        });
    }
    if raw.contains('+') {
        return parse_key(raw);
    }
    Ok(KeyChord {
        mods: Mods::default(),
        key: parse_plain_key(raw)?,
    })
}

/// Parse a general chord allowing plain keys and `ctrl`/`alt`/`shift` modifiers (R59).
pub fn parse_pane_key(spec: &str) -> Result<KeyChord, KeymapError> {
    parse_key(spec)
}

/// Parse a direct config chord, rejecting bare printable and plain key chords.
pub fn parse_direct_chord(spec: &str) -> Result<KeyChord, KeymapError> {
    let chord = parse_key(spec)?;
    let has_direct_modifier = chord.mods.contains(Mods::CTRL) || chord.mods.contains(Mods::ALT);
    let is_function_key = matches!(chord.key, KeyCode::F(_));
    let is_shift_navigation = chord.mods == Mods::SHIFT
        && matches!(
            chord.key,
            KeyCode::Up
                | KeyCode::Down
                | KeyCode::Left
                | KeyCode::Right
                | KeyCode::Home
                | KeyCode::End
                | KeyCode::PageUp
                | KeyCode::PageDown
                | KeyCode::Insert
                | KeyCode::Delete
        );
    if !has_direct_modifier && !is_function_key && !is_shift_navigation {
        return Err(KeymapError::new(format!(
            "direct chord '{spec}' must include ctrl or alt, be a function key, or be shift plus a navigation key"
        )));
    }
    Ok(chord)
}

/// Parse one plain key token with no modifiers (leader second key).
pub fn parse_plain_key(spec: &str) -> Result<KeyCode, KeymapError> {
    if spec.contains('+') || spec.chars().any(char::is_whitespace) {
        return Err(KeymapError::new(format!(
            "plain key '{spec}' must not contain modifiers"
        )));
    }
    parse_key_token(spec, true)
}

fn parse_key(spec: &str) -> Result<KeyChord, KeymapError> {
    if spec.is_empty() {
        return Err(KeymapError::new("malformed chord ''"));
    }
    let parts: Vec<&str> = spec.split('+').collect();
    if parts.iter().any(|part| part.is_empty()) {
        return Err(KeymapError::new(format!("malformed chord '{spec}'")));
    }
    let key_token = parts[parts.len() - 1];
    let key = parse_key_token(key_token, false)
        .map_err(|error| KeymapError::new(format!("{error} in chord '{spec}'")))?;
    let mut bits = 0u8;
    for modifier in &parts[..parts.len() - 1] {
        let lower = modifier.to_ascii_lowercase();
        let bit = match lower.as_str() {
            "ctrl" => Mods::CTRL.bits(),
            "alt" => Mods::ALT.bits(),
            "shift" => Mods::SHIFT.bits(),
            other => {
                return Err(KeymapError::new(format!(
                    "unknown modifier '{other}' in chord '{spec}'"
                )));
            }
        };
        if bits & bit != 0 {
            return Err(KeymapError::new(format!(
                "duplicate modifier '{lower}' in chord '{spec}'"
            )));
        }
        bits |= bit;
    }
    Ok(KeyChord {
        mods: Mods(bits),
        key,
    })
}

fn parse_key_token(token: &str, allow_punctuation: bool) -> Result<KeyCode, KeymapError> {
    let lower = token.to_ascii_lowercase();
    if lower.len() == 1 {
        let byte = lower.as_bytes()[0];
        if byte.is_ascii_alphanumeric() || (allow_punctuation && byte.is_ascii_graphic()) {
            return Ok(KeyCode::Char(byte));
        }
        return Err(KeymapError::new(format!("invalid key '{token}'")));
    }
    let key = match lower.as_str() {
        "enter" => KeyCode::Enter,
        "tab" => KeyCode::Tab,
        "backspace" => KeyCode::Backspace,
        "escape" => KeyCode::Escape,
        "space" => KeyCode::Space,
        "up" => KeyCode::Up,
        "down" => KeyCode::Down,
        "left" => KeyCode::Left,
        "right" => KeyCode::Right,
        "home" => KeyCode::Home,
        "end" => KeyCode::End,
        "pageup" => KeyCode::PageUp,
        "pagedown" => KeyCode::PageDown,
        "insert" => KeyCode::Insert,
        "delete" => KeyCode::Delete,
        _ => {
            if let Some(number) = lower.strip_prefix('f')
                && !number.is_empty()
                && number.bytes().all(|byte| byte.is_ascii_digit())
                && let Ok(value) = number.parse::<u8>()
                && (1..=12).contains(&value)
            {
                return Ok(KeyCode::F(value));
            }
            return Err(KeymapError::new(format!("unknown key '{token}'")));
        }
    };
    Ok(key)
}

fn key_code(key: KeyCode) -> u32 {
    match key {
        KeyCode::Char(byte) => u32::from(byte),
        KeyCode::Enter => 256,
        KeyCode::Tab => 257,
        KeyCode::Backspace => 258,
        KeyCode::Escape => 259,
        KeyCode::Space => 260,
        KeyCode::Up => 261,
        KeyCode::Down => 262,
        KeyCode::Left => 263,
        KeyCode::Right => 264,
        KeyCode::Home => 265,
        KeyCode::End => 266,
        KeyCode::PageUp => 267,
        KeyCode::PageDown => 268,
        KeyCode::Insert => 269,
        KeyCode::Delete => 270,
        KeyCode::F(number) => 300 + u32::from(number),
    }
}

fn chord_code(chord: KeyChord) -> u32 {
    let (mods, key) = match chord {
        KeyChord {
            mods,
            key: KeyCode::Char(byte),
        } if mods == Mods::default() && byte.is_ascii_uppercase() => {
            (Mods::SHIFT, KeyCode::Char(byte.to_ascii_lowercase()))
        }
        chord => (chord.mods, chord.key),
    };
    (u32::from(mods.bits()) << 20) | key_code(key)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MapperState {
    #[default]
    Normal,
    Leader,
    /// A repeatable resize chord stays latched until a different chord arrives.
    Repeat {
        chord: KeyChord,
        command: Command,
    },
    /// A scroll action stays latched for modified scroll chords without the leader.
    ScrollRepeat,
}

/// Result of feeding one chord to the client keymap state machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyOutcome {
    /// A bound action mapped to its protocol command.
    Command(Command),
    /// A client-local command prompt action.
    Prompt,
    /// Literal input forwarded to the terminal, including a doubled leader.
    Literal(KeyChord),
    /// Input consumed with no effect.
    Discard,
    /// Leader chord consumed; waiting for the next chord.
    Waiting,
}

/// Client-side Normal/Leader state machine (R41–R46).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct KeyMapper {
    state: MapperState,
}

impl KeyMapper {
    pub fn new() -> Self {
        Self {
            state: MapperState::Normal,
        }
    }

    pub fn state(&self) -> MapperState {
        self.state
    }

    pub fn reset(&mut self) {
        self.state = MapperState::Normal;
    }

    /// Leave repeat mode without forgetting a pending leader (used when literal input bypasses
    /// the keymap, such as plain typing on the native client).
    pub fn reset_repeat(&mut self) {
        if matches!(
            self.state,
            MapperState::Repeat { .. } | MapperState::ScrollRepeat
        ) {
            self.state = MapperState::Normal;
        }
    }

    pub fn feed(&mut self, keymap: &Keymap, chord: KeyChord) -> KeyOutcome {
        match self.state {
            MapperState::Normal => {
                if chord == keymap.leader() {
                    self.state = MapperState::Leader;
                    KeyOutcome::Waiting
                } else if let Some(action) = keymap.direct_action(chord) {
                    self.action_outcome(chord, action)
                } else {
                    KeyOutcome::Literal(chord)
                }
            }
            MapperState::Leader => {
                if chord == keymap.leader() {
                    self.state = MapperState::Normal;
                    KeyOutcome::Literal(chord)
                } else if let Some(action) = keymap.leader_chord_action(chord) {
                    self.action_outcome(chord, action)
                } else {
                    self.state = MapperState::Normal;
                    KeyOutcome::Discard
                }
            }
            MapperState::Repeat {
                chord: repeat_chord,
                command,
            } => {
                if chord == repeat_chord {
                    KeyOutcome::Command(command)
                } else {
                    self.state = MapperState::Normal;
                    self.feed(keymap, chord)
                }
            }
            MapperState::ScrollRepeat => {
                if chord == keymap.leader() {
                    self.state = MapperState::Leader;
                    KeyOutcome::Waiting
                } else if chord.mods != Mods::default()
                    && let Some(action) = keymap.leader_chord_action(chord)
                    && action.is_scroll()
                {
                    self.action_outcome(chord, action)
                } else {
                    self.state = MapperState::Normal;
                    self.feed(keymap, chord)
                }
            }
        }
    }

    fn action_outcome(&mut self, chord: KeyChord, action: Action) -> KeyOutcome {
        match action.to_command() {
            Some(command) => {
                self.state = if action.is_repeatable() {
                    MapperState::Repeat { chord, command }
                } else if action.is_scroll() {
                    MapperState::ScrollRepeat
                } else {
                    MapperState::Normal
                };
                KeyOutcome::Command(command)
            }
            None => {
                self.state = MapperState::Normal;
                KeyOutcome::Prompt
            }
        }
    }
}

/// Encode pasted content as literal input bypassing the keymap (bracketed paste when enabled).
pub fn bypass_paste(content: &[u8], bracketed_paste: bool) -> Vec<u8> {
    if !bracketed_paste {
        return content.to_vec();
    }
    let mut out =
        Vec::with_capacity(BRACKETED_PASTE_START.len() + content.len() + BRACKETED_PASTE_END.len());
    out.extend_from_slice(BRACKETED_PASTE_START);
    out.extend_from_slice(content);
    out.extend_from_slice(BRACKETED_PASTE_END);
    out
}

/// Whether a raw input stream begins with a bracketed-paste marker that bypasses the keymap.
pub fn is_bracketed_paste(bytes: &[u8]) -> bool {
    bytes.starts_with(BRACKETED_PASTE_START)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    fn keys(leader: &str, bind: &[(&str, &str)]) -> KeysConfig {
        KeysConfig {
            leader: leader.to_string(),
            bind: bind
                .iter()
                .map(|(action, spec)| (action.to_string(), spec.to_string()))
                .collect(),
        }
    }

    fn chord(spec: &str) -> KeyChord {
        parse_key(spec).expect("valid test chord")
    }

    fn keymap_default() -> Keymap {
        Keymap::default()
    }

    #[test]
    fn keymap_defaults_cover_every_binding_including_pane_actions() {
        let map = keymap_default();
        assert_eq!(map.leader(), chord("ctrl+b"));
        assert_eq!(map.leader_action(KeyCode::Char(b'c')), Some(Action::NewTab));
        assert_eq!(
            map.leader_action(KeyCode::Char(b's')),
            Some(Action::NewPane)
        );
        assert_eq!(
            map.leader_action(KeyCode::Char(b'n')),
            Some(Action::NextTab)
        );
        assert_eq!(
            map.leader_action(KeyCode::Char(b'p')),
            Some(Action::PrevTab)
        );
        assert_eq!(
            map.leader_action(KeyCode::Char(b'x')),
            Some(Action::CloseTab)
        );
        assert_eq!(
            map.leader_action(KeyCode::Char(b'o')),
            Some(Action::NextPane)
        );
        assert_eq!(
            map.leader_action(KeyCode::Char(b'k')),
            Some(Action::ClosePane)
        );
        assert_eq!(
            map.leader_action(KeyCode::Char(b'z')),
            Some(Action::ToggleZoom)
        );
        assert_eq!(
            map.leader_action(KeyCode::Char(b'f')),
            Some(Action::NewFloatingPane)
        );
        assert_eq!(map.leader_action(KeyCode::Char(b'd')), Some(Action::Detach));
        for digit in 1u8..=9 {
            let key = KeyCode::Char(b'0' + digit);
            assert_eq!(map.leader_action(key), Some(Action::SelectTab(digit)));
        }
        assert_eq!(map.leader_action(KeyCode::Char(b'q')), None);
        assert_eq!(
            map.leader_action(KeyCode::Char(b':')),
            Some(Action::CommandPrompt)
        );
        assert_eq!(
            map.leader_action(KeyCode::Char(b'[')),
            Some(Action::CopyMode)
        );
        assert_eq!(Action::from_name("copy-mode"), Some(Action::CopyMode));
        assert_eq!(Action::CopyMode.to_command(), Some(Command::CopyMode));
        assert_eq!(
            map.leader_chord_action(chord("ctrl+u")),
            Some(Action::ScrollUp)
        );
        assert_eq!(
            map.leader_chord_action(chord("ctrl+d")),
            Some(Action::ScrollDown)
        );
        assert_eq!(
            map.leader_action(KeyCode::Char(b'g')),
            Some(Action::ScrollTop)
        );
        assert_eq!(
            map.leader_chord_action(chord("shift+g")),
            Some(Action::ScrollBottom)
        );
        assert_eq!(
            map.leader_chord_action(KeyChord {
                mods: Mods::default(),
                key: KeyCode::Char(b'G')
            }),
            Some(Action::ScrollBottom)
        );
        assert_eq!(Action::from_name("scroll-up"), Some(Action::ScrollUp));
        assert_eq!(
            Action::from_name("scroll-bottom"),
            Some(Action::ScrollBottom)
        );
        assert_eq!(
            Action::ScrollBottom.to_command(),
            Some(Command::ScrollBottom)
        );

        assert_eq!(Action::from_name("focus-left"), Some(Action::FocusLeft));
        assert_eq!(Action::from_name("focus-right"), Some(Action::FocusRight));
        assert_eq!(Action::from_name("focus-up"), Some(Action::FocusUp));
        assert_eq!(Action::from_name("focus-down"), Some(Action::FocusDown));
        assert_eq!(Action::CommandPrompt.to_command(), None);
        assert_eq!(map.direct_action(chord("ctrl+b")), None);
        assert_eq!(Action::NewTab.to_command(), Some(Command::NewTab));
        assert_eq!(Action::NewPane.to_command(), Some(Command::NewPane));
        assert_eq!(Action::FocusLeft.to_command(), Some(Command::FocusPaneLeft));
        assert_eq!(
            Action::FocusRight.to_command(),
            Some(Command::FocusPaneRight)
        );
        assert_eq!(Action::FocusUp.to_command(), Some(Command::FocusPaneUp));
        assert_eq!(Action::FocusDown.to_command(), Some(Command::FocusPaneDown));
        assert_eq!(
            Action::SelectTab(3).to_command(),
            Some(Command::SelectTab(3))
        );
        assert_eq!(Action::CloseTab.to_command(), Some(Command::CloseTab));
        assert_eq!(Action::NextPane.to_command(), Some(Command::NextPane));
        assert_eq!(Action::ClosePane.to_command(), Some(Command::ClosePane));
        assert_eq!(Action::ToggleZoom.to_command(), Some(Command::ToggleZoom));
        assert_eq!(
            Action::NewFloatingPane.to_command(),
            Some(Command::NewFloatingPane)
        );
        assert_eq!(Action::from_name("zoom-pane"), Some(Action::ToggleZoom));
        assert_eq!(
            Action::from_name("new-floating-pane"),
            Some(Action::NewFloatingPane)
        );
        assert_eq!(Action::Detach.to_command(), Some(Command::Detach));
        assert_eq!(Action::NextTab.to_command(), Some(Command::NextTab));
        assert_eq!(Action::PrevTab.to_command(), Some(Command::PrevTab));
    }

    #[test]
    fn keymap_leader_uppercase_letter_binds_shift() {
        let map = Keymap::from_config(&keys(
            "ctrl+b",
            &[("scroll-top", "leader g"), ("scroll-bottom", "leader G")],
        ))
        .expect("uppercase leader binding");
        assert_eq!(map.leader_chord_action(chord("g")), Some(Action::ScrollTop));
        assert_eq!(
            map.leader_chord_action(chord("shift+g")),
            Some(Action::ScrollBottom)
        );
    }

    #[test]
    fn keymap_defaults_include_tmux_resize_and_swap_bindings() {
        let map = keymap_default();
        let resize = |mods, key, direction, cells| {
            assert_eq!(
                map.leader_chord_action(KeyChord { mods, key }),
                Some(match direction {
                    PaneResizeDirection::Left => Action::ResizeLeft(cells),
                    PaneResizeDirection::Right => Action::ResizeRight(cells),
                    PaneResizeDirection::Up => Action::ResizeUp(cells),
                    PaneResizeDirection::Down => Action::ResizeDown(cells),
                })
            );
        };
        resize(Mods::CTRL, KeyCode::Left, PaneResizeDirection::Left, 1);
        resize(Mods::ALT, KeyCode::Left, PaneResizeDirection::Left, 5);
        resize(Mods::CTRL, KeyCode::Right, PaneResizeDirection::Right, 1);
        resize(Mods::ALT, KeyCode::Right, PaneResizeDirection::Right, 5);
        resize(Mods::CTRL, KeyCode::Up, PaneResizeDirection::Up, 1);
        resize(Mods::ALT, KeyCode::Up, PaneResizeDirection::Up, 5);
        resize(Mods::CTRL, KeyCode::Down, PaneResizeDirection::Down, 1);
        resize(Mods::ALT, KeyCode::Down, PaneResizeDirection::Down, 5);
        assert_eq!(
            map.leader_action(KeyCode::Char(b'{')),
            Some(Action::SwapPaneUp)
        );
        assert_eq!(
            map.leader_action(KeyCode::Char(b'}')),
            Some(Action::SwapPaneDown)
        );
        assert_eq!(
            Action::ResizeLeft(5).to_command(),
            Some(Command::ResizePane {
                direction: PaneResizeDirection::Left,
                cells: 5
            })
        );
        assert_eq!(
            Action::SwapPaneDown.to_command(),
            Some(Command::SwapPane {
                direction: PaneSwapDirection::Down
            })
        );
        let copy = Keymap::from_config(&keys("ctrl+b", &[("copy-mode", "leader ctrl+y")]))
            .expect("copy-mode override");
        assert_eq!(
            copy.leader_chord_action(KeyChord {
                mods: Mods::CTRL,
                key: KeyCode::Char(b'y')
            }),
            Some(Action::CopyMode)
        );
        assert_eq!(
            Action::from_name("resize-down-5"),
            Some(Action::ResizeDown(5))
        );
        assert_eq!(Action::from_name("resize-left-0"), None);
        assert_eq!(Action::from_name("resize-left"), None);
        assert_eq!(Action::from_name("swap-pane-up"), Some(Action::SwapPaneUp));

        let mut mapper = KeyMapper::new();
        for (chord, expected) in [
            (
                KeyChord {
                    mods: Mods::CTRL,
                    key: KeyCode::Left,
                },
                Command::ResizePane {
                    direction: PaneResizeDirection::Left,
                    cells: 1,
                },
            ),
            (
                KeyChord {
                    mods: Mods::ALT,
                    key: KeyCode::Right,
                },
                Command::ResizePane {
                    direction: PaneResizeDirection::Right,
                    cells: 5,
                },
            ),
            (
                KeyChord {
                    mods: Mods::default(),
                    key: KeyCode::Char(b'{'),
                },
                Command::SwapPane {
                    direction: PaneSwapDirection::Up,
                },
            ),
            (
                KeyChord {
                    mods: Mods::default(),
                    key: KeyCode::Char(b'}'),
                },
                Command::SwapPane {
                    direction: PaneSwapDirection::Down,
                },
            ),
        ] {
            assert_eq!(mapper.feed(&map, map.leader()), KeyOutcome::Waiting);
            assert_eq!(mapper.feed(&map, chord), KeyOutcome::Command(expected));
        }

        let configured = Keymap::from_config(&keys("ctrl+b", &[("new-tab", "leader ctrl+t")]))
            .expect("modified leader chord");
        assert_eq!(
            configured.leader_chord_action(KeyChord {
                mods: Mods::CTRL,
                key: KeyCode::Char(b't')
            }),
            Some(Action::NewTab)
        );
    }

    #[test]
    fn keymap_repeats_resize_while_same_chord_is_held() {
        let map = keymap_default();
        let leader = map.leader();
        let ctrl_left = KeyChord {
            mods: Mods::CTRL,
            key: KeyCode::Left,
        };
        let left_command = Command::ResizePane {
            direction: PaneResizeDirection::Left,
            cells: 1,
        };
        let mut mapper = KeyMapper::new();
        assert_eq!(mapper.feed(&map, leader), KeyOutcome::Waiting);
        assert_eq!(
            mapper.feed(&map, ctrl_left),
            KeyOutcome::Command(left_command)
        );
        assert_eq!(
            mapper.state(),
            MapperState::Repeat {
                chord: ctrl_left,
                command: left_command,
            }
        );
        // Repeated keydowns while holding ctrl+left keep resizing without the leader.
        assert_eq!(
            mapper.feed(&map, ctrl_left),
            KeyOutcome::Command(left_command)
        );
        assert_eq!(
            mapper.feed(&map, ctrl_left),
            KeyOutcome::Command(left_command)
        );
        mapper.reset_repeat();
        assert_eq!(mapper.state(), MapperState::Normal);
        assert_eq!(mapper.feed(&map, ctrl_left), KeyOutcome::Literal(ctrl_left));

        assert_eq!(mapper.feed(&map, leader), KeyOutcome::Waiting);
        assert_eq!(
            mapper.feed(&map, ctrl_left),
            KeyOutcome::Command(left_command)
        );

        // Any different chord exits repeat mode and is handled normally.
        let plain = chord("a");
        assert_eq!(mapper.feed(&map, plain), KeyOutcome::Literal(plain));
        assert_eq!(mapper.state(), MapperState::Normal);
        assert_eq!(mapper.feed(&map, ctrl_left), KeyOutcome::Literal(ctrl_left));

        // Hold alt+right after leader: repeats the 5-cell resize.
        let alt_right = KeyChord {
            mods: Mods::ALT,
            key: KeyCode::Right,
        };
        let right_command = Command::ResizePane {
            direction: PaneResizeDirection::Right,
            cells: 5,
        };
        assert_eq!(mapper.feed(&map, leader), KeyOutcome::Waiting);
        assert_eq!(
            mapper.feed(&map, alt_right),
            KeyOutcome::Command(right_command)
        );
        assert_eq!(
            mapper.feed(&map, alt_right),
            KeyOutcome::Command(right_command)
        );

        // Leader exits repeat mode and enters leader state, and swap-pane does not latch.
        assert_eq!(mapper.feed(&map, leader), KeyOutcome::Waiting);
        let swap = KeyChord {
            mods: Mods::default(),
            key: KeyCode::Char(b'{'),
        };
        assert_eq!(
            mapper.feed(&map, swap),
            KeyOutcome::Command(Command::SwapPane {
                direction: PaneSwapDirection::Up,
            })
        );
        assert_eq!(mapper.state(), MapperState::Normal);
        assert_eq!(mapper.feed(&map, swap), KeyOutcome::Literal(swap));

        // Direct resize bindings also repeat while held and reset_repeat ends them.
        let direct = Keymap::from_config(&keys("ctrl+b", &[("resize-left-1", "ctrl+t")]))
            .expect("direct resize keymap");
        let direct_chord = chord("ctrl+t");
        let mut mapper = KeyMapper::new();
        assert_eq!(
            mapper.feed(&direct, direct_chord),
            KeyOutcome::Command(left_command)
        );
        assert_eq!(
            mapper.feed(&direct, direct_chord),
            KeyOutcome::Command(left_command)
        );
        mapper.reset_repeat();
        assert_eq!(mapper.state(), MapperState::Normal);
        assert_eq!(
            mapper.feed(&direct, direct_chord),
            KeyOutcome::Command(left_command)
        );
    }

    #[test]
    fn keymap_scroll_latches_half_page_direction_without_leader() {
        let map = keymap_default();
        let leader = map.leader();
        let ctrl_d = chord("ctrl+d");
        let ctrl_u = chord("ctrl+u");
        let mut mapper = KeyMapper::new();

        assert_eq!(mapper.feed(&map, leader), KeyOutcome::Waiting);
        assert_eq!(
            mapper.feed(&map, ctrl_d),
            KeyOutcome::Command(Command::ScrollDown)
        );
        assert_eq!(mapper.state(), MapperState::ScrollRepeat);
        assert_eq!(
            mapper.feed(&map, ctrl_d),
            KeyOutcome::Command(Command::ScrollDown)
        );
        assert_eq!(
            mapper.feed(&map, ctrl_u),
            KeyOutcome::Command(Command::ScrollUp)
        );
        assert_eq!(
            mapper.feed(&map, chord("ctrl+d")),
            KeyOutcome::Command(Command::ScrollDown)
        );

        // Leader still starts a fresh leader chord and plain typing leaves the latch.
        assert_eq!(mapper.feed(&map, leader), KeyOutcome::Waiting);
        assert_eq!(
            mapper.feed(&map, chord("g")),
            KeyOutcome::Command(Command::ScrollTop)
        );
        assert_eq!(mapper.state(), MapperState::ScrollRepeat);
        let plain = chord("x");
        assert_eq!(mapper.feed(&map, plain), KeyOutcome::Literal(plain));
        assert_eq!(mapper.state(), MapperState::Normal);
        assert_eq!(mapper.feed(&map, ctrl_d), KeyOutcome::Literal(ctrl_d));
        mapper.reset_repeat();
        assert_eq!(mapper.state(), MapperState::Normal);
    }

    #[test]
    fn keymap_runs_configured_directional_focus_bindings() {
        let configured = keys(
            "ctrl+space",
            &[
                ("focus-left", "leader h"),
                ("focus-right", "leader l"),
                ("focus-up", "leader k"),
                ("focus-down", "leader j"),
                ("close-tab", "leader &"),
                ("close-pane", "leader x"),
            ],
        );
        let map = Keymap::from_config(&configured).expect("focus keymap");
        let leader = chord("ctrl+space");
        let mut mapper = KeyMapper::new();
        for (key, expected) in [
            ("h", Command::FocusPaneLeft),
            ("l", Command::FocusPaneRight),
            ("k", Command::FocusPaneUp),
            ("j", Command::FocusPaneDown),
        ] {
            assert_eq!(mapper.feed(&map, leader), KeyOutcome::Waiting);
            assert_eq!(mapper.feed(&map, chord(key)), KeyOutcome::Command(expected));
        }
        let direct = Keymap::from_config(&keys("ctrl+b", &[("focus-left", "alt+left")]))
            .expect("direct focus keymap");
        assert_eq!(
            direct.direct_action(chord("alt+left")),
            Some(Action::FocusLeft)
        );
    }

    #[test]
    fn keymap_state_machine_runs_default_leader_bindings() {
        let map = keymap_default();
        let leader = chord("ctrl+b");
        let mut mapper = KeyMapper::new();
        assert_eq!(mapper.feed(&map, leader), KeyOutcome::Waiting);
        assert_eq!(mapper.state(), MapperState::Leader);
        assert_eq!(
            mapper.feed(&map, chord("c")),
            KeyOutcome::Command(Command::NewTab)
        );
        assert_eq!(mapper.state(), MapperState::Normal);
        mapper.feed(&map, leader);
        assert_eq!(
            mapper.feed(&map, chord("s")),
            KeyOutcome::Command(Command::NewPane)
        );
        mapper.feed(&map, leader);
        assert_eq!(
            mapper.feed(&map, chord("o")),
            KeyOutcome::Command(Command::NextPane)
        );
        mapper.feed(&map, leader);
        assert_eq!(
            mapper.feed(&map, chord("k")),
            KeyOutcome::Command(Command::ClosePane)
        );
        mapper.feed(&map, leader);
        assert_eq!(
            mapper.feed(&map, chord("x")),
            KeyOutcome::Command(Command::CloseTab)
        );
        mapper.feed(&map, leader);
        assert_eq!(
            mapper.feed(&map, chord("d")),
            KeyOutcome::Command(Command::Detach)
        );
        for digit in 1u8..=9 {
            mapper.feed(&map, leader);
            let spec = format!("{digit}");
            assert_eq!(
                mapper.feed(&map, chord(&spec)),
                KeyOutcome::Command(Command::SelectTab(u16::from(digit)))
            );
        }
        mapper.feed(&map, leader);
        assert_eq!(
            mapper.feed(&map, chord("n")),
            KeyOutcome::Command(Command::NextTab)
        );
        mapper.feed(&map, leader);
        assert_eq!(
            mapper.feed(&map, chord("p")),
            KeyOutcome::Command(Command::PrevTab)
        );
        mapper.feed(&map, leader);
        assert_eq!(
            mapper.feed(
                &map,
                KeyChord {
                    mods: Mods::default(),
                    key: KeyCode::Char(b':'),
                },
            ),
            KeyOutcome::Prompt
        );
    }

    #[test]
    fn keymap_direct_override_leader_override_and_conflicts() {
        let cfg = keys(
            "ctrl+a",
            &[
                ("new-tab", "ctrl+t"),
                ("new-pane", "alt+n"),
                ("detach", "f6"),
                ("select-tab-5", "shift+f5"),
            ],
        );
        let map = Keymap::from_config(&cfg).expect("valid override keymap");
        assert_eq!(map.leader(), chord("ctrl+a"));
        assert_eq!(map.direct_action(chord("ctrl+t")), Some(Action::NewTab));
        assert_eq!(map.direct_action(chord("alt+n")), Some(Action::NewPane));
        assert_eq!(map.direct_action(chord("f6")), Some(Action::Detach));
        assert_eq!(
            map.direct_action(chord("shift+f5")),
            Some(Action::SelectTab(5))
        );
        assert_eq!(
            map.leader_action(KeyCode::Char(b'n')),
            Some(Action::NextTab)
        );
        assert_eq!(
            map.leader_action(KeyCode::Char(b'x')),
            Some(Action::CloseTab)
        );
        assert_eq!(map.leader_action(KeyCode::Char(b'c')), None);
        assert_eq!(map.leader_action(KeyCode::Char(b's')), None);
        assert_eq!(map.direct_action(chord("ctrl+b")), None);

        let overridden = Keymap::from_config(&keys(
            "ctrl+b",
            &[("new-tab", "ctrl+t"), ("new-pane", "alt+p")],
        ))
        .expect("direct overrides");
        assert_eq!(overridden.leader_action(KeyCode::Char(b'c')), None);
        assert_eq!(overridden.leader_action(KeyCode::Char(b's')), None);
        assert_eq!(
            overridden.leader_action(KeyCode::Char(b'o')),
            Some(Action::NextPane)
        );

        assert!(
            Keymap::from_config(&keys(
                "ctrl+b",
                &[("new-tab", "leader c"), ("new-pane", "leader c")]
            ))
            .is_err()
        );
    }

    #[test]
    fn keymap_direct_shift_arrow_tab_bindings() {
        let map = Keymap::from_config(&keys(
            "ctrl+b",
            &[("prev-tab", "shift+left"), ("next-tab", "shift+right")],
        ))
        .expect("shift arrow tab keymap");
        assert_eq!(
            map.direct_action(chord("shift+left")),
            Some(Action::PrevTab)
        );
        assert_eq!(
            map.direct_action(chord("shift+right")),
            Some(Action::NextTab)
        );
        let mut mapper = KeyMapper::new();
        assert_eq!(
            mapper.feed(&map, chord("shift+left")),
            KeyOutcome::Command(Command::PrevTab)
        );
        assert_eq!(
            mapper.feed(&map, chord("shift+right")),
            KeyOutcome::Command(Command::NextTab)
        );
        assert_eq!(
            mapper.feed(&map, chord("shift+up")),
            KeyOutcome::Literal(chord("shift+up"))
        );
    }

    #[test]
    fn keymap_state_machine_double_leader_unbound_and_passthrough() {
        let map = keymap_default();
        let leader = chord("ctrl+b");
        let mut mapper = KeyMapper::new();
        mapper.feed(&map, leader);
        assert_eq!(mapper.feed(&map, leader), KeyOutcome::Literal(leader));
        assert_eq!(mapper.state(), MapperState::Normal);

        mapper.feed(&map, leader);
        assert_eq!(mapper.feed(&map, chord("y")), KeyOutcome::Discard);
        assert_eq!(mapper.state(), MapperState::Normal);
        assert_eq!(
            mapper.feed(&map, chord("y")),
            KeyOutcome::Literal(chord("y"))
        );

        assert_eq!(
            mapper.feed(&map, chord("a")),
            KeyOutcome::Literal(chord("a"))
        );
        assert_eq!(
            mapper.feed(&map, chord("ctrl+q")),
            KeyOutcome::Literal(chord("ctrl+q"))
        );
        assert_eq!(
            mapper.feed(&map, chord("shift+a")),
            KeyOutcome::Literal(chord("shift+a"))
        );
        assert_eq!(
            mapper.feed(&map, chord("enter")),
            KeyOutcome::Literal(chord("enter"))
        );

        mapper.feed(&map, leader);
        assert_eq!(mapper.feed(&map, chord("ctrl+c")), KeyOutcome::Discard);
        assert_eq!(mapper.state(), MapperState::Normal);

        let direct = Keymap::from_config(&keys(
            "ctrl+b",
            &[("new-pane", "ctrl+alt+p"), ("close-pane", "alt+k")],
        ))
        .unwrap();
        let mut mapper = KeyMapper::new();
        assert_eq!(
            mapper.feed(&direct, chord("ctrl+alt+p")),
            KeyOutcome::Command(Command::NewPane)
        );
        assert_eq!(
            mapper.feed(&direct, chord("alt+k")),
            KeyOutcome::Command(Command::ClosePane)
        );
    }

    #[test]
    fn keymap_parses_pane_keys_and_chords() {
        assert_eq!(
            parse_pane_key("enter").unwrap(),
            KeyChord {
                mods: Mods::default(),
                key: KeyCode::Enter
            }
        );
        assert_eq!(parse_pane_key("up").unwrap().key, KeyCode::Up);
        assert_eq!(parse_pane_key("c").unwrap().key, KeyCode::Char(b'c'));
        assert_eq!(parse_pane_key("C").unwrap().key, KeyCode::Char(b'c'));
        assert_eq!(parse_pane_key("7").unwrap().key, KeyCode::Char(b'7'));
        assert_eq!(
            parse_pane_key("ctrl+c").unwrap(),
            KeyChord {
                mods: Mods::CTRL,
                key: KeyCode::Char(b'c')
            }
        );
        assert_eq!(
            parse_pane_key("alt+shift+tab").unwrap(),
            KeyChord {
                mods: Mods::ALT.union(Mods::SHIFT),
                key: KeyCode::Tab
            }
        );
        assert_eq!(parse_pane_key("shift+up").unwrap().mods, Mods::SHIFT);
        assert_eq!(parse_pane_key("f12").unwrap().key, KeyCode::F(12));
        assert_eq!(parse_pane_key("space").unwrap().key, KeyCode::Space);

        for bad in [
            "", "super+c", "ctrl+.", "ctrl++a", "ctrl+", "+a", "ctrl+a+b", "f13", "f0", "meta+x",
            "return", "ctrl+c+c", "leader c", "a b",
        ] {
            assert!(parse_pane_key(bad).is_err(), "{bad:?} should fail");
        }
        assert!(parse_direct_chord("a").is_err());
        assert!(parse_direct_chord("1").is_err());
        assert!(parse_direct_chord("shift+a").is_err());
        assert!(parse_direct_chord("shift+enter").is_err());
        assert!(parse_direct_chord("shift+space").is_err());
        assert!(parse_direct_chord("shift+left").is_ok());
        assert!(parse_direct_chord("shift+right").is_ok());
        assert!(parse_direct_chord("shift+up").is_ok());
        assert!(parse_direct_chord("shift+delete").is_ok());
        assert!(parse_direct_chord("enter").is_err());
        assert!(parse_direct_chord("ctrl+a").is_ok());
        assert!(parse_direct_chord("alt+enter").is_ok());
        assert!(parse_direct_chord("f1").is_ok());
        assert!(parse_direct_chord("shift+f1").is_ok());
    }

    #[test]
    fn keymap_bracketed_paste_bypasses_keymap() {
        let content = b"ctrl+b then a\x1b[200~";
        assert_eq!(bypass_paste(content, false), content.to_vec());
        let wrapped = bypass_paste(content, true);
        assert_eq!(
            wrapped,
            [
                BRACKETED_PASTE_START,
                content.as_slice(),
                BRACKETED_PASTE_END
            ]
            .concat()
        );
        assert!(is_bracketed_paste(&wrapped));
        assert!(!is_bracketed_paste(content));
        let leader = chord("ctrl+b");
        let map = keymap_default();
        let mut mapper = KeyMapper::new();
        assert_eq!(mapper.feed(&map, leader), KeyOutcome::Waiting);
        let pasted = bypass_paste(b"\x01", true);
        assert!(pasted.starts_with(BRACKETED_PASTE_START));
        assert_eq!(mapper.state(), MapperState::Leader);
        mapper.reset();
        assert_eq!(mapper.state(), MapperState::Normal);
    }

    type InvalidCase = (
        &'static str,
        Vec<(&'static str, &'static str)>,
        &'static str,
    );

    #[test]
    fn keymap_config_rejects_invalid_bindings() {
        let invalid_cases: [InvalidCase; 16] = [
            ("ctrl+b", vec![("bogus", "leader c")], "unknown action"),
            ("ctrl+b", vec![("new-tab", "ctrl+")], "malformed chord"),
            ("ctrl+b", vec![("new-tab", "a")], "direct chord"),
            ("ctrl+b", vec![("new-tab", "1")], "direct chord"),
            ("ctrl+b", vec![("new-tab", "shift+a")], "direct chord"),
            ("ctrl+b", vec![("new-tab", "super+x")], "unknown modifier"),
            ("ctrl+b", vec![("new-tab", "ctrl+.")], "invalid key"),
            (
                "ctrl+b",
                vec![("new-tab", "ctrl+space+x")],
                "unknown modifier",
            ),
            ("ctrl+b", vec![("new-tab", "leader")], "leader binding"),
            (
                "ctrl+b",
                vec![("new-tab", "leader super+c")],
                "unknown modifier",
            ),
            (
                "ctrl+b",
                vec![("new-tab", "leader c extra")],
                "leader binding",
            ),
            (
                "ctrl+b",
                vec![("new-tab", "ctrl+t"), ("new-pane", "ctrl+t")],
                "duplicate direct",
            ),
            (
                "ctrl+b",
                vec![("new-tab", "leader c"), ("new-pane", "leader c")],
                "duplicate leader",
            ),
            ("ctrl+b", vec![("new-tab", "ctrl+b")], "leader chord"),
            ("super+x", vec![("new-tab", "leader c")], "leader"),
            ("leader", vec![("new-tab", "leader c")], "leader"),
        ];
        for (leader, binds, substring) in invalid_cases {
            let config_text = format_config(leader, &binds);
            let error =
                Config::parse(&config_text).expect_err("config with invalid keybinding must fail");
            let message = error.to_string();
            assert!(message.starts_with("config error: "), "message: {message}");
            assert!(
                message.contains(substring),
                "expected '{substring}' in '{message}' for {config_text}"
            );
            assert!(Keymap::from_config(&keys(leader, &binds)).is_err());
        }

        let map = Keymap::from_config(&keys(
            "ctrl+a",
            &[
                ("new-tab", "ctrl+t"),
                ("new-pane", "alt+n"),
                ("next-tab", "leader n"),
                ("prev-tab", "leader p"),
                ("select-tab-1", "leader 1"),
                ("close-tab", "leader x"),
                ("next-pane", "leader o"),
                ("close-pane", "leader k"),
                ("detach", "leader q"),
            ],
        ))
        .expect("valid keymap");
        assert_eq!(map.leader_action(KeyCode::Char(b'q')), Some(Action::Detach));
    }

    fn format_config(leader: &str, binds: &[(&str, &str)]) -> String {
        let mut text = format!("[keys]\nleader = \"{leader}\"\n\n[keys.bind]\n");
        for (action, spec) in binds {
            text.push_str(&format!("{action} = \"{spec}\"\n"));
        }
        text
    }
}
