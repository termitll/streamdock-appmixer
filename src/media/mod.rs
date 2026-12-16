#[cfg(windows)]
pub mod windows;

use crate::audio::BoxFuture;
use serde::{Deserialize, Serialize};
use thiserror::Error;

pub const DEFAULT_SEEK_SECONDS: i32 = 10;

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MediaTarget {
    Auto,
    App(String),
}

impl MediaTarget {
    pub fn parse(raw: &str) -> Self {
        let trimmed = raw.trim();
        if trimmed.is_empty()
            || trimmed.eq_ignore_ascii_case("auto")
            || trimmed.eq_ignore_ascii_case("current")
        {
            Self::Auto
        } else {
            Self::App(trimmed.to_lowercase())
        }
    }

    #[allow(dead_code)]
    pub fn as_key(&self) -> String {
        match self {
            Self::Auto => "auto".to_owned(),
            Self::App(id) => id.clone(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SeekFallback {
    #[default]
    SmtcOnly,
    ArrowKeys,
    YoutubeJl,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlaybackStatus {
    Playing,
    Paused,
    Stopped,
    #[default]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaSessionInfo {
    pub source_id: String,
    pub label: String,
    pub status: PlaybackStatus,
    pub title: Option<String>,
    pub artist: Option<String>,
    pub can_seek: bool,
    pub position_secs: Option<u64>,
    pub duration_secs: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MediaState {
    pub session_found: bool,
    pub label: String,
    pub status: PlaybackStatus,
    pub title: Option<String>,
    pub artist: Option<String>,
    pub can_seek: bool,
    pub position_secs: Option<u64>,
    pub duration_secs: Option<u64>,
}

#[derive(Debug, Clone, Error)]
pub enum MediaError {
    #[error("COM initialization failed: {0}")]
    ComInit(String),
    #[error("no active media session found")]
    NoSession,
    #[error("seek is not supported by the current media player")]
    SeekUnsupported,
    #[error("media worker thread is unavailable")]
    BackendUnavailable,
    #[error("Windows media error in {context}: {message}")]
    WindowsApi {
        context: &'static str,
        message: String,
    },
}

#[derive(Debug, Clone)]
pub enum MediaCommandKind {
    TogglePlayPause,
    NextTrack,
    PreviousTrack,
    SeekSeconds {
        delta_seconds: i32,
        fallback: SeekFallback,
    },
}

pub trait MediaBackend: Send + Sync {
    fn execute(
        &self,
        target: MediaTarget,
        command: MediaCommandKind,
    ) -> BoxFuture<'_, Result<MediaState, MediaError>>;

    fn get_state(&self, target: MediaTarget) -> BoxFuture<'_, Result<MediaState, MediaError>>;

    fn list_sessions(&self) -> BoxFuture<'_, Result<Vec<MediaSessionInfo>, MediaError>>;
}

pub fn format_friendly_app_label(source_id: &str) -> String {
    let trimmed = source_id.trim();
    if trimmed.is_empty() {
        return "Media".to_owned();
    }
    // Handle UWP AUMID like "SpotifyAB.SpotifyMusic_zpdnekdrzrea0!Spotify"
    if let Some((_, app_part)) = trimmed.split_once('!')
        && !app_part.is_empty()
    {
        return app_part
            .strip_suffix(".exe")
            .or_else(|| app_part.strip_suffix(".EXE"))
            .unwrap_or(app_part)
            .to_owned();
    }
    let base = trimmed
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or(trimmed);
    base.strip_suffix(".exe")
        .or_else(|| base.strip_suffix(".EXE"))
        .unwrap_or(base)
        .to_owned()
}

pub fn media_source_matches(source_id: &str, configured_target: &str) -> bool {
    let src_lower = source_id.trim().to_lowercase();
    let cfg_lower = configured_target.trim().to_lowercase();
    if src_lower.is_empty() || cfg_lower.is_empty() {
        return false;
    }
    let cfg_stem = cfg_lower.strip_suffix(".exe").unwrap_or(&cfg_lower);
    let friendly_lower = format_friendly_app_label(source_id).to_lowercase();
    src_lower == cfg_lower
        || friendly_lower == cfg_lower
        || friendly_lower == cfg_stem
        || src_lower.contains(cfg_stem)
}

pub fn clamp_seek_ticks(
    current_pos_ticks: i64,
    start_ticks: i64,
    end_ticks: i64,
    delta_seconds: i32,
) -> i64 {
    const TICKS_PER_SECOND: i64 = 10_000_000;
    let delta_ticks = (delta_seconds as i64).saturating_mul(TICKS_PER_SECOND);
    let requested = current_pos_ticks.saturating_add(delta_ticks);
    let min_ticks = start_ticks.max(0);
    let max_ticks = end_ticks.max(min_ticks);
    requested.clamp(min_ticks, max_ticks)
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::sync::Mutex;

    pub struct MockMediaBackend {
        state: Mutex<MediaState>,
        sessions: Mutex<Vec<MediaSessionInfo>>,
        pub commands_log: Mutex<Vec<String>>,
    }

    impl MockMediaBackend {
        pub fn new(initial: MediaState, sessions: Vec<MediaSessionInfo>) -> Self {
            Self {
                state: Mutex::new(initial),
                sessions: Mutex::new(sessions),
                commands_log: Mutex::new(Vec::new()),
            }
        }
    }

    impl MediaBackend for MockMediaBackend {
        fn execute(
            &self,
            _target: MediaTarget,
            command: MediaCommandKind,
        ) -> BoxFuture<'_, Result<MediaState, MediaError>> {
            Box::pin(async move {
                let mut state = self
                    .state
                    .lock()
                    .map_err(|_| MediaError::BackendUnavailable)?;
                let mut log = self
                    .commands_log
                    .lock()
                    .map_err(|_| MediaError::BackendUnavailable)?;

                match command {
                    MediaCommandKind::TogglePlayPause => {
                        log.push("play_pause".to_owned());
                        state.status = match state.status {
                            PlaybackStatus::Playing => PlaybackStatus::Paused,
                            _ => PlaybackStatus::Playing,
                        };
                    }
                    MediaCommandKind::NextTrack => {
                        log.push("next".to_owned());
                    }
                    MediaCommandKind::PreviousTrack => {
                        log.push("prev".to_owned());
                    }
                    MediaCommandKind::SeekSeconds { delta_seconds, .. } => {
                        log.push(format!("seek:{delta_seconds}"));
                        if let (Some(pos), Some(dur)) = (state.position_secs, state.duration_secs) {
                            let next = (pos as i64 + delta_seconds as i64).clamp(0, dur as i64);
                            state.position_secs = Some(next as u64);
                        }
                    }
                }
                Ok(state.clone())
            })
        }

        fn get_state(&self, _target: MediaTarget) -> BoxFuture<'_, Result<MediaState, MediaError>> {
            Box::pin(async move {
                let state = self
                    .state
                    .lock()
                    .map_err(|_| MediaError::BackendUnavailable)?;
                Ok(state.clone())
            })
        }

        fn list_sessions(&self) -> BoxFuture<'_, Result<Vec<MediaSessionInfo>, MediaError>> {
            Box::pin(async move {
                let sessions = self
                    .sessions
                    .lock()
                    .map_err(|_| MediaError::BackendUnavailable)?;
                Ok(sessions.clone())
            })
        }
    }

    #[test]
    fn matches_aumid_and_exe_names() {
        assert_eq!(
            format_friendly_app_label("SpotifyAB.SpotifyMusic_zpdnekdrzrea0!Spotify"),
            "Spotify"
        );
        assert_eq!(format_friendly_app_label("Яндекс Музыка.exe"), "Яндекс Музыка");
        assert!(media_source_matches(
            "SpotifyAB.SpotifyMusic_zpdnekdrzrea0!Spotify",
            "spotify.exe"
        ));
        assert!(media_source_matches("Яндекс Музыка.exe", "яндекс музыка"));
    }

    #[test]
    fn clamps_seek_ticks_within_track_bounds() {
        let ten_sec = 10 * 10_000_000_i64;
        let dur = 120 * 10_000_000_i64;
        assert_eq!(clamp_seek_ticks(ten_sec, 0, dur, -20), 0);
        assert_eq!(clamp_seek_ticks(ten_sec, 0, dur, 200), dur);
        assert_eq!(clamp_seek_ticks(ten_sec, 0, dur, 15), 25 * 10_000_000_i64);
    }
}
