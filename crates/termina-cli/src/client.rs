//! Local socket/named-pipe and SSH bridges, daemon auto-start and headless control client
//! (R26, R27, R62, R63, R75–R77).

use std::io;
use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::Stdio;
use std::task::{Context, Poll};
use std::time::Duration;

use termina_core::server::{read_client_message, write_client_message};
use termina_core::transport;
use termina_proto::{ControlAction, ControlValue, Message, PROTOCOL_VERSION};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::time::Instant;

use crate::CliError;

const DAEMON_START_TIMEOUT: Duration = Duration::from_secs(5);

/// Arguments passed to `ssh` for both remote attach and remote control.
pub fn ssh_argv(target: &str) -> Vec<String> {
    vec![
        "-T".to_string(),
        target.to_string(),
        "termina".to_string(),
        "bridge".to_string(),
    ]
}

/// Program and arguments used for an SSH bridge child.
pub fn ssh_command(target: &str) -> (String, Vec<String>) {
    ("ssh".to_string(), ssh_argv(target))
}

/// A client byte stream: local socket/named pipe or an SSH stdio bridge child.
pub enum ClientStream {
    Local(transport::Stream),
    Ssh(Box<SshStream>),
}

/// Duplex stream over an `ssh -T <target> termina bridge` child process.
pub struct SshStream {
    stdin: ChildStdin,
    stdout: ChildStdout,
    child: Child,
}

impl Drop for SshStream {
    fn drop(&mut self) {
        let _ = self.child.start_kill();
    }
}

impl AsyncRead for ClientStream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        match self.get_mut() {
            ClientStream::Local(stream) => Pin::new(stream).poll_read(cx, buf),
            ClientStream::Ssh(stream) => Pin::new(&mut stream.stdout).poll_read(cx, buf),
        }
    }
}

impl AsyncWrite for ClientStream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        match self.get_mut() {
            ClientStream::Local(stream) => Pin::new(stream).poll_write(cx, buf),
            ClientStream::Ssh(stream) => Pin::new(&mut stream.stdin).poll_write(cx, buf),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            ClientStream::Local(stream) => Pin::new(stream).poll_flush(cx),
            ClientStream::Ssh(stream) => Pin::new(&mut stream.stdin).poll_flush(cx),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            ClientStream::Local(stream) => Pin::new(stream).poll_shutdown(cx),
            ClientStream::Ssh(stream) => Pin::new(&mut stream.stdin).poll_shutdown(cx),
        }
    }
}

/// Open a local or SSH transport stream, auto-starting the local daemon when needed.
pub async fn open_stream(ssh: Option<&str>) -> Result<ClientStream, CliError> {
    match ssh {
        Some(target) => Ok(ClientStream::Ssh(Box::new(spawn_ssh(target)?))),
        None => {
            let endpoint = transport::default_endpoint();
            Ok(ClientStream::Local(open_local_stream(&endpoint).await?))
        }
    }
}

fn spawn_ssh(target: &str) -> Result<SshStream, CliError> {
    let (program, args) = ssh_command(target);
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .kill_on_drop(true)
        .spawn()
        .map_err(|error| CliError::target(format!("ssh connection failed: {error}")))?;
    let stdin = child
        .stdin
        .take()
        .ok_or_else(|| CliError::target("ssh connection failed: missing stdin"))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| CliError::target("ssh connection failed: missing stdout"))?;
    Ok(SshStream {
        stdin,
        stdout,
        child,
    })
}

/// Connect to a local endpoint, spawning `terminad` and waiting up to 5 s if nothing listens.
pub async fn open_local_stream(endpoint: &Path) -> Result<transport::Stream, CliError> {
    match transport::connect(endpoint).await {
        Ok(stream) => Ok(stream),
        Err(_) => start_local_daemon(endpoint).await,
    }
}

/// Spawn the sibling `terminad` binary and retry connecting to the endpoint.
pub async fn start_local_daemon(endpoint: &Path) -> Result<transport::Stream, CliError> {
    let program = daemon_program()?;
    detach_stdio_inheritance();
    let daemon_stderr = if std::io::stderr().is_terminal() {
        Stdio::inherit()
    } else {
        Stdio::null()
    };
    let mut command = Command::new(&program);
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(daemon_stderr)
        .kill_on_drop(false);
    #[cfg(windows)]
    {
        // Keep the daemon independent of the launcher's console and Ctrl+C group so closing the
        // GUI or its terminal never terminates the session owner (R1, R3, R77).
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP);
    }
    let mut child = command.spawn().map_err(|error| {
        CliError::target(format!(
            "daemon did not start: cannot run '{}': {error}",
            program.display()
        ))
    })?;
    let deadline = Instant::now() + DAEMON_START_TIMEOUT;
    let mut exited: Option<String> = None;
    loop {
        match transport::connect(endpoint).await {
            Ok(stream) => return Ok(stream),
            Err(error) => {
                if exited.is_none()
                    && let Some(status) = child.try_wait().map_err(|error| {
                        CliError::target(format!("daemon did not start: {error}"))
                    })?
                {
                    exited = Some(format!("daemon exited with {status}"));
                }
                if Instant::now() >= deadline {
                    let _ = child.kill().await;
                    let detail = exited.unwrap_or_else(|| error.to_string());
                    return Err(CliError::target(format!("daemon did not start: {detail}")));
                }
            }
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

// cfg(windows): clear the inheritable bit on our std handles so the long-lived daemon does not
// inherit a caller's captured stdout/stderr pipes.
#[cfg(windows)]
fn detach_stdio_inheritance() {
    use std::ffi::c_void;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetStdHandle(which: u32) -> *mut c_void;
        fn SetHandleInformation(handle: *mut c_void, mask: u32, flags: u32) -> i32;
    }
    const HANDLE_FLAG_INHERIT: u32 = 0x0000_0001;
    const INVALID_HANDLE_VALUE: *mut c_void = usize::MAX as *mut c_void;
    // SAFETY: std handle constants and flag values are plain Win32 constants.
    unsafe {
        for which in [(-10i32) as u32, (-11i32) as u32, (-12i32) as u32] {
            let handle = GetStdHandle(which);
            if !handle.is_null() && handle != INVALID_HANDLE_VALUE {
                let _ = SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0);
            }
        }
    }
}

#[cfg(not(windows))]
fn detach_stdio_inheritance() {}

/// Path to the `terminad` binary next to the running executable.
pub fn daemon_program() -> Result<PathBuf, CliError> {
    let current = std::env::current_exe()
        .map_err(|error| CliError::target(format!("daemon did not start: {error}")))?;
    let name = if cfg!(windows) {
        "terminad.exe"
    } else {
        "terminad"
    };
    Ok(current
        .parent()
        .map(|parent| parent.join(name))
        .unwrap_or_else(|| PathBuf::from(name)))
}

/// Ensure the local daemon is running and leave it listening (used by `termina bridge`).
pub async fn ensure_local_daemon(endpoint: &Path) -> Result<(), CliError> {
    let stream = open_local_stream(endpoint).await?;
    drop(stream);
    Ok(())
}

/// Perform the control handshake and execute one action, returning the result value.
pub async fn execute_control<S>(
    stream: &mut S,
    action: ControlAction,
) -> Result<ControlValue, CliError>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    write_client_message(
        stream,
        &Message::ControlHello {
            version: PROTOCOL_VERSION,
        },
    )
    .await
    .map_err(read_error)?;
    match read_client_message(stream).await.map_err(read_error)? {
        Some(Message::ControlOk { version }) if version == PROTOCOL_VERSION => {}
        Some(Message::ControlOk { version }) => {
            return Err(CliError::target(format!(
                "unsupported protocol version {version}"
            )));
        }
        Some(Message::Error(error)) => return Err(CliError::target(error.message)),
        Some(other) => {
            return Err(CliError::target(format!(
                "protocol error: unexpected control response: {other:?}"
            )));
        }
        None => {
            return Err(CliError::target(
                "connection lost: server closed the connection",
            ));
        }
    }
    let request = Message::ControlRequest(termina_proto::ControlRequest { id: 1, action });
    write_client_message(stream, &request)
        .await
        .map_err(read_error)?;
    match read_client_message(stream).await.map_err(read_error)? {
        Some(Message::ControlResult(result)) => {
            if result.id != 1 {
                return Err(CliError::target(format!(
                    "protocol error: unexpected control result id {}",
                    result.id
                )));
            }
            if result.ok {
                Ok(result.value)
            } else {
                Err(CliError::target(
                    result
                        .error
                        .unwrap_or_else(|| "control command failed".to_string()),
                ))
            }
        }
        Some(Message::Error(error)) => Err(CliError::target(error.message)),
        Some(other) => Err(CliError::target(format!(
            "protocol error: unexpected control response: {other:?}"
        ))),
        None => Err(CliError::target(
            "connection lost: server closed the connection",
        )),
    }
}

fn read_error(error: io::Error) -> CliError {
    CliError::target(format!("connection lost: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ssh_argv_for_attach_and_control_uses_bridge() {
        assert_eq!(
            ssh_argv("user@host"),
            vec!["-T", "user@host", "termina", "bridge"]
        );
        assert_eq!(
            ssh_command("box"),
            (
                "ssh".to_string(),
                vec![
                    "-T".to_string(),
                    "box".to_string(),
                    "termina".to_string(),
                    "bridge".to_string()
                ]
            )
        );
    }

    #[tokio::test]
    async fn control_handshake_encodes_request_and_decodes_result() {
        use termina_proto::{ControlRequest, ControlResult, SessionInfo};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let (client_side, mut server_side) = tokio::io::duplex(4096);
        let server = tokio::spawn(async move {
            let mut hello_bytes = vec![0u8; 4];
            server_side.read_exact(&mut hello_bytes).await.expect("len");
            let len = u32::from_be_bytes(hello_bytes.clone().try_into().unwrap()) as usize;
            let mut body = vec![0u8; len];
            server_side.read_exact(&mut body).await.expect("hello body");
            let mut frame = hello_bytes;
            frame.extend_from_slice(&body);
            assert!(matches!(
                termina_proto::decode_frame(&frame),
                Ok(Message::ControlHello {
                    version: PROTOCOL_VERSION
                })
            ));
            let ok = termina_proto::encode_frame(&Message::ControlOk {
                version: PROTOCOL_VERSION,
            });
            server_side.write_all(&ok).await.expect("ok");
            let mut len = [0u8; 4];
            server_side.read_exact(&mut len).await.expect("req len");
            let size = u32::from_be_bytes(len) as usize;
            let mut body = vec![0u8; size];
            server_side.read_exact(&mut body).await.expect("req body");
            let mut frame = len.to_vec();
            frame.extend_from_slice(&body);
            match termina_proto::decode_frame(&frame) {
                Ok(Message::ControlRequest(ControlRequest { id, action })) => {
                    assert_eq!(id, 1);
                    assert_eq!(action, ControlAction::SessionList);
                }
                other => panic!("unexpected request: {other:?}"),
            }
            let result = termina_proto::encode_frame(&Message::ControlResult(ControlResult {
                id: 1,
                ok: true,
                value: ControlValue::Sessions(vec![SessionInfo {
                    name: "alpha".to_string(),
                    panes: 2,
                    attached: false,
                }]),
                error: None,
            }));
            server_side.write_all(&result).await.expect("result");
        });
        let mut stream = client_side;
        let value = execute_control(&mut stream, ControlAction::SessionList)
            .await
            .expect("control result");
        assert_eq!(
            value,
            ControlValue::Sessions(vec![SessionInfo {
                name: "alpha".to_string(),
                panes: 2,
                attached: false,
            }])
        );
        server.await.expect("server task");
    }

    #[test]
    fn daemon_program_sits_next_to_current_executable() {
        let program = daemon_program().expect("daemon path");
        let name = program.file_name().and_then(|name| name.to_str()).unwrap();
        if cfg!(windows) {
            assert_eq!(name, "terminad.exe");
        } else {
            assert_eq!(name, "terminad");
        }
    }
}
