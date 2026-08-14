//! T6-6 sessions end-to-end: a session survives a runtime restart; the
//! bridge lists it and serves its full raw log; the client folds the log
//! back and the history matches the live turn event-for-event. No vendored
//! source is touched.

mod common;

use std::time::Duration;

use common::{
    acquire_bridge_lock, bridge_port_file, ensure_dsh_plugin_links, harness_built, harness_dir,
    mock_env, spawn_mock_llm, temp_session_root, wait_for_bridge_port, wrapper_root, MockSpec,
};
use dsh_client::{list_sessions, post_json, read_session_log, HarnessClient, InitOptions};
use dsh_tui::App;
use serde_json::json;

const SESSION_ID: &str = "tui-m3-sessions-1";

fn init_options(cwd: &str) -> InitOptions {
    InitOptions {
        cwd: cwd.to_string(),
        provider: "deepseek-official".into(),
        model: "deepseek-v4-flash".into(),
        max_tokens: None,
        session_id: Some(SESSION_ID.into()),
    }
}

/// Folds events until a turn completes; returns the folded message texts.
async fn run_turn(client: &mut HarnessClient, app: &mut App) -> Vec<(String, String)> {
    loop {
        let Some(event) = client.next_event().await else {
            panic!("event stream closed mid-turn");
        };
        app.apply_client_event(event);
        if let Some(state) = app.active_state() {
            if state.last_turn_end_reason.as_deref() == Some("completed") {
                return state
                    .messages
                    .iter()
                    .map(|m| (m.role.clone(), m.text.clone()))
                    .collect();
            }
        }
    }
}

#[tokio::test]
async fn m3_sessions_list_resume_and_history_match() {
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
        success_text: Some("first answer".into()),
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
        // First runtime: one prompt, capture the live-folded history.
        let mut first = HarnessClient::spawn(spec.clone(), &env, init_options(&cwd))
            .await
            .expect("spawn + initialize");
        let mut app = App::new();
        app.mark_connected();
        let _ = first.prompt("hello session").await.expect("prompt enqueue");
        let live_history = run_turn(&mut first, &mut app).await;
        assert!(
            live_history
                .iter()
                .any(|(role, text)| role == "user" && text == "hello session"),
            "live fold must carry the user message"
        );
        first.close().await.expect("clean close");
        drop(first);
        let _ = std::fs::remove_file(bridge_port_file());

        // Second runtime: the session list must contain the old session.
        let mut second = HarnessClient::spawn(spec, &env, init_options(&cwd))
            .await
            .expect("spawn + initialize");
        let mut app = App::new();
        app.mark_connected();
        let port = wait_for_bridge_port(Duration::from_secs(30)).await;
        let listed = list_sessions(port, Duration::from_secs(10)).expect("list sessions");
        assert!(
            listed
                .sessions
                .iter()
                .any(|s| s.id == SESSION_ID && s.persisted),
            "old session must appear persisted in the list: {listed:?}"
        );

        // Read the full raw log and fold it into a fresh state.
        let log =
            read_session_log(port, SESSION_ID, Duration::from_secs(10)).expect("read session log");
        assert!(!log.events.is_empty(), "log must not be empty");
        app.restore_session_log(SESSION_ID, &log.events);

        // The restored history matches the live fold event-for-event.
        let state = app.active_state().expect("restored state");
        assert!(
            state.reconstruction_ok(),
            "restored log must be known vocabulary"
        );
        assert!(state.protocol_error.is_none());
        let restored: Vec<(String, String)> = state
            .messages
            .iter()
            .map(|m| (m.role.clone(), m.text.clone()))
            .collect();
        assert_eq!(restored, live_history, "restored history must match live");

        // Resume the session through the bridge and continue it.
        let body = json!({
            "sessionId": SESSION_ID,
            "provider": "deepseek-official",
            "model": "deepseek-v4-flash",
        })
        .to_string();
        let (status, response) =
            post_json(port, "/resume", &body, Duration::from_secs(30)).expect("post /resume");
        assert_eq!(status, 200, "resume answered {status}: {response}");
        let body = json!({ "sessionId": SESSION_ID, "text": "follow up" }).to_string();
        let (status, response) =
            post_json(port, "/prompt", &body, Duration::from_secs(10)).expect("post /prompt");
        assert_eq!(status, 200, "prompt answered {status}: {response}");

        let live_after_resume = loop {
            let Some(event) = second.next_event().await else {
                panic!("event stream closed before resumed turn end");
            };
            app.apply_client_event(event);
            if let Some(state) = app.active_state() {
                if state.last_turn_end_reason.as_deref() == Some("completed")
                    && state.messages.len() > restored.len()
                {
                    break state
                        .messages
                        .iter()
                        .map(|m| (m.role.clone(), m.text.clone()))
                        .collect::<Vec<_>>();
                }
            }
        };
        // The live stream continues from the restored log (same session id
        // folds into the same state), so the follow-up turn appends to it.
        assert!(
            live_after_resume.len() > restored.len(),
            "resumed turn must append to the restored history"
        );
        assert!(
            live_after_resume
                .iter()
                .any(|(role, text)| role == "user" && text == "follow up"),
            "resumed follow-up must appear: {live_after_resume:?}"
        );
        // The restored prefix still matches the original history.
        assert_eq!(&live_after_resume[..restored.len()], &restored[..]);

        second.close().await.expect("clean close");
    })
    .await
    .expect("M3 sessions scenario exceeded 180s");

    let _ = mock.kill().await;
    let _ = mock.wait().await;
    let _ = std::fs::remove_dir_all(&session_root);
    let _ = std::fs::remove_file(bridge_port_file());
}
