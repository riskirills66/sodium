//! Lock-protected headless control operations (R48–R61, R65, R69–R74, R79, R82).

use std::fmt;
use std::sync::Arc;

use sodium_proto::{ControlAction, ControlValue, KeyCode, Mods, PaneInfo, SessionInfo, TabInfo};

use crate::session::{Session, SessionError, SessionManager};
use crate::terminal::CaptureError;

/// Largest accepted `pane capture --lines` value (R79).
pub const MAX_CAPTURE_LINES: u32 = 10_000;
/// Default grid used for sessions created without an attached client.
pub const DEFAULT_COLS: u16 = 80;
/// Default grid used for sessions created without an attached client.
pub const DEFAULT_ROWS: u16 = 24;

/// A control request failed with a user-visible error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ControlError {
    Session(SessionError),
    InvalidArgument(String),
}

impl ControlError {
    pub fn message(&self) -> String {
        self.to_string()
    }
}

impl fmt::Display for ControlError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ControlError::Session(error) => write!(f, "{error}"),
            ControlError::InvalidArgument(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for ControlError {}

impl From<SessionError> for ControlError {
    fn from(error: SessionError) -> Self {
        ControlError::Session(error)
    }
}

/// A completed control request plus whether it ended a session (R52, R56, R73).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ControlOutcome {
    pub value: ControlValue,
    pub ended_session: Option<String>,
    pub renamed_session: Option<(String, String)>,
    pub reload_config: bool,
    /// `(removed_zero_based_tab, remaining_tab_count)` after a tab was closed.
    pub closed_tab: Option<(usize, usize)>,
}

impl ControlOutcome {
    fn value(value: ControlValue) -> Self {
        Self {
            value,
            ended_session: None,
            renamed_session: None,
            reload_config: false,
            closed_tab: None,
        }
    }
}

/// Encode a `pane run` command verbatim followed by Enter (R57).
pub fn run_input(command: &str) -> Vec<u8> {
    let mut bytes = command.as_bytes().to_vec();
    bytes.push(b'\r');
    bytes
}

/// Shared session store with serialized control execution.
#[derive(Clone)]
pub struct ControlCore {
    sessions: Arc<tokio::sync::Mutex<SessionManager>>,
}

impl ControlCore {
    pub fn new(manager: SessionManager) -> Self {
        Self {
            sessions: Arc::new(tokio::sync::Mutex::new(manager)),
        }
    }

    pub fn manager(&self) -> &Arc<tokio::sync::Mutex<SessionManager>> {
        &self.sessions
    }

    /// Execute one control action under the session store lock.
    pub async fn execute(&self, action: ControlAction) -> Result<ControlOutcome, ControlError> {
        let mut manager = self.sessions.lock().await;
        match action {
            ControlAction::SessionNew { name } => {
                manager.new_session(&name, DEFAULT_COLS, DEFAULT_ROWS)?;
                Ok(ControlOutcome::value(ControlValue::None))
            }
            ControlAction::SessionList => {
                let mut sessions = Vec::with_capacity(manager.session_count());
                for name in manager.session_names() {
                    let session = manager.session(name).expect("listed session exists");
                    sessions.push(SessionInfo {
                        name: session.name().to_string(),
                        panes: session.total_panes() as u16,
                        attached: session.is_attached(),
                    });
                }
                Ok(ControlOutcome::value(ControlValue::Sessions(sessions)))
            }
            ControlAction::SessionKill { name } => {
                manager.close_session(&name)?;
                Ok(ControlOutcome {
                    value: ControlValue::None,
                    ended_session: Some(name),
                    renamed_session: None,
                    reload_config: false,
                    closed_tab: None,
                })
            }
            ControlAction::TabList { session } => {
                let session = session_ref(&manager, &session)?;
                let tabs = session
                    .tab_infos()
                    .into_iter()
                    .map(|(index, active, panes)| TabInfo {
                        index,
                        active,
                        panes,
                    })
                    .collect();
                Ok(ControlOutcome::value(ControlValue::Tabs(tabs)))
            }
            ControlAction::TabNew { session } => {
                let info = manager.new_tab(&session)?;
                Ok(ControlOutcome::value(ControlValue::TabPane {
                    tab: info.tab_index,
                    pane: info.pane_id,
                }))
            }
            ControlAction::TabSelect { session, index } => {
                manager.select_tab(&session, index)?;
                Ok(ControlOutcome::value(ControlValue::None))
            }
            ControlAction::TabClose { session, index } => {
                let outcome = manager.close_tab(&session, index)?;
                let closed_tab = (outcome == crate::session::CloseOutcome::TabClosed).then(|| {
                    let count = manager.session(&session).map_or(0, |s| s.tab_count());
                    (index.saturating_sub(1) as usize, count)
                });
                Ok(ControlOutcome {
                    value: ControlValue::None,
                    ended_session: (outcome == crate::session::CloseOutcome::SessionEnded)
                        .then_some(session.clone()),
                    renamed_session: None,
                    reload_config: false,
                    closed_tab,
                })
            }
            ControlAction::PaneList { session } => {
                let session = session_ref(&manager, &session)?;
                Ok(ControlOutcome::value(ControlValue::Panes(pane_infos(
                    session,
                ))))
            }
            ControlAction::PaneNew { session } => {
                let pane = manager.new_pane(&session)?;
                Ok(ControlOutcome::value(ControlValue::Pane(pane)))
            }
            ControlAction::PaneNewFloating { session } => {
                let pane = manager.new_floating_pane(&session)?;
                Ok(ControlOutcome::value(ControlValue::Pane(pane)))
            }
            ControlAction::PaneZoom { session, pane } => {
                manager.toggle_zoom(&session, pane)?;
                Ok(ControlOutcome::value(ControlValue::None))
            }
            ControlAction::PaneResize {
                session,
                pane,
                direction,
                cells,
            } => {
                manager.resize_pane(&session, pane, direction, cells)?;
                Ok(ControlOutcome::value(ControlValue::None))
            }
            ControlAction::PaneSwap {
                session,
                pane,
                direction,
            } => {
                manager.swap_pane(&session, pane, direction)?;
                Ok(ControlOutcome::value(ControlValue::None))
            }
            ControlAction::PaneSelect { session, pane } => {
                manager.select_pane(&session, pane)?;
                Ok(ControlOutcome::value(ControlValue::None))
            }
            ControlAction::PaneClose { session, pane } => {
                let closed_tab_index = session_ref(&manager, &session)?
                    .tabs()
                    .iter()
                    .position(|tab| tab.contains_pane(pane));
                let outcome = manager.close_pane(&session, pane)?;
                let closed_tab = match (outcome, closed_tab_index) {
                    (crate::session::CloseOutcome::TabClosed, Some(index)) => {
                        let count = manager.session(&session).map_or(0, |s| s.tab_count());
                        Some((index, count))
                    }
                    _ => None,
                };
                Ok(ControlOutcome {
                    value: ControlValue::None,
                    ended_session: (outcome == crate::session::CloseOutcome::SessionEnded)
                        .then_some(session.clone()),
                    renamed_session: None,
                    reload_config: false,
                    closed_tab,
                })
            }
            ControlAction::PaneInput {
                session,
                pane,
                bytes,
            } => {
                let session = session_mut(&mut manager, &session)?;
                let pane_id = resolve_pane(session, pane)?;
                session
                    .pane_mut(pane_id)
                    .expect("resolved pane exists")
                    .write_input(&bytes)
                    .await?;
                Ok(ControlOutcome::value(ControlValue::None))
            }
            ControlAction::PaneKey {
                session,
                pane,
                mods,
                key,
            } => {
                let session = session_mut(&mut manager, &session)?;
                let pane_id = resolve_pane(session, pane)?;
                let bytes = session
                    .pane(pane_id)
                    .expect("resolved pane exists")
                    .terminal()
                    .encode_key(mods, key);
                session
                    .pane_mut(pane_id)
                    .expect("resolved pane exists")
                    .write_input(&bytes)
                    .await?;
                Ok(ControlOutcome::value(ControlValue::None))
            }
            ControlAction::PaneCapture {
                session,
                pane,
                lines,
            } => {
                if let Some(count) = lines
                    && !(1..=MAX_CAPTURE_LINES).contains(&count)
                {
                    return Err(ControlError::InvalidArgument(
                        "capture lines must be between 1 and 10000".to_string(),
                    ));
                }
                let session = session_mut(&mut manager, &session)?;
                let pane_id = resolve_pane(session, pane)?;
                let text = session
                    .pane_mut(pane_id)
                    .expect("resolved pane exists")
                    .terminal_mut()
                    .capture_text(lines)
                    .map_err(|error| match error {
                        CaptureError::InvalidLines => ControlError::InvalidArgument(
                            "capture lines must be between 1 and 10000".to_string(),
                        ),
                        CaptureError::Terminal(detail) => {
                            ControlError::Session(SessionError::Backend(detail))
                        }
                    })?;
                Ok(ControlOutcome::value(ControlValue::Text(text)))
            }
            ControlAction::SessionRename { name, new_name } => {
                manager.rename_session(&name, &new_name)?;
                if let Some(session) = manager.session_mut(&new_name) {
                    session.refresh_status();
                }
                Ok(ControlOutcome {
                    value: ControlValue::None,
                    ended_session: None,
                    renamed_session: Some((name, new_name)),
                    reload_config: false,
                    closed_tab: None,
                })
            }
            ControlAction::TabRename {
                session,
                index,
                title,
            } => {
                manager.rename_tab(&session, index, &title)?;
                if let Some(session) = manager.session_mut(&session) {
                    session.refresh_status();
                }
                Ok(ControlOutcome::value(ControlValue::None))
            }
            ControlAction::Command { session, line } => {
                let reply = manager
                    .dispatch_command(&session, &line)
                    .map_err(ControlError::InvalidArgument)?;
                let current = reply
                    .renamed_session
                    .as_ref()
                    .map(|(_, new)| new.as_str())
                    .unwrap_or(&session);
                if reply.ended_session.is_none()
                    && let Some(session) = manager.session_mut(current)
                {
                    session.refresh_status();
                }
                let text = if reply.message.is_empty() {
                    String::new()
                } else {
                    format!("{}\n", reply.message)
                };
                Ok(ControlOutcome {
                    value: ControlValue::Text(text),
                    ended_session: reply.ended_session,
                    renamed_session: reply.renamed_session,
                    reload_config: reply.reload_config,
                    closed_tab: reply.closed_tab,
                })
            }
        }
    }
}

fn session_ref<'a>(manager: &'a SessionManager, name: &str) -> Result<&'a Session, SessionError> {
    manager
        .session(name)
        .ok_or_else(|| SessionError::NotFound(name.to_string()))
}

fn session_mut<'a>(
    manager: &'a mut SessionManager,
    name: &str,
) -> Result<&'a mut Session, SessionError> {
    manager
        .session_mut(name)
        .ok_or_else(|| SessionError::NotFound(name.to_string()))
}

fn resolve_pane(session: &Session, pane: Option<u32>) -> Result<u32, SessionError> {
    match pane {
        Some(id) if session.pane(id).is_some() => Ok(id),
        Some(id) => Err(SessionError::PaneNotFound {
            pane: id,
            session: session.name().to_string(),
        }),
        None => Ok(session.active_pane_id()),
    }
}

fn pane_infos(session: &Session) -> Vec<PaneInfo> {
    let mut infos = Vec::new();
    for (tab0, tab) in session.tabs().iter().enumerate() {
        let focused = tab.focused_pane_id();
        for pane_id in tab.pane_ids() {
            let pid = session.pane(pane_id).map(|pane| pane.pid()).unwrap_or(0);
            infos.push(PaneInfo {
                id: pane_id,
                tab_index: tab0 as u16 + 1,
                focused: pane_id == focused,
                pid,
            });
        }
    }
    infos.sort_by_key(|info| info.id);
    infos
}

/// Parse a single key chord for `pane key` (R59).
pub fn parse_key_chord(spec: &str) -> Result<(Mods, KeyCode), ControlError> {
    let chord = crate::keymap::parse_pane_key(spec)
        .map_err(|error| ControlError::InvalidArgument(error.to_string()))?;
    Ok((chord.mods, chord.key))
}

#[cfg(test)]
mod tests {
    use sodium_proto::{PaneResizeDirection, PaneSwapDirection};

    use super::*;
    use crate::session::AttachInfo;
    use crate::shell::ShellError;
    use std::time::Duration;

    async fn call(
        core: &ControlCore,
        action: ControlAction,
    ) -> Result<ControlOutcome, ControlError> {
        core.execute(action).await
    }

    async fn new_named(core: &ControlCore, name: &str) {
        let outcome = call(
            core,
            ControlAction::SessionNew {
                name: name.to_string(),
            },
        )
        .await
        .expect("session new");
        assert_eq!(outcome.value, ControlValue::None);
        assert!(outcome.ended_session.is_none());
    }

    async fn pane_list(core: &ControlCore, session: &str) -> Vec<PaneInfo> {
        match call(
            core,
            ControlAction::PaneList {
                session: session.to_string(),
            },
        )
        .await
        .expect("pane list")
        .value
        {
            ControlValue::Panes(panes) => panes,
            other => panic!("expected Panes, got {other:?}"),
        }
    }

    async fn tab_list(core: &ControlCore, session: &str) -> Vec<TabInfo> {
        match call(
            core,
            ControlAction::TabList {
                session: session.to_string(),
            },
        )
        .await
        .expect("tab list")
        .value
        {
            ControlValue::Tabs(tabs) => tabs,
            other => panic!("expected Tabs, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn resize_and_swap_control_actions_roundtrip() {
        let core = ControlCore::new(SessionManager::new(None));
        new_named(&core, "work").await;
        let first = pane_list(&core, "work").await[0].id;
        let second = match call(
            &core,
            ControlAction::PaneNew {
                session: "work".to_string(),
            },
        )
        .await
        .expect("split")
        .value
        {
            ControlValue::Pane(pane) => pane,
            other => panic!("expected Pane, got {other:?}"),
        };
        let outcome = call(
            &core,
            ControlAction::PaneResize {
                session: "work".to_string(),
                pane: None,
                direction: PaneResizeDirection::Left,
                cells: 5,
            },
        )
        .await
        .expect("resize");
        assert_eq!(outcome.value, ControlValue::None);
        {
            let manager = core.manager().lock().await;
            let session = manager.session("work").unwrap();
            assert_eq!(
                session.tab(0).unwrap().layout().leaves(),
                vec![first, second]
            );
            let sizes = session
                .tab(0)
                .unwrap()
                .layout()
                .geometry(session.content_rect())
                .panes
                .iter()
                .map(|pane| (pane.pane_id, pane.rect.width))
                .collect::<Vec<_>>();
            assert!(sizes[0].1 < sizes[1].1);
        }
        call(
            &core,
            ControlAction::PaneSwap {
                session: "work".to_string(),
                pane: Some(second),
                direction: PaneSwapDirection::Up,
            },
        )
        .await
        .expect("swap");
        {
            let manager = core.manager().lock().await;
            let session = manager.session("work").unwrap();
            assert_eq!(
                session.tab(0).unwrap().layout().leaves(),
                vec![second, first]
            );
        }
    }

    #[tokio::test]
    async fn zoom_and_floating_control_actions_roundtrip() {
        let core = ControlCore::new(SessionManager::new(None));
        new_named(&core, "work").await;
        let first = pane_list(&core, "work").await[0].id;
        let outcome = call(
            &core,
            ControlAction::PaneNewFloating {
                session: "work".to_string(),
            },
        )
        .await
        .expect("new floating");
        let floating = match outcome.value {
            ControlValue::Pane(pane) => pane,
            other => panic!("expected Pane, got {other:?}"),
        };
        assert_ne!(floating, first);
        assert_eq!(
            call(
                &core,
                ControlAction::PaneZoom {
                    session: "work".to_string(),
                    pane: Some(floating),
                },
            )
            .await
            .expect("zoom")
            .value,
            ControlValue::None
        );
        let panes = pane_list(&core, "work").await;
        assert_eq!(panes.len(), 2);
        assert!(panes.iter().any(|pane| pane.id == floating && pane.focused));
        let error = call(
            &core,
            ControlAction::PaneNewFloating {
                session: "work".to_string(),
            },
        )
        .await
        .unwrap_err();
        assert_eq!(error.to_string(), "tab already has a floating pane");
        call(
            &core,
            ControlAction::SessionKill {
                name: "work".to_string(),
            },
        )
        .await
        .expect("kill");
    }

    async fn feed_pane(core: &ControlCore, session: &str, pane: u32, bytes: &[u8]) {
        let mut manager = core.manager().lock().await;
        manager
            .session_mut(session)
            .expect("session")
            .pane_mut(pane)
            .expect("pane")
            .terminal_mut()
            .feed(bytes);
    }

    fn pane_text(session: &mut Session, pane_id: u32) -> String {
        let snapshot = session
            .pane_mut(pane_id)
            .expect("pane")
            .terminal_mut()
            .snapshot()
            .expect("snapshot");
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

    async fn wait_for_pane_text(core: &ControlCore, session: &str, pane_id: u32, needle: &str) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
        loop {
            {
                let mut manager = core.manager().lock().await;
                let session = manager.session_mut(session).expect("session");
                let text = pane_text(session, pane_id);
                if text.contains(needle) {
                    return;
                }
                let pane = session.pane_mut(pane_id).expect("pane");
                let now = tokio::time::Instant::now();
                if now >= deadline {
                    panic!("expected '{needle}' in pane {pane_id}, got:\n{text}");
                }
                let remaining = deadline - now;
                match tokio::time::timeout(remaining, pane.pump_once()).await {
                    Ok(true) => {}
                    Ok(false) => panic!("pane {pane_id} closed before '{needle}' appeared"),
                    Err(_) => panic!("timed out waiting for '{needle}' in pane {pane_id}"),
                }
            }
        }
    }

    fn process_alive(pid: u32) -> bool {
        #[cfg(windows)]
        {
            let output = std::process::Command::new("tasklist")
                .args(["/FI", &format!("PID eq {pid}"), "/NH", "/FO", "CSV"])
                .output()
                .expect("tasklist");
            let stdout = String::from_utf8_lossy(&output.stdout);
            stdout.contains(&format!("\"{pid}\""))
        }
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

    #[tokio::test]
    async fn control_session_tab_and_pane_lifecycle() {
        let core = ControlCore::new(SessionManager::new(None));
        assert_eq!(
            call(&core, ControlAction::SessionList).await.unwrap().value,
            ControlValue::Sessions(Vec::new())
        );

        new_named(&core, "work").await;
        new_named(&core, "alpha").await;
        {
            let manager = core.manager().lock().await;
            let work = manager.session("work").expect("work");
            assert!(!work.is_attached());
            assert_eq!(work.tab_count(), 1);
            assert_eq!(work.total_panes(), 1);
        }
        assert_eq!(
            call(&core, ControlAction::SessionList).await.unwrap().value,
            ControlValue::Sessions(vec![
                SessionInfo {
                    name: "alpha".to_string(),
                    panes: 1,
                    attached: false,
                },
                SessionInfo {
                    name: "work".to_string(),
                    panes: 1,
                    attached: false,
                },
            ])
        );

        assert_eq!(
            tab_list(&core, "work").await,
            vec![TabInfo {
                index: 1,
                active: true,
                panes: 1
            }]
        );
        let pane1 = pane_list(&core, "work").await[0].id;

        let tab2 = call(
            &core,
            ControlAction::TabNew {
                session: "work".to_string(),
            },
        )
        .await
        .unwrap()
        .value;
        let ControlValue::TabPane { tab, pane: pane2 } = tab2 else {
            panic!("expected TabPane, got {tab2:?}");
        };
        assert_eq!(tab, 2);
        assert!(pane2 > pane1);
        assert_eq!(
            tab_list(&core, "work").await,
            vec![
                TabInfo {
                    index: 1,
                    active: false,
                    panes: 1
                },
                TabInfo {
                    index: 2,
                    active: true,
                    panes: 1
                },
            ]
        );
        assert_eq!(
            call(
                &core,
                ControlAction::TabSelect {
                    session: "work".to_string(),
                    index: 1,
                },
            )
            .await
            .unwrap()
            .value,
            ControlValue::None
        );
        assert!(tab_list(&core, "work").await[0].active);

        let ControlValue::Pane(pane3) = call(
            &core,
            ControlAction::PaneNew {
                session: "work".to_string(),
            },
        )
        .await
        .unwrap()
        .value
        else {
            panic!("expected Pane");
        };
        assert!(pane3 > pane2);
        let panes = pane_list(&core, "work").await;
        assert_eq!(
            panes,
            vec![
                PaneInfo {
                    id: pane1,
                    tab_index: 1,
                    focused: false,
                    pid: panes[0].pid,
                },
                PaneInfo {
                    id: pane2,
                    tab_index: 2,
                    focused: true,
                    pid: panes[1].pid,
                },
                PaneInfo {
                    id: pane3,
                    tab_index: 1,
                    focused: true,
                    pid: panes[2].pid,
                },
            ]
        );
        assert!(panes.iter().all(|info| info.pid != 0));

        call(
            &core,
            ControlAction::PaneSelect {
                session: "work".to_string(),
                pane: pane1,
            },
        )
        .await
        .unwrap();
        assert!(tab_list(&core, "work").await[0].active);
        let panes = pane_list(&core, "work").await;
        assert!(panes[0].focused);
        assert!(!panes[2].focused);
        {
            let manager = core.manager().lock().await;
            assert!(!manager.session("work").unwrap().is_attached());
        }

        call(
            &core,
            ControlAction::PaneClose {
                session: "work".to_string(),
                pane: pane3,
            },
        )
        .await
        .unwrap();
        assert_eq!(
            pane_list(&core, "work")
                .await
                .iter()
                .map(|p| p.id)
                .collect::<Vec<_>>(),
            vec![pane1, pane2]
        );
        let outcome = call(
            &core,
            ControlAction::PaneClose {
                session: "work".to_string(),
                pane: pane1,
            },
        )
        .await
        .unwrap();
        assert!(outcome.ended_session.is_none());
        assert_eq!(
            tab_list(&core, "work").await,
            vec![TabInfo {
                index: 1,
                active: true,
                panes: 1
            }]
        );

        let outcome = call(
            &core,
            ControlAction::TabClose {
                session: "work".to_string(),
                index: 1,
            },
        )
        .await
        .unwrap();
        assert_eq!(outcome.ended_session.as_deref(), Some("work"));
        {
            let manager = core.manager().lock().await;
            assert!(manager.session("work").is_none());
            assert!(manager.session("alpha").is_some());
        }
        let outcome = call(
            &core,
            ControlAction::SessionKill {
                name: "alpha".to_string(),
            },
        )
        .await
        .unwrap();
        assert_eq!(outcome.ended_session.as_deref(), Some("alpha"));
        assert_eq!(
            call(&core, ControlAction::SessionList).await.unwrap().value,
            ControlValue::Sessions(Vec::new())
        );
    }

    #[tokio::test]
    async fn control_kill_terminates_processes_and_ids_are_not_reused() {
        let core = ControlCore::new(SessionManager::new(None));
        new_named(&core, "killme").await;
        let first = pane_list(&core, "killme").await[0].id;
        let first_pid = pane_list(&core, "killme").await[0].pid;
        assert!(process_alive(first_pid), "new pane process must run");

        let ControlValue::Pane(second) = call(
            &core,
            ControlAction::PaneNew {
                session: "killme".to_string(),
            },
        )
        .await
        .unwrap()
        .value
        else {
            panic!("expected Pane");
        };
        let second_pid = pane_list(&core, "killme")
            .await
            .into_iter()
            .find(|info| info.id == second)
            .unwrap()
            .pid;
        call(
            &core,
            ControlAction::PaneClose {
                session: "killme".to_string(),
                pane: first,
            },
        )
        .await
        .unwrap();
        let ControlValue::Pane(third) = call(
            &core,
            ControlAction::PaneNew {
                session: "killme".to_string(),
            },
        )
        .await
        .unwrap()
        .value
        else {
            panic!("expected Pane");
        };
        assert!(third > second, "pane ids are never reused");

        let outcome = call(
            &core,
            ControlAction::SessionKill {
                name: "killme".to_string(),
            },
        )
        .await
        .unwrap();
        assert_eq!(outcome.ended_session.as_deref(), Some("killme"));
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while (process_alive(second_pid) || process_alive(first_pid))
            && tokio::time::Instant::now() < deadline
        {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(!process_alive(second_pid), "kill must terminate panes");
        assert!(
            !process_alive(first_pid),
            "closed pane process must terminate"
        );
    }

    #[tokio::test]
    async fn control_input_run_send_key_and_targets() {
        let core = ControlCore::new(SessionManager::new(None));
        new_named(&core, "io").await;
        let pane1 = pane_list(&core, "io").await[0].id;
        let ControlValue::TabPane { pane: pane2, .. } = call(
            &core,
            ControlAction::TabNew {
                session: "io".to_string(),
            },
        )
        .await
        .unwrap()
        .value
        else {
            panic!("expected TabPane");
        };

        let bytes = run_input("echo control-run-marker");
        assert_eq!(bytes, b"echo control-run-marker\r");
        call(
            &core,
            ControlAction::PaneInput {
                session: "io".to_string(),
                pane: None,
                bytes,
            },
        )
        .await
        .unwrap();
        wait_for_pane_text(&core, "io", pane2, "control-run-marker").await;

        call(
            &core,
            ControlAction::PaneInput {
                session: "io".to_string(),
                pane: Some(pane2),
                bytes: b"echo control-key-marker".to_vec(),
            },
        )
        .await
        .unwrap();
        call(
            &core,
            ControlAction::PaneKey {
                session: "io".to_string(),
                pane: Some(pane2),
                mods: Mods::default(),
                key: KeyCode::Enter,
            },
        )
        .await
        .unwrap();
        wait_for_pane_text(&core, "io", pane2, "control-key-marker").await;

        call(
            &core,
            ControlAction::PaneInput {
                session: "io".to_string(),
                pane: Some(pane1),
                bytes: run_input("echo control-pane1-marker"),
            },
        )
        .await
        .unwrap();
        wait_for_pane_text(&core, "io", pane1, "control-pane1-marker").await;

        let (mods, key) = parse_key_chord("ctrl+c").unwrap();
        assert_eq!(mods, Mods::CTRL);
        assert_eq!(key, KeyCode::Char(b'c'));
        let (mods, key) = parse_key_chord("up").unwrap();
        assert_eq!(mods, Mods::default());
        assert_eq!(key, KeyCode::Up);
        assert!(parse_key_chord("ctrl+").is_err());
        let state = crate::terminal::TerminalState::new(80, 24).expect("terminal");
        assert_eq!(state.encode_key(Mods::default(), KeyCode::Up), b"\x1b[A");
        assert_eq!(
            state.encode_key(Mods::CTRL, KeyCode::Char(b'c')),
            vec![0x03]
        );
    }

    #[tokio::test]
    async fn control_capture_handles_viewport_scrollback_filters_and_trimming() {
        let core = ControlCore::new(SessionManager::new(None));
        new_named(&core, "cap").await;
        let pane1 = pane_list(&core, "cap").await[0].id;
        let lines: Vec<String> = (1..=30).map(|n| n.to_string()).collect();
        feed_pane(&core, "cap", pane1, lines.join("\r\n").as_bytes()).await;

        let capture = |pane: Option<u32>, lines: Option<u32>| {
            let core = core.clone();
            async move {
                match call(
                    &core,
                    ControlAction::PaneCapture {
                        session: "cap".to_string(),
                        pane,
                        lines,
                    },
                )
                .await
                .unwrap()
                .value
                {
                    ControlValue::Text(text) => text,
                    other => panic!("expected Text, got {other:?}"),
                }
            }
        };
        let viewport = capture(None, None).await;
        let expected_viewport: String = (8..=30).map(|n| format!("{n}\n")).collect();
        assert_eq!(viewport, expected_viewport);
        let last3: String = (28..=30).map(|n| format!("{n}\n")).collect();
        assert_eq!(capture(None, Some(3)).await, last3);
        let all: String = (1..=30).map(|n| format!("{n}\n")).collect();
        assert_eq!(capture(None, Some(100)).await, all);

        let before = {
            let mut manager = core.manager().lock().await;
            let session = manager.session_mut("cap").expect("session");
            let terminal = session.pane_mut(pane1).unwrap().terminal_mut();
            terminal.scroll_viewport(3);
            terminal.snapshot().expect("snapshot").scrollbar_offset
        };
        assert_eq!(
            capture_after_lock_drop_offset(&core, pane1, before).await,
            before
        );

        let ControlValue::Pane(pane2) = call(
            &core,
            ControlAction::PaneNew {
                session: "cap".to_string(),
            },
        )
        .await
        .unwrap()
        .value
        else {
            panic!("expected Pane");
        };
        feed_pane(&core, "cap", pane1, b"\r\nfirst-pane-text   ").await;
        feed_pane(&core, "cap", pane2, b"second-pane-text  \r\n\r\n").await;
        let first = capture(Some(pane1), Some(5)).await;
        assert!(first.contains("first-pane-text\n"), "{first:?}");
        assert!(!first.contains("second-pane-text"));
        assert!(first.ends_with("first-pane-text\n"), "{first:?}");
        let second = capture(Some(pane2), Some(5)).await;
        assert_eq!(second, "second-pane-text\n");

        new_named(&core, "trim").await;
        let trim_pane = pane_list(&core, "trim").await[0].id;
        feed_pane(&core, "trim", trim_pane, b"alpha   \r\nbeta\t \r\n\r\n").await;
        assert_eq!(
            capture_trim(&core, "trim", trim_pane).await,
            "alpha\nbeta\n"
        );
    }

    async fn capture_after_lock_drop_offset(core: &ControlCore, pane: u32, before: usize) -> usize {
        let _ = call(
            core,
            ControlAction::PaneCapture {
                session: "cap".to_string(),
                pane: Some(pane),
                lines: Some(2),
            },
        )
        .await
        .unwrap();
        let mut manager = core.manager().lock().await;
        let session = manager.session_mut("cap").expect("session");
        let after = session
            .pane_mut(pane)
            .unwrap()
            .terminal_mut()
            .snapshot()
            .expect("snapshot")
            .scrollbar_offset;
        // The scrolled viewport must not move after a scrollback capture.
        assert_eq!(after, before);
        after
    }

    async fn capture_trim(core: &ControlCore, session: &str, pane: u32) -> String {
        match call(
            core,
            ControlAction::PaneCapture {
                session: session.to_string(),
                pane: Some(pane),
                lines: None,
            },
        )
        .await
        .unwrap()
        .value
        {
            ControlValue::Text(text) => text,
            other => panic!("expected Text, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn control_errors_limits_and_no_state_change() {
        let core = ControlCore::new(SessionManager::new(None));
        assert_eq!(
            call(
                &core,
                ControlAction::SessionNew {
                    name: "bad name".to_string(),
                },
            )
            .await
            .unwrap_err()
            .to_string(),
            "session name 'bad name' is invalid"
        );
        assert_eq!(
            call(&core, ControlAction::SessionList).await.unwrap().value,
            ControlValue::Sessions(Vec::new())
        );
        assert_eq!(
            call(
                &core,
                ControlAction::TabList {
                    session: "ghost".to_string(),
                },
            )
            .await
            .unwrap_err()
            .to_string(),
            "session 'ghost' not found"
        );
        assert_eq!(
            call(
                &core,
                ControlAction::SessionKill {
                    name: "ghost".to_string(),
                },
            )
            .await
            .unwrap_err()
            .to_string(),
            "session 'ghost' not found"
        );

        new_named(&core, "tiny").await;
        assert_eq!(
            call(
                &core,
                ControlAction::SessionNew {
                    name: "tiny".to_string(),
                },
            )
            .await
            .unwrap_err()
            .to_string(),
            "session 'tiny' already exists"
        );
        {
            let mut manager = core.manager().lock().await;
            manager
                .session_mut("tiny")
                .unwrap()
                .resize(2, 3)
                .expect("resize tiny");
        }
        let before = pane_list(&core, "tiny").await;
        assert_eq!(
            call(
                &core,
                ControlAction::PaneNew {
                    session: "tiny".to_string(),
                },
            )
            .await
            .unwrap_err()
            .to_string(),
            "no room for a new pane"
        );
        assert_eq!(pane_list(&core, "tiny").await, before);
        assert_eq!(tab_list(&core, "tiny").await.len(), 1);

        for (action, expected) in [
            (
                ControlAction::TabSelect {
                    session: "tiny".to_string(),
                    index: 7,
                },
                "tab 7 not found in session 'tiny'",
            ),
            (
                ControlAction::TabClose {
                    session: "tiny".to_string(),
                    index: 0,
                },
                "tab 0 not found in session 'tiny'",
            ),
        ] {
            assert_eq!(call(&core, action).await.unwrap_err().to_string(), expected);
        }
        let pane = before[0].id;
        for action in [
            ControlAction::PaneSelect {
                session: "tiny".to_string(),
                pane: 999,
            },
            ControlAction::PaneClose {
                session: "tiny".to_string(),
                pane: 999,
            },
            ControlAction::PaneInput {
                session: "tiny".to_string(),
                pane: Some(999),
                bytes: b"x".to_vec(),
            },
            ControlAction::PaneKey {
                session: "tiny".to_string(),
                pane: Some(999),
                mods: Mods::default(),
                key: KeyCode::Enter,
            },
            ControlAction::PaneCapture {
                session: "tiny".to_string(),
                pane: Some(999),
                lines: Some(10),
            },
        ] {
            assert_eq!(
                call(&core, action).await.unwrap_err().to_string(),
                "pane 999 not found in session 'tiny'"
            );
        }
        for lines in [0, 10001] {
            assert_eq!(
                call(
                    &core,
                    ControlAction::PaneCapture {
                        session: "tiny".to_string(),
                        pane: Some(pane),
                        lines: Some(lines),
                    },
                )
                .await
                .unwrap_err()
                .to_string(),
                "capture lines must be between 1 and 10000"
            );
        }
        assert_eq!(pane_list(&core, "tiny").await, before);
        assert_eq!(tab_list(&core, "tiny").await.len(), 1);
        {
            let manager = core.manager().lock().await;
            assert_eq!(manager.session_count(), 1);
            assert!(!manager.session("tiny").unwrap().is_attached());
        }

        let failing = ControlCore::new(SessionManager::with_resolver(
            Some("missing".to_string()),
            |_| Err(ShellError),
        ));
        assert_eq!(
            call(
                &failing,
                ControlAction::SessionNew {
                    name: "noshell".to_string(),
                },
            )
            .await
            .unwrap_err()
            .to_string(),
            "no usable shell found"
        );
        assert_eq!(
            call(&failing, ControlAction::SessionList)
                .await
                .unwrap()
                .value,
            ControlValue::Sessions(Vec::new())
        );
    }

    #[tokio::test]
    async fn control_operations_do_not_consume_the_attached_slot() {
        let core = ControlCore::new(SessionManager::new(None));
        let first_pane = {
            let mut manager = core.manager().lock().await;
            let AttachInfo { pane_id, .. } = manager.attach("busy", 60, 20).expect("attach");
            pane_id
        };
        // A control session new for another name stays detached; control ops on the
        // attached session are accepted and do not change its attached flag (R49).
        new_named(&core, "other").await;
        assert!(
            !core
                .manager()
                .lock()
                .await
                .session("other")
                .unwrap()
                .is_attached()
        );
        let tabs = tab_list(&core, "busy").await;
        assert_eq!(tabs.len(), 1);
        let ControlValue::Pane(second_pane) = call(
            &core,
            ControlAction::PaneNew {
                session: "busy".to_string(),
            },
        )
        .await
        .unwrap()
        .value
        else {
            panic!("expected Pane");
        };
        assert!(second_pane > first_pane);
        assert!(
            core.manager()
                .lock()
                .await
                .session("busy")
                .unwrap()
                .is_attached()
        );
        let ids: Vec<u32> = pane_list(&core, "busy")
            .await
            .into_iter()
            .map(|info| info.id)
            .collect();
        assert_eq!(ids, vec![first_pane, second_pane]);
    }
    #[tokio::test]
    async fn control_commands_rename_tabs_and_sessions_and_surface_errors() {
        let core = ControlCore::new(SessionManager::new(None));
        new_named(&core, "work").await;
        let outcome = call(
            &core,
            ControlAction::Command {
                session: "work".to_string(),
                line: "rename-tab build logs".to_string(),
            },
        )
        .await
        .expect("rename-tab command");
        assert_eq!(
            outcome.value,
            ControlValue::Text("renamed tab 1 to 'build logs'\n".to_string())
        );
        {
            let manager = core.manager().lock().await;
            let session = manager.session("work").expect("work");
            assert_eq!(session.tabs()[0].title(), "build logs");
        }

        call(
            &core,
            ControlAction::Command {
                session: "work".to_string(),
                line: "new-tab".to_string(),
            },
        )
        .await
        .expect("new-tab command");
        call(
            &core,
            ControlAction::Command {
                session: "work".to_string(),
                line: "rename-tab 2 tests".to_string(),
            },
        )
        .await
        .expect("rename-tab index");
        {
            let manager = core.manager().lock().await;
            let session = manager.session("work").expect("work");
            assert_eq!(session.tabs()[1].title(), "tests");
        }

        call(
            &core,
            ControlAction::TabRename {
                session: "work".to_string(),
                index: Some(1),
                title: "first".to_string(),
            },
        )
        .await
        .expect("tab rename control");
        {
            let manager = core.manager().lock().await;
            assert_eq!(manager.session("work").unwrap().tabs()[0].title(), "first");
        }

        let outcome = call(
            &core,
            ControlAction::Command {
                session: "work".to_string(),
                line: "rename-session renamed".to_string(),
            },
        )
        .await
        .expect("rename-session command");
        assert_eq!(
            outcome.renamed_session,
            Some(("work".to_string(), "renamed".to_string()))
        );
        {
            let manager = core.manager().lock().await;
            assert!(manager.session("work").is_none());
            let session = manager.session("renamed").expect("renamed");
            assert_eq!(session.tabs()[0].title(), "first");
            assert_eq!(session.tabs()[1].title(), "tests");
        }

        let error = call(
            &core,
            ControlAction::Command {
                session: "renamed".to_string(),
                line: "not-a-command".to_string(),
            },
        )
        .await
        .expect_err("unknown command");
        assert!(error.message().contains("unknown command"), "{error}");
        call(
            &core,
            ControlAction::SessionKill {
                name: "renamed".to_string(),
            },
        )
        .await
        .expect("kill renamed");
    }
}
