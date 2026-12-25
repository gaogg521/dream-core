#![allow(clippy::disallowed_types)]

use axum::Router;
use axum::extract::rejection::JsonRejection;
use axum::extract::{Extension, Json, Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{delete, get, post};

use dream_core_api_types::{
    ApiResponse, ClientPreferencesResponse, CreateProviderRequest, DetectProtocolRequest, EnsureNodeRuntimeRequest,
    EnsureNodeRuntimeResponse, FeedbackDiagnosticsQuery, FeedbackDiagnosticsResponse, FetchModelsAnonymousRequest,
    FetchModelsRequest, FetchModelsResponse, MeteredAccessResponse, MeteredClaimRequest, MeteredCreateOrderRequest,
    MeteredOrderResponse, MeteredQuotaQuery, MeteredQuotaStatusResponse, ModelPlatformsResponse,
    ProtocolDetectionResponse, ProviderResponse, SystemInfoResponse, SystemSettingsResponse, TopupOrderCreateRequest,
    TopupOrderQuery, TopupOrderResponse, TrialKeyClaimRequest, TrialKeyResponse, TrialQuotaQuery,
    TrialQuotaStatusResponse, UpdateCheckRequest, UpdateCheckResult, UpdateClientPreferencesRequest,
    UpdateProviderRequest, UpdateSettingsRequest,
};
use dream_core_auth::{CurrentUser, is_webui_proxied};
use dream_core_common::ApiError;

use crate::client_pref::ClientPrefService;
use crate::diagnostics::FeedbackDiagnosticsService;
use crate::error::SystemError;
use crate::metered_access::MeteredAccessService;
use crate::model_fetcher::ModelFetchService;
use crate::protocol::ProtocolDetectionService;
use crate::provider::ProviderService;
use crate::runtime_prepare::RuntimePrepareService;
use crate::settings::SettingsService;
use crate::topup::TopupService;
use crate::trial_key::TrialKeyService;
use crate::version::VersionCheckService;

/// Shared state for system route handlers.
#[derive(Clone)]
pub struct SystemRouterState {
    pub settings_service: SettingsService,
    pub client_pref_service: ClientPrefService,
    pub provider_service: ProviderService,
    pub model_fetch_service: ModelFetchService,
    pub protocol_detection_service: ProtocolDetectionService,
    pub version_check_service: VersionCheckService,
    pub runtime_prepare_service: RuntimePrepareService,
    pub feedback_diagnostics_service: FeedbackDiagnosticsService,
    /// Issues capped-spend trial model keys from the company broker. See
    /// `TrialKeyService` doc comment for why dream-core itself never holds
    /// the vendor Management Key this depends on.
    pub trial_key_service: TrialKeyService,
    /// Mode B: relays metered-proxy trial claims / quota / orders to the same
    /// broker. `TrialKeyService` and this share nothing but the install id.
    pub metered_access_service: MeteredAccessService,
    /// Mode A's real-money top-up: relays scan-to-pay order create/poll to
    /// the same broker. Only vendors whose `TokenVendor` impl supports it
    /// (Baoyun, so far) accept these; the broker answers `topup_unsupported`
    /// for any other vendor id.
    pub topup_service: TopupService,
    /// Materializes company model channels as local providers. `None` on
    /// deployments that never wire it — the endpoint then reports plainly
    /// instead of silently doing nothing.
    pub managed_provider_sync: Option<std::sync::Arc<crate::managed_provider::ManagedProviderSync>>,
    /// Holds the company's distributed content-inspection rules and the
    /// findings they produce on this machine (T4). Always present — with no
    /// rules distributed it costs a read lock and a length check per send.
    pub content_inspection: std::sync::Arc<crate::content_inspection::ContentInspectionService>,
    /// Holds the company's tool-call policy for local enforcement. Same
    /// direction of travel as `content_inspection`: the renderer fetches from
    /// whichever backend is authoritative for governance and pushes it here,
    /// because the tool call is made on this machine.
    pub tool_security: std::sync::Arc<crate::tool_security::ToolSecurityService>,
    /// What each conversation's allowed tool calls have actually reached
    /// outside this machine, so a session can be asked what it touched. Shares
    /// the instance with the tool-call gate, which is what fills it.
    pub external_reach: std::sync::Arc<crate::external_reach::ExternalReachLedger>,
    /// The company memory this member may read, synced down so recall can
    /// happen without the prompt leaving the machine.
    pub team_memory: std::sync::Arc<crate::team_memory::TeamMemoryService>,
    /// The send-rate limit and model allowlist, for the same reason: the send
    /// happens on this machine.
    pub send_policy: std::sync::Arc<crate::send_policy::SendPolicyService>,
    /// The client's channel to the company server (C0-1 plan A): the renderer
    /// pushes the address and the member's token, and the tool-call gate uses
    /// it for approval round trips. Memory-only by contract — see the module
    /// doc.
    pub enterprise_upstream: std::sync::Arc<crate::enterprise_upstream::EnterpriseUpstreamService>,
}

impl From<SystemError> for ApiError {
    fn from(error: SystemError) -> Self {
        match error {
            SystemError::NotFound(reason) => ApiError::NotFound(reason),
            SystemError::BadRequest(reason) => ApiError::BadRequest(reason),
            SystemError::Conflict(reason) => ApiError::Conflict(reason),
            SystemError::Internal(reason) => ApiError::Internal(reason),
            SystemError::BadGateway(reason) => ApiError::BadGateway(reason),
            SystemError::Timeout(reason) => ApiError::Timeout(reason),
            SystemError::UnprocessableEntity(reason) => ApiError::UnprocessableEntity(reason),
            SystemError::RateLimited => ApiError::RateLimited,
            SystemError::ServiceUnavailable(reason) => ApiError::coded(
                StatusCode::SERVICE_UNAVAILABLE,
                "daily_budget_exhausted",
                reason,
                None::<serde_json::Value>,
            ),
        }
    }
}

/// Build the system router (settings + client prefs + providers + system).
///
/// All routes require authentication (applied by the caller).
///
/// Endpoints:
/// - `GET  /api/settings`                    — get all backend settings
/// - `PATCH /api/settings`                   — partial update backend settings
/// - `GET  /api/settings/client`             — get client preferences
/// - `PUT  /api/settings/client`             — batch update client preferences
/// - `GET  /api/providers`                   — list all providers
/// - `POST /api/providers`                   — create a provider
/// - `PUT  /api/providers/:id`               — update a provider
/// - `DELETE /api/providers/:id`             — delete a provider
/// - `POST /api/providers/:id/models`        — fetch models from remote API
/// - `POST /api/providers/fetch-models`      — fetch models anonymously (pre-create preview)
/// - `POST /api/providers/trial-key`         — issue a capped-spend trial model key for first-time users
/// - `GET  /api/providers/trial-key/quota`   — where this install's trial allowance stands
/// - `POST /api/providers/metered/claim`     — open a metered-proxy trial account (mode B)
/// - `GET  /api/providers/metered/quota`     — where this install's metered balance stands
/// - `POST /api/providers/metered/orders`    — create a top-up order
/// - `GET  /api/providers/metered/orders/{id}` — poll a top-up order
/// - `POST /api/providers/topup/orders`      — create a real-money top-up order (mode A)
/// - `GET  /api/providers/topup/orders/{id}` — poll a real-money top-up order
/// - `POST /api/providers/detect-protocol`   — detect API protocol
/// - `GET  /api/model-platforms`             — canonical model platform preset list
/// - `GET  /api/system/info`                 — system directory & platform info
/// - `POST /api/system/check-update`         — check GitHub for new versions
/// - `POST /api/system/ensure-node-runtime`  — prepare managed Node runtime
/// - `GET  /api/system/diagnostics/feedback-report` — collect sanitized feedback diagnostics
pub fn system_routes(state: SystemRouterState) -> Router {
    Router::new()
        .route("/api/settings", get(get_settings).patch(update_settings))
        .route(
            "/api/settings/client",
            get(get_client_preferences).put(update_client_preferences),
        )
        .route("/api/providers", get(list_providers).post(create_provider))
        // Literal-segment routes must register BEFORE the `/{id}` routes so
        // axum matches the literals instead of treating "detect-protocol" /
        // "fetch-models" as a provider id.
        .route("/api/providers/detect-protocol", post(detect_protocol))
        .route("/api/model-platforms", get(list_model_platforms))
        .route("/api/providers/fetch-models", post(fetch_models_anonymous))
        .route("/api/providers/trial-key", post(request_trial_key))
        .route("/api/providers/trial-key/quota", get(trial_key_quota))
        // Mode B: metered proxy. Literal segments, registered before `/{id}`
        // for the same reason as the routes above.
        .route("/api/providers/metered/claim", post(metered_claim))
        .route("/api/providers/metered/quota", get(metered_quota))
        .route("/api/providers/metered/orders", post(metered_create_order))
        .route("/api/providers/metered/orders/{id}", get(metered_get_order))
        // Mode A's real-money top-up. Same literal-segment-first reasoning.
        .route("/api/providers/topup/orders", post(create_topup_order))
        .route("/api/providers/topup/orders/{id}", get(get_topup_order))
        .route("/api/providers/{id}", delete(delete_provider).put(update_provider))
        .route("/api/providers/{id}/models", post(fetch_models))
        .route("/api/providers/sync-model-channels", post(sync_model_channels))
        // Content inspection (T4). Rules come down from the governance backend
        // via the renderer; findings go back up the same way.
        .route("/api/content-inspection/rules", post(set_inspection_rules))
        .route("/api/tool-security/policy", post(set_tool_security_policy))
        .route(
            "/api/tool-security/local-policy",
            get(get_local_tool_policy).post(set_local_tool_policy),
        )
        .route(
            "/api/tool-security/external-reach/{conversation_id}",
            get(get_external_reach).delete(forget_external_reach),
        )
        .route(
            "/api/enterprise/upstream",
            post(set_enterprise_upstream).delete(clear_enterprise_upstream),
        )
        .route("/api/one/team-memory/items", post(set_team_memory))
        .route("/api/send-policy", post(set_send_policy))
        .route("/api/content-inspection/findings", post(drain_inspection_findings))
        .route("/api/system/info", get(get_system_info))
        .route("/api/system/check-update", post(check_update))
        .route("/api/system/ensure-node-runtime", post(ensure_node_runtime))
        .route("/api/system/diagnostics/feedback-report", get(get_feedback_diagnostics))
        .with_state(state)
}

/// Backwards-compatible alias — delegates to `system_routes`.
pub fn settings_routes(state: SystemRouterState) -> Router {
    system_routes(state)
}

// ===========================================================================
// Settings handlers
// ===========================================================================

async fn get_settings(
    State(state): State<SystemRouterState>,
    Extension(user): Extension<CurrentUser>,
) -> Result<Json<ApiResponse<SystemSettingsResponse>>, ApiError> {
    let settings = state
        .settings_service
        .get_settings(&user.id)
        .await
        .map_err(ApiError::from)?;
    Ok(Json(ApiResponse::ok(settings)))
}

async fn get_feedback_diagnostics(
    State(state): State<SystemRouterState>,
    Extension(user): Extension<CurrentUser>,
    Query(query): Query<FeedbackDiagnosticsQuery>,
) -> Result<Json<ApiResponse<FeedbackDiagnosticsResponse>>, ApiError> {
    let diagnostics = state
        .feedback_diagnostics_service
        .collect(&user.id, query)
        .await
        .map_err(ApiError::from)?;
    Ok(Json(ApiResponse::ok(diagnostics)))
}

async fn update_settings(
    State(state): State<SystemRouterState>,
    Extension(user): Extension<CurrentUser>,
    body: Result<Json<UpdateSettingsRequest>, JsonRejection>,
) -> Result<Json<ApiResponse<SystemSettingsResponse>>, ApiError> {
    let Json(req) = body.map_err(ApiError::from)?;
    let settings = state
        .settings_service
        .update_settings(&user.id, req)
        .await
        .map_err(ApiError::from)?;
    Ok(Json(ApiResponse::ok(settings)))
}

// ===========================================================================
// Client preferences handlers
// ===========================================================================

#[derive(Debug, serde::Deserialize, Default)]
struct ClientPrefQuery {
    keys: Option<String>,
}

async fn get_client_preferences(
    State(state): State<SystemRouterState>,
    Extension(user): Extension<CurrentUser>,
    Query(query): Query<ClientPrefQuery>,
) -> Result<Json<ApiResponse<ClientPreferencesResponse>>, ApiError> {
    let keys_filter: Option<Vec<String>> = query.keys.map(|k| {
        k.split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect()
    });

    let key_refs: Option<Vec<&str>> = keys_filter.as_ref().map(|v| v.iter().map(|s| s.as_str()).collect());

    let prefs = state
        .client_pref_service
        .get_preferences(&user.id, key_refs.as_deref())
        .await
        .map_err(ApiError::from)?;
    Ok(Json(ApiResponse::ok(prefs)))
}

async fn update_client_preferences(
    State(state): State<SystemRouterState>,
    Extension(user): Extension<CurrentUser>,
    body: Result<Json<UpdateClientPreferencesRequest>, JsonRejection>,
) -> Result<Json<ApiResponse<()>>, ApiError> {
    let Json(req) = body.map_err(ApiError::from)?;
    state
        .client_pref_service
        .update_preferences(&user.id, req)
        .await
        .map_err(ApiError::from)?;
    Ok(Json(ApiResponse::success()))
}

// ===========================================================================
// Provider handlers
// ===========================================================================

/// The account that owns this deployment's provider credentials.
///
/// ⚠️ Fork decision, deliberately diverging from upstream. `7f8ed6c5` gave
/// `providers` a `user_id` and scoped every read to the calling account. That
/// is right for a personal multi-account install and wrong for how this fork is
/// deployed: one machine runs the backend, the operator configures the
/// company's keys once, and everyone else reaching it is a member of their org
/// who is meant to USE those models, not to own a separate set. Per-user
/// scoping would have shown every existing member an empty model list on
/// upgrade.
///
/// So the column exists and the plumbing is upstream's, but every provider
/// handler pins the scope here — the table stays deployment-global, as it was
/// before the sync. Members share the operator's providers; what they cannot do
/// is read the key out (see `may_see_provider_secrets`).
///
/// Per-member credentials are a different feature and already have their own
/// path: enterprise model channels materialize a `managed_by='enterprise'` row
/// per member with a revocable channel token (migration 041).
const PROVIDER_CREDENTIAL_OWNER: &str = "system_default_user";

/// Whether this caller may see provider API keys in plaintext.
///
/// Two ways to qualify, and both mean "this is the operator":
/// - the request did not come through the WebUI proxy, i.e. it is the desktop
///   app talking to its own co-located backend from this machine;
/// - or it did, but the session resolves to the operator's own account — the
///   operator using the WebUI from a browser is still the operator.
///
/// An org member authenticated over the WebUI is neither, and gets the key
/// masked. They can still see that a key is configured, pick models, and use
/// the provider; what they cannot do is walk away with the operator's
/// credential — which is billable and reusable anywhere.
///
/// `user` is optional because these routes are mounted with the auth middleware
/// by `dream-app` but exercised without it in this crate's own tests. A
/// proxied request that somehow arrives with no resolved identity is treated as
/// "not the operator" rather than trusted — the only way to reach the plaintext
/// branch without an identity is to not be coming through the proxy at all,
/// which means the desktop app on this machine.
fn may_see_provider_secrets(headers: &HeaderMap, user: Option<&CurrentUser>) -> bool {
    if !is_webui_proxied(headers) {
        return true;
    }
    user.is_some_and(|current| current.id == PROVIDER_CREDENTIAL_OWNER)
}

/// Replace the key with a fixed marker.
///
/// Deliberately not a prefix/suffix hint: a masked-but-recognisable key still
/// leaks which credential is in use across a whole org, and nothing in the UI
/// needs to tell two keys apart — the provider already has a name.
fn redact_provider_secret(mut provider: ProviderResponse) -> ProviderResponse {
    if !provider.api_key.is_empty() {
        provider.api_key = "***".to_string();
    }
    provider
}

/// `user` stays OPTIONAL: a request that reached us through the WebUI proxy
/// without a resolvable identity must still get the list — with every key
/// redacted — rather than a hard rejection. Making the extractor mandatory
/// turns that case into an empty 500 and silently drops the redaction path
/// this endpoint exists to exercise. Falls back to the local default user for
/// the scope query, which is who an unauthenticated desktop request is.
async fn list_providers(
    State(state): State<SystemRouterState>,
    user: Option<Extension<CurrentUser>>,
    headers: HeaderMap,
) -> Result<Json<ApiResponse<Vec<ProviderResponse>>>, ApiError> {
    // The caller's own id. It records WHO on create and is otherwise inert:
    // scoping is enforced once, in the repository — see
    // `IProviderRepository::list` for why `providers` stays deployment-global.
    let scope_user_id = user.as_deref().map_or(PROVIDER_CREDENTIAL_OWNER, |u| u.id.as_str());
    let providers = state
        .provider_service
        .list(scope_user_id)
        .await
        .map_err(ApiError::from)?;
    if may_see_provider_secrets(&headers, user.as_deref()) {
        return Ok(Json(ApiResponse::ok(providers)));
    }
    Ok(Json(ApiResponse::ok(
        providers.into_iter().map(redact_provider_secret).collect(),
    )))
}

async fn create_provider(
    State(state): State<SystemRouterState>,
    user: Option<Extension<CurrentUser>>,
    headers: HeaderMap,
    body: Result<Json<CreateProviderRequest>, JsonRejection>,
) -> Result<(StatusCode, Json<ApiResponse<ProviderResponse>>), ApiError> {
    let Json(req) = body.map_err(ApiError::from)?;
    // The caller's own id. It records WHO on create and is otherwise inert:
    // scoping is enforced once, in the repository — see
    // `IProviderRepository::list` for why `providers` stays deployment-global.
    let scope_user_id = user.as_deref().map_or(PROVIDER_CREDENTIAL_OWNER, |u| u.id.as_str());
    let provider = state
        .provider_service
        .create(scope_user_id, req)
        .await
        .map_err(ApiError::from)?;
    // Echoing the key back would hand it to a caller the list endpoint would
    // have redacted for.
    let provider = if may_see_provider_secrets(&headers, user.as_deref()) {
        provider
    } else {
        redact_provider_secret(provider)
    };
    Ok((StatusCode::CREATED, Json(ApiResponse::ok(provider))))
}

async fn update_provider(
    State(state): State<SystemRouterState>,
    user: Option<Extension<CurrentUser>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    body: Result<Json<UpdateProviderRequest>, JsonRejection>,
) -> Result<Json<ApiResponse<ProviderResponse>>, ApiError> {
    let Json(req) = body.map_err(ApiError::from)?;
    // The caller's own id. It records WHO on create and is otherwise inert:
    // scoping is enforced once, in the repository — see
    // `IProviderRepository::list` for why `providers` stays deployment-global.
    let scope_user_id = user.as_deref().map_or(PROVIDER_CREDENTIAL_OWNER, |u| u.id.as_str());
    let provider = state
        .provider_service
        .update(scope_user_id, &id, req)
        .await
        .map_err(ApiError::from)?;
    let provider = if may_see_provider_secrets(&headers, user.as_deref()) {
        provider
    } else {
        redact_provider_secret(provider)
    };
    Ok(Json(ApiResponse::ok(provider)))
}

async fn delete_provider(
    State(state): State<SystemRouterState>,
    Extension(user): Extension<CurrentUser>,
    Path(id): Path<String>,
) -> Result<Json<ApiResponse<()>>, ApiError> {
    state
        .provider_service
        .delete(&user.id, &id)
        .await
        .map_err(ApiError::from)?;
    Ok(Json(ApiResponse::success()))
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct SyncModelChannelsBody {
    #[serde(default)]
    channels: Vec<crate::managed_provider::ManagedChannelPayload>,
    /// True only when the caller's fetch from the company server succeeded, so
    /// this really is the complete set. False leaves existing managed rows
    /// alone — a server that could not be reached must not wipe a member's
    /// working setup.
    #[serde(default)]
    authoritative: bool,
}

/// Materialize the company's model channels as local providers.
///
/// Local-only by design: the channel list and the member's tokens are fetched
/// by the renderer (which knows the company server's address and holds the
/// session), and handed here to be written to this machine's provider table.
async fn sync_model_channels(
    State(state): State<SystemRouterState>,
    Extension(user): Extension<CurrentUser>,
    body: Result<Json<SyncModelChannelsBody>, JsonRejection>,
) -> Result<Json<ApiResponse<crate::managed_provider::ManagedChannelSyncReport>>, ApiError> {
    let Json(body) = body.map_err(ApiError::from)?;
    let Some(sync) = state.managed_provider_sync.as_ref() else {
        return Err(ApiError::BadRequest(
            "model channel sync is not available on this deployment".into(),
        ));
    };
    let report = sync
        .sync(&user.id, &body.channels, body.authoritative)
        .await
        .map_err(ApiError::from)?;
    Ok(Json(ApiResponse::ok(report)))
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct SetInspectionRulesBody {
    #[serde(default)]
    rules: Vec<dream_core_common::dlp::DlpRule>,
    /// The company policy's `messageScanEnabled` master switch. Absent (older
    /// renderers) leaves the current value untouched.
    #[serde(default)]
    scan_enabled: Option<bool>,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct SetInspectionRulesReport {
    active_rules: usize,
}

/// Replace the locally-enforced rule set.
///
/// Authoritative on purpose: an admin deleting a rule has to actually stop it
/// being enforced, and a merge would keep deleted rules alive on every machine
/// that ever saw them.
/// Load the member's readable company memory into this machine.
///
/// Local-only and whole-set: an empty body is how leaving an enterprise, or
/// switching recall off, stops recall immediately rather than at the next
/// purge.
async fn set_team_memory(
    State(state): State<SystemRouterState>,
    body: Result<Json<crate::team_memory::TeamMemorySnapshot>, JsonRejection>,
) -> Result<Json<ApiResponse<usize>>, ApiError> {
    let Json(snapshot) = body.map_err(ApiError::from)?;
    state.team_memory.set_snapshot(snapshot);
    Ok(Json(ApiResponse::ok(state.team_memory.item_count())))
}

/// Distribute the company's tool-call policy to this machine.
///
/// Local-only, like the content-inspection sibling: it configures this
/// process, and the renderer is the only caller. An empty/default body is a
/// legitimate instruction meaning "no enforcement" — that is how a member
/// leaving an enterprise, or an administrator relaxing the tier, turns the
/// gate back off.
async fn set_tool_security_policy(
    State(state): State<SystemRouterState>,
    body: Result<Json<crate::tool_security::ToolSecurityPolicy>, JsonRejection>,
) -> Result<Json<ApiResponse<crate::tool_security::ToolSecurityPolicy>>, ApiError> {
    let Json(policy) = body.map_err(ApiError::from)?;
    state.tool_security.set_policy(policy);
    Ok(Json(ApiResponse::ok(state.tool_security.policy())))
}

/// Read the rules this machine's own user set.
async fn get_local_tool_policy(
    State(state): State<SystemRouterState>,
    Extension(user): Extension<CurrentUser>,
) -> Result<Json<ApiResponse<crate::tool_security::LocalToolPolicy>>, ApiError> {
    Ok(Json(ApiResponse::ok(load_local_tool_policy(&state, &user.id).await)))
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct LocalPolicyUpdate {
    #[serde(flatten)]
    policy: crate::tool_security::LocalToolPolicy,
    // Older clients do not send exclusions. Preserve them on a legacy save.
    #[serde(default)]
    blocked_hosts: Option<Vec<String>>,
}

/// Set the rules this machine's own user wants, and remember them.
///
/// Both halves matter: the in-memory copy is what the tool-call gate reads on
/// the very next call, and the stored copy is what survives a restart. Writing
/// only one of them produces a rule that works until the app closes, or one
/// that is configured and enforced by nobody — and the second failure is the
/// one this whole endpoint exists to end.
///
/// Replace, not merge, for the same reason as the company policy: a user has
/// to be able to clear a list, and a merge makes clearing inexpressible.
async fn set_local_tool_policy(
    State(state): State<SystemRouterState>,
    Extension(user): Extension<CurrentUser>,
    body: Result<Json<LocalPolicyUpdate>, JsonRejection>,
) -> Result<Json<ApiResponse<crate::tool_security::LocalToolPolicy>>, ApiError> {
    let Json(LocalPolicyUpdate {
        mut policy,
        blocked_hosts,
    }) = body.map_err(ApiError::from)?;
    policy.blocked_hosts = match blocked_hosts {
        Some(hosts) => hosts,
        None => load_local_tool_policy(&state, &user.id).await.blocked_hosts,
    };
    let stored = serde_json::to_value(&policy)
        .map_err(|e| ApiError::Internal(format!("could not serialize the tool policy: {e}")))?;
    let mut update = dream_core_api_types::UpdateClientPreferencesRequest::new();
    update.insert(crate::tool_security::LOCAL_TOOL_POLICY_KEY.to_owned(), stored);
    state
        .client_pref_service
        .update_preferences(&user.id, update)
        .await
        .map_err(ApiError::from)?;
    state.tool_security.set_local_policy(policy);
    Ok(Json(ApiResponse::ok(state.tool_security.local_policy())))
}

/// What this conversation's tool calls reached outside the machine.
///
/// Answers with an empty tally rather than 404 for a conversation this process
/// has no record of: "nothing was reached" and "the app restarted so we no
/// longer know" both mean there is nothing to show, and a 404 here would read
/// in the UI as an error rather than as a quiet session.
async fn get_external_reach(
    State(state): State<SystemRouterState>,
    Path(conversation_id): Path<String>,
) -> Result<Json<ApiResponse<crate::external_reach::ConversationReach>>, ApiError> {
    Ok(Json(ApiResponse::ok(
        state.external_reach.summary(&conversation_id).unwrap_or_default(),
    )))
}

/// Clear this conversation's tally, so its hosts announce as new again.
async fn forget_external_reach(
    State(state): State<SystemRouterState>,
    Path(conversation_id): Path<String>,
) -> Result<Json<ApiResponse<bool>>, ApiError> {
    state.external_reach.forget(&conversation_id);
    Ok(Json(ApiResponse::ok(true)))
}

/// The stored local policy, or the default when there is none / it is
/// unreadable. A policy that cannot be parsed must not take the gate down with
/// it: the honest fallback is "no local rules", which is what a machine that
/// never had any already runs with.
async fn load_local_tool_policy(state: &SystemRouterState, user_id: &str) -> crate::tool_security::LocalToolPolicy {
    let prefs = state
        .client_pref_service
        .get_preferences(user_id, Some(&[crate::tool_security::LOCAL_TOOL_POLICY_KEY]))
        .await
        .unwrap_or_default();
    match prefs.get(crate::tool_security::LOCAL_TOOL_POLICY_KEY) {
        Some(value) => serde_json::from_value(value.clone()).unwrap_or_else(|error| {
            tracing::warn!(error = %error, "stored tool policy is unreadable; running with no local rules");
            crate::tool_security::LocalToolPolicy::default()
        }),
        None => crate::tool_security::LocalToolPolicy::default(),
    }
}

/// The renderer's push of the company-server channel (C0-1 plan A): the
/// terminal-approval gate on this machine needs the server address and the
/// member's token, and only the renderer holds both. Local-only, like the
/// policy sibling. The credential is held in memory only — never persisted,
/// never logged — and the renderer clears it on revocation.
async fn set_enterprise_upstream(
    State(state): State<SystemRouterState>,
    body: Result<Json<crate::enterprise_upstream::EnterpriseUpstream>, JsonRejection>,
) -> Result<Json<ApiResponse<bool>>, ApiError> {
    let Json(upstream) = body.map_err(ApiError::from)?;
    if upstream.base_url.trim().is_empty() || upstream.token.trim().is_empty() {
        return Err(ApiError::BadRequest("baseUrl and token must not be empty".into()));
    }
    state
        .enterprise_upstream
        .set(crate::enterprise_upstream::EnterpriseUpstream {
            base_url: upstream.base_url.trim().trim_end_matches('/').to_owned(),
            token: upstream.token,
        });
    Ok(Json(ApiResponse::ok(true)))
}

/// Revocation / disconnect half of the push above. An empty state is the
/// honest answer to "you no longer belong here": the approval gate fails
/// closed instead of presenting a dead credential.
async fn clear_enterprise_upstream(State(state): State<SystemRouterState>) -> Json<ApiResponse<bool>> {
    state.enterprise_upstream.clear();
    Json(ApiResponse::ok(true))
}

/// Distribute the send-rate limit and model allowlist to this machine.
///
/// Same contract as its tool-policy sibling: local-only, renderer-driven, and
/// an empty body means "no enforcement".
async fn set_send_policy(
    State(state): State<SystemRouterState>,
    body: Result<Json<crate::send_policy::SendPolicy>, JsonRejection>,
) -> Result<Json<ApiResponse<crate::send_policy::SendPolicy>>, ApiError> {
    let Json(policy) = body.map_err(ApiError::from)?;
    state.send_policy.set_policy(policy);
    Ok(Json(ApiResponse::ok(state.send_policy.policy())))
}

async fn set_inspection_rules(
    State(state): State<SystemRouterState>,
    body: Result<Json<SetInspectionRulesBody>, JsonRejection>,
) -> Result<Json<ApiResponse<SetInspectionRulesReport>>, ApiError> {
    let Json(body) = body.map_err(ApiError::from)?;
    if let Some(enabled) = body.scan_enabled {
        state.content_inspection.set_scan_enabled(enabled);
    }
    let active_rules = state.content_inspection.set_rules(body.rules);
    Ok(Json(ApiResponse::ok(SetInspectionRulesReport { active_rules })))
}

/// Hand over the findings buffered since the last call, and forget them.
///
/// POST rather than GET because it mutates: the caller takes ownership of
/// delivering them upstream.
async fn drain_inspection_findings(
    State(state): State<SystemRouterState>,
) -> Result<Json<ApiResponse<Vec<crate::content_inspection::PendingFinding>>>, ApiError> {
    Ok(Json(ApiResponse::ok(state.content_inspection.drain_findings())))
}

async fn fetch_models(
    State(state): State<SystemRouterState>,
    Extension(user): Extension<CurrentUser>,
    Path(id): Path<String>,
    body: Result<Json<FetchModelsRequest>, JsonRejection>,
) -> Result<Json<ApiResponse<FetchModelsResponse>>, ApiError> {
    let Json(req) = body.map_err(ApiError::from)?;
    let result = state
        .model_fetch_service
        .fetch_models(&user.id, &id, &req)
        .await
        .map_err(ApiError::from)?;
    Ok(Json(ApiResponse::ok(result)))
}

async fn fetch_models_anonymous(
    State(state): State<SystemRouterState>,
    body: Result<Json<FetchModelsAnonymousRequest>, JsonRejection>,
) -> Result<Json<ApiResponse<FetchModelsResponse>>, ApiError> {
    let Json(req) = body.map_err(ApiError::from)?;
    let result = state
        .model_fetch_service
        .fetch_models_anonymous(&req)
        .await
        .map_err(ApiError::from)?;
    Ok(Json(ApiResponse::ok(result)))
}

/// No request body and no user identity needed — the dedup id is this
/// install's own, resolved internally by `TrialKeyService`.
async fn request_trial_key(
    State(state): State<SystemRouterState>,
    body: Result<Json<TrialKeyClaimRequest>, JsonRejection>,
) -> Result<Json<ApiResponse<TrialKeyResponse>>, ApiError> {
    let Json(req) = body.map_err(ApiError::from)?;
    let result = state
        .trial_key_service
        .request_trial_key(&req.vendor)
        .await
        .map_err(ApiError::from)?;
    Ok(Json(ApiResponse::ok(result)))
}

/// GET, not POST: this reads a status and takes no body — the install id is
/// resolved locally, never supplied by the caller. `vendor` rides in the
/// query string, same as mode B's `metered_quota`.
async fn trial_key_quota(
    State(state): State<SystemRouterState>,
    Query(query): Query<TrialQuotaQuery>,
) -> Result<Json<ApiResponse<TrialQuotaStatusResponse>>, ApiError> {
    let result = state
        .trial_key_service
        .read_quota_status(&query.vendor)
        .await
        .map_err(ApiError::from)?;
    Ok(Json(ApiResponse::ok(result)))
}

/// Opens a metered-proxy trial account for the given vendor. Only `vendor` is
/// caller-supplied; the dedup id is this install's own.
async fn metered_claim(
    State(state): State<SystemRouterState>,
    body: Result<Json<MeteredClaimRequest>, JsonRejection>,
) -> Result<Json<ApiResponse<MeteredAccessResponse>>, ApiError> {
    let Json(req) = body.map_err(ApiError::from)?;
    let result = state
        .metered_access_service
        .claim(&req.vendor)
        .await
        .map_err(ApiError::from)?;
    Ok(Json(ApiResponse::ok(result)))
}

/// Where this install's metered balance stands. GET — the install id is
/// resolved locally; `vendor` rides in the query string.
async fn metered_quota(
    State(state): State<SystemRouterState>,
    Query(query): Query<MeteredQuotaQuery>,
) -> Result<Json<ApiResponse<MeteredQuotaStatusResponse>>, ApiError> {
    let result = state
        .metered_access_service
        .read_quota_status(&query.vendor)
        .await
        .map_err(ApiError::from)?;
    Ok(Json(ApiResponse::ok(result)))
}

/// Creates a top-up order; the response carries the gateway's pay
/// instructions.
async fn metered_create_order(
    State(state): State<SystemRouterState>,
    body: Result<Json<MeteredCreateOrderRequest>, JsonRejection>,
) -> Result<Json<ApiResponse<MeteredOrderResponse>>, ApiError> {
    let Json(req) = body.map_err(ApiError::from)?;
    let result = state
        .metered_access_service
        .create_order(&req.vendor, &req.package_id)
        .await
        .map_err(ApiError::from)?;
    Ok(Json(ApiResponse::ok(result)))
}

/// Polls one top-up order's status.
async fn metered_get_order(
    State(state): State<SystemRouterState>,
    Path(id): Path<String>,
) -> Result<Json<ApiResponse<MeteredOrderResponse>>, ApiError> {
    let result = state
        .metered_access_service
        .get_order(&id)
        .await
        .map_err(ApiError::from)?;
    Ok(Json(ApiResponse::ok(result)))
}

/// Creates a real-money top-up order (mode A); the response carries the
/// broker's scan-to-pay QR. Only for a vendor whose `TokenVendor` supports
/// it — see `crate::topup`.
async fn create_topup_order(
    State(state): State<SystemRouterState>,
    body: Result<Json<TopupOrderCreateRequest>, JsonRejection>,
) -> Result<Json<ApiResponse<TopupOrderResponse>>, ApiError> {
    let Json(req) = body.map_err(ApiError::from)?;
    let result = state
        .topup_service
        .create_order(&req.vendor, req.amount)
        .await
        .map_err(ApiError::from)?;
    Ok(Json(ApiResponse::ok(result)))
}

/// Polls one real-money top-up order's status. `vendor` rides in the query
/// string, same as `metered_quota`/`trial_key_quota`.
async fn get_topup_order(
    State(state): State<SystemRouterState>,
    Path(id): Path<String>,
    Query(query): Query<TopupOrderQuery>,
) -> Result<Json<ApiResponse<TopupOrderResponse>>, ApiError> {
    let result = state
        .topup_service
        .get_order(&query.vendor, &id)
        .await
        .map_err(ApiError::from)?;
    Ok(Json(ApiResponse::ok(result)))
}

async fn detect_protocol(
    State(state): State<SystemRouterState>,
    body: Result<Json<DetectProtocolRequest>, JsonRejection>,
) -> Result<Json<ApiResponse<ProtocolDetectionResponse>>, ApiError> {
    let Json(req) = body.map_err(ApiError::from)?;
    let result = state
        .protocol_detection_service
        .detect_protocol(&req)
        .await
        .map_err(ApiError::from)?;
    Ok(Json(ApiResponse::ok(result)))
}

// ===========================================================================
// System info & version check handlers
// ===========================================================================

async fn get_system_info() -> Json<ApiResponse<SystemInfoResponse>> {
    let info = crate::sysinfo::get_system_info();
    Json(ApiResponse::ok(info))
}

/// The canonical model platform preset list — see `crate::model_platforms`
/// for why this exists instead of each frontend keeping its own copy.
/// Deliberately not gated by `enterprise` or any per-tenant resource check:
/// it is product metadata, not a tenant resource, and both editions need it.
async fn list_model_platforms() -> Json<ApiResponse<ModelPlatformsResponse>> {
    Json(ApiResponse::ok(crate::model_platforms::model_platforms_response()))
}

async fn check_update(
    State(state): State<SystemRouterState>,
    body: Result<Json<UpdateCheckRequest>, JsonRejection>,
) -> Result<Json<ApiResponse<UpdateCheckResult>>, ApiError> {
    let Json(req) = body.map_err(ApiError::from)?;
    let result = state
        .version_check_service
        .check_update(&req)
        .await
        .map_err(ApiError::from)?;
    Ok(Json(ApiResponse::ok(result)))
}

async fn ensure_node_runtime(
    State(state): State<SystemRouterState>,
    Extension(user): Extension<CurrentUser>,
    body: Result<Json<EnsureNodeRuntimeRequest>, JsonRejection>,
) -> Result<Json<ApiResponse<EnsureNodeRuntimeResponse>>, ApiError> {
    let Json(req) = body.map_err(ApiError::from)?;
    let result = state
        .runtime_prepare_service
        .ensure_node_runtime_for_user(&user.id, req.scope)
        .await?;
    Ok(Json(ApiResponse::ok(result)))
}

#[cfg(test)]
mod local_policy_update_tests {
    use super::LocalPolicyUpdate;

    #[test]
    fn distinguish_legacy_saves_from_explicitly_clearing_exclusions() {
        let legacy: LocalPolicyUpdate = serde_json::from_str(r#"{"allowedHosts":["example.org"]}"#).unwrap();
        assert!(legacy.blocked_hosts.is_none());
        assert_eq!(legacy.policy.allowed_hosts, ["example.org"]);
        let cleared: LocalPolicyUpdate = serde_json::from_str(r#"{"blockedHosts":[]}"#).unwrap();
        assert_eq!(cleared.blocked_hosts, Some(vec![]));
        let changed: LocalPolicyUpdate =
            serde_json::from_str(r#"{"blockedHosts":["example.org"],"blockedCommandPatterns":["example command"]}"#)
                .unwrap();
        assert_eq!(changed.blocked_hosts.unwrap(), ["example.org"]);
        assert_eq!(changed.policy.blocked_command_patterns, ["example command"]);
    }
}
