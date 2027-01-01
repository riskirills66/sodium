//! `sodium` binary: attach, headless control and the hidden SSH bridge.

use std::process::ExitCode;

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let loaded_config = sodium_core::config::Config::load();
    match sodium_cli::run(args, loaded_config).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{}", error.message);
            ExitCode::from(error.code)
        }
    }
}
