use crate::audio::{AudioBackend, AudioError, AudioTarget, VolumeState};
use crate::media::{MediaBackend, MediaCommandKind, MediaError, MediaState};
use crate::sdk::client::SdkSender;
use crate::sdk::commands::OutgoingCommand;
use crate::sdk::events::IncomingEvent;
use crate::state::store::{
    ActionKind, ContextSettings, ContextStore, KeyAction, KnobMode, MediaSettings, RenderedState,
};
use crate::ui::{FeedbackStatus, render_feedback, render_media_feedback};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};

const DEFAULT_ACTION_UUID: &str = "com.custom.appmixer.volume";

pub struct AppController<A: AudioBackend, M: MediaBackend> {
    audio: Arc<A>,
    media: Arc<M>,
    store: Mutex<ContextStore>,
}

impl<A: AudioBackend, M: MediaBackend> AppController<A, M> {
    pub fn new(audio: Arc<A>, media: Arc<M>) -> Self {
        Self {
            audio,
            media,
            store: Mutex::new(ContextStore::new()),
        }
    }

    pub async fn handle_event(&self, event: IncomingEvent, sender: SdkSender) {
        match event {
            IncomingEvent::WillAppear {
                action,
                context,
                device,
                payload,
            } => {
                let (kind, settings) = {
                    let mut guard = self.lock_store();
                    guard.upsert_appear(
                        context.clone(),
                        action,
                        device,
                        payload.controller,
                        &payload.settings,
                    )
                };
                tracing::info!(%context, ?kind, "context appeared");
                self.refresh_single_context(&context, kind, &settings, &sender)
                    .await;
            }
            IncomingEvent::WillDisappear { context, .. } => {
                let removed = {
                    let mut guard = self.lock_store();
                    guard.remove(&context)
                };
                tracing::debug!(%context, removed, "context disappeared");
            }
            IncomingEvent::DidReceiveSettings {
                action,
                context,
                device,
                payload,
            } => {
                let (kind, settings) = {
                    let mut guard = self.lock_store();
                    guard.update_settings(
                        &context,
                        action,
                        device,
                        payload.controller,
                        &payload.settings,
                    )
                };
                tracing::info!(%context, ?kind, "updated context settings");
                self.refresh_single_context(&context, kind, &settings, &sender)
                    .await;
            }
            IncomingEvent::DialRotate {
                action,
                context,
                payload,
                ..
            } => {
                let (kind, settings) = {
                    let guard = self.lock_store();
                    guard.get_or_seed_settings(&context, &action, &payload.settings)
                };

                match settings {
                    ContextSettings::Volume(s) => {
                        let target = s.audio_target();
                        let delta = payload.ticks as f32 * s.clamped_step();
                        let result = self.audio.adjust_volume(target.clone(), delta).await;
                        self.push_volume_feedback(&context, &target, &result, &sender)
                            .await;
                    }
                    ContextSettings::Media(m) => {
                        let Some(cmd) = media_command_for_rotate(kind, &m, payload.ticks) else {
                            return;
                        };
                        let result = self.media.execute(m.media_target(), cmd).await;
                        self.push_media_feedback(&context, kind, &m, &result, &sender)
                            .await;
                    }
                }
            }
            IncomingEvent::DialDown {
                action,
                context,
                payload,
                ..
            } => {
                let (kind, settings) = {
                    let guard = self.lock_store();
                    guard.get_or_seed_settings(&context, &action, &payload.settings)
                };

                match settings {
                    ContextSettings::Volume(s) => {
                        let target = s.audio_target();
                        let result = self.audio.toggle_mute(target.clone()).await;
                        self.push_volume_feedback(&context, &target, &result, &sender)
                            .await;
                    }
                    ContextSettings::Media(m) => {
                        let cmd = media_command_for_press(kind, &m);
                        let result = self.media.execute(m.media_target(), cmd).await;
                        self.push_media_feedback(&context, kind, &m, &result, &sender)
                            .await;
                    }
                }
            }
            IncomingEvent::KeyDown {
                action,
                context,
                payload,
                ..
            } => {
                let (kind, settings) = {
                    let guard = self.lock_store();
                    guard.get_or_seed_settings(&context, &action, &payload.settings)
                };

                match settings {
                    ContextSettings::Volume(s) => {
                        let target = s.audio_target();
                        let result = match s.key_action {
                            KeyAction::ToggleMute => self.audio.toggle_mute(target.clone()).await,
                            KeyAction::VolumeUp => {
                                self.audio
                                    .adjust_volume(target.clone(), s.clamped_step())
                                    .await
                            }
                            KeyAction::VolumeDown => {
                                self.audio
                                    .adjust_volume(target.clone(), -s.clamped_step())
                                    .await
                            }
                        };
                        self.push_volume_feedback(&context, &target, &result, &sender)
                            .await;
                    }
                    ContextSettings::Media(m) => {
                        let cmd = media_command_for_press(kind, &m);
                        let result = self.media.execute(m.media_target(), cmd).await;
                        self.push_media_feedback(&context, kind, &m, &result, &sender)
                            .await;
                    }
                }
            }
            IncomingEvent::PropertyInspectorDidAppear {
                action, context, ..
            } => {
                let (resolved_action, kind) = {
                    let guard = self.lock_store();
                    guard.get_action_and_kind(&context, &action)
                };
                let final_action = if resolved_action.is_empty() {
                    DEFAULT_ACTION_UUID.to_owned()
                } else {
                    resolved_action
                };
                if kind.is_media() {
                    self.send_media_sessions_to_pi(&final_action, &context, &sender)
                        .await;
                } else {
                    self.send_audio_sessions_to_pi(&final_action, &context, &sender)
                        .await;
                }
            }
            IncomingEvent::SendToPlugin {
                action,
                context,
                payload,
            } => {
                let (resolved_action, _) = {
                    let guard = self.lock_store();
                    guard.get_action_and_kind(&context, &action)
                };
                let final_action = if resolved_action.is_empty() {
                    DEFAULT_ACTION_UUID.to_owned()
                } else {
                    resolved_action
                };

                let msg_type = payload.get("type").and_then(Value::as_str).unwrap_or("");
                match msg_type {
                    "getSessions" | "refreshSessions" | "diagnosticPing" => {
                        self.send_audio_sessions_to_pi(&final_action, &context, &sender)
                            .await;
                    }
                    "getMediaSessions" => {
                        self.send_media_sessions_to_pi(&final_action, &context, &sender)
                            .await;
                    }
                    "setSettings" => {
                        if let Some(raw_settings) = payload.get("settings") {
                            let (kind, settings) = {
                                let mut guard = self.lock_store();
                                guard.update_settings(
                                    &context,
                                    final_action,
                                    String::new(),
                                    None,
                                    raw_settings,
                                )
                            };
                            self.refresh_single_context(&context, kind, &settings, &sender)
                                .await;
                        }
                    }
                    other => {
                        tracing::debug!(%context, msg_type = %other, %payload, "unhandled sendToPlugin message");
                    }
                }
            }
            IncomingEvent::SystemDidWakeUp => {
                tracing::info!("system woke up, refreshing visible contexts");
                self.refresh_visible_contexts(&sender).await;
            }
            IncomingEvent::DialUp { .. }
            | IncomingEvent::KeyUp { .. }
            | IncomingEvent::TitleParametersDidChange { .. }
            | IncomingEvent::PropertyInspectorDidDisappear { .. }
            | IncomingEvent::DidReceiveGlobalSettings { .. }
            | IncomingEvent::DeviceDidConnect { .. }
            | IncomingEvent::DeviceDidDisconnect { .. } => {}
            IncomingEvent::Unknown {
                event,
                raw,
                parse_note,
            } => {
                tracing::warn!(%event, ?parse_note, %raw, "received unknown Stream Dock event");
            }
        }
    }

    pub async fn refresh_visible_contexts(&self, sender: &SdkSender) {
        let visible = {
            let guard = self.lock_store();
            guard.visible_contexts()
        };

        for (context, kind, settings) in visible {
            self.refresh_single_context(&context, kind, &settings, sender)
                .await;
        }
    }

    async fn refresh_single_context(
        &self,
        context: &str,
        kind: ActionKind,
        settings: &ContextSettings,
        sender: &SdkSender,
    ) {
        match settings {
            ContextSettings::Volume(s) => {
                let target = s.audio_target();
                let result = self.audio.get_state(target.clone()).await;
                self.push_volume_feedback(context, &target, &result, sender)
                    .await;
            }
            ContextSettings::Media(m) => {
                let result = self.media.get_state(m.media_target()).await;
                self.push_media_feedback(context, kind, m, &result, sender)
                    .await;
            }
        }
    }

    async fn push_volume_feedback(
        &self,
        context: &str,
        target: &AudioTarget,
        result: &Result<VolumeState, AudioError>,
        sender: &SdkSender,
    ) {
        let status = FeedbackStatus::from_result(target, result);
        let rendered = render_feedback(&status);
        self.send_rendered_if_changed(context, rendered.state, rendered.image_data_uri, sender)
            .await;
    }

    async fn push_media_feedback(
        &self,
        context: &str,
        kind: ActionKind,
        settings: &MediaSettings,
        result: &Result<MediaState, MediaError>,
        sender: &SdkSender,
    ) {
        if let Err(err) = result {
            tracing::debug!(%context, ?kind, error = %err, "media operation returned error");
        }
        let rendered = render_media_feedback(kind, settings, result);
        self.send_rendered_if_changed(context, rendered.state, rendered.image_data_uri, sender)
            .await;
    }

    async fn send_rendered_if_changed(
        &self,
        context: &str,
        state: RenderedState,
        image_data_uri: String,
        sender: &SdkSender,
    ) {
        let should_send = {
            let mut guard = self.lock_store();
            guard.should_render(context, &state)
        };
        if !should_send {
            return;
        }

        sender
            .send(OutgoingCommand::set_image(context, image_data_uri))
            .await;
        sender
            .send(OutgoingCommand::set_title(context, state.title))
            .await;
    }

    async fn send_audio_sessions_to_pi(&self, action: &str, context: &str, sender: &SdkSender) {
        let sessions_res = self.audio.list_sessions().await;
        let master_res = self.audio.get_state(AudioTarget::Master).await;
        let active_res = self.audio.get_state(AudioTarget::ActiveWindow).await;

        let payload = match sessions_res {
            Ok(sessions) => json!({
                "type": "sessionsList",
                "sessions": sessions,
                "master": master_res.ok().map(|m| json!({
                    "volumePercent": m.percent(),
                    "muted": m.muted
                })),
                "activeWindow": active_res.ok().and_then(|a| a.resolved_process),
            }),
            Err(err) => {
                tracing::warn!(error = %err, "failed to query audio sessions for Property Inspector");
                json!({
                    "type": "sessionsError",
                    "error": err.to_string(),
                    "sessions": [],
                })
            }
        };

        sender
            .send(OutgoingCommand::send_to_pi(action, context, payload))
            .await;
    }

    async fn send_media_sessions_to_pi(&self, action: &str, context: &str, sender: &SdkSender) {
        let sessions_res = self.media.list_sessions().await;

        let payload = match sessions_res {
            Ok(sessions) => json!({
                "type": "mediaSessionsList",
                "sessions": sessions,
            }),
            Err(err) => {
                tracing::warn!(error = %err, "failed to query media sessions for Property Inspector");
                json!({
                    "type": "mediaSessionsError",
                    "error": err.to_string(),
                    "sessions": [],
                })
            }
        };

        sender
            .send(OutgoingCommand::send_to_pi(action, context, payload))
            .await;
    }

    fn lock_store(&self) -> std::sync::MutexGuard<'_, ContextStore> {
        match self.store.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        }
    }
}

fn media_command_for_press(kind: ActionKind, settings: &MediaSettings) -> MediaCommandKind {
    match kind {
        ActionKind::PlayPause | ActionKind::Volume => MediaCommandKind::TogglePlayPause,
        ActionKind::PrevTrack => MediaCommandKind::PreviousTrack,
        ActionKind::NextTrack => MediaCommandKind::NextTrack,
        ActionKind::SeekBackward => MediaCommandKind::SeekSeconds {
            delta_seconds: -settings.seek_seconds,
            fallback: settings.seek_fallback,
        },
        ActionKind::SeekForward => MediaCommandKind::SeekSeconds {
            delta_seconds: settings.seek_seconds,
            fallback: settings.seek_fallback,
        },
    }
}

fn media_command_for_rotate(
    kind: ActionKind,
    settings: &MediaSettings,
    ticks: i32,
) -> Option<MediaCommandKind> {
    if ticks == 0 {
        return None;
    }
    match kind {
        ActionKind::PlayPause => match settings.knob_mode {
            KnobMode::Seek => Some(MediaCommandKind::SeekSeconds {
                delta_seconds: ticks.saturating_mul(settings.seek_seconds),
                fallback: settings.seek_fallback,
            }),
            KnobMode::TrackSkip => {
                if ticks > 0 {
                    Some(MediaCommandKind::NextTrack)
                } else {
                    Some(MediaCommandKind::PreviousTrack)
                }
            }
        },
        ActionKind::PrevTrack | ActionKind::NextTrack => {
            if ticks > 0 {
                Some(MediaCommandKind::NextTrack)
            } else {
                Some(MediaCommandKind::PreviousTrack)
            }
        }
        ActionKind::SeekBackward | ActionKind::SeekForward => Some(MediaCommandKind::SeekSeconds {
            delta_seconds: ticks.saturating_mul(settings.seek_seconds),
            fallback: settings.seek_fallback,
        }),
        ActionKind::Volume => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::AudioSessionInfo;
    use crate::audio::tests::MockAudioBackend;
    use crate::media::tests::MockMediaBackend;
    use crate::media::{MediaSessionInfo, PlaybackStatus};
    use crate::sdk::events::{AppearancePayload, DialButtonPayload, DialRotatePayload, KeyPayload};
    use tokio::sync::mpsc;

    fn make_sender() -> (SdkSender, mpsc::Receiver<OutgoingCommand>) {
        let (tx, rx) = mpsc::channel(32);
        (SdkSender::from_sender(tx), rx)
    }

    fn make_controller() -> AppController<MockAudioBackend, MockMediaBackend> {
        let audio = Arc::new(MockAudioBackend::new(
            vec![("spotify.exe", 0.90, false)],
            vec![AudioSessionInfo {
                process_name: "spotify.exe".to_owned(),
                display_name: Some("Spotify".to_owned()),
                session_count: 1,
                volume_percent: 90,
                muted: false,
                is_active: true,
            }],
        ));
        let media = Arc::new(MockMediaBackend::new(
            MediaState {
                session_found: true,
                label: "Spotify".to_owned(),
                status: PlaybackStatus::Paused,
                title: Some("Demo Track".to_owned()),
                artist: Some("Demo Artist".to_owned()),
                can_seek: true,
                position_secs: Some(30),
                duration_secs: Some(180),
            },
            vec![MediaSessionInfo {
                source_id: "Spotify.exe".to_owned(),
                label: "Spotify".to_owned(),
                status: PlaybackStatus::Paused,
                title: Some("Demo Track".to_owned()),
                artist: Some("Demo Artist".to_owned()),
                can_seek: true,
                position_secs: Some(30),
                duration_secs: Some(180),
            }],
        ));
        AppController::new(audio, media)
    }

    #[tokio::test]
    async fn dial_rotate_and_mute_clamp_and_emit_feedback() {
        let controller = make_controller();
        let (sender, mut rx) = make_sender();

        controller
            .handle_event(
                IncomingEvent::WillAppear {
                    action: DEFAULT_ACTION_UUID.to_owned(),
                    context: "ctx-1".to_owned(),
                    device: "dev-1".to_owned(),
                    payload: AppearancePayload {
                        settings: json!({"target": "spotify.exe", "step": 0.05}),
                        controller: Some("Knob".to_owned()),
                        ..Default::default()
                    },
                },
                sender.clone(),
            )
            .await;

        assert!(matches!(rx.recv().await, Some(OutgoingCommand::SetImage { .. })));
        match rx.recv().await {
            Some(OutgoingCommand::SetTitle { payload, .. }) => {
                assert!(payload.title.contains("90%"));
            }
            other => panic!("expected SetTitle, got {other:?}"),
        }

        controller
            .handle_event(
                IncomingEvent::DialRotate {
                    action: DEFAULT_ACTION_UUID.to_owned(),
                    context: "ctx-1".to_owned(),
                    device: "dev-1".to_owned(),
                    payload: DialRotatePayload {
                        ticks: 4,
                        pressed: false,
                        settings: json!({}),
                        ..Default::default()
                    },
                },
                sender.clone(),
            )
            .await;

        assert!(matches!(rx.recv().await, Some(OutgoingCommand::SetImage { .. })));
        match rx.recv().await {
            Some(OutgoingCommand::SetTitle { payload, .. }) => {
                assert!(payload.title.contains("100%"));
            }
            other => panic!("expected SetTitle, got {other:?}"),
        }

        controller
            .handle_event(
                IncomingEvent::DialDown {
                    action: DEFAULT_ACTION_UUID.to_owned(),
                    context: "ctx-1".to_owned(),
                    device: "dev-1".to_owned(),
                    payload: DialButtonPayload::default(),
                },
                sender.clone(),
            )
            .await;

        assert!(matches!(rx.recv().await, Some(OutgoingCommand::SetImage { .. })));
        match rx.recv().await {
            Some(OutgoingCommand::SetTitle { payload, .. }) => {
                assert!(payload.title.contains("MUTE"));
            }
            other => panic!("expected SetTitle, got {other:?}"),
        }

        controller
            .handle_event(
                IncomingEvent::KeyDown {
                    action: DEFAULT_ACTION_UUID.to_owned(),
                    context: "ctx-1".to_owned(),
                    device: "dev-1".to_owned(),
                    payload: KeyPayload::default(),
                },
                sender.clone(),
            )
            .await;

        assert!(matches!(rx.recv().await, Some(OutgoingCommand::SetImage { .. })));
        match rx.recv().await {
            Some(OutgoingCommand::SetTitle { payload, .. }) => {
                assert!(!payload.title.contains("MUTE"));
                assert!(payload.title.contains("100%"));
            }
            other => panic!("expected SetTitle, got {other:?}"),
        }

        controller
            .handle_event(
                IncomingEvent::SendToPlugin {
                    action: DEFAULT_ACTION_UUID.to_owned(),
                    context: "ctx-1".to_owned(),
                    payload: json!({"type": "getSessions"}),
                },
                sender,
            )
            .await;

        match rx.recv().await {
            Some(OutgoingCommand::SendToPropertyInspector { payload, .. }) => {
                assert_eq!(payload["type"], "sessionsList");
                assert_eq!(payload["sessions"][0]["processName"], "spotify.exe");
            }
            other => panic!("expected SendToPropertyInspector, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn media_actions_play_pause_seek_and_skip_tracks() {
        let controller = make_controller();
        let (sender, mut rx) = make_sender();

        // Play/Pause on Keypad
        controller
            .handle_event(
                IncomingEvent::KeyDown {
                    action: "com.custom.appmixer.playpause".to_owned(),
                    context: "ctx-pp".to_owned(),
                    device: "dev-1".to_owned(),
                    payload: KeyPayload::default(),
                },
                sender.clone(),
            )
            .await;

        assert!(matches!(rx.recv().await, Some(OutgoingCommand::SetImage { .. })));
        match rx.recv().await {
            Some(OutgoingCommand::SetTitle { payload, .. }) => {
                assert!(payload.title.contains("0:30/3:00"));
            }
            other => panic!("expected SetTitle, got {other:?}"),
        }

        // Seek Forward +10s
        controller
            .handle_event(
                IncomingEvent::KeyDown {
                    action: "com.custom.appmixer.seekforward".to_owned(),
                    context: "ctx-sf".to_owned(),
                    device: "dev-1".to_owned(),
                    payload: KeyPayload {
                        settings: json!({"seekSeconds": 15}),
                        ..Default::default()
                    },
                },
                sender.clone(),
            )
            .await;

        assert!(matches!(rx.recv().await, Some(OutgoingCommand::SetImage { .. })));
        match rx.recv().await {
            Some(OutgoingCommand::SetTitle { payload, .. }) => {
                assert!(payload.title.contains("+15s"));
                assert!(payload.title.contains("0:45/3:00"));
            }
            other => panic!("expected SetTitle, got {other:?}"),
        }

        // Seek Backward via DialRotate (-2 ticks * 10s = -20s -> 45 - 20 = 25s)
        controller
            .handle_event(
                IncomingEvent::DialRotate {
                    action: "com.custom.appmixer.seekback".to_owned(),
                    context: "ctx-sb".to_owned(),
                    device: "dev-1".to_owned(),
                    payload: DialRotatePayload {
                        ticks: -2,
                        pressed: false,
                        settings: json!({"seekSeconds": 10}),
                        ..Default::default()
                    },
                },
                sender.clone(),
            )
            .await;

        assert!(matches!(rx.recv().await, Some(OutgoingCommand::SetImage { .. })));
        match rx.recv().await {
            Some(OutgoingCommand::SetTitle { payload, .. }) => {
                assert!(payload.title.contains("0:25/3:00"));
            }
            other => panic!("expected SetTitle, got {other:?}"),
        }

        // Next Track + Prev Track
        controller
            .handle_event(
                IncomingEvent::KeyDown {
                    action: "com.custom.appmixer.nexttrack".to_owned(),
                    context: "ctx-next".to_owned(),
                    device: "dev-1".to_owned(),
                    payload: KeyPayload::default(),
                },
                sender.clone(),
            )
            .await;

        assert!(matches!(rx.recv().await, Some(OutgoingCommand::SetImage { .. })));
        assert!(matches!(rx.recv().await, Some(OutgoingCommand::SetTitle { .. })));

        // Media PI list request
        controller
            .handle_event(
                IncomingEvent::SendToPlugin {
                    action: "com.custom.appmixer.nexttrack".to_owned(),
                    context: "ctx-next".to_owned(),
                    payload: json!({"type": "getMediaSessions"}),
                },
                sender,
            )
            .await;

        match rx.recv().await {
            Some(OutgoingCommand::SendToPropertyInspector { payload, .. }) => {
                assert_eq!(payload["type"], "mediaSessionsList");
                assert_eq!(payload["sessions"][0]["label"], "Spotify");
            }
            other => panic!("expected mediaSessionsList, got {other:?}"),
        }
    }
}
