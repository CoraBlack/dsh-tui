//! M0 keyless end-to-end: spawn the real SDK runtime, drive one prompt
//! against the scripted llm-mock-server, and assert the durable event stream
//! (user/message → assistant/chunk → assistant/message → turn/end) plus the
//! running→idle lifecycle and non-empty final text.

mod common;

use std::path::PathBuf;
use std::time::Duration;

use common::{harness_built, harness_dir, mock_env, spawn_mock_llm, temp_session_root, MockSpec};
use dsh_client::{ClientEvent, HarnessClient, InitOptions};

#[tokio::test]
async fn m0_prompt_roundtrip_streams_durable_events_and_prints_final_text() {
    let harness = harness_dir();
    if !harness_built(&harness) {
        eprintln!(
            "SKIP: runtime bin not found at {} — build the harness first (pnpm install && pnpm run build:lib)",
            common::runtime_bin(&harness).display()
        );
        return;
    }

    let (mut mock, mock_base_url) = spawn_mock_llm(&MockSpec {
        sequence: "success".into(),
        success_text: Some("mock success reply".into()),
        ..MockSpec::default()
    })
    .await;
    let session_root = temp_session_root();

    let spec = dsh_client::discover_runtime(Some(&harness)).expect("discover runtime");
    let env = mock_env(&mock_base_url, &session_root);
    let init = InitOptions {
        cwd: session_root.to_string_lossy().into_owned(),
        provider: "deepseek-official".into(),
        model: "deepseek-v4-flash".into(),
        max_tokens: None,
        session_id: None,
    };

    let result = tokio::time::timeout(Duration::from_secs(90), async {
        let mut client = HarnessClient::spawn(spec, &env, init)
            .await
            .expect("spawn + initialize");
        let message_id = client.prompt("ping").await.expect("prompt enqueue");
        assert!(!message_id.is_empty(), "messageId must be non-empty");

        let mut kinds: Vec<String> = Vec::new();
        let mut saw_running = false;
        let mut saw_idle = false;
        let mut saw_user_message = false;
        let mut final_text: Option<String> = None;

        loop {
            let event = client
                .next_event()
                .await
                .expect("event stream must stay open until idle");
            match &event {
                ClientEvent::SessionEvent(n) => {
                    kinds.push(n.event.kind.clone());
                    if n.event.kind == "user/message" {
                        saw_user_message = true;
                    }
                    if n.event.kind == "assistant/message" {
                        if let Ok(data) = serde_json::from_value::<
                            dsh_wire::AssistantMessageEventData,
                        >(n.event.data.clone())
                        {
                            let text = data.message.text();
                            if !text.is_empty() {
                                final_text = Some(text);
                            }
                        }
                    }
                }
                ClientEvent::SessionStatus(n) => {
                    match n.status {
                        dsh_wire::SessionStatus::Running => saw_running = true,
                        dsh_wire::SessionStatus::Idle => saw_idle = true,
                    }
                    if n.status == dsh_wire::SessionStatus::Idle && saw_user_message {
                        break;
                    }
                }
                ClientEvent::Protocol { method, error } => {
                    panic!("malformed notification {method}: {error}");
                }
                other => {
                    eprintln!("[event] {}", other.summary());
                }
            }
        }

        for required in [
            "user/message",
            "assistant/chunk",
            "assistant/message",
            "turn/end",
        ] {
            assert!(
                kinds.iter().any(|k| k == required),
                "missing {required} in {kinds:?}"
            );
        }
        assert!(saw_running, "never saw running status");
        assert!(saw_idle, "never saw idle status");
        let text = final_text.expect("assistant text must be non-empty");
        assert!(!text.trim().is_empty(), "final text must not be blank");

        client.close().await.expect("clean close");
        text
    })
    .await
    .expect("M0 roundtrip exceeded 90s");

    eprintln!("final text: {result:?}");
    let _ = mock.kill().await;
    let _ = mock.wait().await;
    let _ = std::fs::remove_dir_all(&session_root);
}

#[tokio::test]
async fn m0_initialize_failure_reports_runtime_exit() {
    // A runtime whose config does not exist exits non-zero at boot; the
    // handshake must surface a RuntimeExited error, not hang.
    let harness = harness_dir();
    if !harness_built(&harness) {
        eprintln!("SKIP: harness not built");
        return;
    }
    let spec = dsh_client::discover_runtime(Some(&harness)).expect("discover runtime");
    let spec = spec.with_config(PathBuf::from("definitely/missing/cordis.yml"));
    let init = InitOptions {
        cwd: ".".into(),
        provider: "deepseek-official".into(),
        model: "deepseek-v4-flash".into(),
        max_tokens: None,
        session_id: None,
    };
    let err = match HarnessClient::spawn(spec, &[], init).await {
        Ok(_) => panic!("expected handshake failure"),
        Err(e) => e,
    };
    let msg = err.to_string();
    assert!(
        msg.contains("runtime exited"),
        "expected RuntimeExited, got: {msg}"
    );
}

#[tokio::test]
async fn m0_empty_response_produces_diagnostic_error() {
    // The mock `empty` behavior ends with a valid content-less stop: the turn
    // completes but no assistant text exists. The stream must still close
    // cleanly (the headless runner's diagnostic message is covered by its
    // unit-level behavior; here we pin the protocol outcome).
    let harness = harness_dir();
    if !harness_built(&harness) {
        eprintln!("SKIP: harness not built");
        return;
    }
    let (mut mock, mock_base_url) = spawn_mock_llm(&MockSpec {
        sequence: "empty".into(),
        ..MockSpec::default()
    })
    .await;
    let session_root = temp_session_root();

    let spec = dsh_client::discover_runtime(Some(&harness)).expect("discover runtime");
    let env = mock_env(&mock_base_url, &session_root);
    let init = InitOptions {
        cwd: session_root.to_string_lossy().into_owned(),
        provider: "deepseek-official".into(),
        model: "deepseek-v4-flash".into(),
        max_tokens: None,
        session_id: None,
    };

    tokio::time::timeout(Duration::from_secs(90), async {
        let mut client = HarnessClient::spawn(spec, &env, init)
            .await
            .expect("spawn + initialize");
        let _ = client.prompt("ping").await.expect("prompt enqueue");
        let mut saw_user_message = false;
        loop {
            let Some(event) = client.next_event().await else {
                panic!("event stream closed before idle");
            };
            if let ClientEvent::SessionEvent(n) = &event {
                if n.event.kind == "user/message" {
                    saw_user_message = true;
                }
            }
            if let ClientEvent::SessionStatus(n) = &event {
                if n.status == dsh_wire::SessionStatus::Idle && saw_user_message {
                    break;
                }
            }
        }
        client.close().await.expect("clean close");
    })
    .await
    .expect("empty-response scenario exceeded 90s");

    let _ = mock.kill().await;
    let _ = mock.wait().await;
    let _ = std::fs::remove_dir_all(&session_root);
}
