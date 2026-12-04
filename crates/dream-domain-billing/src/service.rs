//! Billing-plane business logic: license tier, seat enforcement, usage
//! metering, and the (stubbed) payment provider.
//!
//! License attaches to an SSO company (`one_enterprises`). A user's company is
//! resolved from `one_enterprise_members`. Personal / standalone users have no
//! company row → not in the billing system (every check is permissive, seats
//! uncounted, usage recorded with a NULL enterprise). This is the red line.

use std::collections::HashMap;
use std::sync::Arc;

use dream_core_common::license::{
    AdminModelPrice, BillingUnit, Feature, PriceCurrency, Tier, TokenPricesUsdPerMtok, TokenUsage,
    estimate_cost_with_cache_micros, estimate_media_cost_micros, tier_allows, tier_seat_limit,
};
use dream_core_common::{generate_prefixed_id, now_ms, snapshot_conversation_id};
use dream_core_db::{DbPool, day_bucket_expr, db_params};

use crate::error::BillingError;
use crate::models::{
    AgentSessionDetailDto, AgentSessionDto, AgentSessionPageDto, CheckoutResultDto, DepartmentBudgetDto,
    EnterpriseReportDto, EntitlementDto, KeyUsageDto, LatencyTrendPointDto, LicenseInfoDto, LlmCallDto, LlmCallPageDto,
    MediaAssetDto, ModelPriceDto, PlanDto, TopUserDto, UsageBreakdownDto, UsageBucketDto, UsageEventDto,
    UsageEventPageDto, UsageSummaryDto,
};

/// Pluggable payment backend. The default `ManualBillingProvider` is a stub
/// (no real payments); a real Stripe/… provider can drop in later without
/// touching callers.
pub trait BillingProvider: Send + Sync {
    /// Begin a checkout for `target_tier`. The stub returns a `manual` result.
    fn create_checkout(&self, enterprise_id: &str, target_tier: &str) -> CheckoutResultDto;
    fn name(&self) -> &'static str;
}

/// No payment provider configured: upgrades are provisioned manually by an
/// admin (`PUT /tier`). Structurally present so real payment is a drop-in.
pub struct ManualBillingProvider;

impl BillingProvider for ManualBillingProvider {
    fn create_checkout(&self, _enterprise_id: &str, _target_tier: &str) -> CheckoutResultDto {
        CheckoutResultDto {
            status: "manual".to_owned(),
            message: "No payment provider is configured. Contact your administrator to provision this plan.".to_owned(),
            checkout_url: None,
        }
    }

    fn name(&self) -> &'static str {
        "manual"
    }
}

/// One proxied model call, as the enterprise model proxy saw it — the input
/// to [`BillingService::record_metered_turn`]. `input_tokens` is FRESH input
/// (the proxy subtracts cache hits back out of OpenAI-style `prompt_tokens`).
#[derive(Clone, Copy)]
pub struct MeteredTurn<'a> {
    pub user_id: &'a str,
    pub conversation_id: Option<&'a str>,
    pub model: Option<&'a str>,
    pub channel_id: Option<&'a str>,
    pub input_tokens: Option<i64>,
    pub output_tokens: Option<i64>,
    pub cache_read_tokens: i64,
    pub cache_write_tokens: i64,
    /// The model name the caller asked for, when it differs from `model`
    /// (the proxy records the name the upstream echoed, often a dated
    /// snapshot). Tried first when looking the price up: it is the name an
    /// administrator listed on the channel and priced.
    pub requested_model: Option<&'a str>,
}

/// One price-table write: which model, what it costs and where the figure came
/// from (`manual` | `official` | `sync`), plus a note naming the catalog entry.
pub struct ModelPriceWrite<'a> {
    pub model: &'a str,
    /// The currency `price`'s amounts are in.
    pub currency: PriceCurrency,
    pub price: AdminModelPrice,
    pub source: &'a str,
    pub source_note: Option<&'a str>,
}

/// One completed MODEL CALL, as reported for the per-call LLM trace (P2-5).
/// Finer than one agent turn: a single turn can contain several model calls
/// (tool rounds, vision delegates, error retries), each billed and timed on
/// its own.
///
/// A struct rather than a positional argument list, same reason as
/// [`MediaUsage`]: nine mostly-primitive values, several of them `Option`al,
/// so a mis-ordered call site would compile and silently mis-attribute the
/// trace.
///
/// Tenancy is deliberately NOT a field: the hot path (ai-agent) knows only the
/// `user_id` — resolving the enterprise (and dropping personal users) is
/// billing's job, done inside [`BillingService::record_llm_call`]. Same split
/// as `record_media_asset`. `id` and `created_at` are stamped here too.
#[derive(Debug, Clone)]
pub struct NewLlmCall {
    pub user_id: String,
    pub conversation_id: Option<String>,
    pub model: Option<String>,
    /// Where the call's shape came from: `acp` / `dream_engine` / `direct_cli`.
    pub provider: Option<String>,
    /// The tool round this call belonged to, when it was one.
    pub tool_name: Option<String>,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub cache_read_tokens: i64,
    pub cache_write_tokens: i64,
    pub request_id: Option<String>,
    pub user_ip: Option<String>,
    /// Provider/channel configuration that selected the credential. This is a
    /// stable opaque id, never the secret or its prefix.
    pub credential_key_id: Option<String>,
    pub duration_ms: Option<i64>,
    /// `None` = the call succeeded; otherwise the failure reason. Failed calls
    /// are recorded like successful ones — a retry storm is exactly what this
    /// trace exists to expose.
    pub error: Option<String>,
}

/// How long per-call trace rows are kept, in days. Matches the 30-day default
/// window every other billing dashboard query uses (`THIRTY_DAYS_MS` in the
/// routes, `BUDGET_WINDOW_MS` here): an admin debugging "what happened last
/// week" is the use case, and anything older is recoverable neither from the
/// per-turn aggregate nor from the provider console, but the raw rows are
/// high-volume enough that an unbounded table would grow into the deployment's
/// largest table for no operational benefit. Purge is explicit
/// (`purge_llm_calls_older_than` / the admin endpoint), not a background
/// sweeper — scheduling is the wiring layer's decision.
pub const LLM_CALL_RETENTION_DAYS: i64 = 30;

/// P1-3: minimum number of measured `duration_ms` rows below which the
/// enterprise report reports NO percentile at all. A distribution computed
/// from two or three calls is a statistic in name only — it would render as a
/// stable-looking latency the very next day's burst disproves. Honest gap:
/// `null` ("not enough data") beats a confidently wrong number.
pub const MIN_LATENCY_SAMPLES: i64 = 10;

#[derive(Clone)]
pub struct BillingService {
    pub(crate) db: DbPool,
    provider: Arc<dyn BillingProvider>,
    #[cfg(test)]
    test_trust: Arc<std::sync::atomic::AtomicBool>,
    /// Conversation repository handle for the P2-3 audit read path.
    /// Conversations/messages live behind this repo — under a MySQL
    /// enterprise deployment on a DIFFERENT backend than `db` — so
    /// content reads go through it, never raw SQL on `self.db`.
    conversation: Option<Arc<dyn dream_core_db::IConversationRepository>>,
}

/// A stored license row (absent → free defaults).
struct License {
    tier: Tier,
    seat_limit: Option<i64>,
    expires_at: Option<i64>,
    /// Rolling-30-day estimated-cost budget in USD-micros; `None` = no cap (P1-2).
    cost_cap_micros: Option<i64>,
    /// Allowed model names; empty = all allowed (P1-2).
    allowed_models: Vec<String>,
}

/// Rolling budget window (P1-2): 30 days.
const BUDGET_WINDOW_MS: i64 = 30 * 24 * 3600 * 1000;

/// Restricts a company-scoped audit query to one project group.
///
/// Appended immediately after `enterprise_id = ?` so the two binds it adds
/// always sit in a known position, whatever else the statement goes on to
/// bind (a `LIMIT ?`, an optional `user_id = ?`). Bound twice: the empty
/// string disables the restriction, so one statement serves a company admin
/// and a group admin with no dynamically built SQL.
const AUDIT_TENANT_CLAUSE: &str = " AND (? = '' OR user_id IN (SELECT user_id FROM one_user_org WHERE tenant_id = ?))";

/// Most member x model x channel rows one usage summary carries.
const USAGE_BREAKDOWN_LIMIT: i64 = 2000;

/// One session row: id, owner, turns, tokens, cost, questions, first and last
/// activity.
type SessionRow = (String, String, i64, i64, i64, i64, i64, i64);

const SESSION_COLUMNS_SQL: &str = "SELECT conversation_id, MIN(user_id), CAST(SUM(turns) AS SIGNED), \
     CAST(COALESCE(SUM(total_tokens), 0) AS SIGNED), \
     CAST(COALESCE(SUM(estimated_cost_micros), 0) AS SIGNED), \
     CAST(SUM(questions) AS SIGNED), MIN(seen_at), MAX(seen_at)";

/// Everything that makes a conversation a session: its metered turns and its
/// synced questions, in one shape. Each half binds the enterprise id, the tenant
/// twice, then whatever its filter needs.
fn session_activity_sql(usage_filter: &str, question_filter: &str) -> String {
    format!(
        "SELECT conversation_id, user_id, 1 AS turns, total_tokens, estimated_cost_micros, 0 AS questions, \
         created_at AS seen_at FROM one_usage_events \
         WHERE enterprise_id = ?{AUDIT_TENANT_CLAUSE} AND {usage_filter} \
         UNION ALL \
         SELECT conversation_id, user_id, 0, 0, 0, 1, asked_at FROM one_conversation_questions \
         WHERE enterprise_id = ?{AUDIT_TENANT_CLAUSE} AND {question_filter}"
    )
}

/// The slice of a company an admin may audit. See
/// [`BillingService::resolve_audit_scope`].
#[derive(Debug, Clone)]
pub struct AuditScope {
    pub enterprise_id: String,
    /// `None` = the whole company; `Some` = this project group only.
    pub tenant_id: Option<String>,
}

impl AuditScope {
    pub fn enterprise_id(&self) -> &str {
        &self.enterprise_id
    }

    /// The value bound twice by [`AUDIT_TENANT_CLAUSE`].
    fn tenant_bind(&self) -> &str {
        self.tenant_id.as_deref().unwrap_or("")
    }
}

/// One completed media generation, as reported for metering.
///
/// A struct rather than a positional argument list: these are seven mostly-
/// primitive values, several of them `i64`, so a mis-ordered call site would
/// compile and silently meter the wrong thing.
#[derive(Debug, Clone, Copy)]
pub struct MediaUsage<'a> {
    pub user_id: &'a str,
    /// `"image"` or `"video"` — decides whether duration participates in cost.
    pub kind: &'a str,
    pub model: &'a str,
    /// Number of assets actually produced (not requested).
    pub count: i64,
    /// Video only; ignored for images.
    pub duration_seconds: i64,
    /// The user's own price for this model, when they entered one. Overrides the
    /// built-in rate table, which is a coarse illustration next to the contract
    /// they are actually billed under.
    pub unit_price_micros: Option<i64>,
    /// Resolution tier the generation ran at (`"1080p"`), for per-tier prices
    /// in the company price table. Optional: absent = the base unit price.
    pub tier: Option<&'a str>,
    /// Where the generation happened. Attribution, not content — it is what lets
    /// an admin follow a charge back to somewhere. Optional because a caller may
    /// genuinely not have one.
    pub conversation_id: Option<&'a str>,
}

/// T8 ledger search filters. A named struct (not positional params) because
/// there are more than clippy's `too_many_arguments` threshold once
/// `enterprise_id` and `&self` are added, and because most of these are the
/// same primitive `Option<&str>` shape — position-mixups would compile.
#[derive(Debug, Clone, Copy, Default)]
pub struct MediaAssetFilters<'a> {
    pub kind: Option<&'a str>,
    pub model: Option<&'a str>,
    pub user_id: Option<&'a str>,
    pub since: Option<i64>,
    /// Only meaningful when the company has opted into prompt retention —
    /// see `list_media_assets`'s doc comment for why no special-casing is
    /// needed when it hasn't.
    pub prompt_contains: Option<&'a str>,
    /// Defaults to 200, clamped to [1, 1000] — this is a search UI, not an
    /// unbounded export.
    pub limit: Option<i64>,
}

/// Raw row shape for `list_media_assets`, before the enterprise-scoped filter
/// context is folded away — `sqlx::FromRow` needs a concrete struct, and
/// `enterprise_id` itself is not projected back (it's already the filter).
#[derive(sqlx::FromRow)]
struct MediaAssetRow {
    id: String,
    user_id: String,
    department_id: Option<String>,
    conversation_id: Option<String>,
    kind: String,
    model: Option<String>,
    file_path: String,
    prompt: Option<String>,
    created_at: i64,
}

impl MediaAssetRow {
    fn into_dto(self) -> MediaAssetDto {
        MediaAssetDto {
            id: self.id,
            user_id: self.user_id,
            department_id: self.department_id,
            conversation_id: self.conversation_id,
            kind: self.kind,
            model: self.model,
            file_path: self.file_path,
            prompt: self.prompt,
            created_at: self.created_at,
        }
    }
}

/// Ordering for "is this an upgrade?". Kept local rather than deriving `Ord` on
/// `Tier` in dream-common, because tier ordering is a *billing* policy, not an
/// intrinsic property of the enum.
fn tier_rank(tier: Tier) -> u8 {
    match tier {
        Tier::Free => 0,
        Tier::Team => 1,
        Tier::Enterprise => 2,
    }
}

/// Parse the stored `allowed_models` JSON array; malformed / null → empty
/// (= all models allowed).
fn parse_allowed_models(json: Option<&str>) -> Vec<String> {
    json.and_then(|s| serde_json::from_str::<Vec<String>>(s).ok())
        .unwrap_or_default()
}

impl BillingService {
    pub fn new(db: DbPool, provider: Arc<dyn BillingProvider>) -> Self {
        Self {
            db,
            provider,
            conversation: None,
            #[cfg(test)]
            test_trust: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        }
    }

    /// Wire the conversation repository (P2-3). Called by the app router
    /// with the same handle the conversation routes use.
    pub fn with_conversation_repo(mut self, repo: Arc<dyn dream_core_db::IConversationRepository>) -> Self {
        self.conversation = Some(repo);
        self
    }

    /// Runs `sqlite_sql` or `mysql_sql` by backend — the two dialects
    /// diverge on upsert syntax only; params are shared.
    pub(crate) async fn upsert(
        &self,
        sqlite_sql: &str,
        mysql_sql: &str,
        params: &[dream_core_db::DbValue],
    ) -> Result<u64, BillingError> {
        let sql = match self.db.backend() {
            dream_core_db::DbBackend::Sqlite => sqlite_sql,
            dream_core_db::DbBackend::MySql => mysql_sql,
        };
        Ok(self.db.execute(sql, params).await?)
    }

    /// The caller's SSO company, or `None` for personal / standalone users
    /// (who are outside the billing system entirely).
    pub async fn resolve_enterprise_id(&self, user_id: &str) -> Result<Option<String>, BillingError> {
        let row: Option<String> = self
            .db
            .fetch_optional_scalar(
                "SELECT enterprise_id FROM one_enterprise_members WHERE user_id = ?",
                &db_params![user_id],
            )
            .await
            .unwrap_or(None);
        Ok(row)
    }

    /// `user_id`'s currently active project-group tenant, or `None`. Distinct
    /// from `resolve_enterprise_id` above — that is the company-wide id the
    /// plan itself is scoped to, while runtime nodes (and this crate's C1-2
    /// machine-block check) are registered per project-group tenant, same as
    /// `dream_domain_devops::DevopsService::active_tenant_id`.
    async fn active_tenant_id(&self, user_id: &str) -> Result<Option<String>, BillingError> {
        let row: Option<String> = self
            .db
            .fetch_optional_scalar(
                "SELECT tenant_id FROM one_active_tenant WHERE user_id = ?",
                &db_params![user_id],
            )
            .await
            .unwrap_or(None);
        Ok(row)
    }

    /// Whether `machine_id` (as self-reported by the client in the
    /// `x-dream-machine-id` header) has been blocked by an administrator in
    /// the caller's active tenant (C1-2 fix). `Ok(false)` when the caller has
    /// no active tenant, or the roster has no matching row.
    /// `machine_id` is `None` when the caller is a desktop client that sent no
    /// `x-dream-machine-id`. That used to be waved through, which made the
    /// block advisory: it held only for as long as the client chose to
    /// identify itself, and the real client omits the header whenever its own
    /// lookup times out.
    ///
    /// An unidentified client is refused, but only when this user actually has
    /// a blocked node. A user with nothing blocked is left exactly as before.
    /// Browser sessions never reach here; see
    /// `dream_core_common::governance_caller`.
    pub async fn machine_blocked(&self, user_id: &str, machine_id: Option<&str>) -> Result<bool, BillingError> {
        let Some(tenant_id) = self.active_tenant_id(user_id).await? else {
            return Ok(false);
        };
        let status: Option<String> = match machine_id {
            Some(machine_id) => {
                self.db
                    .fetch_optional_scalar(
                        "SELECT status FROM one_runtime_nodes WHERE tenant_id = ? AND user_id = ? AND machine_id = ?                          LIMIT 1",
                        &db_params![tenant_id, user_id, machine_id],
                    )
                    .await
                    .unwrap_or(None)
            }
            None => {
                self.db
                    .fetch_optional_scalar(
                        "SELECT status FROM one_runtime_nodes WHERE tenant_id = ? AND user_id = ? AND status =                          'blocked' LIMIT 1",
                        &db_params![tenant_id, user_id],
                    )
                    .await
                    .unwrap_or(None)
            }
        };
        Ok(status.as_deref() == Some("blocked"))
    }

    /// Whether the caller holds an ACTIVE (governed, billable) seat, as
    /// opposed to no company row at all, or a `pending` row created when they
    /// logged in while the plan's seat cap was already full (T6-4).
    ///
    /// This is deliberately a separate query from `resolve_enterprise_id`
    /// rather than folding seat_status into its return: that function's
    /// `None` means "personal user, skip every check" everywhere it is called,
    /// and a pending member is the opposite of that — they DO belong to a
    /// company, and must be denied, not waved through. Reusing `None` for both
    /// would silently restore the exact bug this column exists to close.
    async fn has_active_seat(&self, user_id: &str) -> Result<bool, BillingError> {
        let status: Option<String> = self
            .db
            .fetch_optional_scalar(
                "SELECT seat_status FROM one_enterprise_members WHERE user_id = ?",
                &db_params![user_id],
            )
            .await
            .unwrap_or(None);
        // No row → not a company member at all, handled by `resolve_enterprise_id`
        // returning `None` upstream; this function is only consulted once a
        // caller already has `Some(enterprise_id)`.
        Ok(status.as_deref() == Some("active"))
    }

    /// The caller's CURRENT department (T7), or `None` if unassigned. Reads
    /// `one_user_org.department_id` — owned by one-org, same cross-crate raw-
    /// SQL idiom this file already uses for `one_enterprise_members` — and is
    /// tolerant of the table being absent (standalone/personal builds, or a
    /// deployment where P2-3 departments were never migrated).
    async fn resolve_department_id(&self, user_id: &str) -> Result<Option<String>, BillingError> {
        // Double `Option`: the outer one is "does the membership row exist",
        // the inner one is the column's own nullability (unassigned). Only
        // the outer layer is truly "value absent" — collapsing both without
        // this would need the column decode to fail for a NULL department_id,
        // which is not an error, it is the overwhelmingly common case.
        let row: Option<Option<String>> = self
            .db
            .fetch_optional_scalar(
                "SELECT department_id FROM one_user_org WHERE user_id = ?",
                &db_params![user_id],
            )
            .await
            .unwrap_or(None);
        Ok(row.flatten())
    }

    async fn license_of(&self, enterprise_id: &str) -> Result<License, BillingError> {
        let verified = self.licensed_state(enterprise_id).await?;
        self.license_from_state(enterprise_id, &verified).await
    }

    async fn license_from_state(
        &self,
        enterprise_id: &str,
        verified: &dream_core_db::licensed_state::LicensedState,
    ) -> Result<License, BillingError> {
        // Organization policy may tighten, but never raise the signed grant.
        type LicenseRow = (String, Option<i64>, Option<i64>, Option<i64>, Option<String>);
        let row: Option<LicenseRow> = self
            .db
            .fetch_optional_as::<LicenseRow>(
                "SELECT tier, seat_limit, expires_at, monthly_cost_cap_micros, allowed_models \
             FROM one_enterprise_license WHERE enterprise_id = ?",
                &db_params![enterprise_id],
            )
            .await?;
        let claims = verified.payload.as_ref().filter(|_| verified.tier() != Tier::Free);
        let (_, local_cap, _, cost_cap_micros, allowed_models_json) =
            row.unwrap_or(("free".into(), None, None, None, None));
        Ok(License {
            tier: verified.tier(),
            seat_limit: match (
                claims
                    .and_then(|p| p.seats)
                    .or_else(|| tier_seat_limit(verified.tier()).map(|n| n as i64)),
                local_cap,
            ) {
                (Some(authorized), Some(local)) => Some(authorized.min(local)),
                (authorized, local) => authorized.or(local),
            },
            expires_at: verified.payload.as_ref().and_then(|p| p.exp),
            cost_cap_micros,
            allowed_models: parse_allowed_models(allowed_models_json.as_deref()),
        })
    }

    async fn licensed_state(
        &self,
        enterprise_id: &str,
    ) -> Result<dream_core_db::licensed_state::LicensedState, BillingError> {
        #[cfg(test)]
        if self.test_trust.load(std::sync::atomic::Ordering::Relaxed) {
            return Ok(dream_core_db::licensed_state::read_license_state_using(
                &self.db,
                enterprise_id,
                tests::verify_fixture,
            )
            .await?);
        }
        Ok(dream_core_db::licensed_state::read_license_state(&self.db, enterprise_id).await?)
    }

    /// Effective seat cap: explicit override, else the tier default. `None` =
    /// unlimited.
    fn effective_seat_limit(license: &License) -> Option<i64> {
        license
            .seat_limit
            .or_else(|| tier_seat_limit(license.tier).map(|n| n as i64))
    }

    /// ACTIVE seats only — what `seat_limit` caps. See `PlanDto::seat_used`.
    async fn seat_used(&self, enterprise_id: &str) -> Result<i64, BillingError> {
        let used: i64 = self
            .db
            .fetch_one_scalar(
                "SELECT COUNT(*) FROM one_enterprise_members WHERE enterprise_id = ? AND seat_status = 'active'",
                &db_params![enterprise_id],
            )
            .await
            .unwrap_or(0);
        Ok(used)
    }

    /// Members waiting on a seat. See `PlanDto::seat_pending`.
    async fn seat_pending(&self, enterprise_id: &str) -> Result<i64, BillingError> {
        let pending: i64 = self
            .db
            .fetch_one_scalar(
                "SELECT COUNT(*) FROM one_enterprise_members WHERE enterprise_id = ? AND seat_status = 'pending'",
                &db_params![enterprise_id],
            )
            .await
            .unwrap_or(0);
        Ok(pending)
    }

    /// Whether the company can take one more member under its plan. Companies
    /// with an unlimited tier — and the personal case (`None` enterprise) —
    /// always can.
    pub async fn can_add_seat(&self, enterprise_id: Option<&str>) -> Result<bool, BillingError> {
        let Some(eid) = enterprise_id else {
            return Ok(true);
        };
        let license = self.license_of(eid).await?;
        match Self::effective_seat_limit(&license) {
            None => Ok(true),
            Some(limit) => Ok(self.seat_used(eid).await? < limit),
        }
    }

    /// Whether `feature` is included in the company's plan. Personal (`None`
    /// enterprise) is always allowed — the red line.
    pub async fn entitlement(&self, enterprise_id: Option<&str>, feature: Feature) -> Result<bool, BillingError> {
        let Some(eid) = enterprise_id else {
            return Ok(true);
        };
        let license = self.license_of(eid).await?;
        Ok(tier_allows(license.tier, feature))
    }

    /// Downgrade-only tier change (self-service).
    ///
    /// A customer admin may *drop* to a cheaper tier (e.g. to free up an
    /// entitlement they are not using) but may never raise one — an upgrade
    /// must come from a vendor-signed license via [`Self::activate_license`].
    /// Without this asymmetry the whole licensing scheme is decorative: the
    /// gates are enforced correctly, but anyone could grant themselves the top
    /// tier. Raising a tier here returns [`BillingError::UpgradeRequiresLicense`].
    pub async fn set_tier(&self, enterprise_id: &str, tier: Tier, seat_limit: Option<i64>) -> Result<(), BillingError> {
        let current = self.license_of(enterprise_id).await?;
        if tier_rank(tier) > tier_rank(current.tier) {
            return Err(BillingError::UpgradeRequiresLicense);
        }
        // A downgrade also clears any license expiry/seat override: the plan is
        // now whatever the admin chose, not what a (possibly still-valid) key
        // said. Re-activating the key restores it.
        self.upsert(
            "INSERT INTO one_enterprise_license (enterprise_id, tier, seat_limit, expires_at, updated_at) \
             VALUES (?, ?, ?, NULL, ?) \
             ON CONFLICT(enterprise_id) DO UPDATE SET tier = excluded.tier, seat_limit = excluded.seat_limit, \
                 expires_at = NULL, updated_at = excluded.updated_at",
            "INSERT INTO one_enterprise_license (enterprise_id, tier, seat_limit, expires_at, updated_at) \
             VALUES (?, ?, ?, NULL, ?) AS new \
             ON DUPLICATE KEY UPDATE tier = new.tier, seat_limit = new.seat_limit, \
                 expires_at = NULL, updated_at = new.updated_at",
            &db_params![enterprise_id, tier.as_str(), seat_limit, now_ms()],
        )
        .await?;
        Ok(())
    }

    /// Stamp `enterprise_id` on a user's usage rows that were recorded while
    /// they had no company membership row. Used by the startup backfill for
    /// accounts created through 「添加成员」 before that route enrolled them:
    /// their model-proxy turns were stored unattributed and so never reached
    /// any company report. Only NULL rows are touched — usage already
    /// attributed elsewhere is never moved. Returns the number of rows fixed.
    pub async fn attribute_unowned_usage(&self, user_id: &str, enterprise_id: &str) -> Result<u64, BillingError> {
        Ok(self
            .db
            .execute(
                "UPDATE one_usage_events SET enterprise_id = ? WHERE user_id = ? AND enterprise_id IS NULL",
                &db_params![enterprise_id, user_id],
            )
            .await?)
    }

    pub async fn ensure_default_license(&self, enterprise_id: &str) -> Result<(), BillingError> {
        self.upsert(
            "INSERT INTO one_enterprise_license (enterprise_id, tier, seat_limit, expires_at, updated_at) \
             VALUES (?, ?, NULL, NULL, ?) ON CONFLICT(enterprise_id) DO NOTHING",
            "INSERT IGNORE INTO one_enterprise_license (enterprise_id, tier, seat_limit, expires_at, updated_at) \
             VALUES (?, ?, NULL, NULL, ?)",
            &db_params![enterprise_id, Tier::Free.as_str(), now_ms()],
        )
        .await?;
        Ok(())
    }

    /// This deployment's random installation fingerprint (billing_011): a
    /// 32-byte random value generated once, stored in a singleton row, and
    /// stable for the life of the deployment. Deliberately NOT derived from a
    /// user, tenant name, IP, or hardware — see the migration's comment.
    ///
    /// Lazy-seeds on first read so pre-011 deployments (and in-memory test
    /// databases) get an identity without a dedicated startup step. A copied
    /// database carries the row with it — the copy is indistinguishable from
    /// the original by design; what the fingerprint stops is a license KEY
    /// walking to a different deployment, not a full-data-dir clone.
    pub async fn deployment_fingerprint(&self) -> Result<String, BillingError> {
        let existing: Option<(String,)> = self
            .db
            .fetch_optional_as(
                "SELECT fingerprint FROM one_license_installation WHERE singleton_id = 1",
                &db_params![],
            )
            .await?;
        if let Some((fingerprint,)) = existing {
            return Ok(fingerprint);
        }
        let mut seed = [0u8; 32];
        getrandom::getrandom(&mut seed)
            .map_err(|e| BillingError::Internal(format!("random source unavailable: {e}")))?;
        let fingerprint = format!("sha256:{}", hex::encode(seed));
        self.upsert(
            "INSERT INTO one_license_installation (singleton_id, fingerprint, created_at) \
             VALUES (1, ?, ?) ON CONFLICT(singleton_id) DO NOTHING",
            "INSERT IGNORE INTO one_license_installation (singleton_id, fingerprint, created_at) \
             VALUES (1, ?, ?)",
            &db_params![&fingerprint, now_ms()],
        )
        .await?;
        Ok(fingerprint)
    }

    /// Request-bound licenses must match THIS deployment's random fingerprint.
    /// Legacy licenses without one stay portable — the same back-compat rule
    /// `valid_for_instance` applies to `instance_id`. Comparison is
    /// case-insensitive: fingerprints travel through copy-paste, and hex case
    /// carries no information.
    async fn verify_deployment_binding(&self, bound: Option<&str>) -> Result<(), BillingError> {
        let Some(bound) = bound else {
            return Ok(());
        };
        let fingerprint = self.deployment_fingerprint().await?;
        if !fingerprint.eq_ignore_ascii_case(bound) {
            return Err(BillingError::Forbidden(
                "license is bound to a different deployment".into(),
            ));
        }
        Ok(())
    }

    /// Activate a vendor-signed license key: the only path that can *raise* a
    /// tier. Verification is offline (Ed25519 against the built-in public key)
    /// so an air-gapped deployment can be licensed.
    ///
    /// Idempotent by the key's `lid` claim — re-pasting the same key refreshes
    /// the entitlement without stacking activation rows.
    pub async fn activate_license(
        &self,
        enterprise_id: &str,
        license_key: &str,
        activated_by: &str,
    ) -> Result<crate::license_key::LicensePayload, BillingError> {
        let payload = crate::license_key::verify_license_key(license_key)?;
        if !payload.valid_for_instance(enterprise_id) {
            return Err(BillingError::Forbidden(
                "license is bound to a different installation".into(),
            ));
        }
        self.verify_deployment_binding(payload.deployment_fingerprint.as_deref())
            .await?;

        // SQL columns are display projections. All authorization reads reverify
        // the original signed envelope saved in this same transaction.
        let modules_json =
            serde_json::to_string(&payload.modules).map_err(|e| BillingError::Internal(e.to_string()))?;

        let mut tx = self.db.begin().await?;
        let activation_sql = match self.db.backend() {
            dream_core_db::DbBackend::Sqlite => {
                "INSERT INTO one_license_activation                  (license_id, enterprise_id, customer, tier, seats, expires_at, issued_at, activated_at, activated_by,                   tenant_cap, agent_node_cap, cpu_cores_cap, memory_mb_cap, modules, serial, app_id, file_name, deployment_fingerprint, license_key)              VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)              ON CONFLICT(license_id) DO UPDATE SET enterprise_id = excluded.enterprise_id,                  activated_at = excluded.activated_at, activated_by = excluded.activated_by,                  tenant_cap = excluded.tenant_cap, agent_node_cap = excluded.agent_node_cap,                  cpu_cores_cap = excluded.cpu_cores_cap, memory_mb_cap = excluded.memory_mb_cap,                  modules = excluded.modules, serial = excluded.serial, app_id = excluded.app_id,                  file_name = excluded.file_name, deployment_fingerprint = excluded.deployment_fingerprint, license_key = excluded.license_key"
            }
            dream_core_db::DbBackend::MySql => {
                "INSERT INTO one_license_activation                  (license_id, enterprise_id, customer, tier, seats, expires_at, issued_at, activated_at, activated_by,                   tenant_cap, agent_node_cap, cpu_cores_cap, memory_mb_cap, modules, serial, app_id, file_name, deployment_fingerprint, license_key)              VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?) AS new              ON DUPLICATE KEY UPDATE enterprise_id = new.enterprise_id,                  activated_at = new.activated_at, activated_by = new.activated_by,                  tenant_cap = new.tenant_cap, agent_node_cap = new.agent_node_cap,                  cpu_cores_cap = new.cpu_cores_cap, memory_mb_cap = new.memory_mb_cap,                  modules = new.modules, serial = new.serial, app_id = new.app_id,                  file_name = new.file_name, deployment_fingerprint = new.deployment_fingerprint, license_key = new.license_key"
            }
        };
        tx.execute(
            activation_sql,
            &db_params![
                &payload.lid,
                enterprise_id,
                &payload.customer,
                &payload.tier,
                payload.seats,
                payload.exp,
                payload.iat,
                now_ms(),
                activated_by,
                payload.tenant_cap,
                payload.agent_node_cap,
                payload.cpu_cores_cap,
                payload.memory_mb_cap,
                &modules_json,
                &payload.serial,
                &payload.app_id,
                &payload.file_name,
                &payload.deployment_fingerprint,
                license_key.trim()
            ],
        )
        .await?;
        let license_sql = match self.db.backend() {
            dream_core_db::DbBackend::Sqlite => {
                "INSERT INTO one_enterprise_license (enterprise_id, tier, seat_limit, expires_at, updated_at)              VALUES (?, ?, ?, ?, ?)              ON CONFLICT(enterprise_id) DO UPDATE SET tier = excluded.tier, seat_limit = excluded.seat_limit,                  expires_at = excluded.expires_at, updated_at = excluded.updated_at"
            }
            dream_core_db::DbBackend::MySql => {
                "INSERT INTO one_enterprise_license (enterprise_id, tier, seat_limit, expires_at, updated_at)              VALUES (?, ?, ?, ?, ?) AS new              ON DUPLICATE KEY UPDATE tier = new.tier, seat_limit = new.seat_limit,                  expires_at = new.expires_at, updated_at = new.updated_at"
            }
        };
        tx.execute(
            license_sql,
            &db_params![enterprise_id, &payload.tier, payload.seats, payload.exp, now_ms()],
        )
        .await?;
        tx.commit().await?;

        tracing::info!(
            enterprise_id,
            license_id = %payload.lid,
            tier = %payload.tier,
            "license activated"
        );
        Ok(payload)
    }

    /// The license currently backing this company's entitlements, if any was
    /// ever activated. Shown in the admin UI so an operator can see what was
    /// bought, for whom, and when it lapses.
    pub async fn active_license(&self, enterprise_id: &str) -> Result<Option<LicenseInfoDto>, BillingError> {
        let verified = self.licensed_state(enterprise_id).await?;
        let checked_at = verified.checked_at;
        Ok(verified.payload.map(|p| LicenseInfoDto {
            license_id: p.lid,
            customer: p.customer,
            tier: p.tier,
            seats: p.seats,
            expires_at: p.exp,
            activated_at: verified.activated_at,
            expired: p.exp.is_some_and(|e| e <= checked_at),
            signature_verified: true,
            verified_at: checked_at,
            tenant_cap: p.tenant_cap,
            agent_node_cap: p.agent_node_cap,
            cpu_cores_cap: p.cpu_cores_cap,
            memory_mb_cap: p.memory_mb_cap,
            modules: p.modules,
            serial: p.serial,
            app_id: p.app_id,
            file_name: p.file_name,
            deployment_fingerprint: p.deployment_fingerprint,
        }))
    }

    /// Set the model-control policy (P1-2): rolling-30-day spend cap
    /// (USD-micros; `None` = no cap) and allowed model list (`None`/empty = all
    /// allowed). Billing-admin path.
    pub async fn set_model_control(
        &self,
        enterprise_id: &str,
        cost_cap_micros: Option<i64>,
        allowed_models: &[String],
    ) -> Result<(), BillingError> {
        let allowed_json = if allowed_models.is_empty() {
            None
        } else {
            Some(serde_json::to_string(allowed_models).unwrap_or_else(|_| "[]".to_owned()))
        };
        // Upsert onto the (existing or default) license row.
        self.upsert(
            "INSERT INTO one_enterprise_license (enterprise_id, tier, monthly_cost_cap_micros, allowed_models, updated_at) \
             VALUES (?, 'free', ?, ?, ?) \
             ON CONFLICT(enterprise_id) DO UPDATE SET monthly_cost_cap_micros = excluded.monthly_cost_cap_micros, \
                 allowed_models = excluded.allowed_models, updated_at = excluded.updated_at",
            "INSERT INTO one_enterprise_license (enterprise_id, tier, monthly_cost_cap_micros, allowed_models, updated_at) \
             VALUES (?, 'free', ?, ?, ?) AS new \
             ON DUPLICATE KEY UPDATE monthly_cost_cap_micros = new.monthly_cost_cap_micros, \
                 allowed_models = new.allowed_models, updated_at = new.updated_at",
            &db_params![enterprise_id, cost_cap_micros, allowed_json, now_ms()],
        )
        .await?;
        Ok(())
    }

    /// Estimated spend (USD-micros) for the company over the rolling budget
    /// window.
    async fn budget_used_micros(&self, enterprise_id: &str) -> Result<i64, BillingError> {
        let since = now_ms() - BUDGET_WINDOW_MS;
        let used: i64 = self
            .db
            .fetch_one_scalar(
                "SELECT CAST(COALESCE(SUM(estimated_cost_micros), 0) AS SIGNED) FROM one_usage_events \
             WHERE enterprise_id = ? AND created_at >= ?",
                &db_params![enterprise_id, since],
            )
            .await
            .unwrap_or(0);
        Ok(used)
    }

    /// Cumulative estimated spend (USD-micros) for one conversation, summed
    /// across every `one_usage_events` row `record_turn`/`record_media_usage`
    /// wrote for it. Self-scoped by `user_id` — the caller can only ever sum
    /// rows they themselves generated, so no separate "is this conversation
    /// yours" ownership check is needed (unlike the enterprise-wide
    /// `budget_used_micros` above, this is meant to be called by any
    /// authenticated member for their own conversation, not just billing
    /// admins). Backends that never write a row here (a brand-new
    /// conversation with no turns yet) return 0, not an error.
    pub async fn conversation_cost(&self, user_id: &str, conversation_id: &str) -> Result<i64, BillingError> {
        let used: i64 = self
            .db
            .fetch_one_scalar(
                "SELECT CAST(COALESCE(SUM(estimated_cost_micros), 0) AS SIGNED) FROM one_usage_events \
             WHERE user_id = ? AND conversation_id = ?",
                &db_params![user_id, conversation_id],
            )
            .await
            .unwrap_or(0);
        Ok(used)
    }

    /// Set (or, with `None`, clear) a department's spend cap (T7). Same
    /// rolling-30-day window as the company-level cap; a department cap is a
    /// tighter constraint layered UNDER the company one, never a replacement
    /// for it — a department under its own cap can still be blocked by the
    /// company running out of budget, and vice versa.
    pub async fn set_department_budget(
        &self,
        enterprise_id: &str,
        department_id: &str,
        cost_cap_micros: Option<i64>,
    ) -> Result<(), BillingError> {
        self.upsert(
            "INSERT INTO one_department_budgets (department_id, enterprise_id, cost_cap_micros, updated_at) \
             VALUES (?, ?, ?, ?) \
             ON CONFLICT(department_id) DO UPDATE SET \
                 cost_cap_micros = excluded.cost_cap_micros, updated_at = excluded.updated_at",
            "INSERT INTO one_department_budgets (department_id, enterprise_id, cost_cap_micros, updated_at) \
             VALUES (?, ?, ?, ?) AS new \
             ON DUPLICATE KEY UPDATE \
                 cost_cap_micros = new.cost_cap_micros, updated_at = new.updated_at",
            &db_params![department_id, enterprise_id, cost_cap_micros, now_ms()],
        )
        .await?;
        Ok(())
    }

    async fn department_budget_cap(&self, department_id: &str) -> Result<Option<i64>, BillingError> {
        let cap: Option<Option<i64>> = self
            .db
            .fetch_optional_scalar(
                "SELECT cost_cap_micros FROM one_department_budgets WHERE department_id = ?",
                &db_params![department_id],
            )
            .await
            .unwrap_or(None);
        Ok(cap.flatten())
    }

    /// Estimated spend (USD-micros) for one department over the rolling
    /// budget window. Reads `one_usage_events.department_id`, stamped at
    /// record time — see the migration's doc comment for why that is
    /// denormalized rather than resolved live from `one_user_org`.
    async fn department_budget_used_micros(&self, department_id: &str) -> Result<i64, BillingError> {
        let since = now_ms() - BUDGET_WINDOW_MS;
        let used: i64 = self
            .db
            .fetch_one_scalar(
                "SELECT CAST(COALESCE(SUM(estimated_cost_micros), 0) AS SIGNED) FROM one_usage_events \
             WHERE department_id = ? AND created_at >= ?",
                &db_params![department_id, since],
            )
            .await
            .unwrap_or(0);
        Ok(used)
    }

    /// Every department that has ever had a cap configured for this company,
    /// with current-window spend (T7 dashboard). Departments with no cap and
    /// no spend simply do not appear — nothing to show an admin about them.
    pub async fn list_department_budgets(&self, enterprise_id: &str) -> Result<Vec<DepartmentBudgetDto>, BillingError> {
        let rows: Vec<(String, Option<i64>)> = self
            .db
            .fetch_all_as::<(String, Option<i64>)>(
                "SELECT department_id, cost_cap_micros FROM one_department_budgets \
             WHERE enterprise_id = ? ORDER BY updated_at DESC",
                &db_params![enterprise_id],
            )
            .await?;
        let mut out = Vec::with_capacity(rows.len());
        for (department_id, cost_cap_micros) in rows {
            let cost_used_micros = self.department_budget_used_micros(&department_id).await?;
            out.push(DepartmentBudgetDto {
                department_id,
                cost_cap_micros,
                cost_used_micros,
            });
        }
        Ok(out)
    }

    /// T8: whether this company has opted into storing generation prompts.
    /// Absent row = default = never store them.
    pub async fn media_ledger_retain_prompts(&self, enterprise_id: &str) -> Result<bool, BillingError> {
        let retain: Option<bool> = self
            .db
            .fetch_optional_scalar(
                "SELECT retain_prompts FROM one_media_ledger_settings WHERE enterprise_id = ?",
                &db_params![enterprise_id],
            )
            .await?;
        Ok(retain.unwrap_or(false))
    }

    /// Admin-only: opt the company in or out of prompt retention.
    pub async fn set_media_ledger_retain_prompts(
        &self,
        enterprise_id: &str,
        retain_prompts: bool,
    ) -> Result<(), BillingError> {
        self.upsert(
            "INSERT INTO one_media_ledger_settings (enterprise_id, retain_prompts, updated_at) \
             VALUES (?, ?, ?) \
             ON CONFLICT(enterprise_id) DO UPDATE SET \
                 retain_prompts = excluded.retain_prompts, updated_at = excluded.updated_at",
            "INSERT INTO one_media_ledger_settings (enterprise_id, retain_prompts, updated_at) \
             VALUES (?, ?, ?) AS new \
             ON DUPLICATE KEY UPDATE \
                 retain_prompts = new.retain_prompts, updated_at = new.updated_at",
            &db_params![enterprise_id, retain_prompts, now_ms()],
        )
        .await?;
        Ok(())
    }

    /// T8: record one generated FILE in the consolidated ledger (a job that
    /// produces N assets is N calls, not one). Enterprise-scoped only — a
    /// personal/no-company user is a no-op, same red line every other
    /// governance surface in this crate honors, and it keeps this table from
    /// silently becoming a per-user media index nobody asked for.
    ///
    /// `prompt` is always accepted from the caller but only persisted when
    /// the company has opted in — enforced HERE, not trusted from the client,
    /// same principle as every other policy check in this file.
    pub async fn record_media_asset(
        &self,
        user_id: &str,
        kind: &str,
        model: Option<&str>,
        file_path: &str,
        prompt: Option<&str>,
        conversation_id: Option<&str>,
    ) -> Result<(), BillingError> {
        let Some(enterprise_id) = self.resolve_enterprise_id(user_id).await? else {
            return Ok(());
        };
        let department_id = self.resolve_department_id(user_id).await?;
        let retained_prompt = if self.media_ledger_retain_prompts(&enterprise_id).await? {
            prompt
        } else {
            None
        };
        self.db.execute(
            "INSERT INTO one_media_assets \
                (id, user_id, enterprise_id, department_id, conversation_id, kind, model, file_path, prompt, created_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        &db_params![generate_prefixed_id("media"), user_id, &enterprise_id, department_id, conversation_id, kind, model, file_path, retained_prompt, now_ms()])
        .await?;
        Ok(())
    }

    /// T8: admin-only search over the ledger. `filters.prompt_contains` is
    /// harmless to pass even when the company never opted into retention —
    /// the column is NULL for every row in that case, so a `LIKE` against it
    /// simply matches nothing, no special-casing required.
    pub async fn list_media_assets(
        &self,
        enterprise_id: &str,
        filters: MediaAssetFilters<'_>,
    ) -> Result<Vec<MediaAssetDto>, BillingError> {
        let mut sql = String::from(
            "SELECT id, user_id, department_id, conversation_id, kind, model, file_path, prompt, created_at \
             FROM one_media_assets WHERE enterprise_id = ?",
        );
        if filters.kind.is_some() {
            sql.push_str(" AND kind = ?");
        }
        if filters.model.is_some() {
            sql.push_str(" AND model = ?");
        }
        if filters.user_id.is_some() {
            sql.push_str(" AND user_id = ?");
        }
        if filters.since.is_some() {
            sql.push_str(" AND created_at >= ?");
        }
        if filters.prompt_contains.is_some() {
            sql.push_str(" AND prompt LIKE ?");
        }
        sql.push_str(" ORDER BY created_at DESC LIMIT ?");

        let mut params = Vec::from(db_params![enterprise_id]);
        if let Some(kind) = filters.kind {
            params.push(kind.into());
        }
        if let Some(model) = filters.model {
            params.push(model.into());
        }
        if let Some(user_id) = filters.user_id {
            params.push(user_id.into());
        }
        if let Some(since) = filters.since {
            params.push(since.into());
        }
        if let Some(needle) = filters.prompt_contains {
            params.push(format!("%{}%", needle.replace('%', "\\%").replace('_', "\\_")).into());
        }
        params.push(filters.limit.unwrap_or(200).clamp(1, 1000).into());

        let rows = self.db.fetch_all_as::<MediaAssetRow>(&sql, &params).await?;
        Ok(rows.into_iter().map(MediaAssetRow::into_dto).collect())
    }

    /// Pre-send gate (P1-2): reject when the company is over its spend budget,
    /// or the requested `model` is not on its allowlist. Personal / no-company
    /// users, and companies with neither control set, always pass (red line).
    ///
    /// ⚠️ T6-4: a company member is not automatically a GOVERNED member. Someone
    /// who logged in after the plan's seat cap filled has a row (so they are
    /// found here, not mistaken for personal) but no assigned seat, and
    /// therefore no policy that was configured for them — the only correct
    /// answer is to deny outright, before even looking at the allowlist/budget
    /// (which, on a company with neither control set, would otherwise pass
    /// everyone through unconditionally).
    pub async fn check_send_allowed(&self, user_id: &str, model: Option<&str>) -> Result<(), BillingError> {
        let Some(enterprise_id) = self.resolve_enterprise_id(user_id).await? else {
            return Ok(());
        };
        if !self.has_active_seat(user_id).await? {
            return Err(BillingError::SeatLimitExceeded);
        }
        let license = self.license_of(&enterprise_id).await?;

        // Model allowlist.
        if !license.allowed_models.is_empty()
            && let Some(model) = model.map(str::trim).filter(|s| !s.is_empty())
            && !license.allowed_models.iter().any(|m| m == model)
        {
            return Err(BillingError::ModelNotAllowed(model.to_owned()));
        }

        // Spend cap — company-wide first: if the whole company is out of
        // budget that is the more useful thing to tell the caller, and it
        // blocks everyone regardless of department.
        if let Some(cap) = license.cost_cap_micros
            && self.budget_used_micros(&enterprise_id).await? >= cap
        {
            return Err(BillingError::BudgetExceeded);
        }

        // T7: a department cap is a tighter constraint layered under the
        // company one. Unassigned members have no department to check.
        if let Some(department_id) = self.resolve_department_id(user_id).await?
            && let Some(cap) = self.department_budget_cap(&department_id).await?
            && self.department_budget_used_micros(&department_id).await? >= cap
        {
            return Err(BillingError::DepartmentBudgetExceeded);
        }
        Ok(())
    }

    /// Allowlist-only check (P1-2): whether `model` may be selected under the
    /// company policy. Used at the model-switch point (budget is enforced
    /// separately at send). Personal / no-allowlist → allowed.
    ///
    /// Same T6-4 guard as `check_send_allowed`: a pending (unseated) member is
    /// denied outright rather than falling through to a possibly-empty
    /// allowlist that would otherwise let them pick any model.
    pub async fn check_model_allowed(&self, user_id: &str, model: &str) -> Result<(), BillingError> {
        let Some(enterprise_id) = self.resolve_enterprise_id(user_id).await? else {
            return Ok(());
        };
        if !self.has_active_seat(user_id).await? {
            return Err(BillingError::SeatLimitExceeded);
        }
        let license = self.license_of(&enterprise_id).await?;
        let model = model.trim();
        if !license.allowed_models.is_empty() && !model.is_empty() && !license.allowed_models.iter().any(|m| m == model)
        {
            return Err(BillingError::ModelNotAllowed(model.to_owned()));
        }
        Ok(())
    }

    /// Whether a media generation (image / video) may run under company policy.
    ///
    /// Media reaches the provider through the built-in MCP tool, which never
    /// passed through `SendGate` — so until this existed, the most expensive
    /// calls in the product bypassed both the spend cap and the model
    /// allowlist entirely. The policy is deliberately the same one the chat
    /// path uses (one allowlist, one budget) rather than a parallel set of
    /// rules an admin would have to discover and maintain separately.
    ///
    /// Personal / no-company users pass, same red line as everywhere else.
    pub async fn check_media_allowed(&self, user_id: &str, model: &str) -> Result<(), BillingError> {
        self.check_send_allowed(user_id, Some(model)).await
    }

    /// Record one completed media generation against the company's usage.
    ///
    /// Reuses `one_usage_events`: media has no token counts, so those columns
    /// stay NULL and only the estimated cost is carried. That keeps media
    /// inside the existing budget rollup (`budget_used_micros`) and the usage
    /// dashboard without a schema change.
    ///
    /// `conversation_id` is attribution, not content — it is what lets an admin
    /// follow a charge back to where it happened. Optional because a caller may
    /// genuinely not have one; the column has always been nullable.
    pub async fn record_media_usage(&self, usage: MediaUsage<'_>) -> Result<(), BillingError> {
        let MediaUsage {
            user_id,
            kind,
            model,
            count,
            duration_seconds,
            unit_price_micros,
            tier,
            conversation_id,
        } = usage;
        let enterprise_id = self.resolve_enterprise_id(user_id).await?;
        let department_id = self.resolve_department_id(user_id).await?;
        // The company's price table is the one place admins price models, so
        // it wins — an explicit 0 included (a free internal model). A
        // token-priced row cannot cost a media report (no token counts), so it
        // falls through to what the reporting client resolved, then the table.
        let table_cost = match enterprise_id.as_deref() {
            Some(eid) => self
                .admin_model_price(eid, &[model])
                .await
                .and_then(|price| price.media_cost_micros(count, duration_seconds, tier)),
            None => None,
        };
        // A price the user entered for their own provider beats our built-in
        // table: the table is a coarse illustration, theirs is the contract they
        // are actually billed under.
        let cost = match table_cost {
            Some(cost) => cost,
            None => match unit_price_micros.filter(|price| *price > 0) {
                Some(price) => {
                    let units = if kind.eq_ignore_ascii_case("video") {
                        let seconds = if duration_seconds > 0 { duration_seconds } else { 5 };
                        count.max(0).saturating_mul(seconds)
                    } else {
                        count.max(0)
                    };
                    units.saturating_mul(price)
                }
                None => estimate_media_cost_micros(kind, model, count, duration_seconds),
            },
        };
        // A media call that costs 0 does not just report oddly — it consumes
        // none of the company's spend cap, so the cap silently stops binding for
        // that model. The built-in rate table matches on model name, and a
        // gateway with its own naming (very common) misses it entirely. Nothing
        // here invents a number: the row is recorded as-is, but an operator can
        // now find out why their cap is not moving, and fix it by entering a
        // unit price for the model.
        if cost == 0 && count > 0 && enterprise_id.is_some() && table_cost.is_none() {
            tracing::warn!(
                model,
                kind,
                "media usage recorded at zero cost: no built-in rate matched this model and no unit \
                 price was configured, so it does not count against the company's spend cap"
            );
        }
        self.db.execute(
            "INSERT INTO one_usage_events \
                (id, user_id, enterprise_id, department_id, conversation_id, model, input_tokens, output_tokens, total_tokens, estimated_cost_micros, created_at) \
             VALUES (?, ?, ?, ?, ?, ?, NULL, NULL, NULL, ?, ?)",
        &db_params![generate_prefixed_id("usage"), user_id, enterprise_id, department_id, conversation_id, model, cost, now_ms()])
        .await?;
        Ok(())
    }

    /// The company plan for the dashboard: tier, seat usage, entitlements.
    pub async fn plan(&self, enterprise_id: &str) -> Result<PlanDto, BillingError> {
        let verified = self.licensed_state(enterprise_id).await?;
        let license = self.license_from_state(enterprise_id, &verified).await?;
        let license_status = verified.status;
        let entitlements = dream_core_common::license::ALL_FEATURES
            .iter()
            .map(|f| EntitlementDto {
                feature: f.as_str().to_owned(),
                allowed: tier_allows(license.tier, *f),
            })
            .collect();
        Ok(PlanDto {
            enterprise_id: enterprise_id.to_owned(),
            tier: license.tier.as_str().to_owned(),
            license_status: license_status.to_owned(),
            signature_verified: verified.payload.is_some(),
            verified_at: verified.checked_at,
            seat_used: self.seat_used(enterprise_id).await?,
            seat_limit: Self::effective_seat_limit(&license),
            seat_pending: self.seat_pending(enterprise_id).await?,
            expires_at: license.expires_at,
            entitlements,
            cost_cap_micros: license.cost_cap_micros,
            cost_used_micros: self.budget_used_micros(enterprise_id).await?,
            allowed_models: license.allowed_models,
        })
    }

    /// Record one metered turn. `enterprise_id` is resolved from the user;
    /// personal users record with a NULL enterprise. Tokens are best-effort
    /// (may be `None`); cost is an estimate — the company's own price for the
    /// model from the admin price table when there is one, else the built-in
    /// rate table.
    ///
    /// `channel_id` is the raw `providers.id` of the configuration that served
    /// the turn (`prov_chan_<channel_id>` for enterprise channels; `None` for
    /// historical callers and sources with no provider id, which bucket as
    /// `"unknown"` — see the migration's doc comment for why this is stored
    /// verbatim with no cross-crate join).
    pub async fn record_turn(
        &self,
        user_id: &str,
        conversation_id: Option<&str>,
        model: Option<&str>,
        channel_id: Option<&str>,
        input_tokens: Option<i64>,
        output_tokens: Option<i64>,
    ) -> Result<(), BillingError> {
        self.record_metered_turn(MeteredTurn {
            user_id,
            conversation_id,
            model,
            channel_id,
            input_tokens,
            output_tokens,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            requested_model: None,
        })
        .await
    }

    /// [`Self::record_turn`] for a caller that also knows the call's cache
    /// traffic and the model name the client asked for — the enterprise model
    /// proxy. Cache tokens are costed (hits at a discount,
    /// see [`estimate_cost_with_cache_micros`]) but, like everywhere else in
    /// this ledger, not added to `total_tokens`: they are a billed dimension
    /// of the input, not extra volume.
    pub async fn record_metered_turn(&self, turn: MeteredTurn<'_>) -> Result<(), BillingError> {
        let MeteredTurn {
            user_id,
            conversation_id,
            model,
            channel_id,
            input_tokens,
            output_tokens,
            cache_read_tokens,
            cache_write_tokens,
            requested_model,
        } = turn;
        let enterprise_id = self.resolve_enterprise_id(user_id).await?;
        let cost = match model {
            None => None,
            Some(model) => {
                let names: Vec<&str> = requested_model.into_iter().chain([model]).collect();
                let price = match enterprise_id.as_deref() {
                    Some(eid) => self.admin_model_price(eid, &names).await,
                    None => None,
                };
                match price {
                    // A per-call price (some gateways bill per request).
                    Some(price) if price.unit == BillingUnit::Request => Some(price.unit_price_micros(None)),
                    other => {
                        let usage = TokenUsage {
                            input: input_tokens.unwrap_or(0),
                            output: output_tokens.unwrap_or(0),
                            cache_read: cache_read_tokens,
                            cache_write: cache_write_tokens,
                        };
                        // Only a token price applies to token counts; an
                        // image/second price on a chat model is ignored.
                        let tokens = other.filter(|p| p.unit == BillingUnit::Token).map(|p| p.tokens);
                        Some(estimate_cost_with_cache_micros(model, usage, tokens))
                    }
                }
            }
        };
        // T7: stamped from the user's department AT THIS MOMENT, not resolved
        // live when a report is later pulled — see the migration's doc
        // comment for why (a department is a cost center; reassigning someone
        // must not reshuffle where past spend counted).
        let department_id = self.resolve_department_id(user_id).await?;
        let total_tokens = match (input_tokens, output_tokens) {
            (None, None) => None,
            (a, b) => Some(a.unwrap_or(0) + b.unwrap_or(0)),
        };
        // Same diagnosis hatch as `record_media_usage`: a turn costed at 0
        // consumes none of the company's spend cap, so the cap silently stops
        // binding for that model. Neither the admin price table nor the
        // built-in rate table had it — a gateway with its own naming misses
        // the latter entirely, as does a vision delegate. Nothing here invents
        // a rate (that is the admin's pricing decision, made on the console's
        // model price page); the row is recorded as-is, but an operator can
        // now find out why their cap is not moving.
        if cost == Some(0) && total_tokens.unwrap_or(0) > 0 && enterprise_id.is_some() {
            tracing::warn!(
                model,
                "turn usage recorded at zero cost: no admin price or built-in rate matched this model, so it does not count                  against the company's spend cap"
            );
        }
        self.db.execute(
            "INSERT INTO one_usage_events \
                (id, user_id, enterprise_id, department_id, conversation_id, model, channel_id, input_tokens, output_tokens, total_tokens, estimated_cost_micros, created_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        &db_params![generate_prefixed_id("usage"), user_id, enterprise_id, department_id, conversation_id, model, channel_id, input_tokens, output_tokens, total_tokens, cost, now_ms()])
        .await?;
        Ok(())
    }

    /// The company's own price for a model: the first of `names` the admin
    /// price table holds. Best-effort like every other read on the metering
    /// path — a failed lookup costs the call at the built-in rate rather than
    /// failing the record.
    async fn admin_model_price(&self, enterprise_id: &str, names: &[&str]) -> Option<AdminModelPrice> {
        type Row = (f64, f64, Option<f64>, Option<f64>, String, f64, Option<String>, String);
        for name in names {
            let row: Option<Row> = self
                .db
                .fetch_optional_as(
                    "SELECT input_usd_per_mtok, output_usd_per_mtok, cache_read_usd_per_mtok, cache_write_usd_per_mtok, \
                            billing_unit, unit_price_usd, tier_prices_json, currency \
                     FROM one_model_prices WHERE enterprise_id = ? AND model = ?",
                    &db_params![enterprise_id, *name],
                )
                .await
                .unwrap_or(None);
            if let Some((input, output, cache_read, cache_write, unit, unit_price_usd, tiers, currency)) = row {
                let price = AdminModelPrice {
                    unit: BillingUnit::parse(&unit).unwrap_or_default(),
                    tokens: TokenPricesUsdPerMtok {
                        input,
                        output,
                        cache_read,
                        cache_write,
                    },
                    unit_price_usd,
                    tiers: tiers
                        .and_then(|raw| serde_json::from_str(&raw).ok())
                        .unwrap_or_default(),
                };
                // Costs are USD: an RMB price is converted at the fixed rate.
                return Some(match PriceCurrency::parse(&currency) {
                    Some(PriceCurrency::Cny) => price.cny_to_usd(),
                    _ => price,
                });
            }
        }
        None
    }

    /// Every model the company has priced, by name.
    pub async fn list_model_prices(&self, enterprise_id: &str) -> Result<Vec<ModelPriceDto>, BillingError> {
        type Row = (
            String,
            f64,
            f64,
            Option<f64>,
            Option<f64>,
            String,
            f64,
            Option<String>,
            String,
            Option<String>,
            String,
            i64,
            String,
        );
        let rows: Vec<Row> = self
            .db
            .fetch_all_as::<Row>(
                "SELECT model, input_usd_per_mtok, output_usd_per_mtok, cache_read_usd_per_mtok, \
                        cache_write_usd_per_mtok, billing_unit, unit_price_usd, tier_prices_json, \
                        source, source_note, updated_by, updated_at, currency \
                 FROM one_model_prices WHERE enterprise_id = ? ORDER BY model",
                &db_params![enterprise_id],
            )
            .await?;
        Ok(rows
            .into_iter()
            .map(
                |(
                    model,
                    input,
                    output,
                    cache_read,
                    cache_write,
                    unit,
                    unit_price,
                    tiers,
                    source,
                    note,
                    by,
                    at,
                    currency,
                )| {
                    ModelPriceDto {
                        model,
                        billing_unit: unit,
                        currency,
                        input_usd_per_mtok: input,
                        output_usd_per_mtok: output,
                        cache_read_usd_per_mtok: cache_read,
                        cache_write_usd_per_mtok: cache_write,
                        unit_price_usd: unit_price,
                        tier_prices_usd: tiers
                            .and_then(|raw| serde_json::from_str(&raw).ok())
                            .unwrap_or_default(),
                        source,
                        source_note: note,
                        updated_by: by,
                        updated_at: at,
                    }
                },
            )
            .collect())
    }

    /// Price a model for the company (insert or replace). Every figure must be
    /// a finite, non-negative number: a malformed price would silently cost
    /// calls at zero, or negative. Zero itself is a real price — a self-hosted
    /// model is free per token, and a model left blank on the console is zero.
    pub async fn set_model_price(
        &self,
        enterprise_id: &str,
        write: ModelPriceWrite<'_>,
        updated_by: &str,
    ) -> Result<(), BillingError> {
        let ModelPriceWrite {
            model,
            currency,
            price,
            source,
            source_note,
        } = write;
        let model = model.trim();
        if model.is_empty() {
            return Err(BillingError::BadRequest("model name is required".into()));
        }
        let valid = |p: f64| p.is_finite() && p >= 0.0;
        if !valid(price.tokens.input)
            || !valid(price.tokens.output)
            || price.tokens.cache_read.is_some_and(|p| !valid(p))
            || price.tokens.cache_write.is_some_and(|p| !valid(p))
            || !valid(price.unit_price_usd)
            || price.tiers.iter().any(|(tier, p)| tier.trim().is_empty() || !valid(*p))
        {
            return Err(BillingError::BadRequest(
                "prices must be non-negative numbers (USD per million tokens / per unit)".into(),
            ));
        }
        let source = match source {
            "official" | "sync" => source,
            _ => "manual",
        };
        let tiers_json = if price.tiers.is_empty() {
            None
        } else {
            serde_json::to_string(&price.tiers).ok()
        };
        let unit = price.unit.as_str();
        self.upsert(
            "INSERT INTO one_model_prices \
                (enterprise_id, model, input_usd_per_mtok, output_usd_per_mtok, cache_read_usd_per_mtok, \
                 cache_write_usd_per_mtok, billing_unit, unit_price_usd, tier_prices_json, source, source_note, \
                 updated_by, updated_at, currency) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?) \
             ON CONFLICT(enterprise_id, model) DO UPDATE SET \
                 input_usd_per_mtok = excluded.input_usd_per_mtok, \
                 output_usd_per_mtok = excluded.output_usd_per_mtok, \
                 cache_read_usd_per_mtok = excluded.cache_read_usd_per_mtok, \
                 cache_write_usd_per_mtok = excluded.cache_write_usd_per_mtok, \
                 billing_unit = excluded.billing_unit, unit_price_usd = excluded.unit_price_usd, \
                 tier_prices_json = excluded.tier_prices_json, source = excluded.source, \
                 source_note = excluded.source_note, currency = excluded.currency, \
                 updated_by = excluded.updated_by, updated_at = excluded.updated_at",
            "INSERT INTO one_model_prices \
                (enterprise_id, model, input_usd_per_mtok, output_usd_per_mtok, cache_read_usd_per_mtok, \
                 cache_write_usd_per_mtok, billing_unit, unit_price_usd, tier_prices_json, source, source_note, \
                 updated_by, updated_at, currency) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?) AS new \
             ON DUPLICATE KEY UPDATE \
                 input_usd_per_mtok = new.input_usd_per_mtok, \
                 output_usd_per_mtok = new.output_usd_per_mtok, \
                 cache_read_usd_per_mtok = new.cache_read_usd_per_mtok, \
                 cache_write_usd_per_mtok = new.cache_write_usd_per_mtok, \
                 billing_unit = new.billing_unit, unit_price_usd = new.unit_price_usd, \
                 tier_prices_json = new.tier_prices_json, source = new.source, \
                 source_note = new.source_note, currency = new.currency, \
                 updated_by = new.updated_by, updated_at = new.updated_at",
            &db_params![
                enterprise_id,
                model,
                price.tokens.input,
                price.tokens.output,
                price.tokens.cache_read,
                price.tokens.cache_write,
                unit,
                price.unit_price_usd,
                tiers_json,
                source,
                source_note,
                updated_by,
                now_ms(),
                currency.as_str()
            ],
        )
        .await?;
        Ok(())
    }

    /// Remove a model's price; its calls go back to the built-in rate table.
    /// Removing a price that is not there is not an error.
    pub async fn delete_model_price(&self, enterprise_id: &str, model: &str) -> Result<(), BillingError> {
        self.db
            .execute(
                "DELETE FROM one_model_prices WHERE enterprise_id = ? AND model = ?",
                &db_params![enterprise_id, model],
            )
            .await?;
        Ok(())
    }

    /// Deletes every billing/usage record attributed to `enterprise_id`:
    /// license/tier/spend-cap/allowlist, metered usage events, department
    /// budgets, the media ledger and its retention setting, and license
    /// activation history. Called by one-enterprise's `disband_company`
    /// through the `CompanyDisbandCascade` trait it wires up in
    /// `dream-app` (same layer, no direct dependency). Authorization is
    /// enforced by that caller; this trusts the `enterprise_id` it is given.
    pub async fn delete_enterprise_billing_data(&self, enterprise_id: &str) -> Result<(), BillingError> {
        let mut tx = self.db.begin().await?;
        for table in [
            "one_enterprise_license",
            "one_usage_events",
            "one_llm_calls",
            "one_department_budgets",
            "one_model_prices",
        ] {
            tx.execute(
                &format!("DELETE FROM {table} WHERE enterprise_id = ?"),
                &db_params![enterprise_id],
            )
            .await?;
        }
        for table in [
            "one_media_assets",
            "one_media_ledger_settings",
            "one_license_activation",
        ] {
            tx.execute(
                &format!("DELETE FROM {table} WHERE enterprise_id = ?"),
                &db_params![enterprise_id],
            )
            .await?;
        }
        tx.commit().await?;
        tracing::warn!(enterprise_id, "enterprise billing history deleted (企业注销级联)");
        Ok(())
    }

    /// Aggregate usage for a company since `since_ms`, grouped by user, model,
    /// channel, and day, plus grand totals.
    pub async fn usage_summary(&self, enterprise_id: &str, since_ms: i64) -> Result<UsageSummaryDto, BillingError> {
        let mut by_user = self.buckets(enterprise_id, since_ms, "user_id").await?;
        let departments = {
            let ids: Vec<&str> = by_user.iter().map(|b| b.key.as_str()).collect();
            self.user_departments(&ids).await
        };
        for bucket in &mut by_user {
            bucket.department = departments.get(&bucket.key).cloned();
        }
        let (breakdown, breakdown_truncated) = self.usage_breakdown(enterprise_id, since_ms, &departments).await?;
        let by_model = self
            .buckets(enterprise_id, since_ms, "COALESCE(model, 'unknown')")
            .await?;
        let by_channel = self
            .buckets(enterprise_id, since_ms, "COALESCE(channel_id, 'unknown')")
            .await?;
        let by_day = self
            .buckets(
                enterprise_id,
                since_ms,
                &day_bucket_expr(self.db.backend(), "created_at"),
            )
            .await?;
        let by_department = self
            .buckets(enterprise_id, since_ms, "COALESCE(department_id, 'unassigned')")
            .await?;

        let (total_turns, total_tokens, total_cost): (i64, i64, i64) = self
            .db
            .fetch_one_as(
                "SELECT COUNT(*), CAST(COALESCE(SUM(total_tokens), 0) AS SIGNED), CAST(COALESCE(SUM(estimated_cost_micros), 0) AS SIGNED)              FROM one_usage_events WHERE enterprise_id = ? AND created_at >= ?",
                &db_params![enterprise_id, since_ms],
            )
            .await?;

        // Media rows are the ones with no token counts (media is metered per
        // asset, never per token), so `total_tokens IS NULL` identifies them
        // without a schema change. A zero cost among those means nothing priced
        // the call — neither the built-in table nor a unit price the admin
        // entered — and it therefore consumed none of the spend cap.
        let (unpriced_media_calls, unpriced_models): (i64, Option<String>) = self
            .db
            .fetch_one_as(
                "SELECT COUNT(*), GROUP_CONCAT(DISTINCT model) FROM one_usage_events              WHERE enterprise_id = ? AND created_at >= ?                AND total_tokens IS NULL AND model IS NOT NULL AND estimated_cost_micros = 0",
                &db_params![enterprise_id, since_ms],
            )
            .await?;

        Ok(UsageSummaryDto {
            since: since_ms,
            total_turns,
            total_tokens,
            estimated_cost_micros: total_cost,
            by_user,
            by_model,
            by_channel,
            by_day,
            by_department,
            breakdown,
            breakdown_truncated,
            unpriced_media_calls,
            unpriced_media_models: unpriced_models
                .unwrap_or_default()
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect(),
        })
    }

    /// The member x model x channel rows behind the usage report.
    async fn usage_breakdown(
        &self,
        enterprise_id: &str,
        since_ms: i64,
        departments: &HashMap<String, String>,
    ) -> Result<(Vec<UsageBreakdownDto>, bool), BillingError> {
        type Row = (String, String, String, i64, i64, i64, i64, i64);
        let mut rows: Vec<Row> = self
            .db
            .fetch_all_as::<Row>(
                "SELECT user_id, COALESCE(model, 'unknown') AS m, COALESCE(channel_id, 'unknown') AS c, COUNT(*), \
                 CAST(COALESCE(SUM(input_tokens), 0) AS SIGNED), CAST(COALESCE(SUM(output_tokens), 0) AS SIGNED), \
                 CAST(COALESCE(SUM(total_tokens), 0) AS SIGNED), \
                 CAST(COALESCE(SUM(estimated_cost_micros), 0) AS SIGNED) \
                 FROM one_usage_events WHERE enterprise_id = ? AND created_at >= ? \
                 GROUP BY user_id, m, c \
                 ORDER BY CAST(COALESCE(SUM(total_tokens), 0) AS SIGNED) DESC, COUNT(*) DESC, user_id, m, c LIMIT ?",
                &db_params![enterprise_id, since_ms, USAGE_BREAKDOWN_LIMIT + 1],
            )
            .await?;
        let truncated = rows.len() as i64 > USAGE_BREAKDOWN_LIMIT;
        rows.truncate(USAGE_BREAKDOWN_LIMIT as usize);
        let rows = rows
            .into_iter()
            .map(
                |(user_id, model, channel, turns, input_tokens, output_tokens, total_tokens, cost)| UsageBreakdownDto {
                    department: departments.get(&user_id).cloned(),
                    user_id,
                    model,
                    channel,
                    turns,
                    input_tokens,
                    output_tokens,
                    total_tokens,
                    estimated_cost_micros: cost,
                },
            )
            .collect();
        Ok((rows, truncated))
    }

    /// Grouped aggregation. `key_expr` is a trusted SQL expression (never user
    /// input) selecting the bucket key.
    async fn buckets(
        &self,
        enterprise_id: &str,
        since_ms: i64,
        key_expr: &str,
    ) -> Result<Vec<UsageBucketDto>, BillingError> {
        let sql = format!(
            "SELECT {key_expr} AS k, COUNT(*), CAST(COALESCE(SUM(total_tokens), 0) AS SIGNED), CAST(COALESCE(SUM(estimated_cost_micros), 0) AS SIGNED) \
             FROM one_usage_events WHERE enterprise_id = ? AND created_at >= ? \
             GROUP BY k ORDER BY COUNT(*) DESC"
        );
        let rows: Vec<(String, i64, i64, i64)> = self
            .db
            .fetch_all_as::<(String, i64, i64, i64)>(&sql, &db_params![enterprise_id, since_ms])
            .await?;
        Ok(rows
            .into_iter()
            .map(|(key, turns, total_tokens, cost)| UsageBucketDto {
                key,
                turns,
                total_tokens,
                estimated_cost_micros: cost,
                department: None,
            })
            .collect())
    }

    /// The department each of `user_ids` is shown under on the reports: the
    /// admin-managed department they are assigned to (full path, parent
    /// first), else the directory path their SSO sign-in recorded. Read live —
    /// unlike the `department_id` stamped on usage rows for budgets, a column
    /// beside a person's name should say where they are now. A member of
    /// several project groups is shown by their active one.
    ///
    /// Best-effort: these tables belong to the org and SSO planes, and a report
    /// must still render when one of them cannot be read.
    async fn user_departments(&self, user_ids: &[&str]) -> HashMap<String, String> {
        /// Guards against a parent cycle in hand-edited data.
        const MAX_DEPTH: usize = 16;
        /// Stays well under every backend's bind-parameter limit.
        const CHUNK: usize = 500;

        let tree: HashMap<String, (Option<String>, String)> = self
            .db
            .fetch_all_as::<(String, Option<String>, String)>("SELECT id, parent_id, name FROM one_departments", &[])
            .await
            .unwrap_or_default()
            .into_iter()
            .map(|(id, parent, name)| (id, (parent, name)))
            .collect();
        let path_of = |id: &str| {
            let mut names = Vec::new();
            let mut next = Some(id);
            while let Some((parent, name)) = next.and_then(|id| tree.get(id)) {
                if names.len() == MAX_DEPTH {
                    break;
                }
                names.push(name.as_str());
                next = parent.as_deref();
            }
            names.reverse();
            (!names.is_empty()).then(|| names.join(" / "))
        };
        let non_blank = |path: Option<String>| path.filter(|p| !p.trim().is_empty());

        let mut found = HashMap::new();
        for chunk in user_ids.chunks(CHUNK) {
            let marks = vec!["?"; chunk.len()].join(", ");
            let mut params = Vec::new();
            for id in chunk {
                params.push((*id).into());
            }
            let active: HashMap<String, String> = self
                .db
                .fetch_all_as::<(String, String)>(
                    &format!("SELECT user_id, tenant_id FROM one_active_tenant WHERE user_id IN ({marks})"),
                    &params,
                )
                .await
                .unwrap_or_default()
                .into_iter()
                .collect();
            let mut memberships = self
                .db
                .fetch_all_as::<(String, String, Option<String>, Option<String>)>(
                    &format!(
                        "SELECT user_id, tenant_id, department_id, org_unit_path FROM one_user_org \
                         WHERE user_id IN ({marks}) ORDER BY user_id, tenant_id"
                    ),
                    &params,
                )
                .await
                .unwrap_or_else(|error| {
                    tracing::warn!(%error, "usage report could not read member departments");
                    Vec::new()
                });
            // Stable: the active group first, the others keep their order.
            memberships.sort_by_key(|(user, tenant, ..)| active.get(user) != Some(tenant));
            for (user, _, department_id, _) in &memberships {
                if let Some(path) = department_id.as_deref().and_then(path_of) {
                    found.entry(user.clone()).or_insert(path);
                }
            }
            for (user, _, _, org_unit_path) in memberships {
                if let Some(path) = non_blank(org_unit_path) {
                    found.entry(user).or_insert(path);
                }
            }
            // A company member who belongs to no project group still signed in
            // through the directory.
            let signed_in = self
                .db
                .fetch_all_as::<(String, Option<String>)>(
                    &format!(
                        "SELECT user_id, org_unit_path FROM one_sso_identities \
                         WHERE user_id IN ({marks}) ORDER BY last_seen_at DESC"
                    ),
                    &params,
                )
                .await
                .unwrap_or_default();
            for (user, org_unit_path) in signed_in {
                if let Some(path) = non_blank(org_unit_path) {
                    found.entry(user).or_insert(path);
                }
            }
        }
        found
    }

    /// One page of raw `one_usage_events` rows (E5 "可观测" / LLM Trace) — the
    /// per-call-shaped view `usage_summary`'s buckets aggregate away.
    /// Filterable by user and/or model; always scoped to `enterprise_id` and
    /// `since_ms`, same as `usage_summary`. `limit` is clamped to [1, 200]
    /// so an unbounded query string can't force an unbounded response.
    pub async fn list_usage_events(
        &self,
        scope: &AuditScope,
        since_ms: i64,
        user_id: Option<&str>,
        model: Option<&str>,
        limit: i64,
        offset: i64,
    ) -> Result<UsageEventPageDto, BillingError> {
        let limit = limit.clamp(1, 200);
        let offset = offset.max(0);

        let mut where_sql = format!("WHERE enterprise_id = ?{AUDIT_TENANT_CLAUSE} AND created_at >= ?");
        if user_id.is_some() {
            where_sql.push_str(" AND user_id = ?");
        }
        if model.is_some() {
            where_sql.push_str(" AND model = ?");
        }

        let count_sql = format!("SELECT COUNT(*) FROM one_usage_events {where_sql}");
        let mut params = Vec::from(db_params![
            scope.enterprise_id(),
            scope.tenant_bind(),
            scope.tenant_bind(),
            since_ms
        ]);
        if let Some(u) = user_id {
            params.push(u.into());
        }
        if let Some(m) = model {
            params.push(m.into());
        }
        let total: i64 = self.db.fetch_one_scalar(&count_sql, &params).await?;

        let list_sql = format!(
            "SELECT id, user_id, conversation_id, model, channel_id, input_tokens, output_tokens, total_tokens,                     estimated_cost_micros, created_at              FROM one_usage_events {where_sql} ORDER BY created_at DESC, id DESC LIMIT ? OFFSET ?"
        );
        type Row = (
            String,
            String,
            Option<String>,
            Option<String>,
            Option<String>,
            Option<i64>,
            Option<i64>,
            Option<i64>,
            i64,
            i64,
        );
        let mut list_params = params.clone();
        list_params.push(limit.into());
        list_params.push(offset.into());
        let rows = self.db.fetch_all_as::<Row>(&list_sql, &list_params).await?;

        let events = rows
            .into_iter()
            .map(
                |(
                    id,
                    user_id,
                    conversation_id,
                    model,
                    channel_id,
                    input_tokens,
                    output_tokens,
                    total_tokens,
                    cost,
                    created_at,
                )| {
                    UsageEventDto {
                        id,
                        user_id,
                        conversation_id,
                        model,
                        channel_id,
                        input_tokens,
                        output_tokens,
                        total_tokens,
                        estimated_cost_micros: cost,
                        created_at,
                    }
                },
            )
            .collect();

        Ok(UsageEventPageDto { events, total })
    }

    /// P2-5: record one completed MODEL CALL in the per-call trace
    /// (`one_llm_calls`). See [`NewLlmCall`] for what one row means; the hot
    /// path reaches this through dream-core-conversation's
    /// `LlmCallTraceRecorder` seam (same layering as `UsageRecorder`, which
    /// this crate never saw directly either — dream-app adapts between
    /// them).
    ///
    /// Enterprise is resolved from the user, NOT passed in — same split as
    /// `record_media_asset`, so the hot path never has to know about tenancy.
    /// A personal / no-company user records NOTHING (no NULL-enterprise rows
    /// either, unlike `record_turn`): this is a high-volume diagnostic surface
    /// that only exists for the governed/admin-view plane, and `None` = don't
    /// record is the standing red line. No cost is estimated here — pricing
    /// and spend caps stay on `one_usage_events`; this table is observability
    /// only.
    pub async fn record_llm_call(&self, call: NewLlmCall) -> Result<(), BillingError> {
        let NewLlmCall {
            user_id,
            conversation_id,
            model,
            provider,
            tool_name,
            input_tokens,
            output_tokens,
            cache_read_tokens,
            cache_write_tokens,
            request_id,
            user_ip,
            credential_key_id,
            duration_ms,
            error,
        } = call;
        let Some(enterprise_id) = self.resolve_enterprise_id(&user_id).await? else {
            return Ok(());
        };
        self.db
            .execute(
                "INSERT INTO one_llm_calls \
                (id, enterprise_id, user_id, conversation_id, model, provider, tool_name, \
                 input_tokens, output_tokens, cache_read_tokens, cache_write_tokens, request_id, user_ip, credential_key_id, duration_ms, error, created_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                &db_params![
                    generate_prefixed_id("llmcall"),
                    &enterprise_id,
                    &user_id,
                    conversation_id,
                    model,
                    provider,
                    tool_name,
                    input_tokens,
                    output_tokens,
                    cache_read_tokens,
                    cache_write_tokens,
                    request_id,
                    user_ip,
                    credential_key_id,
                    duration_ms,
                    error,
                    now_ms()
                ],
            )
            .await?;
        Ok(())
    }

    /// P2-5: one page of raw `one_llm_calls` rows — the per-MODEL-CALL view
    /// one level finer than `list_usage_events`. Filter, pagination, and
    /// clamping mirror `list_usage_events` exactly (limit clamped to [1, 200],
    /// `total` covers the whole filtered set) so the admin UI reuses the same
    /// page shape for both granularities. Admin-only at the route; failed
    /// calls (`error IS NOT NULL`) are listed exactly like successful ones.
    pub async fn list_llm_calls(
        &self,
        scope: &AuditScope,
        since_ms: i64,
        user_id: Option<&str>,
        model: Option<&str>,
        limit: i64,
        offset: i64,
    ) -> Result<LlmCallPageDto, BillingError> {
        let limit = limit.clamp(1, 200);
        let offset = offset.max(0);

        let mut where_sql = format!("WHERE enterprise_id = ?{AUDIT_TENANT_CLAUSE} AND created_at >= ?");
        if user_id.is_some() {
            where_sql.push_str(" AND user_id = ?");
        }
        if model.is_some() {
            where_sql.push_str(" AND model = ?");
        }

        let count_sql = format!("SELECT COUNT(*) FROM one_llm_calls {where_sql}");
        let mut params = Vec::from(db_params![
            scope.enterprise_id(),
            scope.tenant_bind(),
            scope.tenant_bind(),
            since_ms
        ]);
        if let Some(u) = user_id {
            params.push(u.into());
        }
        if let Some(m) = model {
            params.push(m.into());
        }
        let total: i64 = self.db.fetch_one_scalar(&count_sql, &params).await?;

        type Row = (
            String,
            String,
            Option<String>,
            Option<String>,
            Option<String>,
            Option<String>,
            i64,
            i64,
            i64,
            i64,
            Option<String>,
            Option<String>,
            Option<String>,
            Option<i64>,
            Option<String>,
            i64,
        );
        let list_sql = format!(
            "SELECT id, user_id, conversation_id, model, provider, tool_name, input_tokens, output_tokens, cache_read_tokens, cache_write_tokens, request_id, user_ip, credential_key_id, duration_ms, error, created_at FROM one_llm_calls {where_sql} ORDER BY created_at DESC, id DESC LIMIT ? OFFSET ?"
        );
        let mut list_params = params.clone();
        list_params.push(limit.into());
        list_params.push(offset.into());
        let rows = self.db.fetch_all_as::<Row>(&list_sql, &list_params).await?;

        let calls = rows
            .into_iter()
            .map(
                |(
                    id,
                    user_id,
                    conversation_id,
                    model,
                    provider,
                    tool_name,
                    input_tokens,
                    output_tokens,
                    cache_read_tokens,
                    cache_write_tokens,
                    request_id,
                    user_ip,
                    credential_key_id,
                    duration_ms,
                    error,
                    created_at,
                )| {
                    LlmCallDto {
                        id,
                        user_id,
                        conversation_id,
                        model,
                        provider,
                        tool_name,
                        input_tokens,
                        output_tokens,
                        cache_read_tokens,
                        cache_write_tokens,
                        request_id,
                        user_ip,
                        credential_key_id,
                        duration_ms,
                        error,
                        created_at,
                    }
                },
            )
            .collect();

        Ok(LlmCallPageDto { calls, total })
    }

    pub async fn key_usage(&self, scope: &AuditScope, since_ms: i64) -> Result<Vec<KeyUsageDto>, BillingError> {
        type Row = (String, i64, i64, i64, i64, i64, i64);
        let sql = format!(
            "SELECT COALESCE(credential_key_id, 'unattributed'), COUNT(*), \
                    COALESCE(SUM(input_tokens), 0), COALESCE(SUM(output_tokens), 0), \
                    COALESCE(SUM(cache_read_tokens), 0), COALESCE(SUM(cache_write_tokens), 0), MAX(created_at) \
             FROM one_llm_calls WHERE enterprise_id = ?{AUDIT_TENANT_CLAUSE} AND created_at >= ? \
             GROUP BY COALESCE(credential_key_id, 'unattributed') ORDER BY MAX(created_at) DESC"
        );
        let rows = self
            .db
            .fetch_all_as::<Row>(
                &sql,
                &db_params![
                    scope.enterprise_id(),
                    scope.tenant_bind(),
                    scope.tenant_bind(),
                    since_ms
                ],
            )
            .await?;
        Ok(rows
            .into_iter()
            .map(
                |(
                    credential_key_id,
                    calls,
                    input_tokens,
                    output_tokens,
                    cache_read_tokens,
                    cache_write_tokens,
                    last_used_at,
                )| KeyUsageDto {
                    credential_key_id,
                    calls,
                    input_tokens,
                    output_tokens,
                    cache_read_tokens,
                    cache_write_tokens,
                    last_used_at,
                },
            )
            .collect())
    }

    /// P2-5 retention: delete every trace row for `enterprise_id` created
    /// before `before_ms` (epoch ms), returning how many were removed.
    /// Enterprise-scoped on purpose — a purge of one company must never touch
    /// another's history in the same table. Callers wanting the default window
    /// pass `now_ms() - LLM_CALL_RETENTION_DAYS * 24 * 3600 * 1000` (the admin
    /// endpoint does this when `beforeMs` is omitted).
    pub async fn purge_llm_calls_older_than(&self, enterprise_id: &str, before_ms: i64) -> Result<u64, BillingError> {
        let result = self
            .db
            .execute(
                "DELETE FROM one_llm_calls WHERE enterprise_id = ? AND created_at < ?",
                &db_params![enterprise_id, before_ms],
            )
            .await?;
        Ok(result)
    }

    /// P1-3 enterprise report: the §1 metric list NOT already covered by
    /// [`Self::usage_summary`]. Dimension split between the two endpoints is
    /// deliberate and documented on [`EnterpriseReportDto`]: the frontend
    /// report page calls both — per-user / per-department buckets stay on
    /// `usage`, adoption-rate and latency/rollup fields live here — so no
    /// number is ever computed twice from two different code paths.
    ///
    /// Empty-table tolerant: a personal-tier or freshly installed company has
    /// no `one_llm_calls` rows (and maybe no `one_usage_events` rows at all);
    /// every derived field degrades to `null` / `0` rather than erroring.
    pub async fn enterprise_report(
        &self,
        scope: &AuditScope,
        since_ms: i64,
    ) -> Result<EnterpriseReportDto, BillingError> {
        let now = now_ms();
        const SEVEN_DAYS_MS: i64 = 7 * 24 * 3600 * 1000;

        // WAU / MAU: DISTINCT users over FIXED trailing windows from now —
        // deliberately independent of `since`, which scopes the spend/token
        // dimensions: an admin paging back to last quarter still wants
        // "who is active this week" to mean this week.
        let wau: i64 = self
            .db
            .fetch_one_scalar(
                &format!(
                    "SELECT COUNT(DISTINCT user_id) FROM one_usage_events \
                WHERE enterprise_id = ?{AUDIT_TENANT_CLAUSE} AND created_at >= ?"
                ),
                &db_params![
                    scope.enterprise_id(),
                    scope.tenant_bind(),
                    scope.tenant_bind(),
                    now - SEVEN_DAYS_MS
                ],
            )
            .await?;
        let mau: i64 = self
            .db
            .fetch_one_scalar(
                &format!(
                    "SELECT COUNT(DISTINCT user_id) FROM one_usage_events \
                WHERE enterprise_id = ?{AUDIT_TENANT_CLAUSE} AND created_at >= ?"
                ),
                &db_params![
                    scope.enterprise_id(),
                    scope.tenant_bind(),
                    scope.tenant_bind(),
                    now - BUDGET_WINDOW_MS
                ],
            )
            .await?;

        // Per-capita tokens: window total / window active users. Division by
        // zero yields 0 — an average over zero active users is not 0, it is
        // undefined, but the report page renders "no activity either way", so
        // 0 with no special UI state is the honest-enough contract.
        let (active_users, window_tokens): (i64, i64) = self
            .db
            .fetch_one_as(
                &format!(
                    "SELECT COUNT(DISTINCT user_id), CAST(COALESCE(SUM(total_tokens), 0) AS SIGNED) \
                    FROM one_usage_events WHERE enterprise_id = ?{AUDIT_TENANT_CLAUSE} AND created_at >= ?"
                ),
                &db_params![
                    scope.enterprise_id(),
                    scope.tenant_bind(),
                    scope.tenant_bind(),
                    since_ms
                ],
            )
            .await?;
        let avg_tokens_per_user = if active_users > 0 {
            window_tokens as f64 / active_users as f64
        } else {
            0.0
        };

        // Top users by tokens. Same table and same user dimension as
        // `usage_summary`'s by_user bucket — but that bucket is ordered by
        // call count and unbounded, so the Top10 ordering is computed here
        // rather than re-sorted (and re-fetched in full) client-side.
        let top_rows: Vec<(String, i64, i64)> = self.db.fetch_all_as::<(String, i64, i64)>(
            &format!(
                "SELECT user_id, CAST(COALESCE(SUM(total_tokens), 0) AS SIGNED), CAST(COALESCE(SUM(estimated_cost_micros), 0) AS SIGNED) \
                FROM one_usage_events WHERE enterprise_id = ?{AUDIT_TENANT_CLAUSE} AND created_at >= ? \
                GROUP BY user_id ORDER BY 2 DESC LIMIT 10"
            ),
        &db_params![scope.enterprise_id(), scope.tenant_bind(), scope.tenant_bind(), since_ms])
        .await?;
        let mut departments = {
            let ids: Vec<&str> = top_rows.iter().map(|(id, ..)| id.as_str()).collect();
            self.user_departments(&ids).await
        };
        let top_users = top_rows
            .into_iter()
            .map(|(user_id, total_tokens, cost)| TopUserDto {
                department: departments.remove(&user_id),
                user_id,
                total_tokens,
                estimated_cost_micros: cost,
            })
            .collect();

        // Call counts + success rate. `COUNT(error)` counts non-NULL errors
        // only — the "model call completed without error" rate OpenOcta's
        // "tool success rate ≥ 95%" KPI is approximated by (see the DTO doc).
        let (llm_call_count, llm_error_count): (i64, i64) = self
            .db
            .fetch_one_as(
                &format!(
                    "SELECT COUNT(*), COUNT(error) FROM one_llm_calls \
                    WHERE enterprise_id = ?{AUDIT_TENANT_CLAUSE} AND created_at >= ?"
                ),
                &db_params![
                    scope.enterprise_id(),
                    scope.tenant_bind(),
                    scope.tenant_bind(),
                    since_ms
                ],
            )
            .await?;
        let tool_success_rate = if llm_call_count > 0 {
            Some((llm_call_count - llm_error_count) as f64 / llm_call_count as f64)
        } else {
            None
        };

        // Percentiles are computed in Rust, not SQL: SQLite has no percentile
        // function, and a GROUP_CONCAT hack would be both slower and far
        // harder to state a correctness claim about. One indexed scan pulls
        // every measured duration with its day already bucketed in SQL (via
        // the same `day_bucket_expr` dialect helper as `usage_summary`'s
        // by_day — SQLite `strftime` / MySQL `DATE_FORMAT`), then Rust does
        // the sorting once for the window total and once per day group.
        type DurationRow = (String, i64);
        let day_bucket = day_bucket_expr(self.db.backend(), "created_at");
        let duration_rows: Vec<DurationRow> = self
            .db
            .fetch_all_as::<DurationRow>(
                &format!(
                    "SELECT {day_bucket} AS day, duration_ms \
                     FROM one_llm_calls \
                     WHERE enterprise_id = ?{AUDIT_TENANT_CLAUSE} AND created_at >= ? AND duration_ms IS NOT NULL"
                ),
                &db_params![
                    scope.enterprise_id(),
                    scope.tenant_bind(),
                    scope.tenant_bind(),
                    since_ms
                ],
            )
            .await?;

        let mut all_durations: Vec<i64> = duration_rows.iter().map(|(_, d)| *d).collect();
        all_durations.sort_unstable();
        // The n>=10 honesty rule applies ONLY to the window-wide figures: per
        // day, any day with at least one measured call reports what was
        // actually measured (`samples` carries the n so the chart can show
        // thin days as thin) — nulling most days would blank the trend for
        // exactly the smaller deployments the report is for.
        let latency_p50 = if all_durations.len() as i64 >= MIN_LATENCY_SAMPLES {
            percentile_of_sorted(&all_durations, 0.5)
        } else {
            None
        };
        let latency_p95 = if all_durations.len() as i64 >= MIN_LATENCY_SAMPLES {
            percentile_of_sorted(&all_durations, 0.95)
        } else {
            None
        };

        let mut by_day: std::collections::BTreeMap<String, Vec<i64>> = std::collections::BTreeMap::new();
        for (day, duration) in duration_rows {
            by_day.entry(day).or_default().push(duration);
        }
        let latency_trend = by_day
            .into_iter()
            .map(|(day, mut durations)| {
                durations.sort_unstable();
                LatencyTrendPointDto {
                    day,
                    p50: percentile_of_sorted(&durations, 0.5).unwrap_or_default(),
                    p95: percentile_of_sorted(&durations, 0.95).unwrap_or_default(),
                    samples: durations.len() as i64,
                }
            })
            .collect();

        Ok(EnterpriseReportDto {
            since: since_ms,
            wau,
            mau,
            avg_tokens_per_user,
            latency_p50,
            latency_p95,
            latency_trend,
            tool_success_rate,
            top_users,
            llm_call_count,
            llm_error_count,
        })
    }

    /// One page of agent sessions (E5 "可观测" / 智能体会话), derived by
    /// grouping `one_usage_events` and the synced questions on
    /// `conversation_id`. A conversation with questions but no metered turn
    /// (an agent that reports no usage) is still a session. Rows with no
    /// conversation id (never attributed to a specific session) are excluded
    /// rather than folded into one synthetic "no conversation" bucket, which
    /// would mix unrelated turns together under a misleading shared identity.
    pub async fn list_sessions(
        &self,
        scope: &AuditScope,
        since_ms: i64,
        limit: i64,
        offset: i64,
    ) -> Result<AgentSessionPageDto, BillingError> {
        let limit = limit.clamp(1, 200);
        let offset = offset.max(0);
        let activity = session_activity_sql("created_at >= ?", "asked_at >= ?");
        let mut params = db_params![
            scope.enterprise_id(),
            scope.tenant_bind(),
            scope.tenant_bind(),
            since_ms,
            scope.enterprise_id(),
            scope.tenant_bind(),
            scope.tenant_bind(),
            since_ms
        ]
        .to_vec();

        let total: i64 = self
            .db
            .fetch_one_scalar(
                &format!(
                    "SELECT COUNT(DISTINCT conversation_id) FROM ({activity}) AS activity \
                     WHERE conversation_id IS NOT NULL"
                ),
                &params,
            )
            .await?;

        params.extend(db_params![limit, offset]);
        let rows: Vec<SessionRow> = self
            .db
            .fetch_all_as::<SessionRow>(
                &format!(
                    "{SESSION_COLUMNS_SQL} FROM ({activity}) AS activity WHERE conversation_id IS NOT NULL \
                     GROUP BY conversation_id ORDER BY MAX(seen_at) DESC LIMIT ? OFFSET ?"
                ),
                &params,
            )
            .await?;

        let mut sessions = Vec::with_capacity(rows.len());
        for row in rows {
            let (conversation_id, user_id, turn_count, total_tokens, cost, question_count, first_seen_at, last_seen_at) =
                row;
            let models: Vec<String> = self
                .db
                .fetch_all_scalar(
                    &format!(
                        "SELECT DISTINCT model FROM one_usage_events \
                    WHERE enterprise_id = ?{AUDIT_TENANT_CLAUSE} AND conversation_id = ? AND model IS NOT NULL"
                    ),
                    &db_params![
                        scope.enterprise_id(),
                        scope.tenant_bind(),
                        scope.tenant_bind(),
                        &conversation_id
                    ],
                )
                .await?;
            sessions.push(AgentSessionDto {
                conversation_id,
                user_id,
                models,
                turn_count,
                total_tokens,
                estimated_cost_micros: cost,
                first_seen_at,
                last_seen_at,
                question_count,
            });
        }

        Ok(AgentSessionPageDto { sessions, total })
    }

    /// Load one session's aggregate metadata for the standalone observability
    /// detail route. Message content stays behind the audited read endpoint.
    pub async fn get_session(
        &self,
        scope: &AuditScope,
        conversation_id: &str,
    ) -> Result<Option<AgentSessionDetailDto>, BillingError> {
        let activity = session_activity_sql("conversation_id = ?", "conversation_id = ?");
        let row: Option<SessionRow> = self
            .db
            .fetch_optional_as::<SessionRow>(
                &format!("{SESSION_COLUMNS_SQL} FROM ({activity}) AS activity GROUP BY conversation_id"),
                &db_params![
                    scope.enterprise_id(),
                    scope.tenant_bind(),
                    scope.tenant_bind(),
                    conversation_id,
                    scope.enterprise_id(),
                    scope.tenant_bind(),
                    scope.tenant_bind(),
                    conversation_id
                ],
            )
            .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        let (conversation_id, user_id, turn_count, total_tokens, cost, question_count, first_seen_at, last_seen_at) =
            row;
        let models: Vec<String> = self
            .db
            .fetch_all_scalar(
                &format!(
                    "SELECT DISTINCT model FROM one_usage_events \
                     WHERE enterprise_id = ?{AUDIT_TENANT_CLAUSE} \
                       AND conversation_id = ? AND model IS NOT NULL"
                ),
                &db_params![
                    scope.enterprise_id(),
                    scope.tenant_bind(),
                    scope.tenant_bind(),
                    &conversation_id
                ],
            )
            .await?;
        let usage_event_ids: Vec<String> = self
            .db
            .fetch_all_scalar(
                &format!(
                    "SELECT id FROM one_usage_events \
                     WHERE enterprise_id = ?{AUDIT_TENANT_CLAUSE} \
                       AND conversation_id = ? ORDER BY created_at ASC"
                ),
                &db_params![
                    scope.enterprise_id(),
                    scope.tenant_bind(),
                    scope.tenant_bind(),
                    &conversation_id
                ],
            )
            .await?;
        let session = AgentSessionDto {
            conversation_id,
            user_id,
            models: models.clone(),
            turn_count,
            total_tokens,
            estimated_cost_micros: cost,
            first_seen_at,
            last_seen_at,
            question_count,
        };
        Ok(Some(AgentSessionDetailDto {
            session,
            models,
            usage_event_ids,
        }))
    }

    /// Begin a checkout (stubbed by the manual provider).
    pub fn create_checkout(&self, enterprise_id: &str, target_tier: &str) -> CheckoutResultDto {
        self.provider.create_checkout(enterprise_id, target_tier)
    }

    /// Whether the caller may see the usage dashboard / provision a tier.
    ///
    /// Billing is **enterprise-scoped** (`one_enterprise_license` and
    /// `one_usage_events` are keyed by `enterprise_id`), so the guard has to be
    /// enterprise-scoped too: a company admin, or the deployment's
    /// `system_admin`.
    ///
    /// A plain `org_admin` is deliberately NOT enough. An org_admin administers
    /// one project group, but the tier, seat cap, spend cap and model allowlist
    /// they would be changing apply to the whole company — so in a company with
    /// several project groups, accepting org_admin would let group A's admin
    /// raise (or cut) the budget for everyone. The `system_admin` arm is what
    /// keeps personal / single-machine deployments working, where the machine
    /// owner holds that role and there is no company row at all.
    ///
    /// Tolerant of absent tables (personal mode → falls through to the role
    /// read, which itself tolerates a missing `one_user_org`).
    /// Who an admin is allowed to audit.
    ///
    /// A company admin (`one_enterprise_members.role = 'admin'`) sees the whole
    /// company. A project-group admin (`one_user_org.role = 'system_admin'`) is
    /// an admin OF THEIR GROUP — but used to reach every group in the company,
    /// because the only filter these queries carried was `enterprise_id` and
    /// the admin check let both kinds through. None of what they saw contained
    /// message content, but it did contain who ran which conversation, on what
    /// model, how many turns and for how much, across project groups that may
    /// be separate customers, contractors, or confidential work.
    pub async fn resolve_audit_scope(&self, user_id: &str) -> Result<Option<AuditScope>, BillingError> {
        let Some(enterprise_id) = self.resolve_enterprise_id(user_id).await? else {
            return Ok(None);
        };
        let company_role: Option<String> = self
            .db
            .fetch_optional_scalar(
                "SELECT role FROM one_enterprise_members WHERE user_id = ?",
                &db_params![user_id],
            )
            .await
            .unwrap_or(None);
        if company_role.as_deref() == Some("admin") {
            return Ok(Some(AuditScope {
                enterprise_id,
                tenant_id: None,
            }));
        }
        // Active-tenant-aware role read, same shape one-devops / one-sso use.
        let row: Option<(String, String)> = self
            .db
            .fetch_optional_as::<(String, String)>(
                "SELECT uo.role, uo.tenant_id FROM one_user_org uo WHERE uo.user_id = ?                  ORDER BY (uo.tenant_id = (SELECT tenant_id FROM one_active_tenant WHERE user_id = uo.user_id)) DESC LIMIT 1",
                &db_params![user_id],
            )
            .await
            .unwrap_or(None);
        match row {
            Some((role, tenant_id)) if role == "system_admin" => Ok(Some(AuditScope {
                enterprise_id,
                tenant_id: Some(tenant_id),
            })),
            _ => Ok(None),
        }
    }

    pub async fn is_billing_admin(&self, user_id: &str) -> Result<bool, BillingError> {
        let company_role: Option<String> = self
            .db
            .fetch_optional_scalar(
                "SELECT role FROM one_enterprise_members WHERE user_id = ?",
                &db_params![user_id],
            )
            .await
            .unwrap_or(None);
        if company_role.as_deref() == Some("admin") {
            return Ok(true);
        }
        // Server admin: active-tenant-aware role read, mirroring the cross-crate
        // role resolution in one-devops / one-sso.
        let org_role: Option<String> = self.db.fetch_optional_scalar(
            "SELECT uo.role FROM one_user_org uo WHERE uo.user_id = ? \
             ORDER BY (uo.tenant_id = (SELECT tenant_id FROM one_active_tenant WHERE user_id = uo.user_id)) DESC LIMIT 1",
        &db_params![user_id])
        .await
        .unwrap_or(None);
        Ok(org_role.as_deref() == Some("system_admin"))
    }
}

/// Percentile of a PRE-SORTED slice, floored index (`((n-1) * p).floor()`).
/// No linear interpolation on purpose: the floored index always lands on an
/// actually observed duration — "this many ms were measured" — rather than an
/// invented value between two observations, and the rule is trivially
/// reproducible by any client re-checking the report. `None` only for an
/// empty slice; the sample-size honesty gate lives at the caller
/// (`MIN_LATENCY_SAMPLES`), which decides whether ANY percentile is published.
fn percentile_of_sorted(sorted: &[i64], p: f64) -> Option<i64> {
    match sorted.len() {
        0 => None,
        1 => Some(sorted[0]),
        n => {
            let idx = (((n - 1) as f64) * p).floor() as usize;
            Some(sorted[idx.min(n - 1)])
        }
    }
}

// --- Synced questions: what members typed, and the audited read of it ---

/// Longest question kept; longer input is cut at a character boundary.
pub const MAX_QUESTION_CHARS: usize = 20_000;
/// Most questions accepted in one upload.
pub const MAX_QUESTIONS_PER_UPLOAD: usize = 50;
/// Longest client-minted conversation or message id accepted.
const MAX_QUESTION_ID_CHARS: usize = 128;
/// Most recent questions returned for one conversation.
const QUESTION_PAGE: i64 = 500;

/// One question the member typed, as their client uploads it.
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConversationQuestionInput {
    /// The member's LOCAL conversation id.
    pub conversation_id: String,
    /// Client-minted id; a retried upload with the same one is ignored.
    pub message_id: String,
    pub content: String,
    #[serde(default)]
    pub asked_at: Option<i64>,
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConversationQuestionDto {
    pub id: String,
    pub content: String,
    pub asked_at: i64,
}

/// An admin's view of what one member asked in one conversation.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConversationQuestionsDto {
    /// The latest page, ascending.
    pub questions: Vec<ConversationQuestionDto>,
    pub has_more_before: bool,
}

impl BillingService {
    /// Store questions synced by a member's client. Members of no company are
    /// accepted and ignored: nothing of theirs is ever kept. Entries without an
    /// id or text are skipped rather than failing the batch, which the client
    /// would otherwise drop whole.
    pub async fn record_conversation_questions(
        &self,
        user_id: &str,
        questions: &[ConversationQuestionInput],
    ) -> Result<(), BillingError> {
        let Some(enterprise_id) = self.resolve_enterprise_id(user_id).await? else {
            return Ok(());
        };
        if questions.len() > MAX_QUESTIONS_PER_UPLOAD {
            return Err(BillingError::BadRequest(format!(
                "at most {MAX_QUESTIONS_PER_UPLOAD} questions per upload"
            )));
        }
        let usable_id = |id: &str| !id.is_empty() && id.chars().count() <= MAX_QUESTION_ID_CHARS;
        let now = now_ms();
        for question in questions {
            let conversation_id = question.conversation_id.trim();
            let message_id = question.message_id.trim();
            if !usable_id(conversation_id) || !usable_id(message_id) || question.content.trim().is_empty() {
                continue;
            }
            let content: String = question.content.chars().take(MAX_QUESTION_CHARS).collect();
            // The client's clock orders its own questions; it may not date one
            // in the future.
            let asked_at = question.asked_at.filter(|at| *at > 0).map_or(now, |at| at.min(now));
            self.upsert(
                "INSERT INTO one_conversation_questions \
                 (id, enterprise_id, user_id, conversation_id, message_id, content, asked_at, created_at) \
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?) ON CONFLICT(user_id, conversation_id, message_id) DO NOTHING",
                "INSERT IGNORE INTO one_conversation_questions \
                 (id, enterprise_id, user_id, conversation_id, message_id, content, asked_at, created_at) \
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
                &db_params![
                    generate_prefixed_id("ques"),
                    enterprise_id.as_str(),
                    user_id,
                    conversation_id,
                    message_id,
                    content,
                    asked_at,
                    now,
                ],
            )
            .await?;
        }
        Ok(())
    }

    /// Admin reads what one member asked in one conversation. Same scope rule
    /// and the same audit trail as the transcript read.
    pub async fn audit_list_questions(
        &self,
        actor_user_id: &str,
        owner_user_id: &str,
        conversation_id: &str,
    ) -> Result<ConversationQuestionsDto, BillingError> {
        let scope = self
            .resolve_audit_scope(actor_user_id)
            .await?
            .ok_or_else(|| BillingError::Forbidden("conversation audit is admin-only".into()))?;
        if !self.user_in_audit_scope(&scope, owner_user_id).await? {
            // Out of scope reads as "not found", as for transcripts.
            return Err(BillingError::BadRequest("conversation not found".into()));
        }
        let mut rows: Vec<(String, String, i64)> = self
            .db
            .fetch_all_as(
                "SELECT id, content, asked_at FROM one_conversation_questions \
                 WHERE enterprise_id = ? AND user_id = ? AND conversation_id = ? \
                 ORDER BY asked_at DESC, created_at DESC LIMIT ?",
                &db_params![scope.enterprise_id(), owner_user_id, conversation_id, QUESTION_PAGE + 1],
            )
            .await?;
        let has_more_before = rows.len() as i64 > QUESTION_PAGE;
        rows.truncate(QUESTION_PAGE as usize);
        rows.reverse();
        if !rows.is_empty() {
            self.write_audit(
                &self.tenant_of_user(owner_user_id).await,
                actor_user_id,
                "billing.conversation.questions_read",
                conversation_id,
                None,
            )
            .await;
        }
        Ok(ConversationQuestionsDto {
            questions: rows
                .into_iter()
                .map(|(id, content, asked_at)| ConversationQuestionDto { id, content, asked_at })
                .collect(),
            has_more_before,
        })
    }
}

// --- P2-3: admin conversation audit (on_demand content reads + trail) ---

/// One message of an uploaded audit snapshot (member → server, fulfilling
/// an admin request). Same wire shape as the share upload, so the client
/// can build both payloads with one helper.
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuditMessageInput {
    /// Original local message id, kept in `messages.msg_id`.
    #[serde(default)]
    pub id: Option<String>,
    #[serde(rename = "type")]
    pub message_type: String,
    /// JSON blob, stored verbatim.
    pub content: String,
    /// `"left" | "right" | "center" | "pop"`.
    #[serde(default)]
    pub position: Option<String>,
    #[serde(default)]
    pub created_at: Option<i64>,
}

/// One pending upload request, as the member's client polls it.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConversationAuditRequestDto {
    pub id: String,
    pub conversation_id: String,
    pub requested_by: String,
    pub requested_at: i64,
}

/// An admin's audited view of one member conversation. Every construction
/// of this value writes a `billing.conversation.read` audit row first —
/// the audit capability is itself audited (P2-3).
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AuditedConversationDto {
    pub conversation_id: String,
    pub owner_user_id: String,
    pub name: String,
    pub model: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
    /// Latest page, ascending; `has_more_before` reports truncation.
    pub messages: Vec<AuditedMessageDto>,
    pub has_more_before: bool,
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AuditedMessageDto {
    pub id: String,
    #[serde(rename = "type")]
    pub message_type: String,
    pub content: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub position: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    pub created_at: i64,
}

impl BillingService {
    fn conversation_repo(&self) -> Result<Arc<dyn dream_core_db::IConversationRepository>, BillingError> {
        self.conversation
            .clone()
            .ok_or_else(|| BillingError::Internal("conversation repository is not wired".into()))
    }

    /// The repository speaks `DbError` (its backend is not necessarily the
    /// same database as `self.db`).
    fn repo_err(e: dream_core_db::DbError) -> BillingError {
        BillingError::Internal(format!("conversation repository: {e}"))
    }

    /// Is `user_id` inside the caller's audit scope? Enterprise admins
    /// (scope = whole company) reach every `one_enterprise_members` row of
    /// their enterprise; group admins reach their own tenant only. This is
    /// P1-1's scope split applied to CONTENT, not just metadata.
    /// The tenant a member belongs to — what an audit row about them should
    /// be filed under, so the admins who can see that tenant can find it.
    pub(crate) async fn tenant_of_user(&self, user_id: &str) -> String {
        self.db
            .fetch_optional_scalar::<String>(
                // Active-tenant-aware, the same read `is_billing_admin` uses:
                // a member of several groups is audited under the one they are
                // currently working in.
                "SELECT uo.tenant_id FROM one_user_org uo WHERE uo.user_id = ?                  ORDER BY (uo.tenant_id = (SELECT tenant_id FROM one_active_tenant WHERE user_id = uo.user_id)) DESC LIMIT 1",
                &db_params![user_id],
            )
            .await
            .unwrap_or(None)
            .unwrap_or_default()
    }

    pub(crate) async fn user_in_audit_scope(&self, scope: &AuditScope, user_id: &str) -> Result<bool, BillingError> {
        let in_scope: bool = if scope.tenant_id.is_none() {
            self.db
                .fetch_one_scalar(
                    "SELECT COUNT(*) > 0 FROM one_enterprise_members WHERE user_id = ? AND enterprise_id = ?",
                    &db_params![user_id, scope.enterprise_id()],
                )
                .await?
        } else {
            self.db
                .fetch_one_scalar(
                    "SELECT COUNT(*) > 0 FROM one_user_org WHERE user_id = ? AND tenant_id = ?",
                    &db_params![user_id, scope.tenant_bind()],
                )
                .await?
        };
        Ok(in_scope)
    }

    /// Audit-trail write for the P2-3 endpoints, best-effort like
    /// one-org's own `audit()`: the read the admin already made is not
    /// undone by the trail write failing, but the failure is loud in logs.
    /// Rows land in one-org's `one_audit_logs` — same-layer crates talk raw
    /// SQL to each other's tables for lookups this simple (same precedent
    /// as employee's `user_org_role`).
    /// Record one admin action against a member's data.
    ///
    /// `tenant_id` is the tenant of the AUDITED resource, not of the caller's
    /// scope. It used to be `scope.tenant_bind()`, which is a SQL sentinel:
    /// the empty string there means "do not restrict by tenant" in a WHERE
    /// clause. Stored as a value it meant "belongs to no tenant", and since
    /// every reader of `one_audit_logs` filters by tenant, a company admin's
    /// reads were written and then invisible — measured: an admin read a
    /// member's whole conversation and the audit list showed nothing.
    /// An audit trail nobody can find is not an audit trail.
    pub(crate) async fn write_audit(
        &self,
        tenant_id: &str,
        actor_user_id: &str,
        action: &str,
        resource: &str,
        latency_ms: Option<i64>,
    ) {
        let write = self
            .db
            .execute(
                "INSERT INTO one_audit_logs \
                 (id, tenant_id, user_id, username, action, resource, latency_ms, result, created_at) \
                 VALUES (?, ?, ?, NULL, ?, ?, ?, 'success', ?)",
                &db_params![
                    generate_prefixed_id("audit"),
                    tenant_id,
                    actor_user_id,
                    action,
                    resource,
                    latency_ms,
                    now_ms(),
                ],
            )
            .await;
        if let Err(e) = write {
            tracing::warn!(error = %e, action, "billing audit write failed");
        }
    }

    /// Admin asks for the content of a member conversation (the on_demand
    /// tier). The member's client picks the request up on its next poll
    /// (≤5 min, needs to be online — the P0-1 decision's constraint, no
    /// reverse channel needed). Idempotent per (target, conversation): a
    /// repeat request never queues twice.
    pub async fn request_conversation_upload(
        &self,
        actor_user_id: &str,
        target_user_id: &str,
        conversation_id: &str,
    ) -> Result<(), BillingError> {
        let scope = self
            .resolve_audit_scope(actor_user_id)
            .await?
            .ok_or_else(|| BillingError::Forbidden("conversation audit is admin-only".into()))?;
        if !self.user_in_audit_scope(&scope, target_user_id).await? {
            return Err(BillingError::Forbidden(
                "target member is outside your audit scope".into(),
            ));
        }
        let pending: Option<(String,)> = self
            .db
            .fetch_optional_as(
                "SELECT id FROM one_conversation_audit_requests \
                 WHERE target_user_id = ? AND conversation_id = ? AND fulfilled_at IS NULL",
                &db_params![target_user_id, conversation_id],
            )
            .await?;
        if pending.is_some() {
            return Ok(());
        }
        let target_tenant = self.tenant_of_user(target_user_id).await;
        self.db
            .execute(
                "INSERT INTO one_conversation_audit_requests \
                 (id, enterprise_id, tenant_id, target_user_id, conversation_id, requested_by, requested_at) \
                 VALUES (?, ?, ?, ?, ?, ?, ?)",
                &db_params![
                    generate_prefixed_id("audreq"),
                    scope.enterprise_id(),
                    // The target's tenant, not `scope.tenant_bind()` — that is
                    // a WHERE-clause sentinel whose empty string means "no
                    // restriction", and storing it filed a company admin's
                    // request under no tenant at all.
                    target_tenant.as_str(),
                    target_user_id,
                    conversation_id,
                    actor_user_id,
                    now_ms(),
                ],
            )
            .await?;
        self.write_audit(
            &target_tenant,
            actor_user_id,
            "billing.audit.request",
            conversation_id,
            None,
        )
        .await;
        Ok(())
    }

    /// The member's pending upload requests — what the client polls.
    pub async fn list_my_conversation_audit_requests(
        &self,
        user_id: &str,
    ) -> Result<Vec<ConversationAuditRequestDto>, BillingError> {
        let rows = self
            .db
            .fetch_all_as::<(String, String, String, i64)>(
                "SELECT id, conversation_id, requested_by, requested_at \
                 FROM one_conversation_audit_requests \
                 WHERE target_user_id = ? AND fulfilled_at IS NULL ORDER BY requested_at DESC LIMIT 50",
                &db_params![user_id],
            )
            .await?;
        Ok(rows
            .into_iter()
            .map(
                |(id, conversation_id, requested_by, requested_at)| ConversationAuditRequestDto {
                    id,
                    conversation_id,
                    requested_by,
                    requested_at,
                },
            )
            .collect())
    }

    /// Member fulfils an upload request: store the conversation snapshot
    /// under the member's own server identity, reusing the ORIGINAL
    /// conversation id (the snapshot lives in a different database than
    /// the member's local one, so the id cannot collide — and the admin
    /// then reads by the very id they requested). Already-exists is fine:
    /// the snapshot or a server-native conversation is already there.
    pub async fn fulfil_conversation_audit_request(
        &self,
        user_id: &str,
        request_id: &str,
        name: &str,
        messages: &[AuditMessageInput],
    ) -> Result<(), BillingError> {
        let Some(enterprise_id) = self.resolve_enterprise_id(user_id).await? else {
            return Err(BillingError::Forbidden(
                "personal accounts cannot upload conversation snapshots".into(),
            ));
        };
        let row: Option<(String, String)> = self
            .db
            .fetch_optional_as(
                "SELECT tenant_id, conversation_id FROM one_conversation_audit_requests \
                 WHERE id = ? AND target_user_id = ? AND fulfilled_at IS NULL",
                &db_params![request_id, user_id],
            )
            .await?;
        let Some((tenant_id, requested_conversation_id)) = row else {
            return Err(BillingError::BadRequest("no such pending request".into()));
        };
        // Same reason as the share path: the requested id is the member's own
        // LOCAL conversation id, and `conversations.id` is unique across the
        // deployment. Store the snapshot under an owner-bound key so two
        // members whose clients happened to mint the same eight hex characters
        // do not fight over one row — the loser's upload used to fail on the
        // unique constraint forever, silently, retried every five minutes.
        let conversation_id = snapshot_conversation_id(user_id, &requested_conversation_id);
        let repo = self.conversation_repo()?;
        // Owner-agnostic, because `conversations.id` is unique table-wide while
        // the id here came from the member's own client (`generate_short_id`,
        // eight hex characters). An id already held by a DIFFERENT member reads
        // as "not mine, so create it" through an owner-scoped lookup, and the
        // insert then dies on the unique constraint — a 500 carrying raw SQL
        // that the client swallows, leaving the admin's request pending and
        // retried every five minutes forever.
        let owner = repo.owner_user_id(&conversation_id).await.map_err(Self::repo_err)?;
        if owner.as_deref().is_some_and(|existing| existing != user_id) {
            return Err(BillingError::BadRequest(
                "this conversation id is already taken on the server by another member's \
                 conversation; the snapshot cannot be stored under it"
                    .into(),
            ));
        }
        if owner.is_none() {
            let now = now_ms() as i64;
            let extra = serde_json::json!({
                "auditSnapshot": true,
                // The member's own id for this conversation — what the admin
                // asked for, and the only handle that means anything back on
                // the member's machine.
                "conversationId": requested_conversation_id,
                "originalConversationId": requested_conversation_id,
            });
            repo.create(&dream_core_db::models::ConversationRow {
                id: conversation_id.clone(),
                user_id: user_id.to_owned(),
                name: name.to_owned(),
                r#type: "dream".to_owned(),
                extra: extra.to_string(),
                model: None,
                status: Some("finished".to_owned()),
                source: Some("audit".to_owned()),
                channel_chat_id: None,
                pinned: false,
                pinned_at: None,
                created_at: now,
                updated_at: now,
                project_id: None,
                folder_id: None,
                name_source: None,
            })
            .await
            .map_err(Self::repo_err)?;
            for message in messages {
                repo.insert_message(
                    user_id,
                    &dream_core_db::models::MessageRow {
                        id: generate_prefixed_id("msg"),
                        conversation_id: conversation_id.clone(),
                        msg_id: message.id.clone(),
                        r#type: message.message_type.clone(),
                        content: message.content.clone(),
                        position: message.position.clone(),
                        status: Some("finish".to_owned()),
                        hidden: false,
                        created_at: message.created_at.unwrap_or(now),
                        backend_turn_id: None,
                    },
                )
                .await
                .map_err(Self::repo_err)?;
            }
        }
        self.db
            .execute(
                "UPDATE one_conversation_audit_requests SET fulfilled_at = ? WHERE id = ?",
                &db_params![now_ms(), request_id],
            )
            .await?;
        let _ = (enterprise_id, tenant_id); // scope record kept for trail reads
        Ok(())
    }

    /// Admin reads one member conversation's content. Scope comes from
    /// P1-1's `resolve_audit_scope` (never re-derived here); the owner must
    /// be inside it; and EVERY call — success or not is irrelevant, the
    /// read itself happened — writes a `billing.conversation.read` row.
    pub async fn audit_read_conversation(
        &self,
        actor_user_id: &str,
        conversation_id: &str,
    ) -> Result<AuditedConversationDto, BillingError> {
        let started = std::time::Instant::now();
        let scope = self
            .resolve_audit_scope(actor_user_id)
            .await?
            .ok_or_else(|| BillingError::Forbidden("conversation audit is admin-only".into()))?;
        let repo = self.conversation_repo()?;
        // An admin asks by the id they saw — the member's LOCAL conversation
        // id, which is what the request row records. Uploaded snapshots are
        // stored under an owner-bound key, so the request row has to be
        // consulted BEFORE the bare id, not after it.
        //
        // Order matters here in a way that is easy to get backwards. A bare id
        // can perfectly well resolve to some *other* member's real server-side
        // conversation — that is the whole reason the owner-bound key exists —
        // and trying it first hands the admin that stranger's conversation
        // under the name of the one they asked for. On an audit path that is
        // the worst available outcome, so the explicit request wins and the
        // bare id is only the fallback for a native server conversation nobody
        // ever requested an upload of.
        let requested_target: Option<(String,)> = self
            .db
            .fetch_optional_as(
                "SELECT target_user_id FROM one_conversation_audit_requests                  WHERE conversation_id = ? ORDER BY requested_at DESC LIMIT 1",
                &db_params![conversation_id],
            )
            .await?;
        let mut resolved: Option<(String, String)> = None;
        if let Some((target_user_id,)) = requested_target {
            let key = snapshot_conversation_id(&target_user_id, conversation_id);
            if let Some(owner) = repo.owner_user_id(&key).await.map_err(Self::repo_err)? {
                resolved = Some((key, owner));
            }
        }
        if resolved.is_none()
            && let Some(owner) = repo.owner_user_id(conversation_id).await.map_err(Self::repo_err)?
        {
            resolved = Some((conversation_id.to_owned(), owner));
        }
        let Some((conversation_id, owner_user_id)) = resolved else {
            return Err(BillingError::BadRequest("conversation not found".into()));
        };
        let conversation_id: &str = &conversation_id;
        if !self.user_in_audit_scope(&scope, &owner_user_id).await? {
            // Out of scope reads as "not found" — an admin learns nothing
            // about conversations beyond their reach, not even existence.
            return Err(BillingError::BadRequest("conversation not found".into()));
        }
        let conversation = repo
            .get(&owner_user_id, conversation_id)
            .await
            .map_err(Self::repo_err)?
            .ok_or_else(|| BillingError::BadRequest("conversation not found".into()))?;
        let page = repo
            .list_messages_page(
                &owner_user_id,
                conversation_id,
                &dream_core_db::MessagePageParams {
                    limit: 500,
                    direction: dream_core_db::MessagePageDirection::InitialLatest,
                },
            )
            .await
            .map_err(Self::repo_err)?;
        let latency_ms = started.elapsed().as_millis() as i64;
        self.write_audit(
            &self.tenant_of_user(&owner_user_id).await,
            actor_user_id,
            "billing.conversation.read",
            conversation_id,
            Some(latency_ms),
        )
        .await;
        Ok(AuditedConversationDto {
            conversation_id: conversation.id,
            owner_user_id: conversation.user_id,
            name: conversation.name,
            model: conversation.model,
            created_at: conversation.created_at,
            updated_at: conversation.updated_at,
            messages: page
                .items
                .into_iter()
                .map(|message| AuditedMessageDto {
                    id: message.id,
                    message_type: message.r#type,
                    content: message.content,
                    position: message.position,
                    status: message.status,
                    created_at: message.created_at,
                })
                .collect(),
            has_more_before: page.has_more_before,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(super) fn verify_fixture(
        key: &str,
    ) -> Result<crate::license_key::LicensePayload, crate::license_key::LicenseKeyError> {
        let sk = ed25519_dalek::SigningKey::from_bytes(&[42u8; 32]);
        crate::license_key::verify_license_signature_with_public_key(key, &sk.verifying_key().to_bytes())
    }
    fn fixture_key(payload: &crate::license_key::LicensePayload) -> String {
        use base64::Engine as _;
        crate::license_key::sign_license_key(
            payload,
            &base64::engine::general_purpose::URL_SAFE_NO_PAD.encode([42u8; 32]),
        )
        .unwrap()
    }

    async fn service() -> (BillingService, sqlx::SqlitePool) {
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        crate::migrate::tests::one_enterprise_tables(&pool).await;
        crate::migrate::run_one_billing_migrations(&dream_core_db::DbPool::Sqlite(pool.clone()))
            .await
            .unwrap();
        let svc = BillingService::new(
            dream_core_db::DbPool::Sqlite(pool.clone()),
            Arc::new(ManualBillingProvider),
        );
        (svc, pool)
    }

    #[tokio::test]
    async fn plan_visibility_hides_company_finances_from_members_and_auditors() {
        let (svc, pool) = service().await;
        sqlx::raw_sql(
            "INSERT INTO one_enterprise_members (user_id, enterprise_id, role, joined_at, updated_at) VALUES ('admin', 'entA', 'admin', 0, 0), ('member', 'entA', 'member', 0, 0), ('auditor', 'entA', 'member', 0, 0);
             INSERT INTO one_user_org (user_id, tenant_id, role) VALUES ('auditor', 't1', 'auditor');",
        ).execute(&pool).await.unwrap();
        use axum::{
            Extension,
            body::Body,
            http::{Request, StatusCode},
        };
        use http_body_util::BodyExt;
        use tower::ServiceExt;
        let state = crate::state::OneBillingRouterState::new(Arc::new(svc));
        for user in ["admin", "member", "auditor"] {
            let mut identity = dream_core_auth::CurrentUser::local_default();
            identity.id = user.into();
            let app = crate::routes::one_billing_routes(state.clone()).layer(Extension(identity));
            let response = app
                .oneshot(
                    Request::builder()
                        .uri("/api/one/billing/plan")
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            let bytes = response.into_body().collect().await.unwrap().to_bytes();
            let response: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            let visible = &response["data"];
            for field in ["enterpriseId", "entitlements", "allowedModels"] {
                assert!(visible.get(field).is_some(), "{user}: missing {field}");
            }
            for field in [
                "tier",
                "licenseStatus",
                "seatUsed",
                "seatLimit",
                "seatPending",
                "expiresAt",
                "costCapMicros",
                "costUsedMicros",
            ] {
                assert_eq!(visible.get(field).is_some(), user == "admin", "{user}: {field}");
            }
        }
    }

    /// C1-2: the roster row this machine-block check reads, plus the
    /// `one_active_tenant` row `machine_blocked` resolves through — distinct
    /// from `resolve_enterprise_id`'s `one_enterprise_members` (see the
    /// `active_tenant_id` doc comment for why these are different scopes).
    async fn seed_runtime_node(
        pool: &sqlx::SqlitePool,
        tenant_id: &str,
        user_id: &str,
        machine_id: &str,
        status: &str,
    ) {
        sqlx::raw_sql(
            "CREATE TABLE IF NOT EXISTS one_active_tenant (user_id TEXT PRIMARY KEY, tenant_id TEXT NOT NULL, updated_at INTEGER NOT NULL DEFAULT 0);
             CREATE TABLE IF NOT EXISTS one_runtime_nodes (id TEXT PRIMARY KEY, tenant_id TEXT NOT NULL, user_id TEXT NOT NULL, machine_id TEXT NOT NULL, status TEXT NOT NULL DEFAULT 'approved');",
        )
        .execute(pool)
        .await
        .unwrap();
        sqlx::query("INSERT OR REPLACE INTO one_active_tenant (user_id, tenant_id) VALUES (?, ?)")
            .bind(user_id)
            .bind(tenant_id)
            .execute(pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO one_runtime_nodes (id, tenant_id, user_id, machine_id, status) VALUES (?, ?, ?, ?, ?)",
        )
        .bind(format!("n_{machine_id}"))
        .bind(tenant_id)
        .bind(user_id)
        .bind(machine_id)
        .bind(status)
        .execute(pool)
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn machine_blocked_reads_the_roster_status_for_the_active_tenant() {
        let (svc, pool) = service().await;

        // No active tenant at all -> false, not an error.
        assert!(!svc.machine_blocked("member1", Some("blocked-laptop")).await.unwrap());

        seed_runtime_node(&pool, "t1", "member1", "blocked-laptop", "blocked").await;
        seed_runtime_node(&pool, "t1", "member1", "ok-laptop", "approved").await;

        assert!(svc.machine_blocked("member1", Some("blocked-laptop")).await.unwrap());
        assert!(!svc.machine_blocked("member1", Some("ok-laptop")).await.unwrap());
        assert!(!svc.machine_blocked("member1", Some("never-seen")).await.unwrap());
    }

    /// A company admin's scope: the whole company, no group restriction.
    fn company(enterprise_id: &str) -> AuditScope {
        AuditScope {
            enterprise_id: enterprise_id.to_owned(),
            tenant_id: None,
        }
    }

    /// A project-group admin's scope: one group of that company.
    fn group(enterprise_id: &str, tenant_id: &str) -> AuditScope {
        AuditScope {
            enterprise_id: enterprise_id.to_owned(),
            tenant_id: Some(tenant_id.to_owned()),
        }
    }

    /// Real MySQL: exercises `set_tier`'s and `set_department_budget`'s
    /// upsert (insert, then update-on-conflict) — the `AS new` row alias
    /// review found missing from every MySQL branch in this file (real
    /// MySQL rejects `new.col` without it: `1054 Unknown column`).
    /// Requires `DREAM_TEST_MYSQL_URL`; skipped when unset.
    #[tokio::test]
    async fn set_tier_and_department_budget_round_trip_on_mysql() {
        let Some(mysql_db) = dream_core_db::testing::mysql_test_pool().await else {
            eprintln!("skipping: DREAM_TEST_MYSQL_URL not set");
            return;
        };
        // billing_001_init.sql backfills from one-enterprise's `one_enterprises`
        // (ordering enforced in dream-core-app in production); seed a minimal
        // stand-in so the migration's grandfather SELECT has a source, same
        // idiom as `migrate::tests::migrations_are_idempotent_mysql`.
        sqlx::raw_sql(
            "CREATE TABLE IF NOT EXISTS one_enterprises (id VARCHAR(255) PRIMARY KEY, provider VARCHAR(64) NULL, external_id VARCHAR(255) NULL, display_name VARCHAR(255) NULL, created_at BIGINT NULL, updated_at BIGINT NULL) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_as_cs;",
        )
        .execute(mysql_db.pool.mysql())
        .await
        .unwrap();
        crate::migrate::run_one_billing_migrations(&mysql_db.pool)
            .await
            .unwrap();
        let svc = BillingService::new(mysql_db.pool.clone(), Arc::new(ManualBillingProvider));

        // Insert, then update-on-conflict (same enterprise_id).
        svc.set_tier("ent1", Tier::Free, Some(5)).await.unwrap();
        svc.set_tier("ent1", Tier::Free, Some(10)).await.unwrap();
        let license = svc.license_of("ent1").await.unwrap();
        assert_eq!(
            license.seat_limit,
            Some(3),
            "unsigned free-tier projection cannot enlarge seats"
        );
        let stored_limit: Option<i64> =
            sqlx::query_scalar("SELECT seat_limit FROM one_enterprise_license WHERE enterprise_id = 'ent1'")
                .fetch_one(mysql_db.pool.mysql())
                .await
                .unwrap();
        assert_eq!(stored_limit, Some(10), "MySQL upsert persisted the local policy");

        svc.set_department_budget("ent1", "dept1", Some(1_000_000))
            .await
            .unwrap();
        svc.set_department_budget("ent1", "dept1", Some(2_000_000))
            .await
            .unwrap();
        let budgets = svc.list_department_budgets("ent1").await.unwrap();
        let dept1 = budgets.iter().find(|d| d.department_id == "dept1").unwrap();
        assert_eq!(dept1.cost_cap_micros, Some(2_000_000));

        mysql_db.cleanup().await.unwrap();
    }

    async fn add_members(_svc: &BillingService, sqlite: &sqlx::SqlitePool, enterprise_id: &str, n: usize) {
        for i in 0..n {
            sqlx::query("INSERT INTO one_enterprise_members (user_id, enterprise_id, role, joined_at, updated_at) VALUES (?, ?, 'member', 0, 0)")
                .bind(format!("u{enterprise_id}{i}"))
                .bind(enterprise_id)
                .execute(sqlite)
                .await
                .unwrap();
        }
    }

    /// ⚠️ The point of company disband cascading into one-billing: every
    /// billing/usage record attributed to the disbanded company must be
    /// gone from every table it can appear in — an unrelated company's
    /// history in the same tables must survive untouched.
    #[tokio::test]
    async fn deleting_enterprise_billing_data_clears_every_table_for_that_company_only() {
        let (svc, sqlite) = service().await;
        for ent in ["ent1", "ent2"] {
            sqlx::query(
                "INSERT INTO one_enterprise_license (enterprise_id, tier, updated_at) VALUES (?, 'enterprise', 0)",
            )
            .bind(ent)
            .execute(&sqlite)
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO one_usage_events (id, user_id, enterprise_id, model, created_at) \
                 VALUES (?, 'u1', ?, 'claude-opus', 0)",
            )
            .bind(format!("evt-{ent}"))
            .bind(ent)
            .execute(&sqlite)
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO one_department_budgets (department_id, enterprise_id, cost_cap_micros, updated_at) \
                 VALUES (?, ?, 1000, 0)",
            )
            .bind(format!("dep-{ent}"))
            .bind(ent)
            .execute(&sqlite)
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO one_media_assets (id, user_id, enterprise_id, kind, file_path, created_at) \
                 VALUES (?, 'u1', ?, 'image', '/tmp/x.png', 0)",
            )
            .bind(format!("asset-{ent}"))
            .bind(ent)
            .execute(&sqlite)
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO one_media_ledger_settings (enterprise_id, retain_prompts, updated_at) VALUES (?, 1, 0)",
            )
            .bind(ent)
            .execute(&sqlite)
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO one_license_activation \
                    (license_id, enterprise_id, customer, tier, issued_at, activated_at, activated_by) \
                 VALUES (?, ?, 'Acme', 'enterprise', 0, 0, 'admin1')",
            )
            .bind(format!("lic-{ent}"))
            .bind(ent)
            .execute(&sqlite)
            .await
            .unwrap();
            sqlx::query("INSERT INTO one_llm_calls (id, enterprise_id, user_id, created_at) VALUES (?, ?, 'u1', 0)")
                .bind(format!("llmcall-{ent}"))
                .bind(ent)
                .execute(&sqlite)
                .await
                .unwrap();
        }

        svc.delete_enterprise_billing_data("ent1").await.unwrap();

        for (table, column) in [
            ("one_enterprise_license", "enterprise_id"),
            ("one_usage_events", "enterprise_id"),
            ("one_llm_calls", "enterprise_id"),
            ("one_department_budgets", "enterprise_id"),
            ("one_media_assets", "enterprise_id"),
            ("one_media_ledger_settings", "enterprise_id"),
            ("one_license_activation", "enterprise_id"),
        ] {
            let gone: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                "SELECT COUNT(*) FROM {table} WHERE {column} = 'ent1'"
            )))
            .fetch_one(&sqlite)
            .await
            .unwrap();
            assert_eq!(gone, 0, "{table} must have no ent1 rows left");
            let survives: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                "SELECT COUNT(*) FROM {table} WHERE {column} = 'ent2'"
            )))
            .fetch_one(&sqlite)
            .await
            .unwrap();
            assert_eq!(survives, 1, "{table} must not have touched ent2's row");
        }
    }

    #[tokio::test]
    async fn personal_no_enterprise_allows_all_and_unlimited_seats() {
        let (svc, _sqlite) = service().await;
        // No enterprise → every feature allowed, seats always addable.
        assert!(svc.resolve_enterprise_id("nobody").await.unwrap().is_none());
        assert!(svc.can_add_seat(None).await.unwrap());
        for f in dream_core_common::license::ALL_FEATURES {
            assert!(svc.entitlement(None, f).await.unwrap(), "personal allows {f:?}");
        }
        // Recording usage with no enterprise is fine (NULL enterprise_id).
        svc.record_turn("nobody", Some("c1"), Some("claude-opus"), None, Some(10), Some(20))
            .await
            .unwrap();
    }

    /// Use a throwaway issuer accepted only by this test service; production
    /// always verifies against the embedded vendor public key.
    async fn force_tier(svc: &BillingService, enterprise_id: &str, tier: Tier, expires_at: Option<i64>) {
        svc.test_trust.store(true, std::sync::atomic::Ordering::Relaxed);
        svc.upsert(
            "INSERT INTO one_enterprise_license (enterprise_id, tier, seat_limit, expires_at, updated_at) \
             VALUES (?, ?, NULL, ?, 0) \
             ON CONFLICT(enterprise_id) DO UPDATE SET tier = excluded.tier, expires_at = excluded.expires_at",
            "INSERT INTO one_enterprise_license (enterprise_id, tier, seat_limit, expires_at, updated_at) \
             VALUES (?, ?, NULL, ?, 0) AS new \
             ON DUPLICATE KEY UPDATE tier = new.tier, expires_at = new.expires_at",
            &db_params![enterprise_id, tier.as_str(), expires_at],
        )
        .await
        .unwrap();
        if tier != Tier::Free {
            let payload: crate::license_key::LicensePayload = serde_json::from_value(serde_json::json!({
                "lid": format!("lic_{enterprise_id}"), "customer": "isolated unit test", "tier": tier.as_str(),
                "iat": 0, "exp": expires_at, "instance_id": enterprise_id,
            }))
            .unwrap();
            let key = fixture_key(&payload);
            svc.upsert(
                "INSERT INTO one_license_activation (license_id, enterprise_id, customer, tier, issued_at, activated_at, activated_by, license_key) VALUES (?, ?, 'test', ?, 0, 0, 'test', ?) ON CONFLICT(license_id) DO UPDATE SET license_key = excluded.license_key",
                "INSERT INTO one_license_activation (license_id, enterprise_id, customer, tier, issued_at, activated_at, activated_by, license_key) VALUES (?, ?, 'test', ?, 0, 0, 'test', ?) AS new ON DUPLICATE KEY UPDATE license_key = new.license_key",
                &db_params![&payload.lid, enterprise_id, tier.as_str(), key],
            ).await.unwrap();
        }
    }

    #[tokio::test]
    async fn free_tier_gates_features_and_caps_seats() {
        let (svc, sqlite) = service().await;
        force_tier(&svc, "ent_free", Tier::Free, None).await;
        // Free: SSO disallowed.
        assert!(!svc.entitlement(Some("ent_free"), Feature::Sso).await.unwrap());
        // Seat cap 3: three ok, fourth blocked.
        add_members(&svc, &sqlite, "ent_free", 3).await;
        assert!(!svc.can_add_seat(Some("ent_free")).await.unwrap());
        // On team → SSO allowed, cap 25.
        force_tier(&svc, "ent_free", Tier::Team, None).await;
        assert!(svc.entitlement(Some("ent_free"), Feature::Sso).await.unwrap());
        assert!(svc.can_add_seat(Some("ent_free")).await.unwrap());
    }

    /// The commercial keystone: a customer's own admin must not be able to
    /// grant themselves a higher tier. Without this the entire licensing
    /// scheme is decorative.
    #[tokio::test]
    async fn set_tier_refuses_upgrade_without_license() {
        let (svc, _sqlite) = service().await;
        force_tier(&svc, "ent_x", Tier::Free, None).await;

        for target in [Tier::Team, Tier::Enterprise] {
            let err = svc.set_tier("ent_x", target, None).await.unwrap_err();
            assert_eq!(
                err.code(),
                "UPGRADE_REQUIRES_LICENSE",
                "raising free → {target:?} must be refused"
            );
        }
        // Still free — the refused calls changed nothing.
        assert!(!svc.entitlement(Some("ent_x"), Feature::Sso).await.unwrap());

        // Downgrades remain self-service.
        force_tier(&svc, "ent_x", Tier::Enterprise, None).await;
        svc.set_tier("ent_x", Tier::Team, None).await.unwrap();
        assert!(!svc.entitlement(Some("ent_x"), Feature::AuditLog).await.unwrap());
        svc.set_tier("ent_x", Tier::Free, None).await.unwrap();
        assert!(!svc.entitlement(Some("ent_x"), Feature::Sso).await.unwrap());
        assert_eq!(svc.license_of("ent_x").await.unwrap().seat_limit, Some(3));
    }

    /// An expired license must degrade to free everywhere at once — including
    /// dropping any seat override it granted.
    #[tokio::test]
    async fn expired_license_degrades_to_free() {
        let (svc, sqlite) = service().await;
        let past = dream_core_common::now_ms() - 1000;
        force_tier(&svc, "ent_exp", Tier::Enterprise, Some(past)).await;
        // Give it an explicit generous seat override too.
        sqlx::query("UPDATE one_enterprise_license SET seat_limit = 500 WHERE enterprise_id = 'ent_exp'")
            .execute(&sqlite)
            .await
            .unwrap();

        // Enterprise features are gone...
        assert!(!svc.entitlement(Some("ent_exp"), Feature::AuditLog).await.unwrap());
        assert!(!svc.entitlement(Some("ent_exp"), Feature::Sso).await.unwrap());
        // ...and the seat cap falls back to free's 3, not the 500 override.
        add_members(&svc, &sqlite, "ent_exp", 3).await;
        assert!(
            !svc.can_add_seat(Some("ent_exp")).await.unwrap(),
            "an expired license must not keep its seat override"
        );

        // A still-valid license keeps working.
        let future = dream_core_common::now_ms() + 60_000;
        force_tier(&svc, "ent_ok", Tier::Enterprise, Some(future)).await;
        assert!(svc.entitlement(Some("ent_ok"), Feature::AuditLog).await.unwrap());
    }

    #[tokio::test]
    async fn unsigned_grandfathered_enterprise_is_treated_as_unofficial_free() {
        let (svc, sqlite) = service().await;
        // Simulate a pre-billing company, then re-run migration (grandfather).
        sqlx::query("INSERT INTO one_enterprises (id, provider, external_id, created_at, updated_at) VALUES ('ent_old', 'feishu', 'x', 0, 0)")
            .execute(&sqlite)
            .await
            .unwrap();
        // Wipe ledger entry so the backfill re-runs against the new row.
        sqlx::query("DELETE FROM _one_migrations WHERE name = 'billing_001_init'")
            .execute(&sqlite)
            .await
            .unwrap();
        crate::migrate::run_one_billing_migrations(&dream_core_db::DbPool::Sqlite(sqlite.clone()))
            .await
            .unwrap();
        // A paid row without an official activation record is not trusted.
        assert!(!svc.entitlement(Some("ent_old"), Feature::AuditLog).await.unwrap());
        let plan = svc.plan("ent_old").await.unwrap();
        assert_eq!(plan.tier, "free");
        assert_eq!(plan.license_status, "unofficial");
        assert_eq!(plan.seat_limit, Some(3));
    }

    /// Price a model in tokens, the way the console's token form does.
    async fn set_token_price(
        svc: &BillingService,
        enterprise_id: &str,
        model: &str,
        tokens: TokenPricesUsdPerMtok,
        by: &str,
    ) -> Result<(), BillingError> {
        svc.set_model_price(
            enterprise_id,
            ModelPriceWrite {
                model,
                currency: PriceCurrency::Usd,
                price: AdminModelPrice {
                    tokens,
                    ..Default::default()
                },
                source: "manual",
                source_note: None,
            },
            by,
        )
        .await
    }

    /// A proxied call costs at the company's price for the model — found by
    /// the name the member requested before the dated name the upstream
    /// echoed — cache hits included; its cache tokens stay out of
    /// `total_tokens` (a billed dimension of the input, not extra volume).
    /// Deleting the price drops the same call back to the built-in table.
    #[tokio::test]
    async fn metered_turn_costs_at_the_price_table_including_cache_traffic() {
        let (svc, sqlite) = service().await;
        add_members(&svc, &sqlite, "ent1", 1).await;
        sqlx::query("UPDATE one_enterprise_members SET user_id = 'alice' WHERE enterprise_id = 'ent1'")
            .execute(&sqlite)
            .await
            .unwrap();
        let turn = MeteredTurn {
            user_id: "alice",
            conversation_id: Some("c1"),
            model: Some("deepseek-v4-1-flash-261017"),
            channel_id: Some("prov_chan_ch1"),
            input_tokens: Some(1_260),
            output_tokens: Some(2_048),
            cache_read_tokens: 97_536,
            cache_write_tokens: 0,
            requested_model: Some("deepseek-flash"),
        };
        let admin = TokenPricesUsdPerMtok {
            input: 1.0,
            output: 4.0,
            cache_read: Some(0.2),
            cache_write: None,
        };
        set_token_price(&svc, "ent1", "deepseek-flash", admin, "admin")
            .await
            .unwrap();
        let last_cost = || async {
            let (total, cost): (i64, i64) = sqlx::query_as(
                "SELECT total_tokens, estimated_cost_micros FROM one_usage_events WHERE user_id = 'alice'                  ORDER BY created_at DESC, rowid DESC LIMIT 1",
            )
            .fetch_one(&sqlite)
            .await
            .unwrap();
            (total, cost)
        };

        svc.record_metered_turn(turn).await.unwrap();
        let (total, cost) = last_cost().await;
        assert_eq!(total, 1_260 + 2_048, "cache hits are not volume");
        // 1260*1 + 2048*4 + 97536*0.2 = 1260 + 8192 + 19507.2 → 28959 micros.
        assert_eq!(cost, 28_959);

        // Priced only under the echoed name: still found.
        svc.delete_model_price("ent1", "deepseek-flash").await.unwrap();
        set_token_price(&svc, "ent1", "deepseek-v4-1-flash-261017", admin, "admin")
            .await
            .unwrap();
        svc.record_metered_turn(turn).await.unwrap();
        assert_eq!(last_cost().await.1, 28_959);

        // No price at all: the built-in table, hits at a tenth of its
        // deepseek input rate ($0.5/M → $0.05/M), still not free.
        svc.delete_model_price("ent1", "deepseek-v4-1-flash-261017")
            .await
            .unwrap();
        svc.record_metered_turn(turn).await.unwrap();
        // 1260*0.5 + 2048*1.5 + 97536*0.05 = 630 + 3072 + 4876.8 → 8579.
        assert_eq!(last_cost().await.1, 8_579);
    }

    /// The price table is per company, and plain server-side turns
    /// (`record_turn`) read it too — not only the model proxy.
    #[tokio::test]
    async fn price_table_is_per_company_and_prices_plain_turns() {
        let (svc, sqlite) = service().await;
        add_members(&svc, &sqlite, "ent1", 1).await;
        sqlx::query("UPDATE one_enterprise_members SET user_id = 'alice' WHERE enterprise_id = 'ent1'")
            .execute(&sqlite)
            .await
            .unwrap();
        let price = |input| TokenPricesUsdPerMtok {
            input,
            output: 2.0,
            cache_read: None,
            cache_write: None,
        };
        set_token_price(&svc, "ent2", "glm-5", price(9.0), "other-admin")
            .await
            .unwrap();
        set_token_price(&svc, "ent1", "glm-5", price(1.0), "admin")
            .await
            .unwrap();
        // Re-pricing replaces, it does not add a second row.
        set_token_price(&svc, "ent1", "glm-5", price(3.0), "admin")
            .await
            .unwrap();
        let listed = svc.list_model_prices("ent1").await.unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].input_usd_per_mtok, 3.0);

        svc.record_turn("alice", Some("c1"), Some("glm-5"), None, Some(1_000), Some(500))
            .await
            .unwrap();
        let cost: i64 =
            sqlx::query_scalar("SELECT estimated_cost_micros FROM one_usage_events WHERE user_id = 'alice'")
                .fetch_one(&sqlite)
                .await
                .unwrap();
        assert_eq!(
            cost,
            1_000 * 3 + 500 * 2,
            "ent1's price, not ent2's or the built-in table"
        );
    }

    /// Image / video / per-request models are priced in the same table, in the
    /// unit they bill — per image, per OUTPUT second (with per-resolution
    /// tiers), per call — and an explicit zero is honoured, not read as unset.
    #[tokio::test]
    async fn price_table_costs_media_per_image_per_second_and_per_request() {
        let (svc, sqlite) = service().await;
        add_members(&svc, &sqlite, "ent1", 1).await;
        sqlx::query("UPDATE one_enterprise_members SET user_id = 'alice' WHERE enterprise_id = 'ent1'")
            .execute(&sqlite)
            .await
            .unwrap();
        let write = |model: &'static str, unit: BillingUnit, usd: f64, tiers: &[(&str, f64)]| {
            let svc = &svc;
            let tiers: std::collections::HashMap<String, f64> =
                tiers.iter().map(|(k, v)| (k.to_string(), *v)).collect();
            async move {
                svc.set_model_price(
                    "ent1",
                    ModelPriceWrite {
                        model,
                        currency: PriceCurrency::Usd,
                        price: AdminModelPrice {
                            unit,
                            unit_price_usd: usd,
                            tiers,
                            ..Default::default()
                        },
                        source: "manual",
                        source_note: None,
                    },
                    "admin",
                )
                .await
                .unwrap()
            }
        };
        write("vid-model", BillingUnit::Second, 0.1, &[("1080p", 0.4)]).await;
        write("img-model", BillingUnit::Image, 0.04, &[]).await;
        write("free-img", BillingUnit::Image, 0.0, &[]).await;
        write("per-call-chat", BillingUnit::Request, 0.02, &[]).await;
        let cost_of = |model: &'static str| {
            let sqlite = sqlite.clone();
            async move {
                sqlx::query_scalar::<_, i64>(
                    "SELECT estimated_cost_micros FROM one_usage_events WHERE model = ? ORDER BY rowid DESC LIMIT 1",
                )
                .bind(model)
                .fetch_one(&sqlite)
                .await
                .unwrap()
            }
        };
        let media =
            |model: &'static str, kind: &'static str, count: i64, secs: i64, tier: Option<&'static str>| MediaUsage {
                user_id: "alice",
                kind,
                model,
                count,
                duration_seconds: secs,
                unit_price_micros: Some(999_999), // a stale per-channel price the table must beat
                tier,
                conversation_id: None,
            };

        svc.record_media_usage(media("vid-model", "video", 2, 8, None))
            .await
            .unwrap();
        assert_eq!(cost_of("vid-model").await, 1_600_000, "2 clips x 8s x $0.10/s");
        svc.record_media_usage(media("vid-model", "video", 1, 5, Some("1080p")))
            .await
            .unwrap();
        assert_eq!(cost_of("vid-model").await, 2_000_000, "the 1080p tier price applies");
        svc.record_media_usage(media("img-model", "image", 4, 0, None))
            .await
            .unwrap();
        assert_eq!(cost_of("img-model").await, 160_000);
        svc.record_media_usage(media("free-img", "image", 3, 0, None))
            .await
            .unwrap();
        assert_eq!(
            cost_of("free-img").await,
            0,
            "an explicit zero price is free, not 'unpriced'"
        );

        // A chat model billed per call ignores token counts.
        svc.record_metered_turn(MeteredTurn {
            user_id: "alice",
            conversation_id: None,
            model: Some("per-call-chat"),
            channel_id: None,
            input_tokens: Some(50_000),
            output_tokens: Some(9_000),
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            requested_model: None,
        })
        .await
        .unwrap();
        assert_eq!(cost_of("per-call-chat").await, 20_000);
    }

    /// A price entered in RMB costs in dollars at the fixed rate (7), for tokens and for
    /// media alike; the same digits entered in USD are dollars; the list hands the
    /// price back as entered.
    #[tokio::test]
    async fn rmb_prices_are_costed_in_dollars_at_the_fixed_rate() {
        let (svc, sqlite) = service().await;
        add_members(&svc, &sqlite, "ent1", 1).await;
        sqlx::query("UPDATE one_enterprise_members SET user_id = 'alice' WHERE enterprise_id = 'ent1'")
            .execute(&sqlite)
            .await
            .unwrap();
        let write = |model: &'static str, currency, price| ModelPriceWrite {
            model,
            currency,
            price,
            source: "manual",
            source_note: None,
        };
        let tokens = |input: f64| AdminModelPrice {
            tokens: TokenPricesUsdPerMtok {
                input,
                output: input * 2.0,
                cache_read: None,
                cache_write: None,
            },
            ..Default::default()
        };
        let turn = || MeteredTurn {
            user_id: "alice",
            conversation_id: None,
            model: Some("rmb-model"),
            channel_id: None,
            input_tokens: Some(1_000_000),
            output_tokens: Some(1_000_000),
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            requested_model: None,
        };
        let last_cost = |model: &'static str| {
            let sqlite = sqlite.clone();
            async move {
                sqlx::query_scalar::<_, i64>(
                    "SELECT estimated_cost_micros FROM one_usage_events WHERE model = ? ORDER BY rowid DESC LIMIT 1",
                )
                .bind(model)
                .fetch_one(&sqlite)
                .await
                .unwrap()
            }
        };

        // ¥7 in / ¥14 out per million → $1 + $2.
        svc.set_model_price("ent1", write("rmb-model", PriceCurrency::Cny, tokens(7.0)), "admin")
            .await
            .unwrap();
        svc.record_metered_turn(turn()).await.unwrap();
        assert_eq!(last_cost("rmb-model").await, 3_000_000);

        // The list hands the price back as entered (RMB), not converted.
        let listed = svc.list_model_prices("ent1").await.unwrap();
        assert_eq!(
            (listed[0].currency.as_str(), listed[0].input_usd_per_mtok),
            ("CNY", 7.0)
        );

        // The same digits in USD are dollars.
        svc.set_model_price("ent1", write("rmb-model", PriceCurrency::Usd, tokens(7.0)), "admin")
            .await
            .unwrap();
        svc.record_metered_turn(turn()).await.unwrap();
        assert_eq!(last_cost("rmb-model").await, 21_000_000);

        // Media: ¥0.28 per image is $0.04; ¥0.7 per second of output is $0.10.
        svc.set_model_price(
            "ent1",
            write(
                "rmb-image",
                PriceCurrency::Cny,
                AdminModelPrice {
                    unit: BillingUnit::Image,
                    unit_price_usd: 0.28,
                    ..Default::default()
                },
            ),
            "admin",
        )
        .await
        .unwrap();
        svc.record_media_usage(MediaUsage {
            user_id: "alice",
            kind: "image",
            model: "rmb-image",
            count: 2,
            duration_seconds: 0,
            unit_price_micros: None,
            tier: None,
            conversation_id: None,
        })
        .await
        .unwrap();
        assert_eq!(last_cost("rmb-image").await, 80_000);
    }

    /// A malformed price would silently cost calls at zero or negative; it is
    /// refused instead. Zero itself is a real price.
    #[tokio::test]
    async fn malformed_prices_are_refused() {
        let (svc, _sqlite) = service().await;
        let price = |input: f64| TokenPricesUsdPerMtok {
            input,
            output: 1.0,
            cache_read: None,
            cache_write: None,
        };
        for bad in [-1.0, f64::NAN, f64::INFINITY] {
            assert!(
                set_token_price(&svc, "ent1", "m", price(bad), "admin").await.is_err(),
                "{bad}"
            );
        }
        assert!(set_token_price(&svc, "ent1", "  ", price(1.0), "admin").await.is_err());
        let negative_cache = TokenPricesUsdPerMtok {
            cache_read: Some(-0.1),
            ..price(1.0)
        };
        assert!(
            set_token_price(&svc, "ent1", "m", negative_cache, "admin")
                .await
                .is_err()
        );
        set_token_price(&svc, "ent1", "self-hosted", price(0.0), "admin")
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn per_user_rankings_name_each_members_department() {
        let (svc, pool) = service().await;
        sqlx::raw_sql(
            "ALTER TABLE one_user_org ADD COLUMN org_unit_path TEXT;
             CREATE TABLE one_departments (id TEXT PRIMARY KEY, parent_id TEXT, name TEXT NOT NULL);
             CREATE TABLE one_sso_identities (user_id TEXT NOT NULL, org_unit_path TEXT, last_seen_at INTEGER NOT NULL);
             INSERT INTO one_departments VALUES ('root', NULL, '研发中心'), ('sec', 'root', '信息安全部'), ('loop', 'loop', '环');
             INSERT INTO one_enterprise_members (user_id, enterprise_id, role, joined_at, updated_at) VALUES
                 ('tree', 'ent', 'member', 0, 0), ('directory', 'ent', 'member', 0, 0), ('sso', 'ent', 'member', 0, 0),
                 ('nobody', 'ent', 'member', 0, 0), ('two', 'ent', 'member', 0, 0), ('cycle', 'ent', 'member', 0, 0);
             INSERT INTO one_user_org (user_id, tenant_id, department_id, org_unit_path) VALUES
                 ('tree', 't1', 'sec', '公司 / 旧路径'),
                 ('directory', 't1', NULL, '公司 / 安全中心'),
                 ('nobody', 't1', 'deleted-dept', '  '),
                 ('two', 't1', NULL, '公司 / 甲组'),
                 ('two', 't2', NULL, '公司 / 乙组'),
                 ('cycle', 't1', 'loop', NULL);
             INSERT INTO one_active_tenant VALUES ('two', 't2');
             INSERT INTO one_sso_identities VALUES ('sso', '公司 / 旧部门', 1), ('sso', '公司 / 新部门', 2);",
        )
        .execute(&pool)
        .await
        .unwrap();
        for user in ["tree", "directory", "sso", "nobody", "two", "cycle"] {
            svc.record_turn(user, None, Some("claude-opus-4-8"), None, Some(10), Some(10))
                .await
                .unwrap();
        }

        let summary = svc.usage_summary("ent", 0).await.unwrap();
        let department = |user: &str| {
            let bucket = summary.by_user.iter().find(|b| b.key == user).unwrap();
            bucket.department.clone()
        };
        assert_eq!(department("tree").as_deref(), Some("研发中心 / 信息安全部"));
        assert_eq!(department("directory").as_deref(), Some("公司 / 安全中心"));
        assert_eq!(department("sso").as_deref(), Some("公司 / 新部门"));
        assert_eq!(department("two").as_deref(), Some("公司 / 乙组"));
        assert_eq!(department("nobody"), None);
        assert_eq!(department("cycle").unwrap().split(" / ").count(), 16);
        assert!(
            summary.by_model.iter().all(|b| b.department.is_none()),
            "only people have departments"
        );

        let wire = serde_json::to_value(&summary).unwrap();
        let rows = wire["byUser"].as_array().unwrap();
        let nobody = rows.iter().find(|r| r["key"] == "nobody").unwrap();
        assert!(nobody.get("department").is_none());

        let report = svc.enterprise_report(&company("ent"), 0).await.unwrap();
        let top = report.top_users.iter().find(|u| u.user_id == "tree").unwrap();
        assert_eq!(top.department.as_deref(), Some("研发中心 / 信息安全部"));
    }

    #[tokio::test]
    async fn usage_summary_aggregates() {
        let (svc, sqlite) = service().await;
        add_members(&svc, &sqlite, "ent1", 1).await;
        // Map the recording user to ent1 so record_turn resolves it.
        sqlx::query("UPDATE one_enterprise_members SET user_id = 'alice' WHERE enterprise_id = 'ent1'")
            .execute(&sqlite)
            .await
            .unwrap();
        svc.record_turn("alice", Some("c1"), Some("claude-opus-4-8"), None, Some(100), Some(200))
            .await
            .unwrap();
        svc.record_turn("alice", Some("c1"), Some("claude-opus-4-8"), None, Some(50), Some(50))
            .await
            .unwrap();
        let summary = svc.usage_summary("ent1", 0).await.unwrap();
        assert_eq!(summary.total_turns, 2);
        assert_eq!(summary.total_tokens, 400);
        assert!(summary.estimated_cost_micros > 0);
        assert_eq!(summary.by_user.len(), 1);
        assert_eq!(summary.by_user[0].key, "alice");
        assert_eq!(summary.by_model[0].key, "claude-opus-4-8");
    }

    /// The channel dimension (P1-4) must keep three row origins apart: an
    /// enterprise channel (raw `providers.id`, `prov_chan_<channel_id>`), a
    /// personally configured provider (an id with no registry row), and rows
    /// written before the column existed (NULL). The NULL bucket is labelled
    /// `unknown` — same convention as a NULL model — and none of the three may
    /// fold into each other, or the channel report quietly overcounts one and
    /// undercounts the rest.
    #[tokio::test]
    async fn usage_summary_buckets_channel_and_never_mixes_sources() {
        let (svc, sqlite) = service().await;
        add_members(&svc, &sqlite, "ent1", 1).await;
        sqlx::query("UPDATE one_enterprise_members SET user_id = 'alice' WHERE enterprise_id = 'ent1'")
            .execute(&sqlite)
            .await
            .unwrap();
        svc.record_turn(
            "alice",
            Some("c1"),
            Some("claude-opus-4-8"),
            Some("prov_chan_chanA"),
            Some(10),
            Some(10),
        )
        .await
        .unwrap();
        svc.record_turn(
            "alice",
            Some("c1"),
            Some("gpt-4"),
            Some("prov_chan_chanA"),
            Some(10),
            Some(10),
        )
        .await
        .unwrap();
        svc.record_turn(
            "alice",
            Some("c1"),
            Some("claude-opus-4-8"),
            Some("personal-provider"),
            Some(10),
            Some(10),
        )
        .await
        .unwrap();
        // Pre-P1-4 row shape: no channel at all.
        svc.record_turn("alice", Some("c1"), Some("gpt-4"), None, Some(10), Some(10))
            .await
            .unwrap();

        let summary = svc.usage_summary("ent1", 0).await.unwrap();
        assert_eq!(summary.by_channel.len(), 3, "three sources, three buckets");
        let bucket = |key: &str| {
            summary
                .by_channel
                .iter()
                .find(|b| b.key == key)
                .unwrap_or_else(|| panic!("missing channel bucket {key}"))
        };
        assert_eq!(bucket("prov_chan_chanA").turns, 2);
        assert_eq!(bucket("prov_chan_chanA").total_tokens, 40);
        assert_eq!(bucket("personal-provider").turns, 1);
        assert_eq!(bucket("unknown").turns, 1);
        // Channel is an orthogonal dimension: the model buckets are unaffected.
        assert_eq!(summary.by_model.len(), 2);
        // The detail behind both: one row per member x model x channel, adding
        // up to the same totals.
        let mut detail: Vec<(&str, &str, i64, i64, i64)> = summary
            .breakdown
            .iter()
            .map(|r| {
                (
                    r.model.as_str(),
                    r.channel.as_str(),
                    r.turns,
                    r.input_tokens,
                    r.total_tokens,
                )
            })
            .collect();
        detail.sort_unstable();
        assert_eq!(
            detail,
            [
                ("claude-opus-4-8", "personal-provider", 1, 10, 20),
                ("claude-opus-4-8", "prov_chan_chanA", 1, 10, 20),
                ("gpt-4", "prov_chan_chanA", 1, 10, 20),
                ("gpt-4", "unknown", 1, 10, 20),
            ]
        );
        assert!(summary.breakdown.iter().all(|r| r.user_id == "alice"));
        assert!(!summary.breakdown_truncated);
        // The raw row keeps the column verbatim — the frontend, not this
        // crate, strips the `prov_chan_` prefix and resolves display names.
        let page = svc
            .list_usage_events(&company("ent1"), 0, None, None, 50, 0)
            .await
            .unwrap();
        let event = page
            .events
            .iter()
            .find(|e| {
                e.model.as_deref() == Some("gpt-4")
                    && e.conversation_id.as_deref() == Some("c1")
                    && e.input_tokens == Some(10)
                    && e.output_tokens == Some(10)
            })
            .unwrap();
        assert!(
            event.channel_id.is_none(),
            "None channel must read back as NULL, not 'unknown'"
        );
    }

    /// Raw-row fixtures for the P1-3 report tests. The report is a READ
    /// surface; its write path (`record_llm_call` / `record_turn`) is covered
    /// by its own tests, so these bypass enterprise resolution and place rows
    /// with exact timestamps — percentile and window math needs that control.
    async fn add_usage_event_at(
        sqlite: &sqlx::SqlitePool,
        _svc: &BillingService,
        enterprise_id: &str,
        user_id: &str,
        total_tokens: i64,
        created_at: i64,
    ) {
        sqlx::query(
            "INSERT INTO one_usage_events (id, user_id, enterprise_id, total_tokens, created_at) \
             VALUES (?, ?, ?, ?, ?)",
        )
        .bind(generate_prefixed_id("evt"))
        .bind(user_id)
        .bind(enterprise_id)
        .bind(total_tokens)
        .bind(created_at)
        .execute(sqlite)
        .await
        .unwrap();
    }

    async fn add_llm_call_at(
        sqlite: &sqlx::SqlitePool,
        _svc: &BillingService,
        enterprise_id: &str,
        duration_ms: Option<i64>,
        error: Option<&str>,
        created_at: i64,
    ) {
        sqlx::query(
            "INSERT INTO one_llm_calls (id, enterprise_id, user_id, duration_ms, error, created_at) \
             VALUES (?, ?, 'u1', ?, ?, ?)",
        )
        .bind(generate_prefixed_id("llmcall"))
        .bind(enterprise_id)
        .bind(duration_ms)
        .bind(error)
        .bind(created_at)
        .execute(sqlite)
        .await
        .unwrap();
    }

    /// WAU/MAU are FIXED trailing windows from now (not scoped by `since`):
    /// a user active only 6 days ago is weekly-active even when the report's
    /// spend window reaches further back, and a 40-day-old user is neither.
    /// Other companies' rows never leak into the count.
    #[tokio::test]
    async fn wau_and_mau_count_distinct_users_over_their_fixed_windows() {
        let (svc, sqlite) = service().await;
        let now = now_ms();
        const DAY: i64 = 24 * 3600 * 1000;
        add_usage_event_at(&sqlite, &svc, "ent1", "u-now", 10, now).await;
        add_usage_event_at(&sqlite, &svc, "ent1", "u-6d", 10, now - 6 * DAY).await;
        add_usage_event_at(&sqlite, &svc, "ent1", "u-10d", 10, now - 10 * DAY).await;
        add_usage_event_at(&sqlite, &svc, "ent1", "u-40d", 10, now - 40 * DAY).await;
        // Another company's active user must not be counted for ent1.
        add_usage_event_at(&sqlite, &svc, "ent2", "u-other", 10, now).await;

        let report = svc.enterprise_report(&company("ent1"), 0).await.unwrap();
        assert_eq!(report.wau, 2, "now + 6d ago");
        assert_eq!(report.mau, 3, "now + 6d + 10d ago; 40d falls outside");
    }

    /// Per-capita tokens divide by ACTIVE users in the window; a company with
    /// no activity reports 0 (there is no average to average).
    #[tokio::test]
    async fn avg_tokens_per_user_divides_by_active_users_and_survives_zero() {
        let (svc, sqlite) = service().await;
        let now = now_ms();
        add_usage_event_at(&sqlite, &svc, "ent1", "alice", 100, now).await;
        add_usage_event_at(&sqlite, &svc, "ent1", "bob", 300, now).await;
        add_usage_event_at(&sqlite, &svc, "ent1", "bob", 100, now).await;

        let report = svc.enterprise_report(&company("ent1"), 0).await.unwrap();
        assert_eq!(report.avg_tokens_per_user, 250.0, "500 tokens / 2 users");

        let empty = svc.enterprise_report(&company("ent_empty"), 0).await.unwrap();
        assert_eq!(empty.avg_tokens_per_user, 0.0, "no active users → 0, not NaN");
        assert_eq!(empty.wau, 0);
        assert_eq!(empty.mau, 0);
    }

    /// Top10 ranks by window tokens DESC and truncates at 10 — a token-heavy
    /// single user must outrank a chatty but lightweight one.
    #[tokio::test]
    async fn top_users_are_token_ranked_and_truncated_to_ten() {
        let (svc, sqlite) = service().await;
        let now = now_ms();
        for i in 0..12_i64 {
            // 12 users, tokens 100..1200; one user gets a second turn so the
            // ranking demonstrably aggregates, not just sorts rows.
            add_usage_event_at(&sqlite, &svc, "ent1", &format!("user{i}"), i * 100, now).await;
            if i == 11 {
                add_usage_event_at(&sqlite, &svc, "ent1", "user11", 50, now).await;
            }
        }

        let report = svc.enterprise_report(&company("ent1"), 0).await.unwrap();
        assert_eq!(report.top_users.len(), 10, "truncated to ten");
        assert_eq!(report.top_users[0].user_id, "user11");
        assert_eq!(report.top_users[0].total_tokens, 1100 + 50);
        assert_eq!(report.top_users[1].user_id, "user10");
        assert_eq!(report.top_users[9].user_id, "user2", "user0/user1 fall off the list");
        assert_eq!(
            report.top_users[0].estimated_cost_micros, 0,
            "raw inserts carry no cost"
        );
    }

    /// Hand-computable percentiles: 10 measured durations [100..1900 step 200]
    /// → P50 = sorted[floor(9*0.5)] = 900, P95 = sorted[floor(9*0.95)] = 1700.
    /// Same window also feeds the call counts and the success rate.
    #[tokio::test]
    async fn latency_percentiles_success_rate_and_counts_on_a_hand_computable_sample() {
        let (svc, sqlite) = service().await;
        let now = now_ms();
        for i in 0..10_i64 {
            let error = if i < 2 { Some("boom") } else { None };
            add_llm_call_at(&sqlite, &svc, "ent1", Some(100 + 200 * i), error, now).await;
        }

        let report = svc.enterprise_report(&company("ent1"), 0).await.unwrap();
        assert_eq!(report.latency_p50, Some(900));
        assert_eq!(report.latency_p95, Some(1700));
        assert_eq!(report.llm_call_count, 10);
        assert_eq!(report.llm_error_count, 2);
        assert_eq!(report.tool_success_rate, Some(0.8), "8 of 10 completed without error");
    }

    /// The honesty gate: 9 measured calls is below [`MIN_LATENCY_SAMPLES`], so
    /// both percentiles publish as `null` — but the trend still reports what
    /// was measured that day, and the success rate still exists (it is a
    /// ratio, not a distribution).
    #[tokio::test]
    async fn latency_percentiles_are_null_below_ten_samples_but_the_rest_still_reports() {
        let (svc, sqlite) = service().await;
        let now = now_ms();
        for i in 0..9_i64 {
            add_llm_call_at(&sqlite, &svc, "ent1", Some(100 + i), None, now).await;
        }

        let report = svc.enterprise_report(&company("ent1"), 0).await.unwrap();
        assert_eq!(report.latency_p50, None);
        assert_eq!(report.latency_p95, None);
        assert_eq!(report.tool_success_rate, Some(1.0));
        assert_eq!(report.llm_call_count, 9);
        assert_eq!(report.latency_trend.len(), 1);
        assert_eq!(report.latency_trend[0].samples, 9);
    }

    /// NULL durations (delegates, unmeasured attempts) are excluded from the
    /// percentile inputs — they are "not measured", not "measured at 0".
    #[tokio::test]
    async fn null_durations_do_not_count_as_zero_in_percentiles() {
        let (svc, sqlite) = service().await;
        let now = now_ms();
        for i in 0..9_i64 {
            add_llm_call_at(&sqlite, &svc, "ent1", Some(100 + 200 * i), None, now).await;
        }
        // One delegate/unmeasured row on top: with it the table has 10 calls
        // but still only 9 measured durations, so the gate must stay shut.
        add_llm_call_at(&sqlite, &svc, "ent1", None, None, now).await;

        let report = svc.enterprise_report(&company("ent1"), 0).await.unwrap();
        assert_eq!(report.llm_call_count, 10);
        assert_eq!(report.latency_p50, None, "9 measured < 10 measured");
    }

    /// The trend buckets per UTC day and each day reports ITS OWN percentiles
    /// from exactly the samples it contains.
    #[tokio::test]
    async fn latency_trend_buckets_by_utc_day() {
        let (svc, sqlite) = service().await;
        let now = now_ms();
        const DAY: i64 = 24 * 3600 * 1000;
        add_llm_call_at(&sqlite, &svc, "ent1", Some(100), None, now).await;
        add_llm_call_at(&sqlite, &svc, "ent1", Some(300), None, now).await;
        add_llm_call_at(&sqlite, &svc, "ent1", Some(1000), None, now - DAY).await;

        let report = svc.enterprise_report(&company("ent1"), 0).await.unwrap();
        assert_eq!(report.latency_trend.len(), 2, "two distinct days");
        let today = report.latency_trend.iter().find(|p| p.samples == 2).unwrap();
        assert_eq!(today.p50, 100, "sorted[0] of a 2-sample day");
        assert_eq!(today.p95, 100);
        let yesterday = report.latency_trend.iter().find(|p| p.samples == 1).unwrap();
        assert_eq!(yesterday.p50, 1000);
        assert_eq!(yesterday.p95, 1000);
        assert!(
            report
                .latency_trend
                .iter()
                .all(|p| p.day.len() == 10 && p.day.as_bytes()[4] == b'-'),
            "day keys are YYYY-MM-DD"
        );
    }

    /// A brand-new company (personal install, empty tables) must get a
    /// well-formed report — every percentile null, every count zero, no 500.
    #[tokio::test]
    async fn empty_tables_report_nulls_and_zeros_without_erroring() {
        let (svc, _sqlite) = service().await;

        let report = svc.enterprise_report(&company("ent1"), 0).await.unwrap();
        assert_eq!(report.wau, 0);
        assert_eq!(report.mau, 0);
        assert_eq!(report.avg_tokens_per_user, 0.0);
        assert_eq!(report.latency_p50, None);
        assert_eq!(report.latency_p95, None);
        assert!(report.latency_trend.is_empty());
        assert_eq!(report.tool_success_rate, None, "no calls → no rate");
        assert!(report.top_users.is_empty());
        assert_eq!(report.llm_call_count, 0);
        assert_eq!(report.llm_error_count, 0);
    }

    /// Real MySQL: `enterprise_report`'s latency-percentile query bucketed its
    /// `one_llm_calls` rows by day with a hardcoded SQLite `strftime(...,
    /// 'unixepoch')` — which MySQL has no such function for, so the whole
    /// `GET /api/one/billing/enterprise-report` page 500'd
    /// (`FUNCTION ... strftime does not exist`) on any MySQL deployment, even
    /// with zero rows (the query still executes). It now goes through the
    /// `day_bucket_expr` dialect helper like `usage_summary`'s by_day.
    /// Requires `DREAM_TEST_MYSQL_URL`; skipped when unset.
    #[tokio::test]
    async fn enterprise_report_latency_trend_buckets_by_day_on_mysql() {
        let Some(mysql_db) = dream_core_db::testing::mysql_test_pool().await else {
            eprintln!("skipping: DREAM_TEST_MYSQL_URL not set");
            return;
        };
        sqlx::raw_sql(
            "CREATE TABLE IF NOT EXISTS one_enterprises (id VARCHAR(255) PRIMARY KEY, provider VARCHAR(64) NULL, external_id VARCHAR(255) NULL, display_name VARCHAR(255) NULL, created_at BIGINT NULL, updated_at BIGINT NULL) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_as_cs;",
        )
        .execute(mysql_db.pool.mysql())
        .await
        .unwrap();
        // The report's scope predicates also read the organization tables;
        // mirror the SQLite fixture instead of omitting its dependencies.
        sqlx::raw_sql(
            "CREATE TABLE one_user_org (user_id VARCHAR(255) NOT NULL, tenant_id VARCHAR(255) NOT NULL, role VARCHAR(32) NOT NULL DEFAULT 'member', department_id VARCHAR(255), PRIMARY KEY(user_id, tenant_id));
             CREATE TABLE one_active_tenant (user_id VARCHAR(255) PRIMARY KEY, tenant_id VARCHAR(255) NOT NULL);
             CREATE TABLE one_enterprise_members (user_id VARCHAR(255) PRIMARY KEY, enterprise_id VARCHAR(255) NOT NULL, role VARCHAR(32) NOT NULL DEFAULT 'member', seat_status VARCHAR(32) NOT NULL DEFAULT 'active');",
        )
        .execute(mysql_db.pool.mysql())
        .await
        .unwrap();
        crate::migrate::run_one_billing_migrations(&mysql_db.pool)
            .await
            .unwrap();
        let svc = BillingService::new(mysql_db.pool.clone(), Arc::new(ManualBillingProvider));

        // Zero data: the report must build without erroring (this is the exact
        // path that 500'd — the query runs regardless of row count).
        let empty = svc.enterprise_report(&company("ent_empty"), 0).await.unwrap();
        assert!(empty.latency_trend.is_empty());
        assert_eq!(empty.llm_call_count, 0);
        assert_eq!(empty.latency_p50, None);

        // Two fixed UTC days: 2033-05-18 (12 measured calls, 2 errored) and
        // 2033-05-19 (1 measured call). Timestamps are pinned so the bucket
        // strings are exact — proving MySQL's DATE_FORMAT path buckets right.
        const DAY_A_MS: i64 = 2_000_000_000_000; // 2033-05-18T03:33:20Z
        const DAY_MS: i64 = 24 * 3600 * 1000;
        for i in 0..12_i64 {
            let error = if i < 2 { Some("boom") } else { None };
            sqlx::query(
                "INSERT INTO one_llm_calls (id, enterprise_id, user_id, duration_ms, error, created_at) \
                 VALUES (?, 'ent1', 'u1', ?, ?, ?)",
            )
            .bind(format!("a{i}"))
            .bind(100 + 100 * i)
            .bind(error)
            .bind(DAY_A_MS)
            .execute(mysql_db.pool.mysql())
            .await
            .unwrap();
        }
        sqlx::query(
            "INSERT INTO one_llm_calls (id, enterprise_id, user_id, duration_ms, error, created_at) \
             VALUES ('b0', 'ent1', 'u1', 5000, NULL, ?)",
        )
        .bind(DAY_A_MS + DAY_MS)
        .execute(mysql_db.pool.mysql())
        .await
        .unwrap();

        let report = svc.enterprise_report(&company("ent1"), 0).await.unwrap();
        assert_eq!(report.llm_call_count, 13);
        assert_eq!(report.llm_error_count, 2);
        // 13 measured durations ≥ MIN_LATENCY_SAMPLES → window percentiles publish.
        assert!(report.latency_p50.is_some());
        assert!(report.latency_p95.is_some());

        assert_eq!(report.latency_trend.len(), 2, "two distinct UTC days");
        let day_a = report.latency_trend.iter().find(|p| p.day == "2033-05-18").unwrap();
        assert_eq!(day_a.samples, 12);
        let day_b = report.latency_trend.iter().find(|p| p.day == "2033-05-19").unwrap();
        assert_eq!(day_b.samples, 1);
        assert_eq!(day_b.p50, 5000, "single-sample day reports its one measurement");
        assert_eq!(day_b.p95, 5000);

        mysql_db.cleanup().await.unwrap();
    }

    #[tokio::test]
    async fn list_usage_events_filters_and_paginates() {
        let (svc, sqlite) = service().await;
        add_members(&svc, &sqlite, "ent1", 1).await;
        sqlx::query("UPDATE one_enterprise_members SET user_id = 'alice' WHERE enterprise_id = 'ent1'")
            .execute(&sqlite)
            .await
            .unwrap();
        for i in 0..3 {
            svc.record_turn(
                "alice",
                Some("c1"),
                Some("claude-opus-4-8"),
                None,
                Some(10 + i),
                Some(20),
            )
            .await
            .unwrap();
        }
        svc.record_turn("alice", Some("c1"), Some("gpt-4"), None, Some(5), Some(5))
            .await
            .unwrap();

        let all = svc
            .list_usage_events(&company("ent1"), 0, None, None, 50, 0)
            .await
            .unwrap();
        assert_eq!(all.total, 4);
        assert_eq!(all.events.len(), 4);
        // Newest first.
        assert!(all.events[0].created_at >= all.events[3].created_at);

        let by_model = svc
            .list_usage_events(&company("ent1"), 0, None, Some("gpt-4"), 50, 0)
            .await
            .unwrap();
        assert_eq!(by_model.total, 1);
        assert_eq!(by_model.events[0].model.as_deref(), Some("gpt-4"));

        let page1 = svc
            .list_usage_events(&company("ent1"), 0, None, None, 2, 0)
            .await
            .unwrap();
        let page2 = svc
            .list_usage_events(&company("ent1"), 0, None, None, 2, 2)
            .await
            .unwrap();
        assert_eq!(
            page1.total, 4,
            "total reflects the whole filtered set, not just this page"
        );
        assert_eq!(page1.events.len(), 2);
        assert_eq!(page2.events.len(), 2);
        let page1_ids: std::collections::HashSet<_> = page1.events.iter().map(|e| e.id.clone()).collect();
        let page2_ids: std::collections::HashSet<_> = page2.events.iter().map(|e| e.id.clone()).collect();
        assert!(page1_ids.is_disjoint(&page2_ids), "pages must not overlap");
    }

    #[tokio::test]
    async fn list_usage_events_is_scoped_per_enterprise() {
        let (svc, sqlite) = service().await;
        add_members(&svc, &sqlite, "ent1", 1).await;
        add_members(&svc, &sqlite, "ent2", 1).await;
        sqlx::query("UPDATE one_enterprise_members SET user_id = 'alice' WHERE enterprise_id = 'ent1'")
            .execute(&sqlite)
            .await
            .unwrap();
        sqlx::query("UPDATE one_enterprise_members SET user_id = 'bob' WHERE enterprise_id = 'ent2'")
            .execute(&sqlite)
            .await
            .unwrap();
        svc.record_turn("alice", Some("c1"), Some("claude-opus-4-8"), None, Some(10), Some(10))
            .await
            .unwrap();
        svc.record_turn("bob", Some("c2"), Some("claude-opus-4-8"), None, Some(10), Some(10))
            .await
            .unwrap();

        let ent1_events = svc
            .list_usage_events(&company("ent1"), 0, None, None, 50, 0)
            .await
            .unwrap();
        assert_eq!(ent1_events.total, 1);
        assert_eq!(ent1_events.events[0].user_id, "alice");
    }

    #[tokio::test]
    async fn list_sessions_groups_by_conversation_and_lists_every_model_used() {
        let (svc, sqlite) = service().await;
        add_members(&svc, &sqlite, "ent1", 1).await;
        sqlx::query("UPDATE one_enterprise_members SET user_id = 'alice' WHERE enterprise_id = 'ent1'")
            .execute(&sqlite)
            .await
            .unwrap();
        svc.record_turn("alice", Some("c1"), Some("claude-opus-4-8"), None, Some(100), Some(100))
            .await
            .unwrap();
        svc.record_turn("alice", Some("c1"), Some("gpt-4"), None, Some(50), Some(50))
            .await
            .unwrap();
        svc.record_turn("alice", Some("c2"), Some("claude-opus-4-8"), None, Some(10), Some(10))
            .await
            .unwrap();
        // No conversation_id: must be excluded from sessions, not merged into
        // a misleading "no conversation" bucket.
        svc.record_turn("alice", None, Some("claude-opus-4-8"), None, Some(999), Some(999))
            .await
            .unwrap();

        let page = svc.list_sessions(&company("ent1"), 0, 50, 0).await.unwrap();
        assert_eq!(page.total, 2);
        let c1 = page.sessions.iter().find(|s| s.conversation_id == "c1").unwrap();
        assert_eq!(c1.turn_count, 2);
        assert_eq!(c1.total_tokens, 300);
        assert_eq!(c1.user_id, "alice");
        let mut models = c1.models.clone();
        models.sort();
        assert_eq!(models, vec!["claude-opus-4-8".to_owned(), "gpt-4".to_owned()]);

        let c2 = page.sessions.iter().find(|s| s.conversation_id == "c2").unwrap();
        assert_eq!(c2.turn_count, 1);
    }

    /// dream conversations have no other way to surface a session cost (the
    /// ACP-only `/usage` snapshot structurally never fires for them — see
    /// `AgentInstance::get_usage`), so the frontend sums this directly.
    /// Personal/no-enterprise users must work too: `conversation_cost` is
    /// scoped by `user_id`, not by company membership.
    #[tokio::test]
    async fn conversation_cost_sums_every_turn_for_that_conversation() {
        let (svc, _sqlite) = service().await;
        svc.record_turn(
            "solo",
            Some("conv_x"),
            Some("claude-opus-4-8"),
            None,
            Some(100),
            Some(200),
        )
        .await
        .unwrap();
        svc.record_turn(
            "solo",
            Some("conv_x"),
            Some("claude-opus-4-8"),
            None,
            Some(50),
            Some(50),
        )
        .await
        .unwrap();
        // A different conversation for the same user must not bleed in.
        svc.record_turn(
            "solo",
            Some("conv_y"),
            Some("claude-opus-4-8"),
            None,
            Some(9_999),
            Some(9_999),
        )
        .await
        .unwrap();

        let cost = svc.conversation_cost("solo", "conv_x").await.unwrap();
        assert!(cost > 0);

        let single_turn_cost = svc.conversation_cost("solo", "conv_y").await.unwrap();
        // conv_y's lone turn has far more tokens than conv_x's two turns
        // combined; if the query were not scoping by conversation_id, conv_x's
        // total would exceed it instead of the other way around.
        assert!(single_turn_cost > cost);
    }

    #[tokio::test]
    async fn conversation_cost_is_zero_for_a_conversation_with_no_turns_yet() {
        let (svc, _sqlite) = service().await;
        assert_eq!(svc.conversation_cost("solo", "brand_new_conv").await.unwrap(), 0);
    }

    /// The dashboard has to name the models nothing priced, because a zero-cost
    /// media call consumes none of the spend cap — the cap quietly stops binding
    /// for that model, and the only fix is an admin entering a unit price. This
    /// is the visibility half of that (option 2), deliberately instead of
    /// inventing a fallback rate.
    #[tokio::test]
    async fn usage_summary_names_the_media_models_nothing_priced() {
        let (svc, sqlite) = service().await;
        add_members(&svc, &sqlite, "ent1", 1).await;
        sqlx::query("UPDATE one_enterprise_members SET user_id = 'alice' WHERE enterprise_id = 'ent1'")
            .execute(&sqlite)
            .await
            .unwrap();

        let usage = |model: &'static str, price: Option<i64>| MediaUsage {
            user_id: "alice",
            kind: "image",
            model,
            count: 1,
            duration_seconds: 0,
            unit_price_micros: price,
            tier: None,
            conversation_id: None,
        };

        // Nothing prices these two.
        svc.record_media_usage(usage("our-gateway-name-a", None)).await.unwrap();
        svc.record_media_usage(usage("our-gateway-name-b", None)).await.unwrap();
        // The built-in table prices this one…
        svc.record_media_usage(usage("gpt-image-2", None)).await.unwrap();
        // …and the admin priced this one themselves.
        svc.record_media_usage(usage("another-gateway-name", Some(50_000)))
            .await
            .unwrap();
        // A chat turn must not be mistaken for unpriced media.
        svc.record_turn("alice", Some("c1"), Some("some-chat-model"), None, Some(10), Some(10))
            .await
            .unwrap();

        let summary = svc.usage_summary("ent1", 0).await.unwrap();
        assert_eq!(summary.unpriced_media_calls, 2, "only the two nothing priced");
        let mut named = summary.unpriced_media_models.clone();
        named.sort();
        assert_eq!(named, vec!["our-gateway-name-a", "our-gateway-name-b"]);
    }

    /// A company that prices everything must see a clean dashboard — otherwise
    /// the warning becomes noise everyone learns to ignore.
    #[tokio::test]
    async fn a_fully_priced_company_sees_no_warning() {
        let (svc, sqlite) = service().await;
        add_members(&svc, &sqlite, "ent1", 1).await;
        sqlx::query("UPDATE one_enterprise_members SET user_id = 'alice' WHERE enterprise_id = 'ent1'")
            .execute(&sqlite)
            .await
            .unwrap();
        svc.record_media_usage(MediaUsage {
            user_id: "alice",
            kind: "video",
            model: "seedance-2-0-fast",
            count: 1,
            duration_seconds: 5,
            unit_price_micros: None,
            tier: None,
            conversation_id: None,
        })
        .await
        .unwrap();

        let summary = svc.usage_summary("ent1", 0).await.unwrap();
        assert_eq!(summary.unpriced_media_calls, 0);
        assert!(summary.unpriced_media_models.is_empty());
    }

    #[tokio::test]
    async fn manual_checkout_is_stubbed() {
        let (svc, _sqlite) = service().await;
        let result = svc.create_checkout("ent1", "team");
        assert_eq!(result.status, "manual");
        assert!(result.checkout_url.is_none());
    }

    #[tokio::test]
    async fn model_control_gates_send_by_allowlist_and_budget() {
        let (svc, sqlite) = service().await;
        // Red line: no company → always allowed.
        assert!(svc.check_send_allowed("nobody", Some("gpt-4")).await.is_ok());

        add_members(&svc, &sqlite, "entX", 1).await;
        sqlx::query("UPDATE one_enterprise_members SET user_id = 'zoe' WHERE enterprise_id = 'entX'")
            .execute(&sqlite)
            .await
            .unwrap();

        // Allowlist: only claude-opus-4-8 permitted.
        svc.set_model_control("entX", None, &["claude-opus-4-8".to_owned()])
            .await
            .unwrap();
        assert!(svc.check_send_allowed("zoe", Some("claude-opus-4-8")).await.is_ok());
        assert_eq!(
            svc.check_send_allowed("zoe", Some("gpt-4")).await.unwrap_err().code(),
            "MODEL_NOT_ALLOWED"
        );
        // Unknown model (None) can't be checked → passes the allowlist.
        assert!(svc.check_send_allowed("zoe", None).await.is_ok());
        // Dedicated allowlist-only check (model-switch layer).
        assert!(svc.check_model_allowed("zoe", "claude-opus-4-8").await.is_ok());
        assert_eq!(
            svc.check_model_allowed("zoe", "gpt-4").await.unwrap_err().code(),
            "MODEL_NOT_ALLOWED"
        );
        assert!(svc.check_model_allowed("nobody", "anything").await.is_ok()); // personal red line

        // Spend cap: clear the allowlist, set a tiny cap, then overspend.
        svc.set_model_control("entX", Some(100), &[]).await.unwrap();
        assert!(svc.check_send_allowed("zoe", Some("gpt-4")).await.is_ok()); // under budget so far
        svc.record_turn("zoe", Some("c1"), Some("claude-opus-4-8"), None, Some(1000), Some(1000))
            .await
            .unwrap(); // ~90000 micros >> 100
        assert_eq!(
            svc.check_send_allowed("zoe", Some("claude-opus-4-8"))
                .await
                .unwrap_err()
                .code(),
            "BUDGET_EXCEEDED"
        );

        // The plan surfaces the cap + spend.
        let plan = svc.plan("entX").await.unwrap();
        assert_eq!(plan.cost_cap_micros, Some(100));
        assert!(plan.cost_used_micros >= 100);
    }

    async fn add_pending_member(_svc: &BillingService, sqlite: &sqlx::SqlitePool, enterprise_id: &str, user_id: &str) {
        sqlx::query(
            "INSERT INTO one_enterprise_members (user_id, enterprise_id, role, seat_status, joined_at, updated_at) \
             VALUES (?, ?, 'member', 'pending', 0, 0)",
        )
        .bind(user_id)
        .bind(enterprise_id)
        .execute(sqlite)
        .await
        .unwrap();
    }

    /// ⚠️ T6-4, the regression this whole column exists to close. Before it,
    /// a member arriving over the seat cap got no row at all, so
    /// `resolve_enterprise_id` found nothing and treated them as personal —
    /// every gate here would have returned `Ok(())`. The company deliberately
    /// has NEITHER an allowlist NOR a spend cap configured (the worst case:
    /// the two checks below this point would pass literally everyone), so a
    /// green result here can only mean the seat check itself is doing its job.
    #[tokio::test]
    async fn a_pending_member_is_denied_even_with_no_allowlist_or_cap_configured() {
        let (svc, sqlite) = service().await;
        add_pending_member(&svc, &sqlite, "entP", "waiting").await;

        assert_eq!(
            svc.check_send_allowed("waiting", Some("gpt-4"))
                .await
                .unwrap_err()
                .code(),
            "SEAT_LIMIT_EXCEEDED"
        );
        assert_eq!(
            svc.check_model_allowed("waiting", "gpt-4").await.unwrap_err().code(),
            "SEAT_LIMIT_EXCEEDED"
        );
        assert_eq!(
            svc.check_media_allowed("waiting", "seedance-2-0-fast")
                .await
                .unwrap_err()
                .code(),
            "SEAT_LIMIT_EXCEEDED"
        );

        // An ACTIVE member in the very same, still-unconfigured company passes
        // — the denial is about this one user's seat, not a company-wide lock.
        add_members(&svc, &sqlite, "entP", 1).await;
        sqlx::query("UPDATE one_enterprise_members SET user_id = 'seated' WHERE enterprise_id = 'entP' AND user_id != 'waiting'")
            .execute(&sqlite)
            .await
            .unwrap();
        assert!(svc.check_send_allowed("seated", Some("gpt-4")).await.is_ok());
    }

    /// `seat_used` feeds the "X / Y seats" dashboard number and `can_add_seat`;
    /// both must count only ACTIVE seats, or a pending row would either read as
    /// consumed capacity that was never actually granted, or (worse) make
    /// `can_add_seat` refuse forever since a pending row never goes away on its
    /// own.
    #[tokio::test]
    async fn seat_used_and_pending_are_reported_and_counted_separately() {
        let (svc, sqlite) = service().await;
        force_tier(&svc, "entP", Tier::Free, None).await;
        sqlx::query("UPDATE one_enterprise_license SET seat_limit = 2 WHERE enterprise_id = 'entP'")
            .execute(&sqlite)
            .await
            .unwrap();
        add_members(&svc, &sqlite, "entP", 2).await; // both default to 'active'
        add_pending_member(&svc, &sqlite, "entP", "waiting1").await;
        add_pending_member(&svc, &sqlite, "entP", "waiting2").await;

        let plan = svc.plan("entP").await.unwrap();
        assert_eq!(plan.seat_used, 2, "pending rows must not inflate the billed seat count");
        assert_eq!(plan.seat_pending, 2);
        assert_eq!(plan.seat_limit, Some(2));

        // At the cap with 2 pending on top — still full, not "4/2 so there's
        // negative room somehow".
        assert!(!svc.can_add_seat(Some("entP")).await.unwrap());
    }

    /// Billing is enterprise-scoped, so the guard must be too.
    ///
    /// The interesting case is `org_admin`: they administer ONE project group,
    /// but tier / seat cap / spend cap / model allowlist apply to the whole
    /// company. Letting them through would mean group A's admin can move the
    /// budget for every other group. `system_admin` is still accepted because
    /// that is the machine owner on a personal or single-server install, where
    /// no company row exists at all.
    #[tokio::test]
    async fn billing_admin_is_enterprise_scoped_not_project_group_scoped() {
        let (svc, sqlite) = service().await;
        sqlx::raw_sql(
            // Both tables come from the shared fixture now (the audit scope
            // needs them in every test), so this only seeds rows.
            "SELECT 1;
             INSERT INTO one_user_org (user_id, tenant_id, role) VALUES ('group_admin', 't1', 'org_admin');
             INSERT INTO one_user_org (user_id, tenant_id, role) VALUES ('machine_owner', 't1', 'system_admin');
             INSERT INTO one_user_org (user_id, tenant_id, role) VALUES ('plain', 't1', 'member');
             INSERT INTO one_enterprise_members (user_id, enterprise_id, role, joined_at, updated_at) VALUES ('company_admin', 'entA', 'admin', 0, 0);",
        )
        .execute(&sqlite)
        .await
        .unwrap();

        assert!(
            svc.is_billing_admin("company_admin").await.unwrap(),
            "a company admin owns the company's plan"
        );
        assert!(
            svc.is_billing_admin("machine_owner").await.unwrap(),
            "system_admin must keep working — personal installs have no company row"
        );
        assert!(
            !svc.is_billing_admin("group_admin").await.unwrap(),
            "a project-group admin must not be able to move the whole company's budget"
        );
        assert!(!svc.is_billing_admin("plain").await.unwrap());
    }
    /// The audit surfaces carry no message content, but they do carry who ran
    /// which conversation, on what model, for how much. A project group can be
    /// a different customer, a contractor, or confidential work, so a group
    /// admin reading the whole company was a real boundary crossing — and an
    /// invisible one, because every one of these queries filtered on
    /// `enterprise_id` alone.
    #[tokio::test]
    async fn a_group_admin_audits_their_own_group_and_a_company_admin_the_whole_company() {
        let (svc, sqlite) = service().await;
        sqlx::raw_sql(
            "INSERT INTO one_enterprise_members (user_id, enterprise_id, role, joined_at, updated_at) VALUES ('boss', 'entX', 'admin', 0, 0);
             INSERT INTO one_enterprise_members (user_id, enterprise_id, role, joined_at, updated_at) VALUES ('lead_a', 'entX', 'member', 0, 0);
             INSERT INTO one_enterprise_members (user_id, enterprise_id, role, joined_at, updated_at) VALUES ('alice', 'entX', 'member', 0, 0);
             INSERT INTO one_enterprise_members (user_id, enterprise_id, role, joined_at, updated_at) VALUES ('bob', 'entX', 'member', 0, 0);
             INSERT INTO one_user_org (user_id, tenant_id, role) VALUES ('lead_a', 'ta', 'system_admin');
             INSERT INTO one_user_org (user_id, tenant_id, role) VALUES ('alice', 'ta', 'member');
             INSERT INTO one_user_org (user_id, tenant_id, role) VALUES ('bob', 'tb', 'member');",
        )
        .execute(&sqlite)
        .await
        .unwrap();

        svc.record_turn("alice", Some("conv_a"), Some("m"), None, Some(10), Some(10))
            .await
            .unwrap();
        svc.record_turn("bob", Some("conv_b"), Some("m"), None, Some(10), Some(10))
            .await
            .unwrap();

        // Company admin: both groups.
        let all = svc.list_sessions(&company("entX"), 0, 50, 0).await.unwrap();
        let seen: Vec<&str> = all.sessions.iter().map(|s| s.conversation_id.as_str()).collect();
        assert!(
            seen.contains(&"conv_a") && seen.contains(&"conv_b"),
            "company admin sees the company: {seen:?}"
        );

        // Group admin of `ta`: their own group only.
        let mine = svc.list_sessions(&group("entX", "ta"), 0, 50, 0).await.unwrap();
        let seen: Vec<&str> = mine.sessions.iter().map(|s| s.conversation_id.as_str()).collect();
        assert_eq!(
            seen,
            vec!["conv_a"],
            "a group admin must not see another group's sessions"
        );
        assert_eq!(mine.total, 1, "the total must be scoped too, not just the page");

        // Same boundary on the finer-grained surfaces.
        let events = svc
            .list_usage_events(&group("entX", "ta"), 0, None, None, 50, 0)
            .await
            .unwrap();
        assert!(
            events.events.iter().all(|e| e.user_id == "alice"),
            "usage events leak across groups"
        );
        assert_eq!(events.total, 1);

        let report = svc.enterprise_report(&group("entX", "ta"), 0).await.unwrap();
        assert!(
            report.top_users.iter().all(|u| u.user_id == "alice"),
            "the report's top-spender list leaks across groups"
        );
    }

    /// An audit trail nobody can find is not an audit trail. Every reader of
    /// `one_audit_logs` filters by tenant, so the row has to carry the tenant
    /// of the member who was audited — not `scope.tenant_bind()`, whose empty
    /// string is a WHERE-clause sentinel meaning "no restriction". Filing a
    /// company admin's read under `''` made it invisible: measured live, an
    /// admin read a member's whole conversation and the audit list showed
    /// nothing.
    #[tokio::test]
    async fn an_audited_read_is_filed_under_the_audited_member_tenant() {
        let (svc, sqlite) = service().await;
        sqlx::raw_sql(
            "INSERT INTO one_enterprise_members (user_id, enterprise_id, role, joined_at, updated_at) VALUES ('boss', 'entZ', 'admin', 0, 0);
             INSERT INTO one_enterprise_members (user_id, enterprise_id, role, joined_at, updated_at) VALUES ('mia', 'entZ', 'member', 0, 0);
             INSERT INTO one_user_org (user_id, tenant_id, role) VALUES ('mia', 'tm', 'member');
             CREATE TABLE IF NOT EXISTS one_audit_logs (id TEXT PRIMARY KEY, tenant_id TEXT, user_id TEXT, username TEXT, action TEXT, resource TEXT, latency_ms INTEGER, result TEXT, created_at INTEGER);",
        )
        .execute(&sqlite)
        .await
        .unwrap();

        // A company admin: `tenant_id` is None, so the sentinel would be "".
        let scope = svc.resolve_audit_scope("boss").await.unwrap().expect("company admin");
        assert!(scope.tenant_id.is_none());

        svc.write_audit(
            &svc.tenant_of_user("mia").await,
            "boss",
            "billing.conversation.read",
            "conv_1",
            Some(7),
        )
        .await;

        let tenant: String = sqlx::query_scalar("SELECT tenant_id FROM one_audit_logs WHERE action = ?")
            .bind("billing.conversation.read")
            .fetch_one(&sqlite)
            .await
            .unwrap();
        assert_eq!(
            tenant, "tm",
            "the row must be findable by the admins of the audited member's tenant"
        );
    }

    /// The resolution itself: which of the two admin kinds a caller is decides
    /// the scope, and a plain member gets no scope at all.
    #[tokio::test]
    async fn audit_scope_follows_the_kind_of_admin_the_caller_is() {
        let (svc, sqlite) = service().await;
        sqlx::raw_sql(
            "INSERT INTO one_enterprise_members (user_id, enterprise_id, role, joined_at, updated_at) VALUES ('boss', 'entY', 'admin', 0, 0);
             INSERT INTO one_enterprise_members (user_id, enterprise_id, role, joined_at, updated_at) VALUES ('lead', 'entY', 'member', 0, 0);
             INSERT INTO one_enterprise_members (user_id, enterprise_id, role, joined_at, updated_at) VALUES ('plain', 'entY', 'member', 0, 0);
             INSERT INTO one_user_org (user_id, tenant_id, role) VALUES ('lead', 'tz', 'system_admin');
             INSERT INTO one_user_org (user_id, tenant_id, role) VALUES ('plain', 'tz', 'member');",
        )
        .execute(&sqlite)
        .await
        .unwrap();

        let boss = svc.resolve_audit_scope("boss").await.unwrap().expect("company admin");
        assert_eq!(boss.enterprise_id, "entY");
        assert!(boss.tenant_id.is_none(), "a company admin is not restricted to a group");

        let lead = svc.resolve_audit_scope("lead").await.unwrap().expect("group admin");
        assert_eq!(lead.tenant_id.as_deref(), Some("tz"));

        assert!(
            svc.resolve_audit_scope("plain").await.unwrap().is_none(),
            "a member may not audit"
        );
        assert!(
            svc.resolve_audit_scope("nobody").await.unwrap().is_none(),
            "a personal user has no company to audit"
        );
    }

    /// Media generation reaches providers through the built-in MCP tool, which
    /// never passed through `SendGate` — so until the precheck existed, the
    /// priciest calls in the product ran outside the allowlist and the cap.
    #[tokio::test]
    async fn media_generation_obeys_the_same_allowlist_and_budget_as_chat() {
        let (svc, sqlite) = service().await;
        add_members(&svc, &sqlite, "entM", 1).await;
        sqlx::query("UPDATE one_enterprise_members SET user_id = 'mia' WHERE enterprise_id = 'entM'")
            .execute(&sqlite)
            .await
            .unwrap();

        // Allowlist covers media models by the same rule as chat models.
        svc.set_model_control("entM", None, &["seedance-2-0-fast".to_owned()])
            .await
            .unwrap();
        assert!(svc.check_media_allowed("mia", "seedance-2-0-fast").await.is_ok());
        assert_eq!(
            svc.check_media_allowed("mia", "gpt-image-2").await.unwrap_err().code(),
            "MODEL_NOT_ALLOWED"
        );

        // Personal / no-company users are never gated — the standing red line.
        assert!(svc.check_media_allowed("nobody", "anything").await.is_ok());

        // Recorded media spend counts against the very same budget as chat, so
        // an expensive video cannot hide from the cap.
        svc.set_model_control("entM", Some(1_000), &[]).await.unwrap();
        assert!(svc.check_media_allowed("mia", "seedance-2-0-fast").await.is_ok());
        svc.record_media_usage(MediaUsage {
            user_id: "mia",
            kind: "video",
            model: "seedance-2-0-fast",
            count: 1,
            duration_seconds: 5,
            unit_price_micros: None,
            tier: None,
            conversation_id: Some("conv_1"),
        })
        .await
        .unwrap();
        assert_eq!(
            svc.check_media_allowed("mia", "seedance-2-0-fast")
                .await
                .unwrap_err()
                .code(),
            "BUDGET_EXCEEDED"
        );

        // And it is visible in the dashboard rollup, not just the gate.
        let plan = svc.plan("entM").await.unwrap();
        assert!(plan.cost_used_micros >= 1_000);
    }

    /// The built-in rate table is a coarse illustration; a price the user
    /// entered for their own provider is the contract they are actually billed
    /// under, so it must win.
    #[tokio::test]
    async fn a_user_supplied_price_overrides_the_built_in_rate_table() {
        let (svc, sqlite) = service().await;

        // Video: priced per second, so 4s at 2 USD-micros/s is 8.
        svc.record_media_usage(MediaUsage {
            user_id: "solo",
            kind: "video",
            model: "some-unknown-model",
            count: 1,
            duration_seconds: 4,
            unit_price_micros: Some(2),
            tier: None,
            conversation_id: None,
        })
        .await
        .unwrap();
        let cost: i64 = sqlx::query_scalar(
            "SELECT estimated_cost_micros FROM one_usage_events WHERE user_id = 'solo' ORDER BY created_at DESC LIMIT 1",
        )
        .fetch_one(&sqlite)
        .await
        .unwrap();
        // Without a price this model is unknown to the table and would cost 0.
        assert_eq!(cost, 8);

        // Images: priced per asset.
        svc.record_media_usage(MediaUsage {
            user_id: "solo2",
            kind: "image",
            model: "some-unknown-model",
            count: 3,
            duration_seconds: 0,
            unit_price_micros: Some(7),
            tier: None,
            conversation_id: None,
        })
        .await
        .unwrap();
        let cost2: i64 =
            sqlx::query_scalar("SELECT estimated_cost_micros FROM one_usage_events WHERE user_id = 'solo2' LIMIT 1")
                .fetch_one(&sqlite)
                .await
                .unwrap();
        assert_eq!(cost2, 21);

        // A zero / absent price falls back to the table rather than charging 0.
        svc.record_media_usage(MediaUsage {
            user_id: "solo3",
            kind: "image",
            model: "gpt-image-2",
            count: 1,
            duration_seconds: 0,
            unit_price_micros: Some(0),
            tier: None,
            conversation_id: None,
        })
        .await
        .unwrap();
        let cost3: i64 =
            sqlx::query_scalar("SELECT estimated_cost_micros FROM one_usage_events WHERE user_id = 'solo3' LIMIT 1")
                .fetch_one(&sqlite)
                .await
                .unwrap();
        assert_eq!(cost3, 40_000);
    }

    /// Media has no token counts; charging it at a token rate would report zero
    /// and let the most expensive calls sit invisibly under any cap.
    #[tokio::test]
    async fn media_usage_is_priced_even_though_it_has_no_tokens() {
        let (svc, sqlite) = service().await;
        svc.record_media_usage(MediaUsage {
            user_id: "solo",
            kind: "image",
            model: "gpt-image-2",
            count: 3,
            duration_seconds: 0,
            unit_price_micros: None,
            tier: None,
            conversation_id: None,
        })
        .await
        .unwrap();
        let cost: i64 = sqlx::query_scalar(
            "SELECT estimated_cost_micros FROM one_usage_events WHERE user_id = 'solo' ORDER BY created_at DESC LIMIT 1",
        )
        .fetch_one(&sqlite)
        .await
        .unwrap();
        assert_eq!(cost, 3 * 40_000);

        // Token columns stay NULL: media is metered per asset, not per token.
        let tokens: Option<i64> =
            sqlx::query_scalar("SELECT total_tokens FROM one_usage_events WHERE user_id = 'solo' LIMIT 1")
                .fetch_one(&sqlite)
                .await
                .unwrap();
        assert!(tokens.is_none());
    }

    /// Zero-cost media is not a cosmetic reporting issue: it consumes none of
    /// the spend cap, so the cap quietly stops binding for that model. Pinned
    /// because the built-in table matches on model *name* and a gateway with its
    /// own naming — the common case — misses every entry.
    #[tokio::test]
    async fn an_unrecognised_media_model_costs_nothing_against_the_cap() {
        let (svc, sqlite) = service().await;
        svc.record_media_usage(MediaUsage {
            user_id: "solo",
            kind: "image",
            model: "our-gateways-own-name",
            count: 1,
            duration_seconds: 0,
            unit_price_micros: None,
            tier: None,
            conversation_id: None,
        })
        .await
        .unwrap();
        let cost: i64 = sqlx::query_scalar(
            "SELECT estimated_cost_micros FROM one_usage_events WHERE user_id = 'solo' ORDER BY created_at DESC LIMIT 1",
        )
        .fetch_one(&sqlite)
        .await
        .unwrap();
        assert_eq!(
            cost, 0,
            "if this ever becomes non-zero, a rate was invented — that is a pricing decision"
        );

        // …and the escape hatch that makes it countable is the user's own price.
        svc.record_media_usage(MediaUsage {
            user_id: "solo",
            kind: "image",
            model: "our-gateways-own-name",
            count: 2,
            duration_seconds: 0,
            unit_price_micros: Some(30_000),
            tier: None,
            conversation_id: None,
        })
        .await
        .unwrap();
        let priced: i64 =
            sqlx::query_scalar("SELECT MAX(estimated_cost_micros) FROM one_usage_events WHERE user_id = 'solo'")
                .fetch_one(&sqlite)
                .await
                .unwrap();
        assert_eq!(priced, 60_000);
    }

    /// A charge an admin cannot trace back to anywhere is a charge they cannot
    /// act on. Media started from the compose box writes no conversation
    /// message at all, so this column is the only trail it leaves — it used to
    /// be hard-coded NULL for every media row.
    #[tokio::test]
    async fn media_usage_is_attributed_to_its_conversation() {
        let (svc, sqlite) = service().await;
        svc.record_media_usage(MediaUsage {
            user_id: "solo",
            kind: "video",
            model: "seedance-2-0-fast",
            count: 1,
            duration_seconds: 5,
            unit_price_micros: None,
            tier: None,
            conversation_id: Some("conv_abc"),
        })
        .await
        .unwrap();
        let conversation: Option<String> = sqlx::query_scalar(
            "SELECT conversation_id FROM one_usage_events WHERE user_id = 'solo' ORDER BY created_at DESC LIMIT 1",
        )
        .fetch_one(&sqlite)
        .await
        .unwrap();
        assert_eq!(conversation.as_deref(), Some("conv_abc"));

        // Still optional: a caller without one records the spend anyway rather
        // than dropping it, because the money was spent either way.
        svc.record_media_usage(MediaUsage {
            user_id: "solo2",
            kind: "image",
            model: "gpt-image-2",
            count: 1,
            duration_seconds: 0,
            unit_price_micros: None,
            tier: None,
            conversation_id: None,
        })
        .await
        .unwrap();
        let none_conversation: Option<String> = sqlx::query_scalar(
            "SELECT conversation_id FROM one_usage_events WHERE user_id = 'solo2' ORDER BY created_at DESC LIMIT 1",
        )
        .fetch_one(&sqlite)
        .await
        .unwrap();
        assert!(none_conversation.is_none());
    }

    /// Minimal `one_user_org` shape for T7 tests — this crate doesn't own the
    /// table (one-org does) so it isn't created by `run_one_billing_migrations`;
    /// tests exercising department resolution must stand up their own copy,
    /// same as `billing_admin_is_enterprise_scoped_not_project_group_scoped`
    /// already does for role resolution.
    async fn add_user_org(
        _svc: &BillingService,
        sqlite: &sqlx::SqlitePool,
        user_id: &str,
        department_id: Option<&str>,
    ) {
        sqlx::raw_sql(
            "CREATE TABLE IF NOT EXISTS one_user_org (user_id TEXT NOT NULL, tenant_id TEXT NOT NULL, role TEXT NOT NULL, department_id TEXT, PRIMARY KEY (user_id, tenant_id))",
        )
        .execute(sqlite)
        .await
        .unwrap();
        sqlx::query("INSERT INTO one_user_org (user_id, tenant_id, role, department_id) VALUES (?, 't1', 'member', ?)")
            .bind(user_id)
            .bind(department_id)
            .execute(sqlite)
            .await
            .unwrap();
    }

    /// T7: `record_turn` and `record_media_usage` both stamp the user's
    /// CURRENT department at write time. A user with no `one_user_org` row
    /// (or no department) gets a NULL — never an error, since one-billing
    /// must keep working for personal/standalone installs that have no
    /// one-org table at all.
    #[tokio::test]
    async fn department_id_is_stamped_at_record_time() {
        let (svc, sqlite) = service().await;
        add_user_org(&svc, &sqlite, "dana", Some("deptA")).await;

        svc.record_turn("dana", None, Some("gpt-4"), None, Some(10), Some(10))
            .await
            .unwrap();
        svc.record_media_usage(MediaUsage {
            user_id: "dana",
            kind: "image",
            model: "gpt-image-2",
            count: 1,
            duration_seconds: 0,
            unit_price_micros: None,
            tier: None,
            conversation_id: None,
        })
        .await
        .unwrap();

        // `created_at` is milliseconds and both turns are recorded in the same
        // breath, so ordering on it alone is a coin flip — measured at a 50%
        // failure rate before the tiebreak was added. `id` settles it the same
        // way the production listing query does (`created_at DESC, id DESC`):
        // these are UUIDv7, whose counter keeps rising inside one millisecond,
        // so it is genuine insertion order rather than merely a stable one.
        let depts: Vec<Option<String>> = sqlx::query_scalar(
            "SELECT department_id FROM one_usage_events WHERE user_id = 'dana' ORDER BY created_at, id",
        )
        .fetch_all(&sqlite)
        .await
        .unwrap();
        assert_eq!(depts, vec![Some("deptA".to_owned()), Some("deptA".to_owned())]);

        // No one_user_org row at all → NULL, not an error.
        svc.record_turn("no_org_row", None, Some("gpt-4"), None, Some(10), Some(10))
            .await
            .unwrap();
        let none_dept: Option<String> =
            sqlx::query_scalar("SELECT department_id FROM one_usage_events WHERE user_id = 'no_org_row' LIMIT 1")
                .fetch_one(&sqlite)
                .await
                .unwrap();
        assert!(none_dept.is_none());
    }

    /// The department cap is a tighter constraint layered UNDER the
    /// company-wide one: it must bind even when no company cap is configured
    /// at all, and it must leave members of other departments (and members
    /// with no department) untouched.
    #[tokio::test]
    async fn department_budget_gates_sends_independently_of_company_wide_budget() {
        let (svc, sqlite) = service().await;
        add_members(&svc, &sqlite, "entD", 1).await;
        sqlx::query("UPDATE one_enterprise_members SET user_id = 'dana' WHERE enterprise_id = 'entD'")
            .execute(&sqlite)
            .await
            .unwrap();
        add_user_org(&svc, &sqlite, "dana", Some("deptA")).await;
        add_user_org(&svc, &sqlite, "gio", None).await; // same company, no department

        // No company-wide cap anywhere; only a department cap.
        svc.set_department_budget("entD", "deptA", Some(100)).await.unwrap();
        assert!(svc.check_send_allowed("dana", Some("gpt-4")).await.is_ok());

        svc.record_turn(
            "dana",
            Some("c1"),
            Some("claude-opus-4-8"),
            None,
            Some(1000),
            Some(1000),
        )
        .await
        .unwrap(); // ~90000 micros >> 100
        assert_eq!(
            svc.check_send_allowed("dana", Some("gpt-4")).await.unwrap_err().code(),
            "DEPARTMENT_BUDGET_EXCEEDED"
        );
        // check_media_allowed delegates to check_send_allowed, so media is gated too.
        assert_eq!(
            svc.check_media_allowed("dana", "gpt-4").await.unwrap_err().code(),
            "DEPARTMENT_BUDGET_EXCEEDED"
        );

        // A member with no department is never subject to a department cap.
        assert!(svc.check_send_allowed("gio", Some("gpt-4")).await.is_ok());
    }

    #[tokio::test]
    async fn list_department_budgets_reports_cap_and_usage() {
        let (svc, sqlite) = service().await;
        add_user_org(&svc, &sqlite, "dana", Some("deptA")).await;
        svc.set_department_budget("entD", "deptA", Some(500)).await.unwrap();
        svc.record_turn(
            "dana",
            Some("c1"),
            Some("claude-opus-4-8"),
            None,
            Some(1000),
            Some(1000),
        )
        .await
        .unwrap();

        let budgets = svc.list_department_budgets("entD").await.unwrap();
        assert_eq!(budgets.len(), 1);
        assert_eq!(budgets[0].department_id, "deptA");
        assert_eq!(budgets[0].cost_cap_micros, Some(500));
        assert!(budgets[0].cost_used_micros > 0);

        // Clearing the cap keeps the row (still reportable) but drops the cap.
        svc.set_department_budget("entD", "deptA", None).await.unwrap();
        let cleared = svc.list_department_budgets("entD").await.unwrap();
        assert_eq!(cleared[0].cost_cap_micros, None);
    }

    /// Write-time denormalization, not a live join: past spend must stay
    /// attributed to the department a user was in AT THE TIME, or reassigning
    /// someone would retroactively move last month's spend to their new
    /// department's cap.
    #[tokio::test]
    async fn reassigning_a_users_department_does_not_reshuffle_past_spend() {
        let (svc, sqlite) = service().await;
        add_user_org(&svc, &sqlite, "dana", Some("deptA")).await;
        svc.record_turn(
            "dana",
            Some("c1"),
            Some("claude-opus-4-8"),
            None,
            Some(1000),
            Some(1000),
        )
        .await
        .unwrap();

        // Move dana to deptB going forward.
        sqlx::query("UPDATE one_user_org SET department_id = 'deptB' WHERE user_id = 'dana'")
            .execute(&sqlite)
            .await
            .unwrap();
        svc.record_turn(
            "dana",
            Some("c2"),
            Some("claude-opus-4-8"),
            None,
            Some(1000),
            Some(1000),
        )
        .await
        .unwrap();

        // `created_at` is milliseconds and both turns are recorded in the same
        // breath, so ordering on it alone is a coin flip — measured at a 50%
        // failure rate before the tiebreak was added. `id` settles it the same
        // way the production listing query does (`created_at DESC, id DESC`):
        // these are UUIDv7, whose counter keeps rising inside one millisecond,
        // so it is genuine insertion order rather than merely a stable one.
        let depts: Vec<Option<String>> = sqlx::query_scalar(
            "SELECT department_id FROM one_usage_events WHERE user_id = 'dana' ORDER BY created_at, id",
        )
        .fetch_all(&sqlite)
        .await
        .unwrap();
        assert_eq!(depts, vec![Some("deptA".to_owned()), Some("deptB".to_owned())]);
    }

    /// T8: enterprise-scoped only — a personal/no-company user's generation
    /// must never create a ledger row. Same red line every other governance
    /// surface in this crate honors.
    #[tokio::test]
    async fn record_media_asset_is_a_noop_for_personal_users() {
        let (svc, sqlite) = service().await;
        svc.record_media_asset(
            "nobody",
            "image",
            Some("gpt-image-2"),
            "/tmp/img.png",
            Some("a cat"),
            None,
        )
        .await
        .unwrap();
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM one_media_assets")
            .fetch_one(&sqlite)
            .await
            .unwrap();
        assert_eq!(count, 0);
    }

    /// Prompt retention defaults to OFF and is enforced server-side: the
    /// caller can send whatever it wants, only the company's own opt-in
    /// decides whether it lands in the column.
    #[tokio::test]
    async fn media_asset_prompt_is_retained_only_after_company_opts_in() {
        let (svc, sqlite) = service().await;
        add_members(&svc, &sqlite, "entL", 1).await;
        sqlx::query("UPDATE one_enterprise_members SET user_id = 'lee' WHERE enterprise_id = 'entL'")
            .execute(&sqlite)
            .await
            .unwrap();
        add_user_org(&svc, &sqlite, "lee", Some("deptL")).await;

        // Default: prompt is dropped even though the caller sent one.
        svc.record_media_asset(
            "lee",
            "image",
            Some("gpt-image-2"),
            "/w/a.png",
            Some("a red fox"),
            Some("c1"),
        )
        .await
        .unwrap();
        let prompt_before: Option<String> =
            sqlx::query_scalar("SELECT prompt FROM one_media_assets WHERE file_path = '/w/a.png'")
                .fetch_one(&sqlite)
                .await
                .unwrap();
        assert!(prompt_before.is_none());

        // Opt in, then the same caller behavior actually retains it.
        svc.set_media_ledger_retain_prompts("entL", true).await.unwrap();
        assert!(svc.media_ledger_retain_prompts("entL").await.unwrap());
        svc.record_media_asset(
            "lee",
            "image",
            Some("gpt-image-2"),
            "/w/b.png",
            Some("a blue fox"),
            Some("c1"),
        )
        .await
        .unwrap();
        let prompt_after: Option<String> =
            sqlx::query_scalar("SELECT prompt FROM one_media_assets WHERE file_path = '/w/b.png'")
                .fetch_one(&sqlite)
                .await
                .unwrap();
        assert_eq!(prompt_after.as_deref(), Some("a blue fox"));

        // Department was resolved and attached, same as T7's usage rows.
        let department: Option<String> =
            sqlx::query_scalar("SELECT department_id FROM one_media_assets WHERE file_path = '/w/b.png'")
                .fetch_one(&sqlite)
                .await
                .unwrap();
        assert_eq!(department.as_deref(), Some("deptL"));
    }

    #[tokio::test]
    async fn list_media_assets_filters_by_kind_model_user_since_and_prompt() {
        let (svc, sqlite) = service().await;
        svc.set_media_ledger_retain_prompts("entS", true).await.unwrap();
        // `record_media_asset` requires a real enterprise membership row to
        // attribute to (T7/T8 both no-op for personal users) — seeding rows
        // directly here keeps the test focused on `list_media_assets`'s own
        // filter logic rather than membership setup.
        let now = dream_core_common::now_ms();
        for (i, (user, kind, model, path, prompt)) in [
            ("ann", "image", "gpt-image-2", "/w/1.png", "a cat in a hat"),
            ("ann", "video", "seedance-2-0-fast", "/w/2.mp4", "a cat running"),
            ("bo", "image", "flux-pro", "/w/3.png", "a dog"),
        ]
        .into_iter()
        .enumerate()
        {
            sqlx::query(
                "INSERT INTO one_media_assets (id, user_id, enterprise_id, department_id, conversation_id, kind, model, file_path, prompt, created_at) \
                 VALUES (?, ?, 'entS', NULL, NULL, ?, ?, ?, ?, ?)",
            )
            .bind(format!("media_{i}"))
            .bind(user)
            .bind(kind)
            .bind(model)
            .bind(path)
            .bind(prompt)
            .bind(now + i as i64)
            .execute(&sqlite)
            .await
            .unwrap();
        }

        let by_kind = svc
            .list_media_assets(
                "entS",
                MediaAssetFilters {
                    kind: Some("video"),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(by_kind.len(), 1);
        assert_eq!(by_kind[0].file_path, "/w/2.mp4");

        let by_user = svc
            .list_media_assets(
                "entS",
                MediaAssetFilters {
                    user_id: Some("ann"),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(by_user.len(), 2);

        let by_prompt = svc
            .list_media_assets(
                "entS",
                MediaAssetFilters {
                    prompt_contains: Some("cat"),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(by_prompt.len(), 2);

        let by_since = svc
            .list_media_assets(
                "entS",
                MediaAssetFilters {
                    since: Some(now + 2),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(by_since.len(), 1);
        assert_eq!(by_since[0].file_path, "/w/3.png");

        // A company that never opted into retention has NULL prompts, so a
        // prompt search finds nothing — no special-casing, just how NULL LIKE
        // behaves.
        let unretained = svc
            .list_media_assets(
                "entU",
                MediaAssetFilters {
                    prompt_contains: Some("cat"),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert!(unretained.is_empty());
    }

    /// Signed claims remain authoritative even when SQL display projections change.
    #[tokio::test]
    async fn active_license_reads_back_e4_quotas_and_modules() {
        let (svc, sqlite) = service().await;
        force_tier(&svc, "ent1", Tier::Enterprise, None).await;
        let payload = serde_json::from_value(serde_json::json!({
            "lid":"lic_ent1", "customer":"Acme", "tier":"enterprise", "seats":50, "iat":0,
            "instance_id":"ent1", "tenant_cap":10, "agent_node_cap":20, "cpu_cores_cap":64,
            "memory_mb_cap":131072, "modules":[{"module":"/admin/*"}],
            "serial":"SN-0001", "app_id":"one-work", "file_name":"acme.lic"
        }))
        .unwrap();
        sqlx::query("UPDATE one_license_activation SET license_key = ?, seats = 9999, tenant_cap = 9999, modules = '[]', serial = 'tampered'")
            .bind(fixture_key(&payload)).execute(&sqlite).await.unwrap();
        let info = svc.active_license("ent1").await.unwrap().unwrap();
        assert_eq!(info.seats, Some(50));
        assert_eq!(info.tenant_cap, Some(10));
        assert_eq!(info.agent_node_cap, Some(20));
        assert_eq!(info.cpu_cores_cap, Some(64));
        assert_eq!(info.memory_mb_cap, Some(131_072));
        assert_eq!(info.modules.len(), 1);
        assert_eq!(info.modules[0].module, "/admin/*");
        assert_eq!(info.serial.as_deref(), Some("SN-0001"));
        assert_eq!(info.app_id.as_deref(), Some("one-work"));
        assert_eq!(info.file_name.as_deref(), Some("acme.lic"));
        assert!(info.signature_verified);
    }

    /// Legacy rows without the original signed key require reactivation.
    #[tokio::test]
    async fn active_license_rejects_legacy_unsigned_rows() {
        let (svc, sqlite) = service().await;
        sqlx::query("INSERT INTO one_license_activation (license_id, enterprise_id, customer, tier, issued_at, activated_at, activated_by) VALUES ('lic1', 'ent1', 'Acme', 'enterprise', 0, 0, 'admin1')")
            .execute(&sqlite).await.unwrap();
        assert!(svc.active_license("ent1").await.unwrap().is_none());
        assert_eq!(svc.license_of("ent1").await.unwrap().tier, Tier::Free);
    }

    // ---- P2-5: per-model-call LLM trace (`one_llm_calls`) ----

    /// Map one user onto a company, so `record_llm_call`'s tenancy resolution
    /// finds them (same fixture pattern the usage-events tests use).
    async fn seed_llm_member(_svc: &BillingService, sqlite: &sqlx::SqlitePool, enterprise_id: &str, user_id: &str) {
        sqlx::query(
            "INSERT INTO one_enterprise_members (user_id, enterprise_id, role, joined_at, updated_at) \
             VALUES (?, ?, 'member', 0, 0)",
        )
        .bind(user_id)
        .bind(enterprise_id)
        .execute(sqlite)
        .await
        .unwrap();
    }

    /// A successful call with the common fields filled; tests override via
    /// struct update on the returned value where they care.
    fn llm_call(user_id: &str, model: &str) -> NewLlmCall {
        NewLlmCall {
            user_id: user_id.to_owned(),
            conversation_id: Some("c1".to_owned()),
            model: Some(model.to_owned()),
            provider: Some("acp".to_owned()),
            tool_name: None,
            input_tokens: 10,
            output_tokens: 20,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            request_id: None,
            user_ip: None,
            credential_key_id: None,
            duration_ms: Some(120),
            error: None,
        }
    }

    /// Record → list round trip: every column survives, newest first, and the
    /// user / model / since filters each narrow the page on their own.
    #[tokio::test]
    async fn llm_call_roundtrip_with_user_model_and_since_filters() {
        let (svc, sqlite) = service().await;
        seed_llm_member(&svc, &sqlite, "ent1", "alice").await;
        svc.record_llm_call(llm_call("alice", "claude-opus-4-8")).await.unwrap();
        svc.record_llm_call(llm_call("alice", "claude-opus-4-8")).await.unwrap();
        svc.record_llm_call(llm_call("alice", "gpt-4")).await.unwrap();

        let all = svc
            .list_llm_calls(&company("ent1"), 0, None, None, 50, 0)
            .await
            .unwrap();
        assert_eq!(all.total, 3);
        assert_eq!(all.calls.len(), 3);
        let first = &all.calls[0];
        assert_eq!(first.model.as_deref(), Some("gpt-4"), "newest first");
        assert_eq!(first.user_id, "alice");
        assert_eq!(first.conversation_id.as_deref(), Some("c1"));
        assert_eq!(first.provider.as_deref(), Some("acp"));
        assert_eq!((first.input_tokens, first.output_tokens), (10, 20));
        assert_eq!(first.duration_ms, Some(120));
        assert!(first.error.is_none());

        let by_model = svc
            .list_llm_calls(&company("ent1"), 0, None, Some("gpt-4"), 50, 0)
            .await
            .unwrap();
        assert_eq!(by_model.total, 1);
        assert_eq!(by_model.calls[0].model.as_deref(), Some("gpt-4"));

        let by_user = svc
            .list_llm_calls(&company("ent1"), 0, Some("alice"), None, 50, 0)
            .await
            .unwrap();
        assert_eq!(by_user.total, 3);

        // `since` excludes everything stamped before it: push one row into the
        // far past and confirm it drops out of a "recent" query. The cutoff
        // backs off a minute so the two just-written rows (stamped at record
        // time, a few ms before now) are safely inside the window.
        sqlx::query("UPDATE one_llm_calls SET created_at = 1 WHERE model = 'gpt-4'")
            .execute(&sqlite)
            .await
            .unwrap();
        let recent = svc
            .list_llm_calls(
                &company("ent1"),
                dream_core_common::now_ms() - 60_000,
                None,
                None,
                50,
                0,
            )
            .await
            .unwrap();
        assert_eq!(recent.total, 2, "the pre-since row must be excluded");
    }

    /// Same pagination contract as `list_usage_events`: `total` reflects the
    /// whole filtered set, pages don't overlap.
    #[tokio::test]
    async fn llm_calls_paginate_like_usage_events() {
        let (svc, sqlite) = service().await;
        seed_llm_member(&svc, &sqlite, "ent1", "alice").await;
        for _ in 0..4 {
            svc.record_llm_call(llm_call("alice", "claude-opus-4-8")).await.unwrap();
        }

        let page1 = svc.list_llm_calls(&company("ent1"), 0, None, None, 2, 0).await.unwrap();
        let page2 = svc.list_llm_calls(&company("ent1"), 0, None, None, 2, 2).await.unwrap();
        assert_eq!(page1.total, 4);
        assert_eq!(page1.calls.len(), 2);
        assert_eq!(page2.calls.len(), 2);
        let page1_ids: std::collections::HashSet<_> = page1.calls.iter().map(|c| c.id.clone()).collect();
        let page2_ids: std::collections::HashSet<_> = page2.calls.iter().map(|c| c.id.clone()).collect();
        assert!(page1_ids.is_disjoint(&page2_ids), "pages must not overlap");
    }

    /// Retention purge is enterprise-scoped and removes only rows strictly
    /// before the cutoff, reporting how many it deleted.
    #[tokio::test]
    async fn purge_llm_calls_removes_only_rows_before_the_window() {
        let (svc, sqlite) = service().await;
        seed_llm_member(&svc, &sqlite, "ent1", "alice").await;
        seed_llm_member(&svc, &sqlite, "ent2", "bob").await;
        svc.record_llm_call(llm_call("alice", "claude-opus-4-8")).await.unwrap();
        svc.record_llm_call(llm_call("alice", "claude-opus-4-8")).await.unwrap();
        svc.record_llm_call(llm_call("bob", "claude-opus-4-8")).await.unwrap();

        let now = dream_core_common::now_ms();
        // Age deterministically one ent1 row (its oldest) and ent2's only row,
        // so the purge has a stale row to find in each tenant.
        for ent in ["ent1", "ent2"] {
            sqlx::query(
                "UPDATE one_llm_calls SET created_at = 1 \
                 WHERE id = (SELECT id FROM one_llm_calls WHERE enterprise_id = ? ORDER BY created_at LIMIT 1)",
            )
            .bind(ent)
            .execute(&sqlite)
            .await
            .unwrap();
        }

        // Default-window cutoff — exactly what the endpoint computes when
        // `beforeMs` is omitted.
        let cutoff = now - LLM_CALL_RETENTION_DAYS * 24 * 3600 * 1000;
        let deleted = svc.purge_llm_calls_older_than("ent1", cutoff).await.unwrap();
        assert_eq!(deleted, 1, "exactly ent1's one stale row");

        let stale_ent1: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM one_llm_calls WHERE enterprise_id = 'ent1' AND created_at = 1")
                .fetch_one(&sqlite)
                .await
                .unwrap();
        assert_eq!(stale_ent1, 0);
        // The fresh ent1 row survives the purge.
        let fresh_ent1: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM one_llm_calls WHERE enterprise_id = 'ent1'")
            .fetch_one(&sqlite)
            .await
            .unwrap();
        assert_eq!(fresh_ent1, 1);
        // ent2's stale row is a different tenant's history — untouched.
        let ent2_left: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM one_llm_calls WHERE enterprise_id = 'ent2'")
            .fetch_one(&sqlite)
            .await
            .unwrap();
        assert_eq!(ent2_left, 1, "a purge of ent1 must never touch ent2");
    }

    /// Failed calls (error non-NULL) are first-class rows — a retry storm is
    /// exactly what this trace exists to expose, so they must list like
    /// successful ones, carrying the reason and their own duration.
    #[tokio::test]
    async fn failed_llm_calls_are_queryable_like_successful_ones() {
        let (svc, sqlite) = service().await;
        seed_llm_member(&svc, &sqlite, "ent1", "alice").await;
        svc.record_llm_call(llm_call("alice", "claude-opus-4-8")).await.unwrap();
        svc.record_llm_call(NewLlmCall {
            error: Some("429 rate limited".to_owned()),
            duration_ms: Some(35),
            input_tokens: 0,
            output_tokens: 0,
            ..llm_call("alice", "claude-opus-4-8")
        })
        .await
        .unwrap();

        let page = svc
            .list_llm_calls(&company("ent1"), 0, None, None, 50, 0)
            .await
            .unwrap();
        assert_eq!(page.total, 2, "the failed call is listed beside the good one");
        let failed = &page.calls[0];
        assert_eq!(failed.error.as_deref(), Some("429 rate limited"));
        assert_eq!(failed.duration_ms, Some(35));
        assert_eq!(failed.input_tokens, 0, "a failed call spent no output tokens");
        // And the success filter direction: the good row is still clean.
        assert!(page.calls[1].error.is_none());
    }

    /// Red line: a personal / no-company user records NOTHING. Unlike
    /// `one_usage_events` (which keeps NULL-enterprise rows for personal
    /// users), the per-call trace is enterprise-scoped NOT NULL by design —
    /// it is a governed-deployment diagnostic, and there is no admin to show
    /// it to on a personal install.
    #[tokio::test]
    async fn llm_calls_are_not_recorded_for_personal_users() {
        let (svc, sqlite) = service().await;
        svc.record_llm_call(llm_call("nobody", "claude-opus-4-8"))
            .await
            .unwrap();
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM one_llm_calls")
            .fetch_one(&sqlite)
            .await
            .unwrap();
        assert_eq!(count, 0);
    }

    #[tokio::test]
    async fn ensure_default_license_starts_free_with_three_seats() {
        let (svc, _sqlite) = service().await;
        svc.ensure_default_license("ent-boot").await.unwrap();
        let license = svc.license_of("ent-boot").await.unwrap();
        assert_eq!(license.tier, Tier::Free);
        assert_eq!(license.seat_limit, Some(3));
        assert_eq!(license.expires_at, None);
    }

    #[tokio::test]
    async fn attribute_unowned_usage_only_fills_null_rows_of_that_user() {
        let (svc, pool) = service().await;
        sqlx::query(
            "INSERT INTO one_usage_events (id, user_id, enterprise_id, model, input_tokens, output_tokens, total_tokens, estimated_cost_micros, created_at) VALUES              ('u1', 'alice', NULL, 'm', 1, 1, 2, 0, 0),              ('u2', 'alice', 'entOther', 'm', 1, 1, 2, 0, 0),              ('u3', 'bob', NULL, 'm', 1, 1, 2, 0, 0)",
        )
        .execute(&pool)
        .await
        .unwrap();

        assert_eq!(svc.attribute_unowned_usage("alice", "ent1").await.unwrap(), 1);
        let rows: Vec<(String, Option<String>)> =
            sqlx::query_as("SELECT id, enterprise_id FROM one_usage_events ORDER BY id")
                .fetch_all(&pool)
                .await
                .unwrap();
        assert_eq!(
            rows,
            vec![
                ("u1".to_string(), Some("ent1".to_string())),
                ("u2".to_string(), Some("entOther".to_string())),
                ("u3".to_string(), None),
            ]
        );
    }

    #[tokio::test]
    async fn ensure_default_license_never_clobbers_an_existing_row() {
        let (svc, _sqlite) = service().await;
        // An admin deliberately downgraded to free with a seat cap.
        svc.set_tier("ent-boot", Tier::Free, Some(3)).await.unwrap();
        // A later restart re-runs the bootstrap — it must be a no-op.
        svc.ensure_default_license("ent-boot").await.unwrap();
        svc.ensure_default_license("ent-boot").await.unwrap();
        let license = svc.license_of("ent-boot").await.unwrap();
        assert_eq!(license.tier, Tier::Free);
        assert_eq!(license.seat_limit, Some(3));
    }

    // -- deployment fingerprint binding (billing_011) ------------------------

    #[tokio::test]
    async fn deployment_fingerprint_is_stable_well_formed_and_survives_reconnect() {
        let (svc, sqlite) = service().await;
        let first = svc.deployment_fingerprint().await.unwrap();
        let again = svc.deployment_fingerprint().await.unwrap();
        assert_eq!(first, again, "the identity must not regenerate on re-read");

        let body = first
            .strip_prefix("sha256:")
            .expect("fingerprint must carry the sha256: prefix the vendor tool validates");
        assert_eq!(body.len(), 64, "64 hex chars");
        assert!(body.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()));

        // A fresh BillingService over the SAME database reads the same
        // identity — it belongs to the deployment, not the process.
        let svc2 = BillingService::new(
            dream_core_db::DbPool::Sqlite(sqlite.clone()),
            Arc::new(ManualBillingProvider),
        );
        assert_eq!(svc2.deployment_fingerprint().await.unwrap(), first);
    }

    #[tokio::test]
    async fn deployment_binding_rejects_a_foreign_fingerprint_and_accepts_matching() {
        let (svc, _sqlite) = service().await;
        let local = svc.deployment_fingerprint().await.unwrap();

        // Matching binding — case-insensitive, the way a pasted key travels.
        svc.verify_deployment_binding(Some(&local)).await.unwrap();
        let upper = format!("SHA256:{}", &local[7..]).to_uppercase();
        svc.verify_deployment_binding(Some(&upper)).await.unwrap();

        // A license issued for another deployment's request code.
        let foreign = svc
            .verify_deployment_binding(Some(&format!("sha256:{}", "0".repeat(64))))
            .await
            .unwrap_err();
        assert!(foreign.to_string().contains("different deployment"), "got: {foreign}");

        // Legacy licenses carry no binding and stay portable.
        svc.verify_deployment_binding(None).await.unwrap();
    }

    #[tokio::test]
    async fn activation_read_back_carries_the_binding_fingerprint() {
        let (svc, sqlite) = service().await;
        force_tier(&svc, "ent1", Tier::Enterprise, None).await;
        let local = svc.deployment_fingerprint().await.unwrap();
        let payload = serde_json::from_value(serde_json::json!({
            "lid":"lic_ent1", "customer":"Acme", "tier":"enterprise", "iat":0,
            "instance_id":"ent1", "deployment_fingerprint":local,
        }))
        .unwrap();
        sqlx::query("UPDATE one_license_activation SET license_key = ?, deployment_fingerprint = 'tampered'")
            .bind(fixture_key(&payload))
            .execute(&sqlite)
            .await
            .unwrap();
        let info = svc.active_license("ent1").await.unwrap().unwrap();
        assert_eq!(info.deployment_fingerprint.as_deref(), Some(local.as_str()));
    }

    /// Real MySQL: exercises `ensure_default_license`'s `INSERT IGNORE` branch.
    /// Requires `DREAM_TEST_MYSQL_URL`; skipped when unset.
    #[tokio::test]
    async fn ensure_default_license_round_trip_on_mysql() {
        let Some(mysql_db) = dream_core_db::testing::mysql_test_pool().await else {
            eprintln!("skipping: DREAM_TEST_MYSQL_URL not set");
            return;
        };
        sqlx::raw_sql(
            "CREATE TABLE IF NOT EXISTS one_enterprises (id VARCHAR(255) PRIMARY KEY, provider VARCHAR(64) NULL, external_id VARCHAR(255) NULL, display_name VARCHAR(255) NULL, created_at BIGINT NULL, updated_at BIGINT NULL) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_as_cs;",
        )
        .execute(mysql_db.pool.mysql())
        .await
        .unwrap();
        crate::migrate::run_one_billing_migrations(&mysql_db.pool)
            .await
            .unwrap();
        let svc = BillingService::new(mysql_db.pool.clone(), Arc::new(ManualBillingProvider));

        svc.ensure_default_license("ent-boot").await.unwrap();
        svc.ensure_default_license("ent-boot").await.unwrap(); // idempotent
        let license = svc.license_of("ent-boot").await.unwrap();
        assert_eq!(license.tier, Tier::Free);
        assert_eq!(license.seat_limit, Some(3));

        force_tier(&svc, "ent-boot", Tier::Enterprise, None).await;
        let payload = serde_json::from_value(serde_json::json!({
            "lid":"lic_ent-boot", "customer":"isolated MySQL test", "tier":"enterprise",
            "seats":7, "iat":0, "instance_id":"ent-boot", "app_id":"one-work-enterprise"
        }))
        .unwrap();
        sqlx::query("UPDATE one_license_activation SET license_key = ?, seats = 999")
            .bind(fixture_key(&payload))
            .execute(mysql_db.pool.mysql())
            .await
            .unwrap();
        sqlx::query("UPDATE one_enterprise_license SET seat_limit = 999")
            .execute(mysql_db.pool.mysql())
            .await
            .unwrap();
        assert_eq!(svc.license_of("ent-boot").await.unwrap().seat_limit, Some(7));
        assert_eq!(svc.active_license("ent-boot").await.unwrap().unwrap().seats, Some(7));
        let production = BillingService::new(mysql_db.pool.clone(), Arc::new(ManualBillingProvider));
        assert_eq!(production.license_of("ent-boot").await.unwrap().tier, Tier::Free);
        sqlx::query("UPDATE one_license_activation SET license_key = 'forged-by-customer'")
            .execute(mysql_db.pool.mysql())
            .await
            .unwrap();
        assert_eq!(svc.license_of("ent-boot").await.unwrap().tier, Tier::Free);

        mysql_db.cleanup().await.unwrap();
    }

    /// P2-3 fixture: billing tables + the enterprise membership rows the
    /// audit scope reads, a conversation-repo-shaped main schema (billing
    /// migrations never create conversations/messages — under MySQL the
    /// repo lives on a different backend entirely), and the repo wired.
    async fn audit_service() -> (BillingService, sqlx::SqlitePool) {
        let (mut svc, pool) = service().await;
        sqlx::raw_sql(
            "CREATE TABLE IF NOT EXISTS conversations (id TEXT PRIMARY KEY NOT NULL, user_id TEXT NOT NULL, name TEXT NOT NULL, type TEXT NOT NULL, extra TEXT NOT NULL DEFAULT '{}', model TEXT, status TEXT, source TEXT, channel_chat_id TEXT, pinned INTEGER NOT NULL DEFAULT 0, pinned_at INTEGER, created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL, project_id TEXT, folder_id TEXT, name_source TEXT);
             CREATE TABLE IF NOT EXISTS messages (id TEXT PRIMARY KEY NOT NULL, conversation_id TEXT NOT NULL, msg_id TEXT, type TEXT NOT NULL, content TEXT NOT NULL DEFAULT '{}', position TEXT, status TEXT, hidden INTEGER NOT NULL DEFAULT 0, created_at INTEGER NOT NULL, backend_turn_id TEXT);",
        )
        .execute(&pool)
        .await
        .unwrap();
        for (user, role) in [("admin-1", "admin"), ("member-1", "member")] {
            sqlx::query(
                "INSERT INTO one_enterprise_members (user_id, enterprise_id, role, joined_at) VALUES (?, 'ent-1', ?, 1)",
            )
            .bind(user)
            .bind(role)
            .execute(&pool)
            .await
            .unwrap();
        }
        let repo = dream_core_db::SqliteConversationRepository::new(pool.clone());
        svc = svc.with_conversation_repo(std::sync::Arc::new(repo));
        (svc, pool)
    }

    fn audit_messages() -> Vec<AuditMessageInput> {
        vec![
            AuditMessageInput {
                id: Some("local-1".into()),
                message_type: "text".into(),
                content: r#"{"text":"hello"}"#.into(),
                position: Some("right".into()),
                created_at: Some(100),
            },
            AuditMessageInput {
                id: None,
                message_type: "text".into(),
                content: r#"{"text":"hi"}"#.into(),
                position: Some("left".into()),
                created_at: Some(101),
            },
        ]
    }

    /// The on_demand loop end-to-end: enterprise admin requests a member
    /// conversation, the member's client fulfils it by uploading the
    /// snapshot (which keeps the ORIGINAL conversation id), and the admin
    /// then reads it back by that same id. Repeat requests stay deduped,
    /// and a fulfilled request never reappears in the member's poll.
    #[tokio::test]
    async fn audit_request_roundtrip_from_request_to_read() {
        let (svc, pool) = audit_service().await;

        // A personal user is neither admin nor target: refused outright.
        assert!(
            svc.request_conversation_upload("nobody", "member-1", "conv-1")
                .await
                .is_err()
        );

        svc.request_conversation_upload("admin-1", "member-1", "conv-1")
            .await
            .unwrap();
        svc.request_conversation_upload("admin-1", "member-1", "conv-1")
            .await
            .unwrap();
        let pending = svc.list_my_conversation_audit_requests("member-1").await.unwrap();
        assert_eq!(pending.len(), 1, "repeat request is deduped");
        assert_eq!(pending[0].conversation_id, "conv-1");

        svc.fulfil_conversation_audit_request("member-1", &pending[0].id, "Ops chat", &audit_messages())
            .await
            .unwrap();
        assert!(
            svc.list_my_conversation_audit_requests("member-1")
                .await
                .unwrap()
                .is_empty(),
            "fulfilled request leaves the poll"
        );

        // The snapshot exists under the member, with the original id, and
        // the admin reads it back through the audited path.
        let view = svc.audit_read_conversation("admin-1", "conv-1").await.unwrap();
        assert_eq!(view.owner_user_id, "member-1");
        assert_eq!(view.name, "Ops chat");
        assert_eq!(view.messages.len(), 2);
        assert_eq!(view.messages[0].message_type, "text");

        // A member is not an admin: the read path refuses (scope is
        // resolve_audit_scope's to decide, P1-1 style).
        assert!(svc.audit_read_conversation("member-1", "conv-1").await.is_err());

        // An out-of-scope target never gets a request row.
        sqlx::query(
            "INSERT INTO one_enterprise_members (user_id, enterprise_id, role, joined_at) VALUES ('outsider', 'ent-2', 'member', 1)",
        )
        .execute(&pool)
        .await
        .unwrap();
        assert!(
            svc.request_conversation_upload("admin-1", "outsider", "conv-2")
                .await
                .is_err(),
        );
    }

    fn question(conversation: &str, message: &str, content: &str) -> ConversationQuestionInput {
        ConversationQuestionInput {
            conversation_id: conversation.into(),
            message_id: message.into(),
            content: content.into(),
            asked_at: Some(1_000),
        }
    }

    #[tokio::test]
    async fn synced_questions_are_stored_once_and_only_for_company_members() {
        let (svc, pool) = audit_service().await;
        let long = "问".repeat(MAX_QUESTION_CHARS + 10);

        let batch = [
            question("conv-q", "m1", "第一个问题"),
            question("conv-q", "m2", &long),
            question("conv-q", "m3", "   "),
            question("", "m4", "no conversation"),
        ];
        svc.record_conversation_questions("member-1", &batch).await.unwrap();
        svc.record_conversation_questions("member-1", &batch).await.unwrap(); // a retry
        svc.record_conversation_questions("nobody", &[question("conv-p", "m1", "personal")])
            .await
            .unwrap();

        let stored: Vec<(String, String)> =
            sqlx::query_as("SELECT message_id, content FROM one_conversation_questions ORDER BY message_id")
                .fetch_all(&pool)
                .await
                .unwrap();
        assert_eq!(
            stored.len(),
            2,
            "blank, unattributed, repeated and personal entries are not kept"
        );
        assert_eq!(stored[0], ("m1".to_owned(), "第一个问题".to_owned()));
        assert_eq!(stored[1].1.chars().count(), MAX_QUESTION_CHARS);

        let too_many: Vec<_> = (0..=MAX_QUESTIONS_PER_UPLOAD)
            .map(|i| question("conv-q", &format!("x{i}"), "q"))
            .collect();
        assert!(svc.record_conversation_questions("member-1", &too_many).await.is_err());
    }

    #[tokio::test]
    async fn admins_see_questions_as_sessions_and_every_read_is_audited() {
        let (svc, pool) = audit_service().await;
        sqlx::raw_sql(
            "CREATE TABLE IF NOT EXISTS one_audit_logs (id TEXT PRIMARY KEY, tenant_id TEXT, user_id TEXT, username TEXT, action TEXT, resource TEXT, latency_ms INTEGER, result TEXT, created_at INTEGER);
             INSERT INTO one_enterprise_members (user_id, enterprise_id, role, joined_at) VALUES ('outsider', 'ent-2', 'member', 1);",
        )
        .execute(&pool)
        .await
        .unwrap();
        // One conversation has a metered turn and a question; the other only a
        // question (an agent that reports no usage).
        svc.record_turn("member-1", Some("conv-metered"), Some("m"), None, Some(10), Some(5))
            .await
            .unwrap();
        svc.record_conversation_questions(
            "member-1",
            &[
                question("conv-metered", "m1", "怎么配置"),
                question("conv-asked", "m2", "只有提问"),
            ],
        )
        .await
        .unwrap();
        let scope = company("ent-1");

        let page = svc.list_sessions(&scope, 0, 50, 0).await.unwrap();
        assert_eq!(page.total, 2);
        let find = |id: &str| page.sessions.iter().find(|s| s.conversation_id == id).unwrap();
        let metered = find("conv-metered");
        assert_eq!(
            (metered.turn_count, metered.total_tokens, metered.question_count),
            (1, 15, 1)
        );
        let asked = find("conv-asked");
        assert_eq!((asked.turn_count, asked.total_tokens, asked.question_count), (0, 0, 1));
        assert!(asked.models.is_empty());
        let detail = svc.get_session(&scope, "conv-asked").await.unwrap().unwrap();
        assert_eq!(detail.session.question_count, 1);

        let view = svc
            .audit_list_questions("admin-1", "member-1", "conv-asked")
            .await
            .unwrap();
        assert_eq!(view.questions.len(), 1);
        assert_eq!(view.questions[0].content, "只有提问");
        assert!(!view.has_more_before);
        let reads: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM one_audit_logs WHERE action = 'billing.conversation.questions_read' AND resource = 'conv-asked'",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(reads, 1);

        assert!(
            svc.audit_list_questions("member-1", "member-1", "conv-asked")
                .await
                .is_err()
        );
        assert!(
            svc.audit_list_questions("admin-1", "outsider", "conv-asked")
                .await
                .is_err()
        );
    }

    /// Another user already holds the requested id: the upload succeeds anyway,
    /// under a key of its own, and the admin still reads it back by the id
    /// they asked for.
    ///
    /// `conversations.id` is unique across the deployment while the requested
    /// id is the member's LOCAL one — eight hex characters their client minted
    /// with no coordination. Storing the snapshot under that id made two
    /// members compete for one row: the second upload died on the unique
    /// constraint, the client swallowed it by design ("leave it pending, the
    /// next cycle retries"), and the admin's request re-failed every five
    /// minutes forever with nothing surfaced at either end. Binding the owner
    /// into the stored key removes the contention instead of reporting it.
    #[tokio::test]
    async fn a_requested_id_another_user_already_holds_still_uploads_and_reads_back() {
        let (svc, pool) = audit_service().await;

        // Somebody else's real conversation already occupies the bare id.
        sqlx::query(
            "INSERT INTO conversations (id, user_id, name, type, extra, created_at, updated_at)              VALUES ('collide-1', 'admin-1', 'admin own chat', 'dream', '{}', 1, 1)",
        )
        .execute(&pool)
        .await
        .unwrap();

        svc.request_conversation_upload("admin-1", "member-1", "collide-1")
            .await
            .unwrap();
        let pending = svc.list_my_conversation_audit_requests("member-1").await.unwrap();
        assert_eq!(pending.len(), 1);

        svc.fulfil_conversation_audit_request("member-1", &pending[0].id, "Ops chat", &audit_messages())
            .await
            .expect("the collision must not block the upload");

        // The other user's conversation is untouched.
        let intruded: (String, String) =
            sqlx::query_as("SELECT user_id, name FROM conversations WHERE id = 'collide-1'")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(intruded.0, "admin-1");
        assert_eq!(intruded.1, "admin own chat");

        // The snapshot lives under the owner-bound key…
        let stored: (String, String) = sqlx::query_as("SELECT user_id, name FROM conversations WHERE id = ?")
            .bind(dream_core_common::snapshot_conversation_id("member-1", "collide-1"))
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(stored.0, "member-1");
        assert_eq!(stored.1, "Ops chat");

        // …and the admin still asks by the id they requested. Without the
        // fallback that resolves it through the request row, this read would
        // land on the other user's conversation instead — the worst possible
        // outcome for an audit path.
        let view = svc.audit_read_conversation("admin-1", "collide-1").await.unwrap();
        assert_eq!(view.owner_user_id, "member-1");
        assert_eq!(view.name, "Ops chat");
        assert_eq!(view.messages.len(), 2);
    }
}
