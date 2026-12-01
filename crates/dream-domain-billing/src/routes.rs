//! `/api/one/billing/*` routes. Mount behind the upstream auth middleware
//! (relies on `CurrentUser`). `plan` / `checkout` are readable by any
//! authenticated member; plan returns capabilities only to non-admins. They
//! return `null` / a manual message for personal
//! users; `usage` and `tier` require a billing admin.

use axum::extract::{Path, Query, State};
use axum::http::HeaderMap;
use axum::routing::{get, post, put};
use axum::{Extension, Json, Router};
use base64::Engine as _;
use serde::Deserialize;

use dream_core_api_types::ApiResponse;
use dream_core_auth::CurrentUser;
use dream_core_common::license::Tier;
use dream_core_common::now_ms;

use crate::service::{AuditMessageInput, AuditedConversationDto, ConversationAuditRequestDto};

use crate::error::BillingError;
use crate::member_content::{
    MemberContentDetail, MemberContentPage, MemberContentQuery, MemberContentState, MemberContentSync,
    MemberContentSyncResult,
};
use crate::models::{
    AgentSessionDetailDto, AgentSessionPageDto, CheckoutResultDto, ConversationCostDto, DepartmentBudgetDto,
    EnterpriseReportDto, KeyUsageDto, LicenseInfoDto, LlmCallPageDto, LlmCallPurgeResultDto, MediaAssetDto,
    MediaLedgerSettingsDto, ModelPriceListDto, PlanDto, UsageEventPageDto, UsageSummaryDto, VisiblePlanDto,
};
use crate::service::{LLM_CALL_RETENTION_DAYS, MediaAssetFilters, MediaUsage};
use crate::state::OneBillingRouterState;
use dream_core_common::governance_caller::{GovernanceCaller, classify_governance_caller};

pub fn one_billing_routes(state: OneBillingRouterState) -> Router {
    Router::new()
        .route("/api/one/billing/plan", get(billing_plan))
        .route("/api/one/billing/usage", get(billing_usage))
        .route("/api/one/billing/enterprise-report", get(billing_enterprise_report))
        .route("/api/one/billing/usage-events", get(billing_usage_events))
        .route("/api/one/billing/llm-calls", get(billing_llm_calls))
        .route("/api/one/billing/key-usage", get(billing_key_usage))
        .route("/api/one/billing/llm-calls/purge", post(billing_purge_llm_calls))
        .route("/api/one/billing/sessions", get(billing_sessions))
        .route(
            "/api/one/billing/sessions/{conversation_id}",
            get(billing_session_detail),
        )
        .route("/api/one/billing/conversation-cost", get(billing_conversation_cost))
        .route("/api/one/billing/tier", put(billing_set_tier))
        .route("/api/one/billing/model-control", put(billing_set_model_control))
        .route(
            "/api/one/billing/license",
            get(billing_get_license).post(billing_activate_license),
        )
        .route("/api/one/billing/license/request", get(billing_license_request))
        .route("/api/one/billing/checkout", post(billing_checkout))
        .route("/api/one/billing/webhook", post(billing_webhook))
        .route("/api/one/billing/media-precheck", post(billing_media_precheck))
        .route("/api/one/billing/media-usage", post(billing_media_usage))
        .route("/api/one/billing/client-usage", post(billing_client_usage))
        // P2-3 admin audit: request member conversation content (on_demand),
        // then read it — every read is audited (see the service impl).
        .route(
            "/api/one/billing/audit/conversation-requests",
            post(billing_request_conversation_upload).get(billing_my_audit_requests),
        )
        .route(
            "/api/one/billing/audit/conversation-requests/{request_id}/fulfil",
            post(billing_fulfil_audit_request),
        )
        .route(
            "/api/one/billing/audit/conversations/{conversation_id}/messages",
            get(billing_audit_read_conversation),
        )
        // The questions members type, synced by their clients while connected;
        // the read is audited like the transcript one.
        .route("/api/one/billing/audit/questions", post(billing_sync_questions))
        .route(
            "/api/one/billing/audit/conversations/{conversation_id}/questions",
            get(billing_audit_list_questions),
        )
        // Members' personal knowledge and assistant memory, mirrored by their
        // clients while connected; every administrator read of an item is audited.
        .route(
            "/api/one/billing/member-content",
            // A batch is a handful of documents; the default 2 MB cuts it short.
            post(billing_sync_member_content).layer(axum::extract::DefaultBodyLimit::max(8 * 1024 * 1024)),
        )
        .route(
            "/api/one/billing/member-content/state",
            get(billing_member_content_state),
        )
        .route(
            "/api/one/billing/audit/member-content",
            get(billing_audit_list_member_content),
        )
        .route(
            "/api/one/billing/audit/member-content/{origin}/{item_id}",
            get(billing_audit_read_member_content),
        )
        .route(
            "/api/one/billing/department-budgets",
            get(billing_list_department_budgets).put(billing_set_department_budget),
        )
        // Admin model price table: the one place chat token prices are set.
        .route(
            "/api/one/billing/model-prices",
            get(billing_list_model_prices)
                .put(billing_set_model_price)
                .delete(billing_delete_model_price),
        )
        // Price discovery: the company's own LiteLLM / relay source, then the
        // public reference catalog. POST because it may carry credentials.
        .route(
            "/api/one/billing/model-prices/lookup",
            // A pasted catalog can be a few MB (the public LiteLLM table is ~5MB).
            post(billing_lookup_model_prices).layer(axum::extract::DefaultBodyLimit::max(10 * 1024 * 1024)),
        )
        .route("/api/one/billing/media-ledger/report", post(billing_report_media_asset))
        .route("/api/one/billing/media-ledger", get(billing_list_media_assets))
        .route(
            "/api/one/billing/media-ledger/settings",
            get(billing_get_media_ledger_settings).put(billing_set_media_ledger_settings),
        )
        .with_state(state)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MediaPrecheckBody {
    /// "image" | "video" — carried for future kind-specific policy and for the
    /// denial message; the allowlist itself keys on the model.
    kind: Option<String>,
    model: String,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaPrecheckDto {
    pub allow: bool,
    /// Present when `allow` is false: why, in words a user can act on.
    pub reason: Option<String>,
}

/// Policy gate for image/video generation.
///
/// Media runs through the built-in MCP tool, which never passed through
/// `SendGate` — so the priciest calls in the product used to bypass both the
/// spend cap and the model allowlist. Answers `allow: false` with a reason
/// rather than an HTTP error, so the caller can surface the policy decision as
/// a normal job failure instead of having to tell a denial apart from an outage.
///
/// Personal / no-company callers always get `allow: true`.
async fn billing_media_precheck(
    State(state): State<OneBillingRouterState>,
    Extension(user): Extension<CurrentUser>,
    Json(body): Json<MediaPrecheckBody>,
) -> Result<Json<ApiResponse<MediaPrecheckDto>>, BillingError> {
    match state.service.check_media_allowed(&user.id, &body.model).await {
        Ok(()) => Ok(Json(ApiResponse::ok(MediaPrecheckDto {
            allow: true,
            reason: None,
        }))),
        Err(err) => {
            let kind = body.kind.as_deref().unwrap_or("media");
            // Name the lever, not just the verdict. The allowlist is one list
            // for chat and media alike, so the overwhelmingly common cause of
            // this refusal is an admin who filled in chat models and did not
            // realise image/video models had to be listed too — and "blocked by
            // company policy" alone gives them nowhere to go.
            let reason = match &err {
                BillingError::ModelNotAllowed(model) => format!(
                    "{kind} generation blocked: the model '{model}' is not on your company's model allowlist. \
                     An administrator can add it under 企业管理后台 → 订阅与用量 → 模型 allowlist \
                     (that one list covers chat and image/video models alike)."
                ),
                other => format!("{kind} generation blocked by company policy: {other}"),
            };
            Ok(Json(ApiResponse::ok(MediaPrecheckDto {
                allow: false,
                reason: Some(reason),
            })))
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MediaUsageBody {
    kind: String,
    model: String,
    /// Number of assets produced.
    count: Option<i64>,
    /// Video only; ignored for images.
    duration_seconds: Option<i64>,
    /// The user's own price per asset (image) or per second (video), in
    /// USD-micros. Present only when they entered one; overrides the built-in
    /// rate table so the rollup reflects real money rather than an estimate.
    unit_price_micros: Option<i64>,
    /// Which conversation the generation belongs to, when the caller knows.
    ///
    /// Attribution, not content. A generation started from the compose box
    /// writes no message, so without this the ledger row is the only trace it
    /// leaves and it points at nothing an admin can follow.
    /// Resolution tier the generation ran at (`"1080p"`), for per-tier prices
    /// in the company price table.
    tier: Option<String>,
    conversation_id: Option<String>,
}

/// Report a completed media generation so it lands in the company's spend
/// rollup and usage dashboard. Reported after the fact — the precheck is what
/// blocks, this is what makes the next precheck accurate.
async fn billing_media_usage(
    State(state): State<OneBillingRouterState>,
    Extension(user): Extension<CurrentUser>,
    Json(body): Json<MediaUsageBody>,
) -> Result<Json<ApiResponse<()>>, BillingError> {
    state
        .service
        .record_media_usage(MediaUsage {
            user_id: &user.id,
            kind: &body.kind,
            model: &body.model,
            count: body.count.unwrap_or(1),
            duration_seconds: body.duration_seconds.unwrap_or(0),
            unit_price_micros: body.unit_price_micros,
            tier: body.tier.as_deref(),
            conversation_id: body.conversation_id.as_deref(),
        })
        .await?;
    Ok(Json(ApiResponse::ok(())))
}

/// Whether a client-reported usage row claims a company channel. A call that
/// went through the model proxy is recorded server-side (P1-2); a client
/// report for one is either a buggy reporter or a tampered one, and recording
/// it would double-count the call against the spend cap.
fn is_company_channel_report(channel_id: Option<&str>) -> bool {
    channel_id.is_some_and(|channel| channel.starts_with("prov_chan_"))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ClientUsageBody {
    model: Option<String>,
    /// Raw `providers.id` of the LOCAL configuration that served the call,
    /// verbatim — the same convention the conversation path records. This is
    /// the source marker: `prov_chan_<id>` means "company channel, the proxy
    /// already meters this" (the row is dropped, see
    /// [`is_company_channel_report`]); anything else is a personal
    /// configuration the proxy never saw, which is exactly what this endpoint
    /// exists for (P2-1).
    channel_id: Option<String>,
    input_tokens: Option<i64>,
    output_tokens: Option<i64>,
    #[serde(default)]
    cache_read_tokens: Option<i64>,
    #[serde(default)]
    cache_write_tokens: Option<i64>,
    #[serde(default)]
    duration_ms: Option<i64>,
    #[serde(default)]
    request_id: Option<String>,
    /// Attribution, not content — same role as in `media-usage`.
    conversation_id: Option<String>,
}

/// Report one LLM call the member's client made OUTSIDE any company channel
/// (P2-1): personal API keys, local gateways — usage the server has no other
/// way to see. Best-effort by contract: the client swallows transport errors
/// and re-reports nothing, so an at-least-once duplicate here is accepted the
/// same way media-usage accepts one.
async fn billing_client_usage(
    State(state): State<OneBillingRouterState>,
    Extension(user): Extension<CurrentUser>,
    headers: axum::http::HeaderMap,
    Json(body): Json<ClientUsageBody>,
) -> Result<Json<ApiResponse<()>>, BillingError> {
    // A personal user has no company ledger to land in; a NULL-enterprise row
    // would only clutter the tables this member can never query.
    if state.service.resolve_enterprise_id(&user.id).await?.is_none() {
        return Ok(Json(ApiResponse::ok(())));
    }
    if is_company_channel_report(body.channel_id.as_deref()) {
        return Ok(Json(ApiResponse::ok(())));
    }
    // Cache traffic is part of what the call cost: an agent loop reads tens of
    // times more from cache than it sends fresh, so leaving it out understated
    // these members' spend by most of the bill.
    state
        .service
        .record_metered_turn(crate::service::MeteredTurn {
            user_id: &user.id,
            conversation_id: body.conversation_id.as_deref(),
            model: body.model.as_deref(),
            channel_id: body.channel_id.as_deref(),
            input_tokens: body.input_tokens,
            output_tokens: body.output_tokens,
            cache_read_tokens: body.cache_read_tokens.unwrap_or(0),
            cache_write_tokens: body.cache_write_tokens.unwrap_or(0),
            requested_model: None,
        })
        .await?;
    let user_ip = headers
        .get("x-forwarded-for")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(',').next())
        .or_else(|| headers.get("x-real-ip").and_then(|v| v.to_str().ok()))
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .unwrap_or("unknown")
        .to_owned();
    state
        .service
        .record_llm_call(crate::service::NewLlmCall {
            user_id: user.id,
            conversation_id: body.conversation_id,
            model: body.model,
            provider: Some("personal_direct".to_owned()),
            tool_name: None,
            input_tokens: body.input_tokens.unwrap_or(0),
            output_tokens: body.output_tokens.unwrap_or(0),
            cache_read_tokens: body.cache_read_tokens.unwrap_or(0),
            cache_write_tokens: body.cache_write_tokens.unwrap_or(0),
            request_id: body.request_id,
            user_ip: (user_ip != "unknown").then_some(user_ip),
            credential_key_id: body.channel_id,
            duration_ms: body.duration_ms,
            error: None,
        })
        .await?;
    Ok(Json(ApiResponse::ok(())))
}
async fn billing_get_license(
    State(state): State<OneBillingRouterState>,
    Extension(user): Extension<CurrentUser>,
) -> Result<Json<ApiResponse<Option<LicenseInfoDto>>>, BillingError> {
    if !state.service.is_billing_admin(&user.id).await? {
        return Err(BillingError::Forbidden("license details are admin-only".into()));
    }
    let Some(eid) = state.service.resolve_enterprise_id(&user.id).await? else {
        return Ok(Json(ApiResponse::ok(None)));
    };
    Ok(Json(ApiResponse::ok(state.service.active_license(&eid).await?)))
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct LicenseRequestDto {
    request_code: String,
    instance_id: String,
    deployment_fingerprint: String,
    app_id: String,
    requested_at: i64,
    nonce: String,
}

async fn billing_license_request(
    State(state): State<OneBillingRouterState>,
    Extension(user): Extension<CurrentUser>,
) -> Result<Json<ApiResponse<LicenseRequestDto>>, BillingError> {
    if !state.service.is_billing_admin(&user.id).await? {
        return Err(BillingError::Forbidden(
            "only an admin can create a license request".into(),
        ));
    }
    let instance_id = state
        .service
        .resolve_enterprise_id(&user.id)
        .await?
        .ok_or(BillingError::EnterpriseNotFound)?;
    let app_id = dream_core_common::license_key::LICENSE_APP_ID.to_owned();
    let requested_at = now_ms();
    let nonce = uuid::Uuid::now_v7().simple().to_string();
    // The deployment's random per-install identity (billing_011), NOT anything
    // derived from the tenant — a fingerprint computable from the request code
    // itself would bind nothing. The vendor embeds it verbatim in the signed
    // license and activation compares it against this same stored value.
    let fingerprint = state.service.deployment_fingerprint().await?;
    let claims = serde_json::json!({"instanceId":instance_id,"deploymentFingerprint":fingerprint,"appId":app_id,"requestedAt":requested_at,"nonce":nonce});
    let request_code = format!(
        "ONEWORK-REQ-{}",
        base64::engine::general_purpose::URL_SAFE_NO_PAD
            .encode(serde_json::to_vec(&claims).map_err(|e| BillingError::Internal(e.to_string()))?)
    );
    Ok(Json(ApiResponse::ok(LicenseRequestDto {
        request_code,
        instance_id: claims["instanceId"].as_str().unwrap().to_owned(),
        deployment_fingerprint: claims["deploymentFingerprint"].as_str().unwrap().to_owned(),
        app_id,
        requested_at,
        nonce,
    })))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ActivateLicenseBody {
    license_key: String,
}

/// Activate a vendor-signed license key — the only way to *raise* a tier.
/// Admin-gated: it changes what the whole company is entitled to.
async fn billing_activate_license(
    State(state): State<OneBillingRouterState>,
    Extension(user): Extension<CurrentUser>,
    Json(body): Json<ActivateLicenseBody>,
) -> Result<Json<ApiResponse<PlanDto>>, BillingError> {
    if !state.service.is_billing_admin(&user.id).await? {
        return Err(BillingError::Forbidden("only an admin can activate a license".into()));
    }
    let eid = state
        .service
        .resolve_enterprise_id(&user.id)
        .await?
        .ok_or(BillingError::EnterpriseNotFound)?;
    state
        .service
        .activate_license(&eid, &body.license_key, &user.id)
        .await?;
    Ok(Json(ApiResponse::ok(state.service.plan(&eid).await?)))
}

/// The caller's company plan, or `null` for personal / standalone users.
async fn billing_plan(
    State(state): State<OneBillingRouterState>,
    Extension(user): Extension<CurrentUser>,
    headers: HeaderMap,
) -> Result<Json<ApiResponse<Option<VisiblePlanDto>>>, BillingError> {
    // C1-2 fix: a blocked machine must stop reading the model allowlist it
    // would otherwise enforce against itself. No header (older client) skips
    // the check, same fail-open posture as every other machine-agnostic
    // check in this codebase.
    let caller_machine = match classify_governance_caller(&headers) {
        GovernanceCaller::Identified(id) => Some(Some(id)),
        GovernanceCaller::UnidentifiedRemoteClient => Some(None),
        // The console never sends a machine id; see `governance_caller`.
        GovernanceCaller::BrowserSession => None,
    };
    if let Some(machine_id) = caller_machine
        && state.service.machine_blocked(&user.id, machine_id).await?
    {
        return Err(BillingError::MachineBlocked(
            "this machine has been blocked by an administrator".into(),
        ));
    }
    let Some(eid) = state.service.resolve_enterprise_id(&user.id).await? else {
        return Ok(Json(ApiResponse::ok(None)));
    };
    let billing_admin = state.service.is_billing_admin(&user.id).await?;
    Ok(Json(ApiResponse::ok(Some(
        state.service.plan(&eid).await?.for_viewer(billing_admin),
    ))))
}

#[derive(Deserialize)]
struct UsageQuery {
    /// Inclusive lower bound (ms). Defaults to 30 days ago.
    #[serde(default)]
    since: Option<i64>,
}

async fn billing_usage(
    State(state): State<OneBillingRouterState>,
    Extension(user): Extension<CurrentUser>,
    Query(q): Query<UsageQuery>,
) -> Result<Json<ApiResponse<UsageSummaryDto>>, BillingError> {
    if !state.service.is_billing_admin(&user.id).await? {
        return Err(BillingError::Forbidden("usage dashboard is admin-only".into()));
    }
    let eid = state
        .service
        .resolve_enterprise_id(&user.id)
        .await?
        .ok_or(BillingError::EnterpriseNotFound)?;
    const THIRTY_DAYS_MS: i64 = 30 * 24 * 3600 * 1000;
    let since = q.since.unwrap_or_else(|| now_ms() - THIRTY_DAYS_MS);
    Ok(Json(ApiResponse::ok(state.service.usage_summary(&eid, since).await?)))
}

/// P1-3 enterprise report (`GET /api/one/billing/enterprise-report?since=`):
/// the §1 metric list not already covered by `billing_usage` — WAU/MAU,
/// per-capita tokens, latency percentiles + trend, call success rate, and the
/// user token Top10. Admin-only, same gate as `billing_usage`: it exposes
/// per-user token rankings, which no plain member should see.
///
/// `since` scopes the spend/token/latency dimensions; WAU/MAU are fixed
/// trailing 7d/30d windows (see `enterprise_report`). Adoption rate is
/// computed by the frontend: it needs the company member count from
/// `oneAdmin.listUsers`, and billing does not cross-join one-org's tables.
async fn billing_enterprise_report(
    State(state): State<OneBillingRouterState>,
    Extension(user): Extension<CurrentUser>,
    Query(q): Query<UsageQuery>,
) -> Result<Json<ApiResponse<EnterpriseReportDto>>, BillingError> {
    // One resolution answers both questions: may this caller audit at
    // all, and how much of the company. A project-group admin is scoped
    // to their own group; a company admin is not.
    let scope = state
        .service
        .resolve_audit_scope(&user.id)
        .await?
        .ok_or_else(|| BillingError::Forbidden("enterprise report is admin-only".into()))?;
    const THIRTY_DAYS_MS: i64 = 30 * 24 * 3600 * 1000;
    let since = q.since.unwrap_or_else(|| now_ms() - THIRTY_DAYS_MS);
    Ok(Json(ApiResponse::ok(
        state.service.enterprise_report(&scope, since).await?,
    )))
}

async fn billing_key_usage(
    State(state): State<OneBillingRouterState>,
    Extension(user): Extension<CurrentUser>,
    Query(q): Query<UsageQuery>,
) -> Result<Json<ApiResponse<Vec<KeyUsageDto>>>, BillingError> {
    let scope = state
        .service
        .resolve_audit_scope(&user.id)
        .await?
        .ok_or_else(|| BillingError::Forbidden("key usage is admin-only".into()))?;
    const THIRTY_DAYS_MS: i64 = 30 * 24 * 3600 * 1000;
    let since = q.since.unwrap_or_else(|| now_ms() - THIRTY_DAYS_MS);
    Ok(Json(ApiResponse::ok(state.service.key_usage(&scope, since).await?)))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct UsageEventsQuery {
    #[serde(default)]
    since: Option<i64>,
    #[serde(default)]
    user_id: Option<String>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default = "default_page_limit")]
    limit: i64,
    #[serde(default)]
    offset: i64,
}

fn default_page_limit() -> i64 {
    50
}

/// E5 "可观测" / LLM Trace: the raw per-turn record `usage_summary`'s
/// buckets aggregate away. Admin-only, same gate as `billing_usage`.
async fn billing_usage_events(
    State(state): State<OneBillingRouterState>,
    Extension(user): Extension<CurrentUser>,
    Query(q): Query<UsageEventsQuery>,
) -> Result<Json<ApiResponse<UsageEventPageDto>>, BillingError> {
    // One resolution answers both questions: may this caller audit at
    // all, and how much of the company. A project-group admin is scoped
    // to their own group; a company admin is not.
    let scope = state
        .service
        .resolve_audit_scope(&user.id)
        .await?
        .ok_or_else(|| BillingError::Forbidden("usage events are admin-only".into()))?;
    const THIRTY_DAYS_MS: i64 = 30 * 24 * 3600 * 1000;
    let since = q.since.unwrap_or_else(|| now_ms() - THIRTY_DAYS_MS);
    Ok(Json(ApiResponse::ok(
        state
            .service
            .list_usage_events(
                &scope,
                since,
                q.user_id.as_deref(),
                q.model.as_deref(),
                q.limit,
                q.offset,
            )
            .await?,
    )))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LlmCallsQuery {
    #[serde(default)]
    since: Option<i64>,
    #[serde(default)]
    user_id: Option<String>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default = "default_page_limit")]
    limit: i64,
    #[serde(default)]
    offset: i64,
}

/// P2-5 "逐次 LLM Trace": one row per MODEL CALL (`one_llm_calls`) — finer
/// than the per-turn `usage-events` view above, because a single turn can
/// contain several model calls (tool rounds, vision delegates, retries), each
/// with its own tokens, duration, and possibly its own failure. Admin-only,
/// same gate as `billing_usage_events`.
async fn billing_llm_calls(
    State(state): State<OneBillingRouterState>,
    Extension(user): Extension<CurrentUser>,
    Query(q): Query<LlmCallsQuery>,
) -> Result<Json<ApiResponse<LlmCallPageDto>>, BillingError> {
    // One resolution answers both questions: may this caller audit at
    // all, and how much of the company. A project-group admin is scoped
    // to their own group; a company admin is not.
    let scope = state
        .service
        .resolve_audit_scope(&user.id)
        .await?
        .ok_or_else(|| BillingError::Forbidden("llm call traces are admin-only".into()))?;
    const THIRTY_DAYS_MS: i64 = 30 * 24 * 3600 * 1000;
    let since = q.since.unwrap_or_else(|| now_ms() - THIRTY_DAYS_MS);
    Ok(Json(ApiResponse::ok(
        state
            .service
            .list_llm_calls(
                &scope,
                since,
                q.user_id.as_deref(),
                q.model.as_deref(),
                q.limit,
                q.offset,
            )
            .await?,
    )))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PurgeLlmCallsBody {
    /// Delete every trace row created before this epoch-ms timestamp. Omitted
    /// → the default retention window (`LLM_CALL_RETENTION_DAYS`, 30 days).
    /// An explicit older cutoff is how a scheduled job or an admin reclaiming
    /// disk after a burst reuses the same endpoint.
    #[serde(default)]
    before_ms: Option<i64>,
}

/// P2-5 retention: delete this company's per-call trace rows older than the
/// window. Admin-only — a purge destroys diagnostic history, which is exactly
/// the kind of action that must not be invocable by a plain member.
async fn billing_purge_llm_calls(
    State(state): State<OneBillingRouterState>,
    Extension(user): Extension<CurrentUser>,
    Json(body): Json<PurgeLlmCallsBody>,
) -> Result<Json<ApiResponse<LlmCallPurgeResultDto>>, BillingError> {
    if !state.service.is_billing_admin(&user.id).await? {
        return Err(BillingError::Forbidden("llm call traces are admin-only".into()));
    }
    let eid = state
        .service
        .resolve_enterprise_id(&user.id)
        .await?
        .ok_or(BillingError::EnterpriseNotFound)?;
    let before = body
        .before_ms
        .unwrap_or_else(|| now_ms() - LLM_CALL_RETENTION_DAYS * 24 * 3600 * 1000);
    let deleted = state.service.purge_llm_calls_older_than(&eid, before).await?;
    tracing::info!(enterprise_id = %eid, deleted, "llm call trace purged");
    Ok(Json(ApiResponse::ok(LlmCallPurgeResultDto { deleted })))
}

#[derive(Deserialize)]
struct SessionsQuery {
    #[serde(default)]
    since: Option<i64>,
    #[serde(default = "default_page_limit")]
    limit: i64,
    #[serde(default)]
    offset: i64,
}

/// E5 "可观测" / 智能体会话: `one_usage_events` grouped by conversation.
/// Admin-only, same gate as `billing_usage`.
async fn billing_sessions(
    State(state): State<OneBillingRouterState>,
    Extension(user): Extension<CurrentUser>,
    Query(q): Query<SessionsQuery>,
) -> Result<Json<ApiResponse<AgentSessionPageDto>>, BillingError> {
    // One resolution answers both questions: may this caller audit at
    // all, and how much of the company. A project-group admin is scoped
    // to their own group; a company admin is not.
    let scope = state
        .service
        .resolve_audit_scope(&user.id)
        .await?
        .ok_or_else(|| BillingError::Forbidden("agent sessions are admin-only".into()))?;
    const THIRTY_DAYS_MS: i64 = 30 * 24 * 3600 * 1000;
    let since = q.since.unwrap_or_else(|| now_ms() - THIRTY_DAYS_MS);
    Ok(Json(ApiResponse::ok(
        state.service.list_sessions(&scope, since, q.limit, q.offset).await?,
    )))
}

/// Standalone metadata page for one observable agent session.
async fn billing_session_detail(
    State(state): State<OneBillingRouterState>,
    Extension(user): Extension<CurrentUser>,
    Path(conversation_id): Path<String>,
) -> Result<Json<ApiResponse<AgentSessionDetailDto>>, BillingError> {
    let scope = state
        .service
        .resolve_audit_scope(&user.id)
        .await?
        .ok_or_else(|| BillingError::Forbidden("agent sessions are admin-only".into()))?;
    let detail = state
        .service
        .get_session(&scope, &conversation_id)
        .await?
        .ok_or(BillingError::NotFound)?;
    Ok(Json(ApiResponse::ok(detail)))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ConversationCostQuery {
    conversation_id: String,
}

/// Self-scoped: any authenticated member may query the cumulative cost of
/// one of their own conversations (dream conversations have no other way
/// to surface this — see `ContextUsageIndicator`'s dream wiring). No admin
/// gate, unlike `billing_usage` above: `conversation_cost` filters by the
/// caller's own `user_id`, so there is nothing to leak.
async fn billing_conversation_cost(
    State(state): State<OneBillingRouterState>,
    Extension(user): Extension<CurrentUser>,
    Query(q): Query<ConversationCostQuery>,
) -> Result<Json<ApiResponse<ConversationCostDto>>, BillingError> {
    let estimated_cost_micros = state.service.conversation_cost(&user.id, &q.conversation_id).await?;
    Ok(Json(ApiResponse::ok(ConversationCostDto {
        conversation_id: q.conversation_id,
        estimated_cost_micros,
    })))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SetTierBody {
    tier: String,
    /// Explicit seat override; omit to use the tier default.
    #[serde(default)]
    seat_limit: Option<i64>,
}

/// Change the tier **downward** (billing-admin only). Upgrades are refused with
/// `UPGRADE_REQUIRES_LICENSE` — raising a tier requires activating a
/// vendor-signed key via `POST /api/one/billing/license`.
async fn billing_set_tier(
    State(state): State<OneBillingRouterState>,
    Extension(user): Extension<CurrentUser>,
    Json(body): Json<SetTierBody>,
) -> Result<Json<ApiResponse<PlanDto>>, BillingError> {
    if !state.service.is_billing_admin(&user.id).await? {
        return Err(BillingError::Forbidden("only an admin can change the plan".into()));
    }
    // Reject unknown tiers explicitly (Tier::parse would silently downgrade).
    if !matches!(body.tier.as_str(), "free" | "team" | "enterprise") {
        return Err(BillingError::BadRequest(format!("unknown tier: {}", body.tier)));
    }
    let eid = state
        .service
        .resolve_enterprise_id(&user.id)
        .await?
        .ok_or(BillingError::EnterpriseNotFound)?;
    state
        .service
        .set_tier(&eid, Tier::parse(&body.tier), body.seat_limit)
        .await?;
    Ok(Json(ApiResponse::ok(state.service.plan(&eid).await?)))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ModelControlBody {
    /// Rolling-30-day spend cap in USD-micros; `null` = remove the cap.
    #[serde(default)]
    cost_cap_micros: Option<i64>,
    /// Allowed model names; empty = allow all.
    #[serde(default)]
    allowed_models: Vec<String>,
}

/// Set the model-control policy (spend cap + model allowlist). Billing-admin.
async fn billing_set_model_control(
    State(state): State<OneBillingRouterState>,
    Extension(user): Extension<CurrentUser>,
    Json(body): Json<ModelControlBody>,
) -> Result<Json<ApiResponse<PlanDto>>, BillingError> {
    if !state.service.is_billing_admin(&user.id).await? {
        return Err(BillingError::Forbidden("only an admin can change model control".into()));
    }
    let eid = state
        .service
        .resolve_enterprise_id(&user.id)
        .await?
        .ok_or(BillingError::EnterpriseNotFound)?;
    state
        .service
        .set_model_control(&eid, body.cost_cap_micros, &body.allowed_models)
        .await?;
    Ok(Json(ApiResponse::ok(state.service.plan(&eid).await?)))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CheckoutBody {
    target_tier: String,
}

/// Begin an upgrade. With no payment provider configured this returns a
/// `manual` result telling the client to contact an admin.
async fn billing_checkout(
    State(state): State<OneBillingRouterState>,
    Extension(user): Extension<CurrentUser>,
    Json(body): Json<CheckoutBody>,
) -> Result<Json<ApiResponse<CheckoutResultDto>>, BillingError> {
    let eid = state
        .service
        .resolve_enterprise_id(&user.id)
        .await?
        .ok_or(BillingError::EnterpriseNotFound)?;
    Ok(Json(ApiResponse::ok(
        state.service.create_checkout(&eid, &body.target_tier),
    )))
}

/// No payment provider is installed. A future implementation must authenticate
/// the provider's signature before processing any event or changing entitlements.
async fn billing_webhook(State(_state): State<OneBillingRouterState>) -> Result<Json<ApiResponse<()>>, BillingError> {
    Err(BillingError::PaymentProviderUnavailable)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReportMediaAssetBody {
    kind: String,
    model: Option<String>,
    file_path: String,
    /// Always sent by the client; the server decides whether it is actually
    /// persisted based on the company's retention setting.
    prompt: Option<String>,
    conversation_id: Option<String>,
}

/// T8: record one generated file in the consolidated ledger. Called once per
/// asset (a multi-image job calls this N times), right after the existing
/// `/media-usage` cost report — additive, does not touch that path. No-op for
/// personal/no-company callers (enforced in the service layer).
async fn billing_report_media_asset(
    State(state): State<OneBillingRouterState>,
    Extension(user): Extension<CurrentUser>,
    Json(body): Json<ReportMediaAssetBody>,
) -> Result<Json<ApiResponse<()>>, BillingError> {
    state
        .service
        .record_media_asset(
            &user.id,
            &body.kind,
            body.model.as_deref(),
            &body.file_path,
            body.prompt.as_deref(),
            body.conversation_id.as_deref(),
        )
        .await?;
    Ok(Json(ApiResponse::ok(())))
}

#[derive(Deserialize)]
struct MediaLedgerQuery {
    kind: Option<String>,
    model: Option<String>,
    #[serde(rename = "userId")]
    user_id: Option<String>,
    since: Option<i64>,
    #[serde(rename = "promptContains")]
    prompt_contains: Option<String>,
    limit: Option<i64>,
}

/// Admin-only search over generated media assets (T8).
async fn billing_list_media_assets(
    State(state): State<OneBillingRouterState>,
    Extension(user): Extension<CurrentUser>,
    Query(q): Query<MediaLedgerQuery>,
) -> Result<Json<ApiResponse<Vec<MediaAssetDto>>>, BillingError> {
    if !state.service.is_billing_admin(&user.id).await? {
        return Err(BillingError::Forbidden("the media ledger is admin-only".into()));
    }
    let eid = state
        .service
        .resolve_enterprise_id(&user.id)
        .await?
        .ok_or(BillingError::EnterpriseNotFound)?;
    let assets = state
        .service
        .list_media_assets(
            &eid,
            MediaAssetFilters {
                kind: q.kind.as_deref(),
                model: q.model.as_deref(),
                user_id: q.user_id.as_deref(),
                since: q.since,
                prompt_contains: q.prompt_contains.as_deref(),
                limit: q.limit,
            },
        )
        .await?;
    Ok(Json(ApiResponse::ok(assets)))
}

/// Whether the company has opted into storing generation prompts (T8).
async fn billing_get_media_ledger_settings(
    State(state): State<OneBillingRouterState>,
    Extension(user): Extension<CurrentUser>,
) -> Result<Json<ApiResponse<MediaLedgerSettingsDto>>, BillingError> {
    if !state.service.is_billing_admin(&user.id).await? {
        return Err(BillingError::Forbidden("media ledger settings are admin-only".into()));
    }
    let eid = state
        .service
        .resolve_enterprise_id(&user.id)
        .await?
        .ok_or(BillingError::EnterpriseNotFound)?;
    let retain_prompts = state.service.media_ledger_retain_prompts(&eid).await?;
    Ok(Json(ApiResponse::ok(MediaLedgerSettingsDto { retain_prompts })))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SetMediaLedgerSettingsBody {
    retain_prompts: bool,
}

/// Opt the company in or out of prompt retention (T8). Admin-only — this is a
/// content-retention decision, not a member's own business.
async fn billing_set_media_ledger_settings(
    State(state): State<OneBillingRouterState>,
    Extension(user): Extension<CurrentUser>,
    Json(body): Json<SetMediaLedgerSettingsBody>,
) -> Result<Json<ApiResponse<MediaLedgerSettingsDto>>, BillingError> {
    if !state.service.is_billing_admin(&user.id).await? {
        return Err(BillingError::Forbidden("media ledger settings are admin-only".into()));
    }
    let eid = state
        .service
        .resolve_enterprise_id(&user.id)
        .await?
        .ok_or(BillingError::EnterpriseNotFound)?;
    state
        .service
        .set_media_ledger_retain_prompts(&eid, body.retain_prompts)
        .await?;
    Ok(Json(ApiResponse::ok(MediaLedgerSettingsDto {
        retain_prompts: body.retain_prompts,
    })))
}

/// Every department budget for the caller's company (T7). Admin-only, same
/// gate as the usage dashboard — a cap is spend policy, not a member's own
/// business.
async fn billing_list_department_budgets(
    State(state): State<OneBillingRouterState>,
    Extension(user): Extension<CurrentUser>,
) -> Result<Json<ApiResponse<Vec<DepartmentBudgetDto>>>, BillingError> {
    if !state.service.is_billing_admin(&user.id).await? {
        return Err(BillingError::Forbidden("department budgets are admin-only".into()));
    }
    let eid = state
        .service
        .resolve_enterprise_id(&user.id)
        .await?
        .ok_or(BillingError::EnterpriseNotFound)?;
    Ok(Json(ApiResponse::ok(
        state.service.list_department_budgets(&eid).await?,
    )))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SetDepartmentBudgetBody {
    department_id: String,
    /// `null` = remove the department-level cap.
    #[serde(default)]
    cost_cap_micros: Option<i64>,
}

/// Set (or clear) one department's spend cap. Billing-admin only. Does not
/// validate `department_id` against one-org — this crate never depends on
/// one-org (same reason `record_turn` denormalizes rather than joins); an
/// id for a department that is later renamed or removed just becomes an
/// orphaned budget row, harmless and cleanable by re-setting it.
/// Shared gate for the price table: billing admins only, scoped to their
/// company.
async fn model_price_admin_enterprise(state: &OneBillingRouterState, user_id: &str) -> Result<String, BillingError> {
    if !state.service.is_billing_admin(user_id).await? {
        return Err(BillingError::Forbidden("model prices are admin-only".into()));
    }
    state
        .service
        .resolve_enterprise_id(user_id)
        .await?
        .ok_or(BillingError::EnterpriseNotFound)
}

#[derive(Deserialize)]
struct ModelPricesQuery {
    /// Comma-separated model names the page lists (its channels' models), to
    /// get the built-in rate for each alongside the configured prices.
    #[serde(default)]
    models: Option<String>,
}

async fn billing_list_model_prices(
    State(state): State<OneBillingRouterState>,
    Extension(user): Extension<CurrentUser>,
    Query(q): Query<ModelPricesQuery>,
) -> Result<Json<ApiResponse<ModelPriceListDto>>, BillingError> {
    let eid = model_price_admin_enterprise(&state, &user.id).await?;
    let prices = state.service.list_model_prices(&eid).await?;
    let mut names: Vec<&str> = q
        .models
        .as_deref()
        .unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|m| !m.is_empty())
        .collect();
    names.extend(prices.iter().map(|p| p.model.as_str()));
    names.sort_unstable();
    names.dedup();
    let builtin = names
        .into_iter()
        .filter_map(|model| {
            dream_core_common::license::builtin_token_prices(model).map(|p| crate::models::BuiltinModelPriceDto {
                model: model.to_owned(),
                input_usd_per_mtok: p.input,
                output_usd_per_mtok: p.output,
            })
        })
        .collect();
    Ok(Json(ApiResponse::ok(ModelPriceListDto {
        prices,
        builtin,
        cny_per_usd: dream_core_common::license::CNY_PER_USD,
    })))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SetModelPriceBody {
    model: String,
    /// `USD` (default) | `CNY`: what the amounts below are in.
    #[serde(default)]
    currency: Option<String>,
    /// `token` (default) | `image` | `second` | `request`.
    #[serde(default)]
    billing_unit: Option<String>,
    /// Left blank on the console = 0, so these default rather than being required.
    #[serde(default)]
    input_usd_per_mtok: f64,
    #[serde(default)]
    output_usd_per_mtok: f64,
    #[serde(default)]
    cache_read_usd_per_mtok: Option<f64>,
    #[serde(default)]
    cache_write_usd_per_mtok: Option<f64>,
    #[serde(default)]
    unit_price_usd: f64,
    #[serde(default)]
    tier_prices_usd: Option<std::collections::HashMap<String, f64>>,
    /// `manual` (default) | `official` | `sync`.
    #[serde(default)]
    source: Option<String>,
    #[serde(default)]
    source_note: Option<String>,
}

async fn billing_set_model_price(
    State(state): State<OneBillingRouterState>,
    Extension(user): Extension<CurrentUser>,
    Json(body): Json<SetModelPriceBody>,
) -> Result<Json<ApiResponse<ModelPriceListDto>>, BillingError> {
    let eid = model_price_admin_enterprise(&state, &user.id).await?;
    let unit = match body.billing_unit.as_deref() {
        None => dream_core_common::license::BillingUnit::Token,
        Some(raw) => dream_core_common::license::BillingUnit::parse(raw)
            .ok_or_else(|| BillingError::BadRequest("billingUnit must be token, image, second or request".into()))?,
    };
    let currency = match body.currency.as_deref() {
        None => dream_core_common::license::PriceCurrency::Usd,
        Some(raw) => dream_core_common::license::PriceCurrency::parse(raw)
            .ok_or_else(|| BillingError::BadRequest("currency must be USD or CNY".into()))?,
    };
    let price = dream_core_common::license::AdminModelPrice {
        unit,
        tokens: dream_core_common::license::TokenPricesUsdPerMtok {
            input: body.input_usd_per_mtok,
            output: body.output_usd_per_mtok,
            cache_read: body.cache_read_usd_per_mtok,
            cache_write: body.cache_write_usd_per_mtok,
        },
        unit_price_usd: body.unit_price_usd,
        tiers: body.tier_prices_usd.unwrap_or_default(),
    };
    state
        .service
        .set_model_price(
            &eid,
            crate::service::ModelPriceWrite {
                model: &body.model,
                currency,
                price,
                source: body.source.as_deref().unwrap_or("manual"),
                source_note: body.source_note.as_deref().map(str::trim).filter(|n| !n.is_empty()),
            },
            &user.id,
        )
        .await?;
    Ok(Json(ApiResponse::ok(ModelPriceListDto {
        prices: state.service.list_model_prices(&eid).await?,
        builtin: Vec::new(),
        cny_per_usd: dream_core_common::license::CNY_PER_USD,
    })))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PriceLookupBody {
    models: Vec<String>,
    /// The company's own LiteLLM / relay address. Absent = reference catalog only.
    #[serde(default)]
    source_url: Option<String>,
    /// Credentials for a source behind a login. Used for this one request,
    /// never stored or logged.
    #[serde(default)]
    cookie: Option<String>,
    #[serde(default)]
    authorization: Option<String>,
    /// JSON copied from the admin's own logged-in browser. Takes the place of
    /// `source_url`: the server does not contact the source at all.
    #[serde(default)]
    catalog_json: Option<String>,
}

async fn billing_lookup_model_prices(
    State(state): State<OneBillingRouterState>,
    Extension(user): Extension<CurrentUser>,
    Json(body): Json<PriceLookupBody>,
) -> Result<Json<ApiResponse<crate::models::PriceLookupDto>>, BillingError> {
    model_price_admin_enterprise(&state, &user.id).await?;
    if body.models.is_empty() || body.models.len() > 500 {
        return Err(BillingError::BadRequest("models must hold 1 to 500 names".into()));
    }
    let auth = crate::price_catalog::FetchAuth {
        cookie: body.cookie,
        authorization: body.authorization,
    };
    let source = match (body.catalog_json.as_deref(), body.source_url.as_deref()) {
        (Some(json), _) if !json.trim().is_empty() => crate::price_catalog::LookupSource::Pasted(json),
        (_, Some(url)) => crate::price_catalog::LookupSource::Url(url),
        _ => crate::price_catalog::LookupSource::None,
    };
    Ok(Json(ApiResponse::ok(
        crate::price_catalog::lookup(&body.models, source, &auth).await,
    )))
}

#[derive(Deserialize)]
struct DeleteModelPriceQuery {
    model: String,
}

async fn billing_delete_model_price(
    State(state): State<OneBillingRouterState>,
    Extension(user): Extension<CurrentUser>,
    Query(q): Query<DeleteModelPriceQuery>,
) -> Result<Json<ApiResponse<ModelPriceListDto>>, BillingError> {
    let eid = model_price_admin_enterprise(&state, &user.id).await?;
    state.service.delete_model_price(&eid, &q.model).await?;
    Ok(Json(ApiResponse::ok(ModelPriceListDto {
        prices: state.service.list_model_prices(&eid).await?,
        builtin: Vec::new(),
        cny_per_usd: dream_core_common::license::CNY_PER_USD,
    })))
}

async fn billing_set_department_budget(
    State(state): State<OneBillingRouterState>,
    Extension(user): Extension<CurrentUser>,
    Json(body): Json<SetDepartmentBudgetBody>,
) -> Result<Json<ApiResponse<Vec<DepartmentBudgetDto>>>, BillingError> {
    if !state.service.is_billing_admin(&user.id).await? {
        return Err(BillingError::Forbidden("department budgets are admin-only".into()));
    }
    let eid = state
        .service
        .resolve_enterprise_id(&user.id)
        .await?
        .ok_or(BillingError::EnterpriseNotFound)?;
    state
        .service
        .set_department_budget(&eid, &body.department_id, body.cost_cap_micros)
        .await?;
    Ok(Json(ApiResponse::ok(
        state.service.list_department_budgets(&eid).await?,
    )))
}

#[cfg(test)]
mod tests {
    use super::is_company_channel_report;

    #[tokio::test]
    async fn license_details_are_billing_admin_only() {
        use axum::{
            Extension,
            body::Body,
            http::{Request, StatusCode},
        };
        use tower::ServiceExt;
        let db = sqlx::sqlite::SqlitePoolOptions::new()
            .connect("sqlite::memory:")
            .await
            .unwrap();
        sqlx::raw_sql("CREATE TABLE one_enterprise_members (user_id TEXT PRIMARY KEY, enterprise_id TEXT, role TEXT); CREATE TABLE one_user_org (user_id TEXT, tenant_id TEXT, role TEXT); CREATE TABLE one_active_tenant (user_id TEXT PRIMARY KEY, tenant_id TEXT); INSERT INTO one_user_org VALUES ('member', 't', 'member'), ('auditor', 't', 'auditor'), ('org-admin', 't', 'org_admin'), ('system', 't', 'system_admin');").execute(&db).await.unwrap();
        let service = std::sync::Arc::new(crate::service::BillingService::new(
            dream_core_db::DbPool::Sqlite(db.clone()),
            std::sync::Arc::new(crate::service::ManualBillingProvider),
        ));
        let router = super::one_billing_routes(crate::state::OneBillingRouterState::new(service));
        for (id, expected) in [
            ("member", StatusCode::FORBIDDEN),
            ("auditor", StatusCode::FORBIDDEN),
            ("org-admin", StatusCode::FORBIDDEN),
            ("system", StatusCode::OK),
        ] {
            let user = dream_core_auth::CurrentUser {
                id: id.into(),
                username: id.into(),
                ..dream_core_auth::CurrentUser::local_default()
            };
            let response = router
                .clone()
                .layer(Extension(user))
                .oneshot(Request::get("/api/one/billing/license").body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(response.status(), expected, "role {id}");
        }
        // A company administrator is allowed independently of project-group role.
        sqlx::query("INSERT INTO one_enterprise_members VALUES ('member', 'ent', 'admin')")
            .execute(&db)
            .await
            .unwrap();
        sqlx::raw_sql("CREATE TABLE one_enterprise_license (enterprise_id TEXT PRIMARY KEY, tier TEXT); CREATE TABLE one_license_activation (license_id TEXT, enterprise_id TEXT, license_key TEXT, activated_at INTEGER);").execute(&db).await.unwrap();
        let user = dream_core_auth::CurrentUser {
            id: "member".into(),
            username: "member".into(),
            ..dream_core_auth::CurrentUser::local_default()
        };
        let response = router
            .layer(Extension(user))
            .oneshot(Request::get("/api/one/billing/license").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn unconfigured_webhook_is_explicitly_unavailable() {
        use axum::{
            Router,
            body::Body,
            http::{Request, StatusCode},
        };
        use http_body_util::BodyExt;
        use tower::ServiceExt;
        let db = sqlx::sqlite::SqlitePoolOptions::new()
            .connect("sqlite::memory:")
            .await
            .unwrap();
        let service = std::sync::Arc::new(crate::service::BillingService::new(
            dream_core_db::DbPool::Sqlite(db),
            std::sync::Arc::new(crate::service::ManualBillingProvider),
        ));
        let router = Router::new()
            .route("/webhook", axum::routing::post(super::billing_webhook))
            .with_state(crate::state::OneBillingRouterState::new(service));
        let response = router
            .oneshot(
                Request::post("/webhook")
                    .body(Body::from("untrusted payment payload"))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_IMPLEMENTED);
        let body = response.into_body().collect().await.unwrap().to_bytes();
        assert!(String::from_utf8_lossy(&body).contains("PAYMENT_PROVIDER_UNAVAILABLE"));
    }

    /// A client report's cache traffic has to reach the cost, not only the
    /// per-call trace: the usage ledger is what the user ranking, the cost
    /// trend and the spend cap are computed from.
    #[tokio::test]
    async fn client_usage_costs_cache_traffic() {
        use axum::{
            Extension,
            body::Body,
            http::{Request, StatusCode},
        };
        use tower::ServiceExt;
        let db = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        crate::migrate::tests::one_enterprise_tables(&db).await;
        crate::migrate::run_one_billing_migrations(&dream_core_db::DbPool::Sqlite(db.clone()))
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO one_enterprise_members (user_id, enterprise_id, role, joined_at, updated_at)              VALUES ('member', 'ent', 'member', 0, 0)",
        )
        .execute(&db)
        .await
        .unwrap();
        let service = std::sync::Arc::new(crate::service::BillingService::new(
            dream_core_db::DbPool::Sqlite(db.clone()),
            std::sync::Arc::new(crate::service::ManualBillingProvider),
        ));
        let router = super::one_billing_routes(crate::state::OneBillingRouterState::new(service));
        let user = dream_core_auth::CurrentUser {
            id: "member".into(),
            username: "member".into(),
            ..dream_core_auth::CurrentUser::local_default()
        };
        let body = r#"{"model":"deepseek-chat","channelId":"local1","inputTokens":1000,"outputTokens":2000,"cacheReadTokens":1000000,"cacheWriteTokens":4000}"#;
        let response = router
            .layer(Extension(user))
            .oneshot(
                Request::post("/api/one/billing/client-usage")
                    .header("content-type", "application/json")
                    .body(Body::from(body))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);

        let (total, cost): (i64, i64) =
            sqlx::query_as("SELECT total_tokens, estimated_cost_micros FROM one_usage_events WHERE user_id = 'member'")
                .fetch_one(&db)
                .await
                .unwrap();
        assert_eq!(total, 3_000, "cache traffic is not extra volume");
        // Built-in deepseek rate: 1000*0.5 + 2000*1.5 + 1000000*0.05 + 4000*0.5.
        assert_eq!(cost, 55_500);
        let (read, write): (i64, i64) =
            sqlx::query_as("SELECT cache_read_tokens, cache_write_tokens FROM one_llm_calls WHERE user_id = 'member'")
                .fetch_one(&db)
                .await
                .unwrap();
        assert_eq!((read, write), (1_000_000, 4_000));
    }

    /// The dedup contract of P2-1, pinned: only the `prov_chan_` prefix (the
    /// managed-provider id form the model proxy meters authoritatively) may
    /// suppress a client report — a personal provider id that merely
    /// CONTAINS the substring, or a NULL one, is exactly the traffic this
    /// endpoint exists to record.
    #[test]
    fn only_managed_provider_ids_count_as_company_channel_reports() {
        assert!(is_company_channel_report(Some("prov_chan_abc123")));
        assert!(is_company_channel_report(Some("prov_chan_")));
        assert!(!is_company_channel_report(None));
        assert!(!is_company_channel_report(Some("prov_local_key")));
        assert!(!is_company_channel_report(Some("my prov_chan_ nickname")));
        assert!(!is_company_channel_report(Some("provider-2")));
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ConversationAuditRequestBody {
    target_user_id: String,
    /// The conversation id the admin wants. For a client-mode member this
    /// is their LOCAL conversation id; the uploaded snapshot reuses it.
    conversation_id: String,
}

/// Admin: request the content of a member conversation (on_demand tier).
async fn billing_request_conversation_upload(
    State(state): State<OneBillingRouterState>,
    Extension(user): Extension<CurrentUser>,
    Json(body): Json<ConversationAuditRequestBody>,
) -> Result<Json<ApiResponse<()>>, BillingError> {
    state
        .service
        .request_conversation_upload(&user.id, &body.target_user_id, &body.conversation_id)
        .await?;
    Ok(Json(ApiResponse::ok(())))
}

/// Member: the admin content requests awaiting this client (the poll the
/// 5-minute sync loop piggybacks on).
async fn billing_my_audit_requests(
    State(state): State<OneBillingRouterState>,
    Extension(user): Extension<CurrentUser>,
) -> Result<Json<ApiResponse<Vec<ConversationAuditRequestDto>>>, BillingError> {
    Ok(Json(ApiResponse::ok(
        state.service.list_my_conversation_audit_requests(&user.id).await?,
    )))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ConversationAuditFulfilBody {
    #[serde(default)]
    name: Option<String>,
    messages: Vec<AuditMessageInput>,
}

/// Member: fulfil a request by uploading the conversation snapshot.
async fn billing_fulfil_audit_request(
    State(state): State<OneBillingRouterState>,
    Extension(user): Extension<CurrentUser>,
    Path(request_id): Path<String>,
    Json(body): Json<ConversationAuditFulfilBody>,
) -> Result<Json<ApiResponse<()>>, BillingError> {
    state
        .service
        .fulfil_conversation_audit_request(
            &user.id,
            &request_id,
            body.name.as_deref().unwrap_or("Uploaded conversation"),
            &body.messages,
        )
        .await?;
    Ok(Json(ApiResponse::ok(())))
}

/// Admin: read one member conversation's content. Every call writes a
/// `billing.conversation.read` audit row (who/when/whose) — the audit
/// capability is itself audited.
async fn billing_audit_read_conversation(
    State(state): State<OneBillingRouterState>,
    Extension(user): Extension<CurrentUser>,
    Path(conversation_id): Path<String>,
) -> Result<Json<ApiResponse<AuditedConversationDto>>, BillingError> {
    Ok(Json(ApiResponse::ok(
        state
            .service
            .audit_read_conversation(&user.id, &conversation_id)
            .await?,
    )))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SyncQuestionsBody {
    questions: Vec<crate::service::ConversationQuestionInput>,
}

/// Member: store the questions typed since the last sync.
async fn billing_sync_questions(
    State(state): State<OneBillingRouterState>,
    Extension(user): Extension<CurrentUser>,
    Json(body): Json<SyncQuestionsBody>,
) -> Result<Json<ApiResponse<()>>, BillingError> {
    state
        .service
        .record_conversation_questions(&user.id, &body.questions)
        .await?;
    Ok(Json(ApiResponse::ok(())))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ConversationQuestionsQuery {
    /// Whose conversation: ids are minted per member.
    user_id: String,
}

/// Member: apply one batch of this device's changes.
async fn billing_sync_member_content(
    State(state): State<OneBillingRouterState>,
    Extension(user): Extension<CurrentUser>,
    Json(body): Json<MemberContentSync>,
) -> Result<Json<ApiResponse<MemberContentSyncResult>>, BillingError> {
    Ok(Json(ApiResponse::ok(
        state.service.sync_member_content(&user.id, &body).await?,
    )))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MemberDeviceQuery {
    device_id: String,
}

/// Member: what the server already holds for this device.
async fn billing_member_content_state(
    State(state): State<OneBillingRouterState>,
    Extension(user): Extension<CurrentUser>,
    axum::extract::Query(query): axum::extract::Query<MemberDeviceQuery>,
) -> Result<Json<ApiResponse<MemberContentState>>, BillingError> {
    Ok(Json(ApiResponse::ok(
        state.service.member_content_state(&user.id, &query.device_id).await?,
    )))
}

/// Admin: members' knowledge documents or memory notes, without their text.
async fn billing_audit_list_member_content(
    State(state): State<OneBillingRouterState>,
    Extension(user): Extension<CurrentUser>,
    axum::extract::Query(query): axum::extract::Query<MemberContentQuery>,
) -> Result<Json<ApiResponse<MemberContentPage>>, BillingError> {
    Ok(Json(ApiResponse::ok(
        state.service.list_member_content(&user.id, &query).await?,
    )))
}

/// Admin: one item's text.
async fn billing_audit_read_member_content(
    State(state): State<OneBillingRouterState>,
    Extension(user): Extension<CurrentUser>,
    Path((origin, item_id)): Path<(String, String)>,
) -> Result<Json<ApiResponse<MemberContentDetail>>, BillingError> {
    Ok(Json(ApiResponse::ok(
        state.service.read_member_content(&user.id, &origin, &item_id).await?,
    )))
}

/// Admin: what one member asked in one conversation.
async fn billing_audit_list_questions(
    State(state): State<OneBillingRouterState>,
    Extension(user): Extension<CurrentUser>,
    Path(conversation_id): Path<String>,
    axum::extract::Query(query): axum::extract::Query<ConversationQuestionsQuery>,
) -> Result<Json<ApiResponse<crate::service::ConversationQuestionsDto>>, BillingError> {
    Ok(Json(ApiResponse::ok(
        state
            .service
            .audit_list_questions(&user.id, &query.user_id, &conversation_id)
            .await?,
    )))
}
