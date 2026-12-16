use crate::sdk::args::PluginArgs;
use crate::sdk::commands::{OutgoingCommand, RegisterCommand};
use crate::sdk::events::IncomingEvent;
use futures_util::{SinkExt, StreamExt};
use std::future::Future;
use thiserror::Error;
use tokio::sync::mpsc;
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message;

#[derive(Debug, Error)]
pub enum ClientError {
    #[error("websocket connection failed: {0}")]
    Connect(#[from] tokio_tungstenite::tungstenite::Error),
    #[error("failed to serialize outgoing command: {0}")]
    Serialize(#[from] serde_json::Error),
}

#[derive(Clone)]
pub struct SdkSender {
    tx: mpsc::Sender<OutgoingCommand>,
}

impl SdkSender {
    #[cfg(test)]
    pub(crate) fn from_sender(tx: mpsc::Sender<OutgoingCommand>) -> Self {
        Self { tx }
    }

    pub async fn send(&self, cmd: OutgoingCommand) -> bool {
        if let Err(err) = self.tx.send(cmd).await {
            tracing::warn!(error = %err, "failed to enqueue outgoing SDK command");
            false
        } else {
            true
        }
    }
}

pub async fn run_ws_loop<F, Fut>(
    args: &PluginArgs,
    debug_raw_ws: bool,
    ready_tx: Option<tokio::sync::oneshot::Sender<SdkSender>>,
    mut on_event: F,
) -> Result<(), ClientError>
where
    F: FnMut(IncomingEvent, SdkSender) -> Fut,
    Fut: Future<Output = ()>,
{
    let url = format!("ws://127.0.0.1:{}", args.port);
    tracing::info!(
        %url,
        uuid = %args.plugin_uuid,
        register_event = %args.register_event,
        "connecting to Stream Dock WebSocket"
    );

    let (ws_stream, response) = connect_async(&url).await?;
    tracing::info!(status = %response.status(), "connected to Stream Dock WebSocket");

    let (mut ws_sink, mut ws_stream_rx) = ws_stream.split();

    let (out_tx, mut out_rx) = mpsc::channel::<OutgoingCommand>(128);
    let sdk_sender = SdkSender { tx: out_tx };
    let (shutdown_tx, mut shutdown_rx) = tokio::sync::oneshot::channel::<()>();

    let register_cmd = RegisterCommand::new(&args.register_event, &args.plugin_uuid);
    let register_json = serde_json::to_string(&register_cmd)?;
    if debug_raw_ws {
        tracing::info!(target: "raw_ws", raw = %register_json, ">>> WS REGISTER");
    }
    ws_sink.send(Message::Text(register_json.into())).await?;

    if let Some(tx) = ready_tx {
        let _ = tx.send(sdk_sender.clone());
    }

    let writer_handle = tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = &mut shutdown_rx => {
                    break;
                }
                maybe_cmd = out_rx.recv() => {
                    let Some(cmd) = maybe_cmd else {
                        break;
                    };
                    match serde_json::to_string(&cmd) {
                        Ok(json) => {
                            if debug_raw_ws {
                                tracing::info!(target: "raw_ws", raw = %json, ">>> WS");
                            }
                            if let Err(err) = ws_sink.send(Message::Text(json.into())).await {
                                tracing::error!(error = %err, "websocket write failed, stopping writer task");
                                break;
                            }
                        }
                        Err(err) => {
                            tracing::error!(error = %err, "failed to serialize outgoing SDK command");
                        }
                    }
                }
            }
        }
        let _ = tokio::time::timeout(
            std::time::Duration::from_millis(500),
            ws_sink.close(),
        )
        .await;
    });

    while let Some(frame) = ws_stream_rx.next().await {
        match frame {
            Ok(Message::Text(text)) => {
                let raw_str = text.as_str();
                if debug_raw_ws {
                    tracing::info!(target: "raw_ws", raw = %raw_str, "<<< WS");
                }
                match IncomingEvent::from_raw_json(raw_str) {
                    Ok(event) => {
                        on_event(event, sdk_sender.clone()).await;
                    }
                    Err(err) => {
                        tracing::error!(error = %err, raw = %raw_str, "invalid JSON received from Stream Dock");
                    }
                }
            }
            Ok(Message::Binary(bytes)) => {
                tracing::info!(len = bytes.len(), "<<< WS BINARY frame received");
            }
            Ok(Message::Ping(payload)) => {
                tracing::debug!(len = payload.len(), "<<< WS PING");
            }
            Ok(Message::Pong(payload)) => {
                tracing::debug!(len = payload.len(), "<<< WS PONG");
            }
            Ok(Message::Close(frame)) => {
                tracing::info!(?frame, "<<< WS CLOSE received from host");
                break;
            }
            Ok(Message::Frame(_)) => {}
            Err(tokio_tungstenite::tungstenite::Error::Protocol(
                tokio_tungstenite::tungstenite::error::ProtocolError::ResetWithoutClosingHandshake,
            )) => {
                tracing::info!("Stream Dock closed WebSocket connection without close handshake");
                break;
            }
            Err(err) => {
                tracing::error!(error = %err, "websocket read error");
                break;
            }
        }
    }

    drop(ws_stream_rx);
    drop(sdk_sender);
    let _ = shutdown_tx.send(());
    if let Err(err) = writer_handle.await {
        tracing::warn!(error = %err, "writer task join error");
    }

    tracing::info!("Stream Dock WebSocket loop terminated");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;
    use tokio_tungstenite::accept_async;

    #[tokio::test]
    async fn registers_and_handles_known_and_unknown_events() {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind ephemeral port");
        let port = listener.local_addr().expect("local addr").port();

        let server_task = tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.expect("accept");
            let mut ws = accept_async(tcp).await.expect("ws handshake");

            let reg_msg = ws.next().await.expect("reg msg").expect("ok");
            let reg_text = reg_msg.into_text().expect("text");
            let reg_val: serde_json::Value =
                serde_json::from_str(&reg_text).expect("valid register json");
            assert_eq!(reg_val["event"], "registerPlugin");
            assert_eq!(reg_val["uuid"], "com.custom.appmixer");

            ws.send(Message::Text(
                r#"{"event":"dialRotate","action":"com.custom.appmixer.volume","context":"c1","device":"d1","payload":{"ticks":2,"pressed":false,"settings":{}}}"#.into(),
            ))
            .await
            .expect("send dialRotate");

            ws.send(Message::Text(
                r#"{"event":"customVendorEvent","payload":{"foo":42}}"#.into(),
            ))
            .await
            .expect("send unknown");

            let _ = ws.close(None).await;
        });

        let args = PluginArgs {
            port,
            plugin_uuid: "com.custom.appmixer".to_owned(),
            register_event: "registerPlugin".to_owned(),
            info_raw: String::new(),
            info: None,
        };

        let mut seen = Vec::new();
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            run_ws_loop(&args, false, None, |ev, _sender| {
                let label = match &ev {
                    IncomingEvent::DialRotate { payload, .. } => format!("rotate:{}", payload.ticks),
                    IncomingEvent::Unknown { event, .. } => format!("unknown:{event}"),
                    other => format!("other:{other:?}"),
                };
                seen.push(label);
                async {}
            })
            .await
            .expect("ws loop clean exit");
        })
        .await
        .expect("ws loop timed out");

        server_task.await.expect("server task");
        assert_eq!(seen, vec!["rotate:2", "unknown:customVendorEvent"]);
    }
}
