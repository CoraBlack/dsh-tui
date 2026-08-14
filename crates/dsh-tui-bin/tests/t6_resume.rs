//! T6-0 resume POC: a session survives a runtime restart and is resumed
//! through the bridge (`POST /resume` + `POST /prompt`). The runtime is
//! torn down and respawned with the SAME session id and session root; the
//! bridge resumes the persisted session, and a follow-up prompt completes a
//! new turn on it. No vendored source is touched.

mod common;

use std::time::Duration;

use common::{
    bridge_port_file, harness_built, harness_dir, mock_env, spawn_mock_llm, temp_session_root,
    wait_for_bridge_port, wrapper_root, MockSpec,
};
use dsh_client::{post_json, HarnessClient, InitOptions};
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
