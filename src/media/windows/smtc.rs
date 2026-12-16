use crate::media::{
    MediaCommandKind, MediaError, MediaSessionInfo, MediaState, MediaTarget, PlaybackStatus,
    SeekFallback, clamp_seek_ticks, format_friendly_app_label, media_source_matches,
};
use std::time::{SystemTime, UNIX_EPOCH};
use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSession as MediaSession,
    GlobalSystemMediaTransportControlsSessionManager as MediaSessionManager,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus as WinPlaybackStatus,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS, KEYEVENTF_EXTENDEDKEY,
    KEYEVENTF_KEYUP, SendInput, VIRTUAL_KEY, VK_J, VK_L, VK_LEFT, VK_MEDIA_NEXT_TRACK,
    VK_MEDIA_PLAY_PAUSE, VK_MEDIA_PREV_TRACK, VK_RIGHT,
};

const TICKS_PER_SECOND: i64 = 10_000_000;
const UNIX_TO_FILETIME_100NS: i64 = 116_444_736_000_000_000;

pub struct SmtcClient {
    manager: Option<MediaSessionManager>,
}

impl SmtcClient {
    pub fn new() -> Self {
        Self { manager: None }
    }

    fn ensure_manager(&mut self) -> Result<&MediaSessionManager, MediaError> {
        if self.manager.is_none() {
            let op = MediaSessionManager::RequestAsync().map_err(|e| MediaError::WindowsApi {
                context: "GlobalSystemMediaTransportControlsSessionManager::RequestAsync",
                message: e.to_string(),
            })?;
            let mgr = op.join().map_err(|e| MediaError::WindowsApi {
                context: "MediaSessionManager::RequestAsync().join()",
                message: e.to_string(),
            })?;
            self.manager = Some(mgr);
        }
        self.manager.as_ref().ok_or(MediaError::BackendUnavailable)
    }

    fn all_sessions(&mut self) -> Result<Vec<MediaSession>, MediaError> {
        let mgr = self.ensure_manager()?;
        let list = match mgr.GetSessions() {
            Ok(l) => l,
            Err(_) => {
                // Re-acquire manager in case Windows Shell restarted.
                self.manager = None;
                let mgr = self.ensure_manager()?;
                mgr.GetSessions().map_err(|e| MediaError::WindowsApi {
                    context: "MediaSessionManager::GetSessions",
                    message: e.to_string(),
                })?
            }
        };

        let mut out = Vec::new();
        let size = list.Size().unwrap_or(0);
        for i in 0..size {
            if let Ok(session) = list.GetAt(i) {
                out.push(session);
            }
        }
        Ok(out)
    }

    fn resolve_session(&mut self, target: &MediaTarget) -> Result<Option<MediaSession>, MediaError> {
        match target {
            MediaTarget::Auto => {
                let mgr = self.ensure_manager()?;
                if let Ok(curr) = mgr.GetCurrentSession() {
                    return Ok(Some(curr));
                }
                let sessions = self.all_sessions()?;
                // Prefer a playing session if GetCurrentSession returned Err.
                for s in &sessions {
                    if session_status(s) == PlaybackStatus::Playing {
                        return Ok(Some(s.clone()));
                    }
                }
                Ok(sessions.into_iter().next())
            }
            MediaTarget::App(filter) => {
                let sessions = self.all_sessions()?;
                let mut first_match: Option<MediaSession> = None;
                for s in sessions {
                    let src = s
                        .SourceAppUserModelId()
                        .map(|h| h.to_string_lossy())
                        .unwrap_or_default();
                    if media_source_matches(&src, filter) {
                        if session_status(&s) == PlaybackStatus::Playing {
                            return Ok(Some(s));
                        }
                        if first_match.is_none() {
                            first_match = Some(s);
                        }
                    }
                }
                Ok(first_match)
            }
        }
    }

    pub fn list_sessions(&mut self) -> Result<Vec<MediaSessionInfo>, MediaError> {
        let sessions = self.all_sessions()?;
        let mut out = Vec::with_capacity(sessions.len());
        for s in sessions {
            out.push(read_session_info(&s));
        }
        out.sort_by(|a, b| {
            let a_playing = matches!(a.status, PlaybackStatus::Playing);
            let b_playing = matches!(b.status, PlaybackStatus::Playing);
            b_playing
                .cmp(&a_playing)
                .then_with(|| a.label.cmp(&b.label))
        });
        Ok(out)
    }

    pub fn get_state(&mut self, target: &MediaTarget) -> Result<MediaState, MediaError> {
        let Some(session) = self.resolve_session(target)? else {
            return Ok(MediaState {
                session_found: false,
                label: match target {
                    MediaTarget::Auto => "Media".to_owned(),
                    MediaTarget::App(app) => format_friendly_app_label(app),
                },
                ..Default::default()
            });
        };

        Ok(read_media_state(&session))
    }

    pub fn execute(
        &mut self,
        target: &MediaTarget,
        cmd: MediaCommandKind,
    ) -> Result<MediaState, MediaError> {
        let maybe_session = self.resolve_session(target)?;
        let is_auto = matches!(target, MediaTarget::Auto);

        match cmd {
            MediaCommandKind::TogglePlayPause => {
                let mut ok = false;
                if let Some(ref session) = maybe_session
                    && let Ok(op) = session.TryTogglePlayPauseAsync()
                {
                    ok = op.join().unwrap_or(false);
                }
                if !ok && (is_auto || maybe_session.is_none()) {
                    send_key_tap(VK_MEDIA_PLAY_PAUSE, true);
                } else if !ok && maybe_session.is_some() {
                    // Some players ignore TryTogglePlayPauseAsync if focused or paused differently;
                    // for explicit targets, still avoid hijacking unrelated global keys unless fallback needed.
                    tracing::debug!("SMTC TryTogglePlayPauseAsync returned false");
                }
            }
            MediaCommandKind::NextTrack => {
                let mut ok = false;
                if let Some(ref session) = maybe_session
                    && let Ok(op) = session.TrySkipNextAsync()
                {
                    ok = op.join().unwrap_or(false);
                }
                if !ok && is_auto {
                    send_key_tap(VK_MEDIA_NEXT_TRACK, true);
                }
            }
            MediaCommandKind::PreviousTrack => {
                let mut ok = false;
                if let Some(ref session) = maybe_session
                    && let Ok(op) = session.TrySkipPreviousAsync()
                {
                    ok = op.join().unwrap_or(false);
                }
                if !ok && is_auto {
                    send_key_tap(VK_MEDIA_PREV_TRACK, true);
                }
            }
            MediaCommandKind::SeekSeconds {
                delta_seconds,
                fallback,
            } => {
                let mut smtc_seek_ok = false;
                let mut updated_pos_ticks: Option<i64> = None;

                if let Some(ref session) = maybe_session {
                    let (can_seek, start_ticks, end_ticks, cur_ticks) =
                        read_timeline_ticks(session);
                    if can_seek && end_ticks > start_ticks {
                        let new_pos =
                            clamp_seek_ticks(cur_ticks, start_ticks, end_ticks, delta_seconds);
                        if let Ok(op) = session.TryChangePlaybackPositionAsync(new_pos)
                            && op.join().unwrap_or(false)
                        {
                            smtc_seek_ok = true;
                            updated_pos_ticks = Some(new_pos);
                        }
                    }
                }

                if !smtc_seek_ok {
                    match fallback {
                        SeekFallback::ArrowKeys => {
                            let vk = if delta_seconds >= 0 {
                                VK_RIGHT
                            } else {
                                VK_LEFT
                            };
                            send_key_tap(vk, true);
                        }
                        SeekFallback::YoutubeJl => {
                            let vk = if delta_seconds >= 0 { VK_L } else { VK_J };
                            send_key_tap(vk, false);
                        }
                        SeekFallback::SmtcOnly => {
                            if maybe_session.is_none() {
                                return Err(MediaError::NoSession);
                            }
                            return Err(MediaError::SeekUnsupported);
                        }
                    }
                } else if let Some(ref session) = maybe_session {
                    let mut state = read_media_state(session);
                    if let Some(ticks) = updated_pos_ticks {
                        state.position_secs = Some((ticks / TICKS_PER_SECOND).max(0) as u64);
                    }
                    return Ok(state);
                }
            }
        }

        // Brief re-read of updated session state when available.
        if let Some(session) = self.resolve_session(target)? {
            Ok(read_media_state(&session))
        } else {
            Ok(MediaState {
                session_found: false,
                label: match target {
                    MediaTarget::Auto => "Media".to_owned(),
                    MediaTarget::App(app) => format_friendly_app_label(app),
                },
                ..Default::default()
            })
        }
    }
}

fn session_status(session: &MediaSession) -> PlaybackStatus {
    let Ok(info) = session.GetPlaybackInfo() else {
        return PlaybackStatus::Unknown;
    };
    match info.PlaybackStatus() {
        Ok(WinPlaybackStatus::Playing) => PlaybackStatus::Playing,
        Ok(WinPlaybackStatus::Paused) => PlaybackStatus::Paused,
        Ok(WinPlaybackStatus::Stopped) => PlaybackStatus::Stopped,
        _ => PlaybackStatus::Unknown,
    }
}

fn current_filetime_ticks() -> Option<i64> {
    let dur = SystemTime::now().duration_since(UNIX_EPOCH).ok()?;
    let ticks_since_unix = (dur.as_nanos() / 100) as i64;
    Some(UNIX_TO_FILETIME_100NS.saturating_add(ticks_since_unix))
}

fn read_timeline_ticks(session: &MediaSession) -> (bool, i64, i64, i64) {
    let can_seek = session
        .GetPlaybackInfo()
        .and_then(|info| info.Controls())
        .and_then(|ctrl| ctrl.IsPlaybackPositionEnabled())
        .unwrap_or(false);

    let Ok(timeline) = session.GetTimelineProperties() else {
        return (false, 0, 0, 0);
    };

    let start = timeline.StartTime().map(|t| t.Duration).unwrap_or(0);
    let end = timeline.EndTime().map(|t| t.Duration).unwrap_or(0);
    let mut pos = timeline.Position().map(|t| t.Duration).unwrap_or(0);
    let last_updated = timeline
        .LastUpdatedTime()
        .map(|d| d.UniversalTime)
        .unwrap_or(0);

    if session_status(session) == PlaybackStatus::Playing
        && last_updated > 0
        && let Some(now_ticks) = current_filetime_ticks()
        && now_ticks > last_updated
    {
        let elapsed = (now_ticks - last_updated).min(24 * 3600 * TICKS_PER_SECOND);
        pos = pos.saturating_add(elapsed);
    }

    if end > start {
        pos = pos.clamp(start.max(0), end);
    }

    (can_seek, start, end, pos)
}

fn read_media_properties(session: &MediaSession) -> (Option<String>, Option<String>) {
    let Ok(op) = session.TryGetMediaPropertiesAsync() else {
        return (None, None);
    };
    let Ok(props) = op.join() else {
        return (None, None);
    };
    let title = props
        .Title()
        .ok()
        .map(|h| h.to_string_lossy().trim().to_owned())
        .filter(|s| !s.is_empty());
    let artist = props
        .Artist()
        .ok()
        .map(|h| h.to_string_lossy().trim().to_owned())
        .filter(|s| !s.is_empty());
    (title, artist)
}

fn read_session_info(session: &MediaSession) -> MediaSessionInfo {
    let source_id = session
        .SourceAppUserModelId()
        .map(|h| h.to_string_lossy())
        .unwrap_or_default();
    let label = format_friendly_app_label(&source_id);
    let status = session_status(session);
    let (title, artist) = read_media_properties(session);
    let (can_seek, _start, end, pos) = read_timeline_ticks(session);

    let position_secs = (end > 0).then(|| (pos / TICKS_PER_SECOND).max(0) as u64);
    let duration_secs = (end > 0).then(|| (end / TICKS_PER_SECOND).max(0) as u64);

    MediaSessionInfo {
        source_id,
        label,
        status,
        title,
        artist,
        can_seek,
        position_secs,
        duration_secs,
    }
}

fn read_media_state(session: &MediaSession) -> MediaState {
    let info = read_session_info(session);
    MediaState {
        session_found: true,
        label: info.label,
        status: info.status,
        title: info.title,
        artist: info.artist,
        can_seek: info.can_seek,
        position_secs: info.position_secs,
        duration_secs: info.duration_secs,
    }
}

fn send_key_tap(vk: VIRTUAL_KEY, extended: bool) {
    let down_flags = if extended {
        KEYEVENTF_EXTENDEDKEY
    } else {
        KEYBD_EVENT_FLAGS(0)
    };
    let up_flags = down_flags | KEYEVENTF_KEYUP;

    let inputs = [
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: vk,
                    wScan: 0,
                    dwFlags: down_flags,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        },
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: vk,
                    wScan: 0,
                    dwFlags: up_flags,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        },
    ];

    // SAFETY: `inputs` is a valid contiguous stack array of `INPUT` structs with length 2
    // and matching element size `size_of::<INPUT>() as i32`.
    let sent = unsafe { SendInput(&inputs, std::mem::size_of::<INPUT>() as i32) };
    if sent != inputs.len() as u32 {
        tracing::warn!(vk = vk.0, sent, "SendInput did not inject all keyboard events");
    }
}
