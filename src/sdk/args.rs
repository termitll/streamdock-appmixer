use serde::Deserialize;
use serde_json::{Map, Value};
use std::ffi::OsString;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum ArgsError {
    #[error("missing required argument: {0}")]
    MissingRequired(&'static str),
    #[error("missing value for flag: {0}")]
    MissingValue(String),
    #[error("invalid port value '{value}': {reason}")]
    InvalidPort { value: String, reason: String },
}

#[derive(Debug, Clone)]
pub enum LaunchMode {
    Plugin(Box<PluginArgs>),
    TestAudio(TestAudioArgs),
    Help,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct TestAudioArgs {
    pub target: Option<String>,
    pub delta: Option<f32>,
    pub toggle_mute: bool,
}

#[derive(Debug, Clone)]
pub struct PluginArgs {
    pub port: u16,
    pub plugin_uuid: String,
    pub register_event: String,
    #[allow(dead_code)]
    pub info_raw: String,
    pub info: Option<HostInfo>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct HostInfo {
    pub application: Option<ApplicationInfo>,
    pub plugin: Option<PluginInfo>,
    pub device_pixel_ratio: Option<f64>,
    pub colors: Option<Value>,
    pub devices: Vec<Value>,
    #[serde(flatten)]
    #[allow(dead_code)]
    pub extra: Map<String, Value>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ApplicationInfo {
    pub font: Option<String>,
    pub language: Option<String>,
    pub platform: Option<String>,
    pub platform_version: Option<String>,
    pub version: Option<String>,
    #[serde(flatten)]
    #[allow(dead_code)]
    pub extra: Map<String, Value>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PluginInfo {
    pub uuid: Option<String>,
    pub version: Option<String>,
    #[serde(flatten)]
    #[allow(dead_code)]
    pub extra: Map<String, Value>,
}

pub fn parse_launch_args<I>(args: I) -> Result<LaunchMode, ArgsError>
where
    I: IntoIterator<Item = OsString>,
{
    let raw_args: Vec<String> = args
        .into_iter()
        .map(|os| os.to_string_lossy().into_owned())
        .collect();

    let mut port: Option<u16> = None;
    let mut plugin_uuid: Option<String> = None;
    let mut register_event: Option<String> = None;
    let mut info_raw: Option<String> = None;
    let mut is_test_audio = false;
    let mut test_audio = TestAudioArgs::default();

    let mut idx = 1; // skip executable path
    while idx < raw_args.len() {
        let arg = raw_args[idx].as_str();

        if arg == "--test-audio" {
            is_test_audio = true;
            idx += 1;
            continue;
        }
        if arg == "--toggle-mute" {
            test_audio.toggle_mute = true;
            idx += 1;
            continue;
        }
        if arg == "--help" || arg == "-h" {
            return Ok(LaunchMode::Help);
        }

        if let Some((flag, inline_val)) = split_flag(arg) {
            let normalized = flag.trim_start_matches('-').to_ascii_lowercase();
            let value = match inline_val {
                Some(v) => v.to_owned(),
                None => {
                    idx += 1;
                    if idx >= raw_args.len() {
                        return Err(ArgsError::MissingValue(flag.to_owned()));
                    }
                    raw_args[idx].clone()
                }
            };

            match normalized.as_str() {
                "port" => {
                    let parsed = value.parse::<u16>().map_err(|e| ArgsError::InvalidPort {
                        value: value.clone(),
                        reason: e.to_string(),
                    })?;
                    port = Some(parsed);
                }
                "pluginuuid" | "plugin_uuid" => {
                    plugin_uuid = Some(value);
                }
                "registerevent" | "register_event" => {
                    register_event = Some(value);
                }
                "info" => {
                    info_raw = Some(value);
                }
                "target" => {
                    test_audio.target = Some(value);
                }
                "delta" => {
                    let parsed = value.parse::<f32>().map_err(|e| ArgsError::InvalidPort {
                        value: value.clone(),
                        reason: format!("invalid delta float: {e}"),
                    })?;
                    test_audio.delta = Some(parsed);
                }
                _ => {
                    // Ignore unknown flags gracefully so extra host flags don't break startup.
                }
            }
        }

        idx += 1;
    }

    if is_test_audio {
        return Ok(LaunchMode::TestAudio(test_audio));
    }

    let port = port.ok_or(ArgsError::MissingRequired("-port"))?;
    let plugin_uuid = plugin_uuid.ok_or(ArgsError::MissingRequired("-pluginUUID"))?;
    let register_event = register_event.ok_or(ArgsError::MissingRequired("-registerEvent"))?;
    let info_raw = info_raw.unwrap_or_default();
    let info = if info_raw.is_empty() {
        None
    } else {
        serde_json::from_str::<HostInfo>(&info_raw).ok()
    };

    Ok(LaunchMode::Plugin(Box::new(PluginArgs {
        port,
        plugin_uuid,
        register_event,
        info_raw,
        info,
    })))
}

fn split_flag(arg: &str) -> Option<(&str, Option<&str>)> {
    if !arg.starts_with('-') {
        return None;
    }
    match arg.split_once('=') {
        Some((flag, val)) => Some((flag, Some(val))),
        None => Some((arg, None)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn os_vec(items: &[&str]) -> Vec<OsString> {
        items.iter().map(OsString::from).collect()
    }

    #[test]
    fn parses_standard_stream_dock_args() {
        let mode = parse_launch_args(os_vec(&[
            "plugin.exe",
            "-port",
            "28196",
            "-pluginUUID",
            "com.custom.appmixer",
            "-registerEvent",
            "registerPlugin",
            "-info",
            r#"{"application":{"platform":"windows","version":"3.10"},"devices":[]}"#,
        ]))
        .expect("should parse standard args");

        match mode {
            LaunchMode::Plugin(args) => {
                assert_eq!(args.port, 28196);
                assert_eq!(args.plugin_uuid, "com.custom.appmixer");
                assert_eq!(args.register_event, "registerPlugin");
                assert!(args.info.is_some());
            }
            _ => panic!("expected LaunchMode::Plugin"),
        }
    }

    #[test]
    fn parses_test_audio_mode() {
        let mode = parse_launch_args(os_vec(&["plugin.exe", "--test-audio"]))
            .expect("should parse --test-audio");
        assert!(matches!(
            mode,
            LaunchMode::TestAudio(TestAudioArgs {
                target: None,
                delta: None,
                toggle_mute: false,
            })
        ));

        let mode2 = parse_launch_args(os_vec(&[
            "plugin.exe",
            "--test-audio",
            "--target",
            "master",
            "--delta",
            "-0.05",
            "--toggle-mute",
        ]))
        .expect("should parse --test-audio with flags");
        match mode2 {
            LaunchMode::TestAudio(args) => {
                assert_eq!(args.target.as_deref(), Some("master"));
                assert_eq!(args.delta, Some(-0.05));
                assert!(args.toggle_mute);
            }
            _ => panic!("expected TestAudio"),
        }
    }

    #[test]
    fn tolerates_malformed_info_json() {
        let mode = parse_launch_args(os_vec(&[
            "plugin.exe",
            "-port=12345",
            "--pluginUUID=abc",
            "-registerEvent",
            "registerPlugin",
            "-info",
            "{not-valid-json",
        ]))
        .expect("should still succeed if -info JSON is unexpected");

        match mode {
            LaunchMode::Plugin(args) => {
                assert_eq!(args.port, 12345);
                assert!(args.info.is_none());
            }
            _ => panic!("expected LaunchMode::Plugin"),
        }
    }
}
