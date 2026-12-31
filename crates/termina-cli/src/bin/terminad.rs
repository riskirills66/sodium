//! `terminad` daemon binary: loads config, binds the local endpoint and serves sessions.

use std::process::ExitCode;

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if !args.is_empty() {
        eprintln!("usage error: terminad takes no arguments");
        return ExitCode::from(2);
    }
    let config = match termina_core::config::Config::load() {
        Ok(config) => config,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::from(2);
        }
    };
    if let Ok(resolved) = termina_core::shell::resolve(config.shell.as_deref())
        && let Some(warning) = resolved.warning
    {
        eprintln!("{warning}");
    }
    let endpoint = termina_core::transport::default_endpoint();
    let server = match termina_core::server::Server::bind(&endpoint, &config) {
        Ok(server) => server,
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::AddrInUse | std::io::ErrorKind::AlreadyExists
            ) =>
        {
            // Another daemon owns the endpoint: this starter is a clean loser (R75).
            return ExitCode::SUCCESS;
        }
        Err(error) => {
            eprintln!("daemon did not start: {error}");
            return ExitCode::from(1);
        }
    };
    server.run().await;
    ExitCode::SUCCESS
}
