mod active_win;
mod com_guard;
mod session;

pub(crate) use crate::audio::windows::com_guard::ComGuard;
pub use crate::audio::windows::com_guard::attach_parent_console;
use crate::audio::{AudioBackend, AudioError, AudioSessionInfo, AudioTarget, BoxFuture, VolumeState};
use std::collections::VecDeque;
use std::thread::JoinHandle;
use tokio::sync::{mpsc, oneshot};

const COMMAND_QUEUE_CAPACITY: usize = 128;

enum AudioCommand {
    AdjustVolume {
        target: AudioTarget,
        delta: f32,
        reply: oneshot::Sender<Result<VolumeState, AudioError>>,
    },
    SetVolume {
        target: AudioTarget,
        level: f32,
        reply: oneshot::Sender<Result<VolumeState, AudioError>>,
    },
    ToggleMute {
        target: AudioTarget,
        reply: oneshot::Sender<Result<VolumeState, AudioError>>,
    },
    GetState {
        target: AudioTarget,
        reply: oneshot::Sender<Result<VolumeState, AudioError>>,
    },
    ListSessions {
        reply: oneshot::Sender<Result<Vec<AudioSessionInfo>, AudioError>>,
    },
    Shutdown,
}

pub struct WindowsAudioBackend {
    tx: mpsc::Sender<AudioCommand>,
    thread: Option<JoinHandle<()>>,
}

impl WindowsAudioBackend {
    pub fn new() -> Result<Self, AudioError> {
        let (tx, rx) = mpsc::channel::<AudioCommand>(COMMAND_QUEUE_CAPACITY);
        let (init_tx, init_rx) = std::sync::mpsc::channel::<Result<(), AudioError>>();

        let handle = std::thread::Builder::new()
            .name("win-audio-com".to_owned())
            .spawn(move || {
                run_com_actor(rx, init_tx);
            })
            .map_err(|e| AudioError::ComInit(format!("failed to spawn COM worker thread: {e}")))?;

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
                Err(AudioError::BackendUnavailable)
            }
        }
    }

    async fn call<T, F>(&self, build: F) -> Result<T, AudioError>
    where
        F: FnOnce(oneshot::Sender<Result<T, AudioError>>) -> AudioCommand,
    {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.tx
            .send(build(reply_tx))
            .await
            .map_err(|_| AudioError::BackendUnavailable)?;
        reply_rx
            .await
            .map_err(|_| AudioError::BackendUnavailable)?
    }
}

impl Drop for WindowsAudioBackend {
    fn drop(&mut self) {
        let _ = self.tx.try_send(AudioCommand::Shutdown);
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

impl AudioBackend for WindowsAudioBackend {
    fn adjust_volume(
        &self,
        target: AudioTarget,
        delta: f32,
    ) -> BoxFuture<'_, Result<VolumeState, AudioError>> {
        Box::pin(async move {
            self.call(|reply| AudioCommand::AdjustVolume {
                target,
                delta,
                reply,
            })
            .await
        })
    }

    fn set_volume(
        &self,
        target: AudioTarget,
        level: f32,
    ) -> BoxFuture<'_, Result<VolumeState, AudioError>> {
        Box::pin(async move {
            self.call(|reply| AudioCommand::SetVolume {
                target,
                level,
                reply,
            })
            .await
        })
    }

    fn toggle_mute(&self, target: AudioTarget) -> BoxFuture<'_, Result<VolumeState, AudioError>> {
        Box::pin(async move {
            self.call(|reply| AudioCommand::ToggleMute { target, reply })
                .await
        })
    }

    fn get_state(&self, target: AudioTarget) -> BoxFuture<'_, Result<VolumeState, AudioError>> {
        Box::pin(async move {
            self.call(|reply| AudioCommand::GetState { target, reply })
                .await
        })
    }

    fn list_sessions(&self) -> BoxFuture<'_, Result<Vec<AudioSessionInfo>, AudioError>> {
        Box::pin(async move {
            self.call(|reply| AudioCommand::ListSessions { reply })
                .await
        })
    }
}

fn run_com_actor(
    mut rx: mpsc::Receiver<AudioCommand>,
    init_tx: std::sync::mpsc::Sender<Result<(), AudioError>>,
) {
    let _com_guard = match ComGuard::new_mta() {
        Ok(guard) => {
            let _ = init_tx.send(Ok(()));
            guard
        }
        Err(err) => {
            tracing::error!(error = %err, "COM initialization failed in audio thread");
            let _ = init_tx.send(Err(err));
            return;
        }
    };

    tracing::info!("Windows Core Audio COM worker thread started");
    let mut pending: VecDeque<AudioCommand> = VecDeque::new();

    while let Some(cmd) = next_command(&mut rx, &mut pending) {
        match cmd {
            AudioCommand::Shutdown => break,
            AudioCommand::AdjustVolume {
                target,
                delta,
                reply,
            } => {
                drain_into_queue(&mut rx, &mut pending);
                let (total_delta, mut replies) = coalesce_adjust_commands(&target, delta, reply, &mut pending);
                let res = session::adjust_volume(&target, total_delta);
                if let Err(ref err) = res {
                    tracing::debug!(target = ?target, error = %err, "adjust_volume failed");
                }
                for tx in replies.drain(..) {
                    let _ = tx.send(res.clone());
                }
            }
            AudioCommand::SetVolume {
                target,
                level,
                reply,
            } => {
                let res = session::set_volume(&target, level);
                if let Err(ref err) = res {
                    tracing::debug!(target = ?target, error = %err, "set_volume failed");
                }
                let _ = reply.send(res);
            }
            AudioCommand::ToggleMute { target, reply } => {
                let res = session::toggle_mute(&target);
                if let Err(ref err) = res {
                    tracing::debug!(target = ?target, error = %err, "toggle_mute failed");
                }
                let _ = reply.send(res);
            }
            AudioCommand::GetState { target, reply } => {
                let res = session::get_state(&target);
                let _ = reply.send(res);
            }
            AudioCommand::ListSessions { reply } => {
                let res = session::list_sessions();
                let _ = reply.send(res);
            }
        }
    }

    tracing::info!("Windows Core Audio COM worker thread stopped");
}

fn next_command(
    rx: &mut mpsc::Receiver<AudioCommand>,
    pending: &mut VecDeque<AudioCommand>,
) -> Option<AudioCommand> {
    if let Some(cmd) = pending.pop_front() {
        return Some(cmd);
    }
    rx.blocking_recv()
}

fn drain_into_queue(rx: &mut mpsc::Receiver<AudioCommand>, pending: &mut VecDeque<AudioCommand>) {
    while let Ok(cmd) = rx.try_recv() {
        pending.push_back(cmd);
    }
}

/// Coalesces consecutive `AdjustVolume` commands for `target` without crossing any
/// barrier command (`SetVolume`, `ToggleMute`, `Shutdown`) for the same `target`.
fn coalesce_adjust_commands(
    target: &AudioTarget,
    initial_delta: f32,
    initial_reply: oneshot::Sender<Result<VolumeState, AudioError>>,
    pending: &mut VecDeque<AudioCommand>,
) -> (f32, Vec<oneshot::Sender<Result<VolumeState, AudioError>>>) {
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
            AudioCommand::AdjustVolume {
                target: t2,
                delta: d2,
                reply: r2,
            } if t2 == *target => {
                total_delta += d2;
                replies.push(r2);
            }
            AudioCommand::SetVolume { target: ref t2, .. }
            | AudioCommand::ToggleMute { target: ref t2, .. }
                if t2 == target =>
            {
                hit_barrier = true;
                retained.push_back(item);
            }
            AudioCommand::Shutdown => {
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

    #[test]
    fn coalesces_adjust_commands_until_barrier() {
        let (tx1, _rx1) = oneshot::channel();
        let (tx2, _rx2) = oneshot::channel();
        let (tx3, _rx3) = oneshot::channel();
        let (tx_other, _rx_other) = oneshot::channel();
        let (tx_set, _rx_set) = oneshot::channel();
        let (tx_after, _rx_after) = oneshot::channel();

        let mut pending = VecDeque::from([
            AudioCommand::AdjustVolume {
                target: AudioTarget::Master,
                delta: 0.05,
                reply: tx2,
            },
            AudioCommand::GetState {
                target: AudioTarget::Process("spotify.exe".to_owned()),
                reply: tx_other,
            },
            AudioCommand::AdjustVolume {
                target: AudioTarget::Master,
                delta: -0.02,
                reply: tx3,
            },
            AudioCommand::SetVolume {
                target: AudioTarget::Master,
                level: 0.5,
                reply: tx_set,
            },
            AudioCommand::AdjustVolume {
                target: AudioTarget::Master,
                delta: 0.10,
                reply: tx_after,
            },
        ]);

        let (delta, replies) =
            coalesce_adjust_commands(&AudioTarget::Master, 0.01, tx1, &mut pending);

        assert!((delta - 0.04).abs() < 1e-6);
        assert_eq!(replies.len(), 3);
        // GetState + SetVolume + trailing AdjustVolume after barrier remain queued in order.
        assert_eq!(pending.len(), 3);
    }

    #[tokio::test]
    async fn windows_backend_initializes_and_queries_sessions() {
        let backend = WindowsAudioBackend::new().expect("COM audio backend should initialize");
        let sessions = backend
            .list_sessions()
            .await
            .expect("list_sessions should succeed on Windows");
        // Master endpoint may be absent on headless CI without audio devices, so tolerate NoDefaultDevice for get_state.
        let master = backend.get_state(AudioTarget::Master).await;
        match master {
            Ok(state) => assert!((0.0..=1.0).contains(&state.volume)),
            Err(AudioError::NoDefaultDevice(_)) => {}
            Err(other) => panic!("unexpected master error: {other}"),
        }
        let _ = sessions;
    }
}
