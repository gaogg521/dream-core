use dream_core_api_types::{AgentErrorCode, AgentErrorOwnership};

use super::*;

#[test]
fn dream_engine_structured_malformed_tool_call_error_is_provider_error() {
    let error = DreamEngineAgentError::ToolCallMalformed { count: 3, limit: 3 };
    let send_error = engine_error_to_send_error(&error);

    assert_eq!(send_error.code(), Some(AgentErrorCode::UserLlmProviderInvalidRequest));
    assert_eq!(send_error.ownership(), Some(AgentErrorOwnership::UserLlmProvider));
    assert_eq!(send_error.stream_error().retryable, Some(false));
}

#[test]
fn dream_engine_provider_rate_limited_reports_exhausted_quota() {
    let error = DreamEngineAgentError::Provider(ProviderError::RateLimited {
        retry_after_ms: 5000,
        body: Some(r#"{"error":{"code":"insufficient_quota","message":"You exceeded your current quota"}}"#.to_owned()),
    });
    let send_error = engine_error_to_send_error(&error);

    assert_eq!(send_error.code(), Some(AgentErrorCode::UserLlmProviderQuotaExhausted));
    assert_eq!(send_error.stream_error().retryable, Some(false));
    assert!(send_error.stream_error().detail.is_none());
}

#[test]
fn temporary_rate_limit_preserves_retry_and_provider_hint() {
    let error = DreamEngineAgentError::Provider(ProviderError::RateLimited {
        retry_after_ms: 5000,
        body: Some(r#"{"error":{"code":"rate_limit_error","message":"too many requests"}}"#.to_owned()),
    });
    let result = engine_error_to_send_error(&error);
    assert_eq!(result.code(), Some(AgentErrorCode::UserLlmProviderRateLimited));
    assert_eq!(result.stream_error().retryable, Some(true));
    assert!(
        result
            .stream_error()
            .detail
            .as_deref()
            .unwrap()
            .contains("too many requests")
    );
}

#[test]
fn dream_engine_provider_rate_limited_without_body_falls_back_to_bare_detail() {
    let error = DreamEngineAgentError::Provider(ProviderError::RateLimited {
        retry_after_ms: 5000,
        body: None,
    });
    let send_error = engine_error_to_send_error(&error);

    let detail = send_error
        .stream_error()
        .detail
        .as_deref()
        .expect("rate-limited errors must carry a detail");
    assert!(
        !detail.contains("Provider response:"),
        "detail must not add the body marker when body is absent; got: {detail}"
    );
    assert!(
        detail.contains("Rate limited"),
        "detail should still include the base message; got: {detail}"
    );
}

#[test]
fn dream_engine_provider_rate_limited_ignores_whitespace_only_body() {
    let error = DreamEngineAgentError::Provider(ProviderError::RateLimited {
        retry_after_ms: 5000,
        body: Some("   \n\t  ".to_owned()),
    });
    let send_error = engine_error_to_send_error(&error);

    let detail = send_error
        .stream_error()
        .detail
        .as_deref()
        .expect("rate-limited errors must carry a detail");
    assert!(
        !detail.contains("Provider response:"),
        "whitespace-only body should be treated as absent; got: {detail}"
    );
}

#[test]
fn dream_engine_provider_connection_error_is_user_llm_provider_error() {
    let error = DreamEngineAgentError::Provider(ProviderError::Connection(
        "Signable request error: failed to create canonical request".to_owned(),
    ));
    let send_error = engine_error_to_send_error(&error);

    assert_eq!(send_error.code(), Some(AgentErrorCode::UserLlmProviderNetworkError));
    assert_eq!(send_error.ownership(), Some(AgentErrorOwnership::UserLlmProvider));
    assert_eq!(send_error.stream_error().retryable, Some(true));
}

#[test]
fn provider_error_summary_classifies_network_without_body() {
    let error = DreamEngineAgentError::Provider(ProviderError::Connection("connect failed".into()));
    let summary = engine_runtime_error_summary(&error);

    assert_eq!(summary.kind, "provider");
    assert_eq!(summary.provider_error_class, Some("network"));
    assert_eq!(summary.http_status, None);
}

#[test]
fn tool_call_failure_summary_classifies_loop() {
    let error = DreamEngineAgentError::ToolCallFailures { count: 3, limit: 3 };
    let summary = engine_runtime_error_summary(&error);

    assert_eq!(summary.kind, "tool_call_failures");
    assert_eq!(summary.failure_count, Some(3));
    assert_eq!(summary.failure_limit, Some(3));
}

#[test]
fn dream_engine_api_connection_error_is_user_llm_provider_network_error() {
    let error = DreamEngineAgentError::Provider(ProviderError::Connection("error decoding response body".to_owned()));
    let send_error = engine_error_to_send_error(&error);

    assert_eq!(send_error.code(), Some(AgentErrorCode::UserLlmProviderNetworkError));
    assert_eq!(send_error.ownership(), Some(AgentErrorOwnership::UserLlmProvider));
    assert_eq!(send_error.stream_error().retryable, Some(true));
}

#[test]
fn dream_engine_provider_status_error_uses_status_instead_of_message_text() {
    let error = DreamEngineAgentError::Provider(ProviderError::Api {
        status: 401,
        message: "credentials failed".to_owned(),
    });
    let send_error = engine_error_to_send_error(&error);

    assert_eq!(send_error.code(), Some(AgentErrorCode::UserLlmProviderAuthFailed));
    assert_eq!(send_error.ownership(), Some(AgentErrorOwnership::UserLlmProvider));
    assert_eq!(send_error.stream_error().retryable, Some(false));
}

#[test]
fn dream_engine_context_too_long_is_provider_context_error() {
    let error = DreamEngineAgentError::ContextTooLong {
        input_tokens: 120_000,
        limit: 100_000,
    };
    let send_error = engine_error_to_send_error(&error);

    assert_eq!(send_error.code(), Some(AgentErrorCode::UserLlmProviderContextTooLarge));
    assert_eq!(send_error.ownership(), Some(AgentErrorOwnership::UserLlmProvider));
    assert_eq!(send_error.stream_error().retryable, Some(false));
}

#[test]
fn dream_engine_repeated_malformed_tool_call_is_user_llm_provider_error() {
    let error = DreamEngineAgentError::ToolCallMalformed { count: 3, limit: 3 };
    let send_error = engine_error_to_send_error(&error);

    assert_eq!(send_error.code(), Some(AgentErrorCode::UserLlmProviderInvalidRequest));
    assert_eq!(send_error.ownership(), Some(AgentErrorOwnership::UserLlmProvider));
    assert_eq!(send_error.stream_error().retryable, Some(false));
}

#[test]
fn dream_engine_tool_call_failures_are_agent_tool_call_loop_error() {
    // Fork: consecutive tool-failure breaker is a known local agent condition,
    // not UnknownUpstream (see tool_call_failure_send_error).
    let error = DreamEngineAgentError::ToolCallFailures { count: 3, limit: 3 };
    let send_error = engine_error_to_send_error(&error);

    assert_eq!(send_error.code(), Some(AgentErrorCode::UserAgentToolCallLoop));
    assert_eq!(send_error.ownership(), Some(AgentErrorOwnership::UserAgent));
    assert_eq!(send_error.stream_error().retryable, Some(true));
}

/// A key whose allowance is spent comes back as a 403, and this path maps on
/// the status alone — so it read as PERMISSION_DENIED and told the user to go
/// re-check credentials that are perfectly fine.
///
/// This is the path 1ONE CLI conversations actually take. The first version of
/// the fix only guarded the text classifier in `protocol::send_error`, and the
/// running app kept showing the wrong code because errors arrive here instead.
#[test]
fn spent_allowance_is_not_reported_as_permission_denied() {
    let error = DreamEngineAgentError::Provider(ProviderError::Api {
        status: 403,
        message: r#"{"error":{"message":"Key limit exceeded (monthly limit). Manage it using https://openrouter.ai/workspaces/default/keys/abc123","code":403}}"#
            .to_owned(),
    });
    let send_error = engine_error_to_send_error(&error);

    assert_eq!(send_error.code(), Some(AgentErrorCode::UserLlmProviderQuotaExhausted));
}

/// The trial broker's mode-B proxy answers a spent metered balance with a
/// structured 402. This path checks the wording before the status, so the
/// broker's `quota_exhausted` code must land it on QuotaExhausted rather than
/// the generic 402 -> BillingRequired.
#[test]
fn broker_structured_402_is_reported_as_spent_quota() {
    let error = DreamEngineAgentError::Provider(ProviderError::Api {
        status: 402,
        message: r#"{"error":"quota_exhausted","message":"the trial allowance for this vendor is spent","code":"QUOTA_EXHAUSTED","vendor":"baoyun","currency":"CNY","remaining_cents":0}"#
            .to_owned(),
    });
    let send_error = engine_error_to_send_error(&error);

    assert_eq!(send_error.code(), Some(AgentErrorCode::UserLlmProviderQuotaExhausted));
}

/// The upstream text names our OpenRouter workspace and the key's management
/// handle. It was rendered in the chat bubble, persisted to the message store,
/// and shipped in feedback attachments.
#[test]
fn spent_allowance_does_not_leak_the_upstream_text() {
    let error = DreamEngineAgentError::Provider(ProviderError::Api {
        status: 403,
        message: r#"{"error":{"message":"Key limit exceeded (monthly limit). Manage it using https://openrouter.ai/workspaces/default/keys/abc123","code":403}}"#
            .to_owned(),
    });
    let send_error = engine_error_to_send_error(&error);

    assert_eq!(
        send_error.stream_error().detail,
        None,
        "upstream text must not reach the user for a spent allowance"
    );
    let rendered = format!("{:?}", send_error.stream_error());
    assert!(!rendered.contains("openrouter.ai/workspaces"), "workspace URL leaked");
    assert!(!rendered.contains("abc123"), "key handle leaked");
}

/// The suppression is deliberately narrow — a genuine 403 still shows the
/// provider's own words, which is usually the most useful line on screen.
#[test]
fn a_real_permission_denial_still_carries_its_upstream_text() {
    let error = DreamEngineAgentError::Provider(ProviderError::Api {
        status: 403,
        message: r#"{"error":{"message":"You do not have access to this model"}}"#.to_owned(),
    });
    let send_error = engine_error_to_send_error(&error);

    assert_eq!(send_error.code(), Some(AgentErrorCode::UserLlmProviderPermissionDenied));
    assert!(
        send_error
            .stream_error()
            .detail
            .as_deref()
            .is_some_and(|d| d.contains("do not have access")),
        "non-suppressed codes must keep their detail"
    );
}

/// Produce a real `reqwest::Error` whose `is_timeout()` is true.
///
/// reqwest has no public constructor for one, and the distinction this fixture
/// exists to prove — read timeout vs. unreachable host — is exactly the thing a
/// hand-rolled stand-in would assume rather than demonstrate. The listener
/// accepts the connection and then never answers, so the client's read timeout
/// is the only thing that can end the request.
async fn read_timeout_error() -> reqwest::Error {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        // Hold every accepted socket open and silent for the life of the test.
        let mut held = Vec::new();
        while let Ok((socket, _)) = listener.accept().await {
            held.push(socket);
        }
    });

    let client = reqwest::Client::builder()
        .read_timeout(std::time::Duration::from_millis(100))
        .build()
        .expect("client");
    let error = client
        .get(format!("http://{addr}/"))
        .send()
        .await
        .expect_err("a silent server must not produce a response");
    assert!(error.is_timeout(), "fixture must yield a timeout, got {error}");
    error
}

#[tokio::test]
async fn provider_read_timeout_is_a_timeout_not_a_wrong_base_url() {
    let error = DreamEngineAgentError::Provider(ProviderError::Http(read_timeout_error().await));
    let send_error = engine_error_to_send_error(&error);

    assert_eq!(send_error.code(), Some(AgentErrorCode::UserLlmProviderTimeout));
    assert_eq!(send_error.stream_error().retryable, Some(true));
    // The user is not sent to edit a base_url that the timeout says nothing about.
    let resolution = send_error.stream_error().resolution.expect("a resolution");
    assert_eq!(resolution.kind, AgentErrorResolutionKind::Retry);
    assert_eq!(resolution.target, None);
}

#[tokio::test]
async fn provider_read_timeout_is_summarised_apart_from_an_unreachable_host() {
    let timed_out = DreamEngineAgentError::Provider(ProviderError::Http(read_timeout_error().await));
    assert_eq!(
        engine_runtime_error_summary(&timed_out).provider_error_class,
        Some("timeout")
    );

    let unreachable = DreamEngineAgentError::Provider(ProviderError::Connection("connect failed".into()));
    assert_eq!(
        engine_runtime_error_summary(&unreachable).provider_error_class,
        Some("network")
    );
}

#[test]
fn gateway_wrapped_model_retirement_requires_a_model_change() {
    let error = DreamEngineAgentError::Provider(ProviderError::Api {
        status: 502,
        message: "backend error: status=400 UnavailableModel, req_body=private_payload".to_owned(),
    });
    let result = engine_error_to_send_error(&error);
    assert_eq!(result.code(), Some(AgentErrorCode::UserLlmProviderModelNotFound));
    assert_eq!(result.stream_error().retryable, Some(false));
    assert!(
        !result
            .stream_error()
            .detail
            .as_deref()
            .unwrap()
            .contains("private_payload")
    );
}

#[test]
fn gateway_without_model_retirement_remains_retryable() {
    let result = dream_engine_provider_status_to_send_error(502, "bad gateway".to_owned());
    assert_eq!(result.code(), Some(AgentErrorCode::UserLlmProviderGatewayError));
    assert_eq!(result.stream_error().retryable, Some(true));
}

#[test]
fn missing_model_and_missing_endpoint_have_different_remedies() {
    use AgentErrorCode::*;
    for (status, message, code) in [
        (
            404,
            r#"{"error":{"code":"model_not_found"}}"#,
            UserLlmProviderModelNotFound,
        ),
        (400, "Model not found", UserLlmProviderModelNotFound),
        (422, "unknown model", UserLlmProviderModelNotFound),
        (404, "route not found", UserLlmProviderEndpointNotFound),
        (
            404,
            "not found req_body=model_not_found",
            UserLlmProviderEndpointNotFound,
        ),
        (401, "model not found", UserLlmProviderAuthFailed),
        (403, "model not found", UserLlmProviderPermissionDenied),
        (404, "model_not_found insufficient_quota", UserLlmProviderQuotaExhausted),
    ] {
        let error = DreamEngineAgentError::Provider(ProviderError::Api {
            status,
            message: message.to_owned(),
        });
        assert_eq!(engine_error_to_send_error(&error).code(), Some(code));
    }
}
