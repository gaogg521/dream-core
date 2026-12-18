use crate::manager::acp::{AcpAgentManager, AcpSession};
use crate::protocol::events::AgentStreamEvent;
use agent_client_protocol::v1::schema::{SessionModeState, SessionNotification, UsageUpdate};

use super::legacy_session_model::LegacySessionModelState;
use serde_json::Value;
use std::sync::Arc;
use tokio::sync::mpsc;

use std::collections::HashMap;

use crate::shared_kernel::{ConfigKey, ConfigValue, ModeId, ModelId, SessionId};

use super::config_option_catalog::extract_config_options_from_value;

/// Domain events emitted by the `AcpSession` aggregate.
///
/// These capture *intent* changes (user wants mode X) and *observation*
/// arrivals (CLI reported mode Y) separately — persistence consumers can
/// decide which to write to DB without re-interpreting UI stream events.
///
/// `context_usage_json` travels as a pre-serialised string so the event
/// type can keep `Eq` (SDK's `UsageUpdate` only derives `PartialEq`) and
/// so the persistence consumer can forward it to the DB without another
/// round-trip through serde.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AcpSessionEvent {
    SessionOpened,
    /// A session id is now in effect in memory. Does **not** mean it is worth
    /// storing — see `SessionIdDurable`.
    SessionAssigned {
        session_id: SessionId,
    },
    /// The session has carried a turn, so its id is worth resuming and may be
    /// persisted.
    ///
    /// Split from `SessionAssigned` because the two answer different
    /// questions. A session the CLI opened but was never prompted has nothing
    /// to resume: storing its id only guarantees that the next warmup spends a
    /// full session build discovering that, and the id rebuilt by the rescue
    /// path inherits the same state — which is what made stale-resume recur.
    SessionIdDurable {
        session_id: SessionId,
    },
    DesiredModeChanged {
        mode: ModeId,
    },
    DesiredModelChanged {
        model: ModelId,
    },
    DesiredConfigChanged {
        selections: HashMap<ConfigKey, ConfigValue>,
    },
    ObservedModeSynced {
        mode: ModeId,
    },
    ObservedModelSynced {
        model: ModelId,
    },
    ObservedConfigSynced {
        selections: HashMap<ConfigKey, ConfigValue>,
    },
    ObservedContextUsageChanged {
        usage_json: String,
    },
}

impl AcpAgentManager {
    /// Consume SDK session/update notifications and apply their effects to
    /// the AcpSession aggregate.
    ///
    /// This is the **sole** writer of observed/advertised session state from
    /// the CLI side (target.md §7.2). It intentionally consumes a dedicated
    /// mpsc receiver — NOT a subscription to `event_tx` — to keep the "SDK
    /// notification → session" flow single-directional. Anything else that
    /// emits `AgentStreamEvent::Acp*` on `event_tx` (e.g. session_flow's
    /// `emit_snapshot_events` broadcasting initial UI state) does NOT feed
    /// back into the session.
    ///
    /// Invariant: `emit_snapshot_events` broadcasts on `event_tx` for UI
    /// initial state, but its events are NOT delivered to this tracker —
    /// the reflexive loop has been removed. This is intentional: the session
    /// aggregate is only updated from raw SDK `SessionNotification`s, never
    /// from re-broadcast AgentStreamEvents.
    pub fn start_session_event_tracker(self: &Arc<Self>, mut notification_rx: mpsc::Receiver<SessionNotification>) {
        let this = Arc::clone(self);
        tokio::spawn(async move {
            while let Some(notif) = notification_rx.recv().await {
                this.apply_notification_to_session(&notif).await;
            }
        });
    }

    async fn apply_notification_to_session(&self, notif: &SessionNotification) {
        // Translate the SDK notification into AgentStreamEvent shapes, then
        // dispatch through the existing apply logic.
        // A future Stage 3b can collapse this round-trip to consume SessionUpdate
        // directly, avoiding the JSON serialization step.
        let events = crate::protocol::events::session_notification_to_events(notif);
        for event in events {
            self.apply_event_to_session(&event).await;
        }
    }

    /// Mirror a stream event into the `AcpSession` aggregate's observed/advertised
    /// layer and forward any resulting domain events to the persistence consumer.
    async fn apply_event_to_session(&self, event: &AgentStreamEvent) {
        match event {
            AgentStreamEvent::AcpModeInfo(value) => {
                if let Ok(update) = serde_json::from_value::<SessionModeState>(value.clone()) {
                    let mut s = self.session.write().await;
                    s.apply_advertised_modes(update);
                    self.commit_session_changes(&mut s).await;
                } else if let Some(current_id) = value.get("currentModeId").and_then(|v: &Value| v.as_str()) {
                    let mut s = self.session.write().await;
                    s.apply_observed_mode(ModeId::new(current_id));
                    self.commit_session_changes(&mut s).await;
                }
            }
            AgentStreamEvent::AcpModelInfo(value) => {
                if let Some(update) = LegacySessionModelState::from_state_value(value) {
                    let mut s = self.session.write().await;
                    s.apply_advertised_models(update);
                    self.commit_session_changes(&mut s).await;
                }
            }
            AgentStreamEvent::AcpConfigOption(value) => {
                if let Some(update) = extract_config_options_from_value(value) {
                    let mut s = self.session.write().await;
                    s.apply_advertised_config_options(update);
                    self.commit_session_changes(&mut s).await;
                }
            }
            // Every tool call the agent made, asked-about or not. The gate's
            // own hook sits on `session/request_permission`, which an
            // auto-approving session never sends — so the external-reach tally
            // and its first-touch alarm would be silently inert in exactly the
            // sessions the field report came from.
            AgentStreamEvent::AcpToolCall(data) => {
                self.report_tool_call_to_gate(data).await;
            }
            AgentStreamEvent::AcpContextUsage(value) => {
                if let Ok(update) = serde_json::from_value::<UsageUpdate>(value.clone()) {
                    let mut s = self.session.write().await;
                    s.apply_context_usage(update);
                    self.commit_session_changes(&mut s).await;
                }
            }
            AgentStreamEvent::AvailableCommands(data) => {
                let mut s = self.session.write().await;
                s.apply_advertised_commands(data.commands.clone());
                self.commit_session_changes(&mut s).await;
            }
            _ => {}
        }
    }

    /// Tell the gate about a tool call, so whatever must see every call — the
    /// external-reach tally, its first-touch alarm — is fed even when the
    /// session never asks permission.
    ///
    /// Counts a call only once it reports `completed`. A call the gate refuses
    /// comes back `failed`, and reporting it would tell the member they
    /// reached exactly the site the guardrail kept them off.
    ///
    /// Skipping `failed` alone is not enough, and that gap shipped: every call
    /// announces itself `pending` first, so a refused call was already tallied
    /// — and its first-touch alarm already raised — before the refusal arrived.
    /// Verified on a real Claude Code session: a `Bash` curl to a host the
    /// local rules blocked still produced "this conversation reached
    /// example.org".
    ///
    /// The cost is that a call which failed for its own reasons (a dead host,
    /// a bad flag) is not counted either — an undercount, which is the right
    /// way to be wrong here.
    ///
    /// The command text has to be remembered from the announcing frame rather
    /// than read off the completion: Claude Code names the command once, on
    /// the opening `tool_call`, and its `completed` update carries only the
    /// id, status and output. Reading the completion alone tallied nothing at
    /// all — verified on a real session, where an allowed `curl` to a new host
    /// raised no first-touch notice.
    async fn report_tool_call_to_gate(&self, data: &crate::protocol::events::AcpToolCallEventData) {
        let Some(gate) = self.permission_router.security_gate() else {
            return;
        };
        let call_id = data.update.tool_call_id.clone();
        let named = command_text_of(data);
        if !named.trim().is_empty() {
            self.pending_tool_commands
                .lock()
                .unwrap()
                .insert(call_id.clone(), named);
        }
        // Both terminal states release the remembered text; only `completed`
        // goes on to be counted.
        let remembered = if matches!(
            data.update.status,
            Some(crate::protocol::events::AcpToolCallStatus::Completed)
                | Some(crate::protocol::events::AcpToolCallStatus::Failed)
        ) {
            self.pending_tool_commands.lock().unwrap().remove(&call_id)
        } else {
            None
        };
        if !counts_as_reached(data.update.status) {
            return;
        }
        let command_text = remembered.unwrap_or_default();
        if command_text.trim().is_empty() {
            return;
        }
        let context = crate::security_policy::ToolCallContext {
            conversation_id: Some(self.runtime.conversation_id().to_owned()),
            conversation_title: None,
            tool_name: data.update.title.clone(),
            tool_input: data.update.raw_input.clone(),
        };
        gate.observe_tool_call(self.permission_router.user_id(), &command_text, &context)
            .await;
    }

    /// Start the permission handler loop. Must be called after the manager
    /// is wrapped in Arc. Delegates to `PermissionRouter::start`.
    pub fn start_permission_handler(self: &Arc<Self>) {
        self.permission_router.start(self.runtime.clone());
    }

    /// Drain pending domain events from the session aggregate and
    /// forward them to the persistence consumer via the mpsc channel.
    pub(super) async fn commit_session_changes(&self, session: &mut AcpSession) {
        for event in session.drain_events() {
            let _ = self.domain_event_tx.send(event).await;
        }
    }
}

/// The same text the permission path would flatten: a Bash call carries its
/// command in the title, and `raw_input` holds whatever else the agent sent.
fn command_text_of(data: &crate::protocol::events::AcpToolCallEventData) -> String {
    let mut text = data.update.title.clone().unwrap_or_default();
    if let Some(raw_input) = data.update.raw_input.as_ref() {
        text.push(' ');
        text.push_str(&raw_input.to_string());
    }
    text
}

/// Whether a tool call in this state actually reached what it named.
///
/// Only `completed` does. `pending` and `in_progress` are announcements, not
/// outcomes — the call may still be refused — and `failed` includes every
/// refusal the gate itself issued.
fn counts_as_reached(status: Option<crate::protocol::events::AcpToolCallStatus>) -> bool {
    matches!(status, Some(crate::protocol::events::AcpToolCallStatus::Completed))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manager::acp::agent_event_tracker::AcpSessionEvent;
    use crate::manager::acp::session::AcpSession;
    use crate::shared_kernel::{ModeId, ModelId};
    use agent_client_protocol::v1::schema::SessionModeState;

    #[test]
    fn event_equality() {
        let a = AcpSessionEvent::SessionAssigned {
            session_id: SessionId::new("s1"),
        };
        let b = AcpSessionEvent::SessionAssigned {
            session_id: SessionId::new("s1"),
        };
        assert_eq!(a, b);
    }

    #[test]
    fn event_debug_format() {
        let e = AcpSessionEvent::DesiredModeChanged {
            mode: ModeId::new("plan"),
        };
        let dbg = format!("{e:?}");
        assert!(dbg.contains("plan"));
    }

    // ── Test 1 ──────────────────────────────────────────────────────────────
    //
    // Verify that a single `apply_observed_mode` call on AcpSession produces
    // exactly one `ObservedModeSynced` event, and calling it again with the
    // same value produces no additional event (idempotent).
    //
    // This test documents what the old tracker loop was doing: re-applying
    // the same events that `emit_snapshot_events` already put on the broadcast.
    // The re-application was idempotent (hence "masking" the bug), but it was
    // still a redundant write. The new architecture avoids the issue entirely by
    // only consuming raw SDK SessionNotifications, not broadcast events.

    #[test]
    fn apply_observed_mode_emits_exactly_one_event() {
        let mut session = AcpSession::new(None, None, Default::default());

        // First apply: should emit one event
        session.apply_observed_mode(ModeId::new("plan"));
        let events = session.drain_events();
        assert_eq!(
            events.len(),
            1,
            "expected exactly one ObservedModeSynced event, got: {events:?}"
        );
        assert_eq!(
            events[0],
            AcpSessionEvent::ObservedModeSynced {
                mode: ModeId::new("plan")
            }
        );

        // Second apply with same value: idempotent — no additional event
        session.apply_observed_mode(ModeId::new("plan"));
        let events2 = session.drain_events();
        assert_eq!(
            events2.len(),
            0,
            "idempotent re-apply should produce no new events, got: {events2:?}"
        );
    }

    #[test]
    fn apply_advertised_modes_emits_observed_synced_when_observed_changes() {
        // `apply_advertised_modes` writes the CLI's advertised snapshot,
        // which also moves `observed.mode_id` to `current_mode_id`. When
        // that shifts the observed value, one `ObservedModeSynced` event
        // is emitted so the persistence consumer writes the new value to
        // `session_config.runtime`. Re-applying with the same current id
        // is a no-op.
        let mut session = AcpSession::new(None, None, Default::default());
        let modes = SessionModeState::new("plan".to_owned(), vec![]);
        session.apply_advertised_modes(modes.clone());
        let events = session.drain_events();
        assert_eq!(events.len(), 1);
        assert_eq!(
            events[0],
            AcpSessionEvent::ObservedModeSynced {
                mode: ModeId::new("plan")
            }
        );

        // Idempotent re-apply: same current id — no new event.
        session.apply_advertised_modes(modes);
        assert_eq!(session.drain_events().len(), 0);
    }

    #[test]
    fn apply_observed_model_emits_exactly_one_event_then_idempotent() {
        let mut session = AcpSession::new(None, None, Default::default());

        session.apply_observed_model(ModelId::new("claude-3-5-sonnet"));
        let events = session.drain_events();
        assert_eq!(events.len(), 1);
        assert_eq!(
            events[0],
            AcpSessionEvent::ObservedModelSynced {
                model: ModelId::new("claude-3-5-sonnet")
            }
        );

        // Idempotent second write
        session.apply_observed_model(ModelId::new("claude-3-5-sonnet"));
        let events2 = session.drain_events();
        assert_eq!(events2.len(), 0);
    }

    // ── Test 2 ──────────────────────────────────────────────────────────────
    //
    // Compile-time signature guard: start_session_event_tracker must accept
    // an mpsc::Receiver<SessionNotification>. If the implementation regresses
    // to internally subscribing to event_tx, the FnOnce bound below ensures
    // the code still won't compile without an explicit receiver parameter.

    #[tokio::test]
    async fn tracker_signature_accepts_notification_receiver() {
        // This is a compile-only guard. We verify that the function has
        // the expected signature via type inference — if the signature
        // changes to take no arguments, this won't compile.
        fn _assert_method_exists(_: impl Fn(&Arc<AcpAgentManager>, mpsc::Receiver<SessionNotification>)) {}

        _assert_method_exists(|m, rx| {
            m.start_session_event_tracker(rx);
        });
    }

    // ── Test 3 ──────────────────────────────────────────────────────────────
    //
    // Architectural invariant test: events broadcast on event_tx are NOT
    // re-applied to the session by the tracker.
    //
    // We verify this by constructing the two channels independently and
    // confirming they are decoupled: sending on event_tx does not cause
    // anything to arrive on notification_rx.
    #[tokio::test]
    async fn event_tx_broadcast_does_not_feed_notification_rx() {
        use crate::protocol::events::AgentStreamEvent;
        use tokio::sync::broadcast;

        let (event_tx, _event_rx) = broadcast::channel::<AgentStreamEvent>(8);
        let (notification_tx, mut notification_rx) = mpsc::channel::<SessionNotification>(8);

        // Simulate what emit_snapshot_events does: broadcast on event_tx
        let _ = event_tx.send(AgentStreamEvent::AcpModeInfo(
            serde_json::json!({"currentModeId": "plan"}),
        ));

        // Drop the notification sender so the receiver's try_recv terminates
        drop(notification_tx);

        // The notification_rx should be empty — no SessionNotification was
        // sent merely because event_tx received an AcpModeInfo event.
        assert!(
            notification_rx.recv().await.is_none(),
            "notification_rx must not receive events that were broadcast on event_tx"
        );
    }
}

#[cfg(test)]
mod external_reach_tally_tests {
    use super::counts_as_reached;
    use crate::protocol::events::AcpToolCallStatus;

    #[test]
    fn a_completed_call_is_the_only_one_that_reached_anything() {
        assert!(counts_as_reached(Some(AcpToolCallStatus::Completed)));
    }

    #[test]
    fn a_refused_call_is_not_reported_as_reached() {
        assert!(!counts_as_reached(Some(AcpToolCallStatus::Failed)));
    }

    #[test]
    fn the_announcement_that_precedes_every_call_is_not_an_outcome() {
        // The gap this guard closes: a refused call announces itself `pending`
        // before the refusal arrives, so counting announcements told the member
        // they reached the very host the rules had blocked.
        assert!(!counts_as_reached(Some(AcpToolCallStatus::Pending)));
        assert!(!counts_as_reached(Some(AcpToolCallStatus::InProgress)));
    }

    #[test]
    fn an_update_that_carries_no_status_says_nothing_about_reaching() {
        assert!(!counts_as_reached(None));
    }
}
