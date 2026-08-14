//! T6-0 resume POC: a session survives a runtime restart and is resumed
//! through the bridge (`POST /resume` + `POST /prompt`). The runtime is
//! torn down and respawned with the SAME session id and session root; the
//! bridge resumes the persisted session, and a follow-up prompt completes a
//! new turn on it. No vendored source is touched.

mod common;

use std::time::Duration;

use common::{
    acquire_bridge_lock, bridge_port_file, ensure_dsh_plugin_links, harness_built, harness_dir,
    mock_env, spawn_mock_llm, temp_session_root, wait_for_bridge_port, wrapper_root, MockSpec,
};
use dsh_client::{list_sessions, post_json, read_session_log, HarnessClient, InitOptions};
use dsh_tui::App;
use serde_json::json;

const SESSION_ID: &str = "tui-poc-resume-1";

fn init_options(cwd: &str) -> InitOptions {
    InitOptions {
        cwd: cwd.to_string(),
        provider: "deepseek-official".into(),
        model: "deepseek-v4-flash".into(),
        max_tokens: None,
        session_id: Some(SESSION_ID.into()),
    }
}

async fn spawn_runtime(
    spec: &dsh_client::RuntimeSpec,
    env: &[(String, String)],
    cwd: &str,
) -> HarnessClient {
    HarnessClient::spawn(spec.clone(), env, init_options(cwd))
        .await
        .expect("spawn + initialize")
}

/// Folds events until a turn completes with an assistant message.
async fn run_turn_to_completion(client: &mut HarnessClient, app: &mut App) {
    loop {
        let Some(event) = client.next_event().await else {
            panic!("event stream closed mid-turn");
        };
        app.apply_client_event(event);
        if let Some(state) = app.active_state() {
            if state.last_turn_end_reason.as_deref() == Some("completed") {
                return;
            }
        }
    }
}

#[tokio::test]
async fn t6_resume_survives_restart_and_follows_up() {
    let harness = harness_dir();
    if !harness_built(&harness) {
        eprintln!(
            "SKIP: runtime bin not found at {} — build the harness first",
            common::runtime_bin(&harness).display()
        );
        return;
    }

    ensure_dsh_plugin_links();
    // Serialize against other runtime-spawning tests: every bridge publishes
    // its port to the same configs/.bridge-port file.
    let _bridge_lock = acquire_bridge_lock(Duration::from_secs(600)).await;

    // The mock repeats so both the first turn and the resumed follow-up
    // succeed; --repeat-last keeps the sequence from exhausting.
    let (mut mock, mock_base_url) = spawn_mock_llm(&MockSpec {
        sequence: "success".into(),
        success_text: Some("mock answer".into()),
        ..MockSpec::default()
    })
    .await;
    let session_root = temp_session_root();

    let config = wrapper_root().join("configs/tui.cordis.yml");
    assert!(config.is_file(), "tui.cordis.yml missing at {config:?}");
    let spec = dsh_client::discover_runtime(Some(&harness))
        .expect("discover runtime")
        .with_config(config);
    let env = mock_env(&mock_base_url, &session_root);
    let cwd = session_root.to_string_lossy().into_owned();

    tokio::time::timeout(Duration::from_secs(180), async {
        // First runtime: prompt once, let the turn finish, then close so the
        // session persists to disk.
        let mut first = spawn_runtime(&spec, &env, &cwd).await;
        let mut app = App::new();
        app.mark_connected();
        let _ = first.prompt("first prompt").await.expect("prompt enqueue");
        run_turn_to_completion(&mut first, &mut app).await;
        first.close().await.expect("clean close");
        drop(first);
        // Drop the first runtime's stale port file so the second bridge's
        // port is the only one the wait can observe.
        let _ = std::fs::remove_file(bridge_port_file());

        // Second runtime: same session id + root. The SDK server has no
        // memory of the session; the bridge must resume it from persistence.
        // The port comes from the startup file (no session exists yet to
        // broadcast on).
        let mut second = spawn_runtime(&spec, &env, &cwd).await;
        let mut app = App::new();
        app.mark_connected();
        let port = wait_for_bridge_port(Duration::from_secs(30)).await;

        let body = json!({
            "sessionId": SESSION_ID,
            "provider": "deepseek-official",
            "model": "deepseek-v4-flash",
        })
        .to_string();
        let (status, response) =
            post_json(port, "/resume", &body, Duration::from_secs(30)).expect("post /resume");
        assert_eq!(status, 200, "resume answered {status}: {response}");

        // A follow-up prompt on the resumed agent completes a new turn.
        let body = json!({ "sessionId": SESSION_ID, "text": "follow up" }).to_string();
        let (status, response) =
            post_json(port, "/prompt", &body, Duration::from_secs(10)).expect("post /prompt");
        assert_eq!(status, 200, "prompt answered {status}: {response}");
        run_turn_to_completion(&mut second, &mut app).await;

        // The resumed session folded the follow-up turn cleanly and stayed
        // known vocabulary throughout.
        let state = app.active_state().expect("active state");
        assert!(
            state.reconstruction_ok(),
            "resumed log must be known vocabulary"
        );
        assert!(state.protocol_error.is_none());
        assert!(
            state
                .messages
                .iter()
                .any(|m| m.role == "user" && m.text.contains("follow up")),
            "follow-up user message must be folded"
        );

        second.close().await.expect("clean close");
    })
    .await
    .expect("T6-0 resume scenario exceeded 180s");

    let _ = mock.kill().await;
    let _ = mock.wait().await;
    let _ = std::fs::remove_dir_all(&session_root);
    let _ = std::fs::remove_file(bridge_port_file());
}

/// Consumes events until the user message `user_text` is folded AND a
/// turn/end for a turn numbered at least `min_turn` arrives. The restored
/// log already ends with an older completed turn, so the fold's stale
/// `last_turn_end_reason` cannot gate the wait; the turn number from the
/// live events is the only reliable boundary. Returns the folded reason and
/// the assistant message count after the new turn settled.
async fn wait_for_followup_turn(
    client: &mut HarnessClient,
    app: &mut App,
    min_turn: u64,
    user_text: &str,
) -> (Option<String>, usize) {
    let mut saw_user_message = false;
    loop {
        let Some(event) = client.next_event().await else {
            panic!("event stream closed mid-turn");
        };
        let new_turn_ended = matches!(
            &event,
            dsh_client::ClientEvent::SessionEvent(n)
                if n.event.kind == "turn/end"
                    && n.event.data.get("turn").and_then(|v| v.as_u64()).unwrap_or(0) >= min_turn
        );
        app.apply_client_event(event);
        let state = app.active_state().expect("active state");
        if state
            .messages
            .iter()
            .any(|m| m.role == "user" && m.text.contains(user_text))
        {
            saw_user_message = true;
        }
        if saw_user_message && new_turn_ended {
            let state = app.active_state().expect("active state");
            return (
                state.last_turn_end_reason.clone(),
                state
                    .messages
                    .iter()
                    .filter(|m| m.role == "assistant")
                    .count(),
            );
        }
    }
}

/// Renders the app's active session through the real ConversationView and
/// returns the on-screen text — rendering-level assertions catch view
/// regressions (e.g. stale caches) that state-level assertions cannot.
fn render_active(app: &App) -> String {
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;
    let backend = TestBackend::new(120, 40);
    let mut terminal = Terminal::new(backend).unwrap();
    let mut view = dsh_tui::views::ConversationView::new();
    let theme = dsh_tui::ThemeCtx {
        mode: dsh_tui::ThemeMode::Dark,
        no_color: false,
    };
    let subagents: Vec<dsh_client::SubagentRun> = app
        .active_session
        .as_deref()
        .map(|id| app.store.children_of(id).to_vec())
        .unwrap_or_default();
    terminal
        .draw(|frame| {
            view.render(
                app.active_state(),
                &theme,
                frame.area(),
                frame.buffer_mut(),
                &subagents,
                &app.store,
            );
        })
        .unwrap();
    let buf = terminal.backend().buffer().clone();
    let width = buf.area.width as usize;
    (0..buf.area.height as usize)
        .map(|row| {
            (0..width)
                .map(|col| buf[(col as u16, row as u16)].symbol())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The real TUI restore flow with MINTED session ids (the TUI spawns without
/// a session id, so a restored session's id never equals the client's):
/// list + read the log + `/resume` (with the provider/model route, exactly
/// like the TUI), then a follow-up prompt routed through the bridge must
/// land in the RESTORED session's view — not in a fresh session the SDK
/// server would create for the client's own id.
#[tokio::test]
async fn t6_tui_restore_follows_up_on_the_restored_session() {
    let harness = harness_dir();
    if !harness_built(&harness) {
        eprintln!(
            "SKIP: runtime bin not found at {} — build the harness first",
            common::runtime_bin(&harness).display()
        );
        return;
    }

    ensure_dsh_plugin_links();
    // Serialize against other runtime-spawning tests: every bridge publishes
    // its port to the same configs/.bridge-port file.
    let _bridge_lock = acquire_bridge_lock(Duration::from_secs(600)).await;

    let (mut mock, mock_base_url) = spawn_mock_llm(&MockSpec {
        sequence: "success".into(),
        success_text: Some("mock answer".into()),
        ..MockSpec::default()
    })
    .await;
    let session_root = temp_session_root();

    let config = wrapper_root().join("configs/tui.cordis.yml");
    assert!(config.is_file(), "tui.cordis.yml missing at {config:?}");
    let spec = dsh_client::discover_runtime(Some(&harness))
        .expect("discover runtime")
        .with_config(config);
    let env = mock_env(&mock_base_url, &session_root);
    let cwd = session_root.to_string_lossy().into_owned();
    let init = |cwd: &str| InitOptions {
        cwd: cwd.to_string(),
        provider: "deepseek-official".into(),
        model: "deepseek-v4-flash".into(),
        max_tokens: None,
        // The TUI passes no session id; the client mints one per spawn.
        session_id: None,
    };

    tokio::time::timeout(Duration::from_secs(240), async {
        // First runtime: minted session id, one prompt, turn completes, close
        // so the session persists to disk.
        let mut first = HarnessClient::spawn(spec.clone(), &env, init(&cwd))
            .await
            .expect("spawn + initialize");
        let mut app = App::new();
        app.mark_connected();
        let _ = first.prompt("first prompt").await.expect("prompt enqueue");
        run_turn_to_completion(&mut first, &mut app).await;
        let persisted_id = first.session_id().to_string();
        first.close().await.expect("clean close");
        drop(first);
        // Drop the first runtime's stale port file so the second bridge's
        // port is the only one the wait can observe.
        let _ = std::fs::remove_file(bridge_port_file());

        // Second runtime: a DIFFERENT minted id. The SDK server has no memory
        // of the persisted session; the TUI restore flow must resume it.
        let mut second = HarnessClient::spawn(spec.clone(), &env, init(&cwd))
            .await
            .expect("spawn + initialize");
        assert_ne!(second.session_id(), persisted_id, "minted ids must differ");
        let mut app = App::new();
        app.mark_connected();
        let port = wait_for_bridge_port(Duration::from_secs(30)).await;

        // TUI restore: list, read the log into the store, resume with the
        // same provider/model route fresh sessions use (the resumed agent
        // would otherwise have no route and every message would error).
        let listing = list_sessions(port, Duration::from_secs(10)).expect("list sessions");
        let restored = listing
            .sessions
            .iter()
            .find(|s| s.id == persisted_id)
            .unwrap_or_else(|| panic!("persisted session {persisted_id} not listed"));
        assert!(!restored.live, "closed session must not be live");
        let log = read_session_log(port, &persisted_id, Duration::from_secs(10))
            .expect("read session log");
        app.restore_session_log(&persisted_id, &log.events);
        assert_eq!(app.active_session.as_deref(), Some(persisted_id.as_str()));
        let body = json!({
            "sessionId": persisted_id,
            "provider": "deepseek-official",
            "model": "deepseek-v4-flash",
        })
        .to_string();
        let (status, response) =
            post_json(port, "/resume", &body, Duration::from_secs(30)).expect("post /resume");
        assert_eq!(status, 200, "resume answered {status}: {response}");

        // TUI prompt routing for a resumed session: through the bridge. A
        // session/prompt here would create a fresh session under the second
        // runtime's minted id and the reply would never reach this view.
        let body = json!({ "sessionId": persisted_id, "text": "follow up" }).to_string();
        let (status, response) =
            post_json(port, "/prompt", &body, Duration::from_secs(10)).expect("post /prompt");
        assert_eq!(status, 200, "prompt answered {status}: {response}");
        let (reason, assistant_count) =
            wait_for_followup_turn(&mut second, &mut app, 2, "follow up").await;

        // The follow-up turn must complete AND produce its own reply in the
        // RESTORED session's view (the restored log already contains one
        // "mock answer" from the first turn, so count >= 2 proves the new
        // turn streamed its own assistant message).
        assert_eq!(
            reason.as_deref(),
            Some("completed"),
            "follow-up turn must complete"
        );
        assert!(
            assistant_count >= 2,
            "follow-up must produce its own assistant reply; have {assistant_count}"
        );
        let state = app.active_state().expect("active state");
        assert!(
            state
                .messages
                .iter()
                .any(|m| m.role == "user" && m.text.contains("follow up")),
            "follow-up user message must fold into the restored session"
        );
        assert!(
            state
                .messages
                .iter()
                .any(|m| m.role == "assistant" && m.text.contains("mock answer")),
            "reply must fold into the restored session"
        );

        // The RENDERED conversation must show the resumed turn's reply too
        // (the view is the user-visible surface, not just the fold state).
        let rendered = render_active(&app);
        assert!(
            rendered.contains("follow up") && rendered.contains("mock answer"),
            "rendered conversation must show the resumed turn: {rendered:?}"
        );

        // Rename the resumed session through the bridge; the title service
        // pins a known `session/title` event and the list reflects it.
        let body = json!({
            "sessionId": persisted_id,
            "title": "renamed by tui",
        })
        .to_string();
        let (status, response) =
            post_json(port, "/rename", &body, Duration::from_secs(10)).expect("post /rename");
        assert_eq!(status, 200, "rename answered {status}: {response}");
        let listing = list_sessions(port, Duration::from_secs(10)).expect("list sessions");
        let renamed = listing
            .sessions
            .iter()
            .find(|s| s.id == persisted_id)
            .unwrap_or_else(|| panic!("renamed session {persisted_id} not listed"));
        assert_eq!(
            renamed.title.as_deref(),
            Some("renamed by tui"),
            "list must show the pinned title"
        );

        second.close().await.expect("clean close");
    })
    .await
    .expect("TUI restore scenario exceeded 240s");

    let _ = mock.kill().await;
    let _ = mock.wait().await;
    let _ = std::fs::remove_dir_all(&session_root);
    let _ = std::fs::remove_file(bridge_port_file());
}

/// The regression behind "message after restore errors": resuming WITHOUT
/// the provider/model route creates an agent that cannot call the model —
/// the resumed turn fails with "has no provider/model" and no reply ever
/// streams. The TUI always sends the route; this pins why.
#[tokio::test]
async fn t6_resume_without_route_fails_the_resumed_turn() {
    let harness = harness_dir();
    if !harness_built(&harness) {
        eprintln!(
            "SKIP: runtime bin not found at {} — build the harness first",
            common::runtime_bin(&harness).display()
        );
        return;
    }

    ensure_dsh_plugin_links();
    // Serialize against other runtime-spawning tests: every bridge publishes
    // its port to the same configs/.bridge-port file.
    let _bridge_lock = acquire_bridge_lock(Duration::from_secs(600)).await;

    let (mut mock, mock_base_url) = spawn_mock_llm(&MockSpec {
        sequence: "success".into(),
        success_text: Some("mock answer".into()),
        ..MockSpec::default()
    })
    .await;
    let session_root = temp_session_root();

    let config = wrapper_root().join("configs/tui.cordis.yml");
    assert!(config.is_file(), "tui.cordis.yml missing at {config:?}");
    let spec = dsh_client::discover_runtime(Some(&harness))
        .expect("discover runtime")
        .with_config(config);
    let env = mock_env(&mock_base_url, &session_root);
    let cwd = session_root.to_string_lossy().into_owned();

    tokio::time::timeout(Duration::from_secs(240), async {
        // First runtime: one completed turn, close so the session (with its
        // request/header route) persists.
        let mut first = spawn_runtime(&spec, &env, &cwd).await;
        let mut app = App::new();
        app.mark_connected();
        let _ = first.prompt("first prompt").await.expect("prompt enqueue");
        run_turn_to_completion(&mut first, &mut app).await;
        first.close().await.expect("clean close");
        drop(first);
        let _ = std::fs::remove_file(bridge_port_file());

        // Second runtime: resume with an EMPTY agentOptions body (no route).
        let mut second = spawn_runtime(&spec, &env, &cwd).await;
        let mut app = App::new();
        app.mark_connected();
        let port = wait_for_bridge_port(Duration::from_secs(30)).await;
        let body = json!({ "sessionId": SESSION_ID }).to_string();
        let (status, response) =
            post_json(port, "/resume", &body, Duration::from_secs(30)).expect("post /resume");
        assert_eq!(status, 200, "resume answered {status}: {response}");

        let body = json!({ "sessionId": SESSION_ID, "text": "follow up" }).to_string();
        let (status, response) =
            post_json(port, "/prompt", &body, Duration::from_secs(10)).expect("post /prompt");
        assert_eq!(status, 200, "prompt answered {status}: {response}");
        let (reason, assistant_count) =
            wait_for_followup_turn(&mut second, &mut app, 2, "follow up").await;

        // The resumed turn must fail: no route means no model call, so no
        // new assistant message and a non-completed turn end. (The second
        // runtime never folds the persisted log, so 0 assistant messages.)
        assert_ne!(
            reason.as_deref(),
            Some("completed"),
            "empty route must not complete the turn"
        );
        assert_eq!(
            assistant_count, 0,
            "no route means no new reply; have {assistant_count}"
        );

        second.close().await.expect("clean close");
    })
    .await
    .expect("route-less resume scenario exceeded 240s");

    let _ = mock.kill().await;
    let _ = mock.wait().await;
    let _ = std::fs::remove_dir_all(&session_root);
    let _ = std::fs::remove_file(bridge_port_file());
}

/// The `n` new-session flow after a restore: the view must drop the
/// restored conversation and the next fresh prompt (SDK `session/prompt` on
/// the client's own minted id) must render its reply — not the restored
/// history. This pins the "n still shows the old conversation / no reply"
/// regression.
#[tokio::test]
async fn t6_new_session_after_restore_renders_fresh_reply() {
    let harness = harness_dir();
    if !harness_built(&harness) {
        eprintln!(
            "SKIP: runtime bin not found at {} — build the harness first",
            common::runtime_bin(&harness).display()
        );
        return;
    }

    ensure_dsh_plugin_links();
    // Serialize against other runtime-spawning tests: every bridge publishes
    // its port to the same configs/.bridge-port file.
    let _bridge_lock = acquire_bridge_lock(Duration::from_secs(600)).await;

    let (mut mock, mock_base_url) = spawn_mock_llm(&MockSpec {
        sequence: "success".into(),
        success_text: Some("mock answer".into()),
        ..MockSpec::default()
    })
    .await;
    let session_root = temp_session_root();

    let config = wrapper_root().join("configs/tui.cordis.yml");
    assert!(config.is_file(), "tui.cordis.yml missing at {config:?}");
    let spec = dsh_client::discover_runtime(Some(&harness))
        .expect("discover runtime")
        .with_config(config);
    let env = mock_env(&mock_base_url, &session_root);
    let cwd = session_root.to_string_lossy().into_owned();
    let init = |cwd: &str| InitOptions {
        cwd: cwd.to_string(),
        provider: "deepseek-official".into(),
        model: "deepseek-v4-flash".into(),
        max_tokens: None,
        // The TUI passes no session id; the client mints one per spawn.
        session_id: None,
    };

    tokio::time::timeout(Duration::from_secs(240), async {
        // First runtime: minted session id, one completed turn, close so the
        // session persists.
        let mut first = HarnessClient::spawn(spec.clone(), &env, init(&cwd))
            .await
            .expect("spawn + initialize");
        let mut app = App::new();
        app.mark_connected();
        let _ = first.prompt("first prompt").await.expect("prompt enqueue");
        run_turn_to_completion(&mut first, &mut app).await;
        let restored_id = first.session_id().to_string();
        first.close().await.expect("clean close");
        drop(first);
        let _ = std::fs::remove_file(bridge_port_file());

        // Second runtime: restore the persisted session (TUI restore flow),
        // then press-n equivalent: drop the view + resume routing.
        let mut second = HarnessClient::spawn(spec.clone(), &env, init(&cwd))
            .await
            .expect("spawn + initialize");
        let mut app = App::new();
        app.mark_connected();
        let port = wait_for_bridge_port(Duration::from_secs(30)).await;
        let log = read_session_log(port, &restored_id, Duration::from_secs(10))
            .expect("read session log");
        app.restore_session_log(&restored_id, &log.events);
        let body = json!({
            "sessionId": restored_id,
            "provider": "deepseek-official",
            "model": "deepseek-v4-flash",
        })
        .to_string();
        let (status, response) =
            post_json(port, "/resume", &body, Duration::from_secs(30)).expect("post /resume");
        assert_eq!(status, 200, "resume answered {status}: {response}");
        app.start_fresh_session();
        assert_eq!(app.active_session, None, "n must drop the restored view");

        // The TUI fresh-submit path: activate the client's own session and
        // prompt through the SDK (the runtime lazily creates it).
        app.activate_session(second.session_id());
        let _ = second
            .prompt("fresh question")
            .await
            .expect("prompt enqueue");
        let (reason, _assistant_count) =
            wait_for_followup_turn(&mut second, &mut app, 1, "fresh question").await;
        assert_eq!(
            reason.as_deref(),
            Some("completed"),
            "fresh turn must complete"
        );
        assert_eq!(
            app.active_session.as_deref(),
            Some(second.session_id()),
            "the fresh session must stay active"
        );

        // The rendered view must show the fresh turn, NOT the restored
        // history.
        let rendered = render_active(&app);
        assert!(
            rendered.contains("fresh question") && rendered.contains("mock answer"),
            "rendered conversation must show the fresh reply: {rendered:?}"
        );
        assert!(
            !rendered.contains("first prompt"),
            "restored history must not leak into the fresh view: {rendered:?}"
        );

        second.close().await.expect("clean close");
    })
    .await
    .expect("new-session-after-restore scenario exceeded 240s");

    let _ = mock.kill().await;
    let _ = mock.wait().await;
    let _ = std::fs::remove_dir_all(&session_root);
    let _ = std::fs::remove_file(bridge_port_file());
}
