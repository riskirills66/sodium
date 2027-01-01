//! `sodium`/`sodiumd` command line library: argument parsing, config-first startup, transport
//! selection, GUI→TUI fallback and headless control (R1, R2, R14, R48–R63, R70–R77).

pub mod args;
pub mod client;
pub mod output;

use std::fmt;
use std::io::{IsTerminal, Write};

use sodium_core::config::{Config, ConfigError};
use sodium_core::transport;
use sodium_gui::{ConnectionSpec, SwitchOutcome};

pub use args::CommandLine;

/// A CLI failure with its process exit code (`0` success, `1` target/runtime, `2` usage/config).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliError {
    pub code: u8,
    pub message: String,
}

impl CliError {
    pub fn usage(detail: &str) -> Self {
        Self {
            code: 2,
            message: format!("usage error: {detail}"),
        }
    }

    pub fn invalid(message: impl Into<String>) -> Self {
        Self {
            code: 2,
            message: message.into(),
        }
    }

    pub fn config(error: ConfigError) -> Self {
        Self {
            code: 2,
            message: error.to_string(),
        }
    }

    pub fn target(message: impl Into<String>) -> Self {
        Self {
            code: 1,
            message: message.into(),
        }
    }
}

impl fmt::Display for CliError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for CliError {}

/// Which client frontend an attach attempts first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrontendPlan {
    Tui,
    GuiThenTui,
}

/// Choose the client mode from explicit flags, native backend availability and whether the
/// process was launched inside an existing terminal window.
pub fn plan_frontend(
    force_tui: bool,
    force_gui: bool,
    gui_available: bool,
    existing_terminal: bool,
) -> FrontendPlan {
    if force_tui || !gui_available {
        FrontendPlan::Tui
    } else if force_gui || !existing_terminal {
        FrontendPlan::GuiThenTui
    } else {
        FrontendPlan::Tui
    }
}

/// True when stdio is attached to a terminal the user was already working in (not a fresh
/// console created for a double-clicked binary).
pub fn launched_from_terminal() -> bool {
    if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
        return false;
    }
    #[cfg(windows)]
    {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetConsoleProcessList(process_list: *mut u32, process_count: u32) -> u32;
        }
        let mut processes = [0u32; 2];
        // SAFETY: processes is a valid buffer of two entries.
        let count =
            unsafe { GetConsoleProcessList(processes.as_mut_ptr(), processes.len() as u32) };
        count > 1
    }
    #[cfg(not(windows))]
    {
        true
    }
}

fn sodium_host_session(get: impl Fn(&str) -> Option<String>) -> Option<String> {
    get("SODIUM")?;
    get("SODIUM_SESSION").filter(|session| !session.is_empty())
}

fn print_help(topic: args::HelpTopic) -> Result<(), CliError> {
    let mut stdout = std::io::stdout();
    stdout
        .write_all(topic.text().as_bytes())
        .and_then(|_| stdout.flush())
        .map_err(|error| CliError::target(error.to_string()))
}

/// Execute one CLI invocation; config is loaded before parsing except for explicit help.
pub async fn run(
    args: Vec<String>,
    loaded_config: Result<Config, ConfigError>,
) -> Result<(), CliError> {
    if args::wants_help(&args) {
        let command = args::parse(&args)?;
        if let CommandLine::Help(topic) = command {
            return print_help(topic);
        }
    }
    let config = loaded_config.map_err(CliError::config)?;
    let command = args::parse(&args)?;
    match command {
        CommandLine::Help(topic) => print_help(topic),
        CommandLine::Bridge => run_bridge().await,
        CommandLine::Attach {
            session,
            force_tui,
            force_gui,
            ssh,
        } => run_attach(&session, force_tui, force_gui, ssh.as_deref(), &config).await,
        CommandLine::Control { action, ssh } => run_control(action, ssh.as_deref()).await,
    }
}

async fn run_bridge() -> Result<(), CliError> {
    let endpoint = transport::default_endpoint();
    client::ensure_local_daemon(&endpoint).await?;
    transport::bridge_stdio(&endpoint)
        .await
        .map_err(|error| CliError::target(format!("connection lost: {error}")))
}

async fn run_attach(
    session: &str,
    force_tui: bool,
    force_gui: bool,
    ssh: Option<&str>,
    config: &Config,
) -> Result<(), CliError> {
    if !force_tui
        && !force_gui
        && let Some(host_session) = sodium_host_session(|key| std::env::var(key).ok())
    {
        let target = ConnectionSpec {
            session: session.to_string(),
            ssh: ssh.map(str::to_owned),
        };
        match sodium_gui::request_switch(&host_session, &target).await {
            SwitchOutcome::Accepted => return Ok(()),
            SwitchOutcome::Rejected(message) => return Err(CliError::target(message)),
            SwitchOutcome::Unavailable => {}
        }
    }
    let plan = plan_frontend(
        force_tui,
        force_gui,
        sodium_gui::available(),
        launched_from_terminal(),
    );
    if plan == FrontendPlan::GuiThenTui {
        let stream = client::open_stream(ssh).await?;
        match sodium_gui::attach(stream, session, config, ssh).await {
            Ok(()) => return Ok(()),
            Err(error) if error.is_unavailable() => {}
            Err(error) => return Err(CliError::target(error.to_string())),
        }
    }
    let stream = client::open_stream(ssh).await?;
    sodium_tui::attach(stream, session, config)
        .await
        .map_err(|error| CliError::target(error.to_string()))
}

async fn run_control(
    action: sodium_proto::ControlAction,
    ssh: Option<&str>,
) -> Result<(), CliError> {
    let mut stream = client::open_stream(ssh).await?;
    let value = client::execute_control(&mut stream, action).await?;
    let output = output::format_control_value(&value)?;
    let mut stdout = std::io::stdout();
    stdout
        .write_all(output.as_bytes())
        .and_then(|_| stdout.flush())
        .map_err(|error| CliError::target(error.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frontend_plan_selects_tui_in_existing_terminals_and_gui_without_one() {
        assert_eq!(plan_frontend(true, false, true, true), FrontendPlan::Tui);
        assert_eq!(plan_frontend(false, false, false, true), FrontendPlan::Tui);
        assert_eq!(
            plan_frontend(false, true, true, true),
            FrontendPlan::GuiThenTui
        );
        assert_eq!(plan_frontend(false, false, true, true), FrontendPlan::Tui);
        assert_eq!(
            plan_frontend(false, false, true, false),
            FrontendPlan::GuiThenTui
        );
    }

    #[test]
    fn detects_sodium_host_session_markers() {
        let get = |key: &str| match key {
            "SODIUM" => Some("1".to_string()),
            "SODIUM_SESSION" => Some("work".to_string()),
            _ => None,
        };
        assert_eq!(sodium_host_session(get), Some("work".to_string()));
        assert_eq!(sodium_host_session(|_| None), None);
        assert_eq!(
            sodium_host_session(|key| (key == "SODIUM").then(|| "1".to_string())),
            None
        );
    }

    #[tokio::test]
    async fn invalid_config_exits_before_parse_or_spawn() {
        let bad = Config::parse("unknown_key = true");
        assert!(bad.is_err());
        let error = run(vec!["session".to_string(), "list".to_string()], bad)
            .await
            .expect_err("config error");
        assert_eq!(error.code, 2);
        assert!(
            error.message.starts_with("config error:"),
            "{}",
            error.message
        );
    }

    #[tokio::test]
    async fn help_does_not_require_daemon_or_valid_config() {
        for args in [
            vec!["--help".to_string()],
            vec!["-h".to_string()],
            vec!["pane".to_string(), "--help".to_string()],
            vec![
                "session".to_string(),
                "new".to_string(),
                "--help".to_string(),
            ],
        ] {
            let bad = Config::parse("unknown_key = true");
            run(args, bad).await.expect("help must succeed");
        }
    }

    #[tokio::test]
    async fn usage_errors_exit_two() {
        let error = run(vec!["session".to_string()], Ok(Config::default()))
            .await
            .expect_err("usage error");
        assert_eq!(error.code, 2);
        assert!(
            error.message.starts_with("usage error:"),
            "{}",
            error.message
        );
    }
}
