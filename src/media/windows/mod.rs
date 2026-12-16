mod smtc;

use crate::audio::BoxFuture;
use crate::audio::windows::ComGuard;
use crate::media::windows::smtc::SmtcClient;
use crate::media::{
    MediaBackend, MediaCommandKind, MediaError, MediaSessionInfo, MediaState, MediaTarget,
};
use std::collections::VecDeque;
use std::thread::JoinHandle;
use tokio::sync::{mpsc, oneshot};

const MEDIA_QUEUE_CAPACITY: usize = 64;

enum MediaActorMsg {
    Execute {
        target: MediaTarget,
        command: MediaCommandKind,
        reply: oneshot::Sender<Result<MediaState, MediaError>>,
    },
    GetState {
        target: MediaTarget,
        reply: oneshot::Sender<Result<MediaState, MediaError>>,
    },
    ListSessions {
        reply: oneshot::Sender<Result<Vec<MediaSessionInfo>, MediaError>>,
    },
    Shutdown,
}

pub struct WindowsMediaBackend {
    tx: mpsc::Sender<MediaActorMsg>,
    thread: Option<JoinHandle<()>>,
}

impl WindowsMediaBackend {
    pub fn new() -> Result<Self, MediaError> {
        let (tx, rx) = mpsc::channel::<MediaActorMsg>(MEDIA_QUEUE_CAPACITY);
        let (init_tx, init_rx) = std::sync::mpsc::channel::<Result<(), MediaError>>();

        let handle = std::thread::Builder::new()
            .name("win-media-com".to_owned())
            .spawn(move || {
                run_media_actor(rx, init_tx);
            })
            .map_err(|e| MediaError::ComInit(format!("failed to spawn media COM thread: {e}")))?;

        match init_rx.recv() {
            Ok(Ok(())) => Ok(Self {
                tx,
                thread: Some(handle),
            }),
            Ok(Err(err)) => {
                let _ = handle.join();
                Err(err)
            }
            Err(_) => {
                let _ = handle.join();
                Err(MediaError::BackendUnavailable)
            }
        }
    }

    async fn call<T, F>(&self, build: F) -> Result<T, MediaError>
    where
        F: FnOnce(oneshot::Sender<Result<T, MediaError>>) -> MediaActorMsg,
    {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.tx
            .send(build(reply_tx))
            .await
            .map_err(|_| MediaError::BackendUnavailable)?;
        reply_rx
            .await
            .map_err(|_| MediaError::BackendUnavailable)?
    }
}

impl Drop for WindowsMediaBackend {
    fn drop(&mut self) {
        let _ = self.tx.try_send(MediaActorMsg::Shutdown);
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

impl MediaBackend for WindowsMediaBackend {
    fn execute(
        &self,
        target: MediaTarget,
        command: MediaCommandKind,
    ) -> BoxFuture<'_, Result<MediaState, MediaError>> {
        Box::pin(async move {
            self.call(|reply| MediaActorMsg::Execute {
                target,
                command,
                reply,
            })
            .await
        })
    }

    fn get_state(&self, target: MediaTarget) -> BoxFuture<'_, Result<MediaState, MediaError>> {
        Box::pin(async move {
            self.call(|reply| MediaActorMsg::GetState { target, reply })
                .await
        })
    }

    fn list_sessions(&self) -> BoxFuture<'_, Result<Vec<MediaSessionInfo>, MediaError>> {
        Box::pin(async move {
            self.call(|reply| MediaActorMsg::ListSessions { reply })
                .await
        })
    }
}

fn run_media_actor(
    mut rx: mpsc::Receiver<MediaActorMsg>,
    init_tx: std::sync::mpsc::Sender<Result<(), MediaError>>,
) {
    let _com_guard = match ComGuard::new_mta() {
        Ok(guard) => {
            let _ = init_tx.send(Ok(()));
            guard
        }
        Err(err) => {
            let media_err = MediaError::ComInit(err.to_string());
            tracing::error!(error = %media_err, "COM initialization failed in media thread");
            let _ = init_tx.send(Err(media_err));
            return;
        }
    };

    tracing::info!("Windows SMTC media COM worker thread started");
    let mut client = SmtcClient::new();
    let mut pending: VecDeque<MediaActorMsg> = VecDeque::new();

    while let Some(msg) = next_msg(&mut rx, &mut pending) {
        match msg {
            MediaActorMsg::Shutdown => break,
            MediaActorMsg::Execute {
                target,
                command:
                    MediaCommandKind::SeekSeconds {
                        delta_seconds,
                        fallback,
                    },
                reply,
            } => {
                while let Ok(m) = rx.try_recv() {
                    pending.push_back(m);
                }
                let (total_delta, replies) =
                    coalesce_seeks(&target, delta_seconds, fallback, reply, &mut pending);
                let res = client.execute(
                    &target,
                    MediaCommandKind::SeekSeconds {
                        delta_seconds: total_delta,
                        fallback,
                    },
                );
                for tx in replies {
                    let _ = tx.send(res.clone());
                }
            }
            MediaActorMsg::Execute {
                target,
                command,
                reply,
            } => {
                let res = client.execute(&target, command);
                let _ = reply.send(res);
            }
            MediaActorMsg::GetState { target, reply } => {
                let res = client.get_state(&target);
                let _ = reply.send(res);
            }
            MediaActorMsg::ListSessions { reply } => {
                let res = client.list_sessions();
                let _ = reply.send(res);
            }
        }
    }

    tracing::info!("Windows SMTC media COM worker thread stopped");
}

fn next_msg(
    rx: &mut mpsc::Receiver<MediaActorMsg>,
    pending: &mut VecDeque<MediaActorMsg>,
) -> Option<MediaActorMsg> {
    if let Some(m) = pending.pop_front() {
        return Some(m);
    }
    rx.blocking_recv()
}

fn coalesce_seeks(
    target: &MediaTarget,
    initial_delta: i32,
    fallback: crate::media::SeekFallback,
    initial_reply: oneshot::Sender<Result<MediaState, MediaError>>,
    pending: &mut VecDeque<MediaActorMsg>,
) -> (i32, Vec<oneshot::Sender<Result<MediaState, MediaError>>>) {
    let mut total_delta = initial_delta;
    let mut replies = vec![initial_reply];
    let mut retained = VecDeque::with_capacity(pending.len());
    let mut hit_barrier = false;

    while let Some(item) = pending.pop_front() {
        if hit_barrier {
            retained.push_back(item);
            continue;
        }
        match item {
            MediaActorMsg::Execute {
                target: t2,
                command:
                    MediaCommandKind::SeekSeconds {
                        delta_seconds: d2,
                        fallback: fb2,
                    },
                reply: r2,
            } if t2 == *target && fb2 == fallback => {
                total_delta = total_delta.saturating_add(d2);
                replies.push(r2);
            }
            MediaActorMsg::Execute { target: ref t2, .. } if t2 == target => {
                hit_barrier = true;
                retained.push_back(item);
            }
            MediaActorMsg::Shutdown => {
                hit_barrier = true;
                retained.push_back(item);
            }
            other => retained.push_back(other),
        }
    }

    *pending = retained;
    (total_delta, replies)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn windows_media_backend_initializes_and_lists_sessions() {
        let backend = WindowsMediaBackend::new().expect("media COM backend should initialize");
        let sessions = backend
            .list_sessions()
            .await
            .expect("list_sessions should succeed");
        let state = backend
            .get_state(MediaTarget::Auto)
            .await
            .expect("get_state should succeed");
        let _ = (sessions, state);
    }
}
