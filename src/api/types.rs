//! Plain data types shared by the API client, the agent loop, and session storage.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// One conversation turn in the Messages API format. `content` holds raw content blocks
/// (`text`, `tool_use`, `tool_result`) so the exact shape the API returned is preserved.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Message {
    pub role: String,
    pub content: Vec<Value>,
}

impl Message {
    pub fn user_text(text: impl Into<String>) -> Message {
        Message {
            role: "user".into(),
            content: vec![serde_json::json!({"type": "text", "text": text.into()})],
        }
    }
}

/// Token counts reported by the API.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    #[serde(default)]
    pub input_tokens: u64,
    #[serde(default)]
    pub output_tokens: u64,
    #[serde(default)]
    pub cache_creation_input_tokens: u64,
    #[serde(default)]
    pub cache_read_input_tokens: u64,
}

impl Usage {
    pub fn add(&mut self, other: &Usage) {
        self.input_tokens += other.input_tokens;
        self.output_tokens += other.output_tokens;
        self.cache_creation_input_tokens += other.cache_creation_input_tokens;
        self.cache_read_input_tokens += other.cache_read_input_tokens;
    }
}

/// A finished streamed response.
#[derive(Debug, Clone)]
pub struct Completion {
    pub content: Vec<Value>,
    pub stop_reason: Option<String>,
    pub usage: Usage,
}
