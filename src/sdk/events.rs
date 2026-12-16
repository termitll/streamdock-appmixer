use serde::Deserialize;
use serde_json::{Map, Value};

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Coordinates {
    pub column: i32,
    pub row: i32,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct AppearancePayload {
    pub settings: Value,
    pub coordinates: Option<Coordinates>,
    pub controller: Option<String>,
    pub state: Option<u32>,
    pub is_in_multi_action: Option<bool>,
    #[serde(flatten)]
    #[allow(dead_code)]
    pub extra: Map<String, Value>,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct SettingsPayload {
    pub settings: Value,
    pub coordinates: Option<Coordinates>,
    pub controller: Option<String>,
    pub is_in_multi_action: Option<bool>,
    #[serde(flatten)]
    #[allow(dead_code)]
    pub extra: Map<String, Value>,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct DialRotatePayload {
    pub settings: Value,
    pub coordinates: Option<Coordinates>,
    pub controller: Option<String>,
    pub ticks: i32,
    pub pressed: bool,
    #[serde(flatten)]
    #[allow(dead_code)]
    pub extra: Map<String, Value>,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct DialButtonPayload {
    pub settings: Value,
    pub coordinates: Option<Coordinates>,
    pub controller: Option<String>,
    #[serde(flatten)]
    #[allow(dead_code)]
    pub extra: Map<String, Value>,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct KeyPayload {
    pub settings: Value,
    pub coordinates: Option<Coordinates>,
    pub state: Option<u32>,
    pub user_desired_state: Option<u32>,
    pub is_in_multi_action: Option<bool>,
    #[serde(flatten)]
    #[allow(dead_code)]
    pub extra: Map<String, Value>,
}

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub enum IncomingEvent {
    WillAppear {
        action: String,
        context: String,
        device: String,
        payload: AppearancePayload,
    },
    WillDisappear {
        action: String,
        context: String,
        device: String,
        payload: AppearancePayload,
    },
    DidReceiveSettings {
        action: String,
        context: String,
        device: String,
        payload: SettingsPayload,
    },
    DidReceiveGlobalSettings {
        settings: Value,
    },
    DialRotate {
        action: String,
        context: String,
        device: String,
        payload: DialRotatePayload,
    },
    DialDown {
        action: String,
        context: String,
        device: String,
        payload: DialButtonPayload,
    },
    DialUp {
        action: String,
        context: String,
        device: String,
        payload: DialButtonPayload,
    },
    KeyDown {
        action: String,
        context: String,
        device: String,
        payload: KeyPayload,
    },
    KeyUp {
        action: String,
        context: String,
        device: String,
        payload: KeyPayload,
    },
    SendToPlugin {
        action: String,
        context: String,
        payload: Value,
    },
    PropertyInspectorDidAppear {
        action: String,
        context: String,
        device: String,
    },
    PropertyInspectorDidDisappear {
        action: String,
        context: String,
        device: String,
    },
    DeviceDidConnect {
        device: String,
        device_info: Value,
    },
    DeviceDidDisconnect {
        device: String,
    },
    TitleParametersDidChange {
        action: String,
        context: String,
        device: String,
    },
    SystemDidWakeUp,
    /// Fallback for unknown events or events whose payload deviated from standard SDK schema.
    Unknown {
        event: String,
        raw: Value,
        parse_note: Option<String>,
    },
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Envelope {
    event: String,
    #[serde(default)]
    action: String,
    #[serde(default)]
    context: String,
    #[serde(default)]
    device: String,
    #[serde(default)]
    payload: Value,
    #[serde(default)]
    device_info: Value,
}

impl IncomingEvent {
    pub fn from_raw_json(text: &str) -> Result<Self, serde_json::Error> {
        let raw: Value = serde_json::from_str(text)?;
        Ok(Self::from_value(raw))
    }

    pub fn from_value(raw: Value) -> Self {
        let env: Envelope = match serde_json::from_value(raw.clone()) {
            Ok(env) => env,
            Err(err) => {
                let event_name = raw
                    .get("event")
                    .and_then(Value::as_str)
                    .unwrap_or("<missing>")
                    .to_owned();
                return Self::Unknown {
                    event: event_name,
                    raw,
                    parse_note: Some(format!("envelope parse error: {err}")),
                };
            }
        };

        match env.event.as_str() {
            "willAppear" => parse_payload(env.event, raw, env.payload, |payload| Self::WillAppear {
                action: env.action,
                context: env.context,
                device: env.device,
                payload,
            }),
            "willDisappear" => {
                parse_payload(env.event, raw, env.payload, |payload| Self::WillDisappear {
                    action: env.action,
                    context: env.context,
                    device: env.device,
                    payload,
                })
            }
            "didReceiveSettings" => {
                parse_payload(env.event, raw, env.payload, |payload| {
                    Self::DidReceiveSettings {
                        action: env.action,
                        context: env.context,
                        device: env.device,
                        payload,
                    }
                })
            }
            "didReceiveGlobalSettings" => Self::DidReceiveGlobalSettings {
                settings: env
                    .payload
                    .get("settings")
                    .cloned()
                    .unwrap_or(Value::Null),
            },
            "dialRotate" => parse_payload(env.event, raw, env.payload, |payload| Self::DialRotate {
                action: env.action,
                context: env.context,
                device: env.device,
                payload,
            }),
            "dialDown" => parse_payload(env.event, raw, env.payload, |payload| Self::DialDown {
                action: env.action,
                context: env.context,
                device: env.device,
                payload,
            }),
            "dialUp" => parse_payload(env.event, raw, env.payload, |payload| Self::DialUp {
                action: env.action,
                context: env.context,
                device: env.device,
                payload,
            }),
            "keyDown" => parse_payload(env.event, raw, env.payload, |payload| Self::KeyDown {
                action: env.action,
                context: env.context,
                device: env.device,
                payload,
            }),
            "keyUp" => parse_payload(env.event, raw, env.payload, |payload| Self::KeyUp {
                action: env.action,
                context: env.context,
                device: env.device,
                payload,
            }),
            "sendToPlugin" => Self::SendToPlugin {
                action: env.action,
                context: env.context,
                payload: env.payload,
            },
            "propertyInspectorDidAppear" => Self::PropertyInspectorDidAppear {
                action: env.action,
                context: env.context,
                device: env.device,
            },
            "propertyInspectorDidDisappear" => Self::PropertyInspectorDidDisappear {
                action: env.action,
                context: env.context,
                device: env.device,
            },
            "deviceDidConnect" => Self::DeviceDidConnect {
                device: env.device,
                device_info: env.device_info,
            },
            "deviceDidDisconnect" => Self::DeviceDidDisconnect { device: env.device },
            "titleParametersDidChange" => Self::TitleParametersDidChange {
                action: env.action,
                context: env.context,
                device: env.device,
            },
            "systemDidWakeUp" => Self::SystemDidWakeUp,
            _ => Self::Unknown {
                event: env.event,
                raw,
                parse_note: None,
            },
        }
    }
}

fn parse_payload<T, F>(event: String, raw: Value, payload: Value, build: F) -> IncomingEvent
where
    T: for<'de> Deserialize<'de>,
    F: FnOnce(T) -> IncomingEvent,
{
    let payload_val = if payload.is_null() {
        Value::Object(Map::new())
    } else {
        payload
    };
    match serde_json::from_value::<T>(payload_val) {
        Ok(parsed) => build(parsed),
        Err(err) => IncomingEvent::Unknown {
            event,
            raw,
            parse_note: Some(format!("payload parse error: {err}")),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_dial_rotate_and_unknown_without_panicking() {
        let rotate = r#"{
            "action": "com.custom.appmixer.volume",
            "event": "dialRotate",
            "context": "ctx-1",
            "device": "dev-1",
            "payload": {
                "controller": "Encoder",
                "coordinates": { "column": 0, "row": 0 },
                "ticks": -3,
                "pressed": false,
                "settings": {}
            }
        }"#;
        let ev = IncomingEvent::from_raw_json(rotate).expect("valid JSON");
        match ev {
            IncomingEvent::DialRotate { payload, .. } => {
                assert_eq!(payload.ticks, -3);
                assert!(!payload.pressed);
            }
            other => panic!("unexpected variant: {other:?}"),
        }

        let unknown = r#"{"event":"encoderRotate","payload":{"delta":1}}"#;
        let ev2 = IncomingEvent::from_raw_json(unknown).expect("valid JSON");
        match ev2 {
            IncomingEvent::Unknown { event, .. } => assert_eq!(event, "encoderRotate"),
            other => panic!("unexpected variant: {other:?}"),
        }
    }
}
