use crate::audio::{AudioTarget, normalize_process_name};
use crate::media::{DEFAULT_SEEK_SECONDS, MediaTarget, SeekFallback};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;

pub const DEFAULT_STEP: f32 = 0.02;
const MIN_STEP: f32 = 0.005;
const MAX_STEP: f32 = 0.50;
const MIN_SEEK_SECONDS: i32 = 1;
const MAX_SEEK_SECONDS: i32 = 300;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActionKind {
    Volume,
    PlayPause,
    PrevTrack,
    NextTrack,
    SeekBackward,
    SeekForward,
}

impl ActionKind {
    pub fn from_uuid(uuid: &str) -> Self {
        match uuid.trim().to_ascii_lowercase().as_str() {
            "com.custom.appmixer.playpause" => Self::PlayPause,
            "com.custom.appmixer.prevtrack" => Self::PrevTrack,
            "com.custom.appmixer.nexttrack" => Self::NextTrack,
            "com.custom.appmixer.seekback" => Self::SeekBackward,
            "com.custom.appmixer.seekforward" => Self::SeekForward,
            _ => Self::Volume,
        }
    }

    pub fn is_media(self) -> bool {
        !matches!(self, Self::Volume)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeyAction {
    #[default]
    ToggleMute,
    VolumeUp,
    VolumeDown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ActionSettings {
    pub target: String,
    pub step: f32,
    pub key_action: KeyAction,
}

impl Default for ActionSettings {
    fn default() -> Self {
        Self {
            target: "master".to_owned(),
            step: DEFAULT_STEP,
            key_action: KeyAction::ToggleMute,
        }
    }
}

impl ActionSettings {
    pub fn from_value(value: &Value) -> Self {
        if value.is_null() {
            return Self::default();
        }
        let mut parsed = serde_json::from_value::<Self>(value.clone()).unwrap_or_default();
        parsed.normalize();
        parsed
    }

    pub fn normalize(&mut self) {
        let trimmed = self.target.trim();
        if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("master") {
            self.target = "master".to_owned();
        } else if trimmed.eq_ignore_ascii_case("active_window")
            || trimmed.eq_ignore_ascii_case("activewindow")
        {
            self.target = "active_window".to_owned();
        } else {
            self.target = normalize_process_name(trimmed);
        }

        if !self.step.is_finite() || self.step <= 0.0 {
            self.step = DEFAULT_STEP;
        } else if self.step > 1.0 && self.step <= 100.0 {
            self.step = (self.step / 100.0).clamp(MIN_STEP, MAX_STEP);
        } else {
            self.step = self.step.clamp(MIN_STEP, MAX_STEP);
        }
    }

    pub fn audio_target(&self) -> AudioTarget {
        AudioTarget::parse(&self.target)
    }

    pub fn clamped_step(&self) -> f32 {
        if !self.step.is_finite() {
            DEFAULT_STEP
        } else {
            self.step.clamp(MIN_STEP, MAX_STEP)
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KnobMode {
    #[default]
    Seek,
    TrackSkip,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct MediaSettings {
    pub target: String,
    pub seek_seconds: i32,
    pub seek_fallback: SeekFallback,
    pub knob_mode: KnobMode,
}

impl Default for MediaSettings {
    fn default() -> Self {
        Self {
            target: "auto".to_owned(),
            seek_seconds: DEFAULT_SEEK_SECONDS,
            seek_fallback: SeekFallback::SmtcOnly,
            knob_mode: KnobMode::Seek,
        }
    }
}

impl MediaSettings {
    pub fn from_value(value: &Value) -> Self {
        if value.is_null() {
            return Self::default();
        }
        let mut parsed = serde_json::from_value::<Self>(value.clone()).unwrap_or_default();
        parsed.normalize();
        parsed
    }

    pub fn normalize(&mut self) {
        let trimmed = self.target.trim();
        if trimmed.is_empty()
            || trimmed.eq_ignore_ascii_case("auto")
            || trimmed.eq_ignore_ascii_case("current")
        {
            self.target = "auto".to_owned();
        } else {
            self.target = trimmed.to_lowercase();
        }

        if self.seek_seconds <= 0 {
            self.seek_seconds = DEFAULT_SEEK_SECONDS;
        } else {
            self.seek_seconds = self.seek_seconds.clamp(MIN_SEEK_SECONDS, MAX_SEEK_SECONDS);
        }
    }

    pub fn media_target(&self) -> MediaTarget {
        MediaTarget::parse(&self.target)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum ContextSettings {
    Volume(ActionSettings),
    Media(MediaSettings),
}

impl ContextSettings {
    pub fn from_action(kind: ActionKind, raw_settings: &Value) -> Self {
        if kind.is_media() {
            Self::Media(MediaSettings::from_value(raw_settings))
        } else {
            Self::Volume(ActionSettings::from_value(raw_settings))
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderedState {
    pub title: String,
    pub image_hash_key: String,
}

#[derive(Debug, Clone)]
pub struct ContextEntry {
    pub action: String,
    pub kind: ActionKind,
    #[allow(dead_code)]
    pub device: String,
    #[allow(dead_code)]
    pub controller: Option<String>,
    pub settings: ContextSettings,
    pub last_rendered: Option<RenderedState>,
}

#[derive(Debug, Default)]
pub struct ContextStore {
    entries: HashMap<String, ContextEntry>,
}

impl ContextStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn upsert_appear(
        &mut self,
        context: String,
        action: String,
        device: String,
        controller: Option<String>,
        raw_settings: &Value,
    ) -> (ActionKind, ContextSettings) {
        let kind = ActionKind::from_uuid(&action);
        let settings = ContextSettings::from_action(kind, raw_settings);
        self.entries.insert(
            context,
            ContextEntry {
                action,
                kind,
                device,
                controller,
                settings: settings.clone(),
                last_rendered: None,
            },
        );
        (kind, settings)
    }

    pub fn remove(&mut self, context: &str) -> bool {
        self.entries.remove(context).is_some()
    }

    pub fn update_settings(
        &mut self,
        context: &str,
        action: String,
        device: String,
        controller: Option<String>,
        raw_settings: &Value,
    ) -> (ActionKind, ContextSettings) {
        let kind = if !action.is_empty() {
            ActionKind::from_uuid(&action)
        } else {
            self.entries
                .get(context)
                .map(|e| e.kind)
                .unwrap_or(ActionKind::Volume)
        };
        let settings = ContextSettings::from_action(kind, raw_settings);

        if let Some(entry) = self.entries.get_mut(context) {
            entry.kind = kind;
            entry.settings = settings.clone();
            entry.last_rendered = None;
            if !action.is_empty() {
                entry.action = action;
            }
            if !device.is_empty() {
                entry.device = device;
            }
            if controller.is_some() {
                entry.controller = controller;
            }
        } else {
            self.entries.insert(
                context.to_owned(),
                ContextEntry {
                    action,
                    kind,
                    device,
                    controller,
                    settings: settings.clone(),
                    last_rendered: None,
                },
            );
        }
        (kind, settings)
    }

    pub fn get_or_seed_settings(
        &self,
        context: &str,
        action: &str,
        raw_settings: &Value,
    ) -> (ActionKind, ContextSettings) {
        if let Some(entry) = self.entries.get(context) {
            return (entry.kind, entry.settings.clone());
        }
        let kind = ActionKind::from_uuid(action);
        (kind, ContextSettings::from_action(kind, raw_settings))
    }

    pub fn get_action_and_kind(&self, context: &str, fallback_action: &str) -> (String, ActionKind) {
        if let Some(entry) = self.entries.get(context) {
            let uuid = if entry.action.is_empty() {
                fallback_action.to_owned()
            } else {
                entry.action.clone()
            };
            return (uuid, entry.kind);
        }
        (
            fallback_action.to_owned(),
            ActionKind::from_uuid(fallback_action),
        )
    }

    pub fn should_render(&mut self, context: &str, candidate: &RenderedState) -> bool {
        let Some(entry) = self.entries.get_mut(context) else {
            return true;
        };
        if entry.last_rendered.as_ref() == Some(candidate) {
            return false;
        }
        entry.last_rendered = Some(candidate.clone());
        true
    }

    pub fn visible_contexts(&self) -> Vec<(String, ActionKind, ContextSettings)> {
        self.entries
            .iter()
            .map(|(ctx, entry)| (ctx.clone(), entry.kind, entry.settings.clone()))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn settings_normalize_and_default_safely() {
        let empty = ActionSettings::from_value(&json!({}));
        assert_eq!(empty.target, "master");
        assert!((empty.step - DEFAULT_STEP).abs() < 1e-6);
        assert_eq!(empty.key_action, KeyAction::ToggleMute);

        let custom = ActionSettings::from_value(&json!({
            "target": "  Яндекс Музыка.EXE ",
            "step": 0.05,
            "keyAction": "volume_up"
        }));
        assert_eq!(custom.target, "яндекс музыка.exe");
        assert!((custom.step - 0.05).abs() < 1e-6);
        assert_eq!(custom.key_action, KeyAction::VolumeUp);

        let clamped = ActionSettings::from_value(&json!({
            "target": "active_window",
            "step": 99.0
        }));
        assert_eq!(clamped.target, "active_window");
        assert!((clamped.step - MAX_STEP).abs() < 1e-6);
    }

    #[test]
    fn media_settings_normalize_and_clamp() {
        let def = MediaSettings::from_value(&json!({}));
        assert_eq!(def.target, "auto");
        assert_eq!(def.seek_seconds, DEFAULT_SEEK_SECONDS);
        assert_eq!(def.seek_fallback, SeekFallback::SmtcOnly);

        let custom = MediaSettings::from_value(&json!({
            "target": "  Spotify.exe ",
            "seekSeconds": 999,
            "seekFallback": "arrow_keys",
            "knobMode": "track_skip"
        }));
        assert_eq!(custom.target, "spotify.exe");
        assert_eq!(custom.seek_seconds, MAX_SEEK_SECONDS);
        assert_eq!(custom.seek_fallback, SeekFallback::ArrowKeys);
        assert_eq!(custom.knob_mode, KnobMode::TrackSkip);
    }

    #[test]
    fn context_store_deduplicates_render_updates() {
        let mut store = ContextStore::new();
        store.upsert_appear(
            "ctx-1".to_owned(),
            "com.custom.appmixer.volume".to_owned(),
            "dev-1".to_owned(),
            Some("Knob".to_owned()),
            &json!({"target": "discord.exe", "step": 0.05}),
        );

        let r1 = RenderedState {
            title: "discord\n50%".to_owned(),
            image_hash_key: "discord.exe:50:false:true".to_owned(),
        };
        assert!(store.should_render("ctx-1", &r1));
        assert!(!store.should_render("ctx-1", &r1));

        store.update_settings(
            "ctx-1",
            "com.custom.appmixer.volume".to_owned(),
            "dev-1".to_owned(),
            None,
            &json!({"target": "master", "step": 0.02}),
        );
        assert!(store.should_render("ctx-1", &r1));
    }
}
