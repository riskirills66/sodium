//! In-memory sessions, attach slots and pane lifecycle (R1–R4, R47, R74).

use std::collections::HashMap;
use std::fmt;

use termina_ghostty_sys::InitError;

use crate::pty::{PtyError, PtyProcess};
use crate::shell::{self, ResolvedShell, ShellError};
use crate::terminal::{Snapshot, TerminalState};

pub const DEFAULT_SESSION: &str = "default";
pub const MAX_SESSION_NAME_LEN: usize = 64;

/// A session operation failed with a user-visible message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionError {
    InvalidName(String),
    Busy(String),
    NotFound(String),
    Duplicate(String),
    NoShell,
    Backend(String),
}

impl fmt::Display for SessionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SessionError::InvalidName(name) => write!(f, "session name '{name}' is invalid"),
            SessionError::Busy(name) => write!(f, "session '{name}' is already attached"),
            SessionError::NotFound(name) => write!(f, "session '{name}' not found"),
            SessionError::Duplicate(name) => write!(f, "session '{name}' already exists"),
            SessionError::NoShell => f.write_str(shell::NO_USABLE_SHELL),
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

    /// Feed one PTY output chunk into the terminal and answer terminal queries.
    pub async fn pump_once(&mut self) -> bool {
        let Some(bytes) = self.pty.read().await else {
            return false;
        };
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
}

pub struct Tab {
    pane: Pane,
}

impl Tab {
    pub fn pane(&self) -> &Pane {
        &self.pane
    }

    pub fn pane_mut(&mut self) -> &mut Pane {
        &mut self.pane
    }
}

/// A live session with its tabs and attach state.
pub struct Session {
    name: String,
    tabs: Vec<Tab>,
    active_tab: usize,
    attached: bool,
}

impl Session {
    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn is_attached(&self) -> bool {
        self.attached
    }

    pub fn tab_count(&self) -> usize {
        self.tabs.len()
    }

    pub fn active_tab_index(&self) -> usize {
        self.active_tab
    }

    pub fn active_pane_id(&self) -> u32 {
        self.active_pane().id()
    }

    pub fn active_pane(&self) -> &Pane {
        &self.tabs[self.active_tab].pane
    }

    pub fn active_pane_mut(&mut self) -> &mut Pane {
        &mut self.tabs[self.active_tab].pane
    }

    /// Resize the active tab's panes for a new character grid (R4).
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
        if cols == 0 || rows == 0 {
            return Err(SessionError::Backend(
                "terminal dimensions must be non-zero".to_string(),
            ));
        }
        let pane = self.active_pane_mut();
        pane.terminal.resize(cols, rows, cell_w_px, cell_h_px)?;
        pane.pty.resize(cols, rows)?;
        Ok(())
    }

    pub async fn pump_once(&mut self) -> bool {
        self.active_pane_mut().pump_once().await
    }

    pub async fn write_input(&mut self, bytes: &[u8]) -> Result<(), SessionError> {
        self.active_pane_mut().write_input(bytes).await
    }

    pub fn snapshot_active(&mut self) -> Result<Snapshot, SessionError> {
        Ok(self.active_pane_mut().terminal.snapshot()?)
    }
}

/// What an attach did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AttachInfo {
    pub pane_id: u32,
    pub created: bool,
}

type ShellResolver = Box<dyn Fn(Option<&str>) -> Result<ResolvedShell, ShellError> + Send + Sync>;

/// The daemon's in-memory session table.
pub struct SessionManager {
    sessions: HashMap<String, Session>,
    next_pane_id: u32,
    configured_shell: Option<String>,
    resolver: ShellResolver,
}

impl Default for SessionManager {
    fn default() -> Self {
        Self::new(None)
    }
}

impl SessionManager {
    pub fn new(configured_shell: Option<String>) -> Self {
        Self::with_resolver(configured_shell, shell::resolve)
    }

    /// Create a manager with an injected shell resolver for tests.
    pub fn with_resolver<R>(configured_shell: Option<String>, resolver: R) -> Self
    where
        R: Fn(Option<&str>) -> Result<ResolvedShell, ShellError> + Send + Sync + 'static,
    {
        Self {
            sessions: HashMap::new(),
            next_pane_id: 0,
            configured_shell,
            resolver: Box::new(resolver),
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

    /// Attach to a session, creating it with one tab and pane when absent (R1, R2).
    pub fn attach(&mut self, name: &str, cols: u16, rows: u16) -> Result<AttachInfo, SessionError> {
        validate_session_name(name)?;
        if cols == 0 || rows == 0 {
            return Err(SessionError::Backend(
                "terminal dimensions must be non-zero".to_string(),
            ));
        }
        if let Some(session) = self.sessions.get_mut(name) {
            if session.attached {
                return Err(SessionError::Busy(name.to_string()));
            }
            session.resize(cols, rows)?;
            session.attached = true;
            return Ok(AttachInfo {
                pane_id: session.active_pane_id(),
                created: false,
            });
        }

        let resolved = (self.resolver)(self.configured_shell.as_deref())?;
        if let Some(warning) = &resolved.warning {
            eprintln!("{warning}");
        }
        let terminal = TerminalState::new(cols, rows)?;
        let pty = PtyProcess::spawn_shell(&resolved.path, cols, rows)?;
        let pane_id = self
            .next_pane_id
            .checked_add(1)
            .ok_or_else(|| SessionError::Backend("pane id space exhausted".to_string()))?;
        self.next_pane_id = pane_id;
        let session = Session {
            name: name.to_string(),
            tabs: vec![Tab {
                pane: Pane {
                    id: pane_id,
                    terminal,
                    pty,
                },
            }],
            active_tab: 0,
            attached: true,
        };
        self.sessions.insert(name.to_string(), session);
        Ok(AttachInfo {
            pane_id,
            created: true,
        })
    }

    /// Release the attached client slot while keeping the session's processes alive (R3).
    pub fn detach(&mut self, name: &str) -> Result<(), SessionError> {
        let session = self
            .sessions
            .get_mut(name)
            .ok_or_else(|| SessionError::NotFound(name.to_string()))?;
        session.attached = false;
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
}

#[cfg(test)]
mod tests {
    use super::*;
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
    async fn second_attach_is_busy_and_detach_allows_reattach() {
        let mut manager = SessionManager::new(None);
        let first = manager.attach("work", 80, 24).expect("attach");
        let error = manager.attach("work", 80, 24).unwrap_err();
        assert_eq!(error.to_string(), "session 'work' is already attached");
        assert_eq!(error, SessionError::Busy("work".to_string()));
        assert!(manager.session("work").unwrap().is_attached());

        manager.detach("work").expect("detach");
        assert!(!manager.session("work").unwrap().is_attached());
        let second = manager.attach("work", 100, 30).expect("reattach");
        assert!(!second.created);
        assert_eq!(second.pane_id, first.pane_id);
        assert!(manager.session("work").unwrap().is_attached());
        let snapshot = manager
            .session_mut("work")
            .unwrap()
            .snapshot_active()
            .unwrap();
        assert_eq!(snapshot.cols, 100);
        assert_eq!(snapshot.rows, 30);
        manager.close_session("work").expect("close");
    }

    #[tokio::test]
    async fn detach_keeps_state_and_fresh_manager_restores_nothing() {
        let mut manager = SessionManager::new(None);
        let first = manager.attach("resume", 80, 24).expect("attach");
        {
            let session = manager.session_mut("resume").unwrap();
            session
                .write_input(b"echo termina-resume-marker\r\n")
                .await
                .expect("write");
            wait_for_text(session, "termina-resume-marker").await;
        }
        manager.detach("resume").expect("detach");
        {
            let session = manager.session_mut("resume").unwrap();
            assert!(snapshot_text(session).contains("termina-resume-marker"));
        }
        let second = manager.attach("resume", 80, 24).expect("reattach");
        assert_eq!(second.pane_id, first.pane_id);
        assert!(
            snapshot_text(manager.session_mut("resume").unwrap()).contains("termina-resume-marker")
        );
        manager.close_session("resume").expect("close");

        let mut fresh = SessionManager::new(None);
        let recreated = fresh.attach("resume", 80, 24).expect("fresh attach");
        assert!(recreated.created);
        assert_eq!(recreated.pane_id, 1);
        let text = snapshot_text(fresh.session_mut("resume").unwrap());
        assert!(!text.contains("termina-resume-marker"));
        fresh.close_session("resume").expect("close fresh");
    }

    #[tokio::test]
    async fn resize_forwards_to_terminal_and_pty() {
        let mut manager = SessionManager::new(None);
        manager.attach("work", 80, 24).expect("attach");
        let session = manager.session_mut("work").unwrap();
        let snapshot = session.snapshot_active().unwrap();
        assert_eq!((snapshot.cols, snapshot.rows), (80, 24));
        assert_eq!(session.active_pane().pty().size().unwrap(), (80, 24));

        session.resize(120, 40).expect("resize");
        let snapshot = session.snapshot_active().unwrap();
        assert_eq!((snapshot.cols, snapshot.rows), (120, 40));
        assert_eq!(session.active_pane().pty().size().unwrap(), (120, 40));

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
        let pid = manager
            .session("term")
            .unwrap()
            .active_pane()
            .process_id()
            .expect("pid");
        assert!(process_alive(pid), "spawned shell should be running");
        let session = manager.session_mut("term").unwrap();
        session
            .write_input(b"echo termina-close-marker\r\n")
            .await
            .expect("write");
        wait_for_text(session, "termina-close-marker").await;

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
}
