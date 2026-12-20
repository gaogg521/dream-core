//! Sign-in check for the built-in Claude Code and Codex rows.
//!
//! The health check used to prove only that the CLI starts (`--version`). A
//! machine with no account and no bridge model therefore reported "connected"
//! and then failed on the first message. This module asks the CLI whether it can
//! start a session. An enabled bridge model counts as signed in, because the
//! session runs through the bridge instead of the account.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use dream_core_api_types::{AgentMetadata, AgentSource};
use dream_core_db::{IClaudeBridgeConfigRepository, ICodexBridgeConfigRepository};
use dream_core_runtime::Builder;

use crate::cli_probe;

/// Budget for one sign-in query. A slow or hung query yields `Unknown`, which
/// never marks the agent offline.
const SIGN_IN_CHECK_TIMEOUT: Duration = Duration::from_secs(10);

/// Stored as the offline reason when the account is missing.
pub(crate) const NOT_SIGNED_IN_MESSAGE: &str =
    "Not signed in: sign in to the CLI, or enable a bridge model in the agent's bridge settings.";

/// Bridge config readers consulted before the account is judged.
#[derive(Clone)]
pub struct BridgeConfigRepos {
    pub codex: Arc<dyn ICodexBridgeConfigRepository>,
    pub claude: Arc<dyn IClaudeBridgeConfigRepository>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SignInVerdict {
    SignedIn,
    NotSignedIn,
    /// No definite answer. Never blocks the agent.
    Unknown,
}

/// `Some(message)` only when the built-in agent is certain it cannot start a session.
pub(crate) async fn not_signed_in_reason(meta: &AgentMetadata, bridges: Option<&BridgeConfigRepos>) -> Option<String> {
    if meta.agent_source != AgentSource::Builtin || meta.has_command_override {
        return None;
    }
    let backend = meta.backend.as_deref()?;
    if !matches!(backend, "claude" | "codex") || bridge_active(bridges, backend).await {
        return None;
    }
    let path = cli_probe::probe_path(meta)?;
    let verdict = match backend {
        "claude" => query_claude_sign_in(&path).await,
        _ => query_codex_sign_in(&path).await,
    };
    (verdict == SignInVerdict::NotSignedIn).then(|| NOT_SIGNED_IN_MESSAGE.to_owned())
}

/// A bridge is active when it is enabled and names a provider and model, the
/// same condition the session launch uses to inject it.
pub(super) async fn bridge_active(bridges: Option<&BridgeConfigRepos>, backend: &str) -> bool {
    let Some(repos) = bridges else {
        return false;
    };
    match backend {
        "codex" => repos
            .codex
            .get()
            .await
            .ok()
            .flatten()
            .is_some_and(|config| config.enabled && config.provider_id.is_some() && config.model.is_some()),
        "claude" => repos
            .claude
            .get()
            .await
            .ok()
            .flatten()
            .is_some_and(|config| config.enabled && config.provider_id.is_some() && config.model.is_some()),
        _ => false,
    }
}

async fn query_claude_sign_in(path: &Path) -> SignInVerdict {
    match run_capture(path, &["auth", "status"]).await {
        // `claude auth status` exits 1 when signed out but still prints the JSON,
        // so the exit code is not consulted.
        Some(captured) => claude_verdict(&captured.stdout),
        None => SignInVerdict::Unknown,
    }
}

async fn query_codex_sign_in(path: &Path) -> SignInVerdict {
    match run_capture(path, &["login", "status"]).await {
        Some(captured) => codex_verdict(captured.success, &captured.output),
        None => SignInVerdict::Unknown,
    }
}

/// Reads `loggedIn` from `claude auth status --json`-style output. Covers both
/// OAuth and an `ANTHROPIC_API_KEY` in the environment.
pub(crate) fn claude_verdict(stdout: &str) -> SignInVerdict {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(stdout) else {
        return SignInVerdict::Unknown;
    };
    match value.get("loggedIn").and_then(serde_json::Value::as_bool) {
        Some(true) => SignInVerdict::SignedIn,
        Some(false) => SignInVerdict::NotSignedIn,
        None => SignInVerdict::Unknown,
    }
}

/// `codex login status` exits 0 when signed in and 1 with "Not logged in" when not.
pub(crate) fn codex_verdict(success: bool, output: &str) -> SignInVerdict {
    if success {
        SignInVerdict::SignedIn
    } else if output.contains("Not logged in") {
        SignInVerdict::NotSignedIn
    } else {
        SignInVerdict::Unknown
    }
}

struct Captured {
    success: bool,
    stdout: String,
    /// stdout followed by stderr.
    output: String,
}

async fn run_capture(path: &Path, args: &[&str]) -> Option<Captured> {
    let mut command = Builder::clean_cli(path);
    for arg in args {
        command.arg(arg);
    }
    let output = tokio::time::timeout(SIGN_IN_CHECK_TIMEOUT, command.output())
        .await
        .ok()?
        .ok()?;
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr);
    Some(Captured {
        success: output.status.success(),
        output: format!("{stdout}{stderr}"),
        stdout,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claude_signed_in_from_oauth_or_api_key() {
        let json = r#"{"loggedIn": true, "authMethod": "api_key", "apiKeySource": "ANTHROPIC_API_KEY"}"#;
        assert_eq!(claude_verdict(json), SignInVerdict::SignedIn);
    }

    #[test]
    fn claude_signed_out_is_not_signed_in() {
        let json = r#"{"loggedIn": false, "authMethod": "none", "apiProvider": "firstParty"}"#;
        assert_eq!(claude_verdict(json), SignInVerdict::NotSignedIn);
    }

    #[test]
    fn claude_unparseable_output_is_unknown() {
        assert_eq!(claude_verdict("command not found"), SignInVerdict::Unknown);
        assert_eq!(claude_verdict(r#"{"authMethod": "none"}"#), SignInVerdict::Unknown);
    }

    #[test]
    fn codex_success_is_signed_in() {
        assert_eq!(codex_verdict(true, "Logged in using ChatGPT"), SignInVerdict::SignedIn);
    }

    #[test]
    fn codex_not_logged_in_is_not_signed_in() {
        assert_eq!(codex_verdict(false, "Not logged in\n"), SignInVerdict::NotSignedIn);
    }

    #[test]
    fn codex_other_failure_is_unknown() {
        assert_eq!(codex_verdict(false, "permission denied"), SignInVerdict::Unknown);
    }
}
