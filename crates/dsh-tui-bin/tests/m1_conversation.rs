//! M1 keyless end-to-end: a real runtime turn with reasoning + text streams
//! through the client fold into the TUI's conversation view, and the
//! rendered frame carries both the reasoning and the final answer.

mod common;

use std::time::Duration;

use common::{harness_built, harness_dir, mock_env, spawn_mock_llm, temp_session_root, MockSpec};
use dsh_client::{ClientEvent, HarnessClient, InitOptions};
use dsh_tui::views::ConversationView;
use dsh_tui::{App, AppState};
use ratatui::backend::TestBackend;
use ratatui::Terminal;

fn render_buffer(state: &dsh_client::SessionState, width: u16, height: u16) -> String {
    let backend = TestBackend::new(width, height);
    let mut terminal = Terminal::new(backend).unwrap();
    let mut view = ConversationView::new();
    let theme = dsh_tui::ThemeCtx {
        mode: dsh_tui::ThemeMode::Dark,
        no_color: false,
    };
    let store = dsh_client::SessionStore::new();
    terminal
        .draw(|frame| {
            view.render(
                Some(state),
                &theme,
                frame.area(),
                frame.buffer_mut(),
                &[],
                &store,
            );
        })
        .unwrap();
    let buf = terminal.backend().buffer().clone();
    (0..buf.area.height as usize)
        .map(|row| {
            (0..buf.area.width as usize)
                .map(|col| buf[(col as u16, row as u16)].symbol())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[tokio::test]
async fn m1_streaming_turn_renders_reasoning_and_final_text() {
    let harness = harness_dir();
    if !harness_built(&harness) {
        eprintln!(
            "SKIP: runtime bin not found at {} — build the harness first",
            common::runtime_bin(&harness).display()
        );
        return;
    }

    let (mut mock, mock_base_url) = spawn_mock_llm(&MockSpec {
        sequence: "reasoning_success".into(),
        success_text: Some("final answer text".into()),
        reasoning_text: Some("inner monologue".into()),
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

        let mut app = App::new();
        let mut saw_stream_chunk = false;
        loop {
            let Some(event) = client.next_event().await else {
                panic!("event stream closed before idle");
            };
            if let ClientEvent::SessionEvent(n) = &event {
                if n.event.kind == "assistant/chunk" {
                    saw_stream_chunk = true;
                }
            }
            app.apply_client_event(event);
            let done = app.state == AppState::Ready
                && app
                    .active_state()
                    .map(|s| !s.messages.is_empty())
                    .unwrap_or(false);
            if done {
                break;
            }
        }

        let state = app.active_state().expect("active session folded");
        let last = state.messages.last().expect("committed assistant message");
        assert_eq!(last.role, "assistant");
        assert!(
            last.text.contains("final answer text"),
            "assistant text missing: {:?}",
            last.text
        );
        assert!(
            last.reasoning.contains("inner monologue"),
            "reasoning missing: {:?}",
            last.reasoning
        );
        assert!(
            saw_stream_chunk,
            "streaming chunks must flow during the turn"
        );

        // The real one-turn vocabulary must fold completely: no malformed
        // known event, no unknown-required refusal, and the user message
        // must be committed (the flat-payload regression guard).
        assert!(
            state.reconstruction_ok(),
            "real vocabulary must reconstruct; protocol_error={:?}",
            state.protocol_error
        );
        assert!(
            state.protocol_error.is_none(),
            "no payload may be malformed: {:?}",
            state.protocol_error
        );
        let first = state.messages.first().expect("committed user message");
        assert_eq!(first.role, "user");
        assert_eq!(
            first.text, "ping",
            "user message must fold from the flat payload"
        );

        // The rendered frame must carry the reasoning and the final answer.
        let rendered = render_buffer(state, 120, 30);
        assert!(
            rendered.contains("final answer text"),
            "rendered frame missing final text: {rendered:?}"
        );
        assert!(
            rendered.contains("inner monologue"),
            "rendered frame missing reasoning: {rendered:?}"
        );

        client.close().await.expect("clean close");
    })
    .await
    .expect("M1 conversation scenario exceeded 90s");

    let _ = mock.kill().await;
    let _ = mock.wait().await;
    let _ = std::fs::remove_dir_all(&session_root);
}
