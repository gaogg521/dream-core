use crate::protocol::error::AcpError;

/// The wording of [`AgentError::AgentCliNotInstalled`], which is also what a
/// failed session left in the agent's stored availability.
const CLI_NOT_INSTALLED_PHRASE: &str = "to be installed and available on PATH";

/// Whether a stored failure message came from [`AgentError::AgentCliNotInstalled`].
pub(crate) fn is_cli_not_installed_message(message: &str) -> bool {
    message.contains(CLI_NOT_INSTALLED_PHRASE)
}

/// Crate-owned error model for ai-agent business, runtime, and protocol
/// orchestration code.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum AgentError {
    #[error("Bad request: {0}")]
    BadRequest(String),
    #[error("Unauthorized: {0}")]
    Unauthorized(String),
    #[error("Forbidden: {0}")]
    Forbidden(String),
    #[error("Not found: {0}")]
    NotFound(String),
    #[error("Conflict: {0}")]
    Conflict(String),
    #[error("Bad gateway: {0}")]
    BadGateway(String),
    #[error("Timeout: {0}")]
    Timeout(String),
    #[error("Rate limited")]
    RateLimited,
    #[error("Conversation archived: {0}")]
    ConversationArchived(String),
    #[error("Workspace path is unavailable during execution: {0}")]
    WorkspacePathRuntimeUnavailable(String),
    /// The provider config a conversation was built with no longer exists
    /// (deleted or replaced since). Carries just the provider id so callers
    /// can surface a friendly "model was removed" message instead of the raw
    /// lookup failure. See `factory::dream_engine::build`.
    #[error("Provider '{0}' not found")]
    ProviderNotFound(String),
    /// The agent's own CLI is not installed on this machine (not on PATH).
    ///
    /// Typed rather than a `BadRequest` string so `send_error` can map it to the
    /// existing `UserAgentNotInstalled` code, which already has 13-language copy
    /// and an "open agent settings" resolution. A raw string would reach the user
    /// as untranslated English with no next step — see the `ProviderNotFound`
    /// entry above, added for the same reason.
    ///
    /// Carries (agent display name, binary name) so the message can name both
    /// what the user picked and what they need to install.
    #[error("Agent '{0}' requires `{1}` to be installed and available on PATH")]
    AgentCliNotInstalled(String, String),
    #[error("Internal error: {0}")]
    Internal(String),
    #[error(transparent)]
    Acp(#[from] AcpError),
}

impl AgentError {
    pub fn bad_request(message: impl Into<String>) -> Self {
        Self::BadRequest(message.into())
    }

    pub fn unauthorized(message: impl Into<String>) -> Self {
        Self::Unauthorized(message.into())
    }

    pub fn forbidden(message: impl Into<String>) -> Self {
        Self::Forbidden(message.into())
    }

    pub fn not_found(message: impl Into<String>) -> Self {
        Self::NotFound(message.into())
    }

    pub fn conflict(message: impl Into<String>) -> Self {
        Self::Conflict(message.into())
    }

    pub fn bad_gateway(message: impl Into<String>) -> Self {
        Self::BadGateway(message.into())
    }

    pub fn timeout(message: impl Into<String>) -> Self {
        Self::Timeout(message.into())
    }

    pub fn conversation_archived(message: impl Into<String>) -> Self {
        Self::ConversationArchived(message.into())
    }

    pub fn workspace_path_runtime_unavailable(path: impl Into<String>) -> Self {
        Self::WorkspacePathRuntimeUnavailable(path.into())
    }

    pub fn provider_not_found(provider_id: impl Into<String>) -> Self {
        Self::ProviderNotFound(provider_id.into())
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Self::Internal(message.into())
    }

    pub(crate) fn public_message(&self) -> String {
        match self {
            Self::BadRequest(message)
            | Self::Unauthorized(message)
            | Self::Forbidden(message)
            | Self::NotFound(message)
            | Self::Conflict(message)
            | Self::BadGateway(message)
            | Self::Timeout(message)
            | Self::ConversationArchived(message)
            | Self::WorkspacePathRuntimeUnavailable(message)
            | Self::Internal(message) => message.clone(),
            Self::RateLimited => "Rate limited".to_owned(),
            Self::ProviderNotFound(provider_id) => provider_not_found_message(provider_id),
            Self::AgentCliNotInstalled(..) => self.to_string(),
            Self::Acp(err) => err.to_string(),
        }
    }
}

/// User-facing sentence for a provider lookup that came back empty.
///
/// A blank id is a different fault from a missing one and needs a different
/// sentence: nothing was ever bound, so there is no "it was removed" to report
/// and no id worth quoting. Rendering it through the same template produced
/// `Provider '' not found`, which names neither the problem nor a next step.
pub(crate) fn provider_not_found_message(provider_id: &str) -> String {
    if provider_id.trim().is_empty() {
        "This conversation has no model provider selected. Pick a model for it in settings.".to_owned()
    } else {
        format!("Provider '{provider_id}' not found")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_not_found_public_message_includes_the_id_in_a_full_sentence() {
        let err = AgentError::provider_not_found("ff9e8905");
        assert_eq!(err.public_message(), "Provider 'ff9e8905' not found");
    }

    #[test]
    fn a_blank_provider_id_reports_an_unset_binding_rather_than_quoting_nothing() {
        // A conversation whose stored binding is `""` used to fail
        // `/runtime/ensure` with `Provider '' not found`, which reads as a
        // product fault and offers the user nothing to act on.
        for blank in ["", "   "] {
            let message = AgentError::provider_not_found(blank).public_message();
            assert!(
                message.contains("no model provider selected"),
                "expected an unset-binding message, got: {message}"
            );
            assert!(!message.contains("''"), "must not quote an empty id: {message}");
        }
    }
}
