//! DTOs for the billing plane. camelCase on the wire.

use serde::Serialize;

use crate::license_key::{LicenseModuleGrant, ModuleAccess, classify_module_access, classify_path_access};

/// Whether a feature is included in the current plan.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EntitlementDto {
    pub feature: String,
    pub allowed: bool,
}

/// The caller's company plan: tier, seat usage, and per-feature entitlements.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanDto {
    pub enterprise_id: String,
    pub tier: String,
    /// `free`, `official`, or `unofficial`. Unofficial means a paid tier row
    /// exists without a valid, matching signed grant; effective tier is free.
    pub license_status: String,
    pub signature_verified: bool,
    pub verified_at: i64,
    /// ACTIVE (governed, billable) seats only — what `seat_limit` actually
    /// caps. Does not include `seat_pending`.
    pub seat_used: i64,
    /// `null` = unlimited.
    pub seat_limit: Option<i64>,
    /// Members who logged in while the plan was full: they exist (so they can
    /// be denied rather than mistaken for personal users) but hold no seat and
    /// are blocked from every send. Not counted in `seat_used`; a plan upgrade
    /// or freeing a seat promotes them on their next login (T6-4).
    pub seat_pending: i64,
    pub expires_at: Option<i64>,
    pub entitlements: Vec<EntitlementDto>,
    /// P1-2 model control: rolling-30-day spend cap (USD-micros); `null` = no cap.
    pub cost_cap_micros: Option<i64>,
    /// Estimated spend this budget window (USD-micros).
    pub cost_used_micros: i64,
    /// Allowed model names; empty = all allowed.
    pub allowed_models: Vec<String>,
}

/// Member-facing capabilities. Enterprise billing and license details are admin-only.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MemberPlanDto {
    pub enterprise_id: String,
    pub entitlements: Vec<EntitlementDto>,
    pub allowed_models: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(untagged)]
pub enum VisiblePlanDto {
    Admin(PlanDto),
    Member(MemberPlanDto),
}

impl PlanDto {
    pub fn for_viewer(self, billing_admin: bool) -> VisiblePlanDto {
        if billing_admin {
            VisiblePlanDto::Admin(self)
        } else {
            VisiblePlanDto::Member(MemberPlanDto {
                enterprise_id: self.enterprise_id,
                entitlements: self.entitlements,
                allowed_models: self.allowed_models,
            })
        }
    }
}

/// The vendor-signed license currently backing this company's plan.
///
/// Shown in the admin UI so an operator can confirm what was purchased, for
/// whom, and when it lapses. `expired` is computed server-side so the client
/// never has to reason about clock skew.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LicenseInfoDto {
    pub license_id: String,
    pub customer: String,
    pub tier: String,
    /// `null` = the tier's default seat cap.
    pub seats: Option<i64>,
    /// `null` = perpetual.
    pub expires_at: Option<i64>,
    pub activated_at: i64,
    pub expired: bool,
    pub signature_verified: bool,
    pub verified_at: i64,

    // --- E4: quotas beyond seats, mirroring `LicensePayload`. `null` = unlimited. ---
    pub tenant_cap: Option<i64>,
    pub agent_node_cap: Option<i64>,
    pub cpu_cores_cap: Option<i64>,
    pub memory_mb_cap: Option<i64>,
    /// Empty = no per-module restriction configured — see
    /// `LicensePayload::module_authorized`'s doc comment for what that means.
    pub modules: Vec<LicenseModuleGrant>,
    pub serial: Option<String>,
    pub app_id: Option<String>,
    pub file_name: Option<String>,
    /// The installation fingerprint the license was request-bound to, `null`
    /// on legacy licenses. Read back so the admin UI can show what the
    /// activation matched against.
    pub deployment_fingerprint: Option<String>,
}

impl LicenseInfoDto {
    /// Mirrors `LicensePayload::module_authorized` — same shared
    /// `classify_module_access`, applied only to claims recovered from the
    /// signature-verified envelope.
    pub fn classify_module_access(&self, module: &str, now_ms: i64) -> ModuleAccess {
        if self.expired {
            return ModuleAccess::Expired;
        }
        classify_module_access(&self.modules, module, now_ms)
    }

    /// Path-level counterpart (P1-10 per-page granularity) — see
    /// `license_key::classify_path_access` for the entry shapes and the
    /// `"/admin/*"` whole-plane back-compat rule.
    pub fn classify_path_access(&self, request_path: &str, now_ms: i64) -> ModuleAccess {
        if self.expired {
            return ModuleAccess::Expired;
        }
        classify_path_access(&self.modules, request_path, now_ms)
    }
}

/// One aggregation bucket (by user, by model, by channel, or by day).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageBucketDto {
    /// The bucket key: a user id, a model name, or a `YYYY-MM-DD` day.
    pub key: String,
    pub turns: i64,
    pub total_tokens: i64,
    pub estimated_cost_micros: i64,
    /// The member's current department, set on the by-user buckets only and
    /// absent when nothing records one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub department: Option<String>,
}

/// One member's usage of one model through one channel: the detail the
/// per-dimension buckets are rolled up from, so a report can show them in one
/// table.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageBreakdownDto {
    pub user_id: String,
    /// The member's current department, absent when nothing records one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub department: Option<String>,
    /// `"unknown"` when the row recorded no model.
    pub model: String,
    /// Raw `providers.id`, as in `by_channel`; `"unknown"` when absent.
    pub channel: String,
    pub turns: i64,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub total_tokens: i64,
    pub estimated_cost_micros: i64,
}

/// Usage dashboard payload for a company over a time range.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageSummaryDto {
    pub since: i64,
    pub total_turns: i64,
    pub total_tokens: i64,
    pub estimated_cost_micros: i64,
    pub by_user: Vec<UsageBucketDto>,
    pub by_model: Vec<UsageBucketDto>,
    /// Bucket key is the raw `providers.id` that served the turn
    /// (`prov_chan_<channel_id>` for enterprise channels); `"unknown"` covers
    /// historical rows and sources with no provider id. No join against the
    /// channel registry here — the frontend strips the `prov_chan_` prefix and
    /// resolves display names via the devops channel registry.
    pub by_channel: Vec<UsageBucketDto>,
    pub by_day: Vec<UsageBucketDto>,
    /// Bucket key `"unassigned"` covers members with no department (T7).
    pub by_department: Vec<UsageBucketDto>,
    /// Member x model x channel, largest first, capped at
    /// `USAGE_BREAKDOWN_LIMIT` rows.
    pub breakdown: Vec<UsageBreakdownDto>,
    /// Whether `breakdown` was cut at that cap.
    pub breakdown_truncated: bool,
    /// How many media generations in this window were metered at zero because
    /// nothing priced them.
    ///
    /// Surfaced rather than papered over with an invented rate: a zero-cost call
    /// consumes none of the spend cap, so the cap quietly stops binding for that
    /// model. The built-in rate table matches on model name and a gateway with
    /// its own naming — the common case — misses every entry. The fix is for an
    /// admin to enter a unit price, and they can only do that if they know.
    pub unpriced_media_calls: i64,
    /// The models behind `unpriced_media_calls`, so the admin knows exactly
    /// which ones need a price rather than having to hunt.
    pub unpriced_media_models: Vec<String>,
}

/// Cumulative estimated spend for one conversation, across every backend
/// (ACP and dream both write `one_usage_events` rows via `record_turn`).
/// Self-scoped: any authenticated member can query their own conversation's
/// cost, not just billing admins.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConversationCostDto {
    pub conversation_id: String,
    pub estimated_cost_micros: i64,
}

/// One `one_usage_events` row (E5 "可观测" / LLM Trace), verbatim — the
/// per-call-shaped record `usage_summary`'s buckets aggregate away. Carries
/// no prompt/response content: this table was never storing message text in
/// the first place (see `BillingUsageRecorder` — it takes token counts, not
/// text), so surfacing it raises no new privacy question, only whichever one
/// already existed for the aggregate view.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageEventDto {
    pub id: String,
    pub user_id: String,
    pub conversation_id: Option<String>,
    pub model: Option<String>,
    /// Raw `providers.id` that served the turn (`prov_chan_<channel_id>` for
    /// enterprise channels); `None` for historical rows and sources with no
    /// provider id — the frontend renders those as personal/other, not NULL.
    pub channel_id: Option<String>,
    pub input_tokens: Option<i64>,
    pub output_tokens: Option<i64>,
    pub total_tokens: Option<i64>,
    pub estimated_cost_micros: i64,
    pub created_at: i64,
}

/// A page of `UsageEventDto` plus the total row count matching the filter,
/// so the admin UI can paginate without a second round trip to count.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageEventPageDto {
    pub events: Vec<UsageEventDto>,
    pub total: i64,
}

/// One `one_llm_calls` row (P2-5 "逐次 LLM Trace") — one MODEL CALL, finer
/// than the one-row-per-turn `UsageEventDto`: a single turn can contain
/// several model calls (tool rounds, vision delegates, retries), each with its
/// own tokens, duration, and possibly its own failure. Like `UsageEventDto`,
/// this carries no prompt/response content — only counts, timing, and a
/// failure reason.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LlmCallDto {
    pub id: String,
    pub user_id: String,
    pub conversation_id: Option<String>,
    pub model: Option<String>,
    /// Where the call's shape came from: `acp`, `dream_engine`, `direct_cli`.
    pub provider: Option<String>,
    /// The tool round this call belonged to, when it was one.
    pub tool_name: Option<String>,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub cache_read_tokens: i64,
    pub cache_write_tokens: i64,
    pub request_id: Option<String>,
    pub user_ip: Option<String>,
    pub credential_key_id: Option<String>,
    pub duration_ms: Option<i64>,
    /// `null` = the call succeeded; otherwise why it failed.
    pub error: Option<String>,
    pub created_at: i64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KeyUsageDto {
    pub credential_key_id: String,
    pub calls: i64,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub cache_read_tokens: i64,
    pub cache_write_tokens: i64,
    pub last_used_at: i64,
}

/// A page of `LlmCallDto` plus the total row count matching the filter — same
/// pagination shape as `UsageEventPageDto` so the admin UI reuses one page
/// component for both granularities.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LlmCallPageDto {
    pub calls: Vec<LlmCallDto>,
    pub total: i64,
}

/// Confirmation of a retention purge: how many rows the delete removed.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LlmCallPurgeResultDto {
    pub deleted: u64,
}

/// One day of the P1-3 enterprise report's latency trend: that day's P50/P95
/// over the measured `one_llm_calls.duration_ms` rows, in ms.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LatencyTrendPointDto {
    /// `YYYY-MM-DD`, UTC (same bucketing as `usage_summary`'s `by_day`).
    pub day: String,
    pub p50: i64,
    pub p95: i64,
    /// How many measured calls this day's percentiles were computed from, so
    /// the frontend can render quiet-day noise as such instead of as fact.
    pub samples: i64,
}

/// One row of the enterprise report's "user token Top10".
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TopUserDto {
    /// Opaque — same posture as `DepartmentBudgetDto.department_id`: this
    /// crate does not depend on one-org, so display-name resolution is the
    /// admin frontend's job.
    pub user_id: String,
    pub total_tokens: i64,
    pub estimated_cost_micros: i64,
    /// Same value as [`UsageBucketDto::department`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub department: Option<String>,
}

/// P1-3 enterprise report: the §1 metric list that is NOT already covered by
/// `usage_summary` (that endpoint owns by-user / by-model / by-channel /
/// by-day / by-department buckets; the frontend report page calls both and
/// never double-fetches a dimension).
///
/// Adoption rate is deliberately NOT computed here: the denominator is the
/// company's member count, which lives in `one_user_org` (one-enterprise /
/// one-org), and billing must not cross-join another crate's tables. Same
/// precedent as the channel dimension (P1-4): the backend ships the honest
/// numerators (`wau`, `mau`), the frontend fetches the member count via
/// `oneAdmin.listUsers` and divides.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EnterpriseReportDto {
    pub since: i64,
    /// DISTINCT users with at least one usage event in the trailing 7 days
    /// (fixed window from now, independent of `since`).
    pub wau: i64,
    /// Same, trailing 30 days.
    pub mau: i64,
    /// Window tokens / window active users; 0 when nobody was active (no
    /// invented per-user average from an empty set).
    pub avg_tokens_per_user: f64,
    /// P50 of `one_llm_calls.duration_ms` in the window. `null` when fewer
    /// than [`crate::service::MIN_LATENCY_SAMPLES`] measured calls exist —
    /// too small a sample to claim a distribution.
    pub latency_p50: Option<i64>,
    /// P95, same sample-size rule as `latency_p50`.
    pub latency_p95: Option<i64>,
    /// Per-day P50/P95 over the window's measured rows. Days with no calls
    /// are absent (the frontend renders the gap, not a zero).
    pub latency_trend: Vec<LatencyTrendPointDto>,
    /// Share of window `one_llm_calls` rows with `error IS NULL`, as a
    /// fraction [0, 1]. 口径: this is a "model call completed without error"
    /// rate — the §1 "工具成功率目标 ≥95%" KPI is approximated by it, since
    /// per-TOOL success is not recorded anywhere yet. `null` when the window
    /// has zero calls (no rate exists to report).
    pub tool_success_rate: Option<f64>,
    /// Top 10 users by window total tokens (DESC).
    pub top_users: Vec<TopUserDto>,
    /// Window `one_llm_calls` row count.
    pub llm_call_count: i64,
    /// Window rows with a non-NULL `error`.
    pub llm_error_count: i64,
}

/// One agent session (E5 "可观测" / 智能体会话), derived purely from
/// `one_usage_events` grouped by `conversation_id` — no new capture
/// mechanism, and (same reasoning as `UsageEventDto`) no message content:
/// only what was already being recorded per turn.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentSessionDto {
    pub conversation_id: String,
    pub user_id: String,
    /// Every distinct model used across this conversation's recorded turns.
    pub models: Vec<String>,
    pub turn_count: i64,
    pub total_tokens: i64,
    pub estimated_cost_micros: i64,
    pub first_seen_at: i64,
    pub last_seen_at: i64,
    /// How many of the member's own questions have been synced for it. The text
    /// is only served by the audited read.
    pub question_count: i64,
}

/// A page of `AgentSessionDto` plus the total session count matching the
/// filter.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentSessionPageDto {
    pub sessions: Vec<AgentSessionDto>,
    pub total: i64,
}

/// Full metadata for one observable agent session. Message content remains
/// behind the existing audited-conversation endpoint; this DTO is safe to
/// load when opening a standalone detail page.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentSessionDetailDto {
    pub session: AgentSessionDto,
    pub models: Vec<String>,
    pub usage_event_ids: Vec<String>,
}

/// One department's spend cap and usage this window (T7). `department_id` is
/// opaque here — one-billing does not depend on one-org, so it never resolves
/// a name; the caller (an admin UI that already fetched the department list
/// for its own tree view) joins by id.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DepartmentBudgetDto {
    pub department_id: String,
    /// `null` = no department-level cap (only the company-wide one, if any,
    /// applies to this department's members).
    pub cost_cap_micros: Option<i64>,
    /// Estimated spend this budget window (USD-micros), same rolling window
    /// as the company-level figure.
    pub cost_used_micros: i64,
}

/// One model the company has priced (admin price table). Token prices are USD
/// per million tokens (`None` cache prices default from the input price at
/// costing time: hits 10%, writes 100%); image / video / per-request models
/// carry `unit_price_usd` per image / second of output / request instead, with
/// optional per-resolution overrides in `tier_prices_usd`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelPriceDto {
    pub model: String,
    /// `token` | `image` | `second` | `request`.
    pub billing_unit: String,
    /// `USD` | `CNY`: the currency every amount below is in.
    pub currency: String,
    pub input_usd_per_mtok: f64,
    pub output_usd_per_mtok: f64,
    pub cache_read_usd_per_mtok: Option<f64>,
    pub cache_write_usd_per_mtok: Option<f64>,
    pub unit_price_usd: f64,
    pub tier_prices_usd: std::collections::HashMap<String, f64>,
    /// `manual` | `official` (public reference catalog) | `sync` (company source).
    pub source: String,
    pub source_note: Option<String>,
    pub updated_by: String,
    pub updated_at: i64,
}

/// What the built-in rate table charges for a model the admin has not
/// priced — shown beside it so the admin sees the estimate they would be
/// replacing, or that there is none (the model then costs nothing and no
/// spend cap can see it).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BuiltinModelPriceDto {
    pub model: String,
    pub input_usd_per_mtok: f64,
    pub output_usd_per_mtok: f64,
}

/// A price a source states for a model, in the price table's own units.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PriceSuggestionDto {
    pub billing_unit: String,
    pub input_usd_per_mtok: f64,
    pub output_usd_per_mtok: f64,
    pub cache_read_usd_per_mtok: Option<f64>,
    pub cache_write_usd_per_mtok: Option<f64>,
    pub unit_price_usd: f64,
}

/// What a price lookup found for one model.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PriceLookupItemDto {
    pub model: String,
    pub found: bool,
    /// `custom` (the company's own source) or `official` (public reference catalog).
    pub source: Option<String>,
    /// The catalog entry the model matched.
    pub matched_key: Option<String>,
    /// False when it matched only after ignoring a snapshot / date suffix.
    pub exact: bool,
    pub price: Option<PriceSuggestionDto>,
}

/// Result of a price lookup against the company's source and/or the public
/// reference catalog. Statuses: custom `unused|ok|auth_required|failed`,
/// official `unused|ok|failed`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PriceLookupDto {
    pub items: Vec<PriceLookupItemDto>,
    pub custom_status: String,
    pub custom_message: Option<String>,
    pub custom_from: Option<String>,
    /// With `auth_required`: the JSON endpoints that exist but want a login, for the
    /// admin to open in their own (logged-in) browser.
    pub custom_auth_urls: Vec<String>,
    pub official_status: String,
    pub official_message: Option<String>,
}

/// The admin price page's data: every priced model, plus the built-in rate
/// for each name the page asked about that the table knows.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelPriceListDto {
    pub prices: Vec<ModelPriceDto>,
    pub builtin: Vec<BuiltinModelPriceDto>,
    /// The fixed rate RMB prices are costed at: yuan per US dollar.
    pub cny_per_usd: f64,
}

/// One generated media asset, for the T8 consolidated ledger.
///
/// One row per FILE, not per generation job — a job that produces 4 images
/// is 4 rows here, each individually findable.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaAssetDto {
    pub id: String,
    pub user_id: String,
    /// Opaque, same reasoning as `DepartmentBudgetDto.department_id` — this
    /// crate does not depend on one-org, so it never resolves a name.
    pub department_id: Option<String>,
    pub conversation_id: Option<String>,
    /// "image" | "video"
    pub kind: String,
    pub model: Option<String>,
    pub file_path: String,
    /// `null` unless the company has opted into prompt retention. Enforced
    /// server-side at write time — see `billing_005_media_ledger.sql`.
    pub prompt: Option<String>,
    pub created_at: i64,
}

/// Whether a company has opted into storing generation prompts in the
/// media ledger. Off by default: recording what people typed is a
/// content-retention decision, not something this product assumes for them.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaLedgerSettingsDto {
    pub retain_prompts: bool,
}

/// Result of a checkout attempt. Real payment is not wired: the manual provider
/// returns `manual`, telling the client to contact an admin for provisioning.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckoutResultDto {
    /// `manual` (no payment provider configured) or `redirect` (a real provider
    /// returned a URL).
    pub status: String,
    pub message: String,
    pub checkout_url: Option<String>,
}
