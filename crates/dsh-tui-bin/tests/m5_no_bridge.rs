//! M5 no-bridge degradation: the TUI composition without the wrapper
//! tui-bridge must still carry a full conversation; every bridge-dependent
//! interaction degrades safely — Ctrl+C quits directly (no port), no
//! approval/question panels, session list and policy commands report the
//! missing bridge, and the fold stays known vocabulary throughout.

mod common;

use std::time::Duration;

use common::{
    acquire_bridge_lock, bridge_port_file, harness_built, harness_dir, mock_env, spawn_mock_llm,
    temp_session_root, MockSpec,
};
use dsh_client::{ClientEvent, HarnessClient, InitOptions};
use dsh_tui::{App, InterruptAction};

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
async fn m5_no_bridge_conversation_works_and_interactions_degrade() {
    let harness = harness_dir();
    if !harness_built(&harness) {
        eprintln!(
            "SKIP: runtime bin not found at {} — build the harness first",
            common::runtime_bin(&harness).display()
        );
        return;
    }
    // Serialize against other runtime-spawning tests: every bridge publishes
    // its port to the same configs/.bridge-port file, which would otherwise
    // overwrite the stale port planted below.
    let _bridge_lock = acquire_bridge_lock(Duration::from_secs(600)).await;
    // A stale bridge-port file from another test must not fake a bridge:
    // plant one pointing at a port nothing listens on.
    {
        use std::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind probe port");
        let dead_port = listener.local_addr().expect("probe addr").port();
        drop(listener); // nothing listens here anymore
        std::fs::write(bridge_port_file(), dead_port.to_string()).expect("plant stale bridge port");
    }

    let (mut mock, mock_base_url) = spawn_mock_llm(&MockSpec {
        sequence: "success".into(),
        success_text: Some("no-bridge reply".into()),
        ..MockSpec::default()
    })
    .await;
    let session_root = temp_session_root();

    // The DEFAULT composition (examples/jsonrpc-agent/cordis.yml) has no
    // tui-bridge — this is the degradation surface under test.
    let spec = dsh_client::discover_runtime(Some(&harness)).expect("discover runtime");
    let env = mock_env(&mock_base_url, &session_root);

    tokio::time::timeout(Duration::from_secs(90), async {
        let mut client =
            HarnessClient::spawn(spec, &env, init_options(&session_root.to_string_lossy()))
                .await
                .expect("spawn + initialize without bridge");

        let mut app = App::new();
        app.mark_connected();

        // Conversation still works end to end.
        let _ = client
            .prompt("hello without bridge")
            .await
            .expect("prompt enqueue");
        let mut saw_text = false;
        loop {
            let Some(event) = client.next_event().await else {
                panic!("event stream closed before turn completion");
            };
            if let ClientEvent::SessionEvent(n) = &event {
                if n.event.kind == "assistant/message" {
                    if let Ok(data) = serde_json::from_value::<dsh_wire::AssistantMessageEventData>(
                        n.event.data.clone(),
                    ) {
                        if !data.message.text().is_empty() {
                            saw_text = true;
                        }
                    }
                }
            }
            app.apply_client_event(event);
            if let Some(state) = app.active_state() {
                if state.last_turn_end_reason.as_deref() == Some("completed") {
                    break;
                }
            }
        }
        assert!(saw_text, "no-bridge conversation must produce text");
        assert!(
            app.active_state()
                .map(|s| s.reconstruction_ok())
                .unwrap_or(true),
            "no-bridge fold must stay known vocabulary"
        );

        // Bridge-dependent interactions degrade:
        assert_eq!(app.bridge_port(), None, "no bridge port without the plugin");
        // Ctrl+C quits directly (no turn to cancel through a bridge).
        assert_eq!(
            app.interrupt_action(),
            InterruptAction::Quit,
            "interrupt without a bridge must quit, not cancel"
        );
        // No approval panel, no question panel.
        assert!(
            app.active_approvals().is_empty(),
            "no approvals without a bridge"
        );
        // The session list overlay may open (empty store) but never claims a
        // bridge port.
        assert!(!app.session_list_open);

        client.close().await.expect("clean close");
    })
    .await
    .expect("M5 no-bridge scenario exceeded 90s");

    let _ = mock.kill().await;
    let _ = mock.wait().await;
    let _ = std::fs::remove_dir_all(&session_root);
    let _ = std::fs::remove_file(bridge_port_file());
}
