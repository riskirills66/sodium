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
    if !dest.is_file() {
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
            Ok(()) => {}
            Err(_) if dest.is_file() => {
                let _ = std::fs::remove_file(&temp);
            }
            Err(error) => {
                let _ = std::fs::remove_file(&temp);
                return Err(error);
            }
        }
    }
    stage_conpty(current_exe, &dir)?;
    Ok(dest)
}

#[cfg(windows)]
fn stage_conpty(current_exe: &Path, dir: &Path) -> io::Result<()> {
    // portable-pty loads conpty.dll from the host executable's directory; copy the bundled
    // APC-capable ConPTY pair beside the staged host so Kitty graphics reach the terminal engine.
    let Some(source_dir) = current_exe.parent() else {
        return Ok(());
    };
    for name in ["conpty.dll", "OpenConsole.exe"] {
        let source = source_dir.join(name);
        let target = dir.join(name);
        let Ok(bytes) = std::fs::read(&source) else {
            continue;
        };
        // Identical staged files are left alone so a live host's loaded pair stays untouched.
        if std::fs::read(&target).is_ok_and(|staged| staged == bytes) {
            continue;
        }
        let temp = dir.join(format!(".{name}.{}.tmp", std::process::id()));
        std::fs::write(&temp, &bytes)?;
        if let Err(error) = std::fs::rename(&temp, &target) {
            let _ = std::fs::remove_file(&temp);
            if !target.is_file() {
                return Err(error);
            }
        }
    }
    Ok(())
}

#[cfg(not(windows))]
fn stage_conpty(_current_exe: &Path, _dir: &Path) -> io::Result<()> {
    Ok(())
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

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    fn unique_temp_dir(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir().join(format!("sodium-host-{tag}-{}-{nanos}", std::process::id()))
    }

    #[test]
    fn stages_conpty_pair_beside_the_host() {
        let root = unique_temp_dir("conpty");
        let install = root.join("install");
        let host = root.join("host");
        std::fs::create_dir_all(&install).unwrap();
        std::fs::create_dir_all(&host).unwrap();
        let exe = install.join("sodiumd.exe");
        std::fs::write(&exe, b"daemon").unwrap();
        std::fs::write(install.join("conpty.dll"), b"conpty-v1").unwrap();
        std::fs::write(install.join("OpenConsole.exe"), b"console-v1").unwrap();

        stage_conpty(&exe, &host).unwrap();
        assert_eq!(
            std::fs::read(host.join("conpty.dll")).unwrap(),
            b"conpty-v1"
        );
        assert_eq!(
            std::fs::read(host.join("OpenConsole.exe")).unwrap(),
            b"console-v1"
        );

        // Identical files are left alone so a live host's loaded pair is untouched.
        stage_conpty(&exe, &host).unwrap();
        assert_eq!(
            std::fs::read(host.join("conpty.dll")).unwrap(),
            b"conpty-v1"
        );

        std::fs::write(install.join("conpty.dll"), b"conpty-v2").unwrap();
        stage_conpty(&exe, &host).unwrap();
        assert_eq!(
            std::fs::read(host.join("conpty.dll")).unwrap(),
            b"conpty-v2"
        );

        // Without the pair beside the daemon, a fresh stage gets nothing (inbox ConPTY).
        let fresh = root.join("fresh");
        std::fs::create_dir_all(&fresh).unwrap();
        std::fs::remove_file(install.join("conpty.dll")).unwrap();
        std::fs::remove_file(install.join("OpenConsole.exe")).unwrap();
        stage_conpty(&exe, &fresh).unwrap();
        assert!(!fresh.join("conpty.dll").exists());
        assert!(!fresh.join("OpenConsole.exe").exists());
        let _ = std::fs::remove_dir_all(&root);
    }
}
