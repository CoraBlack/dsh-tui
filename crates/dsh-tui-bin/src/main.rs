//! dsh-tui-bin — M0 headless runner: spawn the runtime, handshake, prompt,
//! stream events to stderr, print the final assistant text, exit cleanly.
//! The Ratatui UI replaces this loop in M1.

use std::path::PathBuf;
use std::process::ExitCode;

use dsh_client::{discover_runtime, ClientError, ClientEvent, HarnessClient, InitOptions};
use dsh_wire::types::{AssistantMessageEventData, ContentBlock};

const DEFAULT_PROVIDER: &str = "deepseek-official";
const DEFAULT_MODEL: &str = "deepseek-v4-flash";
const DEFAULT_PROMPT: &str = "ping";

struct Args {
    runtime_dir: Option<PathBuf>,
    config: Option<PathBuf>,
    cwd: PathBuf,
    provider: String,
    model: String,
    max_tokens: Option<u64>,
    prompt: String,
}

fn usage() -> String {
    format!(
        "dsh-tui-bin (M0 headless runner)

USAGE:
    dsh-tui-bin [OPTIONS] [PROMPT]

OPTIONS:
    --runtime-dir <dir>   harness checkout with a built lib (default: DSH_RUNTIME_DIR or vender/deepseek-harness)
    --config <file>       runtime cordis.yml (default: <runtime-dir>/examples/jsonrpc-agent/cordis.yml)
    --cwd <dir>           session working directory (default: current directory)
    --provider <name>     provider route (default: {DEFAULT_PROVIDER})
    --model <name>        model name (default: {DEFAULT_MODEL})
    --max-tokens <n>      optional output-token cap
    -h, --help            this help"
    )
}

fn parse_args() -> Result<Args, String> {
    let mut args = Args {
        runtime_dir: None,
        config: None,
        cwd: std::env::current_dir().map_err(|e| format!("current dir: {e}"))?,
        provider: DEFAULT_PROVIDER.into(),
        model: DEFAULT_MODEL.into(),
        max_tokens: None,
        prompt: DEFAULT_PROMPT.into(),
    };
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--runtime-dir" => {
                args.runtime_dir = Some(PathBuf::from(
                    it.next().ok_or("--runtime-dir needs a value")?,
                ))
            }
            "--config" => {
                args.config = Some(PathBuf::from(it.next().ok_or("--config needs a value")?))
            }
            "--cwd" => args.cwd = PathBuf::from(it.next().ok_or("--cwd needs a value")?),
            "--provider" => args.provider = it.next().ok_or("--provider needs a value")?,
            "--model" => args.model = it.next().ok_or("--model needs a value")?,
            "--max-tokens" => {
                let v = it.next().ok_or("--max-tokens needs a value")?;
                args.max_tokens = Some(
                    v.parse()
                        .map_err(|_| format!("invalid --max-tokens: {v}"))?,
                );
            }
            "-h" | "--help" => return Err("__HELP__".into()),
            other if other.starts_with('-') => return Err(format!("unknown option: {other}")),
            other => args.prompt = other.to_string(),
        }
    }
    Ok(args)
}

#[tokio::main]
async fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_max_level(tracing::Level::INFO)
        .init();

    let args = match parse_args() {
        Ok(a) => a,
        Err(e) if e == "__HELP__" => {
            println!("{}", usage());
            return ExitCode::SUCCESS;
        }
        Err(e) => {
            eprintln!("error: {e}\n\n{}", usage());
            return ExitCode::FAILURE;
        }
    };

    if let Err(e) = run(args).await {
        eprintln!("error: {e}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

async fn run(args: Args) -> Result<(), ClientError> {
    let mut spec = discover_runtime(args.runtime_dir.as_deref())?;
    if let Some(config) = args.config {
        spec = spec.with_config(config);
    }

    let init = InitOptions {
        cwd: args.cwd.to_string_lossy().into_owned(),
        provider: args.provider.clone(),
        model: args.model.clone(),
        max_tokens: args.max_tokens,
    };
    let mut client = HarnessClient::spawn(spec, &[], init).await?;
    tracing::info!(session = %client.session_id(), capabilities = ?client.capabilities(), "runtime connected");

    let message_id = client.prompt(&args.prompt).await?;
    tracing::info!(message_id = %message_id, "prompt queued");

    let mut final_text: Option<String> = None;
    let mut reasoning_text: String = String::new();
    let mut last_turn_end_reason: Option<String> = None;
    let mut assistant_message_count = 0u64;
    loop {
        let Some(event) = client.next_event().await else {
            return Err(ClientError::Wire(dsh_wire::WireError::TransportClosed));
        };
        match &event {
            ClientEvent::SessionEvent(n) if n.event.kind == "assistant/message" => {
                assistant_message_count += 1;
                match serde_json::from_value::<AssistantMessageEventData>(n.event.data.clone()) {
                    Ok(data) => {
                        let text = data.message.text();
                        let text_chars = text.chars().count();
                        if !text.is_empty() {
                            final_text = Some(text);
                        }
                        for block in &data.message.content {
                            if let ContentBlock::Reasoning { text } = block {
                                reasoning_text.push_str(text);
                            }
                        }
                        tracing::debug!(
                            seq = n.event.seq,
                            block_count = data.message.content.len(),
                            text_chars,
                            "assistant/message"
                        );
                    }
                    Err(e) => {
                        tracing::warn!(seq = n.event.seq, error = %e, "assistant/message data parse failed")
                    }
                }
            }
            ClientEvent::SessionEvent(n) if n.event.kind == "turn/end" => {
                last_turn_end_reason = n
                    .event
                    .data
                    .get("reason")
                    .and_then(|r| r.as_str())
                    .map(str::to_string);
                tracing::debug!(seq = n.event.seq, reason = ?last_turn_end_reason, "turn/end");
            }
            ClientEvent::SessionStatus(n) => {
                tracing::info!(session = %n.session_id, status = %n.status, "status");
                if n.status == dsh_wire::SessionStatus::Idle {
                    break;
                }
            }
            other => tracing::debug!("{}", other.summary()),
        }
    }
    tracing::info!(
        assistant_message_count,
        reasoning_chars = reasoning_text.chars().count(),
        "turn finished"
    );

    match final_text {
        Some(text) => {
            println!("{text}");
            client.close().await?;
            Ok(())
        }
        None => {
            // Close anyway so the runtime is reaped, then report the gap with
            // enough context to tell "model failure" from "reasoning-only".
            let _ = client.close().await;
            let mut detail = format!(
                "no assistant text produced (assistant/message events: {assistant_message_count})"
            );
            if let Some(reason) = &last_turn_end_reason {
                detail.push_str(&format!("; last turn/end reason: {reason}"));
            }
            if !reasoning_text.is_empty() {
                let preview: String = reasoning_text.chars().take(200).collect();
                detail.push_str(&format!(
                    "; model produced reasoning only ({} chars): {preview}",
                    reasoning_text.chars().count()
                ));
            }
            detail.push_str("; check DEEPSEEK_API_KEY / DEEPSEEK_BASE_URL and runtime stderr");
            Err(ClientError::Handshake(detail))
        }
    }
}
