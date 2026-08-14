//! dsh-tui-bin — the dsh TUI client entry point.
//!
//! Default mode boots the Ratatui interface against a spawned SDK runtime;
//! `--headless` keeps the M0 runner (prompt once, print the final assistant
//! text) for scripting and integration tests.

use std::path::PathBuf;
use std::process::ExitCode;

use crossterm::event::{Event as TermEvent, KeyCode, KeyModifiers};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use dsh_client::{
    answer_approval, answer_question, discover_runtime, get_pending_questions, list_sessions,
    post_json, read_session_log, BridgeError, ClientError, ClientEvent, HarnessClient, InitOptions,
    SessionLogResponse,
};
use dsh_tui::views::{
    ApprovalPanel, CommandHint, ConversationView, InputView, QuestionPanelView, SessionListView,
    StatusBar,
};
use dsh_tui::{map_event, parse_command, Action, App, Command, InterruptAction, LoopEvent};
use dsh_wire::types::{AssistantMessageEventData, ContentBlock, TurnEndEventData};
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Constraint, Layout};
use ratatui::Terminal;
use serde_json::json;
use tokio::sync::mpsc;

const DEFAULT_PROVIDER: &str = "deepseek-official";
const DEFAULT_MODEL: &str = "deepseek-v4-flash";
const DEFAULT_PROMPT: &str = "ping";
/// Render tick: streaming chunks arrive between protocol events, so the TUI
/// redraws on a short timer while a turn runs.
const TICK_INTERVAL_MS: u64 = 30;

struct Args {
    runtime_dir: Option<PathBuf>,
    config: Option<PathBuf>,
    cwd: PathBuf,
    provider: String,
    model: String,
    max_tokens: Option<u64>,
    prompt: String,
    headless: bool,
    /// Palette mode: `DSH_THEME` wins, then the dsh settings `tui.theme`.
    theme: dsh_tui::ThemeMode,
    /// The API key resolved at startup (credentials document > environment
    /// > settings), or `None` when the key-entry screen must run.
    api_key: Option<String>,
}

/// The raw CLI arguments before the settings-document merge: `None` means
/// "not given on the command line", so config-file values can fill in.
struct CliArgs {
    runtime_dir: Option<PathBuf>,
    config: Option<PathBuf>,
    cwd: Option<PathBuf>,
    provider: Option<String>,
    model: Option<String>,
    max_tokens: Option<u64>,
    prompt: String,
    headless: bool,
}

fn usage() -> String {
    format!(
        "dsh-tui-bin — dsh TUI client

USAGE:
    dsh-tui-bin [OPTIONS] [PROMPT]

OPTIONS:
    --headless        one-shot mode: prompt once, print the final text (default: TUI)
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
    let mut args = CliArgs {
        runtime_dir: None,
        config: None,
        cwd: None,
        provider: None,
        model: None,
        max_tokens: None,
        prompt: DEFAULT_PROMPT.into(),
        headless: false,
    };
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--headless" => args.headless = true,
            "--runtime-dir" => {
                args.runtime_dir = Some(PathBuf::from(
                    it.next().ok_or("--runtime-dir needs a value")?,
                ))
            }
            "--config" => {
                args.config = Some(PathBuf::from(it.next().ok_or("--config needs a value")?))
            }
            "--cwd" => args.cwd = Some(PathBuf::from(it.next().ok_or("--cwd needs a value")?)),
            "--provider" => args.provider = Some(it.next().ok_or("--provider needs a value")?),
            "--model" => args.model = Some(it.next().ok_or("--model needs a value")?),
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
    // Merge the dsh settings document (`$DSH_HOME/settings.yaml`, `tui:`
    // section; `$DSH_TUI_CONFIG` overrides the document path). CLI wins over
    // config, config wins over built-in defaults; a malformed document is
    // reported and ignored.
    let tui_config = match dsh_tui::TuiConfig::load() {
        Ok(config) => config,
        Err(e) => {
            eprintln!("warning: TUI settings ignored: {e}");
            dsh_tui::TuiConfig::default()
        }
    };
    let theme = if std::env::var("DSH_THEME").is_ok() {
        dsh_tui::theme::mode_from_background()
    } else {
        match tui_config.theme.as_deref() {
            Some("light") => dsh_tui::ThemeMode::Light,
            Some("dark") | None => dsh_tui::ThemeMode::Dark,
            Some(other) => {
                eprintln!("warning: unknown tui.theme in settings: {other:?}");
                dsh_tui::ThemeMode::Dark
            }
        }
    };
    // Credentials document > environment > settings (dsh resolution),
    // resolved before the config's fields are moved into Args below.
    let api_key = dsh_tui::TuiConfig::resolve_api_key(&tui_config);
    Ok(Args {
        runtime_dir: args.runtime_dir,
        config: args.config.or(tui_config.config),
        cwd: args.cwd.or(tui_config.cwd).unwrap_or_else(|| {
            std::env::current_dir().unwrap_or_else(|e| {
                eprintln!("warning: current dir unavailable: {e}; using '.'");
                PathBuf::from(".")
            })
        }),
        provider: args
            .provider
            .or(tui_config.provider)
            .unwrap_or_else(|| DEFAULT_PROVIDER.into()),
        model: args
            .model
            .or(tui_config.model)
            .unwrap_or_else(|| DEFAULT_MODEL.into()),
        max_tokens: args.max_tokens.or(tui_config.max_tokens),
        prompt: args.prompt,
        headless: args.headless,
        theme,
        api_key,
    })
}

#[tokio::main]
async fn main() -> ExitCode {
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

    init_tracing(args.headless);

    let result = if args.headless {
        run_headless(args).await
    } else {
        run_tui(args).await
    };
    if let Err(e) = result {
        eprintln!("error: {e}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

/// Headless mode logs to stderr (the terminal is free); TUI mode logs to
/// `.logs/tui.log` so tracing output can never corrupt the alternate screen.
fn init_tracing(headless: bool) {
    let subscriber = tracing_subscriber::fmt().with_max_level(tracing::Level::INFO);
    if headless {
        subscriber.with_writer(std::io::stderr).init();
        return;
    }
    std::fs::create_dir_all(".logs").expect("create .logs directory");
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .open(".logs/tui.log")
        .expect("open .logs/tui.log");
    subscriber
        .with_writer(move || file.try_clone().expect("clone .logs/tui.log handle"))
        .init();
}

fn build_client_spec(args: &Args) -> Result<dsh_client::RuntimeSpec, ClientError> {
    let mut spec = discover_runtime(args.runtime_dir.as_deref())?;
    // Without an explicit --config, prefer the wrapper's bridge composition
    // (configs/tui.cordis.yml next to the process cwd) so `cargo run` gets
    // the full TUI feature set; fall back to the harness default (no bridge,
    // degraded) when the wrapper layout is absent.
    let config = args.config.clone().or_else(|| {
        let wrapper = std::path::Path::new("configs/tui.cordis.yml");
        wrapper.is_file().then(|| wrapper.to_path_buf())
    });
    if let Some(config) = config {
        spec = spec.with_config(config);
    }
    Ok(spec)
}

fn init_options(args: &Args) -> InitOptions {
    InitOptions {
        cwd: args.cwd.to_string_lossy().into_owned(),
        provider: args.provider.clone(),
        model: args.model.clone(),
        max_tokens: args.max_tokens,
        session_id: None,
    }
}

/// The directory holding the composition's bridge-port file: the parent of
/// the resolved config (explicit `--config` or the wrapper default), or None
/// when the harness default composition (no bridge) is in use.
fn resolve_config_dir(args: &Args) -> Option<std::path::PathBuf> {
    let config = args.config.clone().or_else(|| {
        let wrapper = std::path::Path::new("configs/tui.cordis.yml");
        wrapper.is_file().then(|| wrapper.to_path_buf())
    });
    config.and_then(|path| path.parent().map(std::path::Path::to_path_buf))
}

/// The input-history file: beside the composition (like the bridge port),
/// or the working directory for bridge-less runs.
fn history_path(args: &Args) -> std::path::PathBuf {
    resolve_config_dir(args)
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")))
        .join(".tui-history.json")
}

/// Ensures the config-dir module anchor exists: bare plugin names in
/// `configs/tui.cordis.yml` resolve from `configs/node_modules`, which the
/// wrapper linker materializes (junction/symlink per registry entry).
/// Idempotent; only runs the linker when a link is missing.
fn ensure_dsh_plugin_links() {
    let anchor = std::path::Path::new(
        "configs/node_modules/@deepseek-ai/dsh-sdk-jsonrpc-server/package.json",
    );
    if anchor.is_file() {
        return;
    }
    if !std::path::Path::new("configs/plugins.json").is_file() {
        tracing::warn!(
            "wrapper plugin registry not found under the current directory; \
             bare plugin names may fail to resolve (run from the wrapper root)"
        );
        return;
    }
    match std::process::Command::new("node")
        .arg("scripts/link-dsh-plugins.mjs")
        .status()
    {
        Ok(status) if status.success() => tracing::info!("dsh plugin links ensured"),
        other => tracing::warn!(
            ?other,
            "plugin linker failed; bare plugin names may fail to resolve"
        ),
    }
}

/// Discovers the bridge's loopback port by polling `config_dir/.bridge-port`
/// until something listens on the published port or the timeout expires.
/// The bridge is a child process, so the file may appear after the runtime
/// spawns; a stale file from a different composition never fakes a bridge
/// because the port must accept a TCP connection.
fn discover_bridge_port(
    config_dir: Option<&std::path::Path>,
    timeout: std::time::Duration,
) -> Option<u16> {
    use std::net::{SocketAddr, TcpStream};
    let file = config_dir?.join(".bridge-port");
    let deadline = std::time::Instant::now() + timeout;
    loop {
        if let Ok(text) = std::fs::read_to_string(&file) {
            if let Ok(port) = text.trim().parse::<u16>() {
                let addr: SocketAddr = format!("127.0.0.1:{port}").parse().ok()?;
                if TcpStream::connect_timeout(&addr, std::time::Duration::from_millis(100)).is_ok()
                {
                    return Some(port);
                }
            }
        }
        if std::time::Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

/// One-shot mode: prompt once and print the final assistant text.
async fn run_headless(args: Args) -> Result<(), ClientError> {
    ensure_dsh_plugin_links();
    if args.api_key.is_none() {
        return Err(ClientError::Handshake(
            "no API key available (headless mode cannot prompt for it)".into(),
        ));
    }
    let spec = build_client_spec(&args)?;
    let mut client = HarnessClient::spawn(spec, &[], init_options(&args)).await?;
    tracing::info!(
        session = %client.session_id(),
        capabilities = ?client.capabilities(),
        "runtime connected"
    );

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
                last_turn_end_reason =
                    serde_json::from_value::<TurnEndEventData>(n.event.data.clone())
                        .ok()
                        .map(|data| data.reason_label());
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

/// Interactive mode: the Ratatui event loop over the runtime stream.
async fn run_tui(args: Args) -> Result<(), ClientError> {
    ensure_dsh_plugin_links();
    let spec = build_client_spec(&args)?;

    // The terminal comes up first: with no configured API key the TUI blocks
    // on a key-entry screen before any runtime is spawned.
    enable_raw_mode().map_err(|e| ClientError::Launch(format!("raw mode: {e}")))?;
    let mut stdout = std::io::stdout();
    execute!(stdout, EnterAlternateScreen)
        .map_err(|e| ClientError::Launch(format!("alternate screen: {e}")))?;
    let backend = CrosstermBackend::new(stdout);
    let mut terminal =
        Terminal::new(backend).map_err(|e| ClientError::Launch(format!("terminal: {e}")))?;
    let leave_terminal = || {
        disable_raw_mode().ok();
        let _ = crossterm::execute!(std::io::stdout(), LeaveAlternateScreen);
    };

    // The API key: resolved at startup (credentials document > environment
    // > settings); without one the mandatory key-entry screen runs, and the
    // entered key is used for this run only.
    let extra_env: Vec<(String, String)> = match args.api_key.clone() {
        Some(key) => vec![("DEEPSEEK_API_KEY".into(), key)],
        None => match prompt_api_key(&mut terminal) {
            Ok(key) => vec![("DEEPSEEK_API_KEY".into(), key)],
            Err(e) => {
                leave_terminal();
                return Err(e);
            }
        },
    };

    let mut client = match HarnessClient::spawn(spec, &extra_env, init_options(&args)).await {
        Ok(client) => client,
        Err(e) => {
            leave_terminal();
            return Err(e);
        }
    };
    tracing::info!(session = %client.session_id(), "runtime connected");

    // Terminal events arrive on a dedicated thread; the loop never blocks on
    // input while protocol events stream. Mouse capture enables wheel
    // scrolling over the conversation.
    crossterm::execute!(std::io::stdout(), crossterm::event::EnableMouseCapture)
        .map_err(|e| ClientError::Launch(format!("mouse capture: {e}")))?;
    let (term_tx, mut term_rx) = mpsc::unbounded_channel();
    std::thread::spawn(move || {
        while let Ok(event) = crossterm::event::read() {
            if term_tx.send(LoopEvent::Terminal(event)).is_err() {
                break;
            }
        }
    });

    let mut app = App::new();
    // Palette mode: DSH_THEME > settings tui.theme > dark (resolved in
    // parse_args); App::new only knows the env, so apply the merged value.
    app.theme_mode = args.theme;
    // The runtime emits no events before the first prompt; without this the
    // app would stay `Booting` and submit would be silently ignored.
    app.mark_connected();
    // Port discovery before any session exists: the bridge publishes its
    // loopback port next to the composition file at startup. The bridge is a
    // child process, so poll until it listens (a stale file from an earlier
    // run with a different composition must not fake a live bridge).
    let config_dir = resolve_config_dir(&args);
    if let Some(port) =
        discover_bridge_port(config_dir.as_deref(), std::time::Duration::from_secs(3))
    {
        app.set_bridge_port(port);
    }
    let mut conversation = ConversationView::new();
    let mut input = InputView::new();
    // Persisted prompt history: restore on startup, save on every submit.
    let history_path = history_path(&args);
    if history_path.is_file() {
        if let Err(e) = input.load_history(&history_path) {
            tracing::warn!(error = %e, "input history load failed");
        }
    }
    let mut session_list = SessionListView::default();
    let mut question_panel = QuestionPanelView::default();
    let approval_panel = ApprovalPanel;
    let command_hint = CommandHint;
    let status_bar = StatusBar;
    let mut ticker = tokio::time::interval(std::time::Duration::from_millis(TICK_INTERVAL_MS));
    let mut ctrl_c = Box::pin(tokio::signal::ctrl_c());
    let mut submit_requested = false;
    // Poll the bridge for pending ask-user questions every N ticks (~500ms);
    // the ask-user channel is HTTP request-response (no session events).
    let mut question_poll_tick = 0u32;
    // Async restore: the log fetch + /resume run on a blocking worker so the
    // UI never freezes for the worst-case 40s; outcomes land on this channel.
    // The generation counter invalidates in-flight outcomes when the user
    // starts another restore or presses `n` before one settles.
    let (restore_tx, mut restore_rx) = mpsc::unbounded_channel::<RestoreOutcome>();
    let mut restore_generation = 0u64;

    let result: Result<(), ClientError> = loop {
        tokio::select! {
            event = term_rx.recv() => {
                let Some(LoopEvent::Terminal(event)) = event else { break Ok(()) };
                match handle_terminal_event(
                    &event,
                    &mut app,
                    &mut input,
                    &mut conversation,
                    &mut session_list,
                    &mut question_panel,
                ) {
                    TermResult::Quit => {
                        // Ctrl+C: cancel the running turn on the first press
                        // (through the bridge), quit on the second or when idle.
                        if interrupt_or_quit(&mut app, &client) {
                            break Ok(());
                        }
                    }
                    TermResult::Submit => submit_requested = true,
                    TermResult::Approve => answer_pending_approval(&mut app, true),
                    TermResult::Reject => answer_pending_approval(&mut app, false),
                    TermResult::ToggleList => {
                        refresh_session_list(&mut app, &mut session_list, config_dir.as_deref())
                    }
                    TermResult::Restore => {
                        if let Some(port) = app.bridge_port() {
                            if let Some(selected) = session_list.selected_session() {
                                let session_id = selected.id.clone();
                                app.close_session_list();
                                app.set_message(format!("restoring {session_id}…"));
                                // The fetch + resume can take up to 40s; run
                                // them on a blocking worker so the UI stays
                                // interactive and Ctrl+C still works.
                                restore_generation = restore_generation.wrapping_add(1);
                                let generation = restore_generation;
                                let tx = restore_tx.clone();
                                let provider = args.provider.clone();
                                let model = args.model.clone();
                                let max_tokens = args.max_tokens;
                                tokio::task::spawn_blocking(move || {
                                    let log = read_session_log(
                                        port,
                                        &session_id,
                                        std::time::Duration::from_secs(10),
                                    );
                                    // Resume only when the history arrived;
                                    // the resumed agent needs the same
                                    // provider/model route as fresh sessions —
                                    // an empty route makes the agent-loop
                                    // reject the turn ("has no provider/model").
                                    let resume_status: Option<
                                        Result<(u16, String), BridgeError>,
                                    > = match &log {
                                        Ok(_) => {
                                            let mut resume_body = json!({
                                                "sessionId": session_id,
                                                "provider": provider,
                                                "model": model,
                                            });
                                            if let Some(max_tokens) = max_tokens {
                                                resume_body["maxTokens"] = json!(max_tokens);
                                            }
                                            Some(post_json(
                                                port,
                                                "/resume",
                                                &resume_body.to_string(),
                                                std::time::Duration::from_secs(30),
                                            ))
                                        }
                                        Err(_) => None,
                                    };
                                    let _ = tx.send(RestoreOutcome {
                                        session_id,
                                        generation,
                                        log,
                                        resume_status,
                                    });
                                });
                            }
                        }
                    }
                    TermResult::NewSession => {
                        app.close_session_list();
                        // Drop the restored view and resume routing: the next
                        // prompt activates the SDK client's own session. Any
                        // restore still in flight is now stale.
                        restore_generation = restore_generation.wrapping_add(1);
                        app.start_fresh_session();
                        conversation.reset();
                        app.set_message("type a prompt to start a new session");
                    }
                    TermResult::QuestionMove { dq, do_ } => {
                        question_panel.move_cursor(dq, do_);
                        app.dirty = true;
                    }
                    TermResult::QuestionToggle => {
                        question_panel.toggle_cursor();
                        app.dirty = true;
                    }
                    TermResult::QuestionSubmit => {
                        submit_question_answer(&mut app, &mut question_panel);
                    }
                    TermResult::QuestionSkip => {
                        skip_pending_question(&mut app, &mut question_panel);
                    }
                    TermResult::ToggleTool => {
                        // Enter with an empty input toggles the latest
                        // completed tool card.
                        let latest = app
                            .active_state()
                            .and_then(|state| {
                                state
                                    .tool_calls
                                    .values()
                                    .filter(|call| call.result_text.is_some())
                                    .max_by_key(|call| (call.turn, call.step))
                                    .map(|call| call.call_id.clone())
                            });
                        if let Some(call_id) = latest {
                            conversation.toggle_tool(&call_id);
                            app.dirty = true;
                        }
                    }
                    TermResult::ToggleReasoning => {
                        if let Some(state) = app.active_state() {
                            conversation.toggle_reasoning(state);
                            app.dirty = true;
                        }
                    }
                    TermResult::IgnoreApproval => {
                        // Ignore = cancel the turn; the approval resolves
                        // cancelled and the panel drains on turn/end.
                        if interrupt_or_quit(&mut app, &client) {
                            break Ok(());
                        }
                    }
                    TermResult::Continue => {}
                }
            }
            event = client.next_event() => {
                let Some(event) = event else {
                    break Err(ClientError::Wire(dsh_wire::WireError::TransportClosed));
                };
                app.apply_client_event(event);
            }
            _ = ticker.tick() => {
                app.dirty = true;
                app.tick_message();
                // ~500ms cadence: 30ms tick * 17.
                question_poll_tick = question_poll_tick.wrapping_add(1);
                if question_poll_tick.is_multiple_of(17) {
                    poll_pending_questions(&mut app, &mut question_panel);
                }
            }
            _ = &mut ctrl_c => {
                if interrupt_or_quit(&mut app, &client) {
                    break Ok(());
                }
            }
            Some(outcome) = restore_rx.recv() => {
                // A newer restore or a fresh session invalidates this one.
                if outcome.generation == restore_generation {
                    match outcome.log {
                        Ok(log) => {
                            app.restore_session_log(&outcome.session_id, &log.events);
                            match outcome.resume_status {
                                // 200: loaded from persistence; 409: already
                                // live.
                                Some(Ok((status, _))) if status == 200 || status == 409 => {
                                    app.set_resumed_session(&outcome.session_id);
                                    app.message =
                                        Some(format!("restored {}", outcome.session_id));
                                }
                                Some(Ok((status, body))) => {
                                    app.message =
                                        Some(format!("restore failed: {status} {body}"));
                                }
                                Some(Err(e)) => {
                                    app.set_message(format!("restore failed: {e}"));
                                }
                                None => {}
                            }
                        }
                        Err(e) => {
                            app.set_message(format!("restore failed: {e}"));
                        }
                    }
                }
            }
        }
        // A Submit key sends the input buffer immediately: the runtime
        // queues it safely while a turn is running (SDK `followup` and the
        // bridge `/prompt` both splice into the next turn), so there is no
        // Ready gate. A latched Enter that fired later would surprise the
        // user — possibly into a different session.
        if submit_requested {
            submit_requested = false;
            if let Some(text) = input.submit() {
                if let Err(e) = input.save_history(&history_path) {
                    tracing::warn!(error = %e, "input history save failed");
                }
                let action = handle_submit(&text, &mut app, &mut client).await?;
                if action == SubmitAction::OpenSessionList {
                    refresh_session_list(&mut app, &mut session_list, config_dir.as_deref());
                }
            }
        }
        if app.dirty {
            let active = app.active_state();
            let approvals = app.active_approvals();
            let approval_height = if approvals.is_empty() { 0 } else { 4 };
            // Live command hint while typing a `/` command: one row above the
            // input editor.
            let hint_text = input.text();
            let hint_height = if hint_text.starts_with('/') { 1 } else { 0 };
            let question_height = if question_panel.pending.is_some() {
                6
            } else {
                0
            };
            terminal
                .draw(|frame| {
                    // The conversation slot is ALWAYS present (even with no
                    // session yet) and always consumed first, so the fixed
                    // input/status slots never slide into the elastic area.
                    let mut constraints = vec![Constraint::Min(3)];
                    if approval_height > 0 {
                        constraints.push(Constraint::Length(approval_height as u16));
                    }
                    if hint_height > 0 {
                        constraints.push(Constraint::Length(hint_height as u16));
                    }
                    if question_height > 0 {
                        constraints.push(Constraint::Length(question_height as u16));
                    }
                    constraints.push(Constraint::Length(3));
                    constraints.push(Constraint::Length(1));
                    let chunks = Layout::vertical(constraints).split(frame.area());
                    let mut next = 0;
                    let subagents: Vec<dsh_client::SubagentRun> = active
                        .map(|state| app.store.children_of(&state.session_id).to_vec())
                        .unwrap_or_default();
                    conversation.render(
                        active,
                        &dsh_tui::ThemeCtx {
                            mode: app.theme_mode,
                            no_color: app.no_color,
                        },
                        chunks[next],
                        frame.buffer_mut(),
                        &subagents,
                        &app.store,
                    );
                    next += 1;
                    if approval_height > 0 {
                        approval_panel.render(&approvals, chunks[next], frame.buffer_mut());
                        next += 1;
                    }
                    if hint_height > 0 {
                        command_hint.render(&hint_text, chunks[next], frame.buffer_mut());
                        next += 1;
                    }
                    if question_height > 0 {
                        question_panel.render(chunks[next], frame.buffer_mut());
                        next += 1;
                    }
                    input.render(chunks[next], frame.buffer_mut());
                    status_bar.render(&app, chunks[next + 1], frame.buffer_mut());
                    if app.session_list_open {
                        // The overlay floats above the fixed panes with a
                        // border frame of its own.
                        let overlay = frame.area();
                        session_list.render(overlay, frame.buffer_mut());
                    }
                })
                .map_err(|e| ClientError::Launch(format!("draw: {e}")))?;
            app.mark_clean();
        }
    };

    // Cleanup: leave the alternate screen, then dispose the runtime.
    disable_raw_mode().ok();
    crossterm::execute!(std::io::stdout(), crossterm::event::DisableMouseCapture).ok();
    execute!(std::io::stdout(), LeaveAlternateScreen).ok();
    let _ = client.close().await;
    result
}

/// Outcome of handling one terminal event.
enum TermResult {
    /// The app should quit.
    Quit,
    /// The input buffer should be submitted (sent when the app is ready).
    Submit,
    /// The user approved the first pending bridge approval.
    Approve,
    /// The user rejected the first pending bridge approval.
    Reject,
    /// Ctrl+R: (re)load the session list and toggle the overlay.
    ToggleList,
    /// Enter on a selected session: restore it.
    Restore,
    /// n: start a fresh session (close the list).
    NewSession,
    /// j/k or Up/Down inside the question panel.
    QuestionMove { dq: isize, do_: isize },
    /// space: toggle the option under the question cursor.
    QuestionToggle,
    /// Enter on the question panel: submit the answers.
    QuestionSubmit,
    /// Esc on the question panel: skip it (resolve with no answers).
    QuestionSkip,
    /// Enter with an empty input and completed tool calls: toggle the
    /// latest tool card.
    ToggleTool,
    /// Tab: toggle the latest assistant reasoning.
    ToggleReasoning,
    /// Esc on a pending approval: ignore it by cancelling the running turn
    /// (the approval then resolves cancelled on the seam side).
    IgnoreApproval,
    /// Nothing further to do.
    Continue,
}

/// One async restore's outcome, delivered to the main loop from a blocking
/// worker: the fetched log plus the `/resume` status (absent when the log
/// fetch failed, in which case resuming was skipped). The generation guards
/// against a stale outcome yanking the view after the user started a fresh
/// session or another restore.
struct RestoreOutcome {
    session_id: String,
    generation: u64,
    log: Result<SessionLogResponse, BridgeError>,
    resume_status: Option<Result<(u16, String), BridgeError>>,
}

/// Refreshes the session list from the bridge and opens the overlay. If the
/// bridge port is not known yet (slow child startup), rediscover it first.
fn refresh_session_list(
    app: &mut App,
    session_list: &mut SessionListView,
    config_dir: Option<&std::path::Path>,
) {
    if app.bridge_port().is_none() {
        if let Some(port) = discover_bridge_port(config_dir, std::time::Duration::from_secs(1)) {
            app.set_bridge_port(port);
        }
    }
    let Some(port) = app.bridge_port() else {
        app.set_message(
            "no bridge: session list unavailable (run with --config configs/tui.cordis.yml)",
        );
        return;
    };
    match list_sessions(port, std::time::Duration::from_secs(10)) {
        Ok(response) => {
            session_list.set_sessions(response.sessions);
            // Open the overlay when closed; refresh in place when already
            // open (Ctrl+R repeat or auto-repeat must not toggle it off).
            if !app.session_list_open {
                app.toggle_session_list();
            } else {
                app.dirty = true;
            }
        }
        Err(e) => {
            app.set_message(format!("session list failed: {e}"));
        }
    }
}

/// Polls the bridge for pending ask-user questions and updates the panel.
fn poll_pending_questions(app: &mut App, question_panel: &mut QuestionPanelView) {
    let Some(port) = app.bridge_port() else {
        return;
    };
    match get_pending_questions(port, std::time::Duration::from_secs(2)) {
        Ok(response) => {
            let first = response.pending.into_iter().next();
            let changed = match (&question_panel.pending, &first) {
                (None, None) => false,
                (Some(a), Some(b)) => a.ask_id != b.ask_id,
                _ => true,
            };
            if changed {
                question_panel.set_pending(first);
                app.dirty = true;
            }
        }
        Err(_) => {
            // Transient (runtime restarting); keep the panel as-is.
        }
    }
}

/// Submits the pending question's answers over the bridge.
fn submit_question_answer(app: &mut App, question_panel: &mut QuestionPanelView) {
    let Some(port) = app.bridge_port() else {
        return;
    };
    let Some(pending) = question_panel.pending.clone() else {
        return;
    };
    let answers = question_panel.answers(&[]);
    match answer_question(
        port,
        &pending.ask_id,
        &answers,
        std::time::Duration::from_secs(5),
    ) {
        Ok(()) => {
            question_panel.set_pending(None);
            app.set_message("question answered");
        }
        Err(e) => {
            app.set_message(format!("question answer failed: {e}"));
        }
    }
}

/// Skips the pending question by resolving it with NO answers, ignoring any
/// current selections; the turn resumes without them (Esc).
fn skip_pending_question(app: &mut App, question_panel: &mut QuestionPanelView) {
    let Some(port) = app.bridge_port() else {
        app.set_message("no bridge: cannot skip question");
        return;
    };
    let Some(pending) = question_panel.pending.clone() else {
        return;
    };
    match answer_question(
        port,
        &pending.ask_id,
        &[],
        std::time::Duration::from_secs(5),
    ) {
        Ok(()) => {
            question_panel.set_pending(None);
            app.set_message("question skipped");
        }
        Err(e) => {
            app.set_message(format!("question skip failed: {e}"));
        }
    }
}

/// Answers the first pending bridge approval and clears it from the app.
/// The bridge port comes from startup discovery (`App::bridge_port`), not
/// from the approval event (the event carries no wrapper fields).
fn answer_pending_approval(app: &mut App, allow: bool) {
    let Some(port) = app.bridge_port() else {
        app.set_message("no bridge: cannot answer approval");
        return;
    };
    if let Some(first) = app.active_approvals().into_iter().next() {
        let interaction_id = first.interaction_id.clone();
        match answer_approval(
            port,
            &first.interaction_id,
            allow,
            std::time::Duration::from_secs(5),
        ) {
            Ok(()) => {
                app.take_approval(&interaction_id);
                app.set_message("approval answered");
            }
            Err(e) => {
                app.set_message(format!("approval answer failed: {e}"));
            }
        }
    }
}

/// Blocks on the full-screen key-entry prompt until Enter confirms (the
/// entered key is never echoed) or Esc quits. Runs before the runtime
/// spawn, so a plain blocking read is fine here.
fn prompt_api_key(
    terminal: &mut Terminal<CrosstermBackend<std::io::Stdout>>,
) -> Result<String, ClientError> {
    let mut view = dsh_tui::KeyPromptView::default();
    let theme = dsh_tui::ThemeCtx {
        mode: dsh_tui::theme::mode_from_background(),
        no_color: dsh_tui::theme::no_color_from_env(),
    };
    loop {
        terminal
            .draw(|frame| view.render(frame.area(), frame.buffer_mut(), &theme))
            .map_err(|e| ClientError::Launch(format!("key prompt draw: {e}")))?;
        match crossterm::event::read() {
            Ok(crossterm::event::Event::Key(key))
                if key.kind == crossterm::event::KeyEventKind::Press =>
            {
                match view.feed(key) {
                    dsh_tui::KeyPromptAction::None => {}
                    dsh_tui::KeyPromptAction::Confirm => return Ok(view.take()),
                    dsh_tui::KeyPromptAction::Cancel => {
                        return Err(ClientError::Launch(
                            "no API key provided — DEEPSEEK_API_KEY is required".into(),
                        ));
                    }
                }
            }
            Ok(_) => {}
            Err(e) => return Err(ClientError::Launch(format!("key prompt read: {e}"))),
        }
    }
}

/// One Ctrl+C: cancels the running turn through the bridge on the first
/// press, quits on the second or when idle (or without a bridge). Returns
/// true when the app should quit.
fn interrupt_or_quit(app: &mut App, client: &HarnessClient) -> bool {
    match app.interrupt_action() {
        InterruptAction::Cancel { port } => {
            let body =
                json!({ "sessionId": app.action_session_id(client.session_id()) }).to_string();
            match post_json(port, "/cancel", &body, std::time::Duration::from_secs(5)) {
                Ok((status, _)) if (200..300).contains(&status) => {
                    app.mark_cancel_requested();
                    app.set_message("cancel requested");
                }
                Ok((status, body)) => {
                    app.set_message(format!("cancel failed: {status} {body}"));
                }
                Err(e) => {
                    app.set_message(format!("cancel failed: {e}"));
                }
            }
            false
        }
        InterruptAction::Quit => {
            app.request_quit();
            true
        }
    }
}

/// What a submitted line asked the loop to do beyond its local handling.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SubmitAction {
    /// Nothing further.
    None,
    /// `/sessions`: open the session-list overlay.
    OpenSessionList,
}

/// One submitted line: slash commands run locally (or through the bridge),
/// everything else is a prompt. Commands never reach the model.
async fn handle_submit(
    text: &str,
    app: &mut App,
    client: &mut HarnessClient,
) -> Result<SubmitAction, ClientError> {
    match parse_command(text) {
        Some(Command::Help) => {
            app.set_message(
                "/help /quit /policy ask|never /theme dark|light /sessions /rename <title>",
            );
            Ok(SubmitAction::None)
        }
        Some(Command::Quit) => {
            app.request_quit();
            Ok(SubmitAction::None)
        }
        Some(Command::Theme { mode }) => {
            app.theme_mode = mode;
            app.dirty = true;
            app.set_message(format!("theme set to {mode:?}"));
            Ok(SubmitAction::None)
        }
        Some(Command::Sessions) => Ok(SubmitAction::OpenSessionList),
        Some(Command::Rename { title }) => {
            // Renames the active (live) session: restore it first when it is
            // not the one on screen.
            let Some(port) = app.bridge_port() else {
                app.set_message("no bridge: /rename unavailable");
                return Ok(SubmitAction::None);
            };
            let body = json!({
                "sessionId": app.action_session_id(client.session_id()),
                "title": title,
            })
            .to_string();
            match post_json(port, "/rename", &body, std::time::Duration::from_secs(5)) {
                Ok((status, _)) if (200..300).contains(&status) => {
                    app.set_message("session renamed");
                }
                Ok((status, body)) => {
                    app.set_message(format!("rename failed: {status} {body}"));
                }
                Err(e) => {
                    app.set_message(format!("rename failed: {e}"));
                }
            }
            Ok(SubmitAction::None)
        }
        Some(Command::Policy { policy }) => {
            let policy_label = policy.clone();
            let Some(port) = app.bridge_port() else {
                app.set_message("no bridge: /policy unavailable");
                return Ok(SubmitAction::None);
            };
            let body = json!({
                "sessionId": app.action_session_id(client.session_id()),
                "policy": policy,
            })
            .to_string();
            match post_json(port, "/policy", &body, std::time::Duration::from_secs(5)) {
                Ok((status, _)) if (200..300).contains(&status) => {
                    app.set_message(format!("policy set to {policy_label}"));
                }
                Ok((status, body)) => {
                    app.set_message(format!("policy failed: {status} {body}"));
                }
                Err(e) => {
                    app.set_message(format!("policy failed: {e}"));
                }
            }
            Ok(SubmitAction::None)
        }
        None if text.starts_with('/') => {
            app.set_message(format!("unknown command: {text} (try /help)"));
            Ok(SubmitAction::None)
        }
        None => {
            if app.resumed_session.is_some() {
                // A restored session's prompts go through the bridge so they
                // land on the resumed live agent (the SDK server does not
                // know the session id).
                let Some(port) = app.bridge_port() else {
                    app.set_message("no bridge: cannot prompt restored session");
                    return Ok(SubmitAction::None);
                };
                let body = json!({
                    "sessionId": app.action_session_id(client.session_id()),
                    "text": text,
                })
                .to_string();
                match post_json(port, "/prompt", &body, std::time::Duration::from_secs(10)) {
                    Ok((status, _)) if (200..300).contains(&status) => {
                        app.set_message("queued");
                    }
                    Ok((status, body)) => {
                        app.set_message(format!("prompt failed: {status} {body}"));
                    }
                    Err(e) => {
                        app.set_message(format!("prompt failed: {e}"));
                    }
                }
            } else {
                // Activate the SDK client's own session BEFORE sending: after
                // a restore the store's first session is the old one, so the
                // fresh reply would otherwise land on an invisible session.
                app.activate_session(client.session_id());
                client.prompt(text).await?;
                app.set_message("queued");
            }
            Ok(SubmitAction::None)
        }
    }
}

/// Handles one terminal event; editor keys feed the input view, scroll keys
/// move the conversation, and control keys act on the app. While the session
/// list overlay is open, j/k/Enter/n/Esc act on the list instead; while a
/// question is pending, j/k/space/Enter act on the question panel.
fn handle_terminal_event(
    event: &TermEvent,
    app: &mut App,
    input: &mut InputView,
    conversation: &mut ConversationView,
    session_list: &mut SessionListView,
    question_panel: &mut QuestionPanelView,
) -> TermResult {
    // Only Press events carry intent: Windows terminals deliver a separate
    // Release event per keypress (and Repeat while held), and handling all
    // of them makes every key act twice — e.g. j/↓ moved the session list
    // two rows per press.
    if let TermEvent::Key(key) = event {
        if key.kind != crossterm::event::KeyEventKind::Press {
            return TermResult::Continue;
        }
    }
    // The session list overlay owns the keys while open.
    if app.session_list_open {
        if let TermEvent::Key(key) = event {
            match key.code {
                KeyCode::Char('j') | KeyCode::Down => {
                    session_list.move_selection(1);
                    return TermResult::Continue;
                }
                KeyCode::Char('k') | KeyCode::Up => {
                    session_list.move_selection(-1);
                    return TermResult::Continue;
                }
                KeyCode::Enter => return TermResult::Restore,
                KeyCode::Char('n') => return TermResult::NewSession,
                KeyCode::Esc => {
                    app.close_session_list();
                    return TermResult::Continue;
                }
                // Ctrl+R while open: refresh the list instead of closing —
                // key auto-repeat must never toggle the overlay off.
                KeyCode::Char('r') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                    return TermResult::ToggleList;
                }
                _ => {}
            }
        }
        return TermResult::Continue;
    }
    // While a question is pending, its keys own the terminal.
    if question_panel.pending.is_some() {
        if let TermEvent::Key(key) = event {
            match key.code {
                KeyCode::Char('j') | KeyCode::Down => {
                    return TermResult::QuestionMove { dq: 0, do_: 1 };
                }
                KeyCode::Char('k') | KeyCode::Up => {
                    return TermResult::QuestionMove { dq: 0, do_: -1 };
                }
                KeyCode::Char(' ') => return TermResult::QuestionToggle,
                KeyCode::Enter => return TermResult::QuestionSubmit,
                // Esc skips the question: resolve with no answers so the
                // turn resumes and the panel does not bounce back on the
                // next poll.
                KeyCode::Esc => return TermResult::QuestionSkip,
                _ => {}
            }
        }
        return TermResult::Continue;
    }
    // While an approval is pending, y/n answer it before any editor key;
    // Esc ignores it (cancels the turn — the approval resolves cancelled).
    if !app.active_approvals().is_empty() {
        if let TermEvent::Key(key) = event {
            match key.code {
                KeyCode::Char('y') => return TermResult::Approve,
                KeyCode::Char('n') => return TermResult::Reject,
                KeyCode::Esc => return TermResult::IgnoreApproval,
                _ => {}
            }
        }
    }
    match map_event(event) {
        Action::Quit => {
            // The loop decides: cancel the running turn first, quit second.
            TermResult::Quit
        }
        Action::ToggleSessionList => TermResult::ToggleList,
        Action::ToggleReasoning => TermResult::ToggleReasoning,
        Action::Submit => {
            // Empty input + completed tool calls: Enter toggles the latest
            // tool card instead of submitting nothing.
            if input.is_empty()
                && app
                    .active_state()
                    .map(|state| state.tool_calls.values().any(|c| c.result_text.is_some()))
                    .unwrap_or(false)
            {
                TermResult::ToggleTool
            } else {
                TermResult::Submit
            }
        }
        Action::Newline => {
            input.feed(event);
            TermResult::Continue
        }
        Action::HistoryPrev => {
            input.history_prev();
            TermResult::Continue
        }
        Action::HistoryNext => {
            input.history_next();
            TermResult::Continue
        }
        Action::ScrollUp => {
            conversation.scroll_up(3);
            TermResult::Continue
        }
        Action::ScrollDown => {
            conversation.scroll_down(3);
            TermResult::Continue
        }
        Action::ScrollBottom => {
            conversation.scroll_to_bottom();
            TermResult::Continue
        }
        Action::None => {
            // Mouse: wheel scrolls the conversation; a left click on a tool
            // card's summary line toggles it open/closed.
            if let TermEvent::Mouse(mouse) = event {
                match mouse.kind {
                    crossterm::event::MouseEventKind::ScrollUp => {
                        conversation.scroll_up(3);
                        return TermResult::Continue;
                    }
                    crossterm::event::MouseEventKind::ScrollDown => {
                        conversation.scroll_down(3);
                        return TermResult::Continue;
                    }
                    crossterm::event::MouseEventKind::Up(crossterm::event::MouseButton::Left) => {
                        // The conversation pane starts at the top of the
                        // screen, so the pane-relative row equals the global
                        // row. Ignore clicks while an overlay or panel owns
                        // the terminal.
                        if !app.session_list_open
                            && question_panel.pending.is_none()
                            && app.active_approvals().is_empty()
                        {
                            if let Some(fold) = conversation.fold_at(mouse.row) {
                                conversation.toggle_fold(&fold);
                                app.dirty = true;
                            }
                        }
                        return TermResult::Continue;
                    }
                    _ => {}
                }
            }
            // Ctrl+C also arrives as a key event on some terminals; route it
            // through the same interrupt path even though the key map
            // classifies it as unbound here.
            if let TermEvent::Key(key) = event {
                if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
                    return TermResult::Quit;
                }
            }
            input.feed(event);
            TermResult::Continue
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn empty_views() -> (
        InputView,
        ConversationView,
        SessionListView,
        QuestionPanelView,
    ) {
        (
            InputView::new(),
            ConversationView::new(),
            SessionListView::default(),
            QuestionPanelView::default(),
        )
    }

    fn key_event(code: KeyCode, modifiers: KeyModifiers) -> TermEvent {
        TermEvent::Key(crossterm::event::KeyEvent::new(code, modifiers))
    }

    fn release_event(code: KeyCode) -> TermEvent {
        let mut key = crossterm::event::KeyEvent::new(code, KeyModifiers::NONE);
        key.kind = crossterm::event::KeyEventKind::Release;
        TermEvent::Key(key)
    }

    #[test]
    fn esc_skips_the_pending_question() {
        let mut app = App::new();
        app.mark_connected();
        let (mut input, mut conversation, mut session_list, mut question_panel) = empty_views();
        question_panel.set_pending(Some(dsh_client::PendingQuestion {
            ask_id: "q1".into(),
            questions: vec![dsh_client::QuestionItem {
                id: "i1".into(),
                question: "pick one".into(),
                detail: None,
                header: None,
                options: vec![dsh_client::QuestionOption {
                    label: "a".into(),
                    description: None,
                }],
                multi_select: false,
            }],
        }));
        let result = handle_terminal_event(
            &key_event(KeyCode::Esc, KeyModifiers::NONE),
            &mut app,
            &mut input,
            &mut conversation,
            &mut session_list,
            &mut question_panel,
        );
        assert!(
            matches!(result, TermResult::QuestionSkip),
            "Esc on the question panel must skip, not feed the editor"
        );
        assert!(
            question_panel.pending.is_some(),
            "panel stays until the bridge answers"
        );
    }

    #[test]
    fn release_events_do_not_move_the_session_list() {
        let mut app = App::new();
        app.mark_connected();
        app.toggle_session_list();
        let (mut input, mut conversation, mut session_list, mut question_panel) = empty_views();
        // Two sessions; a Press moves once, its Release must not move again.
        session_list.set_sessions(vec![
            dsh_client::SessionSummary {
                id: "s1".into(),
                created_at: 0,
                live: false,
                persisted: true,
                title: None,
            },
            dsh_client::SessionSummary {
                id: "s2".into(),
                // Equal timestamps keep the input order under the list's
                // live-first, newest-first sort.
                created_at: 0,
                live: false,
                persisted: true,
                title: None,
            },
        ]);
        let press = handle_terminal_event(
            &key_event(KeyCode::Char('j'), KeyModifiers::NONE),
            &mut app,
            &mut input,
            &mut conversation,
            &mut session_list,
            &mut question_panel,
        );
        assert!(matches!(press, TermResult::Continue));
        // One Press from index 0 moves exactly one row.
        assert_eq!(
            session_list.selected_session().map(|s| s.id.as_str()),
            Some("s2")
        );
        let release = handle_terminal_event(
            &release_event(KeyCode::Char('j')),
            &mut app,
            &mut input,
            &mut conversation,
            &mut session_list,
            &mut question_panel,
        );
        assert!(matches!(release, TermResult::Continue));
        assert_eq!(
            session_list.selected_session().map(|s| s.id.as_str()),
            Some("s2"),
            "Release must not advance the selection (Windows sends both events)"
        );
    }

    #[test]
    fn ctrl_r_while_list_open_does_not_close_it() {
        let mut app = App::new();
        app.mark_connected();
        app.toggle_session_list();
        let (mut input, mut conversation, mut session_list, mut question_panel) = empty_views();
        // Auto-repeat of Ctrl+R while open must keep the overlay open (the
        // loop refreshes in place instead of toggling it off).
        let result = handle_terminal_event(
            &key_event(KeyCode::Char('r'), KeyModifiers::CONTROL),
            &mut app,
            &mut input,
            &mut conversation,
            &mut session_list,
            &mut question_panel,
        );
        assert!(matches!(result, TermResult::ToggleList));
        assert!(
            app.session_list_open,
            "Ctrl+R repeat must not close the list"
        );
    }

    #[test]
    fn esc_closes_the_list_and_plain_r_does_not() {
        let mut app = App::new();
        app.mark_connected();
        app.toggle_session_list();
        let (mut input, mut conversation, mut session_list, mut question_panel) = empty_views();
        // Plain 'r' (no Ctrl) while open is ignored — only Ctrl+R refreshes.
        let result = handle_terminal_event(
            &key_event(KeyCode::Char('r'), KeyModifiers::NONE),
            &mut app,
            &mut input,
            &mut conversation,
            &mut session_list,
            &mut question_panel,
        );
        assert!(matches!(result, TermResult::Continue));
        assert!(app.session_list_open);
        // Esc closes.
        let result = handle_terminal_event(
            &key_event(KeyCode::Esc, KeyModifiers::NONE),
            &mut app,
            &mut input,
            &mut conversation,
            &mut session_list,
            &mut question_panel,
        );
        assert!(matches!(result, TermResult::Continue));
        assert!(!app.session_list_open);
    }

    #[test]
    fn discover_bridge_port_accepts_a_live_port() {
        let dir = std::env::temp_dir().join(format!("dsh-bridge-disc-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::fs::write(dir.join(".bridge-port"), port.to_string()).unwrap();
        let found = discover_bridge_port(Some(&dir), std::time::Duration::from_secs(1));
        assert_eq!(found, Some(port));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn discover_bridge_port_rejects_a_dead_port() {
        let dir = std::env::temp_dir().join(format!("dsh-bridge-dead-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // Bind then drop: nothing listens here anymore.
        let port = {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            listener.local_addr().unwrap().port()
        };
        std::fs::write(dir.join(".bridge-port"), port.to_string()).unwrap();
        let found = discover_bridge_port(Some(&dir), std::time::Duration::from_millis(400));
        assert_eq!(found, None, "dead port must not fake a bridge");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn discover_bridge_port_returns_none_without_a_file() {
        let found = discover_bridge_port(None, std::time::Duration::from_millis(100));
        assert_eq!(found, None);
    }
}
