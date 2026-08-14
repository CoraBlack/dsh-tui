//! T6-0 follow-up: a session that CONTAINS an approval roundtrip (the known
//! `approval/asked` + `approval/decided` pair) must still resume cleanly —
//! the bridge no longer writes wrapper events (`tui/*`) to the session log,
//! so the harness resume read path accepts the log. No vendored source is
//! touched.

mod common;

use std::time::Duration;

use common::{
    acquire_bridge_lock, bridge_port_file, ensure_dsh_plugin_links, harness_built, harness_dir,
    mock_env, spawn_mock_llm, temp_session_root, wait_for_bridge_port, wrapper_root, MockSpec,
};
use dsh_client::{answer_approval, post_json, HarnessClient, InitOptions};
use dsh_tui::App;
use serde_json::json;

const SESSION_ID: &str = "tui-poc-resume-approval";

fn init_options(cwd: &str) -> InitOptions {
    InitOptions {
        cwd: cwd.to_string(),
        provider: "deepseek-official".into(),
        model: "deepseek-v4-flash".into(),
        max_tokens: None,
        session_id: Some(SESSION_ID.into()),
    }
}

#[tokio::test]
async fn t6_resume_with_approval_history_stays_resumable() {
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

    // The model calls todo_write once (approval); the follow-up request then
    // completes normally. --repeat-last serves the resumed follow-up.
    let (mut mock, mock_base_url) = spawn_mock_llm(&MockSpec {
        sequence: "tool_call_success,success".into(),
        success_text: Some("mock answer".into()),
        tool_name: Some("todo_write".into()),
        tool_arguments: Some(
            json!({ "todos": [{ "content": "probe", "status": "pending" }] }).to_string(),
        ),
        ..MockSpec::default()
    })
    .await;
    let session_root = temp_session_root();

    let config = wrapper_root().join("configs/tui.cordis.yml");
    assert!(config.is_file(), "tui.cordis.yml missing at {config:?}");
    let spec = dsh_client::discover_runtime(Some(&harness))
        .expect("discover runtime")
        .with_config(config);
    let mut env = mock_env(&mock_base_url, &session_root);
    env.push(("DSH_TEST_ASK_TOOL".into(), "todo_write".into()));
    let cwd = session_root.to_string_lossy().into_owned();

    tokio::time::timeout(Duration::from_secs(180), async {
        // First runtime: the approval roundtrip completes, then close.
        let mut first = HarnessClient::spawn(spec.clone(), &env, init_options(&cwd))
            .await
            .expect("spawn + initialize");
        let mut app = App::new();
        app.mark_connected();
        let port = wait_for_bridge_port(Duration::from_secs(30)).await;
        let _ = first.prompt("run it").await.expect("prompt enqueue");

        // Answer the approval allow; the turn then completes.
        let approval = loop {
            let Some(event) = first.next_event().await else {
                panic!("event stream closed before approval");
            };
            app.apply_client_event(event);
            if let Some(state) = app.active_state() {
                if !state.approvals_in_order().is_empty() {
                    break state.approvals_in_order().into_iter().next().unwrap();
                }
            }
        };
        answer_approval(port, &approval.interaction_id, true, Duration::from_secs(5))
            .expect("answer approval");
        loop {
            let Some(event) = first.next_event().await else {
                panic!("event stream closed before first turn end");
            };
            app.apply_client_event(event);
            if let Some(state) = app.active_state() {
                if state.last_turn_end_reason.as_deref() == Some("completed") {
                    break;
                }
            }
        }
        first.close().await.expect("clean close");
        drop(first);
        // Drop the first runtime's stale port file so the second bridge's
        // port is the only one the wait can observe.
        let _ = std::fs::remove_file(bridge_port_file());

        // Second runtime: the log CONTAINS approval events; resume must
        // still succeed (no wrapper events were written).
        let mut second = HarnessClient::spawn(spec, &env, init_options(&cwd))
            .await
            .expect("spawn + initialize");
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
        assert_eq!(
            status, 200,
            "resume with approval history: {status}: {response}"
        );

        // A follow-up prompt completes a new turn on the resumed session.
        let body = json!({ "sessionId": SESSION_ID, "text": "follow up" }).to_string();
        let (status, response) =
            post_json(port, "/prompt", &body, Duration::from_secs(10)).expect("post /prompt");
        assert_eq!(status, 200, "prompt answered {status}: {response}");
        loop {
            let Some(event) = second.next_event().await else {
                panic!("event stream closed before resumed turn end");
            };
            app.apply_client_event(event);
            if let Some(state) = app.active_state() {
                if state.last_turn_end_reason.as_deref() == Some("completed") {
                    break;
                }
            }
        }
        let state = app.active_state().expect("active state");
        assert!(
            state.reconstruction_ok(),
            "resumed approval log must be known vocabulary"
        );
        assert!(state.protocol_error.is_none());
        // History is not replayed on the live stream (T6-0 finding); the
        // resumed session's earlier approval survives on disk and is served
        // by GET /session/{id} (T6-2) — this test only proves resume ACCEPTS
        // a log containing approval events.

        second.close().await.expect("clean close");
    })
    .await
    .expect("T6-0 approval-resume scenario exceeded 180s");

    let _ = mock.kill().await;
    let _ = mock.wait().await;
    let _ = std::fs::remove_dir_all(&session_root);
    let _ = std::fs::remove_file(bridge_port_file());
}
