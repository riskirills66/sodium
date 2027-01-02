//! `sodiumd` daemon binary: public frontend proxy or the session-owning `--host` process.

use std::process::ExitCode;

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let host_mode = args.as_slice() == [sodium_core::host::HOST_FLAG];
    if !host_mode && !args.is_empty() {
        eprintln!("usage error: sodiumd takes no arguments");
        return ExitCode::from(2);
    }
    let config = match sodium_core::config::Config::load() {
        Ok(config) => config,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::from(2);
        }
    };
    if host_mode {
        if let Ok(resolved) = sodium_core::shell::resolve(config.shell.as_deref())
            && let Some(warning) = resolved.warning
        {
            eprintln!("{warning}");
        }
        let endpoint = sodium_core::transport::default_host_endpoint();
        let server = match sodium_core::server::Server::bind(&endpoint, &config) {
            Ok(server) => server,
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::AddrInUse | std::io::ErrorKind::AlreadyExists
                ) =>
            {
                // Another session host already owns the private endpoint.
                return ExitCode::SUCCESS;
            }
            Err(error) => {
                eprintln!("daemon did not start: {error}");
                return ExitCode::from(1);
            }
        };
        server.run().await;
        return ExitCode::SUCCESS;
    }
    let endpoint = sodium_core::transport::default_endpoint();
    let listener = match sodium_core::transport::Listener::bind(&endpoint) {
        Ok(listener) => listener,
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::AddrInUse | std::io::ErrorKind::AlreadyExists
            ) =>
        {
            // Another frontend owns the public endpoint: this starter is a clean loser (R75).
            return ExitCode::SUCCESS;
        }
        Err(error) => {
            eprintln!("daemon did not start: {error}");
            return ExitCode::from(1);
        }
    };
    let current = match std::env::current_exe() {
        Ok(path) => path,
        Err(error) => {
            eprintln!("daemon did not start: {error}");
            return ExitCode::from(1);
        }
    };
    let host_endpoint = sodium_core::transport::default_host_endpoint();
    let result = sodium_core::host::run_proxy(
        listener,
        &host_endpoint,
        &current,
        sodium_core::host::autostart_requested(),
    )
    .await;
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("daemon did not start: {error}");
            ExitCode::from(1)
        }
    }
}
