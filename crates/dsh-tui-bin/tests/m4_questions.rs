//! T7-4 ask-user end-to-end: the model calls `ask_user_question`; the
//! wrapper bridge's userQuestions provider surfaces it over GET /questions;
//! the client submits the answer over POST /answer-question; the tool
//! returns and the turn completes. No vendored source is touched.

mod common;

use std::time::Duration;

use common::{
    acquire_bridge_lock, bridge_port_file, ensure_dsh_plugin_links, harness_built, harness_dir,
    mock_env, spawn_mock_llm, temp_session_root, wait_for_bridge_port, wrapper_root, MockSpec,
};
use dsh_client::{answer_question, get_pending_questions, HarnessClient, InitOptions};
use dsh_tui::{App, AppState};
use serde_json::json;

fn init_options(cwd: &str) -> InitOptions {
    InitOptions {
        cwd: cwd.to_string(),
        provider: "deepseek-official".into(),
        model: "deepseek-v4-flash".into(),
        max_tokens: None,
        session_id: None,
    }
}

#[tokio::test]
async fn m4_ask_user_roundtrip_answers_and_completes() {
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

    // The model calls ask_user_question once; the follow-up request (tool
    // result) completes the turn. --repeat-last keeps the tail served.
    let (mut mock, mock_base_url) = spawn_mock_llm(&MockSpec {
        sequence: "tool_call_success,success".into(),
        success_text: Some("done after question".into()),
        tool_name: Some("ask_user_question".into()),
        tool_arguments: Some(
            json!({
                "questions": [{
                    "id": "q1",
                    "question": "Which provider should I use?",
                    "options": [{ "label": "mock-a" }, { "label": "mock-b" }]
                }]
            })
            .to_string(),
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
    let env = mock_env(&mock_base_url, &session_root);

    tokio::time::timeout(Duration::from_secs(120), async {
        let mut client =
            HarnessClient::spawn(spec, &env, init_options(&session_root.to_string_lossy()))
                .await
                .expect("spawn + initialize with ask-user composition");
        let _ = client
            .prompt("ask me something")
            .await
            .expect("prompt enqueue");

        let mut app = App::new();
        app.mark_connected();
        let port = wait_for_bridge_port(Duration::from_secs(30)).await;

        // Poll until the bridge surfaces the pending question (the model's
        // tool call blocks on ask()).
        let pending = loop {
            let Ok(response) = get_pending_questions(port, Duration::from_secs(2)) else {
                tokio::time::sleep(Duration::from_millis(200)).await;
                continue;
            };
            if let Some(first) = response.pending.into_iter().next() {
                break first;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        };
        assert_eq!(pending.questions.len(), 1);
        assert_eq!(pending.questions[0].id, "q1");
        assert_eq!(
            pending.questions[0].question,
            "Which provider should I use?"
        );
        assert_eq!(pending.questions[0].options.len(), 2);

        // Answer it; the tool returns and the turn completes.
        answer_question(
            port,
            &pending.ask_id,
            &[("q1".into(), vec!["mock-b".into()], None)],
            Duration::from_secs(5),
        )
        .expect("answer question");

        let mut saw_tool_result = false;
        let mut saw_completed = false;
        loop {
            let Some(event) = client.next_event().await else {
                panic!("event stream closed before turn completion");
            };
            app.apply_client_event(event);
            if let Some(state) = app.active_state() {
                if state
                    .tool_calls
                    .values()
                    .any(|call| call.name == "ask_user_question" && call.result_text.is_some())
                {
                    saw_tool_result = true;
                }
                if state.last_turn_end_reason.as_deref() == Some("completed") {
                    saw_completed = true;
                    break;
                }
            }
            if app.state == AppState::Ready && saw_tool_result {
                break;
            }
        }
        assert!(
            saw_tool_result,
            "ask_user_question tool result never arrived"
        );
        assert!(saw_completed, "turn did not complete after the answer");
        assert!(
            app.active_state()
                .map(|s| s.reconstruction_ok())
                .unwrap_or(true),
            "ask-user path must stay known vocabulary"
        );

        client.close().await.expect("clean close");
    })
    .await
    .expect("M4 ask-user scenario exceeded 120s");

    let _ = mock.kill().await;
    let _ = mock.wait().await;
    let _ = std::fs::remove_dir_all(&session_root);
    let _ = std::fs::remove_file(bridge_port_file());
}
