//! The one error shape every command rejects with: `{code, field?, message?}` (ui/settings/ipc.ts).
//! Messages are fixed texts. They never carry a key, a path, captured content or a serde error
//! (serde errors can quote the offending value).

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IpcError {
    pub code: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

impl IpcError {
    pub fn new(code: &str) -> Self {
        Self { code: code.to_string(), field: None, message: None }
    }
    pub fn with_message(code: &str, message: impl Into<String>) -> Self {
        Self { code: code.to_string(), field: None, message: Some(message.into()) }
    }
    pub fn with_field(code: &str, field: &str) -> Self {
        Self { code: code.to_string(), field: Some(field.to_string()), message: None }
    }
    pub fn bad_args(cmd: &str) -> Self {
        Self::with_message("bad_args", format!("invalid arguments for {}", clip(cmd)))
    }
    pub fn unknown_command(cmd: &str) -> Self {
        Self::with_message("unknown_command", format!("unknown command {}", clip(cmd)))
    }
    pub fn internal() -> Self {
        Self::with_message("internal", "internal error")
    }
}

/// Command names come from the page; cut them so an error never echoes a huge string.
fn clip(s: &str) -> String {
    s.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '_').take(48).collect()
}

impl std::fmt::Display for IpcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.code)
    }
}

impl std::error::Error for IpcError {}

pub type IpcResult<T> = Result<T, IpcError>;
