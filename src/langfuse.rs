use crate::types::{HookInput, ObservationType};
use crate::utils::{
    extract_usage_metadata, generate_session_id, generate_tags, generate_trace_name, hostname,
    resolved_model, truncate,
};
use anyhow::{anyhow, Context, Result};
use base64::Engine;
use opentelemetry::trace::{
    Span, SpanBuilder, SpanContext, SpanId, SpanKind, TraceContextExt, TraceFlags, TraceId,
    TraceState, TracerProvider as _,
};
use opentelemetry::{Array, Context as OtelContext, KeyValue, StringValue, Value};
use opentelemetry_langfuse::ExporterBuilder;
use opentelemetry_sdk::trace::{SdkTracer, SdkTracerProvider, SimpleSpanProcessor};
use opentelemetry_sdk::Resource;
use serde_json::{json, Value as JsonValue};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::env;
use std::path::PathBuf;
use std::sync::OnceLock;

pub const HOOK_HANDLER_VERSION: &str = "2.0.0";

/// Synthetic parent span id so all hook processes share one OTEL trace per conversation.
const CONVERSATION_PARENT_SPAN_ID: u64 = 1;

static PROVIDER: OnceLock<SdkTracerProvider> = OnceLock::new();
static CONFIG: OnceLock<LangfuseConfig> = OnceLock::new();

#[derive(Debug, Clone)]
struct LangfuseConfig {
    public_key: String,
    secret_key: String,
    base_url: String,
}

/// Langfuse OTEL attribute keys (matching JS SDK v5).
pub mod attrs {
    pub const OBSERVATION_TYPE: &str = "langfuse.observation.type";
    pub const OBSERVATION_INPUT: &str = "langfuse.observation.input";
    pub const OBSERVATION_OUTPUT: &str = "langfuse.observation.output";
    pub const OBSERVATION_LEVEL: &str = "langfuse.observation.level";
    pub const OBSERVATION_METADATA: &str = "langfuse.observation.metadata";
    pub const OBSERVATION_MODEL: &str = "langfuse.observation.model.name";
    pub const OBSERVATION_USAGE_DETAILS: &str = "langfuse.observation.usage_details";
    pub const OBSERVATION_COST_DETAILS: &str = "langfuse.observation.cost_details";
    pub const TRACE_INPUT: &str = "langfuse.trace.input";
    pub const TRACE_OUTPUT: &str = "langfuse.trace.output";
    pub const TRACE_NAME: &str = "langfuse.trace.name";
    pub const TRACE_TAGS: &str = "langfuse.trace.tags";
    pub const SESSION_ID: &str = "langfuse.session.id";
    pub const USER_ID: &str = "langfuse.user.id";
    pub const VERSION: &str = "langfuse.version";
    pub const GEN_AI_INPUT_TOKENS: &str = "gen_ai.usage.input_tokens";
    pub const GEN_AI_OUTPUT_TOKENS: &str = "gen_ai.usage.output_tokens";
    pub const GEN_AI_TOTAL_TOKENS: &str = "gen_ai.usage.total_tokens";
    /// Mark span as logical root despite a synthetic remote parent span id.
    pub const AS_ROOT: &str = "langfuse.internal.as_root";
    pub const IS_APP_ROOT: &str = "langfuse.internal.is_app_root";
}

/// Merge key/value pairs from a `.env` file into `map` (file values overwrite existing map entries).
fn merge_dotenv_file(path: &std::path::Path, map: &mut HashMap<String, String>) {
    let Ok(iter) = dotenvy::from_path_iter(path) else {
        return;
    };
    for item in iter.flatten() {
        map.insert(item.0, item.1);
    }
}

/// Candidate paths for the project-root `.env` (first existing file wins).
fn project_env_candidates(workspace_roots: Option<&[String]>) -> Vec<PathBuf> {
    let mut candidates = Vec::new();

    if let Some(roots) = workspace_roots {
        for root in roots {
            let trimmed = root.trim();
            if !trimmed.is_empty() {
                candidates.push(PathBuf::from(trimmed).join(".env"));
            }
        }
    }

    let cwd = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    candidates.push(cwd.join(".env"));
    candidates.push(cwd.join("..").join(".env"));
    candidates
}

/// Load config from multiple locations.
///
/// Priority (highest → lowest):
/// 1. Process environment variables (never overwritten)
/// 2. Project root `.env` (workspace root, else cwd / parent)
/// 3. `~/.cursor/.env`
fn load_dotenv(workspace_roots: Option<&[String]>) {
    let mut from_files = HashMap::new();

    // Lowest priority: ~/.cursor/.env (HOME on Unix, USERPROFILE on Windows)
    let home = env::var_os("HOME")
        .or_else(|| env::var_os("USERPROFILE"))
        .map(PathBuf::from);
    if let Some(home) = home {
        merge_dotenv_file(&home.join(".cursor").join(".env"), &mut from_files);
    }

    // Higher priority: project root .env (overwrites home values in the map)
    for path in project_env_candidates(workspace_roots) {
        if path.is_file() {
            merge_dotenv_file(&path, &mut from_files);
            break;
        }
    }

    // Apply file values only when the process env does not already define the key
    for (key, value) in from_files {
        if env::var_os(&key).is_none() {
            env::set_var(key, value);
        }
    }
}

fn require_env(name: &str) -> Result<String> {
    env::var(name).map_err(|_| anyhow!("Missing required environment variable: {name}"))
}

fn resolve_base_url() -> String {
    env::var("LANGFUSE_BASE_URL")
        .or_else(|_| env::var("LANGFUSE_HOST"))
        .unwrap_or_else(|_| "https://cloud.langfuse.com".to_string())
        .trim_end_matches('/')
        .to_string()
}

/// Create a deterministic 32-char hex OTEL trace id from a seed (SHA-256, first 16 bytes).
pub fn create_trace_id(seed: &str) -> TraceId {
    let hash = Sha256::digest(seed.as_bytes());
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&hash[..16]);
    TraceId::from_bytes(bytes)
}

pub fn init_langfuse(workspace_roots: Option<&[String]>) -> Result<()> {
    if PROVIDER.get().is_some() {
        return Ok(());
    }

    load_dotenv(workspace_roots);

    let public_key = require_env("LANGFUSE_PUBLIC_KEY")?;
    let secret_key = require_env("LANGFUSE_SECRET_KEY")?;
    let base_url = resolve_base_url();

    env::set_var("LANGFUSE_HOST", &base_url);
    env::set_var("LANGFUSE_PUBLIC_KEY", &public_key);
    env::set_var("LANGFUSE_SECRET_KEY", &secret_key);

    let exporter = ExporterBuilder::new()
        .with_host(&base_url)
        .with_basic_auth(&public_key, &secret_key)
        .build()
        .map_err(|e| anyhow!("Failed to build Langfuse exporter: {e}"))?;

    let provider = SdkTracerProvider::builder()
        .with_resource(
            Resource::builder()
                .with_attributes([
                    KeyValue::new("service.name", "cursor-langfuse-hook"),
                    KeyValue::new("service.version", HOOK_HANDLER_VERSION),
                ])
                .build(),
        )
        .with_span_processor(SimpleSpanProcessor::new(exporter))
        .build();

    let _ = CONFIG.set(LangfuseConfig {
        public_key,
        secret_key,
        base_url,
    });
    let _ = PROVIDER.set(provider);

    Ok(())
}

fn provider() -> Result<&'static SdkTracerProvider> {
    PROVIDER
        .get()
        .ok_or_else(|| anyhow!("Langfuse not initialized"))
}

fn config() -> Result<&'static LangfuseConfig> {
    CONFIG
        .get()
        .ok_or_else(|| anyhow!("Langfuse not initialized"))
}

fn serialize_value(value: &JsonValue) -> String {
    match value {
        JsonValue::String(s) => s.clone(),
        other => other.to_string(),
    }
}

fn flatten_metadata(metadata: &HashMap<String, JsonValue>) -> Vec<KeyValue> {
    metadata
        .iter()
        .map(|(k, v)| {
            let key = format!("{}.{}", attrs::OBSERVATION_METADATA, k);
            let val = match v {
                JsonValue::String(s) => s.clone(),
                other => other.to_string(),
            };
            KeyValue::new(key, val)
        })
        .collect()
}

fn meta_kv(key: &str, value: impl Into<String>) -> KeyValue {
    KeyValue::new(
        format!("{}.{}", attrs::OBSERVATION_METADATA, key),
        value.into(),
    )
}

/// Builder for a Langfuse observation span.
pub struct ObservationBuilder {
    pub name: String,
    obs_type: ObservationType,
    input: Option<JsonValue>,
    output: Option<JsonValue>,
    model: Option<String>,
    level: Option<String>,
    metadata: HashMap<String, JsonValue>,
    usage_details: Option<JsonValue>,
    cost_details: Option<JsonValue>,
    input_tokens: Option<i64>,
    output_tokens: Option<i64>,
    total_tokens: Option<i64>,
    trace_input: Option<JsonValue>,
    trace_output: Option<JsonValue>,
}

impl ObservationBuilder {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            obs_type: ObservationType::Span,
            input: None,
            output: None,
            model: None,
            level: None,
            metadata: HashMap::new(),
            usage_details: None,
            cost_details: None,
            input_tokens: None,
            output_tokens: None,
            total_tokens: None,
            trace_input: None,
            trace_output: None,
        }
    }

    pub fn with_type(mut self, t: ObservationType) -> Self {
        self.obs_type = t;
        self
    }

    pub fn input(mut self, v: impl Into<JsonValue>) -> Self {
        self.input = Some(v.into());
        self
    }

    pub fn output(mut self, v: impl Into<JsonValue>) -> Self {
        self.output = Some(v.into());
        self
    }

    pub fn level(mut self, l: impl Into<String>) -> Self {
        self.level = Some(l.into());
        self
    }

    pub fn metadata(mut self, key: impl Into<String>, value: impl Into<JsonValue>) -> Self {
        self.metadata.insert(key.into(), value.into());
        self
    }

    pub fn with_hook_model(mut self, input: &HookInput) -> Self {
        self.model = resolved_model(input);
        if let Some(ref model) = input.model {
            self.metadata
                .insert("model".to_string(), JsonValue::String(model.clone()));
        }
        if let Some(ref model_id) = input.model_id {
            self.metadata
                .insert("model_id".to_string(), JsonValue::String(model_id.clone()));
        }
        if let Some(ref params) = input.model_params {
            if let Ok(value) = serde_json::to_value(params) {
                self.metadata.insert("model_params".to_string(), value);
            }
        }
        self
    }

    pub fn with_hook_usage(mut self, input: &HookInput) -> Self {
        let input_tokens = first_token_count(&[
            input.input_tokens,
            input.prompt_tokens,
            nested_f64(
                input.usage.as_ref(),
                &["input_tokens", "prompt_tokens", "input"],
            ),
            nested_f64(
                input.token_usage.as_ref(),
                &["input_tokens", "prompt_tokens", "input"],
            ),
        ]);
        let output_tokens = first_token_count(&[
            input.output_tokens,
            input.completion_tokens,
            nested_f64(
                input.usage.as_ref(),
                &["output_tokens", "completion_tokens", "output"],
            ),
            nested_f64(
                input.token_usage.as_ref(),
                &["output_tokens", "completion_tokens", "output"],
            ),
        ]);
        let total_tokens = first_token_count(&[
            input.total_tokens,
            nested_f64(input.usage.as_ref(), &["total_tokens", "total"]),
            nested_f64(input.token_usage.as_ref(), &["total_tokens", "total"]),
            match (input_tokens, output_tokens) {
                (Some(i), Some(o)) => Some((i + o) as f64),
                _ => None,
            },
        ]);

        self.input_tokens = input_tokens;
        self.output_tokens = output_tokens;
        self.total_tokens = total_tokens;

        let mut usage_details = serde_json::Map::new();
        if let Some(v) = input_tokens {
            usage_details.insert("input".to_string(), json!(v));
        }
        if let Some(v) = output_tokens {
            usage_details.insert("output".to_string(), json!(v));
        }
        if let Some(v) = total_tokens {
            usage_details.insert("total".to_string(), json!(v));
        }
        if !usage_details.is_empty() {
            self.usage_details = Some(JsonValue::Object(usage_details));
        }

        let cost = input
            .total_cost_usd
            .or(input.cost_usd)
            .or_else(|| {
                nested_f64(
                    input.usage.as_ref(),
                    &["total_cost_usd", "cost_usd", "cost"],
                )
            })
            .or_else(|| {
                nested_f64(
                    input.token_usage.as_ref(),
                    &["total_cost_usd", "cost_usd", "cost"],
                )
            });
        if let Some(cost) = cost {
            self.cost_details = Some(json!({ "total": cost }));
            self.metadata.insert("cost_usd".to_string(), json!(cost));
        }

        if let Some(usage_meta) = extract_usage_metadata(input) {
            self.metadata.insert("usage".to_string(), usage_meta);
        }

        self
    }

    pub fn trace_input(mut self, v: impl Into<JsonValue>) -> Self {
        self.trace_input = Some(v.into());
        self
    }

    pub fn trace_output(mut self, v: impl Into<JsonValue>) -> Self {
        self.trace_output = Some(v.into());
        self
    }

    fn to_attributes(&self) -> Vec<KeyValue> {
        let mut attrs_vec = vec![KeyValue::new(
            attrs::OBSERVATION_TYPE,
            self.obs_type.as_str(),
        )];

        if let Some(ref input) = self.input {
            let serialized = serialize_value(input);
            // Langfuse primary keys
            attrs_vec.push(KeyValue::new(attrs::OBSERVATION_INPUT, serialized.clone()));
            // Compatibility fallbacks used by Langfuse OTEL mapper
            attrs_vec.push(KeyValue::new("input", serialized.clone()));
            attrs_vec.push(KeyValue::new("input.value", serialized));
        }
        if let Some(ref output) = self.output {
            let serialized = serialize_value(output);
            attrs_vec.push(KeyValue::new(attrs::OBSERVATION_OUTPUT, serialized.clone()));
            attrs_vec.push(KeyValue::new("output", serialized.clone()));
            attrs_vec.push(KeyValue::new("output.value", serialized));
        }
        if let Some(ref model) = self.model {
            attrs_vec.push(KeyValue::new(attrs::OBSERVATION_MODEL, model.clone()));
        }
        if let Some(ref level) = self.level {
            attrs_vec.push(KeyValue::new(attrs::OBSERVATION_LEVEL, level.clone()));
        }
        if let Some(ref usage) = self.usage_details {
            attrs_vec.push(KeyValue::new(
                attrs::OBSERVATION_USAGE_DETAILS,
                serialize_value(usage),
            ));
        }
        if let Some(ref cost) = self.cost_details {
            attrs_vec.push(KeyValue::new(
                attrs::OBSERVATION_COST_DETAILS,
                serialize_value(cost),
            ));
        }
        if let Some(tokens) = self.input_tokens {
            attrs_vec.push(KeyValue::new(attrs::GEN_AI_INPUT_TOKENS, tokens));
        }
        if let Some(tokens) = self.output_tokens {
            attrs_vec.push(KeyValue::new(attrs::GEN_AI_OUTPUT_TOKENS, tokens));
        }
        if let Some(tokens) = self.total_tokens {
            attrs_vec.push(KeyValue::new(attrs::GEN_AI_TOTAL_TOKENS, tokens));
        }
        if let Some(ref ti) = self.trace_input {
            attrs_vec.push(KeyValue::new(attrs::TRACE_INPUT, serialize_value(ti)));
        }
        if let Some(ref to) = self.trace_output {
            attrs_vec.push(KeyValue::new(attrs::TRACE_OUTPUT, serialize_value(to)));
        }
        attrs_vec.extend(flatten_metadata(&self.metadata));
        attrs_vec
    }
}

fn first_token_count(candidates: &[Option<f64>]) -> Option<i64> {
    candidates
        .iter()
        .copied()
        .flatten()
        .find(|v| v.is_finite() && *v >= 0.0)
        .map(|v| v.round() as i64)
}

fn nested_f64(value: Option<&JsonValue>, keys: &[&str]) -> Option<f64> {
    let object = value?.as_object()?;
    for key in keys {
        if let Some(v) = object.get(*key) {
            if let Some(n) = v.as_f64() {
                return Some(n);
            }
            if let Some(n) = v.as_i64() {
                return Some(n as f64);
            }
            if let Some(n) = v.as_u64() {
                return Some(n as f64);
            }
        }
    }
    None
}

/// Active conversation-scoped observation context.
pub struct ConversationTrace {
    parent_cx: OtelContext,
    tracer: SdkTracer,
    pub trace_id: String,
}

impl ConversationTrace {
    /// Create and immediately end a child observation under the hook root span.
    pub fn emit(&self, builder: ObservationBuilder) {
        let attrs = builder.to_attributes();
        let mut span = SpanBuilder::from_name(builder.name)
            .with_kind(SpanKind::Internal)
            .with_attributes(attrs)
            .start_with_context(&self.tracer, &self.parent_cx);
        span.end();
    }

    /// Create a parent observation, emit children under it, then end the parent.
    pub fn emit_with_children(
        &self,
        parent: ObservationBuilder,
        children: Vec<ObservationBuilder>,
    ) {
        let parent_name = parent.name.clone();
        let parent_attrs = parent.to_attributes();
        let parent_span = SpanBuilder::from_name(parent_name)
            .with_kind(SpanKind::Internal)
            .with_attributes(parent_attrs)
            .start_with_context(&self.tracer, &self.parent_cx);

        let child_cx = OtelContext::current_with_span(parent_span);

        for child in children {
            let child_attrs = child.to_attributes();
            let mut child_span = SpanBuilder::from_name(child.name)
                .with_kind(SpanKind::Internal)
                .with_attributes(child_attrs)
                .start_with_context(&self.tracer, &child_cx);
            child_span.end();
        }

        child_cx.span().end();
    }
}

fn push_io_attrs(attrs: &mut Vec<KeyValue>, input: Option<JsonValue>, output: Option<JsonValue>) {
    if let Some(input) = input {
        let serialized = serialize_value(&input);
        attrs.push(KeyValue::new(attrs::OBSERVATION_INPUT, serialized.clone()));
        attrs.push(KeyValue::new("input", serialized.clone()));
        attrs.push(KeyValue::new("input.value", serialized.clone()));
        attrs.push(KeyValue::new(attrs::TRACE_INPUT, serialized));
    }
    if let Some(output) = output {
        let serialized = serialize_value(&output);
        attrs.push(KeyValue::new(attrs::OBSERVATION_OUTPUT, serialized.clone()));
        attrs.push(KeyValue::new("output", serialized.clone()));
        attrs.push(KeyValue::new("output.value", serialized.clone()));
        attrs.push(KeyValue::new(attrs::TRACE_OUTPUT, serialized));
    }
}

/// Derive root-span I/O from the Cursor hook payload (mirrors JS observation.update / setTraceIO).
fn root_io_from_hook(input: &HookInput) -> (Option<JsonValue>, Option<JsonValue>) {
    match input.hook_event_name.as_deref() {
        Some("beforeSubmitPrompt") => (input.prompt.clone().map(JsonValue::String), None),
        Some("afterAgentResponse") | Some("afterAgentThought") => {
            (None, input.text.clone().map(JsonValue::String))
        }
        Some("beforeShellExecution") => (
            Some(json!({
                "command": input.command,
                "cwd": input.cwd,
            })),
            None,
        ),
        Some("afterShellExecution") => (
            Some(json!({ "command": input.command })),
            input.output.clone().map(JsonValue::String),
        ),
        Some("beforeMCPExecution") => (
            Some(json!({
                "tool_name": input.tool_name,
                "tool_input": input.tool_input,
            })),
            None,
        ),
        Some("afterMCPExecution") => (
            Some(json!({
                "tool_name": input.tool_name,
                "tool_input": input.tool_input,
            })),
            input.result_json.clone(),
        ),
        Some("beforeReadFile") | Some("beforeTabFileRead") => {
            (Some(json!({ "file_path": input.file_path })), None)
        }
        Some("afterFileEdit") | Some("afterTabFileEdit") => (
            Some(json!({ "file_path": input.file_path })),
            Some(json!({ "edits": input.edits })),
        ),
        Some("stop") => (
            Some(json!({
                "status": input.status,
                "loop_count": input.loop_count,
            })),
            None,
        ),
        Some("preCompact") => (
            Some(json!({
                "trigger": input.trigger,
                "context_usage_percent": input.context_usage_percent,
                "context_tokens": input.context_tokens,
                "context_window_size": input.context_window_size,
                "message_count": input.message_count,
                "messages_to_compact": input.messages_to_compact,
                "is_first_compaction": input.is_first_compaction,
            })),
            None,
        ),
        _ => (None, None),
    }
}

/// Run work inside a conversation-scoped Langfuse trace.
pub fn run_with_conversation_trace<F, R>(input: &HookInput, f: F) -> Result<R>
where
    F: FnOnce(&ConversationTrace) -> Result<R>,
{
    init_langfuse(input.workspace_roots.as_deref())?;

    let conversation_key = input
        .conversation_id
        .as_deref()
        .or(input.session_id.as_deref())
        .unwrap_or("unknown")
        .to_string();
    let otel_trace_id = create_trace_id(&conversation_key);
    let host = hostname();
    let native_session = input
        .session_id
        .as_deref()
        .or(input.conversation_id.as_deref());
    let session_id = generate_session_id(native_session, input.workspace_roots.as_deref());
    let hook_name = input.hook_event_name.as_deref().unwrap_or("cursor-hook");
    let tags = generate_tags(hook_name, input);
    let model_name = resolved_model(input);

    let trace_name = if input.prompt.as_deref().filter(|p| !p.is_empty()).is_some() {
        generate_trace_name(input.prompt.as_deref(), model_name.as_deref())
    } else {
        format!(
            "{} - {}",
            hook_name,
            model_name.as_deref().unwrap_or("Agent")
        )
    };
    let trace_name = truncate(&trace_name, 200);

    let version = input
        .cursor_version
        .as_deref()
        .map(|v| truncate(v, 200))
        .unwrap_or_else(|| HOOK_HANDLER_VERSION.to_string());

    let mut root_attrs = vec![
        KeyValue::new(attrs::OBSERVATION_TYPE, "span"),
        // Required when linking via synthetic parent span 0000000000000001
        // so Langfuse treats this as the logical root (JS SDK does the same).
        KeyValue::new(attrs::AS_ROOT, "true"),
        KeyValue::new(attrs::IS_APP_ROOT, "true"),
        KeyValue::new(attrs::TRACE_NAME, trace_name),
        KeyValue::new(attrs::SESSION_ID, session_id.clone()),
        KeyValue::new(attrs::VERSION, version),
        KeyValue::new(
            attrs::TRACE_TAGS,
            Value::Array(Array::String(
                tags.into_iter().map(StringValue::from).collect(),
            )),
        ),
        meta_kv("hook_event_name", hook_name),
        meta_kv("conversation_id", conversation_key.clone()),
        meta_kv("session_id", session_id),
        meta_kv("hostname", truncate(&host, 200)),
    ];

    let (root_input, root_output) = root_io_from_hook(input);
    push_io_attrs(&mut root_attrs, root_input, root_output);

    if let Some(ref email) = input.user_email {
        root_attrs.push(KeyValue::new(attrs::USER_ID, email.clone()));
    }
    if let Some(ref model) = input.model {
        root_attrs.push(meta_kv("model", truncate(model, 200)));
    }
    if let Some(ref model_id) = input.model_id {
        root_attrs.push(meta_kv("model_id", truncate(model_id, 200)));
    }
    if let Some(ref params) = input.model_params {
        if let Ok(serialized) = serde_json::to_string(params) {
            root_attrs.push(meta_kv("model_params", truncate(&serialized, 1000)));
        }
    }
    if let Some(ref gid) = input.generation_id {
        root_attrs.push(meta_kv("generation_id", truncate(gid, 200)));
    }
    if let Some(ref cv) = input.cursor_version {
        root_attrs.push(meta_kv("cursor_version", cv.clone()));
    }
    if let Some(ref roots) = input.workspace_roots {
        root_attrs.push(meta_kv(
            "workspace_roots",
            serde_json::to_string(roots).unwrap_or_default(),
        ));
    }
    if let Some(usage_meta) = extract_usage_metadata(input) {
        root_attrs.push(meta_kv("usage", truncate(&usage_meta.to_string(), 2000)));
    }

    let span_context = SpanContext::new(
        otel_trace_id,
        SpanId::from(CONVERSATION_PARENT_SPAN_ID),
        TraceFlags::SAMPLED,
        true,
        TraceState::default(),
    );
    let remote_cx = OtelContext::new().with_remote_span_context(span_context);

    let tracer = provider()?.tracer("cursor-langfuse-hook");

    let root_span = SpanBuilder::from_name(hook_name.to_string())
        .with_kind(SpanKind::Internal)
        .with_attributes(root_attrs)
        .start_with_context(&tracer, &remote_cx);
    let root_cx = OtelContext::current_with_span(root_span);

    let conv = ConversationTrace {
        parent_cx: root_cx.clone(),
        tracer: provider()?.tracer("cursor-langfuse-hook"),
        trace_id: otel_trace_id.to_string(),
    };

    let result = f(&conv);
    root_cx.span().end();
    result
}

/// Store extra tags as a lightweight metadata observation (filtering aid).
pub fn add_tags_to_trace(trace: &ConversationTrace, new_tags: &[String]) {
    if new_tags.is_empty() {
        return;
    }
    trace.emit(
        ObservationBuilder::new("extra-tags")
            .input(json!({ "extra_tags": new_tags }))
            .metadata("extra_tags", json!(new_tags)),
    );
}

pub fn add_completion_scores(trace: &ConversationTrace, input: &HookInput) {
    let (status_score, status_comment) = match input.status.as_deref() {
        Some("completed") => (1.0, "Agent completed successfully".to_string()),
        Some("aborted") => (0.5, "Agent was aborted by user".to_string()),
        Some("error") => (0.0, "Agent encountered an error".to_string()),
        other => (0.5, format!("Unknown status: {}", other.unwrap_or("?"))),
    };

    let _ = add_score(
        &trace.trace_id,
        "completion_status",
        status_score,
        Some(&status_comment),
    );

    if let Some(loop_count) = input.loop_count {
        let efficiency = (1.0 - loop_count / 10.0).max(0.0);
        let _ = add_score(
            &trace.trace_id,
            "efficiency",
            efficiency,
            Some(&format!("Completed in {loop_count} loops")),
        );
    }
}

fn add_score(trace_id: &str, name: &str, value: f64, comment: Option<&str>) -> Result<()> {
    let cfg = config()?;
    let auth = base64::engine::general_purpose::STANDARD
        .encode(format!("{}:{}", cfg.public_key, cfg.secret_key));

    let mut body = json!({
        "name": name,
        "value": value,
        "dataType": "NUMERIC",
        "traceId": trace_id,
    });
    if let Some(c) = comment {
        body["comment"] = json!(c);
    }

    let url = format!("{}/api/public/scores", cfg.base_url);
    let client = reqwest::blocking::Client::new();
    let resp = client
        .post(&url)
        .header("Authorization", format!("Basic {auth}"))
        .header("Content-Type", "application/json")
        .json(&body)
        .send()
        .context("Failed to post Langfuse score")?;

    if !resp.status().is_success() {
        let status = resp.status();
        let text = resp.text().unwrap_or_default();
        eprintln!("[Langfuse Hook] Score API error {status}: {text}");
    }
    Ok(())
}

pub fn flush_langfuse() {
    if let Some(provider) = PROVIDER.get() {
        let _ = provider.force_flush();
        let _ = provider.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::Path;

    #[test]
    fn merge_dotenv_later_file_overrides_earlier() {
        let dir =
            std::env::temp_dir().join(format!("cursor-langfuse-dotenv-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let low = dir.join("low.env");
        let high = dir.join("high.env");
        fs::write(&low, "A=from-low\nB=from-low\n").unwrap();
        fs::write(&high, "B=from-high\nC=from-high\n").unwrap();

        let mut map = HashMap::new();
        merge_dotenv_file(&low, &mut map);
        merge_dotenv_file(&high, &mut map);

        assert_eq!(map.get("A").map(String::as_str), Some("from-low"));
        assert_eq!(map.get("B").map(String::as_str), Some("from-high"));
        assert_eq!(map.get("C").map(String::as_str), Some("from-high"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn project_env_prefers_workspace_root() {
        let roots = vec!["/tmp/my-project".to_string()];
        let candidates = project_env_candidates(Some(&roots));
        assert_eq!(
            candidates.first().map(|p| p.as_path()),
            Some(Path::new("/tmp/my-project/.env"))
        );
    }
}
