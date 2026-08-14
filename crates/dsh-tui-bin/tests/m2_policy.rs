//! M2 policy end-to-end: the bridge `POST /policy` switches the session's
//! approval policy; the durable `approval/policy` event flows back and the
//! fold + status bar follow. No vendored source is touched.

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
async fn m2_policy_switch_flows_to_fold_and_status_bar() {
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

    // slow_success keeps a turn alive so the /policy POST lands on a live
    // agent (the SDK server creates the agent lazily on the first prompt).
    let (mut mock, mock_base_url) = spawn_mock_llm(&MockSpec {
        sequence: "slow_success".into(),
        success_text: Some("lorem ipsum dolor sit amet ".repeat(40)),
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

        let mut app = App::new();
        app.mark_connected();

        // The first prompt creates the agent and the bridge broadcasts its
        // loopback port; wait for the turn to run so the policy switch lands
        // on a live agent.
        let _ = client.prompt("run it").await.expect("prompt enqueue");
        let port = wait_for_bridge_port(Duration::from_secs(30)).await;
        let session_id = client.session_id().to_string();
        loop {
            let Some(event) = client.next_event().await else {
                panic!("event stream closed before turn started");
            };
            app.apply_client_event(event);
            if app.state == AppState::Running {
                break;
            }
        }

        // Switch the policy through the bridge while the turn is running.
        let body = json!({ "sessionId": session_id, "policy": "never" }).to_string();
        let (status, response) =
            post_json(port, "/policy", &body, Duration::from_secs(10)).expect("post /policy");
        assert_eq!(status, 200, "policy answered {status}: {response}");

        // The durable approval/policy event flows back; the fold follows.
        // The loop exits only once the policy folded, or panics on close.
        loop {
            let Some(event) = client.next_event().await else {
                panic!("event stream closed before approval/policy");
            };
            app.apply_client_event(event);
            if let Some(state) = app.active_state() {
                if state.approval_policy.as_deref() == Some("never") {
                    break;
                }
            }
        }
        assert!(
            app.active_state()
                .map(|s| s.reconstruction_ok())
                .unwrap_or(true),
            "policy path must stay known vocabulary"
        );

        // The status bar renders the new policy.
        let status_text = {
            use dsh_tui::views::StatusBar;
            use ratatui::backend::TestBackend;
            use ratatui::Terminal;
            let backend = TestBackend::new(120, 1);
            let mut terminal = Terminal::new(backend).unwrap();
            terminal
                .draw(|frame| {
                    StatusBar.render(&app, frame.area(), frame.buffer_mut());
                })
                .unwrap();
            let buf = terminal.backend().buffer().clone();
            (0..buf.area.width as usize)
                .map(|col| buf[(col as u16, 0)].symbol())
                .collect::<String>()
        };
        assert!(status_text.contains("policy:never"), "{status_text:?}");

        client.close().await.expect("clean close");
    })
    .await
    .expect("M2 policy scenario exceeded 120s");

    let _ = mock.kill().await;
    let _ = mock.wait().await;
    let _ = std::fs::remove_dir_all(&session_root);
}
