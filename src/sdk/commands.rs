use serde::Serialize;
use serde_json::Value;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RegisterCommand {
    pub event: String,
    pub uuid: String,
}

impl RegisterCommand {
    pub fn new(event: impl Into<String>, uuid: impl Into<String>) -> Self {
        Self {
            event: event.into(),
            uuid: uuid.into(),
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "lowercase")]
#[allow(dead_code)]
pub enum TargetSurface {
    Hardware,
    Software,
    Both,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "event", rename_all = "camelCase")]
#[allow(dead_code)]
pub enum OutgoingCommand {
    SetTitle {
        context: String,
        payload: SetTitlePayload,
    },
    SetImage {
        context: String,
        payload: SetImagePayload,
    },
    SetFeedback {
        context: String,
        payload: Value,
    },
    SetSettings {
        context: String,
        payload: Value,
    },
    SendToPropertyInspector {
        action: String,
        context: String,
        payload: Value,
    },
    LogMessage {
        payload: LogMessagePayload,
    },
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetTitlePayload {
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<TargetSurface>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state: Option<u32>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetImagePayload {
    pub image: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<TargetSurface>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state: Option<u32>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LogMessagePayload {
    pub message: String,
}

impl OutgoingCommand {
    pub fn set_title(context: impl Into<String>, title: impl Into<String>) -> Self {
        Self::SetTitle {
            context: context.into(),
            payload: SetTitlePayload {
                title: title.into(),
                target: None,
                state: None,
            },
        }
    }

    pub fn set_image(context: impl Into<String>, image_data_uri: impl Into<String>) -> Self {
        Self::SetImage {
            context: context.into(),
            payload: SetImagePayload {
                image: image_data_uri.into(),
                target: None,
                state: None,
            },
        }
    }

    pub fn send_to_pi(
        action: impl Into<String>,
        context: impl Into<String>,
        payload: Value,
    ) -> Self {
        Self::SendToPropertyInspector {
            action: action.into(),
            context: context.into(),
            payload,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serializes_register_command() {
        let cmd = RegisterCommand::new("registerPlugin", "com.custom.appmixer");
        let json = serde_json::to_string(&cmd).expect("serialize");
        assert_eq!(
            json,
            r#"{"event":"registerPlugin","uuid":"com.custom.appmixer"}"#
        );
    }

    #[test]
    fn serializes_set_title_command() {
        let cmd = OutgoingCommand::set_title("ctx-1", "50%");
        let json = serde_json::to_string(&cmd).expect("serialize");
        assert_eq!(
            json,
            r#"{"event":"setTitle","context":"ctx-1","payload":{"title":"50%"}}"#
        );
    }
}
