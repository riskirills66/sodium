//! PTY/ConPTY process management via `portable-pty` (R7, R52, R56).

use std::fmt;
use std::io::{Read, Write};
use std::path::Path;
use std::sync::{Arc, Mutex};

use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};
use tokio::sync::mpsc::error::TryRecvError;
use tokio::sync::{Notify, mpsc};

/// Non-blocking result of polling a pane's PTY output reader.
pub enum PtyPoll {
    Data(Vec<u8>),
    Empty,
    Closed,
}

/// A PTY operation failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PtyError {
    detail: String,
}

impl PtyError {
    fn new(detail: impl Into<String>) -> Self {
        Self {
            detail: detail.into(),
        }
    }
}

impl fmt::Display for PtyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "pty error: {}", self.detail)
    }
}

impl std::error::Error for PtyError {}

type SharedWriter = Arc<Mutex<Box<dyn Write + Send>>>;

/// A spawned shell process attached to a Unix PTY or Windows ConPTY.
// SAFETY: every `&self` method only accesses the shared writer mutex or read-only master
// metadata; all mutation is serialized by the session mutex in the daemon.
unsafe impl Sync for PtyProcess {}

pub struct PtyProcess {
    master: Option<Box<dyn MasterPty + Send>>,
    writer: SharedWriter,
    child: Box<dyn Child + Send + Sync>,
    pid: Option<u32>,
    reader_rx: Option<mpsc::Receiver<Vec<u8>>>,
    terminated: bool,
}

// PowerShell's Set-Location does not update the OS process cwd; emit OSC 9;9 from the prompt
// so the daemon can track it and inherit it for new panes/tabs.
const POWERSHELL_CWD_PROMPT: &str = "$global:__sodium_prompt = $function:prompt; function global:prompt { if ($PWD.Provider.Name -eq 'FileSystem') { [Console]::Write([string][char]27 + ']9;9;' + $PWD.ProviderPath.Replace('%','%25') + [char]7) }; if ($null -ne $global:__sodium_prompt) { & $global:__sodium_prompt } }";

fn powershell_launch_args(shell: &Path) -> Option<&'static [&'static str]> {
    let stem = shell.file_stem()?.to_string_lossy();
    if !stem.eq_ignore_ascii_case("pwsh") && !stem.eq_ignore_ascii_case("powershell") {
        return None;
    }
    if let Some(ext) = shell.extension()
        && !ext.to_string_lossy().eq_ignore_ascii_case("exe")
    {
        return None;
    }
    Some(&["-NoExit", "-Command", POWERSHELL_CWD_PROMPT])
}

impl PtyProcess {
    /// Spawn `shell` with no arguments in a new PTY of `cols` x `rows` cells.
    pub fn spawn_shell(shell: &Path, cols: u16, rows: u16) -> Result<Self, PtyError> {
        Self::spawn_shell_env(shell, cols, rows, &[], None, None)
    }

    /// Spawn `shell` with additional environment variables in a new PTY, starting in `cwd`
    /// when given and otherwise in the daemon's current directory.
    pub fn spawn_shell_env(
        shell: &Path,
        cols: u16,
        rows: u16,
        envs: &[(&str, &str)],
        cwd: Option<&Path>,
        wake: Option<Arc<Notify>>,
    ) -> Result<Self, PtyError> {
        if cols == 0 || rows == 0 {
            return Err(PtyError::new("terminal dimensions must be non-zero"));
        }
        let pty_system = native_pty_system();
        let size = PtySize {
            rows,
            cols,
            pixel_width: 0,
            pixel_height: 0,
        };
        let pair = pty_system
            .openpty(size)
            .map_err(|error| PtyError::new(format!("openpty failed: {error}")))?;
        let master = pair.master;
        let slave = pair.slave;

        let mut command = CommandBuilder::new(shell.as_os_str());
        if let Some(args) = powershell_launch_args(shell) {
            command.args(args);
        }
        if let Some(cwd) = cwd {
            command.cwd(cwd);
        } else if let Ok(cwd) = std::env::current_dir() {
            command.cwd(cwd);
        }
        configure_pane_env(&mut command);
        for (key, value) in envs {
            command.env(key, value);
        }
        let mut child = slave
            .spawn_command(command)
            .map_err(|error| PtyError::new(format!("failed to start shell: {error}")))?;
        drop(slave);

        let reader = master
            .try_clone_reader()
            .map_err(|error| PtyError::new(format!("pty reader failed: {error}")))?;
        let writer = master
            .take_writer()
            .map_err(|error| PtyError::new(format!("pty writer failed: {error}")))?;

        let pid = child.process_id();
        let (tx, rx) = mpsc::channel::<Vec<u8>>(64);
        std::thread::Builder::new()
            .name("sodium-pty-reader".to_string())
            .spawn(move || {
                let mut reader = reader;
                let mut buffer = [0u8; 8192];
                loop {
                    match reader.read(&mut buffer) {
                        Ok(0) => break,
                        Ok(count) => {
                            if tx.blocking_send(buffer[..count].to_vec()).is_err() {
                                break;
                            }
                            if let Some(wake) = &wake {
                                wake.notify_one();
                            }
                        }
                        Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                        Err(_) => break,
                    }
                }
                if let Some(wake) = &wake {
                    wake.notify_one();
                }
            })
            .map_err(|error| {
                let _ = child.kill();
                PtyError::new(format!("failed to start PTY reader thread: {error}"))
            })?;

        Ok(Self {
            master: Some(master),
            writer: Arc::new(Mutex::new(writer)),
            child,
            pid,
            reader_rx: Some(rx),
            terminated: false,
        })
    }

    pub fn process_id(&self) -> Option<u32> {
        self.pid
    }

    /// Poll for already-buffered PTY output without blocking.
    pub fn try_read(&mut self) -> PtyPoll {
        match self.reader_rx.as_mut() {
            None => PtyPoll::Closed,
            Some(rx) => match rx.try_recv() {
                Ok(bytes) => PtyPoll::Data(bytes),
                Err(TryRecvError::Empty) => PtyPoll::Empty,
                Err(TryRecvError::Disconnected) => PtyPoll::Closed,
            },
        }
    }

    /// Read the next chunk of PTY output, or `None` when the PTY closes.
    pub async fn read(&mut self) -> Option<Vec<u8>> {
        match self.reader_rx.as_mut() {
            Some(rx) => rx.recv().await,
            None => None,
        }
    }

    /// Write bytes to the PTY without blocking the async runtime.
    pub async fn write(&self, bytes: &[u8]) -> Result<(), PtyError> {
        let writer = Arc::clone(&self.writer);
        let data = bytes.to_vec();
        tokio::task::spawn_blocking(move || write_locked(&writer, &data))
            .await
            .map_err(|error| PtyError::new(format!("PTY writer task failed: {error}")))?
    }

    /// Write bytes to the PTY from synchronous code.
    pub fn write_blocking(&self, bytes: &[u8]) -> Result<(), PtyError> {
        write_locked(&self.writer, bytes)
    }

    /// Resize the PTY to `cols` x `rows` cells.
    pub fn resize(&self, cols: u16, rows: u16) -> Result<(), PtyError> {
        if cols == 0 || rows == 0 {
            return Err(PtyError::new("terminal dimensions must be non-zero"));
        }
        let master = self
            .master
            .as_ref()
            .ok_or_else(|| PtyError::new("PTY is closed"))?;
        master
            .resize(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|error| PtyError::new(format!("resize failed: {error}")))
    }

    /// Report the PTY's current character grid size.
    pub fn size(&self) -> Result<(u16, u16), PtyError> {
        let master = self
            .master
            .as_ref()
            .ok_or_else(|| PtyError::new("PTY is closed"))?;
        let size = master
            .get_size()
            .map_err(|error| PtyError::new(format!("get_size failed: {error}")))?;
        Ok((size.cols, size.rows))
    }

    pub fn is_running(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    /// End the shell and signal its process group where supported.
    pub fn terminate(&mut self) {
        if self.terminated {
            return;
        }
        self.terminated = true;
        // cfg(unix): process-group signalling is Unix-only; Windows kills the ConPTY child.
        #[cfg(unix)]
        if let Some(pid) = self.pid {
            let _ = nix::sys::signal::killpg(
                nix::unistd::Pid::from_raw(pid as i32),
                nix::sys::signal::Signal::SIGTERM,
            );
        }
        let _ = self.child.kill();
        self.master = None;
    }
}

impl Drop for PtyProcess {
    fn drop(&mut self) {
        self.terminate();
    }
}

/// Describe sodium's own terminal to pane programs: launcher TERM/COLORTERM/NO_COLOR and host
/// terminal identity describe the daemon's stdio, not this pane, so they must not leak in.
fn configure_pane_env(command: &mut CommandBuilder) {
    command.env("TERM", "xterm-256color");
    command.env("COLORTERM", "truecolor");
    command.env_remove("NO_COLOR");
    command.env_remove("TERM_PROGRAM");
    command.env_remove("TERM_PROGRAM_VERSION");
}

fn write_locked(writer: &SharedWriter, bytes: &[u8]) -> Result<(), PtyError> {
    let mut guard = writer
        .lock()
        .map_err(|_| PtyError::new("PTY writer lock poisoned"))?;
    guard
        .write_all(bytes)
        .map_err(|error| PtyError::new(format!("write failed: {error}")))?;
    guard
        .flush()
        .map_err(|error| PtyError::new(format!("flush failed: {error}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn resolved_shell() -> std::path::PathBuf {
        crate::shell::resolve(None)
            .expect("test environment must have a usable shell")
            .path
    }

    #[test]
    fn powershell_shells_get_cwd_prompt_integration() {
        let args = powershell_launch_args(Path::new("C:/Program Files/PowerShell/7/pwsh.exe"))
            .expect("pwsh args");
        assert_eq!(args[0], "-NoExit");
        assert_eq!(args[1], "-Command");
        assert!(args[2].contains("]9;9;"));
        assert!(powershell_launch_args(Path::new("powershell.exe")).is_some());
        assert!(powershell_launch_args(Path::new("pwsh")).is_some());
        assert!(powershell_launch_args(Path::new("bash")).is_none());
        assert!(powershell_launch_args(Path::new("pwsh.cmd")).is_none());
    }

    #[test]
    fn pane_env_overrides_launcher_terminal_vars() {
        let mut command = CommandBuilder::new("sh");
        command.env("TERM", "dumb");
        command.env("COLORTERM", "false");
        command.env("NO_COLOR", "1");
        command.env("TERM_PROGRAM", "ghostty");
        command.env("TERM_PROGRAM_VERSION", "1.4.0");
        configure_pane_env(&mut command);
        assert_eq!(command.get_env("TERM"), Some("xterm-256color".as_ref()));
        assert_eq!(command.get_env("COLORTERM"), Some("truecolor".as_ref()));
        assert_eq!(command.get_env("NO_COLOR"), None);
        assert_eq!(command.get_env("TERM_PROGRAM"), None);
        assert_eq!(command.get_env("TERM_PROGRAM_VERSION"), None);
    }

    #[test]
    fn rejects_zero_dimensions_and_bad_shell() {
        let shell = resolved_shell();
        assert!(PtyProcess::spawn_shell(&shell, 0, 24).is_err());
        assert!(PtyProcess::spawn_shell(&shell, 80, 0).is_err());
        let missing = std::env::temp_dir().join("sodium-definitely-missing-shell");
        assert!(PtyProcess::spawn_shell(&missing, 80, 24).is_err());
    }

    #[tokio::test]
    async fn bridges_output_input_resize_and_termination() {
        let shell = resolved_shell();
        let mut pty = PtyProcess::spawn_shell(&shell, 80, 24).expect("spawn shell");
        assert!(pty.process_id().is_some());
        assert!(pty.is_running());
        assert_eq!(pty.size().expect("size"), (80, 24));

        pty.resize(100, 30).expect("resize");
        assert_eq!(pty.size().expect("size"), (100, 30));
        assert!(pty.resize(0, 30).is_err());

        pty.write(b"echo sodium-pty-ok\r\n")
            .await
            .expect("write input");

        let mut output = Vec::new();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
        while !String::from_utf8_lossy(&output).contains("sodium-pty-ok") {
            let chunk = tokio::time::timeout_at(deadline, pty.read())
                .await
                .expect("shell output timed out");
            let Some(chunk) = chunk else {
                break;
            };
            output.extend_from_slice(&chunk);
        }
        assert!(
            String::from_utf8_lossy(&output).contains("sodium-pty-ok"),
            "unexpected shell output: {:?}",
            String::from_utf8_lossy(&output)
        );

        pty.terminate();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while pty.is_running() && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(!pty.is_running(), "child should terminate");
        assert!(pty.resize(80, 24).is_err());
    }

    #[tokio::test]
    async fn reader_wakes_on_output() {
        let shell = resolved_shell();
        let wake = Arc::new(Notify::new());
        let mut pty = PtyProcess::spawn_shell_env(&shell, 80, 24, &[], None, Some(wake.clone()))
            .expect("spawn shell");
        pty.write(b"echo sodium-wake-ok\r\n")
            .await
            .expect("write input");

        let mut output = Vec::new();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
        while !String::from_utf8_lossy(&output).contains("sodium-wake-ok") {
            tokio::time::timeout_at(deadline, wake.notified())
                .await
                .expect("PTY output did not wake the pump");
            while let PtyPoll::Data(bytes) = pty.try_read() {
                output.extend_from_slice(&bytes);
            }
        }
        pty.terminate();
    }
}
