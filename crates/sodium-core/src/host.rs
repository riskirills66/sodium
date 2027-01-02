//! Session host process and public daemon proxy.
//!
//! `sodiumd` is a replaceable frontend bound to the public endpoint. Sessions live in a separate
//! `sodium-host` process that survives frontend restarts/upgrades; killing or replacing the
//! frontend leaves running panes untouched.

use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use tokio::io::AsyncReadExt;
use tokio::process::{Child, Command};
use tokio::task::JoinSet;
use tokio::time::Instant;

use crate::transport::{self, Listener, Stream};

/// Hidden argument that runs `sodiumd` as the session-owning host process.
pub const HOST_FLAG: &str = "--host";
/// Marks a frontend spawned by a client so it exits after its last client disconnects.
pub const AUTOSTART_ENV: &str = "SODIUM_DAEMON_AUTOSTART";

const HOST_START_TIMEOUT: Duration = Duration::from_secs(5);
const FRONTEND_IDLE_EXIT: Duration = Duration::from_secs(2);

/// True when this frontend was auto-started by a client rather than launched manually.
pub fn autostart_requested() -> bool {
    std::env::var_os(AUTOSTART_ENV).is_some()
}

/// Copy the current daemon binary into a content-addressed runtime path so a later installer can
/// replace installed files without touching the running session host. Returns the existing copy
/// when the same build is already staged.
pub fn prepare_host_program(current_exe: &Path) -> io::Result<PathBuf> {
    let hash = executable_hash(current_exe)?;
    let exe_name = if cfg!(windows) {
        "sodium-host.exe"
    } else {
        "sodium-host"
    };
    let root = host_cache_root();
    let dir = root.join(format!("{hash:016x}"));
    let dest = dir.join(exe_name);
    if dest.is_file() {
        return Ok(dest);
    }
    std::fs::create_dir_all(&dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700));
        if let Some(parent) = root.parent() {
            let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
        }
    }
    let temp = dir.join(format!(".{exe_name}.{}.tmp", std::process::id()));
    std::fs::copy(current_exe, &temp)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&temp, std::fs::Permissions::from_mode(0o755));
    }
    match std::fs::rename(&temp, &dest) {
        Ok(()) => Ok(dest),
        Err(_) if dest.is_file() => {
            let _ = std::fs::remove_file(&temp);
            Ok(dest)
        }
        Err(error) => {
            let _ = std::fs::remove_file(&temp);
            Err(error)
        }
    }
}

fn host_cache_root() -> PathBuf {
    #[cfg(unix)]
    {
        if let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR")
            && !dir.is_empty()
        {
            return PathBuf::from(dir).join("sodium").join("hosts");
        }
        PathBuf::from(format!("/tmp/sodium-{}", nix::unistd::geteuid().as_raw())).join("hosts")
    }
    #[cfg(windows)]
    {
        std::env::temp_dir().join("sodium-hosts")
    }
    #[cfg(not(any(unix, windows)))]
    {
        std::env::temp_dir().join("sodium-hosts")
    }
}

fn executable_hash(path: &Path) -> io::Result<u64> {
    let mut file = std::fs::File::open(path)?;
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        for byte in &buffer[..read] {
            hash ^= u64::from(*byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    Ok(hash)
}

fn spawn_host(program: &Path) -> io::Result<Child> {
    let mut command = Command::new(program);
    command
        .arg(HOST_FLAG)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::inherit())
        .kill_on_drop(false);
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(unix)]
    {
        // Detach the session owner from the frontend's controlling terminal/process group so
        // closing a manual `sodiumd` with Ctrl+C leaves the sessions alive.
        // SAFETY: setsid is async-signal-safe and performs no allocation.
        unsafe {
            command.pre_exec(|| nix::unistd::setsid().map(|_| ()).map_err(io::Error::from));
        }
    }
    command.spawn()
}

async fn proxy_connection(public: Stream, host: Stream) {
    let (mut public_read, mut public_write) = tokio::io::split(public);
    let (mut host_read, mut host_write) = tokio::io::split(host);
    let client_to_host = tokio::io::copy(&mut public_read, &mut host_write);
    let host_to_client = tokio::io::copy(&mut host_read, &mut public_write);
    tokio::pin!(client_to_host);
    tokio::pin!(host_to_client);
    // Close both sides when either end finishes; Windows named pipes do not support half-close.
    tokio::select! {
        _ = &mut client_to_host => {}
        _ = &mut host_to_client => {}
    }
}

async fn connect_or_start_host(host_endpoint: &Path, current_exe: &Path) -> io::Result<Stream> {
    if let Ok(stream) = transport::connect(host_endpoint).await {
        return Ok(stream);
    }
    let program = prepare_host_program(current_exe)?;
    let mut child = spawn_host(&program)?;
    let deadline = Instant::now() + HOST_START_TIMEOUT;
    let mut exited: Option<String> = None;
    loop {
        match transport::connect(host_endpoint).await {
            Ok(stream) => return Ok(stream),
            Err(error) => {
                if exited.is_none()
                    && let Some(status) = child.try_wait()?
                {
                    exited = Some(format!("session host exited with {status}"));
                }
                if Instant::now() >= deadline {
                    let _ = child.kill().await;
                    let detail = exited.unwrap_or_else(|| error.to_string());
                    return Err(io::Error::other(format!(
                        "session host did not start: {detail}"
                    )));
                }
            }
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// Proxy accepted public connections to the session host until the host exits or, for an
/// auto-started frontend, until no clients remain.
pub async fn run_proxy(
    listener: Listener,
    host_endpoint: &Path,
    current_exe: &Path,
    exit_when_idle: bool,
) -> io::Result<()> {
    let mut monitor = connect_or_start_host(host_endpoint, current_exe).await?;
    let mut tasks = JoinSet::new();
    let active = Arc::new(AtomicUsize::new(0));
    let mut idle_since = Some(Instant::now());
    let mut tick = tokio::time::interval(Duration::from_millis(250));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    tick.tick().await;
    let mut monitor_buf = [0u8; 64];
    loop {
        tokio::select! {
            accepted = listener.accept() => {
                match accepted {
                    Ok(stream) => {
                        active.fetch_add(1, Ordering::SeqCst);
                        idle_since = None;
                        let endpoint = host_endpoint.to_path_buf();
                        let active = Arc::clone(&active);
                        tasks.spawn(async move {
                            if let Ok(host) = transport::connect(&endpoint).await {
                                proxy_connection(stream, host).await;
                            }
                            active.fetch_sub(1, Ordering::SeqCst);
                        });
                    }
                    Err(_) => tokio::time::sleep(Duration::from_millis(2)).await,
                }
            }
            Some(_) = tasks.join_next(), if !tasks.is_empty() => {
                if active.load(Ordering::SeqCst) == 0 {
                    idle_since = Some(Instant::now());
                }
            }
            _ = monitor.read(&mut monitor_buf) => break,
            _ = tick.tick() => {
                if exit_when_idle
                    && active.load(Ordering::SeqCst) == 0
                    && idle_since.is_some_and(|at| at.elapsed() >= FRONTEND_IDLE_EXIT)
                {
                    break;
                }
            }
        }
    }
    drop(listener);
    drop(monitor);
    let grace = tokio::time::sleep(Duration::from_millis(50));
    tokio::pin!(grace);
    while !tasks.is_empty() {
        tokio::select! {
            _ = &mut grace => break,
            Some(_) = tasks.join_next() => {}
        }
    }
    tasks.abort_all();
    while tasks.join_next().await.is_some() {}
    Ok(())
}
