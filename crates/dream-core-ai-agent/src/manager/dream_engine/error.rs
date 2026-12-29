use dream_core_api_types::{
    AgentErrorCode, AgentErrorOwnership, AgentErrorResolution, AgentErrorResolutionKind, AgentErrorResolutionTarget,
};
use dream_engine_agent::error::AgentError as DreamEngineAgentError;
use dream_engine_providers::ProviderError;

use crate::protocol::send_error::{AgentSendError, looks_like_spent_allowance};

pub(super) fn engine_error_to_send_error(error: &DreamEngineAgentError) -> AgentSendError {
    // "DreamEngine" is the internal engine crate name, not a brand the user has
    // ever seen — this `detail` string is shown verbatim in the error card's
    // technical-details panel, so it must use the product's own public name
    // for this backend (matches what `employeeDisplay` and the ACP model
    // selector call it elsewhere in the desktop UI).
    let detail = format!("1ONE CLI agent error: {error}");
    match error {
        DreamEngineAgentError::Provider(provider_error) => {
            dream_engine_provider_error_to_send_error(provider_error, detail)
        }
        DreamEngineAgentError::ToolCallMalformed { .. } => provider_send_error(
            "The model provider repeatedly returned malformed tool calls",
            AgentErrorCode::UserLlmProviderInvalidRequest,
            detail,
            false,
            AgentErrorResolutionKind::ChangeModel,
            Some(AgentErrorResolutionTarget::ProviderSettings),
        ),
        DreamEngineAgentError::ToolCallFailures { .. } => tool_call_failure_send_error(detail),
        DreamEngineAgentError::ContextTooLong { .. } => provider_send_error(
            "The request is too large for the configured model context window",
            AgentErrorCode::UserLlmProviderContextTooLarge,
            detail,
            false,
            AgentErrorResolutionKind::ReduceContext,
            None,
        ),
        DreamEngineAgentError::ApiError(_) => unknown_upstream_send_error(detail),
        DreamEngineAgentError::UserAborted => unknown_upstream_send_error(detail),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct DreamEngineRuntimeErrorSummary {
    pub(super) kind: &'static str,
    pub(super) provider_error_class: Option<&'static str>,
    pub(super) http_status: Option<u16>,
    pub(super) failure_count: Option<usize>,
    pub(super) failure_limit: Option<usize>,
}

impl DreamEngineRuntimeErrorSummary {
    fn new(kind: &'static str, provider_error_class: Option<&'static str>) -> Self {
        Self {
            kind,
            provider_error_class,
            http_status: None,
            failure_count: None,
            failure_limit: None,
        }
    }
}

pub(super) fn engine_runtime_error_summary(error: &DreamEngineAgentError) -> DreamEngineRuntimeErrorSummary {
    match error {
        DreamEngineAgentError::Provider(ProviderError::Api { status, .. }) => DreamEngineRuntimeErrorSummary {
            http_status: Some(*status),
            ..DreamEngineRuntimeErrorSummary::new("provider", Some("http_status"))
        },
        DreamEngineAgentError::Provider(ProviderError::Http(error)) if error.is_timeout() => {
            DreamEngineRuntimeErrorSummary::new("provider", Some("timeout"))
        }
        DreamEngineAgentError::Provider(ProviderError::Connection(_) | ProviderError::Http(_)) => {
            DreamEngineRuntimeErrorSummary::new("provider", Some("network"))
        }
        DreamEngineAgentError::Provider(ProviderError::RateLimited { .. }) => DreamEngineRuntimeErrorSummary {
            http_status: Some(429),
            ..DreamEngineRuntimeErrorSummary::new("provider", Some("rate_limited"))
        },
        DreamEngineAgentError::Provider(ProviderError::PromptTooLong(_)) => {
            DreamEngineRuntimeErrorSummary::new("provider", Some("context_too_large"))
        }
        DreamEngineAgentError::Provider(ProviderError::Parse(_)) => {
            DreamEngineRuntimeErrorSummary::new("provider", Some("parse"))
        }
        DreamEngineAgentError::ToolCallFailures { count, limit } => DreamEngineRuntimeErrorSummary {
            kind: "tool_call_failures",
            provider_error_class: None,
            http_status: None,
            failure_count: Some(*count),
            failure_limit: Some(*limit),
        },
        DreamEngineAgentError::ToolCallMalformed { count, limit } => DreamEngineRuntimeErrorSummary {
            kind: "tool_call_malformed",
            provider_error_class: None,
            http_status: None,
            failure_count: Some(*count),
            failure_limit: Some(*limit),
        },
        DreamEngineAgentError::ContextTooLong { .. } => {
            DreamEngineRuntimeErrorSummary::new("context_too_large", Some("context_too_large"))
        }
        DreamEngineAgentError::ApiError(_) => DreamEngineRuntimeErrorSummary::new("api_error", None),
        DreamEngineAgentError::UserAborted => DreamEngineRuntimeErrorSummary::new("user_aborted", None),
    }
}

fn dream_engine_provider_error_to_send_error(error: &ProviderError, detail: String) -> AgentSendError {
    match error {
        ProviderError::Api { status, .. } => dream_engine_provider_status_to_send_error(*status, detail),
        ProviderError::RateLimited { body, .. } => {
            dream_engine_provider_status_to_send_error(429, append_provider_body(detail, body.as_deref()))
        }
        ProviderError::PromptTooLong(_) => provider_send_error(
            "The request is too large for the configured model context window",
            AgentErrorCode::UserLlmProviderContextTooLarge,
            detail,
            false,
            AgentErrorResolutionKind::ReduceContext,
            None,
        ),
        // A request that timed out is not the same failure as one that never
        // reached the host, and the two need opposite answers. "Could not be
        // reached" plus `provider_settings` tells the user their base_url is
        // wrong; when the provider is in fact reachable and merely slow or
        // stalled mid-stream, that sends them to edit a setting that was
        // correct all along while the real condition — a request the transport
        // gave up on after its read timeout — goes unnamed.
        ProviderError::Http(error) if error.is_timeout() => provider_send_error(
            "The model provider did not respond in time",
            AgentErrorCode::UserLlmProviderTimeout,
            detail,
            true,
            AgentErrorResolutionKind::Retry,
            None,
        ),
        ProviderError::Connection(_) | ProviderError::Http(_) => provider_send_error(
            "The model provider could not be reached",
            AgentErrorCode::UserLlmProviderNetworkError,
            detail,
            true,
            AgentErrorResolutionKind::CheckProviderBaseUrl,
            Some(AgentErrorResolutionTarget::ProviderSettings),
        ),
        ProviderError::Parse(_) => provider_send_error(
            "The model provider returned a server error",
            AgentErrorCode::UserLlmProviderGatewayError,
            detail,
            true,
            AgentErrorResolutionKind::Retry,
            None,
        ),
    }
}

fn dream_engine_provider_status_to_send_error(status: u16, detail: String) -> AgentSendError {
    // Status alone cannot tell "your key is not allowed to do this" from "your
    // key's allowance is spent" — OpenRouter reports both as 403, the trial
    // broker's mode-B proxy reports the latter as a structured 402 — and the
    // two send the user somewhere completely different. Check the wording (and
    // the broker's `quota_exhausted` code) first, for any status, so 402 / 403
    // / 429 for the same condition all land in the same place.
    // Some gateways append an encoded copy of the user's request to the error.
    // Never classify or persist that payload as part of the diagnostic.
    let mut detail = detail;
    if let Some(start) = detail.find("req_body=") {
        detail.truncate(start);
    }
    let lower = detail.to_ascii_lowercase();
    // An upstream retirement can be wrapped in a gateway 502.
    if lower.contains("unavailablemodel") || lower.contains("model has been deprecated and is no longer available") {
        return provider_send_error(
            "The selected model is no longer available",
            AgentErrorCode::UserLlmProviderModelNotFound,
            detail,
            false,
            AgentErrorResolutionKind::ChangeModel,
            Some(AgentErrorResolutionTarget::ProviderSettings),
        );
    }
    if looks_like_spent_allowance(&lower) || lower.contains("insufficient_quota") {
        return provider_send_error(
            "The model key's spending allowance is used up",
            AgentErrorCode::UserLlmProviderQuotaExhausted,
            detail,
            false,
            AgentErrorResolutionKind::CheckProviderBilling,
            Some(AgentErrorResolutionTarget::ProviderSettings),
        );
    }
    // Gateways use both 400 and 404 for missing models. A generic 404
    // remains an endpoint problem. Never override auth or billing failures.
    if matches!(status, 400 | 404 | 422)
        && [
            "model_not_found",
            "model not found",
            "model does not exist",
            "unknown model",
        ]
        .iter()
        .any(|marker| lower.contains(marker))
    {
        return provider_send_error(
            "The configured model was not found by the provider",
            AgentErrorCode::UserLlmProviderModelNotFound,
            detail,
            false,
            AgentErrorResolutionKind::ChangeModel,
            Some(AgentErrorResolutionTarget::ProviderSettings),
        );
    }
    match status {
        400 => provider_send_error(
            "The model provider rejected the request",
            AgentErrorCode::UserLlmProviderInvalidRequest,
            detail,
            false,
            AgentErrorResolutionKind::SendFeedback,
            Some(AgentErrorResolutionTarget::Feedback),
        ),
        401 => provider_send_error(
            "The model provider rejected the request",
            AgentErrorCode::UserLlmProviderAuthFailed,
            detail,
            false,
            AgentErrorResolutionKind::CheckProviderCredentials,
            Some(AgentErrorResolutionTarget::ProviderSettings),
        ),
        402 => provider_send_error(
            "The model provider account requires billing attention",
            AgentErrorCode::UserLlmProviderBillingRequired,
            detail,
            false,
            AgentErrorResolutionKind::CheckProviderBilling,
            Some(AgentErrorResolutionTarget::ProviderSettings),
        ),
        403 => provider_send_error(
            "The model provider denied access to the request",
            AgentErrorCode::UserLlmProviderPermissionDenied,
            detail,
            false,
            AgentErrorResolutionKind::CheckProviderCredentials,
            Some(AgentErrorResolutionTarget::ProviderSettings),
        ),
        404 => provider_send_error(
            "The model provider endpoint was not found",
            AgentErrorCode::UserLlmProviderEndpointNotFound,
            detail,
            false,
            AgentErrorResolutionKind::CheckProviderBaseUrl,
            Some(AgentErrorResolutionTarget::ProviderSettings),
        ),
        408 | 504 => provider_send_error(
            "The model provider did not respond in time",
            AgentErrorCode::UserLlmProviderTimeout,
            detail,
            true,
            AgentErrorResolutionKind::Retry,
            None,
        ),
        429 => provider_send_error(
            "The model provider rate limited the request",
            AgentErrorCode::UserLlmProviderRateLimited,
            detail,
            true,
            AgentErrorResolutionKind::Retry,
            None,
        ),
        500..=599 => provider_send_error(
            "The model provider returned a server error",
            AgentErrorCode::UserLlmProviderGatewayError,
            detail,
            true,
            AgentErrorResolutionKind::Retry,
            None,
        ),
        _ => provider_send_error(
            "The model provider returned an error",
            AgentErrorCode::UserLlmProviderGatewayError,
            detail,
            true,
            AgentErrorResolutionKind::Retry,
            None,
        ),
    }
}

fn provider_send_error(
    message: &'static str,
    code: AgentErrorCode,
    detail: String,
    retryable: bool,
    resolution_kind: AgentErrorResolutionKind,
    resolution_target: Option<AgentErrorResolutionTarget>,
) -> AgentSendError {
    AgentSendError::new(
        message,
        code,
        AgentErrorOwnership::UserLlmProvider,
        Some(detail),
        retryable,
        false,
        Some(AgentErrorResolution::new(resolution_kind, resolution_target)),
    )
}

fn unknown_upstream_send_error(detail: String) -> AgentSendError {
    AgentSendError::new(
        "The upstream Agent failed while handling the request",
        AgentErrorCode::UnknownUpstreamError,
        AgentErrorOwnership::UnknownUpstream,
        Some(detail),
        true,
        true,
        Some(AgentErrorResolution::new(
            AgentErrorResolutionKind::SendFeedback,
            Some(AgentErrorResolutionTarget::Feedback),
        )),
    )
}

/// Append the raw upstream response body (if any) to the detail string so
/// the UI's technical-details drawer surfaces provider-specific hints such
/// as `insufficient_quota`, `payment_required`, or per-endpoint rate-limit
/// notes. The body is passed through the existing `sanitize_error_detail`
/// pipeline downstream (redaction + truncation), so no extra scrubbing is
/// needed here.
fn append_provider_body(detail: String, body: Option<&str>) -> String {
    match body.map(str::trim).filter(|b| !b.is_empty()) {
        Some(body) => format!("{detail}\nProvider response: {body}"),
        None => detail,
    }
}

fn tool_call_failure_send_error(detail: String) -> AgentSendError {
    // Deliberately NOT UnknownUpstreamError: this is the local agent engine's
    // consecutive-tool-failure breaker, a known local condition. Labelling it
    // "unknown upstream" hides the actual failure from the user.
    AgentSendError::new(
        "The agent stopped after repeated failing tool calls",
        AgentErrorCode::UserAgentToolCallLoop,
        AgentErrorOwnership::UserAgent,
        Some(detail),
        true,
        true,
        Some(AgentErrorResolution::new(AgentErrorResolutionKind::Retry, None)),
    )
}

#[cfg(test)]
#[path = "error_test.rs"]
mod error_test;
