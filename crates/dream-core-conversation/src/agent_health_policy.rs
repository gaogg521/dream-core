use dream_core_api_types::AgentErrorCode;
use dream_core_common::AgentType;

use crate::runtime_state::RuntimeLifecycleState;
use crate::stream_relay::RelayOutcome;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentHealthAction {
    Keep,
    EvictTask {
        error_code: Option<AgentErrorCode>,
        retryable: Option<bool>,
        clear_model_seed: bool,
    },
}

pub struct AgentHealthPolicy;

impl AgentHealthPolicy {
    pub fn decide(
        agent_type: AgentType,
        outcome: &RelayOutcome,
        lifecycle: RuntimeLifecycleState,
    ) -> AgentHealthAction {
        if matches!(
            lifecycle,
            RuntimeLifecycleState::Deleting | RuntimeLifecycleState::ShuttingDown
        ) {
            return AgentHealthAction::Keep;
        }
        // A task that ended a turn in error is kept only if rebuilding it
        // cannot help. For both backends it can:
        //
        //  - ACP: the CLI may have disowned our session id, or died outright.
        //  - DreamEngine: the provider row (base URL, key, headers) is read
        //    once, when the task is built, and baked into the engine. Keeping
        //    a task that just failed on a bad model means the user can fix the
        //    key in settings, send again in the same conversation, and hit the
        //    identical error from the stale config — forever, because
        //    `get_or_build_task` only rebuilds when the *model id* changes.
        //    Starting a new conversation was the only way out.
        if !matches!(agent_type, AgentType::Acp | AgentType::DreamEngine) || !outcome.terminal.is_error() {
            return AgentHealthAction::Keep;
        }

        let error_code = outcome.terminal.code();
        AgentHealthAction::EvictTask {
            error_code,
            retryable: outcome.terminal.retryable(),
            clear_model_seed: error_code == Some(AgentErrorCode::UserLlmProviderModelNotFound),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stream_relay::RelayTerminal;

    fn error_outcome(code: Option<AgentErrorCode>) -> RelayOutcome {
        RelayOutcome {
            terminal: RelayTerminal::Error {
                code,
                retryable: Some(true),
            },
            ..RelayOutcome::default()
        }
    }

    #[test]
    fn acp_finish_keeps_task() {
        let outcome = RelayOutcome::default();
        assert_eq!(
            AgentHealthPolicy::decide(AgentType::Acp, &outcome, RuntimeLifecycleState::Active),
            AgentHealthAction::Keep
        );
    }

    #[test]
    fn acp_terminal_error_evicts_task() {
        let outcome = error_outcome(Some(AgentErrorCode::UnknownUpstreamError));
        assert!(matches!(
            AgentHealthPolicy::decide(AgentType::Acp, &outcome, RuntimeLifecycleState::Active),
            AgentHealthAction::EvictTask {
                clear_model_seed: false,
                ..
            }
        ));
    }

    /// The bug this policy exists to prevent, for the built-in engine: the
    /// provider row is read once at build time, so a task kept after a bad-key
    /// turn keeps failing with that key even after the user fixes it — and
    /// `get_or_build_task` only rebuilds when the model *id* changes, so the
    /// same model with a corrected key reuses the broken task forever.
    #[test]
    fn dream_engine_terminal_error_evicts_task() {
        let outcome = error_outcome(Some(AgentErrorCode::UnknownUpstreamError));
        assert!(matches!(
            AgentHealthPolicy::decide(AgentType::DreamEngine, &outcome, RuntimeLifecycleState::Active),
            AgentHealthAction::EvictTask { .. }
        ));
    }

    #[test]
    fn dream_engine_finish_keeps_task() {
        let outcome = RelayOutcome::default();
        assert_eq!(
            AgentHealthPolicy::decide(AgentType::DreamEngine, &outcome, RuntimeLifecycleState::Active),
            AgentHealthAction::Keep,
            "a turn that ended normally must not throw the engine away"
        );
    }

    /// Shutting down is not a health problem; killing there races the
    /// teardown that is already running.
    #[test]
    fn dream_engine_error_during_shutdown_keeps_task() {
        let outcome = error_outcome(Some(AgentErrorCode::UnknownUpstreamError));
        assert_eq!(
            AgentHealthPolicy::decide(AgentType::DreamEngine, &outcome, RuntimeLifecycleState::ShuttingDown),
            AgentHealthAction::Keep
        );
    }

    #[test]
    fn acp_model_not_found_requests_model_seed_cleanup() {
        let outcome = error_outcome(Some(AgentErrorCode::UserLlmProviderModelNotFound));
        assert!(matches!(
            AgentHealthPolicy::decide(AgentType::Acp, &outcome, RuntimeLifecycleState::Active),
            AgentHealthAction::EvictTask {
                clear_model_seed: true,
                ..
            }
        ));
    }

    /// Eviction is for backends that hold a task between turns. Antigravity
    /// spawns a process per turn, so there is nothing stale to throw away and
    /// killing would only add work.
    #[test]
    fn per_turn_backend_terminal_error_keeps_task() {
        let outcome = error_outcome(Some(AgentErrorCode::UnknownUpstreamError));
        assert_eq!(
            AgentHealthPolicy::decide(AgentType::Antigravity, &outcome, RuntimeLifecycleState::Active),
            AgentHealthAction::Keep
        );
    }

    #[test]
    fn channel_closed_does_not_evict_by_default() {
        let outcome = RelayOutcome {
            terminal: RelayTerminal::ChannelClosed,
            ..RelayOutcome::default()
        };
        assert_eq!(
            AgentHealthPolicy::decide(AgentType::Acp, &outcome, RuntimeLifecycleState::Active),
            AgentHealthAction::Keep
        );
    }

    #[test]
    fn cancelling_acp_terminal_error_evicts_task() {
        let outcome = error_outcome(Some(AgentErrorCode::UnknownUpstreamError));
        assert!(matches!(
            AgentHealthPolicy::decide(AgentType::Acp, &outcome, RuntimeLifecycleState::Cancelling),
            AgentHealthAction::EvictTask {
                clear_model_seed: false,
                ..
            }
        ));
    }

    #[test]
    fn non_active_lifecycle_keeps_task() {
        let outcome = error_outcome(Some(AgentErrorCode::UserLlmProviderModelNotFound));
        assert_eq!(
            AgentHealthPolicy::decide(AgentType::Acp, &outcome, RuntimeLifecycleState::Deleting),
            AgentHealthAction::Keep
        );
    }
}
