//! Local CLI-to-GUI switch requests for `termina` launched inside a termina GUI pane.

use std::io;
#[cfg(unix)]
use std::path::Path;
use std::path::PathBuf;
use std::time::Duration;

use termina_core::transport;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const CONTROL_VERSION: u8 = 1;
const MAX_FIELD_LEN: usize = 4096;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);

/// A session connection target: local daemon or an SSH bridge target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectionSpec {
    pub session: String,
    pub ssh: Option<String>,
}

/// Result of asking a running GUI to switch to another session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SwitchOutcome {
    Accepted,
    Rejected(String),
    Unavailable,
}

/// Per-session local endpoint for the currently attached native GUI.
pub fn control_endpoint(session: &str) -> PathBuf {
    #[cfg(windows)]
    {
        let user = std::env::var("USERNAME").unwrap_or_else(|_| "user".to_string());
        PathBuf::from(format!(r"\\.\pipe\termina-gui-{user}-{session}"))
    }
    #[cfg(unix)]
    {
        let daemon = transport::default_endpoint();
        let parent = daemon.parent().unwrap_or_else(|| Path::new("."));
        parent.join(format!("gui-{session}.sock"))
    }
    #[cfg(not(any(unix, windows)))]
    {
        PathBuf::from(format!("termina-gui-{session}.sock"))
    }
}

/// Ask the GUI attached to `current_session` to switch to `target`.
pub async fn request_switch(current_session: &str, target: &ConnectionSpec) -> SwitchOutcome {
    let endpoint = control_endpoint(current_session);
    let Ok(mut stream) = transport::connect(&endpoint).await else {
        return SwitchOutcome::Unavailable;
    };
    let request = encode_request(target);
    let exchange = async {
        stream.write_all(&request).await?;
        stream.flush().await?;
        read_response(&mut stream).await
    };
    match tokio::time::timeout(REQUEST_TIMEOUT, exchange).await {
        Ok(Ok(Ok(()))) => SwitchOutcome::Accepted,
        Ok(Ok(Err(message))) => SwitchOutcome::Rejected(message),
        Ok(Err(_)) => SwitchOutcome::Unavailable,
        Err(_) => SwitchOutcome::Rejected("switch request timed out".to_string()),
    }
}

fn encode_request(spec: &ConnectionSpec) -> Vec<u8> {
    let mut bytes = vec![CONTROL_VERSION];
    match &spec.ssh {
        Some(ssh) => {
            bytes.push(1);
            bytes.extend_from_slice(&(ssh.len() as u32).to_be_bytes());
            bytes.extend_from_slice(ssh.as_bytes());
        }
        None => bytes.push(0),
    }
    bytes.extend_from_slice(&(spec.session.len() as u32).to_be_bytes());
    bytes.extend_from_slice(spec.session.as_bytes());
    bytes
}

async fn read_field<R: AsyncReadExt + Unpin>(reader: &mut R) -> io::Result<String> {
    let length = reader.read_u32().await? as usize;
    if length > MAX_FIELD_LEN {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "switch request field is too long",
        ));
    }
    let mut bytes = vec![0u8; length];
    reader.read_exact(&mut bytes).await?;
    String::from_utf8(bytes)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "switch request is not UTF-8"))
}

pub(crate) async fn read_request<S: AsyncReadExt + Unpin>(
    stream: &mut S,
) -> io::Result<ConnectionSpec> {
    let mut version = [0u8; 1];
    stream.read_exact(&mut version).await?;
    if version[0] != CONTROL_VERSION {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "unsupported switch control version",
        ));
    }
    let mut present = [0u8; 1];
    stream.read_exact(&mut present).await?;
    let ssh = match present[0] {
        0 => None,
        1 => Some(read_field(stream).await?),
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid switch request ssh flag",
            ));
        }
    };
    let session = read_field(stream).await?;
    Ok(ConnectionSpec { session, ssh })
}

fn encode_response(result: &Result<(), String>) -> Vec<u8> {
    let mut bytes = Vec::new();
    match result {
        Ok(()) => bytes.push(0),
        Err(message) => {
            bytes.push(1);
            bytes.extend_from_slice(&(message.len() as u32).to_be_bytes());
            bytes.extend_from_slice(message.as_bytes());
        }
    }
    bytes
}

async fn read_response<S: AsyncReadExt + Unpin>(stream: &mut S) -> io::Result<Result<(), String>> {
    let mut status = [0u8; 1];
    stream.read_exact(&mut status).await?;
    let message = if status[0] == 0 {
        None
    } else if status[0] == 1 {
        Some(read_field(stream).await?)
    } else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid switch response status",
        ));
    };
    Ok(match message {
        Some(message) => Err(message),
        None => Ok(()),
    })
}

pub(crate) async fn write_response<S: AsyncWriteExt + Unpin>(
    stream: &mut S,
    result: &Result<(), String>,
) -> io::Result<()> {
    stream.write_all(&encode_response(result)).await?;
    stream.flush().await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn switch_request_and_response_roundtrip() {
        let spec = ConnectionSpec {
            session: "work".to_string(),
            ssh: Some("user@host".to_string()),
        };
        let (mut client, mut server) = tokio::io::duplex(1024);
        let expected = spec.clone();
        let server_task = tokio::spawn(async move {
            let request = read_request(&mut server).await.expect("request");
            assert_eq!(request, expected);
            write_response(
                &mut server,
                &Err("session 'work' is already attached".to_string()),
            )
            .await
            .expect("response");
        });
        client
            .write_all(&encode_request(&spec))
            .await
            .expect("write request");
        let response = read_response(&mut client).await.expect("response");
        assert_eq!(
            response,
            Err("session 'work' is already attached".to_string())
        );
        server_task.await.expect("server task");

        let local = ConnectionSpec {
            session: "default".to_string(),
            ssh: None,
        };
        let encoded = encode_request(&local);
        let mut slice = encoded.as_slice();
        assert_eq!(read_request(&mut slice).await.expect("local"), local);
    }

    #[test]
    fn control_endpoint_is_session_specific() {
        assert_ne!(control_endpoint("default"), control_endpoint("work"));
    }
}
