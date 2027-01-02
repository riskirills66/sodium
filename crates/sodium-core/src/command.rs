//! Tmux-like command prompt / headless command dispatch.

use sodium_proto::{PaneResizeDirection, PaneSwapDirection};

use crate::session::{CloseOutcome, FocusDirection, Session, SessionError, SessionManager};

/// Result of one command line executed against the focused session/tab.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CommandReply {
    pub message: String,
    pub renamed_session: Option<(String, String)>,
    pub ended_session: Option<String>,
    pub detach: bool,
    pub reload_config: bool,
    /// Tab the requesting viewer should switch to, 1-based.
    pub selected_tab: Option<u16>,
    /// `(removed_zero_based_tab, remaining_tab_count)` after a tab was closed.
    pub closed_tab: Option<(usize, usize)>,
}

impl CommandReply {
    fn message(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            ..Self::default()
        }
    }
}

/// Parse a command line into whitespace-separated tokens, honoring single/double quotes and `\\`.
pub fn split_args(input: &str) -> Result<Vec<String>, String> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut chars = input.chars().peekable();
    let mut quote: Option<char> = None;
    let mut started = false;
    while let Some(ch) = chars.next() {
        match quote {
            Some(q) => {
                if ch == q {
                    quote = None;
                } else if ch == '\\' && q == '"' {
                    if let Some(next) = chars.next() {
                        current.push(next);
                    }
                } else {
                    current.push(ch);
                }
            }
            None => {
                if ch.is_whitespace() {
                    if started {
                        args.push(std::mem::take(&mut current));
                        started = false;
                    }
                } else if ch == '"' || ch == '\'' {
                    quote = Some(ch);
                    started = true;
                } else if ch == '\\' {
                    if let Some(next) = chars.next() {
                        current.push(next);
                        started = true;
                    }
                } else {
                    current.push(ch);
                    started = true;
                }
            }
        }
    }
    if quote.is_some() {
        return Err("unterminated quote".to_string());
    }
    if started {
        args.push(current);
    }
    Ok(args)
}

fn split_command(line: &str) -> Option<(&str, &str)> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return None;
    }
    match trimmed.find(char::is_whitespace) {
        Some(index) => Some((&trimmed[..index], trimmed[index..].trim())),
        None => Some((trimmed, "")),
    }
}

fn map_error(error: SessionError) -> String {
    error.to_string()
}

/// Execute one command line against `session` (the attached/current session name).
pub fn dispatch(
    manager: &mut SessionManager,
    session: &str,
    line: &str,
) -> Result<CommandReply, String> {
    dispatch_inner(manager, session, line, None)
}

/// Execute one command line for an attached viewer on its active zero-based tab.
pub fn dispatch_for_viewer(
    manager: &mut SessionManager,
    session: &str,
    line: &str,
    viewer_tab: usize,
) -> Result<CommandReply, String> {
    dispatch_inner(manager, session, line, Some(viewer_tab))
}

fn resolved_tab(
    manager: &SessionManager,
    session: &str,
    viewer_tab: Option<usize>,
) -> Result<usize, String> {
    let session = manager
        .session(session)
        .ok_or_else(|| SessionError::NotFound(session.to_string()))
        .map_err(map_error)?;
    Ok(match viewer_tab {
        Some(tab) => tab.min(session.tab_count().saturating_sub(1)),
        None => session.active_tab_index(),
    })
}

fn in_tab<T>(
    manager: &mut SessionManager,
    session: &str,
    tab: usize,
    f: impl FnOnce(&mut Session) -> Result<T, SessionError>,
) -> Result<T, String> {
    let session = manager
        .session_mut(session)
        .ok_or_else(|| SessionError::NotFound(session.to_string()))
        .map_err(map_error)?;
    session.with_tab(tab, f).map_err(map_error)
}

fn dispatch_inner(
    manager: &mut SessionManager,
    session: &str,
    line: &str,
    viewer_tab: Option<usize>,
) -> Result<CommandReply, String> {
    let Some((name, rest)) = split_command(line) else {
        return Err("empty command".to_string());
    };
    let args = split_args(rest)?;
    match name {
        "rename-session" => {
            if args.len() != 1 {
                return Err("usage: rename-session <name>".to_string());
            }
            let new_name = &args[0];
            manager
                .rename_session(session, new_name)
                .map_err(map_error)?;
            Ok(CommandReply {
                message: format!("renamed session '{session}' to '{new_name}'"),
                renamed_session: Some((session.to_string(), new_name.clone())),
                ..CommandReply::default()
            })
        }
        "rename-tab" | "rename-window" => {
            let title = rest.trim();
            if title.is_empty() {
                return Err("usage: rename-tab [index] <title>".to_string());
            }
            let (index, title) = parse_tab_title_args(title)?;
            let tab = resolved_tab(manager, session, viewer_tab)?;
            let index = match (index, viewer_tab) {
                (Some(index), _) => Some(index),
                (None, Some(_)) => Some((tab + 1) as u16),
                (None, None) => None,
            };
            let tab = manager
                .rename_tab(session, index, &title)
                .map_err(map_error)?;
            Ok(CommandReply::message(format!(
                "renamed tab {tab} to '{title}'"
            )))
        }
        "new-tab" | "new-window" => {
            if !args.is_empty() {
                return Err(format!("usage: {name}"));
            }
            let info = manager.new_tab(session).map_err(map_error)?;
            let mut reply = CommandReply::message(format!(
                "created tab {} (pane {})",
                info.tab_index, info.pane_id
            ));
            if viewer_tab.is_some() {
                reply.selected_tab = Some(info.tab_index);
            }
            Ok(reply)
        }
        "new-pane" | "split-window" => {
            if !args.is_empty() {
                return Err(format!("usage: {name}"));
            }
            let tab = resolved_tab(manager, session, viewer_tab)?;
            let pane = in_tab(manager, session, tab, |session| session.new_pane())?;
            Ok(CommandReply::message(format!("created pane {pane}")))
        }
        "new-floating-pane" => {
            if !args.is_empty() {
                return Err(format!("usage: {name}"));
            }
            let tab = resolved_tab(manager, session, viewer_tab)?;
            let pane = in_tab(manager, session, tab, |session| session.new_floating_pane())?;
            Ok(CommandReply::message(format!(
                "created floating pane {pane}"
            )))
        }
        "zoom-pane" => {
            if !args.is_empty() {
                return Err(format!("usage: {name}"));
            }
            let tab = resolved_tab(manager, session, viewer_tab)?;
            toggle_zoom_reply(manager, session, tab)
        }
        "resize-pane" => {
            if args.len() == 1 && args[0] == "-Z" {
                let tab = resolved_tab(manager, session, viewer_tab)?;
                return toggle_zoom_reply(manager, session, tab);
            }
            let (direction, cells) = parse_resize_pane_args(&args)?;
            let tab = resolved_tab(manager, session, viewer_tab)?;
            let (pane, changed) = in_tab(manager, session, tab, |session| {
                let pane = session.active_pane_id();
                let changed = session.resize_pane(None, direction, cells)?;
                Ok((pane, changed))
            })?;
            Ok(CommandReply::message(if changed {
                format!("resized pane {pane}")
            } else {
                "no border to resize".to_string()
            }))
        }
        "swap-pane" => {
            if args.len() != 1 {
                return Err("usage: swap-pane -U|-D".to_string());
            }
            let direction = match args[0].as_str() {
                "-U" => PaneSwapDirection::Up,
                "-D" => PaneSwapDirection::Down,
                _ => return Err("usage: swap-pane -U|-D".to_string()),
            };
            let tab = resolved_tab(manager, session, viewer_tab)?;
            let (pane, changed) = in_tab(manager, session, tab, |session| {
                let pane = session.active_pane_id();
                let changed = session.swap_pane(None, direction)?;
                Ok((pane, changed))
            })?;
            Ok(CommandReply::message(if changed {
                format!("swapped pane {pane}")
            } else {
                "no other pane to swap".to_string()
            }))
        }
        "close-tab" | "kill-tab" => {
            if !args.is_empty() {
                return Err(format!("usage: {name}"));
            }
            let tab = resolved_tab(manager, session, viewer_tab)?;
            let index = (tab + 1) as u16;
            let outcome = manager.close_tab(session, index).map_err(map_error)?;
            let ended = (outcome == CloseOutcome::SessionEnded).then(|| session.to_string());
            let closed_tab = (outcome == CloseOutcome::TabClosed).then(|| {
                let count = manager.session(session).map_or(0, |s| s.tab_count());
                (tab, count)
            });
            Ok(CommandReply {
                message: format!("closed tab {index}"),
                ended_session: ended,
                closed_tab,
                ..CommandReply::default()
            })
        }
        "close-pane" | "kill-pane" => {
            if !args.is_empty() {
                return Err(format!("usage: {name}"));
            }
            let tab = resolved_tab(manager, session, viewer_tab)?;
            let pane = in_tab(
                manager,
                session,
                tab,
                |session| Ok(session.active_pane_id()),
            )?;
            let outcome = manager.close_pane(session, pane).map_err(map_error)?;
            let ended = (outcome == CloseOutcome::SessionEnded).then(|| session.to_string());
            let closed_tab = (outcome == CloseOutcome::TabClosed).then(|| {
                let count = manager.session(session).map_or(0, |s| s.tab_count());
                (tab, count)
            });
            Ok(CommandReply {
                message: format!("closed pane {pane}"),
                ended_session: ended,
                closed_tab,
                ..CommandReply::default()
            })
        }
        "select-tab" | "select-window" => {
            if args.len() != 1 {
                return Err(format!("usage: {name} <index>"));
            }
            let index = args[0]
                .parse::<u16>()
                .map_err(|_| format!("invalid tab index '{}'", args[0]))?;
            if viewer_tab.is_some() {
                let session = manager
                    .session_mut(session)
                    .ok_or_else(|| SessionError::NotFound(session.to_string()))
                    .map_err(map_error)?;
                session.activate_viewer_tab(index).map_err(map_error)?;
                Ok(CommandReply {
                    message: format!("selected tab {index}"),
                    selected_tab: Some(index),
                    ..CommandReply::default()
                })
            } else {
                manager.select_tab(session, index).map_err(map_error)?;
                Ok(CommandReply::message(format!("selected tab {index}")))
            }
        }
        "next-tab" | "prev-tab" => {
            if !args.is_empty() {
                return Err(format!("usage: {name}"));
            }
            let tab = resolved_tab(manager, session, viewer_tab)?;
            let count = manager
                .session(session)
                .ok_or_else(|| SessionError::NotFound(session.to_string()))
                .map_err(map_error)?
                .tab_count() as u16;
            let active = tab as u16 + 1;
            let target = if name == "next-tab" {
                if active >= count { 1 } else { active + 1 }
            } else if active <= 1 {
                count
            } else {
                active - 1
            };
            if viewer_tab.is_some() {
                let session = manager
                    .session_mut(session)
                    .ok_or_else(|| SessionError::NotFound(session.to_string()))
                    .map_err(map_error)?;
                session.activate_viewer_tab(target).map_err(map_error)?;
                Ok(CommandReply {
                    message: format!("selected tab {target}"),
                    selected_tab: Some(target),
                    ..CommandReply::default()
                })
            } else {
                manager.select_tab(session, target).map_err(map_error)?;
                Ok(CommandReply::message(format!("selected tab {target}")))
            }
        }
        "next-pane" => {
            if !args.is_empty() {
                return Err("usage: next-pane".to_string());
            }
            let tab = resolved_tab(manager, session, viewer_tab)?;
            let pane = in_tab(manager, session, tab, |session| session.next_pane())?;
            Ok(CommandReply::message(format!("focused pane {pane}")))
        }
        "select-pane" => {
            if args.len() != 1 {
                return Err("usage: select-pane <pane-id>".to_string());
            }
            let pane = args[0]
                .parse::<u32>()
                .map_err(|_| format!("invalid pane id '{}'", args[0]))?;
            let (tab, pane) = manager.select_pane(session, pane).map_err(map_error)?;
            let mut reply = CommandReply::message(format!("selected pane {pane}"));
            if viewer_tab.is_some() {
                reply.selected_tab = Some(tab);
            }
            Ok(reply)
        }
        "focus-left" | "focus-right" | "focus-up" | "focus-down" => {
            if !args.is_empty() {
                return Err(format!("usage: {name}"));
            }
            let direction = match name {
                "focus-left" => FocusDirection::Left,
                "focus-right" => FocusDirection::Right,
                "focus-up" => FocusDirection::Up,
                _ => FocusDirection::Down,
            };
            let tab = resolved_tab(manager, session, viewer_tab)?;
            let moved = in_tab(manager, session, tab, |session| {
                Ok(session.focus_pane_direction(direction))
            })?;
            Ok(CommandReply::message(match moved {
                Some(pane) => format!("focused pane {pane}"),
                None => "no pane in that direction".to_string(),
            }))
        }
        "detach" | "detach-client" => {
            if !args.is_empty() {
                return Err(format!("usage: {name}"));
            }
            Ok(CommandReply {
                message: "detached".to_string(),
                detach: true,
                ..CommandReply::default()
            })
        }
        "reload-config" | "reload" | "source-file" => {
            if !args.is_empty() {
                return Err(format!("usage: {name}"));
            }
            if manager.session(session).is_none() {
                return Err(SessionError::NotFound(session.to_string()).to_string());
            }
            Ok(CommandReply {
                message: "reloaded configuration".to_string(),
                reload_config: true,
                ..CommandReply::default()
            })
        }
        _ => {
            let engine = manager.status_engine().clone();
            if !engine.lua_has_command(name) {
                return Err(format!("unknown command '{name}'"));
            }
            let tab = resolved_tab(manager, session, viewer_tab)?;
            let ctx = manager
                .session(session)
                .ok_or_else(|| SessionError::NotFound(session.to_string()))
                .map_err(map_error)
                .map(|session| session.status_context_for(tab))?;
            let output = engine.lua_command(name, &args, &ctx)?.unwrap_or_default();
            Ok(CommandReply::message(output))
        }
    }
}

fn toggle_zoom_reply(
    manager: &mut SessionManager,
    session: &str,
    tab: usize,
) -> Result<CommandReply, String> {
    let pane = in_tab(
        manager,
        session,
        tab,
        |session| Ok(session.active_pane_id()),
    )?;
    let zoomed = in_tab(manager, session, tab, |session| session.toggle_zoom(None))?;
    Ok(CommandReply::message(if zoomed {
        format!("zoomed pane {pane}")
    } else {
        format!("unzoomed pane {pane}")
    }))
}

fn parse_resize_pane_args(args: &[String]) -> Result<(PaneResizeDirection, u16), String> {
    const USAGE: &str = "usage: resize-pane -L|-R|-U|-D [cells]";
    let Some(flag) = args.first() else {
        return Err(USAGE.to_string());
    };
    let direction = match flag.as_str() {
        "-L" => PaneResizeDirection::Left,
        "-R" => PaneResizeDirection::Right,
        "-U" => PaneResizeDirection::Up,
        "-D" => PaneResizeDirection::Down,
        _ => return Err(USAGE.to_string()),
    };
    if args.len() > 2 {
        return Err(USAGE.to_string());
    }
    let cells = match args.get(1) {
        Some(value) => value
            .parse::<u16>()
            .ok()
            .filter(|cells| (1..=1000).contains(cells))
            .ok_or_else(|| "resize cells must be between 1 and 1000".to_string())?,
        None => 1,
    };
    Ok((direction, cells))
}

fn parse_tab_title_args(input: &str) -> Result<(Option<u16>, String), String> {
    if let Some((first, rest)) = split_command(input)
        && let Ok(index) = first.parse::<u16>()
        && !rest.is_empty()
    {
        if index == 0 {
            return Err("tab index must be at least 1".to_string());
        }
        return Ok((Some(index), rest.to_string()));
    }
    Ok((None, input.trim().to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_quoted_arguments_and_errors_on_unterminated_quote() {
        assert_eq!(
            split_args(r#"one "two three" 'four' five\ six"#).unwrap(),
            vec!["one", "two three", "four", "five six"]
        );
        assert!(split_args("\"open").unwrap_err().contains("unterminated"));
        assert!(split_args("   ").unwrap().is_empty());
    }

    #[test]
    fn parses_optional_tab_index_for_titles() {
        assert_eq!(
            parse_tab_title_args("2 build logs").unwrap(),
            (Some(2), "build logs".to_string())
        );
        assert_eq!(
            parse_tab_title_args("build logs").unwrap(),
            (None, "build logs".to_string())
        );
        assert_eq!(
            parse_tab_title_args("2027 release").unwrap(),
            (Some(2027), "release".to_string())
        );
        assert!(parse_tab_title_args("0 nope").is_err());
    }

    #[tokio::test]
    async fn focus_direction_commands_move_between_panes() {
        let mut manager = SessionManager::new(None);
        manager.attach("dirs", 60, 20).expect("attach");
        let first = manager.session("dirs").unwrap().active_pane_id();
        dispatch(&mut manager, "dirs", "new-pane").expect("new pane");
        let second = manager.session("dirs").unwrap().active_pane_id();
        assert_ne!(first, second);
        let reply = dispatch(&mut manager, "dirs", "focus-left").expect("focus left");
        assert_eq!(reply.message, format!("focused pane {first}"));
        assert_eq!(manager.session("dirs").unwrap().active_pane_id(), first);
        let reply = dispatch(&mut manager, "dirs", "focus-right").expect("focus right");
        assert_eq!(reply.message, format!("focused pane {second}"));
        assert_eq!(manager.session("dirs").unwrap().active_pane_id(), second);
        let reply = dispatch(&mut manager, "dirs", "focus-down").expect("focus down edge");
        assert_eq!(reply.message, "no pane in that direction");
        assert!(dispatch(&mut manager, "dirs", "focus-left now").is_err());
        manager.close_session("dirs").expect("close");
    }

    #[tokio::test]
    async fn resize_and_swap_commands_update_layout() {
        let mut manager = SessionManager::new(None);
        manager.attach("work", 60, 20).expect("attach");
        let first = manager.session("work").unwrap().active_pane_id();
        let second = manager.new_pane("work").expect("split");
        {
            let session = manager.session_mut("work").unwrap();
            assert_eq!(session.pane(first).unwrap().pty().size().unwrap(), (29, 19));
            assert_eq!(
                session.pane(second).unwrap().pty().size().unwrap(),
                (30, 19)
            );
        }
        let reply = dispatch(&mut manager, "work", "resize-pane -L 5").expect("resize");
        assert_eq!(reply.message, format!("resized pane {second}"));
        {
            let session = manager.session_mut("work").unwrap();
            assert_eq!(session.pane(first).unwrap().pty().size().unwrap(), (24, 19));
            assert_eq!(
                session.pane(second).unwrap().pty().size().unwrap(),
                (35, 19)
            );
        }
        let reply = dispatch(&mut manager, "work", "resize-pane -R 5").expect("shrink");
        assert_eq!(reply.message, format!("resized pane {second}"));
        {
            let session = manager.session_mut("work").unwrap();
            assert_eq!(session.pane(first).unwrap().pty().size().unwrap(), (29, 19));
            assert_eq!(
                session.pane(second).unwrap().pty().size().unwrap(),
                (30, 19)
            );
        }
        let reply = dispatch(&mut manager, "work", "resize-pane -L 5").expect("grow");
        assert_eq!(reply.message, format!("resized pane {second}"));
        {
            let session = manager.session_mut("work").unwrap();
            assert_eq!(session.pane(first).unwrap().pty().size().unwrap(), (24, 19));
            assert_eq!(
                session.pane(second).unwrap().pty().size().unwrap(),
                (35, 19)
            );
        }
        let reply = dispatch(&mut manager, "work", "swap-pane -U").expect("swap");
        assert_eq!(reply.message, format!("swapped pane {second}"));
        let session = manager.session_mut("work").unwrap();
        assert_eq!(
            session.tab(0).unwrap().layout().leaves(),
            vec![second, first]
        );
        assert_eq!(
            session.pane(second).unwrap().pty().size().unwrap(),
            (24, 19)
        );
        assert_eq!(session.pane(first).unwrap().pty().size().unwrap(), (35, 19));
        let reply = dispatch(&mut manager, "work", "swap-pane -D").expect("swap back");
        assert_eq!(reply.message, format!("swapped pane {second}"));
        assert!(dispatch(&mut manager, "work", "resize-pane -X").is_err());
        assert!(dispatch(&mut manager, "work", "resize-pane -L 0").is_err());
        assert!(dispatch(&mut manager, "work", "resize-pane -L 5 extra").is_err());
        assert!(dispatch(&mut manager, "work", "swap-pane").is_err());
        assert!(dispatch(&mut manager, "work", "swap-pane -L").is_err());
        assert!(dispatch(&mut manager, "work", "resize-pane -Z").is_ok());
        assert!(dispatch(&mut manager, "work", "resize-pane -Z").is_ok());
        manager.close_session("work").expect("close");

        manager.attach("solo", 60, 20).expect("attach solo");
        let reply = dispatch(&mut manager, "solo", "resize-pane -L").expect("single pane resize");
        assert_eq!(reply.message, "no border to resize");
        let reply = dispatch(&mut manager, "solo", "swap-pane -U").expect("single pane swap");
        assert_eq!(reply.message, "no other pane to swap");
        manager.close_session("solo").expect("close");
    }

    #[tokio::test]
    async fn zoom_and_floating_commands_update_pane_state() {
        let mut manager = SessionManager::new(None);
        manager.attach("work", 80, 24).expect("attach");
        let first = manager.session("work").unwrap().active_pane_id();
        let reply = dispatch(&mut manager, "work", "new-floating-pane").expect("floating");
        let floating = manager.session("work").unwrap().active_pane_id();
        assert_ne!(floating, first);
        assert_eq!(reply.message, format!("created floating pane {floating}"));
        assert_eq!(manager.session("work").unwrap().total_panes(), 2);
        let reply = dispatch(&mut manager, "work", "zoom-pane").expect("zoom");
        assert_eq!(reply.message, format!("zoomed pane {floating}"));
        let reply = dispatch(&mut manager, "work", "zoom-pane").expect("unzoom");
        assert_eq!(reply.message, format!("unzoomed pane {floating}"));
        assert!(dispatch(&mut manager, "work", "zoom-pane now").is_err());
        assert!(dispatch(&mut manager, "work", "new-floating-pane now").is_err());
        manager.close_session("work").expect("close");
    }

    #[test]
    fn reload_config_command_requires_existing_session_and_no_arguments() {
        let mut manager = SessionManager::new(None);
        let error = dispatch(&mut manager, "missing", "reload-config")
            .expect_err("missing session must fail");
        assert!(error.contains("not found"), "{error}");
        let error = dispatch(&mut manager, "missing", "reload now")
            .expect_err("arguments must be rejected");
        assert!(error.contains("usage:"), "{error}");
    }
}
