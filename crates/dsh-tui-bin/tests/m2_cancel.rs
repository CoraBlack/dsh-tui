//! M2 cancel end-to-end: a running turn is aborted through the bridge
//! `POST /cancel`; the same client then runs a fresh prompt successfully.
//! No vendored source is touched.

mod common;

use std::time::Duration;

use common::{
    acquire_bridge_lock, bridge_port_file, ensure_dsh_plugin_links, harness_built, harness_dir,
    mock_env, spawn_mock_llm, temp_session_root, wait_for_bridge_port, wrapper_root, MockSpec,
};
use dsh_client::{post_json, HarnessClient, InitOptions};
use dsh_tui::{App, AppState};
use serde_json::json;

#[tokio::test]
async fn m2_cancel_aborts_running_turn_and_client_continues() {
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
    let _ = std::fs::remove_file(bridge_port_file());

    // slow_success streams for a while, so the turn is still in flight when
    // the cancel arrives; --repeat-last also serves the second prompt.
    let long_text = "lorem ipsum dolor sit amet ".repeat(90);
    let (mut mock, mock_base_url) = spawn_mock_llm(&MockSpec {
        sequence: "slow_success".into(),
        success_text: Some(long_text),
        chunk_delay_ms: Some(30),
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
    let init = InitOptions {
        cwd: session_root.to_string_lossy().into_owned(),
        provider: "deepseek-official".into(),
        model: "deepseek-v4-flash".into(),
        max_tokens: None,
        session_id: None,
    };

    tokio::time::timeout(Duration::from_secs(120), async {
        let mut client = HarnessClient::spawn(spec, &env, init)
            .await
            .expect("spawn + initialize with bridge composition");
        let _ = client.prompt("run it").await.expect("prompt enqueue");

        let mut app = App::new();
        app.mark_connected();

        // The bridge broadcasts its loopback port as a session event; fold
        // until the turn is actually running before cancelling — a cancel
        // with no active activity is a no-op.
        let port = wait_for_bridge_port(Duration::from_secs(30)).await;
        loop {
            let Some(event) = client.next_event().await else {
                panic!("event stream closed before turn started");
            };
            app.apply_client_event(event);
            if app.state == AppState::Running {
                break;
            }
        }

        // Cancel the in-flight turn over the bridge.
        let body = json!({ "sessionId": client.session_id() }).to_string();
        let (status, response) =
            post_json(port, "/cancel", &body, Duration::from_secs(10)).expect("post /cancel");
        assert_eq!(status, 200, "cancel answered {status}: {response}");

        // The turn settles as aborted (user cancel cause).
        let mut saw_aborted = false;
        loop {
            let Some(event) = client.next_event().await else {
                panic!("event stream closed before cancelled settlement");
            };
            app.apply_client_event(event);
            if let Some(state) = app.active_state() {
                if state.last_turn_end_reason.as_deref() == Some("aborted") {
                    saw_aborted = true;
                    break;
                }
            }
            if app.state == AppState::Ready {
                break;
            }
        }
        assert!(saw_aborted, "turn/end aborted never arrived");

        // The same client keeps working: a fresh prompt completes normally.
        let _ = client.prompt("again").await.expect("second prompt enqueue");
        let mut saw_assistant_text = false;
        let mut saw_completed = false;
        loop {
            let Some(event) = client.next_event().await else {
                panic!("event stream closed before second turn");
            };
            app.apply_client_event(event);
            if let Some(state) = app.active_state() {
                if state
                    .messages
                    .iter()
                    .any(|m| m.role == "assistant" && !m.text.is_empty())
                {
                    saw_assistant_text = true;
                }
                if state.last_turn_end_reason.as_deref() == Some("completed") {
                    saw_completed = true;
                }
            }
            if app.state == AppState::Ready && saw_completed {
                break;
            }
        }
        assert!(saw_assistant_text, "second turn produced no assistant text");
        assert!(saw_completed, "second turn did not complete");
        assert!(
            app.active_state()
                .map(|s| s.reconstruction_ok())
                .unwrap_or(true),
            "cancel path must stay known vocabulary"
        );

        client.close().await.expect("clean close");
    })
    .await
    .expect("M2 cancel scenario exceeded 120s");

    let _ = mock.kill().await;
    let _ = mock.wait().await;
    let _ = std::fs::remove_dir_all(&session_root);
}
