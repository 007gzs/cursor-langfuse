use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Cursor hook stdin payload. Fields vary by hook event; all are optional.
#[derive(Debug, Clone, Deserialize)]
pub struct HookInput {
    pub hook_event_name: Option<String>,
    pub conversation_id: Option<String>,
    pub session_id: Option<String>,
    pub generation_id: Option<String>,
    pub model: Option<String>,
    /// Structured model id when available (Cursor common schema).
    pub model_id: Option<String>,
    /// Selected model parameters (thinking / context / effort, etc.).
    pub model_params: Option<Vec<ModelParam>>,
    pub prompt: Option<String>,
    pub text: Option<String>,
    pub command: Option<String>,
    pub cwd: Option<String>,
    pub output: Option<String>,
    pub duration: Option<f64>,
    pub duration_ms: Option<f64>,
    pub file_path: Option<String>,
    pub edits: Option<Vec<Edit>>,
    pub attachments: Option<Vec<Attachment>>,
    pub tool_name: Option<String>,
    pub tool_input: Option<Value>,
    pub result_json: Option<Value>,
    pub url: Option<String>,
    pub status: Option<String>,
    pub loop_count: Option<f64>,
    pub workspace_roots: Option<Vec<String>>,
    pub cursor_version: Option<String>,
    pub user_email: Option<String>,
    /// Path to the conversation transcript JSONL (Cursor may send this on Windows).
    pub transcript_path: Option<String>,
    /// preCompact: context window usage percent (0-100).
    pub context_usage_percent: Option<f64>,
    /// preCompact: current context token count.
    pub context_tokens: Option<f64>,
    /// preCompact: max context window size in tokens.
    pub context_window_size: Option<f64>,
    pub message_count: Option<f64>,
    pub messages_to_compact: Option<f64>,
    pub is_first_compaction: Option<bool>,
    pub trigger: Option<String>,
    /// Optional usage object if Cursor adds it later (or via unofficial payloads).
    pub usage: Option<Value>,
    pub token_usage: Option<Value>,
    pub input_tokens: Option<f64>,
    pub output_tokens: Option<f64>,
    pub prompt_tokens: Option<f64>,
    pub completion_tokens: Option<f64>,
    pub total_tokens: Option<f64>,
    pub cost_usd: Option<f64>,
    pub total_cost_usd: Option<f64>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ModelParam {
    pub id: Option<String>,
    pub value: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Edit {
    pub old_string: Option<String>,
    pub new_string: Option<String>,
    pub range: Option<Value>,
    pub old_line: Option<String>,
    pub new_line: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Attachment {
    #[serde(rename = "type")]
    pub kind: Option<String>,
    #[serde(rename = "filePath")]
    pub file_path: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct EditStats {
    pub edit_count: usize,
    pub lines_added: usize,
    pub lines_removed: usize,
    pub net_change: i64,
}

/// Observation type for Langfuse OTEL attributes.
#[derive(Debug, Clone, Copy)]
pub enum ObservationType {
    Span,
    Generation,
    Event,
}

impl ObservationType {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Span => "span",
            Self::Generation => "generation",
            Self::Event => "event",
        }
    }
}
