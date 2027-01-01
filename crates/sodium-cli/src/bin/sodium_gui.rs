//! `sodium-gui` binary: Windows GUI-subsystem entry point so desktop launches open the native
//! window without Windows creating a console first. `sodium --gui` remains available from a
//! terminal.

#![cfg_attr(windows, windows_subsystem = "windows")]

use std::io::Write;
use std::process::ExitCode;

#[tokio::main]
async fn main() -> ExitCode {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|arg| arg == "--tui") {
        let _ = writeln!(
            std::io::stderr(),
            "usage error: --tui is not supported by sodium-gui"
        );
        return ExitCode::from(2);
    }
    if !args.iter().any(|arg| arg == "--gui") {
        args.insert(0, "--gui".to_string());
    }
    let loaded_config = sodium_core::config::Config::load();
    match sodium_cli::run(args, loaded_config).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            // A GUI-subsystem process has no console for stderr unless one was redirected.
            let _ = writeln!(std::io::stderr(), "{}", error.message);
            ExitCode::from(error.code)
        }
    }
}
