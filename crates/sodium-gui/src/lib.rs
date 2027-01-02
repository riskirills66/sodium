//! Native GUI client: composed grid rendering, native window chrome, selection/copy and upload
//! capture for the Windows Win32 and Linux GTK4 backends (R15–R18, R21, R31–R33, R40, R41–R46,
//! R64).

pub mod chrome;
#[cfg(target_os = "linux")]
mod client;
#[cfg(target_os = "linux")]
mod connection;
pub mod control;
pub mod render;
pub mod selection;
pub mod upload;

use std::fmt;

pub use control::{ConnectionSpec, SwitchOutcome, request_switch};
use sodium_core::config::{Config, TabsPosition};
use sodium_core::keymap::{KeyChord, KeyMapper, KeyOutcome, Keymap};
use sodium_core::transport::{ClientStream, default_endpoint, spawn_ssh};
use sodium_proto::{Command, Hello, Message, PROTOCOL_VERSION};

/// Why the native GUI could not be used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GuiError {
    /// No native backend is available or the window could not start; the caller falls back to TUI.
    Unavailable(String),
    /// The transport or protocol failed; this is not a missing-backend fallback case.
    Failed(String),
}

impl GuiError {
    pub fn is_unavailable(&self) -> bool {
        matches!(self, GuiError::Unavailable(_))
    }
}

impl fmt::Display for GuiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            GuiError::Unavailable(detail) | GuiError::Failed(detail) => f.write_str(detail),
        }
    }
}

impl std::error::Error for GuiError {}

/// Whether this build has a native GUI backend (Windows Win32 or Linux GTK4).
pub fn available() -> bool {
    cfg!(any(windows, target_os = "linux"))
}

/// What a native key chord does after the copy shortcut and client keymap.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyAction {
    Command(Command),
    Key(KeyChord),
    Copy,
    Prompt,
    Ignore,
}

/// Route one native chord through the copy shortcut and the shared keymap state machine.
pub fn handle_key_chord(keymap: &Keymap, mapper: &mut KeyMapper, chord: KeyChord) -> KeyAction {
    if selection::copy_shortcut(chord.mods, chord.key) {
        return KeyAction::Copy;
    }
    match mapper.feed(keymap, chord) {
        KeyOutcome::Command(command) => KeyAction::Command(command),
        KeyOutcome::Literal(chord) => KeyAction::Key(chord),
        KeyOutcome::Prompt => KeyAction::Prompt,
        KeyOutcome::Discard | KeyOutcome::Waiting => KeyAction::Ignore,
    }
}

/// Attach the native client. Handshake completes before any window opens.
///
/// On targets without a native backend this immediately reports [`GuiError::Unavailable`] without
/// touching the stream, so callers fall back to the TUI (R14).
pub async fn attach(
    stream: ClientStream,
    session: &str,
    config: &Config,
    ssh: Option<&str>,
) -> Result<(), GuiError> {
    let spec = ConnectionSpec {
        session: session.to_string(),
        ssh: ssh.map(str::to_owned),
    };
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = (stream, spec, config);
        Err(GuiError::Unavailable(
            "native GUI backend is not available on this platform".to_string(),
        ))
    }
    #[cfg(windows)]
    {
        let mut stream = stream;
        chrome::windows::init_dpi_awareness();
        handshake(&mut stream, &spec, config, platform_cell_metrics(config)).await?;
        chrome::windows::run(stream, config.clone(), spec).await
    }
    #[cfg(target_os = "linux")]
    {
        let mut stream = stream;
        chrome::linux::init()?;
        handshake(&mut stream, &spec, config, platform_cell_metrics(config)).await?;
        chrome::linux::run(stream, config.clone(), spec).await
    }
}

#[cfg(any(windows, target_os = "linux"))]
fn platform_cell_metrics(config: &Config) -> sodium_proto::CellMetrics {
    #[cfg(windows)]
    {
        chrome::windows::startup_cell_metrics(config)
    }
    #[cfg(target_os = "linux")]
    {
        chrome::linux::startup_cell_metrics(config)
    }
}

#[cfg(any(windows, target_os = "linux"))]
async fn handshake(
    stream: &mut (impl tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin),
    spec: &ConnectionSpec,
    config: &Config,
    cell_metrics: sodium_proto::CellMetrics,
) -> Result<(), GuiError> {
    use sodium_core::server::{read_client_message, write_client_message};

    let tabs_position = match config.tabs.position {
        TabsPosition::Top => sodium_proto::tabs_position::TOP,
        TabsPosition::Bottom => sodium_proto::tabs_position::BOTTOM,
    };
    let hello = Message::Hello(Hello {
        version: PROTOCOL_VERSION,
        session: spec.session.clone(),
        cols: 80,
        rows: 24,
        // Measured before the first frame so even an immediate split uses real metrics.
        cell_metrics,
        viewport: sodium_proto::ViewportMetrics::default(),
        tabs_position,
        kitty_graphics: true,
    });
    write_client_message(stream, &hello)
        .await
        .map_err(|error| GuiError::Failed(format!("connection lost: {error}")))?;
    let reply = read_client_message(stream)
        .await
        .map_err(|error| GuiError::Failed(format!("connection lost: {error}")))?
        .ok_or_else(|| {
            GuiError::Failed("connection lost: server closed the connection".to_string())
        })?;
    match reply {
        Message::HelloOk(_) => Ok(()),
        Message::Error(error) => Err(GuiError::Failed(error.message)),
        other => Err(GuiError::Failed(format!(
            "protocol error: unexpected handshake response: {other:?}"
        ))),
    }
}

#[cfg(any(windows, target_os = "linux"))]
pub(crate) async fn open_connection(
    spec: &ConnectionSpec,
    config: &Config,
) -> Result<ClientStream, String> {
    let mut stream = match &spec.ssh {
        Some(target) => ClientStream::Ssh(Box::new(
            spawn_ssh(target).map_err(|error| format!("ssh connection failed: {error}"))?,
        )),
        None => ClientStream::Local(
            sodium_core::transport::connect(&default_endpoint())
                .await
                .map_err(|error| format!("connection lost: {error}"))?,
        ),
    };
    handshake(&mut stream, spec, config, platform_cell_metrics(config))
        .await
        .map_err(|error| error.to_string())?;
    Ok(stream)
}

#[cfg(test)]
mod tests {
    use super::*;
    use sodium_core::config::KeysConfig;
    use sodium_proto::KeyCode;
    use std::collections::BTreeMap;

    fn keymap_with_direct(bind: &[(&str, &str)]) -> Keymap {
        let keys = KeysConfig {
            leader: "ctrl+b".to_string(),
            bind: bind
                .iter()
                .map(|(action, spec)| (action.to_string(), spec.to_string()))
                .collect::<BTreeMap<_, _>>(),
        };
        Keymap::from_config(&keys).expect("keymap")
    }

    fn chord(mods: sodium_proto::Mods, key: KeyCode) -> KeyChord {
        KeyChord { mods, key }
    }

    #[test]
    fn default_keymap_actions_and_leader_sequences() {
        let keymap = Keymap::from_config(&KeysConfig::default()).expect("keymap");
        let mut mapper = KeyMapper::new();

        // Leader c = new-tab, leader d = detach, leader 2 = select-tab-2.
        assert_eq!(
            handle_key_chord(&keymap, &mut mapper, keymap.leader()),
            KeyAction::Ignore
        );
        assert_eq!(
            handle_key_chord(
                &keymap,
                &mut mapper,
                chord(Default::default(), KeyCode::Char(b'c'))
            ),
            KeyAction::Command(Command::NewTab)
        );
        handle_key_chord(&keymap, &mut mapper, keymap.leader());
        assert_eq!(
            handle_key_chord(
                &keymap,
                &mut mapper,
                chord(Default::default(), KeyCode::Char(b'd'))
            ),
            KeyAction::Command(Command::Detach)
        );
        handle_key_chord(&keymap, &mut mapper, keymap.leader());
        assert_eq!(
            handle_key_chord(
                &keymap,
                &mut mapper,
                chord(Default::default(), KeyCode::Char(b'2'))
            ),
            KeyAction::Command(Command::SelectTab(2))
        );
        handle_key_chord(&keymap, &mut mapper, keymap.leader());
        assert_eq!(
            handle_key_chord(
                &keymap,
                &mut mapper,
                chord(Default::default(), KeyCode::Char(b':'))
            ),
            KeyAction::Prompt
        );
        // Doubled leader sends one literal leader; a non-leader chord passes through.
        handle_key_chord(&keymap, &mut mapper, keymap.leader());
        assert_eq!(
            handle_key_chord(&keymap, &mut mapper, keymap.leader()),
            KeyAction::Key(keymap.leader())
        );
        let plain = chord(Default::default(), KeyCode::Char(b'q'));
        assert_eq!(
            handle_key_chord(&keymap, &mut mapper, plain),
            KeyAction::Key(plain)
        );
        // Leader followed by an unbound key is discarded.
        handle_key_chord(&keymap, &mut mapper, keymap.leader());
        assert_eq!(
            handle_key_chord(&keymap, &mut mapper, plain),
            KeyAction::Ignore
        );
    }

    #[test]
    fn configured_direct_chord_and_copy_shortcut() {
        let keymap = keymap_with_direct(&[("new-pane", "ctrl+t")]);
        let mut mapper = KeyMapper::new();
        let direct = chord(term::CTRL, KeyCode::Char(b't'));
        assert_eq!(
            handle_key_chord(&keymap, &mut mapper, direct),
            KeyAction::Command(Command::NewPane)
        );
        let copy = chord(term::CTRL.union(term::SHIFT), KeyCode::Char(b'c'));
        assert_eq!(
            handle_key_chord(&keymap, &mut mapper, copy),
            KeyAction::Copy
        );
        let passthrough = chord(term::ALT, KeyCode::Char(b'x'));
        assert_eq!(
            handle_key_chord(&keymap, &mut mapper, passthrough),
            KeyAction::Key(passthrough)
        );
    }

    mod term {
        use sodium_proto::Mods;
        pub const CTRL: Mods = Mods::CTRL;
        pub const SHIFT: Mods = Mods::SHIFT;
        pub const ALT: Mods = Mods::ALT;
    }
}
