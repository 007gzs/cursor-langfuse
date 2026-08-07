//! Cursor Hooks Langfuse Integration (Rust)
//!
//! Main entry point for Cursor hooks that sends traces to Langfuse
//! via OpenTelemetry (compatible with Langfuse SDK v5 / events_only).

mod handlers;
mod langfuse;
mod types;
mod utils;

use handlers::route_hook_handler;
use langfuse::{flush_langfuse, run_with_conversation_trace, HOOK_HANDLER_VERSION};
use utils::read_stdin;

#[tokio::main]
async fn main() {
    if let Err(err) = run().await {
        eprintln!("[Langfuse Hook v{HOOK_HANDLER_VERSION}] Error: {err:#}");
        println!(r#"{{"continue":true,"permission":"allow"}}"#);
        std::process::exit(1);
    }
}

async fn run() -> anyhow::Result<()> {
    let input = read_stdin()?;

    let response = run_with_conversation_trace(&input, |trace| {
        let hook_name = input.hook_event_name.as_deref().unwrap_or("unknown");
        route_hook_handler(hook_name, trace, &input)
    })?;

    if let Some(response) = response {
        println!("{}", serde_json::to_string(&response)?);
    }

    flush_langfuse();
    Ok(())
}
