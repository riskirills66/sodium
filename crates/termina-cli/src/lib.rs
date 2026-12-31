//! `termina`/`terminad` command line library: argument parsing, config-first startup, transport
//! selection, GUI→TUI fallback and headless control (R1, R2, R14, R48–R63, R70–R77).

pub mod args;
pub mod client;
pub mod output;

use std::fmt;
use std::io::Write;

use termina_core::config::{Config, ConfigError};
use termina_core::transport;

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

/// Choose GUI-then-TUI only when the native backend exists and `--tui` was not requested (R13, R14).
pub fn plan_frontend(force_tui: bool, gui_available: bool) -> FrontendPlan {
    if force_tui || !gui_available {
        FrontendPlan::Tui
    } else {
        FrontendPlan::GuiThenTui
    }
}

/// Execute one CLI invocation after loading config first (R28–R30).
pub async fn run(
    args: Vec<String>,
    loaded_config: Result<Config, ConfigError>,
) -> Result<(), CliError> {
    let config = loaded_config.map_err(CliError::config)?;
    let command = args::parse(&args)?;
    match command {
        CommandLine::Bridge => run_bridge().await,
        CommandLine::Attach {
            session,
            force_tui,
            ssh,
        } => run_attach(&session, force_tui, ssh.as_deref(), &config).await,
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
    ssh: Option<&str>,
    config: &Config,
) -> Result<(), CliError> {
    let plan = plan_frontend(force_tui, termina_gui::available());
    if plan == FrontendPlan::GuiThenTui {
        let stream = client::open_stream(ssh).await?;
        match termina_gui::attach(stream, session, config, ssh.is_some()).await {
            Ok(()) => return Ok(()),
            Err(error) if error.is_unavailable() => {}
            Err(error) => return Err(CliError::target(error.to_string())),
        }
    }
    let stream = client::open_stream(ssh).await?;
    termina_tui::attach(stream, session, config)
        .await
        .map_err(|error| CliError::target(error.to_string()))
}

async fn run_control(
    action: termina_proto::ControlAction,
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
    fn gui_then_tui_fallback_plan() {
        assert_eq!(plan_frontend(true, true), FrontendPlan::Tui);
        assert_eq!(plan_frontend(false, false), FrontendPlan::Tui);
        assert_eq!(plan_frontend(false, true), FrontendPlan::GuiThenTui);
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
