use crate::types::{Edit, EditStats, HookInput};
use serde_json::{json, Map, Value};
use std::collections::BTreeSet;
use std::env;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

/// Free-text fields that Windows code-page piping often corrupts (and may break JSON).
const CORRUPTIBLE_STRING_FIELDS: &[&str] = &["text", "prompt", "content", "output", "command"];

/// Strip leading UTF-8 BOM(s). Cursor on Windows may prepend one or more via PowerShell piping.
fn strip_leading_bom(s: &str) -> &str {
    let mut s = s;
    loop {
        let trimmed = s.trim_start();
        if let Some(rest) = trimmed.strip_prefix('\u{FEFF}') {
            s = rest;
            continue;
        }
        return trimmed;
    }
}

/// Directory containing this binary (e.g. `~/.cursor/bin`), falling back to cwd.
fn bin_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
        .filter(|p| p.is_dir())
        .unwrap_or_else(|| PathBuf::from("."))
}

/// Dump raw stdin bytes next to the binary for debugging parse failures.
/// Only runs when `LANGFUSE_DEBUG=1`.
fn dump_stdin_raw(raw: &[u8]) -> Option<PathBuf> {
    if env::var("LANGFUSE_DEBUG").ok().as_deref() != Some("1") {
        return None;
    }
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let name = format!("stdin-error-{nanos}-{}.json", std::process::id());
    let path = bin_dir().join(name);
    if let Err(err) = std::fs::write(&path, raw) {
        eprintln!(
            "[Langfuse Hook] Failed to dump stdin to {}: {err}",
            path.display()
        );
    } else {
        eprintln!("[Langfuse Hook] Dumped raw stdin to {}", path.display());
    }
    Some(path)
}

fn dump_hint(dump: Option<&Path>) -> String {
    match dump {
        Some(path) => format!(" (raw dumped to {})", path.display()),
        None => String::new(),
    }
}

/// Blank a JSON string field value so a corrupted payload can still parse.
///
/// Handles both well-formed `"field":"..."` and Windows-broken values that lost the
/// closing quote before the next `,"other_key":`.
fn blank_json_string_field(s: &str, field: &str) -> String {
    let needle = format!("\"{field}\":\"");
    let Some(start) = s.find(&needle) else {
        return s.to_string();
    };
    let value_start = start + needle.len();
    let rest = &s[value_start..];
    let bytes = rest.as_bytes();

    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b',' && i + 1 < bytes.len() && bytes[i + 1] == b'"' {
            let ident_start = i + 2;
            let mut j = ident_start;
            while j < bytes.len() && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'_') {
                j += 1;
            }
            if j > ident_start && j + 1 < bytes.len() && bytes[j] == b'"' && bytes[j + 1] == b':' {
                // Result: `"field":""` + `,"next":...`
                let mut out = String::with_capacity(s.len());
                out.push_str(&s[..value_start]);
                out.push('"');
                out.push_str(&rest[i..]);
                return out;
            }
        }
        i += 1;
    }
    s.to_string()
}

fn blank_corruptible_fields(s: &str) -> String {
    let mut out = s.to_string();
    for field in CORRUPTIBLE_STRING_FIELDS {
        out = blank_json_string_field(&out, field);
    }
    out
}

fn extract_json_string_field(s: &str, field: &str) -> Option<String> {
    let needle = format!("\"{field}\":\"");
    let start = s.find(&needle)? + needle.len();
    let rest = &s[start..];
    let mut out = String::new();
    let mut chars = rest.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some('t') => out.push('\t'),
                Some('\\') => out.push('\\'),
                Some('"') => out.push('"'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => break,
            }
            continue;
        }
        if c == '"' {
            return Some(out);
        }
        out.push(c);
    }
    None
}

fn last_role_text(transcript: &str, role: &str) -> Option<String> {
    let mut last = None;
    for line in transcript.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if v.get("role").and_then(|r| r.as_str()) != Some(role) {
            continue;
        }
        let Some(content) = v.pointer("/message/content").or_else(|| v.get("content")) else {
            continue;
        };
        let text = match content {
            Value::Array(arr) => {
                let parts: Vec<String> = arr
                    .iter()
                    .filter_map(|part| {
                        if part.get("type").and_then(|t| t.as_str()) == Some("text") {
                            part.get("text")
                                .and_then(|t| t.as_str())
                                .map(str::to_string)
                        } else {
                            part.as_str().map(str::to_string)
                        }
                    })
                    .filter(|t| !t.is_empty())
                    .collect();
                if parts.is_empty() {
                    None
                } else {
                    Some(parts.join(""))
                }
            }
            Value::String(s) if !s.is_empty() => Some(s.clone()),
            _ => None,
        };
        if let Some(t) = text {
            last = Some(t);
        }
    }
    last
}

fn extract_user_query(text: &str) -> String {
    const OPEN: &str = "<user_query>";
    const CLOSE: &str = "</user_query>";
    if let Some(start) = text.find(OPEN) {
        let rest = &text[start + OPEN.len()..];
        if let Some(end) = rest.find(CLOSE) {
            return rest[..end].trim().to_string();
        }
    }
    text.to_string()
}

fn resolve_transcript_path(input: &HookInput) -> Option<PathBuf> {
    input
        .transcript_path
        .as_ref()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(|| env::var_os("CURSOR_TRANSCRIPT_PATH").map(PathBuf::from))
}

/// Fill empty text/prompt from the on-disk transcript (UTF-8, unaffected by PS piping).
fn enrich_from_transcript(input: &mut HookInput) {
    let Some(path) = resolve_transcript_path(input) else {
        return;
    };
    let Ok(content) = std::fs::read_to_string(&path) else {
        eprintln!(
            "[Langfuse Hook] transcript fallback: cannot read {}",
            path.display()
        );
        return;
    };

    let hook = input.hook_event_name.as_deref().unwrap_or("");
    match hook {
        "afterAgentResponse" | "afterAgentThought"
            if input.text.as_deref().is_none_or(str::is_empty) =>
        {
            if let Some(text) = last_role_text(&content, "assistant") {
                input.text = Some(text);
            }
        }
        "beforeSubmitPrompt" if input.prompt.as_deref().is_none_or(str::is_empty) => {
            if let Some(text) = last_role_text(&content, "user") {
                input.prompt = Some(extract_user_query(&text));
            }
        }
        _ => {}
    }
}

/// Recover HookInput when Cursor's Windows stdin pipe corrupts non-ASCII JSON.
fn recover_hook_input(raw_text: &str) -> Option<HookInput> {
    let repaired = blank_corruptible_fields(raw_text);
    let mut input = match serde_json::from_str::<HookInput>(&repaired) {
        Ok(input) => input,
        Err(_) => {
            // Last resort: build a minimal object from ASCII-safe fields.
            let mut map = Map::new();
            for key in [
                "hook_event_name",
                "conversation_id",
                "session_id",
                "generation_id",
                "model",
                "model_id",
                "cursor_version",
                "user_email",
                "transcript_path",
            ] {
                if let Some(v) = extract_json_string_field(raw_text, key) {
                    map.insert(key.to_string(), Value::String(v));
                }
            }
            if map.is_empty() {
                return None;
            }
            serde_json::from_value(Value::Object(map)).ok()?
        }
    };

    if input.transcript_path.is_none() {
        if let Some(path) = extract_json_string_field(raw_text, "transcript_path") {
            input.transcript_path = Some(path);
        }
    }

    enrich_from_transcript(&mut input);
    Some(input)
}

/// Read and parse JSON input from stdin (Cursor hooks pass data via stdin).
pub fn read_stdin() -> anyhow::Result<HookInput> {
    let mut raw = Vec::new();
    io::stdin().read_to_end(&mut raw)?;

    let text = match std::str::from_utf8(&raw) {
        Ok(s) => s,
        Err(e) => {
            let dump = dump_stdin_raw(&raw);
            anyhow::bail!(
                "Failed to decode stdin as UTF-8: {e}{}",
                dump_hint(dump.as_deref())
            );
        }
    };

    let data = strip_leading_bom(text);
    match serde_json::from_str::<HookInput>(data) {
        Ok(input) => Ok(input),
        Err(e) => {
            if let Some(input) = recover_hook_input(data) {
                return Ok(input);
            }
            let dump = dump_stdin_raw(&raw);
            Err(anyhow::anyhow!(
                "Failed to parse JSON from stdin: {e}{}",
                dump_hint(dump.as_deref())
            ))
        }
    }
}

/// Generate a descriptive trace name from the prompt.
pub fn generate_trace_name(prompt: Option<&str>, model: Option<&str>) -> String {
    let Some(prompt) = prompt.filter(|p| !p.is_empty()) else {
        return format!("Cursor {}", model.unwrap_or("Agent"));
    };

    let cleaned: String = prompt
        .replace('\n', " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");

    const MAX_LENGTH: usize = 50;
    if cleaned.len() <= MAX_LENGTH {
        return cleaned;
    }

    let truncated: String = cleaned.chars().take(MAX_LENGTH).collect();
    if let Some(last_space) = truncated.rfind(' ') {
        if last_space > 30 {
            return format!("{}...", &truncated[..last_space]);
        }
    }
    format!("{truncated}...")
}

/// Sanitize a session-id component (hostname / folder) for stable Langfuse keys.
pub fn sanitize_session_component(raw: &str) -> String {
    let cleaned: String = raw
        .trim()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    let cleaned = cleaned
        .split('-')
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    if cleaned.is_empty() {
        "unknown".to_string()
    } else {
        cleaned.chars().take(63).collect()
    }
}

/// Resolve local hostname (env → `hostname` command → fallback).
pub fn hostname() -> String {
    for key in ["HOSTNAME", "COMPUTERNAME"] {
        if let Ok(value) = std::env::var(key) {
            let trimmed = value.trim();
            if !trimmed.is_empty() {
                return trimmed.to_string();
            }
        }
    }

    if let Ok(output) = Command::new("hostname").output() {
        if output.status.success() {
            let value = String::from_utf8_lossy(&output.stdout);
            let trimmed = value.trim();
            if !trimmed.is_empty() {
                return trimmed.to_string();
            }
        }
    }

    "unknown-host".to_string()
}

/// Workspace folder tag used inside session ids.
fn workspace_folder_tag(workspace_roots: Option<&[String]>) -> String {
    let Some(roots) = workspace_roots.filter(|r| !r.is_empty()) else {
        return "default-session".to_string();
    };

    let root = &roots[0];
    let folder_name = root.rsplit(['/', '\\']).next().unwrap_or(root);
    sanitize_session_component(folder_name)
}

/// Resolve Langfuse session id:
/// `cursor-{hostname}-{workspace}-{cursor_session_id}` (workspace/default when session missing).
pub fn generate_session_id(session_id: Option<&str>, workspace_roots: Option<&[String]>) -> String {
    generate_session_id_with_host(session_id, workspace_roots, &hostname())
}

pub fn generate_session_id_with_host(
    session_id: Option<&str>,
    workspace_roots: Option<&[String]>,
    host: &str,
) -> String {
    let host = sanitize_session_component(host);
    let folder = workspace_folder_tag(workspace_roots);
    let prefix = format!("cursor-{host}-{folder}");

    if let Some(id) = session_id.map(str::trim).filter(|s| !s.is_empty()) {
        format!("{prefix}-{id}")
    } else {
        prefix
    }
}

/// Prefer legacy `model`, then structured `model_id`.
pub fn resolved_model(input: &HookInput) -> Option<String> {
    input
        .model
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| {
            input
                .model_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
        })
}

/// Collect token/cost fields when Cursor (or future payloads) provides them.
pub fn extract_usage_metadata(input: &HookInput) -> Option<Value> {
    let mut map = Map::new();

    let mut push_num = |key: &str, value: Option<f64>| {
        if let Some(v) = value {
            map.insert(key.to_string(), json!(v));
        }
    };

    push_num("input_tokens", input.input_tokens);
    push_num("output_tokens", input.output_tokens);
    push_num("prompt_tokens", input.prompt_tokens);
    push_num("completion_tokens", input.completion_tokens);
    push_num("total_tokens", input.total_tokens);
    push_num("cost_usd", input.cost_usd);
    push_num("total_cost_usd", input.total_cost_usd);

    if let Some(usage) = &input.usage {
        if !usage.is_null() {
            map.insert("usage".to_string(), usage.clone());
        }
    }
    if let Some(token_usage) = &input.token_usage {
        if !token_usage.is_null() {
            map.insert("token_usage".to_string(), token_usage.clone());
        }
    }

    if map.is_empty() {
        None
    } else {
        Some(Value::Object(map))
    }
}

/// Generate dynamic tags based on hook activity.
pub fn generate_tags(hook_name: &str, input: &HookInput) -> Vec<String> {
    let mut tags: BTreeSet<String> = BTreeSet::new();
    tags.insert("cursor".to_string());

    if hook_name.contains("Tab") {
        tags.insert("tab".to_string());
    } else {
        tags.insert("agent".to_string());
    }

    if let Some(model) = resolved_model(input) {
        let model_tag: String = model
            .to_lowercase()
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' {
                    c
                } else {
                    '-'
                }
            })
            .collect();
        let model_tag = model_tag
            .split('-')
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("-");
        let model_tag: String = model_tag.chars().take(30).collect();
        if !model_tag.is_empty() {
            tags.insert(model_tag);
        }
    }

    match hook_name {
        "beforeShellExecution" | "afterShellExecution" => {
            tags.insert("shell".to_string());
        }
        "beforeMCPExecution" | "afterMCPExecution" => {
            tags.insert("mcp".to_string());
            if let Some(tool) = &input.tool_name {
                let tool_tag: String = tool.to_lowercase().chars().take(20).collect();
                tags.insert(format!("mcp-{tool_tag}"));
            }
        }
        "beforeReadFile" | "afterFileEdit" | "beforeTabFileRead" | "afterTabFileEdit" => {
            tags.insert("file-ops".to_string());
        }
        "afterAgentThought" => {
            tags.insert("thinking".to_string());
        }
        "preCompact" => {
            tags.insert("compact".to_string());
        }
        _ => {}
    }

    tags.into_iter().collect()
}

/// Determine observation level from status.
pub fn determine_level(status: Option<&str>, is_blocked: bool) -> &'static str {
    if is_blocked {
        return "WARNING";
    }
    match status {
        Some("error") => "ERROR",
        Some("aborted") => "WARNING",
        _ => "DEFAULT",
    }
}

/// Calculate edit statistics from an array of edits.
pub fn calculate_edit_stats(edits: Option<&[Edit]>) -> EditStats {
    let Some(edits) = edits else {
        return EditStats::default();
    };

    let mut lines_added = 0usize;
    let mut lines_removed = 0usize;

    for edit in edits {
        let old_lines = edit.old_string.as_deref().unwrap_or("").split('\n').count();
        let new_lines = edit.new_string.as_deref().unwrap_or("").split('\n').count();

        if new_lines > old_lines {
            lines_added += new_lines - old_lines;
        } else if old_lines > new_lines {
            lines_removed += old_lines - new_lines;
        }
    }

    EditStats {
        edit_count: edits.len(),
        lines_added,
        lines_removed,
        net_change: lines_added as i64 - lines_removed as i64,
    }
}

/// Extract file extension from a file path.
pub fn get_file_extension(file_path: Option<&str>) -> String {
    let Some(path) = file_path.filter(|p| !p.is_empty()) else {
        return "unknown".to_string();
    };
    match path.rsplit_once('.') {
        Some((_, ext)) if !ext.is_empty() && !ext.contains('/') => ext.to_lowercase(),
        _ => "unknown".to_string(),
    }
}

/// Format duration in milliseconds to a human-readable string.
pub fn format_duration(ms: Option<f64>) -> String {
    let Some(ms) = ms.filter(|&m| m >= 0.0) else {
        return "0ms".to_string();
    };

    if ms < 1000.0 {
        return format!("{}ms", ms as i64);
    }
    if ms < 60_000.0 {
        return format!("{:.1}s", ms / 1000.0);
    }
    let minutes = (ms / 60_000.0).floor() as i64;
    let seconds = ((ms % 60_000.0) / 1000.0).round() as i64;
    format!("{minutes}m {seconds}s")
}

/// Truncate a string to at most `max` characters.
pub fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        s.chars().take(max).collect()
    }
}

/// File name from path (last segment).
pub fn file_name(path: Option<&str>) -> &str {
    path.and_then(|p| p.rsplit('/').next())
        .filter(|s| !s.is_empty())
        .unwrap_or("file")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::Edit;

    #[test]
    fn trace_name_truncates_at_word() {
        let prompt = "implement a robust langfuse integration for cursor hooks today please";
        let name = generate_trace_name(Some(prompt), Some("model"));
        assert!(name.ends_with("..."));
        assert!(name.len() <= 53);
    }

    #[test]
    fn session_id_includes_hostname_and_workspace() {
        let roots = vec!["/data/work/git/cursor-langfuse".to_string()];
        assert_eq!(
            generate_session_id_with_host(Some("native-session-abc"), Some(&roots), "Dev-Host.1"),
            "cursor-dev-host-1-cursor-langfuse-native-session-abc"
        );
    }

    #[test]
    fn session_id_includes_hostname_with_default_workspace() {
        assert_eq!(
            generate_session_id_with_host(Some("native-session-abc"), None, "myhost"),
            "cursor-myhost-default-session-native-session-abc"
        );
    }

    #[test]
    fn session_id_falls_back_to_host_workspace_prefix_only() {
        let roots = vec!["/data/work/git/cursor-langfuse".to_string()];
        assert_eq!(
            generate_session_id_with_host(None, Some(&roots), "myhost"),
            "cursor-myhost-cursor-langfuse"
        );
        assert_eq!(
            generate_session_id_with_host(Some(""), Some(&roots), "myhost"),
            "cursor-myhost-cursor-langfuse"
        );
    }

    #[test]
    fn extract_usage_metadata_collects_present_fields() {
        let input: HookInput = serde_json::from_str(
            r#"{
                "input_tokens": 10,
                "output_tokens": 20,
                "total_cost_usd": 0.01,
                "usage": {"cache_read": 5}
            }"#,
        )
        .unwrap();
        let usage = extract_usage_metadata(&input).unwrap();
        assert_eq!(usage["input_tokens"], 10.0);
        assert_eq!(usage["output_tokens"], 20.0);
        assert_eq!(usage["total_cost_usd"], 0.01);
        assert_eq!(usage["usage"]["cache_read"], 5);
    }

    #[test]
    fn edit_stats_count_lines() {
        let edits = vec![Edit {
            old_string: Some("a\nb".into()),
            new_string: Some("a\nb\nc\nd".into()),
            range: None,
            old_line: None,
            new_line: None,
        }];
        let stats = calculate_edit_stats(Some(&edits));
        assert_eq!(stats.edit_count, 1);
        assert_eq!(stats.lines_added, 2);
        assert_eq!(stats.net_change, 2);
    }

    #[test]
    fn tags_include_shell() {
        let input: crate::types::HookInput =
            serde_json::from_str(r#"{"model":"Claude-3.5"}"#).unwrap();
        let tags = generate_tags("beforeShellExecution", &input);
        assert!(tags.contains(&"cursor".to_string()));
        assert!(tags.contains(&"shell".to_string()));
        assert!(tags.contains(&"agent".to_string()));
    }

    #[test]
    fn strip_leading_bom_handles_windows_cursor_payload() {
        let plain = r#"{"hook_event_name":"afterAgentThought"}"#;
        assert_eq!(strip_leading_bom(plain), plain);

        let one_bom = format!("\u{FEFF}{plain}");
        assert_eq!(strip_leading_bom(&one_bom), plain);

        // Cursor on Windows has been observed to double-BOM via PowerShell piping.
        let two_bom = format!("\u{FEFF}\u{FEFF}{plain}");
        assert_eq!(strip_leading_bom(&two_bom), plain);

        let bom_with_ws = format!("\u{FEFF} \n{plain}");
        assert_eq!(strip_leading_bom(&bom_with_ws), plain);

        let parsed: HookInput = serde_json::from_str(strip_leading_bom(&two_bom)).unwrap();
        assert_eq!(parsed.hook_event_name.as_deref(), Some("afterAgentThought"));
    }

    #[test]
    fn blank_json_string_field_fixes_missing_closing_quote() {
        let broken =
            r#"{"text":"濂界殑€?,"input_tokens":1,"hook_event_name":"afterAgentResponse"}"#;
        let fixed = blank_json_string_field(broken, "text");
        assert_eq!(
            fixed,
            r#"{"text":"","input_tokens":1,"hook_event_name":"afterAgentResponse"}"#
        );
        let parsed: HookInput = serde_json::from_str(&fixed).unwrap();
        assert_eq!(parsed.text.as_deref(), Some(""));
        assert_eq!(parsed.input_tokens, Some(1.0));
    }

    #[test]
    fn recover_hook_input_fills_text_from_transcript() {
        let dir =
            std::env::temp_dir().join(format!("cursor-langfuse-transcript-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let transcript = dir.join("conv.jsonl");
        std::fs::write(
            &transcript,
            concat!(
                r#"{"role":"user","message":{"content":[{"type":"text","text":"hi"}]}}"#,
                "\n",
                r#"{"role":"assistant","message":{"content":[{"type":"text","text":"好的！随时来找我。"}]}}"#,
                "\n",
            ),
        )
        .unwrap();

        let path = transcript.to_string_lossy().replace('\\', "\\\\");
        let broken = format!(
            r#"{{"conversation_id":"c1","hook_event_name":"afterAgentResponse","text":"濂界殑€?,"input_tokens":10,"transcript_path":"{path}"}}"#
        );

        let recovered = recover_hook_input(&broken).expect("recover");
        assert_eq!(
            recovered.hook_event_name.as_deref(),
            Some("afterAgentResponse")
        );
        assert_eq!(recovered.input_tokens, Some(10.0));
        assert_eq!(recovered.text.as_deref(), Some("好的！随时来找我。"));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
