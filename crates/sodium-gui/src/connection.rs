//! Shared native GUI connection supervisor: protocol reader, session switching/return stack and
//! the per-session CLI switch control socket used by both platform backends.

use std::sync::Arc;
use std::time::Duration;

use sodium_core::config::Config;
use sodium_core::server::{read_client_message, write_client_message};
use sodium_core::transport::{ClientStream, Listener};
use sodium_proto::Message;
use tokio::io::ReadHalf;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::task::JoinHandle;

use crate::control::{self, ConnectionSpec};

/// Callback waking the platform event loop after new model updates arrive.
pub(crate) type Wake = Arc<dyn Fn() + Send + Sync>;

pub(crate) enum ModelUpdate {
    Message {
        id: u64,
        message: Message,
    },
    Closed {
        id: u64,
        result: Result<(), String>,
    },
    Switched {
        id: u64,
        spec: ConnectionSpec,
        return_mode: bool,
    },
    SwitchFailed {
        return_mode: bool,
        error: String,
    },
}

pub(crate) enum ConnectionCommand {
    Switch {
        spec: ConnectionSpec,
        return_mode: bool,
        reply: Option<tokio::sync::oneshot::Sender<Result<(), String>>>,
    },
    Renamed {
        old: String,
        new: String,
    },
    Config(Box<Config>),
}

pub(crate) struct ConnectionState {
    pub(crate) id: u64,
    pub(crate) spec: ConnectionSpec,
    pub(crate) writer: tokio::io::WriteHalf<ClientStream>,
    pub(crate) reader_task: JoinHandle<()>,
}

impl Drop for ConnectionState {
    fn drop(&mut self) {
        self.reader_task.abort();
    }
}

#[derive(Default)]
struct IpcHandle {
    session: Option<String>,
    task: Option<JoinHandle<()>>,
}

impl Drop for IpcHandle {
    fn drop(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

struct PendingSwitch {
    spec: ConnectionSpec,
    return_mode: bool,
    reply: Option<tokio::sync::oneshot::Sender<Result<(), String>>>,
}

pub(crate) fn spawn_reader(
    mut reader: ReadHalf<ClientStream>,
    id: u64,
    updates_tx: tokio::sync::mpsc::Sender<ModelUpdate>,
    wake: Wake,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            let (update, closed) = match read_client_message(&mut reader).await {
                Ok(Some(message)) => (ModelUpdate::Message { id, message }, false),
                Ok(None) => (
                    ModelUpdate::Closed {
                        id,
                        result: Err("connection lost: server closed the connection".to_string()),
                    },
                    true,
                ),
                Err(error) => (
                    ModelUpdate::Closed {
                        id,
                        result: Err(format!("connection lost: {error}")),
                    },
                    true,
                ),
            };
            if updates_tx.send(update).await.is_err() {
                break;
            }
            wake();
            if closed {
                break;
            }
        }
    })
}

async fn wait_open(
    receiver: &mut Option<UnboundedReceiver<Result<ClientStream, String>>>,
) -> Result<ClientStream, String> {
    match receiver.as_mut() {
        Some(receiver) => receiver
            .recv()
            .await
            .unwrap_or_else(|| Err("connection task failed".to_string())),
        None => Err("no pending connection".to_string()),
    }
}

async fn sync_ipc(
    ipc: &mut IpcHandle,
    spec: &ConnectionSpec,
    cmd_tx: &UnboundedSender<ConnectionCommand>,
) {
    let desired = spec.ssh.is_none().then(|| spec.session.clone());
    if ipc.session == desired {
        return;
    }
    if let Some(task) = ipc.task.take() {
        task.abort();
        let _ = task.await;
    }
    ipc.session = desired.clone();
    let Some(session) = desired else {
        return;
    };
    let endpoint = control::control_endpoint(&session);
    match Listener::bind(&endpoint) {
        Ok(listener) => {
            ipc.task = Some(tokio::spawn(accept_control(listener, cmd_tx.clone())));
        }
        Err(_) => {
            ipc.session = None;
        }
    }
}

async fn accept_control(listener: Listener, cmd_tx: UnboundedSender<ConnectionCommand>) {
    loop {
        let stream = match listener.accept().await {
            Ok(stream) => stream,
            Err(_) => {
                tokio::time::sleep(Duration::from_millis(2)).await;
                continue;
            }
        };
        let tx = cmd_tx.clone();
        tokio::spawn(async move {
            let mut stream = stream;
            let Ok(target) = control::read_request(&mut stream).await else {
                return;
            };
            let (reply_tx, reply_rx) = tokio::sync::oneshot::channel();
            if tx
                .send(ConnectionCommand::Switch {
                    spec: target,
                    return_mode: false,
                    reply: Some(reply_tx),
                })
                .is_err()
            {
                return;
            }
            let result = match reply_rx.await {
                Ok(result) => result,
                Err(_) => Err("GUI control channel closed".to_string()),
            };
            let _ = control::write_response(&mut stream, &result).await;
        });
    }
}

pub(crate) async fn run_connections(
    mut current: ConnectionState,
    mut out_rx: UnboundedReceiver<(u64, Message)>,
    mut cmd_rx: UnboundedReceiver<ConnectionCommand>,
    updates_tx: tokio::sync::mpsc::Sender<ModelUpdate>,
    mut config: Config,
    cmd_tx: UnboundedSender<ConnectionCommand>,
    wake: Wake,
) {
    let mut ipc = IpcHandle::default();
    sync_ipc(&mut ipc, &current.spec, &cmd_tx).await;
    let mut open_rx: Option<UnboundedReceiver<Result<ClientStream, String>>> = None;
    let mut pending: Option<PendingSwitch> = None;
    loop {
        tokio::select! {
            message = out_rx.recv() => {
                let Some((id, message)) = message else {
                    break;
                };
                if id != current.id {
                    continue;
                }
                if let Err(error) = write_client_message(&mut current.writer, &message).await {
                    let _ = updates_tx
                        .send(ModelUpdate::Closed {
                            id: current.id,
                            result: Err(format!("connection lost: {error}")),
                        })
                        .await;
                    wake();
                }
            }
            command = cmd_rx.recv() => {
                let Some(command) = command else {
                    break;
                };
                match command {
                    ConnectionCommand::Config(new_config) => {
                        config = *new_config;
                        continue;
                    }
                    ConnectionCommand::Renamed { old, new } => {
                        if current.spec.session == old {
                            current.spec.session = new;
                            sync_ipc(&mut ipc, &current.spec, &cmd_tx).await;
                        }
                        continue;
                    }
                    ConnectionCommand::Switch {
                        spec,
                        return_mode,
                        reply,
                    } => {
                        if pending.is_some() {
                            let error = "switch already in progress".to_string();
                            if let Some(reply) = reply {
                                let _ = reply.send(Err(error.clone()));
                            }
                            if return_mode {
                                let _ = updates_tx
                                    .send(ModelUpdate::SwitchFailed { return_mode: true, error })
                                    .await;
                                wake();
                            }
                            continue;
                        }
                        if !return_mode && spec == current.spec {
                            if let Some(reply) = reply {
                                let _ = reply.send(Ok(()));
                            }
                            continue;
                        }
                        let (tx, rx) = unbounded_channel();
                        let target = spec.clone();
                        let cfg = config.clone();
                        tokio::spawn(async move {
                            let _ = tx.send(crate::open_connection(&target, &cfg).await);
                        });
                        open_rx = Some(rx);
                        pending = Some(PendingSwitch {
                            spec,
                            return_mode,
                            reply,
                        });
                    }
                }
            }
            result = wait_open(&mut open_rx), if pending.is_some() => {
                let pending = pending.take().expect("pending switch");
                open_rx = None;
                match result {
                    Ok(new_stream) => {
                        let _ = tokio::time::timeout(
                            Duration::from_millis(500),
                            write_client_message(
                                &mut current.writer,
                                &Message::Command(sodium_proto::Command::Detach),
                            ),
                        )
                        .await;
                        current.reader_task.abort();
                        let next_id = current.id + 1;
                        let (read_half, writer) = tokio::io::split(new_stream);
                        let _ = updates_tx
                            .send(ModelUpdate::Switched {
                                id: next_id,
                                spec: pending.spec.clone(),
                                return_mode: pending.return_mode,
                            })
                            .await;
                        let reader_task =
                            spawn_reader(read_half, next_id, updates_tx.clone(), wake.clone());
                        current = ConnectionState {
                            id: next_id,
                            spec: pending.spec,
                            writer,
                            reader_task,
                        };
                        sync_ipc(&mut ipc, &current.spec, &cmd_tx).await;
                        if let Some(reply) = pending.reply {
                            let _ = reply.send(Ok(()));
                        }
                        wake();
                    }
                    Err(error) => {
                        if let Some(reply) = pending.reply {
                            let _ = reply.send(Err(error.clone()));
                        }
                        if pending.return_mode {
                            let _ = updates_tx
                                .send(ModelUpdate::SwitchFailed {
                                    return_mode: true,
                                    error,
                                })
                                .await;
                            wake();
                        }
                    }
                }
            }
        }
    }
}
