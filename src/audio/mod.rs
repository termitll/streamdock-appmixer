#[cfg(windows)]
pub mod windows;

use serde::{Deserialize, Serialize};
use std::future::Future;
use std::pin::Pin;
use thiserror::Error;

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AudioTarget {
    Master,
    ActiveWindow,
    Process(String),
}

impl AudioTarget {
    pub fn parse(raw: &str) -> Self {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("master") {
            Self::Master
        } else if trimmed.eq_ignore_ascii_case("active_window")
            || trimmed.eq_ignore_ascii_case("activewindow")
        {
            Self::ActiveWindow
        } else {
            Self::Process(normalize_process_name(trimmed))
        }
    }

    pub fn as_key(&self) -> String {
        match self {
            Self::Master => "master".to_owned(),
            Self::ActiveWindow => "active_window".to_owned(),
            Self::Process(name) => name.clone(),
        }
    }

    #[allow(dead_code)]
    pub fn display_label(&self) -> String {
        match self {
            Self::Master => "Master".to_owned(),
            Self::ActiveWindow => "Active".to_owned(),
            Self::Process(name) => strip_exe_suffix(name).to_owned(),
        }
    }
}

pub fn normalize_process_name(raw: &str) -> String {
    let trimmed = raw.trim().to_lowercase();
    if trimmed.is_empty() {
        return String::new();
    }
    trimmed
}

pub fn strip_exe_suffix(name: &str) -> &str {
    name.strip_suffix(".exe")
        .or_else(|| name.strip_suffix(".EXE"))
        .unwrap_or(name)
}

pub fn process_names_match(process_exe: &str, configured_target: &str) -> bool {
    let exe_lower = process_exe.trim().to_lowercase();
    let target_lower = configured_target.trim().to_lowercase();
    if exe_lower.is_empty() || target_lower.is_empty() {
        return false;
    }
    exe_lower == target_lower || strip_exe_suffix(&exe_lower) == strip_exe_suffix(&target_lower)
}

/// Clamps volume strictly into `0.0..=1.0`, guarding against NaN/Inf and minor IEEE-754 drift.
pub fn clamp_volume(value: f32) -> f32 {
    if !value.is_finite() {
        return 0.0;
    }
    let clamped = value.clamp(0.0, 1.0);
    (clamped * 10_000.0).round() / 10_000.0
}

pub fn apply_volume_delta(current: f32, delta: f32) -> f32 {
    if !delta.is_finite() {
        return clamp_volume(current);
    }
    clamp_volume(clamp_volume(current) + delta)
}

pub fn volume_to_percent(volume: f32) -> u8 {
    let clamped = clamp_volume(volume);
    (clamped * 100.0).round().clamp(0.0, 100.0) as u8
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VolumeState {
    pub target_label: String,
    pub resolved_process: Option<String>,
    pub volume: f32,
    pub muted: bool,
}

impl VolumeState {
    pub fn percent(&self) -> u8 {
        volume_to_percent(self.volume)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioSessionInfo {
    pub process_name: String,
    pub display_name: Option<String>,
    pub session_count: usize,
    pub volume_percent: u8,
    pub muted: bool,
    pub is_active: bool,
}

#[derive(Debug, Clone, Error)]
pub enum AudioError {
    #[error("COM initialization failed: {0}")]
    ComInit(String),
    #[error("no default audio output device available: {0}")]
    NoDefaultDevice(String),
    #[error("no active audio session found for target '{0}'")]
    SessionNotFound(String),
    #[error("no foreground window process found")]
    NoForegroundWindow,
    #[error("audio worker thread is unavailable")]
    BackendUnavailable,
    #[error("Windows audio API error in {context} (HRESULT 0x{code:08X}): {message}")]
    WindowsApi {
        context: &'static str,
        code: u32,
        message: String,
    },
}

pub trait AudioBackend: Send + Sync {
    fn adjust_volume(
        &self,
        target: AudioTarget,
        delta: f32,
    ) -> BoxFuture<'_, Result<VolumeState, AudioError>>;

    #[allow(dead_code)]
    fn set_volume(
        &self,
        target: AudioTarget,
        level: f32,
    ) -> BoxFuture<'_, Result<VolumeState, AudioError>>;

    fn toggle_mute(&self, target: AudioTarget) -> BoxFuture<'_, Result<VolumeState, AudioError>>;

    fn get_state(&self, target: AudioTarget) -> BoxFuture<'_, Result<VolumeState, AudioError>>;

    fn list_sessions(&self) -> BoxFuture<'_, Result<Vec<AudioSessionInfo>, AudioError>>;
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::Mutex;

    pub struct MockAudioBackend {
        states: Mutex<HashMap<String, VolumeState>>,
        sessions: Mutex<Vec<AudioSessionInfo>>,
    }

    impl MockAudioBackend {
        pub fn new(initial: Vec<(&str, f32, bool)>, sessions: Vec<AudioSessionInfo>) -> Self {
            let mut map = HashMap::new();
            for (key, vol, muted) in initial {
                map.insert(
                    key.to_lowercase(),
                    VolumeState {
                        target_label: key.to_owned(),
                        resolved_process: Some(key.to_owned()),
                        volume: clamp_volume(vol),
                        muted,
                    },
                );
            }
            Self {
                states: Mutex::new(map),
                sessions: Mutex::new(sessions),
            }
        }
    }

    impl AudioBackend for MockAudioBackend {
        fn adjust_volume(
            &self,
            target: AudioTarget,
            delta: f32,
        ) -> BoxFuture<'_, Result<VolumeState, AudioError>> {
            Box::pin(async move {
                let key = target.as_key();
                let mut guard = self
                    .states
                    .lock()
                    .map_err(|_| AudioError::BackendUnavailable)?;
                let state = guard
                    .get_mut(&key)
                    .ok_or_else(|| AudioError::SessionNotFound(key.clone()))?;
                state.volume = apply_volume_delta(state.volume, delta);
                Ok(state.clone())
            })
        }

        fn set_volume(
            &self,
            target: AudioTarget,
            level: f32,
        ) -> BoxFuture<'_, Result<VolumeState, AudioError>> {
            Box::pin(async move {
                let key = target.as_key();
                let mut guard = self
                    .states
                    .lock()
                    .map_err(|_| AudioError::BackendUnavailable)?;
                let state = guard
                    .get_mut(&key)
                    .ok_or_else(|| AudioError::SessionNotFound(key.clone()))?;
                state.volume = clamp_volume(level);
                Ok(state.clone())
            })
        }

        fn toggle_mute(
            &self,
            target: AudioTarget,
        ) -> BoxFuture<'_, Result<VolumeState, AudioError>> {
            Box::pin(async move {
                let key = target.as_key();
                let mut guard = self
                    .states
                    .lock()
                    .map_err(|_| AudioError::BackendUnavailable)?;
                let state = guard
                    .get_mut(&key)
                    .ok_or_else(|| AudioError::SessionNotFound(key.clone()))?;
                state.muted = !state.muted;
                Ok(state.clone())
            })
        }

        fn get_state(&self, target: AudioTarget) -> BoxFuture<'_, Result<VolumeState, AudioError>> {
            Box::pin(async move {
                let key = target.as_key();
                let guard = self
                    .states
                    .lock()
                    .map_err(|_| AudioError::BackendUnavailable)?;
                guard
                    .get(&key)
                    .cloned()
                    .ok_or(AudioError::SessionNotFound(key))
            })
        }

        fn list_sessions(&self) -> BoxFuture<'_, Result<Vec<AudioSessionInfo>, AudioError>> {
            Box::pin(async move {
                let guard = self
                    .sessions
                    .lock()
                    .map_err(|_| AudioError::BackendUnavailable)?;
                Ok(guard.clone())
            })
        }
    }

    #[test]
    fn volume_clamps_strictly_within_unit_interval() {
        assert_eq!(clamp_volume(-0.5), 0.0);
        assert_eq!(clamp_volume(1.8), 1.0);
        assert_eq!(clamp_volume(f32::NAN), 0.0);
        assert_eq!(clamp_volume(f32::INFINITY), 0.0);
        assert_eq!(apply_volume_delta(0.95, 0.20), 1.0);
        assert_eq!(apply_volume_delta(0.05, -0.20), 0.0);
        assert_eq!(apply_volume_delta(0.10, 0.20), 0.3);
        assert_eq!(volume_to_percent(0.355), 36);
    }

    #[test]
    fn parses_targets_and_matches_process_names() {
        assert_eq!(AudioTarget::parse("master"), AudioTarget::Master);
        assert_eq!(AudioTarget::parse("MASTER"), AudioTarget::Master);
        assert_eq!(AudioTarget::parse("active_window"), AudioTarget::ActiveWindow);
        assert_eq!(
            AudioTarget::parse("  Discord.EXE "),
            AudioTarget::Process("discord.exe".to_owned())
        );
        assert!(process_names_match("Discord.exe", "discord.exe"));
        assert!(process_names_match("Discord.exe", "discord"));
        assert!(process_names_match("Яндекс Музыка.exe", "яндекс музыка.exe"));
        assert!(process_names_match("Яндекс Музыка.exe", "яндекс музыка"));
        assert!(!process_names_match("chrome.exe", "discord.exe"));
    }

    #[tokio::test]
    async fn mock_backend_adjusts_and_toggles_mute() {
        let backend = MockAudioBackend::new(vec![("master", 0.50, false)], vec![]);
        let s1 = backend
            .adjust_volume(AudioTarget::Master, 0.65)
            .await
            .expect("adjust up");
        assert_eq!(s1.volume, 1.0);
        assert_eq!(s1.percent(), 100);

        let s2 = backend
            .toggle_mute(AudioTarget::Master)
            .await
            .expect("toggle mute");
        assert!(s2.muted);
    }
}
