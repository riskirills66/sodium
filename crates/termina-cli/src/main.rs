//! `termina` binary: attach, headless control and the hidden SSH bridge.

use std::process::ExitCode;

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let loaded_config = termina_core::config::Config::load();
    match termina_cli::run(args, loaded_config).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{}", error.message);
            ExitCode::from(error.code)
        }
    }
}
