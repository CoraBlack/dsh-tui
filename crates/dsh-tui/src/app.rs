//! App state machine — the TUI's top-level model: session store, active
//! session, lifecycle state, and dirty marking for the immediate-mode render
//! loop.

use dsh_client::{ClientEvent, SessionState, SessionStore};
use dsh_wire::types::SessionStatus;

/// Whole-app lifecycle state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppState {
    /// Runtime handshake not yet complete (no client event seen).
    Booting,
    /// Connected; no turn in flight.
    Ready,
    /// At least one session's agent is running a turn.
    Running,
    /// Quit requested; the loop drains and exits.
    Quitting,
}

/// One iteration of the TUI event loop.
#[derive(Debug)]
pub enum LoopEvent {
    /// A terminal event (key, mouse, resize) from the crossterm thread.
    Terminal(crossterm::event::Event),
    /// A typed client event from the runtime stream.
    Client(ClientEvent),
    /// A render tick (drives streaming redraws between protocol events).
    Tick,
}

/// What a Ctrl+C press should do, decided purely from app state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InterruptAction {
    /// Cancel the running turn through the bridge at this port.
    Cancel { port: u16 },
    /// Quit: idle, already cancelled, or no bridge composition.
    Quit,
}

/// Top-level TUI model.
#[derive(Debug)]
pub struct App {
    pub state: AppState,
    pub store: SessionStore,
    /// The session the conversation view shows; the first-known session is
    /// auto-selected. Session switching arrives with the M3 session list.
    pub active_session: Option<String>,
    /// Transient status line (errors, notices); auto-expires after
    /// `MESSAGE_EXPIRE_TICKS` render ticks (see `set_message`).
    pub message: Option<String>,
    /// Render ticks since the message was set; drives the auto-expiry.
    message_age_ticks: u32,
    /// Set whenever the renderable state changed; the loop clears it after
    /// each frame.
    pub dirty: bool,
    /// A user cancel was posted for the in-flight turn; the next Ctrl+C quits
    /// instead of cancelling again. Cleared when the turn settles.
    pub cancel_requested: bool,
    /// The bridge's loopback port, discovered at startup from
    /// `configs/.bridge-port` (no session exists yet to carry an event);
    /// approval events refresh it when present.
    bridge_port: Option<u16>,
    /// The session-list overlay is showing; the loop routes j/k/Enter/n to
    /// the list view instead of the editor.
    pub session_list_open: bool,
    /// The session id the runtime resumed through the bridge. Prompts,
    /// cancel, and policy for it must go through bridge endpoints: the SDK
    /// server does not know the session (it was loaded from persistence, not
    /// created by the server), so a `session/prompt` for it would spin up a
    /// fresh session instead of continuing this one.
    pub resumed_session: Option<String>,
    /// Active palette mode (DSH_THEME env, default dark).
    pub theme_mode: crate::theme::ThemeMode,
    /// Whether the environment opts out of color (NO_COLOR convention).
    pub no_color: bool,
}

impl App {
    pub fn new() -> Self {
        App {
            state: AppState::Booting,
            store: SessionStore::new(),
            active_session: None,
            message: None,
            message_age_ticks: 0,
            dirty: true,
            cancel_requested: false,
            bridge_port: None,
            session_list_open: false,
            resumed_session: None,
            theme_mode: crate::theme::mode_from_background(),
            no_color: crate::theme::no_color_from_env(),
        }
    }

    /// The fold state of the active session, when one exists.
    pub fn active_state(&self) -> Option<&SessionState> {
        self.active_session
            .as_deref()
            .and_then(|id| self.store.get(id))
    }

    /// Applies one typed client event: folds it into the store, auto-selects
    /// the first session, recomputes the lifecycle state, and marks dirty.
    pub fn apply_client_event(&mut self, event: ClientEvent) {
        let turn_settled = matches!(
            &event,
            ClientEvent::SessionEvent(n)
                if n.event.kind == "turn/start" || n.event.kind == "turn/end"
        );
        let was_cancelling = self.cancel_requested;
        self.store.apply(&event);
        self.sync_active_session();
        self.refresh_state();
        if turn_settled {
            if was_cancelling {
                if let ClientEvent::SessionEvent(n) = &event {
                    if n.event.kind == "turn/end"
                        && self
                            .active_state()
                            .map(|s| s.last_turn_end_reason.as_deref() == Some("aborted"))
                            .unwrap_or(false)
                    {
                        self.set_message("turn cancelled");
                    }
                }
            }
            self.cancel_requested = false;
        }
        self.dirty = true;
    }

    /// Applies one loop event; terminal events and ticks only mark dirty.
    pub fn apply_loop_event(&mut self, event: LoopEvent) {
        match event {
            LoopEvent::Client(event) => self.apply_client_event(event),
            LoopEvent::Terminal(_) | LoopEvent::Tick => self.dirty = true,
        }
    }

    /// Requests shutdown; the state is sticky against later refresh.
    pub fn request_quit(&mut self) {
        self.state = AppState::Quitting;
        self.dirty = true;
    }

    /// Marks the runtime handshake complete. The runtime emits no events
    /// before the first prompt, so without this the app would stay `Booting`
    /// and refuse to submit input.
    pub fn mark_connected(&mut self) {
        if self.state == AppState::Booting {
            self.state = AppState::Ready;
            self.dirty = true;
        }
    }

    /// Marks the frame as rendered.
    pub fn mark_clean(&mut self) {
        self.dirty = false;
    }

    /// How long a transient status message stays visible (render ticks;
    /// ~5s at the 30ms tick).
    const MESSAGE_EXPIRE_TICKS: u32 = 167;

    /// Sets the transient status message, replacing any previous one and
    /// restarting its expiry clock.
    pub fn set_message(&mut self, text: impl Into<String>) {
        self.message = Some(text.into());
        self.message_age_ticks = 0;
        self.dirty = true;
    }

    /// Called on every render tick: expires the transient message so the
    /// status bar never keeps a stale notice forever.
    pub fn tick_message(&mut self) {
        self.message_age_ticks = self.message_age_ticks.saturating_add(1);
        if self.message_age_ticks >= Self::MESSAGE_EXPIRE_TICKS {
            self.message = None;
        }
    }

    /// The active session's pending bridge approvals, in arrival order.
    pub fn active_approvals(&self) -> Vec<dsh_client::TuiApprovalRequestView> {
        self.active_state()
            .map(|state| state.approvals_in_order())
            .unwrap_or_default()
    }

    /// Removes one pending approval from the active session, returning it
    /// for the caller to answer over the bridge.
    pub fn take_approval(
        &mut self,
        interaction_id: &str,
    ) -> Option<dsh_client::TuiApprovalRequestView> {
        let session_id = self.active_session.clone()?;
        let state = self.store.get_mut(&session_id)?;
        let removed = state.take_approval(interaction_id);
        if removed.is_some() {
            self.dirty = true;
        }
        removed
    }

    /// The bridge's loopback port, discovered at startup from
    /// `configs/.bridge-port`.
    pub fn bridge_port(&self) -> Option<u16> {
        self.bridge_port
    }

    /// Records the bridge port discovered at startup (read from
    /// `configs/.bridge-port` before any session exists).
    pub fn set_bridge_port(&mut self, port: u16) {
        self.bridge_port = Some(port);
        self.dirty = true;
    }

    /// Toggles the session-list overlay; returns the new state.
    pub fn toggle_session_list(&mut self) -> bool {
        self.session_list_open = !self.session_list_open;
        self.dirty = true;
        self.session_list_open
    }

    /// Closes the session-list overlay (Enter restore, n new, or Esc).
    pub fn close_session_list(&mut self) {
        if self.session_list_open {
            self.session_list_open = false;
            self.dirty = true;
        }
    }

    /// Records the session the runtime resumed through the bridge; subsequent
    /// user actions for it go through bridge endpoints.
    pub fn set_resumed_session(&mut self, session_id: &str) {
        self.resumed_session = Some(session_id.to_string());
        self.dirty = true;
    }

    /// Drops the resumed-session routing; a fresh session takes over.
    pub fn clear_resumed_session(&mut self) {
        if self.resumed_session.take().is_some() {
            self.dirty = true;
        }
    }

    /// The session id user actions (prompt, cancel, policy) target: the
    /// resumed session when one is active, else the SDK client's own id.
    pub fn action_session_id<'a>(&'a self, client_session_id: &'a str) -> &'a str {
        self.resumed_session.as_deref().unwrap_or(client_session_id)
    }

    /// Drops the active view and the resumed-session routing: the `n` new
    /// session command. The next prompt activates the SDK client's own
    /// session (see `activate_session`), so the fresh reply lands in view
    /// instead of the previously restored conversation.
    pub fn start_fresh_session(&mut self) {
        self.active_session = None;
        self.resumed_session = None;
        self.dirty = true;
    }

    /// Makes `session_id` the rendered session. The submit path calls this
    /// for the SDK client's own session BEFORE sending a fresh prompt: after
    /// a restore the store's first session is the old one, so relying on
    /// auto-selection would keep the old conversation on screen.
    pub fn activate_session(&mut self, session_id: &str) {
        self.active_session = Some(session_id.to_string());
        self.dirty = true;
    }

    /// Restores a fetched session log: folds every event into the store and
    /// makes the session active, replaying history without a live runtime.
    pub fn restore_session_log(
        &mut self,
        session_id: &str,
        events: &[dsh_wire::types::SessionEvent],
    ) {
        self.store.restore(session_id, events);
        self.active_session = Some(session_id.to_string());
        self.refresh_state();
        self.dirty = true;
    }

    /// Switches the active session by id; returns false when unknown.
    pub fn switch_session(&mut self, session_id: &str) -> bool {
        if self.store.get(session_id).is_none() {
            return false;
        }
        self.active_session = Some(session_id.to_string());
        self.dirty = true;
        true
    }

    /// Marks a user cancel as posted for the in-flight turn.
    pub fn mark_cancel_requested(&mut self) {
        self.cancel_requested = true;
        self.dirty = true;
    }

    /// What a Ctrl+C press should do: cancel a running, not-yet-cancelled
    /// turn when a bridge port is known; quit otherwise (idle, already
    /// cancelled, or no bridge composition).
    pub fn interrupt_action(&self) -> InterruptAction {
        if self.state == AppState::Running && !self.cancel_requested {
            if let Some(port) = self.bridge_port() {
                return InterruptAction::Cancel { port };
            }
        }
        InterruptAction::Quit
    }

    fn sync_active_session(&mut self) {
        if self.active_session.is_none() {
            self.active_session = self.store.ids().first().cloned();
        }
    }

    fn refresh_state(&mut self) {
        if self.state == AppState::Quitting {
            return;
        }
        let any_running = self
            .store
            .sessions()
            .any(|session| session.status == SessionStatus::Running);
        self.state = if any_running {
            AppState::Running
        } else {
            AppState::Ready
        };
    }
}

impl Default for App {
    fn default() -> Self {
        App::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dsh_client::ClientEvent;
    use dsh_wire::types::{SessionEventNotification, SessionStatusNotification};
    use serde_json::json;

    fn event_notification(kind: &str, seq: u64) -> ClientEvent {
        ClientEvent::SessionEvent(SessionEventNotification {
            session_id: "s1".into(),
            event: serde_json::from_value(json!({
                "type": kind, "seq": seq, "time": seq,
                "data": json!({"turn": 1, "reason": "success"})
            }))
            .unwrap(),
        })
    }

    fn status(status: SessionStatus) -> ClientEvent {
        ClientEvent::SessionStatus(SessionStatusNotification {
            session_id: "s1".into(),
            status,
        })
    }

    #[test]
    fn new_app_starts_booting_and_dirty() {
        let app = App::new();
        assert_eq!(app.state, AppState::Booting);
        assert!(app.dirty);
        assert!(app.active_session.is_none());
    }

    #[test]
    fn first_client_event_selects_active_session() {
        let mut app = App::new();
        app.apply_client_event(event_notification("turn/start", 0));
        assert_eq!(app.active_session.as_deref(), Some("s1"));
        assert_eq!(app.state, AppState::Ready);
        assert!(app.dirty);
    }

    #[test]
    fn mark_connected_leaves_booting_for_ready() {
        let mut app = App::new();
        app.mark_connected();
        assert_eq!(app.state, AppState::Ready);
        assert!(app.dirty);
    }

    #[test]
    fn mark_connected_does_not_override_running_or_quitting() {
        let mut app = App::new();
        app.apply_client_event(status(SessionStatus::Running));
        app.mark_connected();
        assert_eq!(app.state, AppState::Running);
        app.request_quit();
        app.mark_connected();
        assert_eq!(app.state, AppState::Quitting, "quit is sticky");
    }

    #[test]
    fn running_status_drives_state_and_idle_returns() {
        let mut app = App::new();
        app.apply_client_event(event_notification("turn/start", 0));
        app.apply_client_event(status(SessionStatus::Running));
        assert_eq!(app.state, AppState::Running);
        app.apply_client_event(status(SessionStatus::Idle));
        assert_eq!(app.state, AppState::Ready);
    }

    #[test]
    fn quitting_is_sticky() {
        let mut app = App::new();
        app.request_quit();
        assert_eq!(app.state, AppState::Quitting);
        // Later client events must not resurrect a quitting app.
        app.apply_client_event(status(SessionStatus::Running));
        assert_eq!(app.state, AppState::Quitting);
    }

    #[test]
    fn loop_events_mark_dirty_and_tick_does_not_change_state() {
        let mut app = App::new();
        app.apply_client_event(event_notification("turn/start", 0));
        app.mark_clean();
        assert!(!app.dirty);
        app.apply_loop_event(LoopEvent::Tick);
        assert!(app.dirty);
        assert_eq!(app.state, AppState::Ready);
        app.mark_clean();
        app.apply_loop_event(LoopEvent::Terminal(crossterm::event::Event::Resize(80, 24)));
        assert!(app.dirty);
    }

    #[test]
    fn active_state_accessor_matches_active_session() {
        let mut app = App::new();
        app.apply_client_event(event_notification("turn/start", 0));
        let state = app.active_state().expect("active session state");
        assert_eq!(state.session_id, "s1");
    }

    #[test]
    fn mark_clean_clears_dirty() {
        let mut app = App::new();
        assert!(app.dirty);
        app.mark_clean();
        assert!(!app.dirty);
    }

    fn approval_notification(seq: u64, id: &str, tool: &str) -> ClientEvent {
        ClientEvent::SessionEvent(SessionEventNotification {
            session_id: "s1".into(),
            event: serde_json::from_value(json!({
                "type": "approval/asked", "seq": seq, "time": seq,
                "data": {
                    "id": id, "toolName": tool, "callId": null, "reason": "escalate"
                }
            }))
            .unwrap(),
        })
    }

    #[test]
    fn approvals_surface_in_arrival_order_and_can_be_taken() {
        let mut app = App::new();
        app.apply_client_event(approval_notification(0, "a1", "bash"));
        app.apply_client_event(approval_notification(1, "a2", "fs"));
        let approvals = app.active_approvals();
        assert_eq!(approvals.len(), 2);
        assert_eq!(approvals[0].interaction_id, "a1");
        assert_eq!(approvals[1].tool_name, "fs");

        let taken = app.take_approval("a1").expect("taken approval");
        assert_eq!(taken.interaction_id, "a1");
        assert_eq!(app.active_approvals().len(), 1);
        assert!(app.take_approval("ghost").is_none());
    }

    #[test]
    fn approvals_do_not_break_reconstruction() {
        let mut app = App::new();
        app.apply_client_event(approval_notification(0, "a1", "bash"));
        assert!(app.active_state().unwrap().reconstruction_ok());
        assert!(app.active_state().unwrap().protocol_error.is_none());
    }

    fn turn_end(seq: u64, reason: serde_json::Value) -> ClientEvent {
        ClientEvent::SessionEvent(SessionEventNotification {
            session_id: "s1".into(),
            event: serde_json::from_value(json!({
                "type": "turn/end", "seq": seq, "time": seq,
                "data": { "turn": 1, "reason": reason }
            }))
            .unwrap(),
        })
    }

    fn with_bridge_port(app: &mut App) {
        app.set_bridge_port(49152);
    }

    #[test]
    fn bridge_port_comes_from_startup_discovery() {
        let mut app = App::new();
        with_bridge_port(&mut app);
        assert_eq!(app.bridge_port(), Some(49152));
    }

    #[test]
    fn interrupt_action_cancels_running_turn_with_port() {
        let mut app = App::new();
        with_bridge_port(&mut app);
        app.apply_client_event(status(SessionStatus::Running));
        assert_eq!(
            app.interrupt_action(),
            InterruptAction::Cancel { port: 49152 }
        );
    }

    #[test]
    fn interrupt_action_quits_when_idle_or_without_port() {
        let mut app = App::new();
        assert_eq!(app.interrupt_action(), InterruptAction::Quit, "booting");
        app.apply_client_event(status(SessionStatus::Running));
        assert_eq!(
            app.interrupt_action(),
            InterruptAction::Quit,
            "running without bridge port"
        );
        with_bridge_port(&mut app);
        app.apply_client_event(status(SessionStatus::Idle));
        assert_eq!(app.interrupt_action(), InterruptAction::Quit, "idle");
    }

    #[test]
    fn interrupt_action_quits_after_cancel_was_requested() {
        let mut app = App::new();
        with_bridge_port(&mut app);
        app.apply_client_event(status(SessionStatus::Running));
        app.mark_cancel_requested();
        assert_eq!(app.interrupt_action(), InterruptAction::Quit);
    }

    #[test]
    fn cancel_flag_clears_on_turn_settlement_and_abort_is_noted() {
        let mut app = App::new();
        with_bridge_port(&mut app);
        app.apply_client_event(status(SessionStatus::Running));
        app.mark_cancel_requested();
        assert!(app.cancel_requested);

        // A user-cancelled turn settles as `aborted`; the app notes it and
        // re-arms the interrupt for the next turn.
        app.apply_client_event(turn_end(
            1,
            json!({"kind": "aborted", "reason": {"kind": "user"}}),
        ));
        assert!(!app.cancel_requested);
        assert_eq!(app.message.as_deref(), Some("turn cancelled"));
        app.apply_client_event(status(SessionStatus::Idle));
        assert_eq!(app.interrupt_action(), InterruptAction::Quit, "idle now");
    }

    #[test]
    fn cancel_flag_clears_on_any_turn_end() {
        let mut app = App::new();
        with_bridge_port(&mut app);
        app.apply_client_event(status(SessionStatus::Running));
        app.mark_cancel_requested();
        app.apply_client_event(turn_end(1, json!({"kind": "completed"})));
        assert!(!app.cancel_requested);
        assert_eq!(app.message, None, "normal completion is not a cancel note");
    }

    fn session_event_for(session_id: &str, kind: &str, seq: u64) -> ClientEvent {
        ClientEvent::SessionEvent(SessionEventNotification {
            session_id: session_id.into(),
            event: serde_json::from_value(json!({
                "type": kind, "seq": seq, "time": seq,
                "data": json!({"turn": 1, "reason": {"kind": "completed"}})
            }))
            .unwrap(),
        })
    }

    #[test]
    fn switch_session_switches_active_and_rejects_unknown() {
        let mut app = App::new();
        app.apply_client_event(session_event_for("s1", "turn/start", 0));
        app.apply_client_event(session_event_for("s2", "turn/start", 0));
        assert_eq!(app.active_session.as_deref(), Some("s1"), "first wins");
        assert!(app.switch_session("s2"));
        assert_eq!(app.active_session.as_deref(), Some("s2"));
        assert!(!app.switch_session("ghost"), "unknown id rejected");
        assert_eq!(app.active_session.as_deref(), Some("s2"));
    }

    #[test]
    fn restore_session_log_activates_the_restored_session() {
        let mut app = App::new();
        app.apply_client_event(session_event_for("s1", "turn/start", 0));
        let events = [serde_json::from_value(json!({
            "type": "user/message", "seq": 0, "time": 1,
            "data": {"id": "u1", "role": "user",
                "content": [{"type": "text", "text": "old"}],
                "source": {"kind": "user"}}
        }))
        .unwrap()];
        app.restore_session_log("old", &events);
        assert_eq!(app.active_session.as_deref(), Some("old"));
        let state = app.active_state().expect("restored state");
        assert_eq!(state.messages.len(), 1);
        assert_eq!(state.messages[0].text, "old");
        assert!(state.reconstruction_ok());
    }

    #[test]
    fn resumed_session_routes_actions_until_cleared() {
        let mut app = App::new();
        assert_eq!(app.action_session_id("client-1"), "client-1");
        app.set_resumed_session("restored-2");
        assert!(app.dirty);
        assert_eq!(app.action_session_id("client-1"), "restored-2");
        app.mark_clean();
        app.clear_resumed_session();
        assert!(app.dirty, "clearing an active resumed session marks dirty");
        assert_eq!(app.action_session_id("client-1"), "client-1");
        app.mark_clean();
        app.clear_resumed_session();
        assert!(
            !app.dirty,
            "clear without a resumed session must not mark dirty"
        );
        assert_eq!(app.action_session_id("client-1"), "client-1");
    }

    #[test]
    fn start_fresh_session_clears_active_and_resumed() {
        let mut app = App::new();
        app.apply_client_event(session_event_for("old", "turn/start", 0));
        app.set_resumed_session("old");
        app.mark_clean();
        app.start_fresh_session();
        assert_eq!(app.active_session, None, "view must drop the old session");
        assert_eq!(
            app.resumed_session, None,
            "fresh prompts must not route via the bridge"
        );
        assert!(app.dirty);
        assert_eq!(app.action_session_id("client-1"), "client-1");
    }

    #[test]
    fn activate_session_wins_over_store_order() {
        // After a restore the store's first session is the old one, so plain
        // auto-selection would keep the old conversation on screen; the
        // submit path must activate the SDK client's own session explicitly.
        let mut app = App::new();
        app.apply_client_event(session_event_for("old", "turn/start", 0));
        app.start_fresh_session();
        app.activate_session("client-1");
        assert_eq!(app.active_session.as_deref(), Some("client-1"));
        // Later events for the old session must not steal the view back.
        app.apply_client_event(session_event_for("old", "turn/end", 1));
        assert_eq!(app.active_session.as_deref(), Some("client-1"));
        assert!(app.dirty);
    }

    #[test]
    fn transient_message_expires_after_ticks() {
        let mut app = App::new();
        app.set_message("hello");
        assert_eq!(app.message.as_deref(), Some("hello"));
        assert!(app.dirty, "set_message marks the frame dirty");
        app.mark_clean();
        for _ in 0..(App::MESSAGE_EXPIRE_TICKS - 1) {
            app.tick_message();
        }
        assert_eq!(app.message.as_deref(), Some("hello"), "not yet expired");
        app.tick_message();
        assert_eq!(app.message, None, "expired after the threshold");
    }
}
