use crate::langfuse::{
    add_completion_scores, add_tags_to_trace, ConversationTrace, ObservationBuilder,
};
use crate::types::{HookInput, ObservationType};
use crate::utils::{
    calculate_edit_stats, determine_level, file_name, format_duration, generate_tags,
    get_file_extension, truncate,
};
use anyhow::Result;
use serde_json::{json, Value};

pub fn route_hook_handler(
    hook_name: &str,
    trace: &ConversationTrace,
    input: &HookInput,
) -> Result<Option<Value>> {
    match hook_name {
        "beforeSubmitPrompt" => handle_before_submit_prompt(trace, input),
        "afterAgentResponse" => handle_after_agent_response(trace, input),
        "afterAgentThought" => handle_after_agent_thought(trace, input),
        "beforeShellExecution" => handle_before_shell_execution(trace, input),
        "afterShellExecution" => handle_after_shell_execution(trace, input),
        "beforeMCPExecution" => handle_before_mcp_execution(trace, input),
        "afterMCPExecution" => handle_after_mcp_execution(trace, input),
        "beforeReadFile" => handle_before_read_file(trace, input),
        "afterFileEdit" => handle_after_file_edit(trace, input),
        "stop" => handle_stop(trace, input),
        "preCompact" => handle_pre_compact(trace, input),
        "beforeTabFileRead" => handle_before_tab_file_read(trace, input),
        "afterTabFileEdit" => handle_after_tab_file_edit(trace, input),
        other => {
            eprintln!("Unknown hook type: {other}");
            Ok(None)
        }
    }
}

fn handle_before_submit_prompt(
    trace: &ConversationTrace,
    input: &HookInput,
) -> Result<Option<Value>> {
    let prompt = input.prompt.clone().unwrap_or_default();
    let preview = truncate(&prompt, 100);
    let preview = if preview.is_empty() {
        "User Prompt".to_string()
    } else {
        preview
    };

    let mut parent = ObservationBuilder::new("User Prompt")
        .with_type(ObservationType::Generation)
        .input(json!(prompt))
        .with_hook_model(input)
        .with_hook_usage(input)
        .trace_input(json!(input.prompt.clone().unwrap_or_default()))
        .metadata("prompt_preview", preview)
        .metadata(
            "attachment_count",
            input.attachments.as_ref().map(|a| a.len()).unwrap_or(0),
        );

    if let Some(ref gid) = input.generation_id {
        parent = parent.metadata("generation_id", gid.clone());
    }

    if let Some(ref attachments) = input.attachments {
        let mapped: Vec<Value> = attachments
            .iter()
            .map(|a| {
                json!({
                    "type": a.kind,
                    "path": a.file_path,
                    "extension": get_file_extension(a.file_path.as_deref()),
                })
            })
            .collect();
        parent = parent.metadata("attachments", mapped);
    }

    let children: Vec<ObservationBuilder> = input
        .attachments
        .as_ref()
        .map(|attachments| {
            attachments
                .iter()
                .map(|a| {
                    let kind = a.kind.as_deref().unwrap_or("file");
                    ObservationBuilder::new(format!("Attachment: {kind}")).input(json!({
                        "type": a.kind,
                        "filePath": a.file_path,
                        "extension": get_file_extension(a.file_path.as_deref()),
                    }))
                })
                .collect()
        })
        .unwrap_or_default();

    if children.is_empty() {
        trace.emit(parent);
    } else {
        trace.emit_with_children(parent, children);
    }

    Ok(Some(json!({ "continue": true })))
}

fn handle_after_agent_response(
    trace: &ConversationTrace,
    input: &HookInput,
) -> Result<Option<Value>> {
    let text = input.text.clone().unwrap_or_default();
    let response_length = text.len();
    let line_count = text.lines().count();

    let mut builder = ObservationBuilder::new("Agent Response")
        .with_type(ObservationType::Generation)
        .output(json!(text.clone()))
        .with_hook_model(input)
        .with_hook_usage(input)
        .trace_output(json!(text))
        .metadata("response_length", response_length)
        .metadata("line_count", line_count);

    if let Some(ref gid) = input.generation_id {
        builder = builder.metadata("generation_id", gid.clone());
    }

    trace.emit(builder);
    Ok(None)
}

fn handle_after_agent_thought(
    trace: &ConversationTrace,
    input: &HookInput,
) -> Result<Option<Value>> {
    let text = input.text.clone().unwrap_or_default();
    let mut builder = ObservationBuilder::new("Agent Thinking")
        .input(json!({ "type": "thinking" }))
        .output(json!(text.clone()))
        .with_hook_model(input)
        .with_hook_usage(input)
        .metadata("duration_ms", input.duration_ms)
        .metadata("duration_formatted", format_duration(input.duration_ms))
        .metadata("thinking_length", text.len());

    if let Some(ref gid) = input.generation_id {
        builder = builder.metadata("generation_id", gid.clone());
    }

    trace.emit(builder);
    add_tags_to_trace(trace, &generate_tags("afterAgentThought", input));
    Ok(None)
}

fn handle_before_shell_execution(
    trace: &ConversationTrace,
    input: &HookInput,
) -> Result<Option<Value>> {
    let command = input.command.as_deref().unwrap_or("command");
    let name = format!("Shell: {}", truncate(command, 50));

    let mut builder = ObservationBuilder::new(name)
        .input(json!({
            "command": input.command,
            "cwd": input.cwd,
        }))
        .metadata(
            "command_length",
            input.command.as_ref().map(|c| c.len()).unwrap_or(0),
        );

    if let Some(ref gid) = input.generation_id {
        builder = builder.metadata("generation_id", gid.clone());
    }

    trace.emit(builder);
    add_tags_to_trace(trace, &generate_tags("beforeShellExecution", input));
    Ok(Some(json!({ "permission": "allow" })))
}

fn handle_after_shell_execution(
    trace: &ConversationTrace,
    input: &HookInput,
) -> Result<Option<Value>> {
    let command = input.command.as_deref().unwrap_or("command");
    let output = input.output.clone().unwrap_or_default();
    let output_lower = output.to_lowercase();
    let might_have_failed = output_lower.contains("error")
        || output_lower.contains("failed")
        || output_lower.contains("not found");

    let mut builder = ObservationBuilder::new(format!("Shell Result: {}", truncate(command, 40)))
        .input(json!({ "command": input.command }))
        .output(json!(output.clone()))
        .metadata("duration_ms", input.duration)
        .metadata("duration_formatted", format_duration(input.duration))
        .metadata("output_length", output.len())
        .metadata("might_have_failed", might_have_failed);

    if might_have_failed {
        builder = builder.level("WARNING");
    }

    if let Some(ref gid) = input.generation_id {
        builder = builder.metadata("generation_id", gid.clone());
    }

    trace.emit(builder);
    Ok(None)
}

fn handle_before_mcp_execution(
    trace: &ConversationTrace,
    input: &HookInput,
) -> Result<Option<Value>> {
    let tool = input.tool_name.as_deref().unwrap_or("tool");
    let mut builder = ObservationBuilder::new(format!("MCP: {tool}")).input(json!({
        "tool_name": input.tool_name,
        "tool_input": input.tool_input,
        "server_url": input.url,
        "server_command": input.command,
    }));

    if let Some(ref gid) = input.generation_id {
        builder = builder.metadata("generation_id", gid.clone());
    }

    trace.emit(builder);
    add_tags_to_trace(trace, &generate_tags("beforeMCPExecution", input));
    Ok(Some(json!({ "permission": "allow" })))
}

fn handle_after_mcp_execution(
    trace: &ConversationTrace,
    input: &HookInput,
) -> Result<Option<Value>> {
    let tool = input.tool_name.as_deref().unwrap_or("tool");
    let result_size = input
        .result_json
        .as_ref()
        .map(|v| v.to_string().len())
        .unwrap_or(0);

    let mut builder = ObservationBuilder::new(format!("MCP Result: {tool}"))
        .input(json!({
            "tool_name": input.tool_name,
            "tool_input": input.tool_input,
        }))
        .output(input.result_json.clone().unwrap_or(Value::Null))
        .metadata("duration_ms", input.duration)
        .metadata("duration_formatted", format_duration(input.duration))
        .metadata("result_size", result_size);

    if let Some(ref gid) = input.generation_id {
        builder = builder.metadata("generation_id", gid.clone());
    }

    trace.emit(builder);
    Ok(None)
}

fn handle_before_read_file(trace: &ConversationTrace, input: &HookInput) -> Result<Option<Value>> {
    let extension = get_file_extension(input.file_path.as_deref());
    let name = format!("Read: {}", file_name(input.file_path.as_deref()));

    let mut builder = ObservationBuilder::new(name)
        .input(json!({
            "file_path": input.file_path,
            "extension": extension,
        }))
        .metadata("file_extension", extension);

    if let Some(ref gid) = input.generation_id {
        builder = builder.metadata("generation_id", gid.clone());
    }

    trace.emit(builder);
    add_tags_to_trace(trace, &generate_tags("beforeReadFile", input));
    Ok(Some(json!({ "permission": "allow" })))
}

fn handle_after_file_edit(trace: &ConversationTrace, input: &HookInput) -> Result<Option<Value>> {
    let extension = get_file_extension(input.file_path.as_deref());
    let stats = calculate_edit_stats(input.edits.as_deref());
    let name = format!("Edit: {}", file_name(input.file_path.as_deref()));

    let mut builder = ObservationBuilder::new(name)
        .input(json!({
            "file_path": input.file_path,
            "extension": extension,
        }))
        .output(json!({
            "edit_count": stats.edit_count,
            "lines_added": stats.lines_added,
            "lines_removed": stats.lines_removed,
            "net_change": stats.net_change,
            "edits": input.edits,
        }))
        .metadata("file_extension", extension)
        .metadata("editCount", stats.edit_count)
        .metadata("linesAdded", stats.lines_added)
        .metadata("linesRemoved", stats.lines_removed)
        .metadata("netChange", stats.net_change);

    if let Some(ref gid) = input.generation_id {
        builder = builder.metadata("generation_id", gid.clone());
    }

    trace.emit(builder);
    Ok(None)
}

fn handle_stop(trace: &ConversationTrace, input: &HookInput) -> Result<Option<Value>> {
    let level = determine_level(input.status.as_deref(), false);

    let mut builder = ObservationBuilder::new("Agent Stopped")
        .with_type(ObservationType::Event)
        .level(level)
        .with_hook_model(input)
        .with_hook_usage(input)
        .metadata("status", input.status.clone())
        .metadata("loop_count", input.loop_count);

    if let Some(ref gid) = input.generation_id {
        builder = builder.metadata("generation_id", gid.clone());
    }

    trace.emit(builder);
    add_completion_scores(trace, input);

    if let Some(ref status) = input.status {
        add_tags_to_trace(trace, &[format!("status-{status}")]);
    }

    Ok(Some(json!({})))
}

fn handle_pre_compact(trace: &ConversationTrace, input: &HookInput) -> Result<Option<Value>> {
    let mut builder = ObservationBuilder::new("Context Compact")
        .with_type(ObservationType::Event)
        .with_hook_model(input)
        .with_hook_usage(input)
        .input(json!({
            "trigger": input.trigger,
            "context_usage_percent": input.context_usage_percent,
            "context_tokens": input.context_tokens,
            "context_window_size": input.context_window_size,
            "message_count": input.message_count,
            "messages_to_compact": input.messages_to_compact,
            "is_first_compaction": input.is_first_compaction,
        }))
        .metadata("trigger", input.trigger.clone())
        .metadata("context_usage_percent", input.context_usage_percent)
        .metadata("context_tokens", input.context_tokens)
        .metadata("context_window_size", input.context_window_size)
        .metadata("message_count", input.message_count)
        .metadata("messages_to_compact", input.messages_to_compact)
        .metadata("is_first_compaction", input.is_first_compaction);

    if let Some(ref gid) = input.generation_id {
        builder = builder.metadata("generation_id", gid.clone());
    }

    // Context-window tokens are the only token-related fields Cursor exposes today.
    if let Some(tokens) = input.context_tokens {
        builder = builder.metadata("context_tokens_reported", tokens);
    }

    trace.emit(builder);
    add_tags_to_trace(trace, &generate_tags("preCompact", input));
    Ok(None)
}

fn handle_before_tab_file_read(
    trace: &ConversationTrace,
    input: &HookInput,
) -> Result<Option<Value>> {
    let extension = get_file_extension(input.file_path.as_deref());
    let name = format!("Tab Read: {}", file_name(input.file_path.as_deref()));

    let mut builder = ObservationBuilder::new(name)
        .input(json!({
            "file_path": input.file_path,
            "extension": extension,
        }))
        .metadata("file_extension", extension)
        .metadata("source", "tab");

    if let Some(ref gid) = input.generation_id {
        builder = builder.metadata("generation_id", gid.clone());
    }

    trace.emit(builder);
    Ok(Some(json!({ "permission": "allow" })))
}

fn handle_after_tab_file_edit(
    trace: &ConversationTrace,
    input: &HookInput,
) -> Result<Option<Value>> {
    let extension = get_file_extension(input.file_path.as_deref());
    let stats = calculate_edit_stats(input.edits.as_deref());
    let name = format!("Tab Edit: {}", file_name(input.file_path.as_deref()));

    let edits_out: Option<Vec<Value>> = input.edits.as_ref().map(|edits| {
        edits
            .iter()
            .map(|e| {
                json!({
                    "range": e.range,
                    "old_line": e.old_line,
                    "new_line": e.new_line,
                })
            })
            .collect()
    });

    let mut builder = ObservationBuilder::new(name)
        .input(json!({
            "file_path": input.file_path,
            "extension": extension,
        }))
        .output(json!({
            "edit_count": stats.edit_count,
            "edits": edits_out,
        }))
        .metadata("file_extension", extension)
        .metadata("source", "tab")
        .metadata("editCount", stats.edit_count)
        .metadata("linesAdded", stats.lines_added)
        .metadata("linesRemoved", stats.lines_removed)
        .metadata("netChange", stats.net_change);

    if let Some(ref gid) = input.generation_id {
        builder = builder.metadata("generation_id", gid.clone());
    }

    trace.emit(builder);
    Ok(None)
}
