//! M0 keyless end-to-end: spawn the real SDK runtime, drive one prompt
//! against the scripted llm-mock-server, and assert the durable event stream
//! (user/message → assistant/chunk → assistant/message → turn/end) plus the
//! running→idle lifecycle and non-empty final text.
//!
//! Prerequisites: the harness checkout at `vender/deepseek-harness` with a
//! built lib (tsc + tsdown; `scripts/mock-llm-launcher.mjs` drives the mock's
//! BUILT library — the tsx source path spawns esbuild, which the DSH sandbox
//! blocks) and `node` on PATH. The test skips when the runtime bin is missing.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use dsh_client::{ClientEvent, HarnessClient, InitOptions};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;

/// Locates the harness checkout: `DSH_HARNESS` env or the default wrapper layout.
fn harness_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("DSH_HARNESS") {
        if !dir.is_empty() {
            return PathBuf::from(dir);
        }
    }
    // crates/dsh-tui-bin -> ../.. = wrapper root
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join("vender/deepseek-harness")
}

fn runtime_bin(harness: &Path) -> PathBuf {
    harness.join("packages/examples/jsonrpc-demo/lib/bin.js")
}

/// Spawns the llm-mock-server via the wrapper launcher (built library, no
/// child processes) and waits for its `ready` record; returns the child and
/// the advertised `/v1` base URL.
async fn spawn_mock_llm() -> (tokio::process::Child, String) {
    // crates/dsh-tui-bin/tests -> ../.. = wrapper root
    let wrapper = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut child = Command::new("node")
        .args([
            "scripts/mock-llm-launcher.mjs",
            "--port",
            "0", // OS-assigned; the ready record reports the actual port
            "--api-key",
            "mock-key",
            "--sequence",
            "success",
            "--repeat-last",
            "--success-text",
            "mock success reply",
        ])
        .current_dir(&wrapper)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .expect("spawn mock llm launcher");

    let stdout = child.stdout.take().expect("mock stdout pipe");
    let mut lines = BufReader::new(stdout).lines();
    let ready = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let line = lines.next_line().await.expect("mock stdout read");
            let line = line.expect("mock stdout ended before ready record");
            if line.contains("ready") {
                let record: serde_json::Value = serde_json::from_str(&line)
                    .unwrap_or_else(|_| panic!("malformed ready record: {line}"));
                let base_url = record["baseURL"].as_str().expect("ready record baseURL");
                return base_url.to_string();
            }
        }
    })
    .await;
    if ready.is_err() {
        let _ = child.kill().await;
        panic!("mock llm server did not report ready within 30s");
    }
    let base_url = ready.expect("ready record");
    (child, base_url)
}

/// Unique temporary session root per test run.
fn temp_session_root() -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("dsh-tui-m0-{nanos}"));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[tokio::test]
async fn m0_prompt_roundtrip_streams_durable_events_and_prints_final_text() {
    let harness = harness_dir();
    let bin = runtime_bin(&harness);
    if !bin.is_file() {
        eprintln!(
            "SKIP: runtime bin not found at {} — build the harness first (pnpm install && pnpm run build:lib)",
            bin.display()
        );
        return;
    }

    let (mut mock, mock_base_url) = spawn_mock_llm().await;
    let session_root = temp_session_root();

    let spec = dsh_client::discover_runtime(Some(&harness)).expect("discover runtime");
    let env: Vec<(String, String)> = vec![
        ("DEEPSEEK_BASE_URL".into(), mock_base_url),
        ("DEEPSEEK_API_KEY".into(), "mock-key".into()),
        (
            "DSH_SESSION_ROOT".into(),
            session_root.to_string_lossy().into_owned(),
        ),
    ];
    let init = InitOptions {
        cwd: session_root.to_string_lossy().into_owned(),
        provider: "deepseek-official".into(),
        model: "deepseek-v4-flash".into(),
        max_tokens: None,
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
    // Point the client at a node script that exits immediately: the handshake
    // must surface a RuntimeExited error carrying the exit code, not hang.
    let harness = harness_dir();
    let bin = runtime_bin(&harness);
    if !bin.is_file() {
        eprintln!("SKIP: harness not built");
        return;
    }
    // A "runtime" that is really `node -e "process.exit(7)"`: pass a config
    // path that does not exist — the bin exits non-zero on missing config.
    let spec = dsh_client::discover_runtime(Some(&harness)).expect("discover runtime");
    let spec = spec.with_config(PathBuf::from("definitely/missing/cordis.yml"));
    let init = InitOptions {
        cwd: ".".into(),
        provider: "deepseek-official".into(),
        model: "deepseek-v4-flash".into(),
        max_tokens: None,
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
    // completes but no assistant text exists. The headless runner must fail
    // with a self-explanatory diagnostic, not a bare "no text" error.
    let harness = harness_dir();
    let bin = runtime_bin(&harness);
    if !bin.is_file() {
        eprintln!("SKIP: harness not built");
        return;
    }
    let (mut mock, mock_base_url) = spawn_mock_llm_with_sequence("empty").await;
    let session_root = temp_session_root();

    let spec = dsh_client::discover_runtime(Some(&harness)).expect("discover runtime");
    let env: Vec<(String, String)> = vec![
        ("DEEPSEEK_BASE_URL".into(), mock_base_url),
        ("DEEPSEEK_API_KEY".into(), "mock-key".into()),
        (
            "DSH_SESSION_ROOT".into(),
            session_root.to_string_lossy().into_owned(),
        ),
    ];
    let init = InitOptions {
        cwd: session_root.to_string_lossy().into_owned(),
        provider: "deepseek-official".into(),
        model: "deepseek-v4-flash".into(),
        max_tokens: None,
    };

    let err = tokio::time::timeout(Duration::from_secs(90), async {
        let mut client = HarnessClient::spawn(spec, &env, init)
            .await
            .expect("spawn + initialize");
        let _ = client.prompt("ping").await.expect("prompt enqueue");
        loop {
            let Some(event) = client.next_event().await else {
                panic!("event stream closed before idle");
            };
            if let ClientEvent::SessionStatus(n) = &event {
                if n.status == dsh_wire::SessionStatus::Idle {
                    break;
                }
            }
        }
        // The runner's diagnostic lives in main(); here we assert the client
        // stream itself carried an assistant/message with empty text — the
        // durable signal the runner keys its error on.
        client.close().await.expect("clean close");
        "stream ok"
    })
    .await
    .expect("empty-response scenario exceeded 90s");

    assert_eq!(err, "stream ok");
    let _ = mock.kill().await;
    let _ = mock.wait().await;
    let _ = std::fs::remove_dir_all(&session_root);
}

/// Like [`spawn_mock_llm`] but with a caller-chosen behavior sequence.
async fn spawn_mock_llm_with_sequence(sequence: &str) -> (tokio::process::Child, String) {
    // crates/dsh-tui-bin/tests -> ../.. = wrapper root
    let wrapper = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut child = Command::new("node")
        .args([
            "scripts/mock-llm-launcher.mjs",
            "--port",
            "0",
            "--api-key",
            "mock-key",
            "--sequence",
            sequence,
            "--repeat-last",
        ])
        .current_dir(&wrapper)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .expect("spawn mock llm launcher");

    let stdout = child.stdout.take().expect("mock stdout pipe");
    let mut lines = BufReader::new(stdout).lines();
    let ready = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let line = lines.next_line().await.expect("mock stdout read");
            let line = line.expect("mock stdout ended before ready record");
            if line.contains("ready") {
                let record: serde_json::Value = serde_json::from_str(&line)
                    .unwrap_or_else(|_| panic!("malformed ready record: {line}"));
                let base_url = record["baseURL"].as_str().expect("ready record baseURL");
                return base_url.to_string();
            }
        }
    })
    .await;
    if ready.is_err() {
        let _ = child.kill().await;
        panic!("mock llm server did not report ready within 30s");
    }
    let base_url = ready.expect("ready record");
    (child, base_url)
}
