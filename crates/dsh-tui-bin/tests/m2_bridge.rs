//! M2 bridge end-to-end: the model calls `todo_write`; the tui-test-ask seam
//! turns that call's pre-execute decision into a real approval request; the
//! wrapper tui-bridge plugin streams it as a durable session event; the TUI
//! answers it over loopback HTTP; the seam records approval/decided and the
//! tool executes. No vendored source is touched.

mod common;

use std::path::{Path, PathBuf};
use std::time::Duration;

use common::{harness_built, harness_dir, mock_env, spawn_mock_llm, temp_session_root, MockSpec};
use dsh_client::{answer_approval, HarnessClient, InitOptions};
use dsh_tui::{App, AppState};
use serde_json::json;

/// The wrapper root: crates/dsh-tui-bin/tests -> ../..
fn wrapper_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn bridge_port_file() -> PathBuf {
    wrapper_root().join("configs/.bridge-port")
}

async fn wait_for_bridge_port(timeout: Duration) -> u16 {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        if let Ok(text) = std::fs::read_to_string(bridge_port_file()) {
            if let Ok(port) = text.trim().parse::<u16>() {
                return port;
            }
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "bridge port file never appeared"
        );
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
}

#[tokio::test]
async fn m2_bridge_approval_roundtrip() {
    let harness = harness_dir();
    if !harness_built(&harness) {
        eprintln!(
            "SKIP: runtime bin not found at {} — build the harness first",
            common::runtime_bin(&harness).display()
        );
        return;
    }
    let _ = std::fs::remove_file(bridge_port_file());

    // The model calls todo_write once; the tui-test-ask seam turns that into
    // a real approval request (no probe endpoint involved).
    let (mut mock, mock_base_url) = spawn_mock_llm(&MockSpec {
        sequence: "tool_call_success".into(),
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
    let init = InitOptions {
        cwd: session_root.to_string_lossy().into_owned(),
        provider: "deepseek-official".into(),
        model: "deepseek-v4-flash".into(),
        max_tokens: None,
    };

    tokio::time::timeout(Duration::from_secs(120), async {
        let mut client = HarnessClient::spawn(spec, &env, init)
            .await
            .expect("spawn + initialize with bridge composition");
        let _ = client.prompt("run it").await.expect("prompt enqueue");

        let mut app = App::new();
        app.mark_connected();

        // The bridge publishes its loopback port to configs/.bridge-port
        // (POC mechanism; T5-5 replaces it with a broadcast event).
        let port = wait_for_bridge_port(Duration::from_secs(30)).await;

        // Fold events until the bridge approval request surfaces.
        let approval = loop {
            let Some(event) = client.next_event().await else {
                panic!("event stream closed before approval request");
            };
            app.apply_client_event(event);
            let approvals = app.active_approvals();
            if !approvals.is_empty() {
                break approvals.into_iter().next().expect("first approval");
            }
        };
        assert_eq!(approval.tool_name, "todo_write");
        assert_eq!(approval.port, port);

        // Answer allow over the bridge; the seam records the audit outcome.
        answer_approval(
            approval.port,
            &approval.interaction_id,
            true,
            Duration::from_secs(5),
        )
        .expect("answer approval");
        app.take_approval(&approval.interaction_id);

        let mut saw_decided = false;
        loop {
            let Some(event) = client.next_event().await else {
                panic!("event stream closed before approval/decided");
            };
            app.apply_client_event(event);
            if let Some(state) = app.active_state() {
                if state
                    .approval_decisions
                    .values()
                    .any(|o| o == "allowed-once")
                {
                    saw_decided = true;
                    break;
                }
            }
            if app.state == AppState::Ready {
                break;
            }
        }
        assert!(saw_decided, "approval/decided allowed-once never arrived");
        let state = app.active_state().expect("active state");
        assert!(
            state.reconstruction_ok(),
            "bridge events must be known vocabulary"
        );
        assert!(state.protocol_error.is_none());

        client.close().await.expect("clean close");
    })
    .await
    .expect("M2 bridge scenario exceeded 120s");

    let _ = mock.kill().await;
    let _ = mock.wait().await;
    let _ = std::fs::remove_dir_all(&session_root);
    let _ = std::fs::remove_file(bridge_port_file());
}
