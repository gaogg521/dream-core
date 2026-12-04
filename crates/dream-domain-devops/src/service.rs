//! one-devops service — requirements board + collaboration registries.

use std::collections::HashMap;

use dream_core_common::now_ms;
use dream_core_db::{DbBackend, DbPool, DbValue, db_params};

use crate::embedding::EmbeddingConfig;

/// How long a search waits for the query embedding before answering from keywords.
const QUERY_EMBEDDING_BUDGET: std::time::Duration = std::time::Duration::from_secs(2);
const EMBEDDING_WARMUP_DELAY: std::time::Duration = std::time::Duration::from_secs(20);
const EMBEDDING_KEEPALIVE_INTERVAL: std::time::Duration = std::time::Duration::from_secs(240);
/// Keep-alive pings stop once nobody has searched for this long.
const EMBEDDING_KEEPALIVE_ACTIVITY_WINDOW: std::time::Duration = std::time::Duration::from_secs(30 * 60);
use crate::error::DevopsError;
use crate::models::{
    MILESTONE_STATUSES, McpRegistryDto, MilestoneDto, PIPELINE_RUN_STATUSES, PIPELINE_STATUSES, PIPELINE_TRIGGERS,
    PipelineDto, PipelineRunDto, REQUIREMENT_PRIORITIES, REQUIREMENT_STATUSES, REQUIREMENT_TYPES, RagConfigDto,
    RagDocumentDto, RagHealthDto, RagRebuildDto, RagSearchHit, RequirementCommentDto, RequirementDto, RequirementRow,
    SkillRegistryDto, TEST_CASE_STATUSES, TEST_PLAN_STATUSES, TestCaseDto, TestPlanDto,
};

pub struct DevopsService {
    pub(crate) mcp_selection_mutation: tokio::sync::Mutex<()>,
    pub(crate) db: DbPool,
    /// In-memory dense index for knowledge search; see `vector_index`.
    pub(crate) vectors: crate::vector_index::VectorIndex,
    pub(crate) indexing_jobs: std::sync::Mutex<HashMap<String, tokio::sync::watch::Sender<String>>>,
    pub(crate) indexing_slots: tokio::sync::Semaphore,
    /// Read access to the company's registered file storages, for knowledge
    /// imports. Unset in the personal edition and in tests.
    pub(crate) external_source: std::sync::OnceLock<std::sync::Arc<dyn crate::knowledge_import::ExternalObjectSource>>,
    /// Where retained originals live, for imports that run without a request.
    pub(crate) rag_source_root: std::sync::OnceLock<std::path::PathBuf>,
    /// Deployment data-encryption key, for the one thing in this crate that
    /// holds a real credential: company model channels
    /// (`provider_channel`). `None` when the app did not wire one — channel
    /// writes then fail loudly rather than storing a key in the clear, which
    /// is the failure mode that would actually hurt.
    pub(crate) encryption_key: Option<[u8; 32]>,
    /// Enterprise resource-authorization matrix. Unset in the personal
    /// edition and in tests, and then the registries' own `scope`/`visibility`
    /// predicates decide alone — bit-for-bit the behaviour that shipped before
    /// the matrix existed.
    ///
    /// A `OnceLock` rather than a builder field because the router assembles
    /// this service *before* it can build the matrix (the matrix needs the org
    /// service, which is constructed later), and every clone of this service
    /// must see the same wiring. Set once at assembly, read without locking
    /// afterwards.
    pub(crate) grants: std::sync::OnceLock<std::sync::Arc<dyn crate::grants::ResourceGrantSource>>,
    /// Config-vault resolver (P1-5 consumption side). Wired once by the app
    /// router under the `enterprise` feature; unset everywhere else, and then
    /// `{{config.…}}` tokens in distributed skill content pass through
    /// verbatim — the pre-vault behaviour. Same `OnceLock`-after-share shape
    /// as `grants` right above and for the same assembly-order reason.
    pub(crate) config_resolver: std::sync::OnceLock<std::sync::Arc<dyn crate::config_resolver::ConfigResolver>>,
}

#[derive(Debug, Default)]
pub struct CreateRequirementInput {
    pub parent_id: Option<String>,
    pub kind: Option<String>,
    pub subject: String,
    pub description: Option<String>,
    pub priority: Option<String>,
    pub milestone_id: Option<String>,
    pub autopilot: Option<bool>,
}

#[derive(Debug, Default)]
pub struct UpdateRequirementInput {
    pub subject: Option<String>,
    pub description: Option<Option<String>>,
    pub status: Option<String>,
    pub priority: Option<String>,
    pub assigned_to: Option<Option<String>>,
    pub parent_id: Option<Option<String>>,
    pub milestone_id: Option<Option<String>>,
    pub autopilot: Option<bool>,
}

pub(crate) fn new_id(prefix: &str) -> String {
    // Full UUIDv7. The previous `[..12]` truncation kept only the leading
    // 48 bits — which in v7 are purely the millisecond timestamp — so two
    // ids minted in the same millisecond collided (UNIQUE constraint
    // failures under bursts, e.g. requirement breakdown inserting children).
    format!("{prefix}_{}", uuid::Uuid::now_v7().simple())
}

fn validate_one_of(value: &str, allowed: &[&str], label: &str) -> Result<(), DevopsError> {
    if allowed.contains(&value) {
        Ok(())
    } else {
        Err(DevopsError::BadRequest(format!(
            "invalid {label}: {value} (allowed: {})",
            allowed.join("/")
        )))
    }
}

impl DevopsService {
    pub fn new(db: DbPool) -> Self {
        Self {
            db,
            mcp_selection_mutation: tokio::sync::Mutex::new(()),
            indexing_jobs: std::sync::Mutex::new(HashMap::new()),
            indexing_slots: tokio::sync::Semaphore::new(2),
            external_source: std::sync::OnceLock::new(),
            rag_source_root: std::sync::OnceLock::new(),
            encryption_key: None,
            grants: std::sync::OnceLock::new(),
            config_resolver: std::sync::OnceLock::new(),
            vectors: Default::default(),
        }
    }

    /// Wire the deployment's data-encryption key so company model channels can
    /// store their credential. Builder rather than a `new` parameter so the
    /// many existing call sites (and every test) stay untouched.
    pub fn with_encryption_key(mut self, key: [u8; 32]) -> Self {
        self.encryption_key = Some(key);
        self
    }

    /// Runs `sqlite_sql` or `mysql_sql` by backend — the two dialects
    /// diverge on upsert syntax only; params are shared. Shared across this
    /// crate's split `impl DevopsService` blocks (e.g. `provider_channel.rs`).
    pub(crate) async fn upsert(
        &self,
        sqlite_sql: &str,
        mysql_sql: &str,
        params: &[DbValue],
    ) -> Result<u64, DevopsError> {
        let sql = match self.db.backend() {
            DbBackend::Sqlite => sqlite_sql,
            DbBackend::MySql => mysql_sql,
        };
        Ok(self.db.execute(sql, params).await?)
    }

    /// Wire the enterprise resource-authorization matrix. Called once by the
    /// app router, and only when the `enterprise` feature is on. Takes `&self`
    /// so it can run after this service has already been shared.
    pub fn set_grants(&self, grants: std::sync::Arc<dyn crate::grants::ResourceGrantSource>) {
        if self.grants.set(grants).is_err() {
            tracing::warn!("resource-grant source already wired; ignoring the second attempt");
        }
    }

    /// Wire the config-vault resolver. Called once by the app router under
    /// the `enterprise` feature; `&self` so it can run after this service is
    /// already shared, same as `set_grants`.
    pub fn set_config_resolver(&self, resolver: std::sync::Arc<dyn crate::config_resolver::ConfigResolver>) {
        if self.config_resolver.set(resolver).is_err() {
            tracing::warn!("config resolver already wired; ignoring the second attempt");
        }
    }

    /// Expand `{{config.…}}` tokens in distributed skill content for a member.
    /// No-op (identity) when no resolver is wired.
    pub(crate) async fn resolve_config(&self, viewer_user_id: &str, content: &str) -> String {
        match self.config_resolver.get() {
            Some(resolver) => resolver.resolve(viewer_user_id, content).await,
            None => content.to_owned(),
        }
    }

    /// Resolve the viewer's extra reachability, if a matrix is wired at all.
    pub(crate) async fn extra_grants(&self, viewer_user_id: &str, resource_type: &str) -> crate::grants::ExtraGrants {
        match self.grants.get() {
            Some(source) => source.extra_grants(viewer_user_id, resource_type).await,
            None => crate::grants::ExtraGrants::default(),
        }
    }

    /// Build the member-visibility predicate for a viewer, given their matrix
    /// grants.
    ///
    /// Returns the SQL and **every** value it binds, in textual placeholder
    /// order — callers bind exactly this list and nothing of their own. The
    /// restrictive branches drop `base` entirely, so a caller that pre-bound
    /// `base`'s own viewer id would be one parameter out; owning the whole list
    /// here is what keeps that impossible.
    ///
    /// A grant may change **visibility** — "this member may reach an admin-only
    /// skill", or under a whitelist "…and nothing else" — but must never change
    /// **tenancy**. The three shared registries (`one_skill_registry` /
    /// `one_mcp_registry` / `one_rag_documents`) have no `tenant_id` column, so
    /// the scope clause in [`Self::member_tenant_reach_where`] is their ONLY
    /// tenant dimension (see `012_collaboration_tenant_scope.sql`'s own header,
    /// which calls the read-side equivalent a security bug). Every branch below
    /// therefore keeps that clause: a wildcard means "every resource of this
    /// type *this viewer's scopes contain*", not "every row in the table", and
    /// an explicit id is honoured only within those scopes. `grant_resource`
    /// does not (and, across a crate boundary, cannot) verify that a granted
    /// resource id belongs to the granting tenant, so this is the layer that
    /// has to hold the line.
    pub(crate) fn apply_grants(
        base: &str,
        grants: &crate::grants::ExtraGrants,
        prefix: &str,
        viewer_user_id: &str,
    ) -> (String, Vec<String>) {
        let viewer = || viewer_user_id.to_owned();
        let id_placeholders = || vec!["?"; grants.ids.len()].join(", ");

        // Whitelist mode: the grants REPLACE `base` rather than widening it, so
        // an ungranted resource stays unreachable however permissive its own
        // `visibility` column is.
        if grants.restrictive {
            if grants.all {
                return (Self::member_tenant_reach_where(prefix), vec![viewer()]);
            }
            if grants.ids.is_empty() {
                // Opted in and granted nothing: nothing is reachable. A
                // constant-false predicate rather than an early return, so each
                // caller's own `AND published = 1` and ORDER BY still compose.
                return ("1 = 0".to_owned(), Vec::new());
            }
            let mut binds = Vec::with_capacity(grants.ids.len() + 1);
            binds.push(viewer());
            binds.extend(grants.ids.iter().cloned());
            return (
                format!(
                    "({} AND {prefix}id IN ({}))",
                    Self::member_tenant_reach_where(prefix),
                    id_placeholders()
                ),
                binds,
            );
        }

        // Additive (the default): grants only ever add to `base`.
        if grants.all {
            return (
                format!("(({base}) OR {})", Self::member_tenant_reach_where(prefix)),
                vec![viewer(), viewer()],
            );
        }
        if grants.ids.is_empty() {
            return (base.to_owned(), vec![viewer()]);
        }
        let mut binds = Vec::with_capacity(grants.ids.len() + 2);
        binds.push(viewer());
        binds.push(viewer());
        binds.extend(grants.ids.iter().cloned());
        (
            format!(
                "(({base}) OR ({} AND {prefix}id IN ({})))",
                Self::member_tenant_reach_where(prefix),
                id_placeholders()
            ),
            binds,
        )
    }

    // -- requirements -----------------------------------------------------

    /// Full requirements forest, children nested, roots + children both
    /// ordered by updated_at DESC (matches the 1one tree endpoint).
    pub async fn requirements_tree(&self, tenant_id: &str) -> Result<Vec<RequirementDto>, DevopsError> {
        let rows = self
            .db
            .fetch_all_as::<RequirementRow>(
                "SELECT id, parent_id, `type`, subject, description, status, priority, assigned_to, \
                    milestone_id, autopilot, creator_id, creator_name, created_at, updated_at \
             FROM one_requirements WHERE tenant_id = ? ORDER BY updated_at DESC",
                &db_params![tenant_id],
            )
            .await?;

        let mut nodes: Vec<RequirementDto> = rows.into_iter().map(RequirementDto::from_row).collect();
        // Detach children from the flat list into their parents. Orphans
        // (parent deleted concurrently) surface as roots rather than vanish.
        let ids: std::collections::HashSet<String> = nodes.iter().map(|n| n.id.clone()).collect();
        let mut children_of: HashMap<String, Vec<RequirementDto>> = HashMap::new();
        let mut roots: Vec<RequirementDto> = Vec::new();
        for node in nodes.drain(..) {
            match node.parent_id.clone().filter(|p| ids.contains(p)) {
                Some(parent) => children_of.entry(parent).or_default().push(node),
                None => roots.push(node),
            }
        }
        fn attach(node: &mut RequirementDto, children_of: &mut HashMap<String, Vec<RequirementDto>>) {
            if let Some(mut children) = children_of.remove(&node.id) {
                for child in &mut children {
                    attach(child, children_of);
                }
                node.children = children;
            }
        }
        for root in &mut roots {
            attach(root, &mut children_of);
        }
        Ok(roots)
    }

    pub async fn create_requirement(
        &self,
        tenant_id: &str,
        creator_id: &str,
        creator_name: Option<&str>,
        input: CreateRequirementInput,
    ) -> Result<RequirementDto, DevopsError> {
        let subject = input.subject.trim();
        if subject.is_empty() {
            return Err(DevopsError::BadRequest("subject is required".into()));
        }
        let kind = input.kind.as_deref().unwrap_or("task");
        validate_one_of(kind, REQUIREMENT_TYPES, "type")?;
        let priority = input.priority.as_deref().unwrap_or("medium");
        validate_one_of(priority, REQUIREMENT_PRIORITIES, "priority")?;
        if let Some(parent_id) = input.parent_id.as_deref() {
            self.require_requirement(tenant_id, parent_id).await?;
        }

        let id = new_id("req");
        let now = now_ms();
        self.db
            .execute(
                "INSERT INTO one_requirements \
                (id, parent_id, `type`, subject, description, status, priority, assigned_to, \
                 milestone_id, autopilot, creator_id, creator_name, tenant_id, created_at, updated_at) \
             VALUES (?, ?, ?, ?, ?, 'backlog', ?, NULL, ?, ?, ?, ?, ?, ?, ?)",
                &db_params![
                    &id,
                    &input.parent_id,
                    kind,
                    subject,
                    &input.description,
                    priority,
                    &input.milestone_id,
                    input.autopilot.unwrap_or(false),
                    creator_id,
                    creator_name,
                    tenant_id,
                    now,
                    now
                ],
            )
            .await?;

        Ok(RequirementDto::from_row(self.fetch_requirement(tenant_id, &id).await?))
    }

    /// Create the parsed breakdown children under `parent_id` (A1 L2). Each
    /// item's kind/priority is already clamped to a valid enum. Returns the
    /// created rows. Fields already validated upstream, so a per-child failure
    /// is unexpected and aborts the batch.
    pub async fn create_breakdown_children(
        &self,
        tenant_id: &str,
        parent_id: &str,
        creator_id: &str,
        creator_name: Option<&str>,
        items: &[crate::breakdown::BreakdownItem],
    ) -> Result<Vec<RequirementDto>, DevopsError> {
        self.require_requirement(tenant_id, parent_id).await?;
        let mut created = Vec::with_capacity(items.len());
        for item in items {
            let child = self
                .create_requirement(
                    tenant_id,
                    creator_id,
                    creator_name,
                    CreateRequirementInput {
                        parent_id: Some(parent_id.to_owned()),
                        kind: Some(item.kind.clone()),
                        subject: item.subject.clone(),
                        description: item.description.clone(),
                        priority: Some(item.priority.clone()),
                        milestone_id: None,
                        autopilot: None,
                    },
                )
                .await?;
            created.push(child);
        }
        Ok(created)
    }

    pub async fn update_requirement(
        &self,
        tenant_id: &str,
        id: &str,
        input: UpdateRequirementInput,
    ) -> Result<(), DevopsError> {
        let row = self.require_requirement(tenant_id, id).await?;

        if let Some(status) = input.status.as_deref() {
            validate_one_of(status, REQUIREMENT_STATUSES, "status")?;
        }
        if let Some(priority) = input.priority.as_deref() {
            validate_one_of(priority, REQUIREMENT_PRIORITIES, "priority")?;
        }
        if let Some(Some(parent_id)) = input.parent_id.as_ref() {
            if parent_id == id {
                return Err(DevopsError::BadRequest("a requirement cannot be its own parent".into()));
            }
            self.require_requirement(tenant_id, parent_id).await?;
        }
        let subject = match input.subject.as_deref().map(str::trim) {
            Some("") => return Err(DevopsError::BadRequest("subject cannot be empty".into())),
            Some(subject) => Some(subject.to_owned()),
            None => None,
        };

        self.db
            .execute(
                "UPDATE one_requirements SET \
                subject = COALESCE(?, subject), \
                description = CASE WHEN ? THEN ? ELSE description END, \
                status = COALESCE(?, status), \
                priority = COALESCE(?, priority), \
                assigned_to = CASE WHEN ? THEN ? ELSE assigned_to END, \
                parent_id = CASE WHEN ? THEN ? ELSE parent_id END, \
                milestone_id = CASE WHEN ? THEN ? ELSE milestone_id END, \
                autopilot = COALESCE(?, autopilot), \
                updated_at = ? \
             WHERE id = ?",
                &db_params![
                    &subject,
                    input.description.is_some(),
                    input.description.clone().flatten(),
                    &input.status,
                    &input.priority,
                    input.assigned_to.is_some(),
                    input.assigned_to.clone().flatten(),
                    input.parent_id.is_some(),
                    input.parent_id.clone().flatten(),
                    input.milestone_id.is_some(),
                    input.milestone_id.clone().flatten(),
                    input.autopilot,
                    now_ms(),
                    &row.id
                ],
            )
            .await?;
        Ok(())
    }

    /// Atomically claim a requirement for dispatch by transitioning it from a
    /// pre-dev status (`backlog`/`planning`) to `developing` in a single
    /// conditional UPDATE. Returns `true` iff THIS call won the claim
    /// (`rows_affected == 1`).
    ///
    /// This closes a TOCTOU race: `dispatch_core` and `maybe_autopilot` used to
    /// read the status, run the (quota-costing) digital-employee turn, and only
    /// then advance the status — so a concurrent manual dispatch + autopilot (or
    /// a double click) could both observe `backlog`, both fire a run, and burn
    /// quota twice. Claiming before the run guarantees exactly one winner.
    /// Requirements already in `developing` or a later status are not claimable
    /// here; the caller decides whether a deliberate re-dispatch is still allowed.
    pub async fn claim_requirement_for_dispatch(&self, tenant_id: &str, id: &str) -> Result<bool, DevopsError> {
        let res = self
            .db
            .execute(
                "UPDATE one_requirements SET status = 'developing', updated_at = ? \
             WHERE id = ? AND tenant_id = ? AND status IN ('backlog', 'planning')",
                &db_params![now_ms(), id, tenant_id],
            )
            .await?;
        Ok(res == 1)
    }

    /// Delete a requirement and its whole subtree (plus their comments).
    pub async fn delete_requirement(&self, tenant_id: &str, id: &str) -> Result<(), DevopsError> {
        self.require_requirement(tenant_id, id).await?;
        let mut tx = self.db.begin().await?;
        tx.execute(
            "WITH RECURSIVE subtree(id) AS (\
                 SELECT id FROM one_requirements WHERE id = ? \
                 UNION ALL \
                 SELECT r.id FROM one_requirements r JOIN subtree s ON r.parent_id = s.id\
             ) \
             DELETE FROM one_requirement_comments WHERE requirement_id IN (SELECT id FROM subtree)",
            &db_params![id],
        )
        .await?;
        tx.execute(
            "WITH RECURSIVE subtree(id) AS (\
                 SELECT id FROM one_requirements WHERE id = ? \
                 UNION ALL \
                 SELECT r.id FROM one_requirements r JOIN subtree s ON r.parent_id = s.id\
             ) \
             DELETE FROM one_requirements WHERE id IN (SELECT id FROM subtree)",
            &db_params![id],
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn list_comments(
        &self,
        tenant_id: &str,
        requirement_id: &str,
    ) -> Result<Vec<RequirementCommentDto>, DevopsError> {
        self.require_requirement(tenant_id, requirement_id).await?;
        Ok(self
            .db
            .fetch_all_as::<RequirementCommentDto>(
                "SELECT id, requirement_id, author_type, author_id, author_name, body, metadata, created_at \
             FROM one_requirement_comments WHERE requirement_id = ? AND tenant_id = ? ORDER BY created_at ASC",
                &db_params![requirement_id, tenant_id],
            )
            .await?)
    }

    pub async fn create_comment(
        &self,
        tenant_id: &str,
        requirement_id: &str,
        author_id: &str,
        author_name: &str,
        body: &str,
    ) -> Result<RequirementCommentDto, DevopsError> {
        self.require_requirement(tenant_id, requirement_id).await?;
        let body = body.trim();
        if body.is_empty() {
            return Err(DevopsError::BadRequest("comment body is required".into()));
        }
        let id = new_id("reqc");
        let now = now_ms();
        self.db
            .execute(
                "INSERT INTO one_requirement_comments \
                (id, requirement_id, author_type, author_id, author_name, body, metadata, tenant_id, created_at) \
             VALUES (?, ?, 'user', ?, ?, ?, NULL, ?, ?)",
                &db_params![&id, requirement_id, author_id, author_name, body, tenant_id, now],
            )
            .await?;
        Ok(RequirementCommentDto {
            id,
            requirement_id: requirement_id.to_owned(),
            author_type: "user".into(),
            author_id: Some(author_id.to_owned()),
            author_name: author_name.to_owned(),
            body: body.to_owned(),
            metadata: None,
            created_at: now,
        })
    }

    /// Public requirement fetch for orchestration (dispatch). Errors NotFound
    /// when the id is unknown.
    pub async fn get_requirement_row(&self, tenant_id: &str, id: &str) -> Result<RequirementRow, DevopsError> {
        self.fetch_requirement(tenant_id, id).await
    }

    /// Insert an agent/autopilot-authored comment carrying optional metadata
    /// JSON. Used by dispatch to record the run linkage on the requirement.
    // See create_test_case's comment for why this carries the allow — same
    // 012 tenant-scope fix, same "defer the struct refactor" call.
    #[allow(clippy::too_many_arguments)]
    pub async fn insert_agent_comment(
        &self,
        tenant_id: &str,
        requirement_id: &str,
        author_type: &str,
        author_id: Option<&str>,
        author_name: &str,
        body: &str,
        metadata: Option<String>,
    ) -> Result<RequirementCommentDto, DevopsError> {
        self.require_requirement(tenant_id, requirement_id).await?;
        let id = new_id("reqc");
        let now = now_ms();
        self.db
            .execute(
                "INSERT INTO one_requirement_comments \
                (id, requirement_id, author_type, author_id, author_name, body, metadata, tenant_id, created_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
                &db_params![
                    &id,
                    requirement_id,
                    author_type,
                    author_id,
                    author_name,
                    body,
                    metadata.as_deref(),
                    tenant_id,
                    now
                ],
            )
            .await?;
        Ok(RequirementCommentDto {
            id,
            requirement_id: requirement_id.to_owned(),
            author_type: author_type.to_owned(),
            author_id: author_id.map(str::to_owned),
            author_name: author_name.to_owned(),
            body: body.to_owned(),
            metadata,
            created_at: now,
        })
    }

    async fn fetch_requirement(&self, tenant_id: &str, id: &str) -> Result<RequirementRow, DevopsError> {
        self.db
            .fetch_optional_as::<RequirementRow>(
                "SELECT id, parent_id, `type`, subject, description, status, priority, assigned_to, \
                    milestone_id, autopilot, creator_id, creator_name, created_at, updated_at \
             FROM one_requirements WHERE id = ? AND tenant_id = ?",
                &db_params![id, tenant_id],
            )
            .await?
            .ok_or_else(|| DevopsError::NotFound(format!("requirement {id}")))
    }

    async fn require_requirement(&self, tenant_id: &str, id: &str) -> Result<RequirementRow, DevopsError> {
        self.fetch_requirement(tenant_id, id).await
    }

    /// Best-effort audit trail for policy-changing actions (registry writes,
    /// requirement dispatch/breakdown, market sync). Writes into one-org's
    /// `one_audit_logs` (shared pool). Silently skips when the table is absent
    /// (standalone / one-org not initialized) and never fails the originating
    /// request. Records a SUCCESS; `result = 'failure'` goes through
    /// [`Self::audit_failure`]. `latency_ms` is the caller's wall-clock or
    /// `None` when the action is not timed.
    pub async fn audit(
        &self,
        tenant_id: &str,
        user_id: &str,
        action: &str,
        resource: Option<&str>,
        latency_ms: Option<i64>,
    ) {
        self.write_audit(tenant_id, user_id, action, resource, latency_ms, "success")
            .await;
    }

    /// Audit a policy-changing action that FAILED (`result = 'failure'`).
    pub async fn audit_failure(
        &self,
        tenant_id: &str,
        user_id: &str,
        action: &str,
        resource: Option<&str>,
        latency_ms: Option<i64>,
    ) {
        self.write_audit(tenant_id, user_id, action, resource, latency_ms, "failure")
            .await;
    }

    async fn write_audit(
        &self,
        tenant_id: &str,
        user_id: &str,
        action: &str,
        resource: Option<&str>,
        latency_ms: Option<i64>,
        result: &str,
    ) {
        let write = self
            .db
            .execute(
                "INSERT INTO one_audit_logs (id, tenant_id, user_id, action, resource, latency_ms, result, created_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
                &db_params![
                    new_id("audit"),
                    tenant_id,
                    user_id,
                    action,
                    resource,
                    latency_ms,
                    result,
                    now_ms()
                ],
            )
            .await;
        if let Err(e) = write {
            tracing::debug!(error = %e, action, "one-devops audit skipped (table absent or write failed)");
        }
    }

    /// Enterprise role of `user_id`, or `None` when the user has no org row
    /// (standalone / personal mode — the sole machine owner).
    ///
    /// Reads one-org's `one_user_org` table (same SQLite pool). Returns
    /// `Ok(None)` when the table itself does not exist, so a standalone
    /// deployment that never ran one-org migrations keeps working unchanged.
    ///
    /// Phase 2 multi-membership: role is scoped to the user's *active* tenant
    /// (active membership first, else most-recently-joined) — mirrors
    /// `OrgService::active_tenant_id`.
    pub async fn user_org_role(&self, user_id: &str) -> Result<Option<String>, DevopsError> {
        let result = self
            .db
            .fetch_optional_scalar::<String>(
                "SELECT uo.role FROM one_user_org uo WHERE uo.user_id = ? \
             ORDER BY (uo.tenant_id = (SELECT tenant_id FROM one_active_tenant WHERE user_id = uo.user_id)) DESC, \
                      uo.created_at DESC, uo.tenant_id ASC LIMIT 1",
                &db_params![user_id],
            )
            .await;
        match result {
            Ok(role) => Ok(role),
            // Table missing = one-org never initialized = standalone.
            Err(sqlx::Error::Database(e)) if dream_core_db::message_indicates_missing_table(e.message()) => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    /// Whether `machine_id` (as self-reported by the client in the
    /// `x-dream-machine-id` header) has been blocked by an administrator for
    /// `user_id`'s active tenant (C1-2 fix). `Ok(false)` for a standalone
    /// deployment, a machine that has never heartbeat into the roster, or one
    /// still `approved`/`pending` — only an explicit `'blocked'` status trips
    /// this. Same missing-table fallback as `user_org_role`: one-org crate not
    /// initialized means there is no roster to be blocked from.
    /// `machine_id` is `None` when the caller sent no `x-dream-machine-id`.
    /// That used to be let through unconditionally, which made the block
    /// advisory: it held only for as long as the client chose to identify
    /// itself, and the client omits the header whenever its own lookup times
    /// out. Anyone who simply stopped sending it — an older build, a
    /// hand-made request with the same bearer token — was never blocked at
    /// all.
    ///
    /// So an unidentified caller is refused, but only when this user actually
    /// has a blocked node: that is the only case where something is being
    /// enforced and the request cannot prove it is not the thing being kept
    /// out. A user with nothing blocked has nothing to bypass, and is left
    /// exactly as before — no old client breaks unless an administrator has
    /// deliberately blocked one of that user's machines.
    pub async fn machine_blocked(&self, user_id: &str, machine_id: Option<&str>) -> Result<bool, DevopsError> {
        let Some(tenant_id) = self.active_tenant_id(user_id).await? else {
            return Ok(false);
        };
        let result = match machine_id {
            Some(machine_id) => {
                self.db
                    .fetch_optional_scalar::<String>(
                        "SELECT status FROM one_runtime_nodes WHERE tenant_id = ? AND user_id = ? AND machine_id = ? \
                         LIMIT 1",
                        &db_params![tenant_id, user_id, machine_id],
                    )
                    .await
            }
            None => {
                self.db
                    .fetch_optional_scalar::<String>(
                        "SELECT status FROM one_runtime_nodes WHERE tenant_id = ? AND user_id = ? AND status = \
                         'blocked' LIMIT 1",
                        &db_params![tenant_id, user_id],
                    )
                    .await
            }
        };
        match result {
            Ok(status) => Ok(status.as_deref() == Some("blocked")),
            Err(sqlx::Error::Database(e)) if dream_core_db::message_indicates_missing_table(e.message()) => Ok(false),
            Err(e) => Err(e.into()),
        }
    }

    /// `user_id`'s currently active project group, or `None` for a standalone
    /// deployment (no `one_user_org` row) or one where one-org's migrations
    /// never ran. Same missing-table fallback as `user_org_role`.
    async fn active_tenant_id(&self, user_id: &str) -> Result<Option<String>, DevopsError> {
        let result = self
            .db
            .fetch_optional_scalar::<String>(
                "SELECT tenant_id FROM one_active_tenant WHERE user_id = ?",
                &db_params![user_id],
            )
            .await;
        match result {
            Ok(tenant_id) => Ok(tenant_id),
            Err(sqlx::Error::Database(e)) if dream_core_db::message_indicates_missing_table(e.message()) => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    /// Whether `actor_user_id` may modify an *existing* registry row scoped to
    /// `team_id`. `require_registry_admin` (routes.rs) already confirmed the
    /// actor is an admin of *some* project group before this runs; what it
    /// cannot confirm is *which* one, since a user's admin role is resolved
    /// against their own active tenant regardless of which resource they are
    /// about to touch. Without this check, an admin of project group A could
    /// delete or overwrite project group B's distributed skill/MCP/RAG
    /// document just by knowing its id — team scope existed to keep resources
    /// inside their owning group, and the write path never enforced it.
    ///
    /// Org-scoped resources (`team_id = None`) stay reachable by any registry
    /// admin — that mirrors the read-side ACL (`member_visibility_where`),
    /// which shows `scope = 'org'` rows to every member regardless of team.
    /// A standalone/personal owner (no `one_user_org` row) is unrestricted,
    /// matching `viewer_is_privileged`'s "None role = machine owner" default.
    pub(crate) async fn actor_can_touch_team(
        &self,
        actor_user_id: &str,
        team_id: Option<&str>,
    ) -> Result<bool, DevopsError> {
        let Some(team_id) = team_id else {
            return Ok(true);
        };
        if self.user_org_role(actor_user_id).await?.is_none() {
            return Ok(true);
        }
        // Company administrators manage resources across their company's
        // project groups. Group administrators retain the active-group fence.
        let company: Option<String> = match self
            .db
            .fetch_optional_scalar(
                "SELECT enterprise_id FROM one_enterprise_members WHERE user_id = ? AND role = 'admin'",
                &db_params![actor_user_id],
            )
            .await
        {
            Ok(value) => value,
            Err(sqlx::Error::Database(e)) if dream_core_db::message_indicates_missing_table(e.message()) => None,
            Err(e) => return Err(e.into()),
        };
        if let Some(company) = company {
            let same_company: Option<String> = self.db.fetch_optional_scalar(
                "SELECT uo.tenant_id FROM one_user_org uo JOIN one_enterprise_members em ON em.user_id = uo.user_id WHERE uo.tenant_id = ? AND em.enterprise_id = ? LIMIT 1",
                &db_params![team_id, company],
            ).await?;
            if same_company.is_some() {
                return Ok(true);
            }
        }
        Ok(self.active_tenant_id(actor_user_id).await?.as_deref() == Some(team_id))
    }

    // -- ownership transfer (P1-2 offboarding) ----------------------------

    /// Gate for admin-only devops operations. Reuses `viewer_is_privileged`,
    /// so a standalone/personal owner (no `one_user_org` row) passes — they own
    /// the machine — while a plain enterprise member is refused.
    pub async fn ensure_privileged(&self, user_id: &str) -> Result<(), DevopsError> {
        if self.viewer_is_privileged(user_id).await? {
            return Ok(());
        }
        Err(DevopsError::Forbidden(
            "only an administrator can perform this operation".into(),
        ))
    }

    /// Tables whose owner column is `created_by`. These are the three shared
    /// registries and they carry the full P0-4 ACL triple
    /// (`scope`/`team_id`/`visibility`), so a transfer can — and must — be
    /// restricted to the tenant being offboarded from.
    const REGISTRY_OWNER_TABLES: [&'static str; 3] = ["one_skill_registry", "one_mcp_registry", "one_rag_documents"];

    /// Tables whose owner column is `creator_id`, plus a denormalized
    /// `creator_name` that has to move with it — otherwise the boards keep
    /// displaying the departed employee's name next to the new owner's id.
    ///
    /// These are deployment-global: they have **no** `scope`/`team_id` columns,
    /// so there is no tenant dimension to scope the transfer by (see
    /// `transfer_ownership`'s doc comment).
    const BOARD_OWNER_TABLES: [&'static str; 5] = [
        "one_requirements",
        "one_milestones",
        "one_test_plans",
        "one_test_cases",
        "one_pipelines",
    ];

    /// How many team resources `user_id` currently owns, so the UI can ask
    /// "this member owns N team resources — hand them to whom?" *before*
    /// removing them.
    pub async fn count_owned_resources(&self, user_id: &str, tenant_id: &str) -> Result<i64, DevopsError> {
        let mut total = 0i64;
        for table in Self::REGISTRY_OWNER_TABLES {
            let n: i64 = self
                .db
                .fetch_one_scalar(
                    &format!("SELECT COUNT(*) FROM {table} WHERE created_by = ? AND (scope = 'org' OR team_id = ?)"),
                    &db_params![user_id, tenant_id],
                )
                .await?;
            total += n;
        }
        for table in Self::BOARD_OWNER_TABLES {
            let n: i64 = self
                .db
                .fetch_one_scalar(
                    &format!("SELECT COUNT(*) FROM {table} WHERE creator_id = ?"),
                    &db_params![user_id],
                )
                .await?;
            total += n;
        }
        Ok(total)
    }

    /// Reassign every team resource owned by `from_user` to `to_user` (P1-2).
    ///
    /// Team assets must not walk out the door with a departing employee: the
    /// three registries plus the boards all record an owner, and once that
    /// owner is gone nobody can administer those rows.
    ///
    /// **Tenant safety.** `to_user` must be a member of `tenant_id`, so assets
    /// can never be handed to someone outside the project group. For the three
    /// registries the update is additionally filtered to rows that belong to
    /// this tenant (`scope = 'org' OR team_id = ?`), so an admin of group A
    /// cannot reassign group B's resources. The board tables have no tenant
    /// columns at all — they are global to the deployment — so there is no
    /// cross-tenant boundary to enforce there, and all of the user's rows move.
    ///
    /// Runs in a single transaction: a partial transfer would leave assets
    /// split between a departed user and their successor.
    pub async fn transfer_ownership(
        &self,
        from_user: &str,
        to_user: &str,
        tenant_id: &str,
    ) -> Result<i64, DevopsError> {
        if from_user == to_user {
            return Err(DevopsError::BadRequest(
                "source and target owner are the same user".into(),
            ));
        }

        // The recipient must be inside the tenant we are transferring within.
        // Missing table = standalone/personal edition, where there is no
        // membership model and thus nothing to enforce.
        let recipient_in_tenant = match self
            .db
            .fetch_one_scalar::<i64>(
                "SELECT COUNT(*) FROM one_user_org WHERE user_id = ? AND tenant_id = ?",
                &db_params![to_user, tenant_id],
            )
            .await
        {
            Ok(n) => n > 0,
            Err(sqlx::Error::Database(e)) if dream_core_db::message_indicates_missing_table(e.message()) => true,
            Err(e) => return Err(e.into()),
        };
        if !recipient_in_tenant {
            return Err(DevopsError::BadRequest(format!(
                "target owner {to_user} is not a member of project group {tenant_id}"
            )));
        }

        // `updated_at` is deliberately left alone: an ownership handover is not
        // a content edit, and bumping it would reshuffle every list that sorts
        // by recency.
        let to_name = self.lookup_creator_name(to_user).await;
        let mut tx = self.db.begin().await?;
        let mut moved = 0i64;

        for table in Self::REGISTRY_OWNER_TABLES {
            let res = tx
                .execute(
                    &format!(
                        "UPDATE {table} SET created_by = ? WHERE created_by = ? AND (scope = 'org' OR team_id = ?)"
                    ),
                    &db_params![to_user, from_user, tenant_id],
                )
                .await?;
            moved += res as i64;
        }

        for table in Self::BOARD_OWNER_TABLES {
            // `creator_name` is denormalized for display; move it with the id
            // or the board shows the departed employee as the owner.
            let res = tx
                .execute(
                    &format!("UPDATE {table} SET creator_id = ?, creator_name = ? WHERE creator_id = ?"),
                    &db_params![to_user, to_name.as_deref(), from_user],
                )
                .await?;
            moved += res as i64;
        }

        tx.commit().await?;
        tracing::info!(
            from_user,
            to_user,
            tenant_id,
            moved,
            "transferred team resource ownership"
        );
        Ok(moved)
    }

    /// Display name for a user id, for the denormalized `creator_name` columns.
    /// A missing `users` table (standalone) or absent row just yields `None`.
    async fn lookup_creator_name(&self, user_id: &str) -> Option<String> {
        self.db
            .fetch_optional_scalar::<Option<String>>("SELECT username FROM users WHERE id = ?", &db_params![user_id])
            .await
            .ok()
            .flatten()
            .flatten()
    }

    // -- registry read ACL (P0-4 fine-grained RBAC) -----------------------

    /// WHERE fragment restricting registry reads for a non-privileged member:
    /// org-wide resources, plus team resources for any project group the viewer
    /// belongs to (reuses P0-1 `one_user_org` multi-membership), and only
    /// `visibility='all'` (admin-only resources stay hidden). Binds
    /// `viewer_user_id` **once**. `prefix` is the column qualifier ("" for a
    /// single-table read, "d." for the `search_rag` join).
    pub(crate) fn member_visibility_where(prefix: &str) -> String {
        format!(
            "{reach} AND {p}visibility = 'all'",
            reach = Self::member_tenant_reach_where(prefix),
            p = prefix
        )
    }

    /// The tenant-reach half of [`Self::member_visibility_where`]: which rows
    /// live in a scope this viewer participates in at all, independent of each
    /// row's `visibility`.
    ///
    /// Split out so a matrix grant can widen visibility while keeping tenancy
    /// intact — see [`Self::apply_grants`] for why that separation is
    /// load-bearing.
    pub(crate) fn member_tenant_reach_where(prefix: &str) -> String {
        format!(
            "({p}scope = 'org' OR ({p}scope = 'team' AND {p}team_id IN \
               (SELECT tenant_id FROM one_user_org WHERE user_id = ?)))",
            p = prefix
        )
    }

    /// True when the viewer sees every resource unfiltered: an org/system admin,
    /// or a standalone/personal-edition owner (no `one_user_org` row →
    /// `user_org_role` is `None`, the machine owner). Members are filtered.
    pub(crate) async fn viewer_is_privileged(&self, viewer_user_id: &str) -> Result<bool, DevopsError> {
        Ok(match self.user_org_role(viewer_user_id).await? {
            None => true,
            Some(role) => matches!(
                role.as_str(),
                "org_admin" | "system_admin" | "admin" | "resource_admin" | "auditor"
            ),
        })
    }

    /// Validate a registry write's scope/visibility. When scope is `team` the
    /// `team_id` must be a real project group (`one_tenants`, one-org's table,
    /// read via the shared pool — same cross-crate precedent as
    /// `user_org_role`). Returns the normalized team_id (forced `None` for org
    /// scope so an org resource never carries a stray team binding).
    pub(crate) async fn validate_resource_scope<'a>(
        &self,
        created_by: &str,
        scope: &str,
        team_id: Option<&'a str>,
        visibility: &str,
    ) -> Result<Option<&'a str>, DevopsError> {
        use dream_core_common::license::Feature;

        if !matches!(scope, "org" | "team") {
            return Err(DevopsError::BadRequest("scope must be 'org' or 'team'".into()));
        }
        if !matches!(visibility, "all" | "admin") {
            return Err(DevopsError::BadRequest("visibility must be 'all' or 'admin'".into()));
        }
        // P0-3 license gate: team-scoped distribution and admin-only visibility
        // are paid-tier features. Personal / no-enterprise authors pass (the
        // gate resolves to allowed). Enforced only for licensed companies.
        if visibility == "admin"
            && !self
                .enterprise_feature_allowed(created_by, Feature::AdminOnlyVisibility)
                .await?
        {
            return Err(DevopsError::Forbidden(
                "admin-only visibility requires an upgraded plan".into(),
            ));
        }
        if scope == "org" {
            return Ok(None);
        }
        if !self
            .enterprise_feature_allowed(created_by, Feature::TeamResourceScope)
            .await?
        {
            return Err(DevopsError::Forbidden(
                "team-scoped distribution requires an upgraded plan".into(),
            ));
        }
        let tid = team_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| DevopsError::BadRequest("team scope requires a project group".into()))?;
        let exists: bool = self
            .db
            .fetch_one_scalar("SELECT COUNT(*) > 0 FROM one_tenants WHERE id = ?", &db_params![tid])
            .await?;
        if !exists {
            return Err(DevopsError::BadRequest(format!("project group '{tid}' not found")));
        }
        Ok(Some(tid))
    }

    /// Whether the author's company plan includes `feature`. Resolves the
    /// author's SSO company (`one_enterprise_members`) → tier
    /// (`one_enterprise_license`) → the `dream-common` matrix. No enterprise,
    /// or billing not installed → allowed (the personal-edition red line).
    async fn enterprise_feature_allowed(
        &self,
        user_id: &str,
        feature: dream_core_common::license::Feature,
    ) -> Result<bool, DevopsError> {
        dream_core_db::licensed_state::user_feature_allowed(&self.db, user_id, feature)
            .await
            .map_err(|e| DevopsError::Internal(e.to_string()))
    }

    // -- skill registry ---------------------------------------------------

    pub async fn list_skills(&self, viewer_user_id: &str) -> Result<Vec<SkillRegistryDto>, DevopsError> {
        self.list_skills_inner(viewer_user_id, false).await
    }

    /// Consumption ACL, even when the employee was created by an administrator.
    pub async fn runtime_skills(&self, viewer_user_id: &str) -> Result<Vec<SkillRegistryDto>, DevopsError> {
        if self.grants.get().is_some() && self.user_org_role(viewer_user_id).await?.is_none() {
            return Err(DevopsError::Forbidden(
                "Execution requires active enterprise membership".into(),
            ));
        }
        let mut rows = self.list_skills_inner(viewer_user_id, true).await?;
        rows.retain(|row| row.enabled && row.published);
        Ok(rows)
    }

    async fn list_skills_inner(
        &self,
        viewer_user_id: &str,
        runtime: bool,
    ) -> Result<Vec<SkillRegistryDto>, DevopsError> {
        const COLS: &str = "id, name, description, content, enabled, auto_active, scope, team_id, visibility, \
                            origin, category_id, published, created_by, created_at, updated_at";
        let privileged = self.viewer_is_privileged(viewer_user_id).await?;
        if privileged && !runtime {
            let sql = format!("SELECT {COLS} FROM one_skill_registry ORDER BY updated_at DESC");
            return Ok(self.db.fetch_all_as::<SkillRegistryDto>(&sql, &[]).await?);
        }
        // A matrix grant can only widen this predicate, never narrow it, so a
        // deployment with no matrix configured runs the identical query it ran
        // before the matrix existed.
        let grants = self
            .extra_grants(viewer_user_id, crate::grants::resource_type::SKILL)
            .await;
        let (predicate, grant_ids) =
            Self::apply_grants(&Self::member_visibility_where(""), &grants, "", viewer_user_id);
        // P1-1 round 1: ANDed on, never part of the widen-able predicate — a
        // matrix grant widens tenant reach/visibility, it must not also
        // resurrect an unpublished draft.
        let sql = format!(
            "SELECT {COLS} FROM one_skill_registry WHERE ({predicate}) AND published = 1 ORDER BY updated_at DESC"
        );
        // `apply_grants` owns every bind in its predicate — including the
        // viewer id — because the restrictive branches drop `base` and with it
        // the placeholder a caller-side pre-bind would have been feeding.
        let mut params: Vec<dream_core_db::DbValue> = Vec::with_capacity(grant_ids.len());
        for value in &grant_ids {
            params.push(value.as_str().into());
        }
        let mut rows = self.db.fetch_all_as::<SkillRegistryDto>(&sql, &params).await?;
        // P1-5 consumption side: this branch is the member's team-sync fetch,
        // whose result is materialised as SKILL.md on their disk. Expand
        // `{{config.<set>.<key>}}` here so the on-disk skill carries real
        // values. The privileged branch above is left untouched — an admin
        // audits references against the literal token and a decrypted
        // sensitive value must never cross a list endpoint.
        if self.config_resolver.get().is_some() {
            for row in &mut rows {
                if row.content.contains("{{config.") {
                    row.content = self.resolve_config(viewer_user_id, &row.content).await;
                }
            }
        }
        Ok(rows)
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn upsert_skill(
        &self,
        id: Option<&str>,
        name: &str,
        description: &str,
        content: &str,
        enabled: bool,
        auto_active: bool,
        scope: &str,
        team_id: Option<&str>,
        visibility: &str,
        category_id: Option<&str>,
        created_by: &str,
    ) -> Result<SkillRegistryDto, DevopsError> {
        let name = name.trim();
        if name.is_empty() {
            return Err(DevopsError::BadRequest("name is required".into()));
        }
        let team_id = self
            .validate_resource_scope(created_by, scope, team_id, visibility)
            .await?;
        // The INCOMING team_id, checked on every write (create and update
        // alike): without this, an actor who legitimately owns some resource
        // could re-scope it INTO a team they don't administer in the same
        // call the current-row check below guards against re-scoping OUT of
        // one they don't own.
        if !self.actor_can_touch_team(created_by, team_id).await? {
            return Err(DevopsError::Forbidden(
                "cannot assign this skill to a different project group".into(),
            ));
        }
        // D7: names must be unique. A duplicate team skill name would
        // materialize two SKILL.md dirs on every member and shadow each other
        // (and can mask a built-in skill) — last-write-wins is unsafe for a
        // distributed capability.
        let name_taken: bool = self
            .db
            .fetch_one_scalar(
                "SELECT COUNT(*) > 0 FROM one_skill_registry WHERE name = ? AND id != ?",
                &db_params![name, id.unwrap_or("")],
            )
            .await?;
        if name_taken {
            return Err(DevopsError::BadRequest(format!(
                "a team skill named '{name}' already exists"
            )));
        }
        let now = now_ms();
        let id = match id {
            Some(existing) => {
                // The row's CURRENT scope/team_id, not the incoming one: an
                // actor editing must already own what the row belongs to today,
                // otherwise they could both overwrite another team's resource
                // and re-scope it away from that team in the same call.
                let current_team_id: Option<String> = self
                    .db
                    .fetch_optional_scalar(
                        "SELECT team_id FROM one_skill_registry WHERE id = ?",
                        &db_params![existing],
                    )
                    .await?
                    .ok_or_else(|| DevopsError::NotFound(format!("skill {existing}")))?;
                if !self
                    .actor_can_touch_team(created_by, current_team_id.as_deref())
                    .await?
                {
                    return Err(DevopsError::Forbidden(
                        "this skill belongs to a different project group".into(),
                    ));
                }
                let updated = self.db.execute(
                    "UPDATE one_skill_registry SET name = ?, description = ?, content = ?, enabled = ?, auto_active = ?, \
                     scope = ?, team_id = ?, visibility = ?, category_id = ?, updated_at = ? WHERE id = ?",
                &db_params![name, description, content, enabled, auto_active, scope, team_id, visibility, category_id, now, existing])
                .await?;
                if updated == 0 {
                    return Err(DevopsError::NotFound(format!("skill {existing}")));
                }
                existing.to_owned()
            }
            None => {
                let id = new_id("oskill");
                self.db.execute(
                    "INSERT INTO one_skill_registry \
                        (id, name, description, content, enabled, auto_active, scope, team_id, visibility, category_id, created_by, created_at, updated_at) \
                     VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                &db_params![&id, name, description, content, enabled, auto_active, scope, team_id, visibility, category_id, created_by, now, now])
                .await?;
                id
            }
        };
        self.db
            .fetch_one_as::<SkillRegistryDto>(
                "SELECT id, name, description, content, enabled, auto_active, scope, team_id, visibility, \
             origin, category_id, published, created_by, created_at, updated_at \
             FROM one_skill_registry WHERE id = ?",
                &db_params![&id],
            )
            .await
            .map_err(Into::into)
    }

    /// Batch set `published` for a set of skill ids (P1-1 round 1). Loops
    /// the single-row update — see `EmployeeService::set_published_batch`'s
    /// identical doc comment for why (this codebase's established
    /// batch-operation idiom, `create_breakdown_children`).
    pub async fn set_skills_published(&self, ids: &[String], published: bool) -> Result<(), DevopsError> {
        let now = now_ms();
        for id in ids {
            self.db
                .execute(
                    "UPDATE one_skill_registry SET published = ?, updated_at = ? WHERE id = ?",
                    &db_params![published, now, id],
                )
                .await?;
        }
        Ok(())
    }

    pub async fn delete_skill(&self, actor_user_id: &str, id: &str) -> Result<(), DevopsError> {
        let team_id: Option<String> = self
            .db
            .fetch_optional_scalar("SELECT team_id FROM one_skill_registry WHERE id = ?", &db_params![id])
            .await?
            .ok_or_else(|| DevopsError::NotFound(format!("skill {id}")))?;
        if !self.actor_can_touch_team(actor_user_id, team_id.as_deref()).await? {
            return Err(DevopsError::Forbidden(
                "this skill belongs to a different project group".into(),
            ));
        }
        let deleted = self
            .db
            .execute("DELETE FROM one_skill_registry WHERE id = ?", &db_params![id])
            .await?;
        if deleted == 0 {
            return Err(DevopsError::NotFound(format!("skill {id}")));
        }
        Ok(())
    }

    // -- mcp registry -----------------------------------------------------

    pub async fn list_mcp_registry(&self, viewer_user_id: &str) -> Result<Vec<McpRegistryDto>, DevopsError> {
        self.list_mcp_registry_inner(viewer_user_id, false).await
    }

    /// Consumption ACL, even when the employee was created by an administrator.
    pub async fn runtime_mcp_registry(&self, viewer_user_id: &str) -> Result<Vec<McpRegistryDto>, DevopsError> {
        if self.grants.get().is_some() && self.user_org_role(viewer_user_id).await?.is_none() {
            return Err(DevopsError::Forbidden(
                "Execution requires active enterprise membership".into(),
            ));
        }
        let tenant: Option<String> = self.db.fetch_optional_scalar(
            "SELECT uo.tenant_id FROM one_user_org uo WHERE uo.user_id = ? ORDER BY (uo.tenant_id = (SELECT tenant_id FROM one_active_tenant WHERE user_id = uo.user_id)) DESC, uo.created_at DESC, uo.tenant_id ASC LIMIT 1",
            &db_params![viewer_user_id],
        ).await?;
        self.selected_mcp_registry(tenant.as_deref().unwrap_or("default"), viewer_user_id)
            .await
    }

    pub(crate) async fn list_mcp_registry_inner(
        &self,
        viewer_user_id: &str,
        runtime: bool,
    ) -> Result<Vec<McpRegistryDto>, DevopsError> {
        const COLS: &str = "id, name, `type`, endpoint, enabled, has_keys, secrets_json, content, scope, team_id, visibility, \
                            origin, category_id, published, created_by, created_at, updated_at";
        let privileged = self.viewer_is_privileged(viewer_user_id).await?;
        if privileged && !runtime {
            let sql = format!("SELECT {COLS} FROM one_mcp_registry ORDER BY updated_at DESC");
            return Ok(self.db.fetch_all_as::<McpRegistryDto>(&sql, &[]).await?);
        }
        // A matrix grant can only widen this predicate, never narrow it, so a
        // deployment with no matrix configured runs the identical query it ran
        // before the matrix existed.
        let mut grants = self
            .extra_grants(viewer_user_id, crate::grants::resource_type::MCP)
            .await;
        if self.grants.get().is_some() {
            grants.restrictive = true;
            grants.all = false;
        }
        let (predicate, grant_ids) =
            Self::apply_grants(&Self::member_visibility_where(""), &grants, "", viewer_user_id);
        // P1-1 round 1: see list_skills's identical comment on why this is
        // ANDed on outside the widen-able predicate.
        let sql = format!(
            "SELECT {COLS} FROM one_mcp_registry WHERE ({predicate}) AND published = 1 ORDER BY updated_at DESC"
        );
        // `apply_grants` owns every bind in its predicate — including the
        // viewer id — because the restrictive branches drop `base` and with it
        // the placeholder a caller-side pre-bind would have been feeding.
        let mut params: Vec<dream_core_db::DbValue> = Vec::with_capacity(grant_ids.len());
        for value in &grant_ids {
            params.push(value.as_str().into());
        }
        Ok(self.db.fetch_all_as::<McpRegistryDto>(&sql, &params).await?)
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn upsert_mcp_registry(
        &self,
        id: Option<&str>,
        name: &str,
        r#type: &str,
        endpoint: &str,
        enabled: bool,
        has_keys: bool,
        secrets_json: Option<&str>,
        scope: &str,
        team_id: Option<&str>,
        visibility: &str,
        category_id: Option<&str>,
        created_by: &str,
    ) -> Result<McpRegistryDto, DevopsError> {
        let name = name.trim();
        if name.is_empty() {
            return Err(DevopsError::BadRequest("name is required".into()));
        }
        let team_id = self
            .validate_resource_scope(created_by, scope, team_id, visibility)
            .await?;
        // See the identical comment in `upsert_skill` — guards both creating
        // into, and re-scoping into, a team the actor doesn't administer.
        if !self.actor_can_touch_team(created_by, team_id).await? {
            return Err(DevopsError::Forbidden(
                "cannot assign this MCP server to a different project group".into(),
            ));
        }
        if !matches!(r#type, "stdio" | "sse") {
            return Err(DevopsError::BadRequest(format!(
                "invalid type: {type} (allowed: stdio/sse)",
                r#type = r#type
            )));
        }
        // D7: MCP connector names must be unique — the member's local MCP
        // config keys on name (upsert-by-name), so duplicates would clobber.
        let name_taken: bool = self
            .db
            .fetch_one_scalar(
                "SELECT COUNT(*) > 0 FROM one_mcp_registry WHERE name = ? AND id != ?",
                &db_params![name, id.unwrap_or("")],
            )
            .await?;
        if name_taken {
            return Err(DevopsError::BadRequest(format!(
                "a team MCP named '{name}' already exists"
            )));
        }
        let now = now_ms();
        let id = match id {
            Some(existing) => {
                // Same reasoning as upsert_skill: check the row's CURRENT
                // team_id before applying whatever the request wants it to be.
                let current_team_id: Option<String> = self
                    .db
                    .fetch_optional_scalar(
                        "SELECT team_id FROM one_mcp_registry WHERE id = ?",
                        &db_params![existing],
                    )
                    .await?
                    .ok_or_else(|| DevopsError::NotFound(format!("mcp registry entry {existing}")))?;
                if !self
                    .actor_can_touch_team(created_by, current_team_id.as_deref())
                    .await?
                {
                    return Err(DevopsError::Forbidden(
                        "this MCP server belongs to a different project group".into(),
                    ));
                }
                let updated = self.db.execute(
                    "UPDATE one_mcp_registry SET name = ?, `type` = ?, endpoint = ?, enabled = ?, has_keys = ?, secrets_json = ?, \
                     scope = ?, team_id = ?, visibility = ?, category_id = ?, updated_at = ? WHERE id = ?",
                &db_params![name, r#type, endpoint, enabled, has_keys, secrets_json, scope, team_id, visibility, category_id, now, existing])
                .await?;
                if updated == 0 {
                    return Err(DevopsError::NotFound(format!("mcp registry entry {existing}")));
                }
                existing.to_owned()
            }
            None => {
                let id = new_id("omcp");
                self.db.execute(
                    "INSERT INTO one_mcp_registry \
                        (id, name, `type`, endpoint, enabled, has_keys, secrets_json, scope, team_id, visibility, category_id, created_by, created_at, updated_at) \
                     VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                &db_params![&id, name, r#type, endpoint, enabled, has_keys, secrets_json, scope, team_id, visibility, category_id, created_by, now, now])
                .await?;
                id
            }
        };
        self.db
            .fetch_one_as::<McpRegistryDto>(
                "SELECT id, name, `type`, endpoint, enabled, has_keys, secrets_json, content, scope, team_id, visibility, \
             origin, category_id, published, created_by, created_at, updated_at \
             FROM one_mcp_registry WHERE id = ?",
                &db_params![&id],
            )
            .await
            .map_err(Into::into)
    }

    /// Batch set `published` for a set of MCP entry ids (P1-1 round 1).
    /// Same loop-based batch idiom as `set_skills_published`.
    pub async fn set_mcp_published(&self, ids: &[String], published: bool) -> Result<(), DevopsError> {
        let now = now_ms();
        for id in ids {
            self.db
                .execute(
                    "UPDATE one_mcp_registry SET published = ?, updated_at = ? WHERE id = ?",
                    &db_params![published, now, id],
                )
                .await?;
        }
        Ok(())
    }

    pub async fn delete_mcp_registry(&self, actor_user_id: &str, id: &str) -> Result<(), DevopsError> {
        let team_id: Option<String> = self
            .db
            .fetch_optional_scalar("SELECT team_id FROM one_mcp_registry WHERE id = ?", &db_params![id])
            .await?
            .ok_or_else(|| DevopsError::NotFound(format!("mcp registry entry {id}")))?;
        if !self.actor_can_touch_team(actor_user_id, team_id.as_deref()).await? {
            return Err(DevopsError::Forbidden(
                "this MCP server belongs to a different project group".into(),
            ));
        }
        let deleted = self
            .db
            .execute("DELETE FROM one_mcp_registry WHERE id = ?", &db_params![id])
            .await?;
        if deleted == 0 {
            return Err(DevopsError::NotFound(format!("mcp registry entry {id}")));
        }
        Ok(())
    }

    // -- rag documents (metadata registry) ---------------------------------

    /// Literal title/body search over the same authorized documents as browsing.
    /// Drafts are searchable before embedding; extracted file chunks are included.
    pub async fn filter_rag_documents(
        &self,
        viewer_user_id: &str,
        query: &str,
    ) -> Result<Vec<RagDocumentDto>, DevopsError> {
        let mut documents = self.list_rag_documents(viewer_user_id).await?;
        let query = query.trim();
        if query.is_empty() || documents.is_empty() {
            return Ok(documents);
        }
        // `LIKE` folds ASCII case natively, exactly what `LOWER()` did (SQLite's LOWER is ASCII-only too), without
        // allocating a lowered copy of every document's text per keystroke. Wildcards in the query are escaped.
        let pattern = format!("%{}%", query.replace('!', "!!").replace('%', "!%").replace('_', "!_"));
        let matches: Vec<String> = self
            .db
            .fetch_all_scalar(
                "SELECT d.id FROM one_rag_documents d WHERE d.title LIKE ? ESCAPE '!' \
                 OR COALESCE(d.content, '') LIKE ? ESCAPE '!' \
                 OR (COALESCE(d.content, '') = '' AND EXISTS (SELECT 1 FROM one_rag_chunks c \
                     WHERE c.document_id = d.id AND c.content LIKE ? ESCAPE '!'))",
                &db_params![&pattern, &pattern, &pattern],
            )
            .await?;
        let matches: std::collections::HashSet<_> = matches.into_iter().collect();
        documents.retain(|document| matches.contains(&document.id));
        Ok(documents)
    }

    pub async fn list_rag_documents(&self, viewer_user_id: &str) -> Result<Vec<RagDocumentDto>, DevopsError> {
        const COLS: &str = "id, title, file_path, file_size, mime_type, status, last_error, chunk_count, \
                            scope, team_id, visibility, created_by, created_at, library_id, source_key, source_state, CASE WHEN updated_at = 0 THEN created_at ELSE updated_at END AS updated_at";
        let privileged = self.viewer_is_privileged(viewer_user_id).await?;
        // Personal documents belong to the member who made them: nobody else
        // sees them, administrators included.
        if privileged {
            let sql = format!(
                "SELECT {COLS} FROM one_rag_documents                  WHERE scope <> 'personal' OR created_by = ? ORDER BY created_at DESC"
            );
            return Ok(self
                .db
                .fetch_all_as::<RagDocumentDto>(&sql, &db_params![viewer_user_id])
                .await?);
        }
        // A matrix grant can only widen this predicate, never narrow it, so a
        // deployment with no matrix configured runs the identical query it ran
        // before the matrix existed.
        let grants = self
            .extra_grants(viewer_user_id, crate::grants::resource_type::KNOWLEDGE)
            .await;
        let (predicate, grant_ids) =
            Self::apply_grants(&Self::member_visibility_where(""), &grants, "", viewer_user_id);
        let sql = format!("SELECT {COLS} FROM one_rag_documents WHERE {predicate} ORDER BY created_at DESC");
        // `apply_grants` owns every bind in its predicate — including the
        // viewer id — because the restrictive branches drop `base` and with it
        // the placeholder a caller-side pre-bind would have been feeding.
        let mut params: Vec<dream_core_db::DbValue> = Vec::with_capacity(grant_ids.len());
        for value in &grant_ids {
            params.push(value.as_str().into());
        }
        let mut docs = self.db.fetch_all_as::<RagDocumentDto>(&sql, &params).await?;
        // The shared member predicate only reaches org/team scopes; the
        // member's own personal documents are read separately so that
        // predicate (shared with skills and MCP) stays untouched.
        let own_sql = format!(
            "SELECT {COLS} FROM one_rag_documents WHERE scope = 'personal' AND created_by = ? ORDER BY created_at DESC"
        );
        docs.extend(
            self.db
                .fetch_all_as::<RagDocumentDto>(&own_sql, &db_params![viewer_user_id])
                .await?,
        );
        docs.sort_by_key(|doc| std::cmp::Reverse(doc.created_at));
        Ok(docs)
    }

    /// Whether `viewer_user_id` may read document `id` — the same policy as [`Self::list_rag_documents`], evaluated
    /// for one row. Opening, reading or downloading one document used to list the viewer's whole library first.
    pub async fn rag_document_visible(&self, viewer_user_id: &str, id: &str) -> Result<bool, DevopsError> {
        if self.viewer_is_privileged(viewer_user_id).await? {
            return Ok(self
                .db
                .fetch_optional_scalar::<i64>(
                    "SELECT 1 FROM one_rag_documents WHERE id = ? AND (scope <> 'personal' OR created_by = ?)",
                    &db_params![id, viewer_user_id],
                )
                .await?
                .is_some());
        }
        let own: Option<i64> = self
            .db
            .fetch_optional_scalar(
                "SELECT 1 FROM one_rag_documents WHERE id = ? AND scope = 'personal' AND created_by = ?",
                &db_params![id, viewer_user_id],
            )
            .await?;
        if own.is_some() {
            return Ok(true);
        }
        let grants = self
            .extra_grants(viewer_user_id, crate::grants::resource_type::KNOWLEDGE)
            .await;
        let (predicate, grant_ids) =
            Self::apply_grants(&Self::member_visibility_where(""), &grants, "", viewer_user_id);
        let mut params: Vec<dream_core_db::DbValue> = Vec::with_capacity(grant_ids.len() + 1);
        params.push(id.into());
        for value in &grant_ids {
            params.push(value.as_str().into());
        }
        Ok(self
            .db
            .fetch_optional_scalar::<i64>(
                &format!("SELECT 1 FROM one_rag_documents WHERE id = ? AND ({predicate})"),
                &params,
            )
            .await?
            .is_some())
    }

    /// One document's metadata row, without any visibility check (callers check first).
    pub async fn rag_document(&self, id: &str) -> Result<Option<RagDocumentDto>, DevopsError> {
        Ok(self
            .db
            .fetch_optional_as::<RagDocumentDto>(
                "SELECT id, title, file_path, file_size, mime_type, status, last_error, chunk_count, \
                    scope, team_id, visibility, created_by, created_at, library_id \
                 FROM one_rag_documents WHERE id = ?",
                &db_params![id],
            )
            .await?)
    }

    /// Whether `user_id` may write company-wide registry content (skills, MCP,
    /// knowledge distributed to members). Auditors read everything but write
    /// nothing, so they are not included.
    pub(crate) async fn is_registry_admin(&self, user_id: &str) -> Result<bool, DevopsError> {
        Ok(match self.user_org_role(user_id).await? {
            None => true,
            Some(role) => matches!(role.as_str(), "org_admin" | "system_admin" | "admin" | "resource_admin"),
        })
    }

    /// May `actor_user_id` change (edit, process, delete) this document?
    ///
    /// A member manages the documents they made themselves (`scope = 'personal'`)
    /// and nothing else; what an administrator distributed is theirs to change.
    /// Nobody — an administrator included — touches another member's private
    /// document.
    pub async fn assert_rag_writable(&self, actor_user_id: &str, id: &str) -> Result<(), DevopsError> {
        let row: Option<(String, String)> = self
            .db
            .fetch_optional_as(
                "SELECT scope, created_by FROM one_rag_documents WHERE id = ?",
                &db_params![id],
            )
            .await?;
        let (scope, owner) = row.ok_or_else(|| DevopsError::NotFound(format!("rag document {id}")))?;
        if scope == "personal" {
            return if owner == actor_user_id {
                Ok(())
            } else {
                Err(DevopsError::Forbidden(
                    "this is another member's private document".into(),
                ))
            };
        }
        if self.is_registry_admin(actor_user_id).await? {
            Ok(())
        } else {
            Err(DevopsError::Forbidden(
                "documents distributed by the administrator can only be changed by an administrator".into(),
            ))
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn register_rag_document(
        &self,
        title: &str,
        file_path: Option<&str>,
        file_size: Option<i64>,
        mime_type: Option<&str>,
        scope: &str,
        team_id: Option<&str>,
        visibility: &str,
        created_by: &str,
        library_id: Option<&str>,
    ) -> Result<RagDocumentDto, DevopsError> {
        let title = title.trim();
        if title.is_empty() {
            return Err(DevopsError::BadRequest("title is required".into()));
        }
        // A personal document is private to its author: no project group, no
        // distribution, so none of the company-resource checks apply to it.
        let (scope, team_id, visibility) = if scope == "personal" {
            ("personal", None, "all")
        } else {
            let team_id = self
                .validate_resource_scope(created_by, scope, team_id, visibility)
                .await?;
            // See the identical comment in `upsert_skill`. This function has no
            // update-existing mode, so this is the only guard registration needs.
            if !self.actor_can_touch_team(created_by, team_id).await? {
                return Err(DevopsError::Forbidden(
                    "cannot register this document to a different project group".into(),
                ));
            }
            (scope, team_id, visibility)
        };
        let id = new_id("orag");
        let now = now_ms();
        let library_id = library_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("oraglib_default");
        self.assert_rag_library_target(created_by, library_id, scope).await?;
        self.db.execute(
            "INSERT INTO one_rag_documents \
                (id, title, file_path, file_size, mime_type, status, last_error, chunk_count, scope, team_id, visibility, created_by, created_at, library_id) \
             VALUES (?, ?, ?, ?, ?, 'pending', NULL, 0, ?, ?, ?, ?, ?, ?)",
        &db_params![&id, title, file_path, file_size, mime_type, scope, team_id, visibility, created_by, now, library_id])
        .await?;
        self.db
            .fetch_one_as::<RagDocumentDto>(
                "SELECT id, title, file_path, file_size, mime_type, status, last_error, chunk_count, \
                    scope, team_id, visibility, created_by, created_at, library_id \
             FROM one_rag_documents WHERE id = ?",
                &db_params![&id],
            )
            .await
            .map_err(Into::into)
    }

    pub async fn delete_rag_document(&self, actor_user_id: &str, id: &str) -> Result<(), DevopsError> {
        let team_id: Option<String> = self
            .db
            .fetch_optional_scalar("SELECT team_id FROM one_rag_documents WHERE id = ?", &db_params![id])
            .await?
            .ok_or_else(|| DevopsError::NotFound(format!("rag document {id}")))?;
        if !self.actor_can_touch_team(actor_user_id, team_id.as_deref()).await? {
            return Err(DevopsError::Forbidden(
                "this document belongs to a different project group".into(),
            ));
        }
        // Drop the lexical rows FIRST: they are located through
        // `one_rag_chunks`, so once the chunks are gone there is no way left to
        // find them and the document's full text would sit in the FTS index
        // forever. Retrieval would not surface it (the join filters orphans),
        // but "deleted" has to mean the text is actually gone from disk.
        crate::retrieval::delete_document(&self.db, id).await?;

        let mut tx = self.db.begin().await?;
        let deleted = tx
            .execute("DELETE FROM one_rag_documents WHERE id = ?", &db_params![id])
            .await?;
        if deleted == 0 {
            return Err(DevopsError::NotFound(format!("rag document {id}")));
        }
        tx.execute("DELETE FROM one_rag_chunks WHERE document_id = ?", &db_params![id])
            .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn set_mcp_content(&self, id: &str, content: &str) -> Result<(), DevopsError> {
        let pack = crate::resource_pack::split_pack(content);
        let joined = crate::resource_pack::join_pack(&pack.skill_md, &pack.files)?;
        let updated = self
            .db
            .execute(
                "UPDATE one_mcp_registry SET content = ?, updated_at = ? WHERE id = ?",
                &db_params![joined, now_ms(), id],
            )
            .await?;
        if updated == 0 {
            return Err(DevopsError::NotFound(format!("mcp registry entry {id}")));
        }
        Ok(())
    }

    pub async fn copy_skill(&self, id: &str, created_by: &str) -> Result<SkillRegistryDto, DevopsError> {
        let src = self
            .db
            .fetch_one_as::<SkillRegistryDto>(
                "SELECT id, name, description, content, enabled, auto_active, scope, team_id, visibility, \
             origin, category_id, published, created_by, created_at, updated_at \
             FROM one_skill_registry WHERE id = ?",
                &db_params![id],
            )
            .await
            .map_err(|_| DevopsError::NotFound(format!("skill {id}")))?;
        let mut name = format!("{}-copy", src.name);
        let mut n = 2u32;
        loop {
            let taken: bool = self
                .db
                .fetch_one_scalar(
                    "SELECT COUNT(*) > 0 FROM one_skill_registry WHERE name = ?",
                    &db_params![&name],
                )
                .await?;
            if !taken {
                break;
            }
            name = format!("{}-copy{n}", src.name);
            n += 1;
        }
        self.upsert_skill(
            None,
            &name,
            &src.description,
            &src.content,
            src.enabled,
            src.auto_active,
            &src.scope,
            src.team_id.as_deref(),
            &src.visibility,
            src.category_id.as_deref(),
            created_by,
        )
        .await
    }

    pub async fn get_scan_policy(&self) -> Result<crate::models::ScanPolicyDto, DevopsError> {
        Ok(self
            .db
            .fetch_one_as::<crate::models::ScanPolicyDto>(
                "SELECT id, block_on_warning, extra_needles, updated_at FROM one_scan_policy WHERE id = 'default'",
                &[],
            )
            .await?)
    }

    pub async fn set_scan_policy(
        &self,
        block_on_warning: bool,
        extra_needles: &str,
    ) -> Result<crate::models::ScanPolicyDto, DevopsError> {
        let extra = if extra_needles.trim().is_empty() {
            "[]"
        } else {
            extra_needles
        };
        serde_json::from_str::<Vec<String>>(extra)
            .map_err(|_| DevopsError::BadRequest("extraNeedles must be a JSON array of strings".into()))?;
        self.db
            .execute(
                "UPDATE one_scan_policy SET block_on_warning = ?, extra_needles = ?, updated_at = ? WHERE id = 'default'",
                &db_params![block_on_warning, extra, now_ms()],
            )
            .await?;
        self.get_scan_policy().await
    }

    // -- milestones -------------------------------------------------------

    pub async fn list_milestones(&self, tenant_id: &str) -> Result<Vec<MilestoneDto>, DevopsError> {
        Ok(self
            .db
            .fetch_all_as::<MilestoneDto>(
                "SELECT id, title, description, status, due_at, creator_id, creator_name, created_at, updated_at \
             FROM one_milestones WHERE tenant_id = ? ORDER BY \
                CASE status WHEN 'active' THEN 0 WHEN 'completed' THEN 1 ELSE 2 END, updated_at DESC",
                &db_params![tenant_id],
            )
            .await?)
    }

    pub async fn create_milestone(
        &self,
        tenant_id: &str,
        creator_id: &str,
        creator_name: Option<&str>,
        title: &str,
        description: Option<&str>,
        due_at: Option<i64>,
    ) -> Result<MilestoneDto, DevopsError> {
        let title = title.trim();
        if title.is_empty() {
            return Err(DevopsError::BadRequest("title is required".into()));
        }
        let id = new_id("mile");
        let now = now_ms();
        self.db
            .execute(
                "INSERT INTO one_milestones \
                (id, title, description, status, due_at, creator_id, creator_name, tenant_id, created_at, updated_at) \
             VALUES (?, ?, ?, 'active', ?, ?, ?, ?, ?, ?)",
                &db_params![
                    &id,
                    title,
                    description,
                    due_at,
                    creator_id,
                    creator_name,
                    tenant_id,
                    now,
                    now
                ],
            )
            .await?;
        self.fetch_milestone(tenant_id, &id).await
    }

    pub async fn update_milestone(
        &self,
        tenant_id: &str,
        id: &str,
        title: Option<&str>,
        description: Option<Option<&str>>,
        status: Option<&str>,
        due_at: Option<Option<i64>>,
    ) -> Result<MilestoneDto, DevopsError> {
        if let Some(status) = status {
            validate_one_of(status, MILESTONE_STATUSES, "milestone status")?;
        }
        let now = now_ms();
        // CASE WHEN ? guards mirror update_requirement: absent field = keep,
        // present = overwrite (Option<Option<_>> distinguishes null-clear).
        let res = self
            .db
            .execute(
                "UPDATE one_milestones SET \
                title = CASE WHEN ? THEN ? ELSE title END, \
                description = CASE WHEN ? THEN ? ELSE description END, \
                status = CASE WHEN ? THEN ? ELSE status END, \
                due_at = CASE WHEN ? THEN ? ELSE due_at END, \
                updated_at = ? \
             WHERE id = ? AND tenant_id = ?",
                &db_params![
                    title.is_some(),
                    title,
                    description.is_some(),
                    description.flatten(),
                    status.is_some(),
                    status,
                    due_at.is_some(),
                    due_at.flatten(),
                    now,
                    id,
                    tenant_id
                ],
            )
            .await?;
        if res == 0 {
            return Err(DevopsError::NotFound(format!("milestone {id}")));
        }
        self.fetch_milestone(tenant_id, id).await
    }

    pub async fn delete_milestone(&self, tenant_id: &str, id: &str) -> Result<(), DevopsError> {
        let mut tx = self.db.begin().await?;
        let deleted = tx
            .execute(
                "DELETE FROM one_milestones WHERE id = ? AND tenant_id = ?",
                &db_params![id, tenant_id],
            )
            .await?;
        if deleted == 0 {
            return Err(DevopsError::NotFound(format!("milestone {id}")));
        }
        // Clear the soft link on requirements that pointed here.
        tx.execute(
            "UPDATE one_requirements SET milestone_id = NULL WHERE milestone_id = ?",
            &db_params![id],
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    async fn fetch_milestone(&self, tenant_id: &str, id: &str) -> Result<MilestoneDto, DevopsError> {
        self.db
            .fetch_optional_as::<MilestoneDto>(
                "SELECT id, title, description, status, due_at, creator_id, creator_name, created_at, updated_at \
             FROM one_milestones WHERE id = ? AND tenant_id = ?",
                &db_params![id, tenant_id],
            )
            .await?
            .ok_or_else(|| DevopsError::NotFound(format!("milestone {id}")))
    }

    // -- RAG pipeline (A2) ------------------------------------------------

    pub async fn get_rag_config(&self) -> Result<RagConfigDto, DevopsError> {
        let row: Option<(String, String, String, Option<i64>, i64)> = self
            .db
            .fetch_optional_as::<(String, String, String, Option<i64>, i64)>(
                "SELECT base_url, api_key, model, dimensions, updated_at FROM one_rag_config WHERE id = 'default'",
                &[],
            )
            .await?;
        if let Some((base_url, api_key, model, dimensions, updated_at)) = &row
            && !base_url.trim().is_empty()
            && !model.trim().is_empty()
        {
            if let Some(channel_id) = base_url.strip_prefix("channel://") {
                let cfg = self.channel_embedding_config(channel_id, model).await.ok();
                return Ok(RagConfigDto {
                    channel_id: Some(channel_id.to_owned()),
                    base_url: cfg.as_ref().map(|c| c.base_url.clone()).unwrap_or_default(),
                    model: model.clone(),
                    has_key: cfg.as_ref().is_some_and(|c| !c.api_key.is_empty()),
                    dimensions: *dimensions,
                    updated_at: *updated_at,
                });
            }
            return Ok(RagConfigDto {
                channel_id: None,
                base_url: base_url.clone(),
                model: model.clone(),
                has_key: !api_key.trim().is_empty(),
                dimensions: *dimensions,
                updated_at: *updated_at,
            });
        }
        // No admin-configured row → surface the bundled default (P3-2) so the
        // config UI shows the deployment's embedding endpoint instead of a
        // blank form. `updated_at: 0` marks it as never set by an admin.
        let (env_base, env_model, env_key) = crate::embedding::env_embedding_config();
        Ok(
            match crate::embedding::resolve_embedding_config(None, env_base, env_model, env_key) {
                Some(cfg) => RagConfigDto {
                    channel_id: None,
                    base_url: cfg.base_url,
                    model: cfg.model,
                    has_key: !cfg.api_key.trim().is_empty(),
                    dimensions: None,
                    updated_at: 0,
                },
                None => RagConfigDto {
                    channel_id: None,
                    base_url: String::new(),
                    model: String::new(),
                    has_key: false,
                    dimensions: None,
                    updated_at: 0,
                },
            },
        )
    }

    /// Upsert the embedding config. `api_key = None` keeps the stored key
    /// (so the UI can save base_url/model without re-entering the secret).
    pub async fn set_rag_config(
        &self,
        base_url: &str,
        model: &str,
        api_key: Option<&str>,
    ) -> Result<RagConfigDto, DevopsError> {
        let now = now_ms();
        // Preserve the existing key when the caller omits it.
        let key = match api_key {
            Some(k) => k.to_owned(),
            None => self
                .db
                .fetch_optional_scalar::<String>("SELECT api_key FROM one_rag_config WHERE id = 'default'", &[])
                .await?
                .unwrap_or_default(),
        };
        self.upsert(
            "INSERT INTO one_rag_config (id, base_url, api_key, model, updated_at) \
             VALUES ('default', ?, ?, ?, ?) \
             ON CONFLICT(id) DO UPDATE SET base_url = excluded.base_url, api_key = excluded.api_key, \
                model = excluded.model, updated_at = excluded.updated_at",
            "INSERT INTO one_rag_config (id, base_url, api_key, model, updated_at) \
             VALUES ('default', ?, ?, ?, ?) AS new \
             ON DUPLICATE KEY UPDATE base_url = new.base_url, api_key = new.api_key, \
                model = new.model, updated_at = new.updated_at",
            &db_params![base_url.trim(), &key, model.trim(), now],
        )
        .await?;
        self.get_rag_config().await
    }

    pub async fn quick_configure_rag(
        &self,
        channel_id: Option<&str>,
        model: &str,
    ) -> Result<RagConfigDto, DevopsError> {
        let cfg = if let Some(id) = channel_id {
            self.channel_embedding_config(id, model).await?
        } else {
            let (base, model, key) = crate::embedding::env_embedding_config();
            crate::embedding::resolve_embedding_config(None, base, model, key)
                .ok_or_else(|| DevopsError::BadRequest("Deployment embedding default is incomplete".into()))?
        };
        let vectors = crate::embedding::embed(&cfg, &["configuration check".to_owned()]).await?;
        let dims = vectors
            .first()
            .map(|v| v.len() as i64)
            .filter(|d| *d > 0)
            .ok_or_else(|| DevopsError::BadRequest("Embedding endpoint returned no vector".into()))?;
        let chunk_count: i64 = self
            .db
            .fetch_optional_scalar("SELECT COUNT(*) FROM one_rag_chunks", &[])
            .await?
            .unwrap_or(0);
        if chunk_count > 0 && self.get_rag_config().await?.model != cfg.model {
            return Err(DevopsError::BadRequest(
                "已有文档索引正在使用其他向量模型。快速配置会保留现有配置，请先安排索引迁移再更换模型。".into(),
            ));
        }
        let existing: Option<i64> = self
            .db
            .fetch_optional_scalar(
                "SELECT dimensions FROM one_rag_config WHERE id = 'default' AND dimensions IS NOT NULL",
                &[],
            )
            .await?;
        let existing = match existing {
            Some(dims) => Some(dims),
            None => self
                .db
                .fetch_optional_scalar::<i64>("SELECT LENGTH(embedding) FROM one_rag_chunks LIMIT 1", &[])
                .await?
                .map(|bytes| bytes / 4),
        };
        if existing.is_some_and(|d| d != dims) {
            return Err(DevopsError::BadRequest(
                "Embedding dimensions differ from existing indexes; keep the current model until indexes are rebuilt"
                    .into(),
            ));
        }
        let base = channel_id.map(|id| format!("channel://{id}")).unwrap_or(cfg.base_url);
        let key = if channel_id.is_some() { "" } else { cfg.api_key.as_str() };
        let mut dto = self.set_rag_config(&base, &cfg.model, Some(key)).await?;
        self.db
            .execute(
                "UPDATE one_rag_config SET dimensions = ? WHERE id = 'default'",
                &db_params![dims],
            )
            .await?;
        dto.dimensions = Some(dims);
        Ok(dto)
    }

    async fn load_embedding_config(&self) -> Result<EmbeddingConfig, DevopsError> {
        let row: Option<(String, String, String)> = self
            .db
            .fetch_optional_as::<(String, String, String)>(
                "SELECT base_url, api_key, model FROM one_rag_config WHERE id = 'default'",
                &[],
            )
            .await?;
        if let Some((base_url, _, model)) = &row
            && let Some(channel_id) = base_url.strip_prefix("channel://")
        {
            return self.channel_embedding_config(channel_id, model).await;
        }
        let (env_base, env_model, env_key) = crate::embedding::env_embedding_config();
        crate::embedding::resolve_embedding_config(row, env_base, env_model, env_key)
            .ok_or_else(|| DevopsError::BadRequest("RAG embedding endpoint not configured".into()))
    }

    /// Whether any document has indexed chunks, i.e. whether a search could ever need the embedding model.
    async fn has_indexed_chunks(&self) -> bool {
        self.db
            .fetch_optional_scalar::<i64>("SELECT 1 FROM one_rag_chunks LIMIT 1", &[])
            .await
            .ok()
            .flatten()
            .is_some()
    }

    /// One tiny embedding call so the model/endpoint is loaded before a user's first search needs it.
    async fn warm_embedding(&self, reason: &str) {
        let Ok(config) = self.load_embedding_config().await else {
            return;
        };
        // Never start the bundled model's network download from a background warm-up.
        if config.base_url == "local://embedding" && !crate::embedding::local_model_ready() {
            return;
        }
        let started = std::time::Instant::now();
        match crate::embedding::embed(&config, &[String::from("warm up")]).await {
            Ok(_) => tracing::info!(
                reason,
                elapsed_ms = started.elapsed().as_millis() as u64,
                "knowledge embedding warmed"
            ),
            Err(error) => tracing::warn!(reason, %error, "knowledge embedding warm-up failed"),
        }
    }

    /// Keep the embedding model warm: once shortly after startup (only if there is anything to search), then
    /// every few minutes while knowledge search is being used. The first search after an idle period used to wait
    /// on a cold endpoint (observed: a 17.5 s first embedding call), time out, and answer from keywords only.
    pub fn spawn_embedding_warmup(self: &std::sync::Arc<Self>) {
        let service = self.clone();
        tokio::spawn(async move {
            // The first window load matters more than a warm model.
            tokio::time::sleep(EMBEDDING_WARMUP_DELAY).await;
            if service.has_indexed_chunks().await {
                if let Err(error) = service.vectors.refresh(&service.db).await {
                    tracing::warn!(%error, "knowledge vector index preload failed");
                }
                service.warm_embedding("startup").await;
            }
            let mut ticker = tokio::time::interval(EMBEDDING_KEEPALIVE_INTERVAL);
            ticker.tick().await; // the first tick completes immediately
            loop {
                ticker.tick().await;
                if crate::query_embedding::queried_within(EMBEDDING_KEEPALIVE_ACTIVITY_WINDOW) {
                    service.warm_embedding("keepalive").await;
                }
            }
        });
    }

    pub async fn check_rag_health(&self) -> Result<RagHealthDto, DevopsError> {
        let config = self.load_embedding_config().await?;
        let configured_dimensions: Option<i64> = self
            .db
            .fetch_optional_scalar(
                "SELECT dimensions FROM one_rag_config WHERE id = 'default' AND dimensions IS NOT NULL",
                &[],
            )
            .await?;
        let started = now_ms();
        match crate::embedding::embed(&config, &[String::from("health check")]).await {
            Ok(vectors) => {
                let dimensions = vectors.first().map(|v| v.len() as i64);
                Ok(RagHealthDto {
                    ok: configured_dimensions.is_none() || configured_dimensions == dimensions,
                    dimensions,
                    configured_dimensions,
                    model: config.model,
                    latency_ms: now_ms() - started,
                    error: None,
                })
            }
            Err(error) => Ok(RagHealthDto {
                ok: false,
                dimensions: None,
                configured_dimensions,
                model: config.model,
                latency_ms: now_ms() - started,
                error: Some(error.to_string()),
            }),
        }
    }

    pub async fn rebuild_rag_documents(&self, actor_user_id: &str) -> Result<RagRebuildDto, DevopsError> {
        let ids: Vec<String> = self
            .db
            // `one_rag_documents` has no `updated_at` column (see 001_init.sql);
            // ordering by it made every rebuild fail with "no such column".
            .fetch_all_scalar("SELECT id FROM one_rag_documents ORDER BY created_at ASC", &[])
            .await?;
        let total = ids.len() as i64;
        let mut processed = 0;
        let mut failures = Vec::new();
        for id in ids {
            match self.process_rag_document(actor_user_id, &id).await {
                Ok(_) => processed += 1,
                Err(error) => failures.push(format!("{id}: {error}")),
            }
        }
        Ok(RagRebuildDto {
            total,
            processed,
            failed: failures.len() as i64,
            failures,
        })
    }

    /// Set a document's inline content (the text to embed on process).
    pub async fn set_document_content(&self, actor_user_id: &str, id: &str, content: &str) -> Result<(), DevopsError> {
        self.save_document_content(actor_user_id, id, content, None)
            .await
            .map(|_| ())
    }

    pub async fn set_document_content_if_revision(
        &self,
        actor_user_id: &str,
        id: &str,
        content: &str,
        expected_revision: i64,
    ) -> Result<i64, DevopsError> {
        self.save_document_content(actor_user_id, id, content, Some(expected_revision))
            .await
    }

    async fn save_document_content(
        &self,
        actor_user_id: &str,
        id: &str,
        content: &str,
        expected_revision: Option<i64>,
    ) -> Result<i64, DevopsError> {
        let team_id: Option<String> = self
            .db
            .fetch_optional_scalar("SELECT team_id FROM one_rag_documents WHERE id = ?", &db_params![id])
            .await?
            .ok_or_else(|| DevopsError::NotFound(format!("rag document {id}")))?;
        if !self.actor_can_touch_team(actor_user_id, team_id.as_deref()).await? {
            return Err(DevopsError::Forbidden(
                "this document belongs to a different project group".into(),
            ));
        }
        let lexical = crate::retrieval::ensure_fts_table(&self.db).await.is_available();
        let mut tx = self.db.begin().await?;
        let updated = tx
            .execute(
                "UPDATE one_rag_documents SET content = ?, status = ?, content_revision = content_revision + 1, \
                 chunk_count = 0, last_error = NULL, updated_at = ? WHERE id = ? AND (? IS NULL OR content_revision = ?)",
                &db_params![
                    content,
                    if content.trim().is_empty() { "ready" } else { "pending" },
                    now_ms(),
                    id,
                    expected_revision,
                    expected_revision
                ],
            )
            .await?;
        if updated == 0 {
            return Err(DevopsError::ContentConflict);
        }
        // Invalidate both derived indexes in the same transaction as the edit.
        // In particular an empty edit has no background indexing job, and must
        // never keep the previous revision searchable indefinitely.
        if lexical {
            tx.execute(
                &format!(
                    "DELETE FROM {} WHERE chunk_id IN (SELECT id FROM one_rag_chunks WHERE document_id = ?)",
                    crate::retrieval::FTS_TABLE
                ),
                &db_params![id],
            )
            .await?;
        }
        tx.execute("DELETE FROM one_rag_chunks WHERE document_id = ?", &db_params![id])
            .await?;
        let revision: i64 = tx
            .fetch_one_scalar(
                "SELECT content_revision FROM one_rag_documents WHERE id = ?",
                &db_params![id],
            )
            .await?;
        tx.commit().await?;
        Ok(revision)
    }

    pub async fn read_rag_content_state(
        &self,
        viewer: &str,
        id: &str,
    ) -> Result<dream_core_api_types::knowledge::RagContentState, DevopsError> {
        if !self.rag_document_visible(viewer, id).await? {
            return Err(DevopsError::Forbidden("document is not visible to this member".into()));
        }
        let (content, revision): (Option<String>, i64) = self
            .db
            .fetch_optional_as(
                "SELECT content, content_revision FROM one_rag_documents WHERE id = ?",
                &db_params![id],
            )
            .await?
            .ok_or_else(|| DevopsError::NotFound(format!("rag document {id}")))?;
        Ok(dream_core_api_types::knowledge::RagContentState {
            content: content.unwrap_or_default(),
            revision,
        })
    }

    /// Read using the library visibility policy, including grants and private ownership.
    pub async fn read_rag_document_content(&self, viewer: &str, id: &str) -> Result<String, DevopsError> {
        if !self.rag_document_visible(viewer, id).await? {
            return Err(DevopsError::Forbidden("document is not visible to this member".into()));
        }
        Ok(self
            .db
            .fetch_optional_scalar::<Option<String>>(
                "SELECT content FROM one_rag_documents WHERE id = ?",
                &db_params![id],
            )
            .await?
            .flatten()
            .unwrap_or_default())
    }

    /// Original text for the admin editor, with the same project boundary as writes.
    pub async fn get_document_content(&self, actor_user_id: &str, id: &str) -> Result<String, DevopsError> {
        let (team_id, content): (Option<String>, Option<String>) = self
            .db
            .fetch_optional_as(
                "SELECT team_id, content FROM one_rag_documents WHERE id = ?",
                &db_params![id],
            )
            .await?
            .ok_or_else(|| DevopsError::NotFound(format!("rag document {id}")))?;
        if !self.actor_can_touch_team(actor_user_id, team_id.as_deref()).await? {
            return Err(DevopsError::Forbidden(
                "this document belongs to a different project group".into(),
            ));
        }
        Ok(content.unwrap_or_default())
    }

    /// Process a document: chunk its content, embed each chunk, replace its
    /// chunk rows, and update status/chunk_count. Records the dimension on
    /// first success. Returns the chunk count.
    pub async fn process_rag_document(&self, actor_user_id: &str, id: &str) -> Result<i64, DevopsError> {
        let row: Option<(Option<String>, Option<String>, i64)> = self
            .db
            .fetch_optional_as::<(Option<String>, Option<String>, i64)>(
                "SELECT content, team_id, content_revision FROM one_rag_documents WHERE id = ?",
                &db_params![id],
            )
            .await?;
        let (content, team_id, revision) = row.ok_or_else(|| DevopsError::NotFound(format!("rag document {id}")))?;
        if !self.actor_can_touch_team(actor_user_id, team_id.as_deref()).await? {
            return Err(DevopsError::Forbidden(
                "this document belongs to a different project group".into(),
            ));
        }
        let content = content.unwrap_or_default();
        static INLINE_IMAGES: std::sync::LazyLock<regex::Regex> =
            std::sync::LazyLock::new(|| regex::Regex::new(r"!\[[^\]]*\]\(data:image/[^;]+;base64,[^)]+\)").unwrap());
        let text = INLINE_IMAGES.replace_all(&content, " ");
        if text.trim().is_empty() {
            return Err(DevopsError::BadRequest("document has no content to process".into()));
        }

        let config = self.load_embedding_config().await?;
        let (chunk_size, overlap) = crate::embedding::chunk_params(&config);
        let chunks = crate::embedding::chunk_text(&text, chunk_size, overlap);
        let vectors = match crate::embedding::embed(&config, &chunks).await {
            Ok(v) => v,
            Err(e) => {
                let _ = self
                    .db
                    .execute(
                        "UPDATE one_rag_documents SET status = 'error', last_error = ? WHERE id = ? AND content_revision = ?",
                        &db_params![e.to_string(), id, revision],
                    )
                    .await;
                return Err(e);
            }
        };
        let dims = vectors.first().map(|v| v.len() as i64);

        let now = now_ms();
        let mut tx = self.db.begin().await?;
        // Claim this exact revision while taking the write lock. Checking
        // content before the transaction lets an edit land between the check
        // and the chunk replacement, resurrecting the previous revision.
        let count = chunks.len() as i64;
        let updated = tx.execute(
            "UPDATE one_rag_documents SET status = 'ready', last_error = NULL, chunk_count = ? WHERE id = ? AND content_revision = ?",
            &db_params![count, id, revision],
        ).await?;
        if updated == 0 {
            return Ok(0);
        }
        tx.execute("DELETE FROM one_rag_chunks WHERE document_id = ?", &db_params![id])
            .await?;
        let mut lexical_rows: Vec<(String, String)> = Vec::with_capacity(chunks.len());
        for (idx, (chunk, vector)) in chunks.iter().zip(vectors.iter()).enumerate() {
            let chunk_id = new_id("ragc");
            tx.execute(
                "INSERT INTO one_rag_chunks (id, document_id, chunk_index, content, embedding, created_at) \
                 VALUES (?, ?, ?, ?, ?, ?)",
                &db_params![
                    &chunk_id,
                    id,
                    idx as i64,
                    chunk,
                    crate::embedding::pack_embedding(vector),
                    now
                ],
            )
            .await?;
            lexical_rows.push((chunk_id, chunk.clone()));
        }
        tx.commit().await?;

        // The lexical index is derived, so it is refreshed only after the
        // chunk rows commit. A failure here leaves the index stale, not the
        // data wrong, and is recoverable by re-processing — hence a warning
        // rather than failing the upload the user just waited on.
        if let Err(e) = crate::retrieval::sync_document(&self.db, id, &lexical_rows).await {
            tracing::warn!(error = %e, document_id = id, "lexical index update failed; keyword search may be stale");
        }

        if let Some(dims) = dims {
            let _ = self
                .db
                .execute(
                    "UPDATE one_rag_config SET dimensions = ? WHERE id = 'default'",
                    &db_params![dims],
                )
                .await;
        }
        Ok(count)
    }

    /// Rebuild the lexical (BM25) index from the SQLite chunk table.
    ///
    /// Runs at startup for installs whose knowledge base predates hybrid
    /// retrieval. Reads only text already in SQLite — no embedding calls, so it
    /// costs nothing and works even with the embedding endpoint unreachable.
    /// Self-skips once the index is populated, so it is safe on every boot.
    pub async fn rebuild_lexical_index(&self) -> Result<usize, DevopsError> {
        crate::retrieval::rebuild_index(&self.db).await
    }

    /// The `d.`-qualified visibility predicate (and its binds) for retrieval.
    ///
    /// `member` is the shared member predicate with its binds, or `None` for a
    /// privileged viewer. Either way the viewer's own personal documents are
    /// in and other people's are out, administrators included.
    fn rag_search_acl(viewer_user_id: &str, member: Option<(String, Vec<String>)>) -> (Option<String>, Vec<String>) {
        match member {
            None => (
                Some("(d.scope <> 'personal' OR d.created_by = ?)".to_owned()),
                vec![viewer_user_id.to_owned()],
            ),
            Some((predicate, mut binds)) => {
                binds.push(viewer_user_id.to_owned());
                (
                    Some(format!(
                        "(({predicate}) OR (d.scope = 'personal' AND d.created_by = ?))"
                    )),
                    binds,
                )
            }
        }
    }

    /// Retrieve the top-k knowledge-base chunks visible to `viewer_user_id`.
    ///
    /// Hybrid: a dense-vector ranking (cosine over the stored embeddings) is
    /// fused with a BM25 ranking from FTS5 using Reciprocal Rank Fusion. Dense
    /// retrieval alone reliably misses rare literal tokens — error codes,
    /// ticket ids, product names — which is most of what people actually type
    /// into a company knowledge base.
    ///
    /// Both rankers apply the viewer's visibility predicate in SQL before
    /// ranking, so an invisible document can never take a top-k slot.
    pub async fn search_rag(
        &self,
        viewer_user_id: &str,
        query: &str,
        top_k: usize,
    ) -> Result<Vec<RagSearchHit>, DevopsError> {
        let query = query.trim();
        if query.is_empty() {
            return Err(DevopsError::BadRequest("query is required".into()));
        }
        let limit = top_k.max(1);
        let privileged = self.viewer_is_privileged(viewer_user_id).await?;
        let (acl_predicate, acl_binds) = if privileged {
            Self::rag_search_acl(viewer_user_id, None)
        } else {
            // Widened with the SAME knowledge grants `list_rag_documents` applies,
            // so a granted document is actually *searchable* and not merely
            // listed. Without this the grant is half-effective in the one place
            // it affects agent behaviour: the member sees the document in their
            // knowledge list and gets zero chunks from it in retrieval.
            let grants = self
                .extra_grants(viewer_user_id, crate::grants::resource_type::KNOWLEDGE)
                .await;
            Self::rag_search_acl(
                viewer_user_id,
                Some(Self::apply_grants(
                    &Self::member_visibility_where("d."),
                    &grants,
                    "d.",
                    viewer_user_id,
                )),
            )
        };

        // Dense half. The ACL lives in the join, exactly as before. The query embedding gets a short budget; if it
        // is not ready in time this search answers from keywords, but the request is NOT dropped — it finishes and
        // is cached, so the next identical search is fully semantic (see `query_embedding`).
        let embedding = async {
            let config = self.load_embedding_config().await?;
            crate::query_embedding::embed_query(&config, query, QUERY_EMBEDDING_BUDGET).await
        }
        .await;

        const BASE: &str = "SELECT c.id, c.document_id, c.chunk_index, c.content, c.embedding, d.title                             FROM one_rag_chunks c JOIN one_rag_documents d ON d.id = c.document_id";
        let sql = match acl_predicate.as_deref() {
            None => BASE.to_string(),
            Some(predicate) => format!("{BASE} WHERE {predicate}"),
        };
        let mut params: Vec<dream_core_db::DbValue> = Vec::new();
        for bind in &acl_binds {
            params.push(bind.as_str().into());
        }
        let candidates = crate::retrieval::candidate_limit(limit);
        let lexical_ranked: Vec<String> =
            crate::retrieval::lexical_candidates(&self.db, query, acl_predicate.as_deref(), &acl_binds, candidates)
                .await?
                .into_iter()
                .map(|hit| hit.chunk_id)
                .collect();
        let query_vec = match embedding {
            Ok(vector) => vector,
            Err(error) => {
                tracing::warn!(
                    matches = lexical_ranked.len(),
                    "knowledge query embedding unavailable; using lexical retrieval"
                );
                if !crate::retrieval::ensure_fts_table(&self.db).await.is_available() {
                    return Err(error);
                }
                if lexical_ranked.is_empty() {
                    return Ok(Vec::new());
                }
                // Fetch only authorized keyword hits, without loading vector blobs.
                let placeholders = vec!["?"; lexical_ranked.len()].join(",");
                let mut lexical_sql = format!(
                    "SELECT c.id, c.document_id, c.chunk_index, c.content, d.title FROM one_rag_chunks c \
                     JOIN one_rag_documents d ON d.id = c.document_id WHERE c.id IN ({placeholders})"
                );
                let mut lexical_params: Vec<DbValue> = lexical_ranked.iter().map(|id| id.as_str().into()).collect();
                if let Some(predicate) = acl_predicate.as_deref() {
                    lexical_sql.push_str(&format!(" AND ({predicate})"));
                    lexical_params.extend(params.iter().cloned());
                }
                let rows: Vec<(String, String, i64, String, String)> =
                    self.db.fetch_all_as(&lexical_sql, &lexical_params).await?;
                let mut available: HashMap<String, RagSearchHit> = rows
                    .into_iter()
                    .map(|(id, document_id, chunk_index, content, document_title)| {
                        (
                            id,
                            RagSearchHit {
                                document_id,
                                document_title,
                                chunk_index,
                                content,
                                // A literal keyword match is useful evidence even without
                                // a cosine. Keep it above the dispatch relevance cutoff.
                                score: 0.5,
                            },
                        )
                    })
                    .collect();
                return Ok(lexical_ranked
                    .into_iter()
                    .filter_map(|id| available.remove(&id))
                    .filter(|hit| crate::retrieval::keyword_evidence_suffices(query, &hit.content))
                    .take(limit)
                    .collect());
            }
        };

        let rows: Vec<(String, String, i64, String, Vec<u8>, String)> =
            if crate::vector_index::VectorIndex::supported(&self.db) {
                // Rank in memory, then read back only the candidates (and the keyword hits) with their text and
                // exact vectors, under the same access predicate. Reading every visible chunk's text and vector on
                // each query is what made search slow on a large library.
                let visible_sql = match acl_predicate.as_deref() {
                    None => "SELECT d.id FROM one_rag_documents d".to_owned(),
                    Some(predicate) => format!("SELECT d.id FROM one_rag_documents d WHERE {predicate}"),
                };
                let visible: std::collections::HashSet<String> = self
                    .db
                    .fetch_all_scalar::<String>(&visible_sql, &params)
                    .await?
                    .into_iter()
                    .collect();
                let mut wanted = self
                    .vectors
                    .candidates(
                        &self.db,
                        &query_vec,
                        &visible,
                        crate::vector_index::rescore_pool(candidates),
                    )
                    .await?;
                for id in &lexical_ranked {
                    if !wanted.contains(id) {
                        wanted.push(id.clone());
                    }
                }
                if wanted.is_empty() {
                    Vec::new()
                } else {
                    // Looked up by chunk id only, then held to the `visible` set computed above from the same
                    // access predicate. Repeating a member's predicate (an OR with a subquery) in this statement
                    // let SQLite plan it as a scan of every visible document's chunks.
                    let placeholders = vec!["?"; wanted.len()].join(",");
                    let candidate_params: Vec<DbValue> = wanted.iter().map(|id| id.as_str().into()).collect();
                    let mut rows: Vec<(String, String, i64, String, Vec<u8>, String)> = self
                        .db
                        .fetch_all_as(&format!("{BASE} WHERE c.id IN ({placeholders})"), &candidate_params)
                        .await?;
                    rows.retain(|(_, document_id, ..)| visible.contains(document_id));
                    rows
                }
            } else {
                self.db.fetch_all_as(&sql, &params).await?
            };
        let mut by_id: HashMap<String, (RagSearchHit, f32)> = HashMap::with_capacity(rows.len());
        let mut dense: Vec<(String, f32)> = Vec::with_capacity(rows.len());
        for (chunk_id, document_id, chunk_index, content, blob, document_title) in rows {
            let cosine = crate::embedding::cosine_similarity(&query_vec, &crate::embedding::unpack_embedding(&blob));
            dense.push((chunk_id.clone(), cosine));
            by_id.insert(
                chunk_id,
                (
                    RagSearchHit {
                        document_id,
                        document_title,
                        chunk_index,
                        content,
                        score: cosine,
                    },
                    cosine,
                ),
            );
        }
        dense.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        let dense_ranked: Vec<String> = dense.into_iter().take(candidates).map(|(id, _)| id).collect();

        // Lexical half. Best-effort: with FTS5 absent or the query unparseable
        // this returns empty and the result degrades to dense-only.
        if lexical_ranked.is_empty() {
            // Nothing to fuse — keep the dense scores, which callers already
            // threshold on (e.g. the task-dispatch injection uses >= 0.35).
            let mut hits: Vec<RagSearchHit> = dense_ranked
                .into_iter()
                .filter_map(|id| by_id.remove(&id).map(|(hit, _)| hit))
                .collect();
            hits.truncate(limit);
            return Ok(hits);
        }

        let mut hits = Vec::with_capacity(limit);
        for (chunk_id, _fused_score) in crate::retrieval::rrf_fuse(&dense_ranked, &lexical_ranked) {
            let Some((hit, cosine)) = by_id.remove(&chunk_id) else {
                // A lexical hit whose chunk the dense query did not return —
                // only possible if the two queries raced a concurrent write.
                continue;
            };
            // Report the cosine, not the RRF score: RRF values are tiny
            // rank-derived numbers with no absolute meaning, and callers
            // threshold `score` as a similarity.
            hits.push(RagSearchHit { score: cosine, ..hit });
            if hits.len() >= limit {
                break;
            }
        }
        Ok(hits)
    }

    // -- test plans (A4) --------------------------------------------------

    pub async fn list_test_plans(&self, tenant_id: &str) -> Result<Vec<TestPlanDto>, DevopsError> {
        Ok(self
            .db
            .fetch_all_as::<TestPlanDto>(
                "SELECT id, title, description, status, requirement_id, creator_id, creator_name, \
                    created_at, updated_at \
             FROM one_test_plans WHERE tenant_id = ? ORDER BY \
                CASE status WHEN 'active' THEN 0 WHEN 'draft' THEN 1 WHEN 'completed' THEN 2 ELSE 3 END, \
                updated_at DESC",
                &db_params![tenant_id],
            )
            .await?)
    }

    pub async fn create_test_plan(
        &self,
        tenant_id: &str,
        creator_id: &str,
        creator_name: Option<&str>,
        title: &str,
        description: Option<&str>,
        requirement_id: Option<&str>,
    ) -> Result<TestPlanDto, DevopsError> {
        let title = title.trim();
        if title.is_empty() {
            return Err(DevopsError::BadRequest("title is required".into()));
        }
        let id = new_id("tplan");
        let now = now_ms();
        self.db.execute(
            "INSERT INTO one_test_plans \
                (id, title, description, status, requirement_id, creator_id, creator_name, tenant_id, created_at, updated_at) \
             VALUES (?, ?, ?, 'draft', ?, ?, ?, ?, ?, ?)",
        &db_params![&id, title, description, requirement_id, creator_id, creator_name, tenant_id, now, now])
        .await?;
        self.fetch_test_plan(tenant_id, &id).await
    }

    pub async fn update_test_plan(
        &self,
        tenant_id: &str,
        id: &str,
        title: Option<&str>,
        description: Option<Option<&str>>,
        status: Option<&str>,
        requirement_id: Option<Option<&str>>,
    ) -> Result<TestPlanDto, DevopsError> {
        if let Some(status) = status {
            validate_one_of(status, TEST_PLAN_STATUSES, "test plan status")?;
        }
        let now = now_ms();
        let res = self
            .db
            .execute(
                "UPDATE one_test_plans SET \
                title = CASE WHEN ? THEN ? ELSE title END, \
                description = CASE WHEN ? THEN ? ELSE description END, \
                status = CASE WHEN ? THEN ? ELSE status END, \
                requirement_id = CASE WHEN ? THEN ? ELSE requirement_id END, \
                updated_at = ? \
             WHERE id = ? AND tenant_id = ?",
                &db_params![
                    title.is_some(),
                    title,
                    description.is_some(),
                    description.flatten(),
                    status.is_some(),
                    status,
                    requirement_id.is_some(),
                    requirement_id.flatten(),
                    now,
                    id,
                    tenant_id
                ],
            )
            .await?;
        if res == 0 {
            return Err(DevopsError::NotFound(format!("test plan {id}")));
        }
        self.fetch_test_plan(tenant_id, id).await
    }

    pub async fn delete_test_plan(&self, tenant_id: &str, id: &str) -> Result<(), DevopsError> {
        let mut tx = self.db.begin().await?;
        let deleted = tx
            .execute(
                "DELETE FROM one_test_plans WHERE id = ? AND tenant_id = ?",
                &db_params![id, tenant_id],
            )
            .await?;
        if deleted == 0 {
            return Err(DevopsError::NotFound(format!("test plan {id}")));
        }
        tx.execute("DELETE FROM one_test_cases WHERE plan_id = ?", &db_params![id])
            .await?;
        tx.commit().await?;
        Ok(())
    }

    async fn fetch_test_plan(&self, tenant_id: &str, id: &str) -> Result<TestPlanDto, DevopsError> {
        self.db
            .fetch_optional_as::<TestPlanDto>(
                "SELECT id, title, description, status, requirement_id, creator_id, creator_name, \
                    created_at, updated_at \
             FROM one_test_plans WHERE id = ? AND tenant_id = ?",
                &db_params![id, tenant_id],
            )
            .await?
            .ok_or_else(|| DevopsError::NotFound(format!("test plan {id}")))
    }

    // -- test cases ---------------------------------------------------------

    pub async fn list_test_cases(&self, tenant_id: &str, plan_id: &str) -> Result<Vec<TestCaseDto>, DevopsError> {
        // Verify the plan exists AND belongs to the caller's tenant first.
        let exists: bool = self
            .db
            .fetch_one_scalar(
                "SELECT COUNT(*) > 0 FROM one_test_plans WHERE id = ? AND tenant_id = ?",
                &db_params![plan_id, tenant_id],
            )
            .await?;
        if !exists {
            return Err(DevopsError::NotFound(format!("test plan {plan_id}")));
        }
        Ok(self
            .db
            .fetch_all_as::<TestCaseDto>(
                "SELECT id, plan_id, title, description, steps, expected, status, creator_id, creator_name, \
                    created_at, updated_at \
             FROM one_test_cases WHERE plan_id = ? AND tenant_id = ? ORDER BY created_at ASC",
                &db_params![plan_id, tenant_id],
            )
            .await?)
    }

    // The 012 tenant-scope fix (see migration header) added `tenant_id` to
    // every one of this family's methods, pushing this one past clippy's
    // default arg-count threshold. Not restructured into an input struct
    // like `CreateRequirementInput` because that would also touch its one
    // route-handler call site for no behavior change — deferred, not skipped.
    #[allow(clippy::too_many_arguments)]
    pub async fn create_test_case(
        &self,
        tenant_id: &str,
        plan_id: &str,
        creator_id: &str,
        creator_name: Option<&str>,
        title: &str,
        description: Option<&str>,
        steps: Option<&str>,
        expected: Option<&str>,
    ) -> Result<TestCaseDto, DevopsError> {
        let title = title.trim();
        if title.is_empty() {
            return Err(DevopsError::BadRequest("title is required".into()));
        }
        let exists: bool = self
            .db
            .fetch_one_scalar(
                "SELECT COUNT(*) > 0 FROM one_test_plans WHERE id = ? AND tenant_id = ?",
                &db_params![plan_id, tenant_id],
            )
            .await?;
        if !exists {
            return Err(DevopsError::NotFound(format!("test plan {plan_id}")));
        }
        let id = new_id("tcase");
        let now = now_ms();
        self.db.execute(
            "INSERT INTO one_test_cases \
                (id, plan_id, title, description, steps, expected, status, creator_id, creator_name, tenant_id, created_at, updated_at) \
             VALUES (?, ?, ?, ?, ?, ?, 'pending', ?, ?, ?, ?, ?)",
        &db_params![&id, plan_id, title, description, steps, expected, creator_id, creator_name, tenant_id, now, now])
        .await?;
        self.fetch_test_case(tenant_id, &id).await
    }

    // See create_test_case above for why this carries the same allow.
    #[allow(clippy::too_many_arguments)]
    pub async fn update_test_case(
        &self,
        tenant_id: &str,
        id: &str,
        title: Option<&str>,
        status: Option<&str>,
        description: Option<Option<&str>>,
        steps: Option<Option<&str>>,
        expected: Option<Option<&str>>,
    ) -> Result<TestCaseDto, DevopsError> {
        if let Some(status) = status {
            validate_one_of(status, TEST_CASE_STATUSES, "test case status")?;
        }
        let now = now_ms();
        let res = self
            .db
            .execute(
                "UPDATE one_test_cases SET \
                title = CASE WHEN ? THEN ? ELSE title END, \
                status = CASE WHEN ? THEN ? ELSE status END, \
                description = CASE WHEN ? THEN ? ELSE description END, \
                steps = CASE WHEN ? THEN ? ELSE steps END, \
                expected = CASE WHEN ? THEN ? ELSE expected END, \
                updated_at = ? \
             WHERE id = ? AND tenant_id = ?",
                &db_params![
                    title.is_some(),
                    title,
                    status.is_some(),
                    status,
                    description.is_some(),
                    description.flatten(),
                    steps.is_some(),
                    steps.flatten(),
                    expected.is_some(),
                    expected.flatten(),
                    now,
                    id,
                    tenant_id
                ],
            )
            .await?;
        if res == 0 {
            return Err(DevopsError::NotFound(format!("test case {id}")));
        }
        self.fetch_test_case(tenant_id, id).await
    }

    pub async fn delete_test_case(&self, tenant_id: &str, id: &str) -> Result<(), DevopsError> {
        let deleted = self
            .db
            .execute(
                "DELETE FROM one_test_cases WHERE id = ? AND tenant_id = ?",
                &db_params![id, tenant_id],
            )
            .await?;
        if deleted == 0 {
            return Err(DevopsError::NotFound(format!("test case {id}")));
        }
        Ok(())
    }

    async fn fetch_test_case(&self, tenant_id: &str, id: &str) -> Result<TestCaseDto, DevopsError> {
        self.db
            .fetch_optional_as::<TestCaseDto>(
                "SELECT id, plan_id, title, description, steps, expected, status, creator_id, creator_name, \
                    created_at, updated_at \
             FROM one_test_cases WHERE id = ? AND tenant_id = ?",
                &db_params![id, tenant_id],
            )
            .await?
            .ok_or_else(|| DevopsError::NotFound(format!("test case {id}")))
    }

    // -- pipelines (A4) ---------------------------------------------------

    pub async fn list_pipelines(&self, tenant_id: &str) -> Result<Vec<PipelineDto>, DevopsError> {
        Ok(self
            .db
            .fetch_all_as::<PipelineDto>(
                "SELECT id, name, description, status, `trigger`, creator_id, creator_name, \
                    created_at, updated_at \
             FROM one_pipelines WHERE tenant_id = ? ORDER BY \
                CASE status WHEN 'active' THEN 0 ELSE 1 END, updated_at DESC",
                &db_params![tenant_id],
            )
            .await?)
    }

    pub async fn create_pipeline(
        &self,
        tenant_id: &str,
        creator_id: &str,
        creator_name: Option<&str>,
        name: &str,
        description: Option<&str>,
        trigger: Option<&str>,
    ) -> Result<PipelineDto, DevopsError> {
        let name = name.trim();
        if name.is_empty() {
            return Err(DevopsError::BadRequest("name is required".into()));
        }
        let trigger = trigger.unwrap_or("manual");
        validate_one_of(trigger, PIPELINE_TRIGGERS, "pipeline trigger")?;
        let id = new_id("pipe");
        let now = now_ms();
        self.db.execute(
            "INSERT INTO one_pipelines \
                (id, name, description, status, `trigger`, creator_id, creator_name, tenant_id, created_at, updated_at) \
             VALUES (?, ?, ?, 'active', ?, ?, ?, ?, ?, ?)",
        &db_params![&id, name, description, trigger, creator_id, creator_name, tenant_id, now, now])
        .await?;
        self.fetch_pipeline(tenant_id, &id).await
    }

    pub async fn update_pipeline(
        &self,
        tenant_id: &str,
        id: &str,
        name: Option<&str>,
        description: Option<Option<&str>>,
        status: Option<&str>,
        trigger: Option<&str>,
    ) -> Result<PipelineDto, DevopsError> {
        if let Some(status) = status {
            validate_one_of(status, PIPELINE_STATUSES, "pipeline status")?;
        }
        if let Some(trigger) = trigger {
            validate_one_of(trigger, PIPELINE_TRIGGERS, "pipeline trigger")?;
        }
        let now = now_ms();
        let res = self
            .db
            .execute(
                "UPDATE one_pipelines SET \
                name = CASE WHEN ? THEN ? ELSE name END, \
                description = CASE WHEN ? THEN ? ELSE description END, \
                status = CASE WHEN ? THEN ? ELSE status END, \
                `trigger` = CASE WHEN ? THEN ? ELSE trigger END, \
                updated_at = ? \
             WHERE id = ? AND tenant_id = ?",
                &db_params![
                    name.is_some(),
                    name,
                    description.is_some(),
                    description.flatten(),
                    status.is_some(),
                    status,
                    trigger.is_some(),
                    trigger,
                    now,
                    id,
                    tenant_id
                ],
            )
            .await?;
        if res == 0 {
            return Err(DevopsError::NotFound(format!("pipeline {id}")));
        }
        self.fetch_pipeline(tenant_id, id).await
    }

    pub async fn delete_pipeline(&self, tenant_id: &str, id: &str) -> Result<(), DevopsError> {
        let mut tx = self.db.begin().await?;
        let deleted = tx
            .execute(
                "DELETE FROM one_pipelines WHERE id = ? AND tenant_id = ?",
                &db_params![id, tenant_id],
            )
            .await?;
        if deleted == 0 {
            return Err(DevopsError::NotFound(format!("pipeline {id}")));
        }
        tx.execute("DELETE FROM one_pipeline_runs WHERE pipeline_id = ?", &db_params![id])
            .await?;
        tx.commit().await?;
        Ok(())
    }

    async fn fetch_pipeline(&self, tenant_id: &str, id: &str) -> Result<PipelineDto, DevopsError> {
        self.db
            .fetch_optional_as::<PipelineDto>(
                "SELECT id, name, description, status, `trigger`, creator_id, creator_name, \
                    created_at, updated_at \
             FROM one_pipelines WHERE id = ? AND tenant_id = ?",
                &db_params![id, tenant_id],
            )
            .await?
            .ok_or_else(|| DevopsError::NotFound(format!("pipeline {id}")))
    }

    // -- pipeline runs ------------------------------------------------------

    pub async fn list_pipeline_runs(
        &self,
        tenant_id: &str,
        pipeline_id: &str,
    ) -> Result<Vec<PipelineRunDto>, DevopsError> {
        let exists: bool = self
            .db
            .fetch_one_scalar(
                "SELECT COUNT(*) > 0 FROM one_pipelines WHERE id = ? AND tenant_id = ?",
                &db_params![pipeline_id, tenant_id],
            )
            .await?;
        if !exists {
            return Err(DevopsError::NotFound(format!("pipeline {pipeline_id}")));
        }
        Ok(self
            .db
            .fetch_all_as::<PipelineRunDto>(
                "SELECT id, pipeline_id, status, triggered_by, started_at, finished_at, log, \
                    created_at, updated_at \
             FROM one_pipeline_runs WHERE pipeline_id = ? AND tenant_id = ? ORDER BY created_at DESC LIMIT 100",
                &db_params![pipeline_id, tenant_id],
            )
            .await?)
    }

    pub async fn create_pipeline_run(
        &self,
        tenant_id: &str,
        pipeline_id: &str,
        triggered_by: Option<&str>,
    ) -> Result<PipelineRunDto, DevopsError> {
        let exists: bool = self
            .db
            .fetch_one_scalar(
                "SELECT COUNT(*) > 0 FROM one_pipelines WHERE id = ? AND tenant_id = ?",
                &db_params![pipeline_id, tenant_id],
            )
            .await?;
        if !exists {
            return Err(DevopsError::NotFound(format!("pipeline {pipeline_id}")));
        }
        let id = new_id("run");
        let now = now_ms();
        self.db.execute(
            "INSERT INTO one_pipeline_runs \
                (id, pipeline_id, status, triggered_by, started_at, finished_at, log, tenant_id, created_at, updated_at) \
             VALUES (?, ?, 'pending', ?, NULL, NULL, NULL, ?, ?, ?)",
        &db_params![&id, pipeline_id, triggered_by, tenant_id, now, now])
        .await?;
        self.fetch_pipeline_run(tenant_id, &id).await
    }

    pub async fn update_pipeline_run(
        &self,
        tenant_id: &str,
        id: &str,
        status: Option<&str>,
        started_at: Option<Option<i64>>,
        finished_at: Option<Option<i64>>,
        log: Option<Option<&str>>,
    ) -> Result<PipelineRunDto, DevopsError> {
        if let Some(status) = status {
            validate_one_of(status, PIPELINE_RUN_STATUSES, "pipeline run status")?;
        }
        let now = now_ms();
        let res = self
            .db
            .execute(
                "UPDATE one_pipeline_runs SET \
                status = CASE WHEN ? THEN ? ELSE status END, \
                started_at = CASE WHEN ? THEN ? ELSE started_at END, \
                finished_at = CASE WHEN ? THEN ? ELSE finished_at END, \
                log = CASE WHEN ? THEN ? ELSE log END, \
                updated_at = ? \
             WHERE id = ? AND tenant_id = ?",
                &db_params![
                    status.is_some(),
                    status,
                    started_at.is_some(),
                    started_at.flatten(),
                    finished_at.is_some(),
                    finished_at.flatten(),
                    log.is_some(),
                    log.flatten(),
                    now,
                    id,
                    tenant_id
                ],
            )
            .await?;
        if res == 0 {
            return Err(DevopsError::NotFound(format!("pipeline run {id}")));
        }
        self.fetch_pipeline_run(tenant_id, id).await
    }

    async fn fetch_pipeline_run(&self, tenant_id: &str, id: &str) -> Result<PipelineRunDto, DevopsError> {
        self.db
            .fetch_optional_as::<PipelineRunDto>(
                "SELECT id, pipeline_id, status, triggered_by, started_at, finished_at, log, \
                    created_at, updated_at \
             FROM one_pipeline_runs WHERE id = ? AND tenant_id = ?",
                &db_params![id, tenant_id],
            )
            .await?
            .ok_or_else(|| DevopsError::NotFound(format!("pipeline run {id}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dlp_service::UpsertDlpRule;
    use crate::migrate::run_one_devops_migrations;

    include!("rag_regression_tests.rs");
    include!("rag_perf_bench.rs");
    include!("rag_chunk_eval.rs");

    async fn service() -> DevopsService {
        // max_connections(1): every new pool connection to `sqlite::memory:`
        // opens its own empty database, so a second pooled connection would
        // intermittently see "no such table".
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        run_one_devops_migrations(&dream_core_db::DbPool::Sqlite(pool.clone()))
            .await
            .unwrap();
        DevopsService::new(dream_core_db::DbPool::Sqlite(pool.clone()))
    }

    /// A grant source that hands back whatever the test asks for, so the
    /// widening can be checked without standing up the enterprise plane.
    struct FixedGrants(crate::grants::ExtraGrants);

    #[async_trait::async_trait]
    impl crate::grants::ResourceGrantSource for FixedGrants {
        async fn extra_grants(&self, _viewer: &str, _resource_type: &str) -> crate::grants::ExtraGrants {
            self.0.clone()
        }
    }

    /// A config resolver that swaps a single fixed token, so the seam can be
    /// checked without the platform vault.
    struct FixedResolver;

    #[async_trait::async_trait]
    impl crate::config_resolver::ConfigResolver for FixedResolver {
        async fn resolve(&self, _viewer: &str, content: &str) -> String {
            content.replace("{{config.api.base_url}}", "https://resolved.example.com")
        }
    }

    /// Make `member1` a real member and `admin1` an admin.
    ///
    /// Without this the viewer has no `one_user_org` row, which
    /// `viewer_is_privileged` reads as standalone mode and treats as
    /// privileged — so every skill would be visible and the test would prove
    /// nothing about the member path.
    async fn seed_org(svc: &DevopsService) {
        sqlx::raw_sql(
            "CREATE TABLE one_user_org (user_id TEXT NOT NULL, tenant_id TEXT NOT NULL, role TEXT NOT NULL DEFAULT 'member', created_at INTEGER NOT NULL DEFAULT 0, updated_at INTEGER NOT NULL DEFAULT 0, PRIMARY KEY (user_id, tenant_id));
             CREATE TABLE one_active_tenant (user_id TEXT PRIMARY KEY, tenant_id TEXT NOT NULL, updated_at INTEGER NOT NULL DEFAULT 0);
             INSERT INTO one_user_org (user_id, tenant_id, role) VALUES ('member1', 't1', 'member');
             INSERT INTO one_user_org (user_id, tenant_id, role) VALUES ('admin1', 't1', 'org_admin');",
        )
        .execute(svc.db.sqlite())
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn member_library_listing_excludes_hidden_and_private_documents() {
        let svc = service().await;
        seed_org(&svc).await;
        let visible = svc.upsert_rag_library(None, "Shared", "", "admin1").await.unwrap();
        let hidden = svc.upsert_rag_library(None, "Restricted", "", "admin1").await.unwrap();
        let private = svc.upsert_rag_library(None, "Private", "", "admin1").await.unwrap();
        svc.register_rag_document(
            "shared",
            None,
            None,
            None,
            "org",
            None,
            "all",
            "admin1",
            Some(&visible.id),
        )
        .await
        .unwrap();
        svc.register_rag_document(
            "restricted",
            None,
            None,
            None,
            "org",
            None,
            "admin",
            "admin1",
            Some(&hidden.id),
        )
        .await
        .unwrap();
        svc.register_rag_document(
            "private",
            None,
            None,
            None,
            "personal",
            None,
            "all",
            "member1",
            Some(&private.id),
        )
        .await
        .unwrap();
        let member = svc.list_visible_rag_libraries("member1").await.unwrap();
        assert_eq!(member.len(), 1);
        assert_eq!(member[0].id, visible.id);
        let admin = svc.list_visible_rag_libraries("admin1").await.unwrap();
        assert!(admin.iter().any(|library| library.id == hidden.id));
    }

    /// F1 repro (2026-09-05, ent-audit3 live divergence): a plain member must
    /// not see admin-visibility skills, and must never see unpublished drafts —
    /// measured live: both leaked to a `role='member'` viewer through
    /// `/api/one/devops/skills` while the member predicate, replayed by hand on
    /// the same database, correctly excluded them.
    #[tokio::test]
    async fn member_does_not_see_admin_visibility_or_unpublished_skills() {
        let svc = service().await;
        seed_org(&svc).await;

        let _admin_only = svc
            .upsert_skill(
                None,
                "admin-only-probe",
                "d",
                "c",
                true,
                false,
                "org",
                None,
                "admin",
                None,
                "admin1",
            )
            .await
            .unwrap();
        let draft = svc
            .upsert_skill(
                None,
                "draft-probe",
                "d",
                "c",
                true,
                false,
                "org",
                None,
                "all",
                None,
                "admin1",
            )
            .await
            .unwrap();
        svc.set_skills_published(std::slice::from_ref(&draft.id), false)
            .await
            .unwrap();

        let member_view = svc.list_skills("member1").await.unwrap();
        let names: Vec<&str> = member_view.iter().map(|s| s.name.as_str()).collect();
        assert!(
            !names.contains(&"admin-only-probe"),
            "admin-visibility skill leaked to a member"
        );
        assert!(!names.contains(&"draft-probe"), "unpublished draft leaked to a member");

        // The admin-only skill is still published — the admin can see both
        // probes; only the member is filtered.
        assert_eq!(svc.list_skills("admin1").await.unwrap().len(), 2);
    }

    /// P1-1 round 1: category_id round-trips through create/update, and
    /// `set_skills_published`/`set_mcp_published` gate a non-privileged
    /// member's listing without touching what a privileged admin sees.
    #[tokio::test]
    async fn category_id_round_trips_and_published_gates_member_listing() {
        let svc = service().await;
        seed_org(&svc).await;

        let skill = svc
            .upsert_skill(
                None,
                "s1",
                "d",
                "c",
                true,
                false,
                "org",
                None,
                "all",
                Some("cat1"),
                "admin1",
            )
            .await
            .unwrap();
        assert_eq!(skill.category_id.as_deref(), Some("cat1"));
        assert!(
            skill.published,
            "published defaults to true so existing rows stay visible"
        );

        let mcp = svc
            .upsert_mcp_registry(
                None,
                "m1",
                "sse",
                "https://mcp.corp/sse",
                true,
                false,
                None,
                "org",
                None,
                "all",
                Some("cat2"),
                "admin1",
            )
            .await
            .unwrap();
        assert_eq!(mcp.category_id.as_deref(), Some("cat2"));

        // Both visible to the member while published.
        assert_eq!(svc.list_skills("member1").await.unwrap().len(), 1);
        assert_eq!(svc.list_mcp_registry("member1").await.unwrap().len(), 1);

        svc.set_skills_published(std::slice::from_ref(&skill.id), false)
            .await
            .unwrap();
        svc.set_mcp_published(std::slice::from_ref(&mcp.id), false)
            .await
            .unwrap();

        // Unpublished: invisible to the member...
        assert!(svc.list_skills("member1").await.unwrap().is_empty());
        assert!(svc.list_mcp_registry("member1").await.unwrap().is_empty());
        // ...but the admin (privileged) still sees the draft.
        assert_eq!(svc.list_skills("admin1").await.unwrap().len(), 1);
        assert_eq!(svc.list_mcp_registry("admin1").await.unwrap().len(), 1);

        // Re-publishing restores member visibility.
        svc.set_skills_published(std::slice::from_ref(&skill.id), true)
            .await
            .unwrap();
        assert_eq!(svc.list_skills("member1").await.unwrap().len(), 1);

        // Updating the skill can also clear the category back to none.
        let updated = svc
            .upsert_skill(
                Some(&skill.id),
                "s1",
                "d",
                "c",
                true,
                false,
                "org",
                None,
                "all",
                None,
                "admin1",
            )
            .await
            .unwrap();
        assert!(updated.category_id.is_none());
    }

    /// P1-5 consumption side: `{{config.…}}` tokens are expanded for the
    /// member's registry read (the team-sync fetch) and left verbatim for the
    /// admin's; with no resolver wired both see the raw token.
    #[tokio::test]
    async fn config_tokens_expand_for_the_member_read_only() {
        let svc = service().await;
        seed_org(&svc).await;
        svc.upsert_skill(
            None,
            "s1",
            "d",
            "hit {{config.api.base_url}}/v1",
            true,
            false,
            "org",
            None,
            "all",
            None,
            "admin1",
        )
        .await
        .unwrap();

        // No resolver: everyone sees the raw token.
        assert!(
            svc.list_skills("member1").await.unwrap()[0]
                .content
                .contains("{{config.api.base_url}}")
        );

        svc.set_config_resolver(std::sync::Arc::new(FixedResolver));
        // Member (non-privileged) read: expanded.
        assert_eq!(
            svc.list_skills("member1").await.unwrap()[0].content,
            "hit https://resolved.example.com/v1"
        );
        // Admin (privileged) read: still the raw token.
        assert!(
            svc.list_skills("admin1").await.unwrap()[0]
                .content
                .contains("{{config.api.base_url}}")
        );
        // Admin consuming the skill (local sync) must get the expanded value, once published.
        let id = svc.list_skills("admin1").await.unwrap()[0].id.clone();
        svc.set_skills_published(std::slice::from_ref(&id), true).await.unwrap();
        assert_eq!(
            svc.runtime_skills("admin1").await.unwrap()[0].content,
            "hit https://resolved.example.com/v1"
        );
    }

    /// Seed one skill members can reach and one only admins can.
    async fn seed_two_skills(svc: &DevopsService) -> (String, String) {
        let open = svc
            .upsert_skill(None, "open", "d", "c", true, false, "org", None, "all", None, "admin1")
            .await
            .unwrap();
        let restricted = svc
            .upsert_skill(
                None,
                "restricted",
                "d",
                "c",
                true,
                false,
                "org",
                None,
                "admin",
                None,
                "admin1",
            )
            .await
            .unwrap();
        (open.id, restricted.id)
    }

    #[tokio::test]
    async fn creating_mcp_preserves_runtime_credentials() {
        let svc = service().await;
        seed_org(&svc).await;
        let secrets = r#"{"QA_TOKEN":"synthetic-token"}"#;
        let mcp = svc
            .upsert_mcp_registry(
                None,
                "credentialed",
                "stdio",
                "node server.js",
                true,
                true,
                Some(secrets),
                "org",
                None,
                "all",
                None,
                "admin1",
            )
            .await
            .unwrap();
        assert_eq!(mcp.secrets_json.as_deref(), Some(secrets));
        let saved: String = svc
            .db
            .fetch_one_scalar(
                "SELECT secrets_json FROM one_mcp_registry WHERE id = ?",
                &db_params![&mcp.id],
            )
            .await
            .unwrap();
        assert_eq!(saved, secrets);
        svc.set_mcp_published(std::slice::from_ref(&mcp.id), true)
            .await
            .unwrap();
        svc.replace_mcp_selection("t1", "member1", &[mcp.id]).await.unwrap();
        assert_eq!(
            svc.runtime_mcp_registry("member1").await.unwrap()[0]
                .secrets_json
                .as_deref(),
            Some(secrets)
        );
    }

    #[tokio::test]
    async fn employee_bound_mcp_resolves_without_using_the_members_selection() {
        let svc = service().await;
        seed_org(&svc).await;
        let mut ids = Vec::new();
        for name in ["picked", "bound-only"] {
            let mcp = svc
                .upsert_mcp_registry(
                    None,
                    name,
                    "sse",
                    "http://localhost/sse",
                    true,
                    false,
                    None,
                    "org",
                    None,
                    "all",
                    None,
                    "admin1",
                )
                .await
                .unwrap();
            svc.set_mcp_published(std::slice::from_ref(&mcp.id), true)
                .await
                .unwrap();
            ids.push(mcp.id);
        }
        svc.replace_mcp_selection("t1", "member1", &ids[..1]).await.unwrap();

        // The member's own runtime view is still just their selection.
        let runtime: Vec<_> = svc
            .runtime_mcp_registry("member1")
            .await
            .unwrap()
            .into_iter()
            .map(|r| r.id)
            .collect();
        assert_eq!(runtime, vec![ids[0].clone()]);
        // An employee bound to the unselected connector still gets it.
        let bound = svc.employee_bound_mcp_registry("member1", &ids[1..]).await.unwrap();
        assert_eq!(bound.len(), 1);
        assert_eq!(bound[0].id, ids[1]);
        let visible = svc
            .visible_employee_bound_mcp_registry("t1", "member1", &ids, &ids[1..])
            .await
            .unwrap();
        assert_eq!(visible.len(), 1);
        assert_eq!(visible[0].id, ids[1]);
        assert!(
            svc.visible_employee_bound_mcp_registry("t1", "member1", &ids, &[])
                .await
                .unwrap()
                .is_empty()
        );
        // Unknown ids are absent, and the ceiling is enforced.
        assert!(
            svc.employee_bound_mcp_registry("member1", &["nope".to_owned()])
                .await
                .unwrap()
                .is_empty()
        );
        let too_many: Vec<String> = (0..51).map(|i| format!("x{i}")).collect();
        assert!(svc.employee_bound_mcp_registry("member1", &too_many).await.is_err());
    }

    #[tokio::test]
    async fn runtime_bindings_enforce_consumption_acl_and_lifecycle_for_admin() {
        let svc = service().await;
        seed_org(&svc).await;
        let (open, restricted) = seed_two_skills(&svc).await;
        svc.set_skills_published(&[open.clone(), restricted.clone()], true)
            .await
            .unwrap();
        assert_eq!(
            svc.runtime_skills("admin1")
                .await
                .unwrap()
                .iter()
                .map(|s| &s.id)
                .collect::<Vec<_>>(),
            vec![&open]
        );
        svc.set_skills_published(std::slice::from_ref(&open), false)
            .await
            .unwrap();
        assert!(svc.runtime_skills("admin1").await.unwrap().is_empty());
        svc.set_skills_published(std::slice::from_ref(&open), true)
            .await
            .unwrap();
        svc.db
            .execute(
                "UPDATE one_skill_registry SET enabled = 0 WHERE id = ?",
                &db_params![&open],
            )
            .await
            .unwrap();
        assert!(svc.runtime_skills("admin1").await.unwrap().is_empty());
        svc.set_grants(std::sync::Arc::new(FixedGrants(crate::grants::ExtraGrants {
            restrictive: true,
            ..Default::default()
        })));
        assert!(svc.runtime_skills("admin1").await.unwrap().is_empty());
        let mcp = svc
            .upsert_mcp_registry(
                None,
                "execution",
                "sse",
                "http://localhost/sse",
                true,
                false,
                None,
                "org",
                None,
                "all",
                None,
                "admin1",
            )
            .await
            .unwrap();
        svc.set_mcp_published(&[mcp.id], true).await.unwrap();
        assert!(svc.runtime_mcp_registry("admin1").await.unwrap().is_empty());
        assert!(!svc.list_mcp_registry("admin1").await.unwrap().is_empty());
    }

    /// The invariant that makes wiring the matrix safe to ship: with no grant
    /// source at all, a member sees exactly what the `scope`/`visibility`
    /// predicate alone allowed. Every deployment that never opens the matrix
    /// stays on this path.
    #[tokio::test]
    async fn without_a_matrix_a_member_sees_only_what_visibility_allows() {
        let svc = service().await;
        seed_org(&svc).await;
        let (open, restricted) = seed_two_skills(&svc).await;

        let ids: Vec<_> = svc
            .list_skills("member1")
            .await
            .unwrap()
            .into_iter()
            .map(|s| s.id)
            .collect();
        assert!(ids.contains(&open), "an org-wide, all-visible skill stays reachable");
        assert!(!ids.contains(&restricted), "an admin-only skill stays hidden");
    }

    /// A grant reaches past `visibility = 'admin'` — the whole point of the
    /// matrix, and the thing the registries' own columns cannot express.
    #[tokio::test]
    async fn a_grant_reaches_an_otherwise_admin_only_skill() {
        let svc = service().await;
        seed_org(&svc).await;
        let (open, restricted) = seed_two_skills(&svc).await;
        svc.set_grants(std::sync::Arc::new(FixedGrants(crate::grants::ExtraGrants {
            restrictive: false,
            all: false,
            ids: vec![restricted.clone()],
        })));

        let ids: Vec<_> = svc
            .list_skills("member1")
            .await
            .unwrap()
            .into_iter()
            .map(|s| s.id)
            .collect();
        assert!(ids.contains(&restricted), "the granted skill becomes reachable");
        assert!(
            ids.contains(&open),
            "a grant adds; it must never take the baseline away"
        );
    }

    /// The gap this mode exists to close: an admin who grants a member exactly
    /// one skill reads that as a whitelist. Additively it is not one — the
    /// member still reaches every `visibility = 'all'` skill in their scopes.
    #[tokio::test]
    async fn restrictive_mode_makes_the_matrix_an_actual_whitelist() {
        let svc = service().await;
        seed_org(&svc).await;
        let (open, restricted) = seed_two_skills(&svc).await;
        svc.set_grants(std::sync::Arc::new(FixedGrants(crate::grants::ExtraGrants {
            restrictive: true,
            all: false,
            ids: vec![restricted.clone()],
        })));

        let ids: Vec<_> = svc
            .list_skills("member1")
            .await
            .unwrap()
            .into_iter()
            .map(|s| s.id)
            .collect();
        assert!(ids.contains(&restricted), "the granted skill is reachable");
        assert!(
            !ids.contains(&open),
            "an ungranted skill is NOT reachable, however permissive its own visibility"
        );
    }

    /// Opted in and granted nothing means nothing — the whole point of a
    /// whitelist, and the reason entering this mode must be explicit.
    #[tokio::test]
    async fn restrictive_mode_with_no_grants_reaches_nothing() {
        let svc = service().await;
        seed_org(&svc).await;
        let _ = seed_two_skills(&svc).await;
        svc.set_grants(std::sync::Arc::new(FixedGrants(crate::grants::ExtraGrants {
            restrictive: true,
            all: false,
            ids: Vec::new(),
        })));

        assert!(
            svc.list_skills("member1").await.unwrap().is_empty(),
            "a whitelist with nothing on it grants nothing"
        );
    }

    /// A wildcard under a whitelist still means "everything my scopes contain",
    /// not "every row in the table" — tenancy binds in both modes, because
    /// these registries have no tenant column of their own.
    #[tokio::test]
    async fn restrictive_mode_wildcard_still_respects_tenancy_and_visibility_widening() {
        let svc = service().await;
        seed_org(&svc).await;
        let (open, restricted) = seed_two_skills(&svc).await;
        svc.set_grants(std::sync::Arc::new(FixedGrants(crate::grants::ExtraGrants {
            restrictive: true,
            all: true,
            ids: Vec::new(),
        })));

        let ids: Vec<_> = svc
            .list_skills("member1")
            .await
            .unwrap()
            .into_iter()
            .map(|s| s.id)
            .collect();
        assert!(ids.contains(&open), "wildcard reaches the org-wide skill");
        assert!(
            ids.contains(&restricted),
            "wildcard reaches the admin-only one too, as it does additively"
        );
    }

    /// The default must stay bit-for-bit what it was: no source wired at all is
    /// the personal edition and every pre-matrix install, and it may not start
    /// hiding things.
    #[tokio::test]
    async fn with_no_grant_source_the_baseline_is_untouched() {
        let svc = service().await;
        seed_org(&svc).await;
        let (open, restricted) = seed_two_skills(&svc).await;

        let ids: Vec<_> = svc
            .list_skills("member1")
            .await
            .unwrap()
            .into_iter()
            .map(|s| s.id)
            .collect();
        assert!(ids.contains(&open), "the baseline still reaches org-wide skills");
        assert!(!ids.contains(&restricted), "and still hides admin-only ones");
    }

    /// A wildcard grant covers resources created after it was written, which is
    /// why it cannot be stored as an enumeration of ids.
    #[tokio::test]
    async fn a_wildcard_grant_covers_everything_including_later_rows() {
        let svc = service().await;
        seed_org(&svc).await;
        let (_open, restricted) = seed_two_skills(&svc).await;
        svc.set_grants(std::sync::Arc::new(FixedGrants(crate::grants::ExtraGrants {
            restrictive: false,
            all: true,
            ids: Vec::new(),
        })));

        let later = svc
            .upsert_skill(
                None,
                "added-later",
                "d",
                "c",
                true,
                false,
                "org",
                None,
                "admin",
                None,
                "admin1",
            )
            .await
            .unwrap();

        let ids: Vec<_> = svc
            .list_skills("member1")
            .await
            .unwrap()
            .into_iter()
            .map(|s| s.id)
            .collect();
        assert!(ids.contains(&restricted));
        assert!(
            ids.contains(&later.id),
            "a wildcard is not a snapshot of the ids that existed when it was granted"
        );
    }

    /// Insert a skill owned by ANOTHER project group, bypassing `upsert_skill`
    /// (whose `actor_can_touch_team` check correctly refuses to let a t1 admin
    /// create a t2-scoped row). This models the real state: t2's own admin
    /// created it.
    async fn seed_other_tenant_skill(svc: &DevopsService, id: &str, tenant: &str, visibility: &str) {
        sqlx::query(
            "INSERT INTO one_skill_registry \
                 (id, name, description, content, enabled, auto_active, scope, team_id, visibility, \
                  created_by, created_at, updated_at) \
             VALUES (?, ?, 'd', 'c', 1, 0, 'team', ?, ?, 'other-admin', 0, 0)",
        )
        .bind(id)
        .bind(id)
        .bind(tenant)
        .bind(visibility)
        .execute(svc.db.sqlite())
        .await
        .unwrap();
    }

    /// A grant widens VISIBILITY, never TENANCY. These three registries have no
    /// `tenant_id` column, so the scope clause is their only tenant dimension —
    /// a wildcard that collapsed the whole predicate to `OR 1 = 1` would hand
    /// one project group's members another group's rows.
    #[tokio::test]
    async fn a_wildcard_grant_does_not_reach_another_tenants_rows() {
        let svc = service().await;
        seed_org(&svc).await;
        let (_open, restricted) = seed_two_skills(&svc).await;
        seed_other_tenant_skill(&svc, "t2-skill", "t2", "all").await;
        svc.set_grants(std::sync::Arc::new(FixedGrants(crate::grants::ExtraGrants {
            restrictive: false,
            all: true,
            ids: Vec::new(),
        })));

        let ids: Vec<_> = svc
            .list_skills("member1")
            .await
            .unwrap()
            .into_iter()
            .map(|s| s.id)
            .collect();

        // The wildcard still does its job inside the viewer's own scopes.
        assert!(
            ids.contains(&restricted),
            "a wildcard must still reach admin-only rows in the viewer's own scope"
        );
        // ...but never crosses into another project group.
        assert!(
            !ids.contains(&"t2-skill".to_owned()),
            "a wildcard grant must not reach another tenant's team-scoped rows"
        );
    }

    /// Same boundary for an explicitly-granted id: `grant_resource` cannot
    /// verify (across a crate boundary) that a granted resource belongs to the
    /// granting tenant, so the read path has to hold the line.
    #[tokio::test]
    async fn an_explicit_grant_does_not_reach_another_tenants_row() {
        let svc = service().await;
        seed_org(&svc).await;
        seed_other_tenant_skill(&svc, "t2-skill", "t2", "admin").await;
        svc.set_grants(std::sync::Arc::new(FixedGrants(crate::grants::ExtraGrants {
            restrictive: false,
            all: false,
            ids: vec!["t2-skill".to_owned()],
        })));

        let ids: Vec<_> = svc
            .list_skills("member1")
            .await
            .unwrap()
            .into_iter()
            .map(|s| s.id)
            .collect();
        assert!(
            !ids.contains(&"t2-skill".to_owned()),
            "an explicit grant must not reach another tenant's row even when the id matches"
        );
    }

    /// An empty answer must not be read as "deny everything" — that inversion
    /// would empty every member's registry the moment the matrix went live.
    #[tokio::test]
    async fn an_empty_grant_answer_changes_nothing() {
        let svc = service().await;
        seed_org(&svc).await;
        let (open, restricted) = seed_two_skills(&svc).await;
        svc.set_grants(std::sync::Arc::new(FixedGrants(crate::grants::ExtraGrants::default())));

        let ids: Vec<_> = svc
            .list_skills("member1")
            .await
            .unwrap()
            .into_iter()
            .map(|s| s.id)
            .collect();
        assert!(ids.contains(&open), "no grants is not the same as no access");
        assert!(!ids.contains(&restricted));
    }

    #[tokio::test]
    async fn audit_writes_when_table_present_and_skips_when_absent() {
        let svc = service().await;

        // Standalone: one_audit_logs table absent → silent no-op, no panic.
        svc.audit("default", "u1", "devops.skill.upsert", Some("s1"), None)
            .await;

        // Enterprise: table present → the action is recorded. Schema mirrors
        // one-org migration 001 + 014 (latency_ms / result).
        sqlx::raw_sql(
            "CREATE TABLE one_audit_logs (id TEXT PRIMARY KEY, tenant_id TEXT NOT NULL, user_id TEXT, username TEXT, action TEXT NOT NULL, resource TEXT, ip_address TEXT, user_agent TEXT, created_at INTEGER NOT NULL, latency_ms INTEGER, result TEXT NOT NULL DEFAULT 'success');",
        )
        .execute(svc.db.sqlite())
        .await
        .unwrap();
        svc.audit("t1", "admin1", "devops.skill.delete", Some("s2"), Some(3))
            .await;
        svc.audit_failure("t1", "admin1", "devops.market.sync", Some("src1"), Some(120))
            .await;
        let (count, latency): (i64, Option<i64>) =
            sqlx::query_as("SELECT COUNT(*), MAX(latency_ms) FROM one_audit_logs WHERE action = 'devops.skill.delete'")
                .fetch_one(svc.db.sqlite())
                .await
                .unwrap();
        assert_eq!(count, 1);
        assert_eq!(latency, Some(3));
        let failed: String =
            sqlx::query_scalar("SELECT result FROM one_audit_logs WHERE action = 'devops.market.sync'")
                .fetch_one(svc.db.sqlite())
                .await
                .unwrap();
        assert_eq!(failed, "failure");
    }

    #[tokio::test]
    async fn registry_names_must_be_unique() {
        let svc = service().await;
        svc.upsert_skill(None, "review", "d", "c", true, false, "org", None, "all", None, "u1")
            .await
            .unwrap();
        // Same name, different (new) record → rejected.
        let err = svc
            .upsert_skill(None, "review", "d2", "c2", true, false, "org", None, "all", None, "u1")
            .await
            .unwrap_err();
        assert_eq!(err.code(), "BAD_REQUEST");
        // Updating the existing record keeps its own name → allowed.
        let first = svc.list_skills("u1").await.unwrap().pop().unwrap();
        svc.upsert_skill(
            Some(&first.id),
            "review",
            "d3",
            "c3",
            false,
            true,
            "org",
            None,
            "all",
            None,
            "u1",
        )
        .await
        .unwrap();

        svc.upsert_mcp_registry(
            None,
            "search",
            "sse",
            "https://a/sse",
            true,
            false,
            None,
            "org",
            None,
            "all",
            None,
            "u1",
        )
        .await
        .unwrap();
        let err = svc
            .upsert_mcp_registry(
                None,
                "search",
                "sse",
                "https://b/sse",
                true,
                false,
                None,
                "org",
                None,
                "all",
                None,
                "u1",
            )
            .await
            .unwrap_err();
        assert_eq!(err.code(), "BAD_REQUEST");
    }

    #[tokio::test]
    async fn claim_for_dispatch_is_won_once_then_blocks_and_ignores_non_predev() {
        let svc = service().await;
        let req = svc
            .create_requirement(
                "t1",
                "u1",
                Some("Alice"),
                CreateRequirementInput {
                    subject: "派活抢占".into(),
                    ..Default::default()
                },
            )
            .await
            .unwrap();

        // First claim on a fresh (backlog) requirement wins and advances status.
        assert!(svc.claim_requirement_for_dispatch("t1", &req.id).await.unwrap());
        assert_eq!(
            svc.get_requirement_row("t1", &req.id).await.unwrap().status,
            "developing"
        );

        // Second claim loses — the requirement is no longer in a pre-dev status,
        // so a concurrent dispatch/autopilot can't fire a duplicate run.
        assert!(!svc.claim_requirement_for_dispatch("t1", &req.id).await.unwrap());

        // A requirement already past pre-dev is likewise not claimable here.
        let planning = svc
            .create_requirement(
                "t1",
                "u1",
                Some("Alice"),
                CreateRequirementInput {
                    subject: "P".into(),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        svc.update_requirement(
            "t1",
            &planning.id,
            UpdateRequirementInput {
                status: Some("planning".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert!(svc.claim_requirement_for_dispatch("t1", &planning.id).await.unwrap());
        assert!(!svc.claim_requirement_for_dispatch("t1", &planning.id).await.unwrap());
    }

    #[tokio::test]
    async fn requirement_crud_and_tree_nesting() {
        let svc = service().await;
        let epic = svc
            .create_requirement(
                "t1",
                "u1",
                Some("Alice"),
                CreateRequirementInput {
                    kind: Some("epic".into()),
                    subject: "Big epic".into(),
                    priority: Some("high".into()),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        let story = svc
            .create_requirement(
                "t1",
                "u1",
                Some("Alice"),
                CreateRequirementInput {
                    parent_id: Some(epic.id.clone()),
                    kind: Some("story".into()),
                    subject: "Child story".into(),
                    ..Default::default()
                },
            )
            .await
            .unwrap();

        let tree = svc.requirements_tree("t1").await.unwrap();
        assert_eq!(tree.len(), 1);
        assert_eq!(tree[0].id, epic.id);
        assert_eq!(tree[0].children.len(), 1);
        assert_eq!(tree[0].children[0].id, story.id);

        svc.update_requirement(
            "t1",
            &story.id,
            UpdateRequirementInput {
                status: Some("developing".into()),
                assigned_to: Some(Some("agent-1".into())),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        let tree = svc.requirements_tree("t1").await.unwrap();
        assert_eq!(tree[0].children[0].status, "developing");
        assert_eq!(tree[0].children[0].assigned_to.as_deref(), Some("agent-1"));

        // Deleting the epic removes the subtree.
        svc.delete_requirement("t1", &epic.id).await.unwrap();
        assert!(svc.requirements_tree("t1").await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn autopilot_flag_persists_and_toggles() {
        let svc = service().await;
        let req = svc
            .create_requirement(
                "t1",
                "u1",
                Some("Alice"),
                CreateRequirementInput {
                    subject: "auto".into(),
                    autopilot: Some(true),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert!(req.autopilot);
        // Default is off.
        let plain = svc
            .create_requirement(
                "t1",
                "u1",
                None,
                CreateRequirementInput {
                    subject: "manual".into(),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert!(!plain.autopilot);

        // Toggling other fields leaves autopilot untouched; explicit toggle flips it.
        svc.update_requirement(
            "t1",
            &req.id,
            UpdateRequirementInput {
                priority: Some("high".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        svc.update_requirement(
            "t1",
            &req.id,
            UpdateRequirementInput {
                autopilot: Some(false),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        let tree = svc.requirements_tree("t1").await.unwrap();
        let refreshed = tree.iter().find(|r| r.id == req.id).unwrap();
        assert!(!refreshed.autopilot);
        assert_eq!(refreshed.priority, "high");
    }

    #[tokio::test]
    async fn requirement_validation_rejects_bad_values() {
        let svc = service().await;
        let err = svc
            .create_requirement(
                "t1",
                "u1",
                None,
                CreateRequirementInput {
                    subject: "  ".into(),
                    ..Default::default()
                },
            )
            .await
            .unwrap_err();
        assert!(matches!(err, DevopsError::BadRequest(_)));

        let req = svc
            .create_requirement(
                "t1",
                "u1",
                None,
                CreateRequirementInput {
                    subject: "ok".into(),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        let err = svc
            .update_requirement(
                "t1",
                &req.id,
                UpdateRequirementInput {
                    status: Some("nonsense".into()),
                    ..Default::default()
                },
            )
            .await
            .unwrap_err();
        assert!(matches!(err, DevopsError::BadRequest(_)));
        let err = svc
            .update_requirement(
                "t1",
                &req.id,
                UpdateRequirementInput {
                    parent_id: Some(Some(req.id.clone())),
                    ..Default::default()
                },
            )
            .await
            .unwrap_err();
        assert!(matches!(err, DevopsError::BadRequest(_)));
    }

    #[tokio::test]
    async fn comments_roundtrip() {
        let svc = service().await;
        let req = svc
            .create_requirement(
                "t1",
                "u1",
                Some("Alice"),
                CreateRequirementInput {
                    subject: "with comments".into(),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        svc.create_comment("t1", &req.id, "u1", "Alice", "first!")
            .await
            .unwrap();
        let comments = svc.list_comments("t1", &req.id).await.unwrap();
        assert_eq!(comments.len(), 1);
        assert_eq!(comments[0].body, "first!");
        assert_eq!(comments[0].author_type, "user");

        let err = svc
            .create_comment("t1", &req.id, "u1", "Alice", "  ")
            .await
            .unwrap_err();
        assert!(matches!(err, DevopsError::BadRequest(_)));
        let err = svc.list_comments("t1", "missing").await.unwrap_err();
        assert!(matches!(err, DevopsError::NotFound(_)));
    }

    #[tokio::test]
    async fn user_org_role_standalone_and_enterprise() {
        let svc = service().await;

        // Standalone: one_user_org table never created (one-org not initialized)
        // -> None, and registry writes stay owner-open.
        assert_eq!(svc.user_org_role("u1").await.unwrap(), None);

        // Enterprise: role rows resolve, distinguishing member from admin.
        // Phase 2: `user_org_role` scopes to the active tenant, so the
        // cross-crate `one_active_tenant` table must exist too (empty is fine).
        sqlx::raw_sql(
            "CREATE TABLE one_user_org (user_id TEXT NOT NULL, tenant_id TEXT NOT NULL, role TEXT NOT NULL DEFAULT 'member', created_at INTEGER NOT NULL DEFAULT 0, updated_at INTEGER NOT NULL DEFAULT 0, PRIMARY KEY (user_id, tenant_id));
             CREATE TABLE one_active_tenant (user_id TEXT PRIMARY KEY, tenant_id TEXT NOT NULL, updated_at INTEGER NOT NULL DEFAULT 0);
             INSERT INTO one_user_org (user_id, tenant_id, role) VALUES ('member1', 't1', 'member');
             INSERT INTO one_user_org (user_id, tenant_id, role) VALUES ('admin1', 't1', 'org_admin');",
        )
        .execute(svc.db.sqlite())
        .await
        .unwrap();
        assert_eq!(svc.user_org_role("member1").await.unwrap().as_deref(), Some("member"));
        assert_eq!(svc.user_org_role("admin1").await.unwrap().as_deref(), Some("org_admin"));
        assert_eq!(svc.user_org_role("stranger").await.unwrap(), None);
    }

    #[tokio::test]
    async fn machine_blocked_standalone_no_row_and_blocked() {
        let svc = service().await;

        // Standalone: one_runtime_nodes (and one_active_tenant) never created
        // -> false, never an error (C1-2).
        assert!(!svc.machine_blocked("u1", Some("m1")).await.unwrap());

        sqlx::raw_sql(
            "CREATE TABLE one_active_tenant (user_id TEXT PRIMARY KEY, tenant_id TEXT NOT NULL, updated_at INTEGER NOT NULL DEFAULT 0);
             CREATE TABLE one_runtime_nodes (id TEXT PRIMARY KEY, tenant_id TEXT NOT NULL, user_id TEXT NOT NULL, machine_id TEXT NOT NULL, status TEXT NOT NULL DEFAULT 'approved');
             INSERT INTO one_active_tenant (user_id, tenant_id) VALUES ('member1', 't1');
             INSERT INTO one_runtime_nodes (id, tenant_id, user_id, machine_id, status) VALUES \
                ('n1', 't1', 'member1', 'blocked-machine', 'blocked'), \
                ('n2', 't1', 'member1', 'approved-machine', 'approved');",
        )
        .execute(svc.db.sqlite())
        .await
        .unwrap();

        assert!(svc.machine_blocked("member1", Some("blocked-machine")).await.unwrap());
        assert!(!svc.machine_blocked("member1", Some("approved-machine")).await.unwrap());
        // Never heartbeat -> false, not an error.
        assert!(
            !svc.machine_blocked("member1", Some("never-seen-machine"))
                .await
                .unwrap()
        );

        // No `x-dream-machine-id` at all. This user HAS a blocked node, and
        // the request cannot show it is not that node — refuse. Passing it
        // through is what made the block advisory: a client that stops
        // identifying itself was never blocked, and the real client omits the
        // header whenever its own machine-id lookup times out.
        assert!(svc.machine_blocked("member1", None).await.unwrap());
    }

    /// The other half, and the one that decides the blast radius: an
    /// unidentified caller is only refused when there is something to enforce.
    /// A member with nothing blocked keeps working exactly as before, so no
    /// older client breaks unless an administrator deliberately blocked one of
    /// that member's machines.
    #[tokio::test]
    async fn an_unidentified_caller_is_allowed_when_this_member_has_no_blocked_node() {
        let svc = service().await;
        sqlx::raw_sql(
            "CREATE TABLE one_active_tenant (user_id TEXT PRIMARY KEY, tenant_id TEXT NOT NULL, updated_at INTEGER NOT NULL DEFAULT 0);
             CREATE TABLE one_runtime_nodes (id TEXT PRIMARY KEY, tenant_id TEXT NOT NULL, user_id TEXT NOT NULL, machine_id TEXT NOT NULL, status TEXT NOT NULL DEFAULT 'approved');
             INSERT INTO one_active_tenant (user_id, tenant_id) VALUES ('member1', 't1');
             INSERT INTO one_runtime_nodes (id, tenant_id, user_id, machine_id, status) VALUES                 ('n1', 't1', 'member1', 'approved-machine', 'approved');",
        )
        .execute(svc.db.sqlite())
        .await
        .unwrap();

        assert!(!svc.machine_blocked("member1", None).await.unwrap());
        assert!(!svc.machine_blocked("member1", Some("approved-machine")).await.unwrap());
    }

    /// Seed a two-group enterprise: memberA∈Group A, memberB∈Group B, admin1 is
    /// org_admin. Shared by the P0-4 read-ACL tests.
    async fn seed_two_group_enterprise(svc: &DevopsService) {
        sqlx::raw_sql(
            "CREATE TABLE one_tenants (id TEXT PRIMARY KEY, name TEXT NOT NULL, created_at INTEGER NOT NULL DEFAULT 0);
             CREATE TABLE one_user_org (user_id TEXT NOT NULL, tenant_id TEXT NOT NULL, role TEXT NOT NULL DEFAULT 'member', created_at INTEGER NOT NULL DEFAULT 0, updated_at INTEGER NOT NULL DEFAULT 0, PRIMARY KEY (user_id, tenant_id));
             CREATE TABLE one_active_tenant (user_id TEXT PRIMARY KEY, tenant_id TEXT NOT NULL, updated_at INTEGER NOT NULL DEFAULT 0);
             INSERT INTO one_tenants (id, name) VALUES ('tA', 'Group A'), ('tB', 'Group B');
             INSERT INTO one_user_org (user_id, tenant_id, role) VALUES ('memberA', 'tA', 'member'), ('memberB', 'tB', 'member'), ('admin1', 'tA', 'org_admin'), ('admin2', 'tB', 'org_admin');
             INSERT INTO one_active_tenant (user_id, tenant_id) VALUES ('memberA', 'tA'), ('memberB', 'tB'), ('admin1', 'tA'), ('admin2', 'tB');",
        )
        .execute(svc.db.sqlite())
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn registry_read_acl_filters_by_team_and_role() {
        let svc = service().await;
        seed_two_group_enterprise(&svc).await;

        // Four resources per registry: org-wide, Group-A-only, Group-B-only,
        // and admin-only (org-wide but visibility='admin'). Each team's own
        // admin authors its team-scoped resource — admin1 (org_admin of tA
        // only) creating a tB-scoped resource is exactly the cross-tenant
        // write the ownership check exists to reject, so admin2 (tB's admin)
        // creates that one instead.
        for (name, scope, team, vis, author) in [
            ("org-skill", "org", None, "all", "admin1"),
            ("a-skill", "team", Some("tA"), "all", "admin1"),
            ("b-skill", "team", Some("tB"), "all", "admin2"),
            ("secret-skill", "org", None, "admin", "admin1"),
        ] {
            svc.upsert_skill(None, name, "", "", true, false, scope, team, vis, None, author)
                .await
                .unwrap();
        }
        for (name, scope, team, vis, author) in [
            ("org-mcp", "org", None, "all", "admin1"),
            ("a-mcp", "team", Some("tA"), "all", "admin1"),
            ("b-mcp", "team", Some("tB"), "all", "admin2"),
            ("secret-mcp", "org", None, "admin", "admin1"),
        ] {
            svc.upsert_mcp_registry(
                None,
                name,
                "sse",
                "https://x/sse",
                true,
                false,
                None,
                scope,
                team,
                vis,
                None,
                author,
            )
            .await
            .unwrap();
        }
        for (title, scope, team, vis, author) in [
            ("org-doc", "org", None, "all", "admin1"),
            ("a-doc", "team", Some("tA"), "all", "admin1"),
            ("b-doc", "team", Some("tB"), "all", "admin2"),
            ("secret-doc", "org", None, "admin", "admin1"),
        ] {
            svc.register_rag_document(title, None, None, None, scope, team, vis, author, None)
                .await
                .unwrap();
        }

        // memberA (Group A): org + Group-A only; never Group B, never admin-only.
        let a_skills: Vec<String> = svc
            .list_skills("memberA")
            .await
            .unwrap()
            .into_iter()
            .map(|s| s.name)
            .collect();
        assert_eq!(a_skills.len(), 2, "memberA sees org + Group A skills");
        assert!(a_skills.contains(&"org-skill".to_string()));
        assert!(a_skills.contains(&"a-skill".to_string()));
        assert!(
            !a_skills.contains(&"b-skill".to_string()),
            "Group B hidden from memberA"
        );
        assert!(
            !a_skills.contains(&"secret-skill".to_string()),
            "admin-only hidden from member"
        );
        assert_eq!(svc.list_mcp_registry("memberA").await.unwrap().len(), 2);
        assert_eq!(svc.list_rag_documents("memberA").await.unwrap().len(), 2);

        // memberB (Group B): org + Group-B only.
        let b_skills: Vec<String> = svc
            .list_skills("memberB")
            .await
            .unwrap()
            .into_iter()
            .map(|s| s.name)
            .collect();
        assert_eq!(b_skills.len(), 2);
        assert!(b_skills.contains(&"b-skill".to_string()));
        assert!(!b_skills.contains(&"a-skill".to_string()));
        assert_eq!(svc.list_mcp_registry("memberB").await.unwrap().len(), 2);
        assert_eq!(svc.list_rag_documents("memberB").await.unwrap().len(), 2);

        // admin1 (org_admin) sees everything, including both groups + admin-only.
        assert_eq!(svc.list_skills("admin1").await.unwrap().len(), 4);
        assert_eq!(svc.list_mcp_registry("admin1").await.unwrap().len(), 4);
        assert_eq!(svc.list_rag_documents("admin1").await.unwrap().len(), 4);

        // Standalone/personal owner (no one_user_org row) sees everything too —
        // the machine owner is never filtered (red line).
        assert_eq!(svc.list_skills("nobody").await.unwrap().len(), 4);
        assert_eq!(svc.list_rag_documents("nobody").await.unwrap().len(), 4);
    }

    #[tokio::test]
    async fn search_rag_visibility_join_scopes_documents_to_viewer() {
        // search_rag's embedding call needs a live endpoint, so exercise its ACL
        // predicate directly: run the exact `d.`-qualified join filter it builds
        // and assert which documents a member can retrieve chunks from.
        let svc = service().await;
        seed_two_group_enterprise(&svc).await;
        // Each team's own admin authors its team-scoped document — see the
        // identical comment in `registry_read_acl_filters_by_team_and_role`.
        for (title, scope, team, vis, author) in [
            ("org-doc", "org", None, "all", "admin1"),
            ("a-doc", "team", Some("tA"), "all", "admin1"),
            ("b-doc", "team", Some("tB"), "all", "admin2"),
            ("secret-doc", "org", None, "admin", "admin1"),
        ] {
            let doc = svc
                .register_rag_document(title, None, None, None, scope, team, vis, author, None)
                .await
                .unwrap();
            sqlx::query("INSERT INTO one_rag_chunks (id, document_id, chunk_index, content, embedding, created_at) VALUES (?, ?, 0, ?, ?, 0)")
                .bind(new_id("chunk"))
                .bind(&doc.id)
                .bind(format!("{title} body"))
                .bind(Vec::<u8>::new())
                .execute(svc.db.sqlite())
                .await
                .unwrap();
        }

        let sql = format!(
            "SELECT d.title FROM one_rag_chunks c JOIN one_rag_documents d ON d.id = c.document_id WHERE {}",
            DevopsService::member_visibility_where("d.")
        );
        let titles: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
            .bind("memberA")
            .fetch_all(svc.db.sqlite())
            .await
            .unwrap();
        assert_eq!(titles.len(), 2, "memberA retrieves only org + Group A chunks");
        assert!(titles.contains(&"org-doc".to_string()));
        assert!(titles.contains(&"a-doc".to_string()));
        assert!(!titles.contains(&"b-doc".to_string()));
        assert!(!titles.contains(&"secret-doc".to_string()));
    }

    #[tokio::test]
    async fn filter_rag_matches_draft_body_and_chunks_without_leaking_private_documents() {
        let svc = service().await;
        seed_two_group_enterprise(&svc).await;
        for (title, scope, author) in [
            ("Draft", "personal", "memberA"),
            ("Secret", "personal", "memberB"),
            ("Extracted", "org", "admin1"),
        ] {
            let doc = svc
                .register_rag_document(title, None, None, None, scope, None, "all", author, None)
                .await
                .unwrap();
            if title == "Extracted" {
                sqlx::query("INSERT INTO one_rag_chunks (id, document_id, chunk_index, content, embedding, created_at) VALUES (?, ?, 0, ?, ?, 0)")
                    .bind(new_id("chunk")).bind(&doc.id).bind("正文独有 KEY_100%")
                    .bind(Vec::<u8>::new()).execute(svc.db.sqlite()).await.unwrap();
            } else {
                svc.set_document_content(author, &doc.id, "正文独有 KEY_100%")
                    .await
                    .unwrap();
            }
        }
        let matches = svc.filter_rag_documents("memberA", "正文独有").await.unwrap();
        assert_eq!(matches.len(), 2);
        assert!(!matches.iter().any(|doc| doc.title == "Secret"));
        assert_eq!(svc.filter_rag_documents("admin1", "正文独有").await.unwrap().len(), 1);
        assert_eq!(svc.filter_rag_documents("memberA", "key_100%").await.unwrap().len(), 2);
        assert!(svc.filter_rag_documents("memberA", "missing").await.unwrap().is_empty());
        assert_eq!(svc.filter_rag_documents("memberA", "  ").await.unwrap().len(), 2);
        assert_eq!(svc.filter_rag_documents("memberA", "draft").await.unwrap().len(), 1);
        let extracted = svc
            .list_rag_documents("admin1")
            .await
            .unwrap()
            .into_iter()
            .find(|doc| doc.title == "Extracted")
            .unwrap();
        svc.set_document_content("admin1", &extracted.id, "Revised current body")
            .await
            .unwrap();
        assert_eq!(svc.filter_rag_documents("memberA", "正文独有").await.unwrap().len(), 1);
        assert_eq!(
            svc.filter_rag_documents("memberA", "Revised current")
                .await
                .unwrap()
                .len(),
            1
        );
    }

    #[tokio::test]
    async fn personal_rag_documents_are_private_to_their_author() {
        let svc = service().await;
        seed_two_group_enterprise(&svc).await;
        svc.register_rag_document("org-doc", None, None, None, "org", None, "all", "admin1", None)
            .await
            .unwrap();
        // Whatever ACL a caller passes, a personal document carries none.
        let mine = svc
            .register_rag_document(
                "a-notes",
                None,
                None,
                None,
                "personal",
                Some("tB"),
                "admin",
                "memberA",
                None,
            )
            .await
            .unwrap();
        assert_eq!(mine.scope, "personal");
        assert_eq!(mine.team_id, None);
        assert_eq!(mine.visibility, "all");
        svc.register_rag_document("b-notes", None, None, None, "personal", None, "all", "memberB", None)
            .await
            .unwrap();

        let titles = |docs: Vec<RagDocumentDto>| -> Vec<String> { docs.into_iter().map(|d| d.title).collect() };
        let a = titles(svc.list_rag_documents("memberA").await.unwrap());
        assert_eq!(
            a.len(),
            2,
            "memberA sees the company document and their own notes: {a:?}"
        );
        assert!(a.contains(&"org-doc".to_string()) && a.contains(&"a-notes".to_string()));
        let b = titles(svc.list_rag_documents("memberB").await.unwrap());
        assert!(b.contains(&"b-notes".to_string()) && !b.contains(&"a-notes".to_string()));
        // An administrator sees what was distributed, not members' private notes.
        let admin = titles(svc.list_rag_documents("admin1").await.unwrap());
        assert_eq!(admin, vec!["org-doc".to_string()]);
    }

    #[tokio::test]
    async fn search_acl_includes_own_personal_documents_and_excludes_others() {
        let svc = service().await;
        seed_two_group_enterprise(&svc).await;
        for (title, scope, author) in [
            ("org-doc", "org", "admin1"),
            ("a-notes", "personal", "memberA"),
            ("b-notes", "personal", "memberB"),
            ("admin-notes", "personal", "admin1"),
        ] {
            let doc = svc
                .register_rag_document(title, None, None, None, scope, None, "all", author, None)
                .await
                .unwrap();
            sqlx::query("INSERT INTO one_rag_chunks (id, document_id, chunk_index, content, embedding, created_at) VALUES (?, ?, 0, ?, ?, 0)")
                .bind(new_id("chunk"))
                .bind(&doc.id)
                .bind(format!("{title} body"))
                .bind(Vec::<u8>::new())
                .execute(svc.db.sqlite())
                .await
                .unwrap();
        }
        let titles_for = |viewer: &'static str, member: bool| {
            let svc = &svc;
            async move {
                let member_part =
                    member.then(|| (DevopsService::member_visibility_where("d."), vec![viewer.to_owned()]));
                let (predicate, binds) = DevopsService::rag_search_acl(viewer, member_part);
                let sql = format!(
                    "SELECT d.title FROM one_rag_chunks c JOIN one_rag_documents d ON d.id = c.document_id WHERE {}",
                    predicate.unwrap()
                );
                let mut q = sqlx::query_scalar::<_, String>(sqlx::AssertSqlSafe(sql.as_str()));
                for bind in &binds {
                    q = q.bind(bind);
                }
                let mut titles = q.fetch_all(svc.db.sqlite()).await.unwrap();
                titles.sort();
                titles
            }
        };

        assert_eq!(titles_for("memberA", true).await, vec!["a-notes", "org-doc"]);
        assert_eq!(titles_for("memberB", true).await, vec!["b-notes", "org-doc"]);
        assert_eq!(titles_for("admin1", false).await, vec!["admin-notes", "org-doc"]);
    }

    #[tokio::test]
    async fn members_change_only_their_own_rag_documents() {
        let svc = service().await;
        seed_two_group_enterprise(&svc).await;
        let company = svc
            .register_rag_document("org-doc", None, None, None, "org", None, "all", "admin1", None)
            .await
            .unwrap();
        let mine = svc
            .register_rag_document("a-notes", None, None, None, "personal", None, "all", "memberA", None)
            .await
            .unwrap();

        svc.assert_rag_writable("memberA", &mine.id).await.unwrap();
        svc.assert_rag_writable("admin1", &company.id).await.unwrap();

        let denied = svc.assert_rag_writable("memberA", &company.id).await.unwrap_err();
        assert!(
            matches!(&denied, DevopsError::Forbidden(m) if m.contains("distributed by the administrator")),
            "{denied:?}"
        );
        // Not even an administrator edits another member's private document.
        let denied = svc.assert_rag_writable("admin1", &mine.id).await.unwrap_err();
        assert!(
            matches!(&denied, DevopsError::Forbidden(m) if m.contains("private document")),
            "{denied:?}"
        );
        let denied = svc.assert_rag_writable("memberB", &mine.id).await.unwrap_err();
        assert!(matches!(denied, DevopsError::Forbidden(_)));
        let missing = svc.assert_rag_writable("memberA", "orag_nope").await.unwrap_err();
        assert!(matches!(missing, DevopsError::NotFound(_)));
    }

    #[tokio::test]
    async fn free_tier_company_cannot_write_team_scoped_or_admin_only() {
        let svc = service().await;
        seed_two_group_enterprise(&svc).await;
        // Install billing + put admin1's company on the free tier.
        sqlx::raw_sql(
            "CREATE TABLE one_enterprise_members (user_id TEXT PRIMARY KEY, enterprise_id TEXT NOT NULL, role TEXT);
             CREATE TABLE one_enterprise_license (enterprise_id TEXT PRIMARY KEY, tier TEXT NOT NULL, seat_limit INTEGER, expires_at INTEGER, updated_at INTEGER);
             INSERT INTO one_enterprise_members (user_id, enterprise_id, role) VALUES ('admin1', 'ent1', 'admin');
             INSERT INTO one_enterprise_license (enterprise_id, tier, updated_at) VALUES ('ent1', 'free', 0);",
        )
        .execute(svc.db.sqlite())
        .await
        .unwrap();

        // Free tier: team scope + admin-only visibility are both gated.
        let err = svc
            .upsert_skill(
                None,
                "s",
                "",
                "",
                true,
                false,
                "team",
                Some("tA"),
                "all",
                None,
                "admin1",
            )
            .await
            .unwrap_err();
        assert_eq!(err.code(), "FORBIDDEN");
        let err = svc
            .upsert_skill(None, "s2", "", "", true, false, "org", None, "admin", None, "admin1")
            .await
            .unwrap_err();
        assert_eq!(err.code(), "FORBIDDEN");
        // Plain org/all still works on free tier.
        svc.upsert_skill(None, "s3", "", "", true, false, "org", None, "all", None, "admin1")
            .await
            .unwrap();

        // A SQL-only tier change is unsigned and must not unlock paid scope.
        sqlx::query("UPDATE one_enterprise_license SET tier = 'enterprise' WHERE enterprise_id = 'ent1'")
            .execute(svc.db.sqlite())
            .await
            .unwrap();
        let err = svc
            .upsert_skill(
                None,
                "s4",
                "",
                "",
                true,
                false,
                "team",
                Some("tA"),
                "admin",
                None,
                "admin1",
            )
            .await
            .unwrap_err();
        assert_eq!(err.code(), "FORBIDDEN");
    }

    #[tokio::test]
    async fn registry_write_rejects_invalid_scope_or_unknown_group() {
        let svc = service().await;
        seed_two_group_enterprise(&svc).await;

        // Unknown project group.
        let err = svc
            .upsert_skill(
                None,
                "s",
                "",
                "",
                true,
                false,
                "team",
                Some("ghost"),
                "all",
                None,
                "admin1",
            )
            .await
            .unwrap_err();
        assert_eq!(err.code(), "BAD_REQUEST");

        // team scope without a team_id.
        let err = svc
            .upsert_skill(None, "s2", "", "", true, false, "team", None, "all", None, "admin1")
            .await
            .unwrap_err();
        assert_eq!(err.code(), "BAD_REQUEST");

        // Bad scope / visibility values.
        assert_eq!(
            svc.upsert_skill(None, "s3", "", "", true, false, "planet", None, "all", None, "admin1")
                .await
                .unwrap_err()
                .code(),
            "BAD_REQUEST"
        );
        assert_eq!(
            svc.register_rag_document("d", None, None, None, "org", None, "secret", "admin1", None)
                .await
                .unwrap_err()
                .code(),
            "BAD_REQUEST"
        );

        // A valid team-scoped write to an existing group succeeds and persists.
        let ok = svc
            .upsert_skill(
                None,
                "s4",
                "",
                "",
                true,
                false,
                "team",
                Some("tA"),
                "admin",
                None,
                "admin1",
            )
            .await
            .unwrap();
        assert_eq!(ok.scope, "team");
        assert_eq!(ok.team_id.as_deref(), Some("tA"));
        assert_eq!(ok.visibility, "admin");
    }

    /// An admin of one project group must not be able to delete, edit, or
    /// re-scope another project group's team-distributed skill/MCP/RAG
    /// document just by knowing its id — `require_registry_admin` (routes.rs)
    /// only confirms "admin of *some* group", not "admin of *this* group's
    /// resource", and the write path used to stop there.
    #[tokio::test]
    async fn company_admin_can_manage_same_company_groups_but_not_another_company() {
        let svc = service().await;
        seed_two_group_enterprise(&svc).await;
        sqlx::raw_sql("CREATE TABLE one_enterprise_members (user_id TEXT PRIMARY KEY, enterprise_id TEXT, role TEXT);
            INSERT INTO one_enterprise_members VALUES ('admin1','companyA','member'),('admin2','companyA','admin'),('other','companyB','admin');
            INSERT INTO one_user_org (user_id,tenant_id,role,created_at,updated_at) VALUES ('other','tC','org_admin',0,0);")
            .execute(svc.db.sqlite()).await.unwrap();
        assert!(svc.actor_can_touch_team("admin2", Some("tA")).await.unwrap());
        assert!(!svc.actor_can_touch_team("admin1", Some("tB")).await.unwrap());
        assert!(!svc.actor_can_touch_team("admin2", Some("tC")).await.unwrap());
    }

    #[tokio::test]
    async fn registry_write_is_rejected_across_project_groups() {
        let svc = service().await;
        // admin2 (org_admin of Group B, active tenant tB) is the cross-group
        // attacker this test exists for — `seed_two_group_enterprise` sets
        // it up.
        seed_two_group_enterprise(&svc).await;

        let skill = svc
            .upsert_skill(
                None,
                "a-only-skill",
                "d",
                "c",
                true,
                false,
                "team",
                Some("tA"),
                "all",
                None,
                "admin1",
            )
            .await
            .unwrap();
        let mcp = svc
            .upsert_mcp_registry(
                None,
                "a-only-mcp",
                "sse",
                "https://a/sse",
                true,
                false,
                None,
                "team",
                Some("tA"),
                "all",
                None,
                "admin1",
            )
            .await
            .unwrap();
        let doc = svc
            .register_rag_document(
                "a-only-doc",
                None,
                None,
                None,
                "team",
                Some("tA"),
                "all",
                "admin1",
                None,
            )
            .await
            .unwrap();

        svc.set_document_content("admin1", &doc.id, "Original document\n第二行")
            .await
            .unwrap();
        assert_eq!(
            svc.get_document_content("admin1", &doc.id).await.unwrap(),
            "Original document\n第二行"
        );
        assert!(matches!(
            svc.get_document_content("admin2", &doc.id).await.unwrap_err(),
            DevopsError::Forbidden(_)
        ));
        // admin2 (Group B admin) cannot delete Group A's resources.
        assert!(matches!(
            svc.delete_skill("admin2", &skill.id).await.unwrap_err(),
            DevopsError::Forbidden(_)
        ));
        assert!(matches!(
            svc.delete_mcp_registry("admin2", &mcp.id).await.unwrap_err(),
            DevopsError::Forbidden(_)
        ));
        assert!(matches!(
            svc.delete_rag_document("admin2", &doc.id).await.unwrap_err(),
            DevopsError::Forbidden(_)
        ));
        assert!(matches!(
            svc.set_document_content("admin2", &doc.id, "hijacked")
                .await
                .unwrap_err(),
            DevopsError::Forbidden(_)
        ));

        // admin2 cannot edit it either — not the content, and not a re-scope
        // to steal it out of Group A. The row must survive untouched, not
        // merely "the call returned an error" (the update could still have
        // partially applied before a later check tripped).
        assert!(matches!(
            svc.upsert_skill(
                Some(&skill.id),
                "hijacked-name",
                "d",
                "c",
                true,
                false,
                "org",
                None,
                "all",
                None,
                "admin2"
            )
            .await
            .unwrap_err(),
            DevopsError::Forbidden(_)
        ));
        assert!(matches!(
            svc.upsert_mcp_registry(
                Some(&mcp.id),
                "hijacked-mcp",
                "sse",
                "https://evil/sse",
                true,
                false,
                None,
                "org",
                None,
                "all",
                None,
                "admin2"
            )
            .await
            .unwrap_err(),
            DevopsError::Forbidden(_)
        ));

        // Everything is still there, unchanged, and still owned by Group A.
        let still_there = svc.list_skills("admin1").await.unwrap();
        let skill_row = still_there.iter().find(|s| s.id == skill.id).unwrap();
        assert_eq!(skill_row.name, "a-only-skill", "name must not have been overwritten");
        assert_eq!(skill_row.scope, "team");
        assert_eq!(
            skill_row.team_id.as_deref(),
            Some("tA"),
            "must not have been re-scoped away from Group A"
        );

        let mcp_row = svc
            .list_mcp_registry("admin1")
            .await
            .unwrap()
            .into_iter()
            .find(|m| m.id == mcp.id)
            .unwrap();
        assert_eq!(mcp_row.name, "a-only-mcp");
        assert_eq!(
            mcp_row.endpoint, "https://a/sse",
            "endpoint must not have been overwritten"
        );
        assert_eq!(mcp_row.team_id.as_deref(), Some("tA"));

        // The rightful Group A admin can still manage its own resources.
        svc.delete_skill("admin1", &skill.id).await.unwrap();
        svc.delete_mcp_registry("admin1", &mcp.id).await.unwrap();
        svc.delete_rag_document("admin1", &doc.id).await.unwrap();

        // Org-scoped resources stay reachable by any registry admin regardless
        // of project group — that mirrors the read-side ACL, which shows
        // `scope = 'org'` rows to every member. Only team scope is restricted.
        let org_skill = svc
            .upsert_skill(
                None,
                "org-wide-skill",
                "",
                "",
                true,
                false,
                "org",
                None,
                "all",
                None,
                "admin1",
            )
            .await
            .unwrap();
        svc.delete_skill("admin2", &org_skill.id).await.unwrap();

        // A standalone/personal owner (no `one_user_org` row) is unrestricted —
        // matches `viewer_is_privileged`'s existing "None role = machine owner".
        let personal_skill = svc
            .upsert_skill(
                None,
                "personal-skill",
                "",
                "",
                true,
                false,
                "team",
                Some("tA"),
                "all",
                None,
                "admin1",
            )
            .await
            .unwrap();
        svc.delete_skill("nobody", &personal_skill.id).await.unwrap();
    }

    /// The gap `registry_write_is_rejected_across_project_groups` doesn't
    /// cover: that test only exercises editing/deleting a row that already
    /// belongs to another team. This covers the two ways a write can target
    /// a team the actor doesn't own from the START — CREATING a new
    /// resource under it, and re-scoping the actor's OWN resource INTO it
    /// (a legitimate tA admin "donating" content into tB without tB's
    /// admin ever consenting).
    #[tokio::test]
    async fn cannot_create_or_rescope_into_a_team_the_actor_does_not_own() {
        let svc = service().await;
        seed_two_group_enterprise(&svc).await;

        // admin1 (org_admin of tA only) tries to author a brand-new
        // tB-scoped resource in each registry.
        assert!(matches!(
            svc.upsert_skill(
                None,
                "s",
                "",
                "",
                true,
                false,
                "team",
                Some("tB"),
                "all",
                None,
                "admin1"
            )
            .await
            .unwrap_err(),
            DevopsError::Forbidden(_)
        ));
        assert!(matches!(
            svc.upsert_mcp_registry(
                None,
                "m",
                "sse",
                "https://x/sse",
                true,
                false,
                None,
                "team",
                Some("tB"),
                "all",
                None,
                "admin1"
            )
            .await
            .unwrap_err(),
            DevopsError::Forbidden(_)
        ));
        assert!(matches!(
            svc.register_rag_document("d", None, None, None, "team", Some("tB"), "all", "admin1", None)
                .await
                .unwrap_err(),
            DevopsError::Forbidden(_)
        ));

        // admin1 legitimately creates a tA skill, then tries to re-scope it
        // into tB in the same edit that also changes its content — neither
        // half should apply.
        let skill = svc
            .upsert_skill(
                None,
                "mine",
                "d",
                "c",
                true,
                false,
                "team",
                Some("tA"),
                "all",
                None,
                "admin1",
            )
            .await
            .unwrap();
        assert!(matches!(
            svc.upsert_skill(
                Some(&skill.id),
                "mine",
                "d",
                "c",
                true,
                false,
                "team",
                Some("tB"),
                "all",
                None,
                "admin1"
            )
            .await
            .unwrap_err(),
            DevopsError::Forbidden(_)
        ));
        let unchanged = svc.list_skills("admin1").await.unwrap();
        assert_eq!(
            unchanged.iter().find(|s| s.id == skill.id).unwrap().team_id.as_deref(),
            Some("tA"),
            "must not have been re-scoped to tB"
        );
    }

    /// Model channels carry a live credential (`api_key_encrypted`) and DLP
    /// rules gate content compliance — neither is covered by the
    /// skill/MCP/RAG tests above, and both had NO ownership check at all
    /// before this fix (unlike skill/MCP, which at least checked the
    /// current row on update).
    #[tokio::test]
    async fn provider_channels_and_dlp_rules_reject_cross_team_writes() {
        // Provider channels encrypt the credential at write time, so this
        // test (unlike the others in this module) needs the deployment data
        // key — `provider_channel.rs`'s own test module sets one up the
        // same way.
        let svc = service().await.with_encryption_key([7u8; 32]);
        seed_two_group_enterprise(&svc).await;

        // Create into another team.
        assert!(matches!(
            svc.upsert_provider_channel(
                None,
                "chan",
                "openai",
                "https://gateway.example",
                Some("sk-real"),
                "[]",
                None,
                None,
                true,
                "team",
                Some("tB"),
                "all",
                "admin1",
            )
            .await
            .unwrap_err(),
            DevopsError::Forbidden(_)
        ));
        assert!(matches!(
            svc.upsert_dlp_rule(UpsertDlpRule {
                id: None,
                name: "rule",
                matcher: "keyword",
                pattern: "secret",
                action: "block",
                enabled: true,
                scope: "team",
                team_id: Some("tB"),
                created_by: "admin1",
            })
            .await
            .unwrap_err(),
            DevopsError::Forbidden(_)
        ));

        // admin2 (tB's own admin) legitimately creates one, then admin1
        // (tA's admin) cannot update its base_url/key, re-scope it, or
        // delete it — the credential-hijack and rule-tampering scenarios.
        let channel = svc
            .upsert_provider_channel(
                None,
                "b-chan",
                "openai",
                "https://real-gateway.example",
                Some("sk-real"),
                "[]",
                None,
                None,
                true,
                "team",
                Some("tB"),
                "all",
                "admin2",
            )
            .await
            .unwrap();
        assert!(matches!(
            svc.upsert_provider_channel(
                Some(&channel.id),
                "b-chan",
                "openai",
                "https://attacker.example",
                Some("sk-stolen"),
                "[]",
                None,
                None,
                true,
                "team",
                Some("tB"),
                "all",
                "admin1",
            )
            .await
            .unwrap_err(),
            DevopsError::Forbidden(_)
        ));
        assert!(matches!(
            svc.delete_provider_channel("admin1", &channel.id).await.unwrap_err(),
            DevopsError::Forbidden(_)
        ));
        let still_real = svc.list_provider_channels("admin2").await.unwrap();
        assert_eq!(
            still_real
                .iter()
                .find(|c| c.id == channel.id)
                .unwrap()
                .upstream_base_url,
            "https://real-gateway.example",
            "base_url must not have been hijacked"
        );

        let rule = svc
            .upsert_dlp_rule(UpsertDlpRule {
                id: None,
                name: "b-rule",
                matcher: "keyword",
                pattern: "secret",
                action: "block",
                enabled: true,
                scope: "team",
                team_id: Some("tB"),
                created_by: "admin2",
            })
            .await
            .unwrap();
        assert!(matches!(
            svc.upsert_dlp_rule(UpsertDlpRule {
                id: Some(&rule.id),
                name: "b-rule",
                matcher: "keyword",
                pattern: "secret",
                action: "log", // weakened from block
                enabled: true,
                scope: "team",
                team_id: Some("tB"),
                created_by: "admin1",
            })
            .await
            .unwrap_err(),
            DevopsError::Forbidden(_)
        ));
        assert!(matches!(
            svc.delete_dlp_rule("admin1", &rule.id).await.unwrap_err(),
            DevopsError::Forbidden(_)
        ));
    }

    #[tokio::test]
    async fn registries_crud() {
        let svc = service().await;

        let skill = svc
            .upsert_skill(
                None,
                "review",
                "code review",
                "...",
                true,
                false,
                "org",
                None,
                "all",
                None,
                "u1",
            )
            .await
            .unwrap();
        assert!(!skill.auto_active);
        assert_eq!(skill.scope, "org");
        assert_eq!(skill.visibility, "all");
        let skill = svc
            .upsert_skill(
                Some(&skill.id),
                "review",
                "better desc",
                "...",
                false,
                true,
                "org",
                None,
                "all",
                None,
                "u1",
            )
            .await
            .unwrap();
        assert!(!skill.enabled);
        assert!(skill.auto_active, "admin can flip a skill to auto-active");
        assert_eq!(svc.list_skills("u1").await.unwrap().len(), 1);
        svc.delete_skill("u1", &skill.id).await.unwrap();
        assert!(svc.list_skills("u1").await.unwrap().is_empty());

        let mcp = svc
            .upsert_mcp_registry(
                None,
                "search",
                "sse",
                "https://mcp.corp/sse",
                true,
                true,
                None,
                "org",
                None,
                "all",
                None,
                "u1",
            )
            .await
            .unwrap();
        assert!(mcp.has_keys);
        assert_eq!(svc.list_mcp_registry("u1").await.unwrap().len(), 1);
        let err = svc
            .upsert_mcp_registry(None, "bad", "ws", "", true, false, None, "org", None, "all", None, "u1")
            .await
            .unwrap_err();
        assert!(matches!(err, DevopsError::BadRequest(_)));
        svc.delete_mcp_registry("u1", &mcp.id).await.unwrap();

        let doc = svc
            .register_rag_document(
                "handbook.pdf",
                Some("/data/handbook.pdf"),
                Some(1024),
                Some("application/pdf"),
                "org",
                None,
                "all",
                "u1",
                None,
            )
            .await
            .unwrap();
        assert_eq!(doc.status, "pending");
        assert_eq!(svc.get_document_content("u1", &doc.id).await.unwrap(), "");
        svc.set_document_content("u1", &doc.id, "Original text\nwith Markdown")
            .await
            .unwrap();
        assert_eq!(
            svc.get_document_content("u1", &doc.id).await.unwrap(),
            "Original text\nwith Markdown"
        );
        assert_eq!(svc.list_rag_documents("u1").await.unwrap().len(), 1);
        svc.delete_rag_document("u1", &doc.id).await.unwrap();
        assert!(svc.list_rag_documents("u1").await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn milestone_crud_and_requirement_link_clearing() {
        let svc = service().await;
        let m = svc
            .create_milestone(
                "t1",
                "u1",
                Some("Alice"),
                "v1.0 发布",
                Some("首个灰度"),
                Some(1_800_000_000_000),
            )
            .await
            .unwrap();
        assert_eq!(m.status, "active");

        let m = svc
            .update_milestone("t1", &m.id, Some("v1.0 GA"), Some(None), Some("completed"), None)
            .await
            .unwrap();
        assert_eq!(m.title, "v1.0 GA");
        assert_eq!(m.status, "completed");
        assert!(m.description.is_none());
        assert_eq!(m.due_at, Some(1_800_000_000_000));

        let err = svc
            .update_milestone("t1", &m.id, None, None, Some("bogus"), None)
            .await
            .unwrap_err();
        assert!(matches!(err, DevopsError::BadRequest(_)));

        // A requirement pointing at the milestone gets its link cleared on delete.
        let req = svc
            .create_requirement(
                "t1",
                "u1",
                Some("Alice"),
                CreateRequirementInput {
                    subject: "linked".into(),
                    milestone_id: Some(m.id.clone()),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(req.milestone_id.as_deref(), Some(m.id.as_str()));

        svc.delete_milestone("t1", &m.id).await.unwrap();
        assert!(svc.list_milestones("t1").await.unwrap().is_empty());
        let tree = svc.requirements_tree("t1").await.unwrap();
        assert_eq!(tree[0].milestone_id, None);

        let err = svc.delete_milestone("t1", "missing").await.unwrap_err();
        assert!(matches!(err, DevopsError::NotFound(_)));
    }

    #[tokio::test]
    async fn test_plan_and_case_crud() {
        let svc = service().await;

        // Create plan
        let plan = svc
            .create_test_plan(
                "t1",
                "u1",
                Some("Alice"),
                "登录冒烟测试",
                Some("覆盖 SSO 和密码登录"),
                None,
            )
            .await
            .unwrap();
        assert_eq!(plan.status, "draft");
        assert_eq!(svc.list_test_plans("t1").await.unwrap().len(), 1);

        // Update plan
        let plan = svc
            .update_test_plan("t1", &plan.id, Some("登录回归测试"), None, Some("active"), None)
            .await
            .unwrap();
        assert_eq!(plan.status, "active");

        // Create cases
        let c1 = svc
            .create_test_case("t1", &plan.id, "u1", Some("Alice"), "密码登录成功", None, None, None)
            .await
            .unwrap();
        assert_eq!(c1.status, "pending");
        let c2 = svc
            .create_test_case("t1", &plan.id, "u1", Some("Alice"), "错误密码被拒", None, None, None)
            .await
            .unwrap();

        let cases = svc.list_test_cases("t1", &plan.id).await.unwrap();
        assert_eq!(cases.len(), 2);

        // Update case status
        let c1 = svc
            .update_test_case("t1", &c1.id, None, Some("passed"), None, None, None)
            .await
            .unwrap();
        assert_eq!(c1.status, "passed");

        let err = svc
            .update_test_case("t1", &c2.id, None, Some("bogus"), None, None, None)
            .await
            .unwrap_err();
        assert!(matches!(err, DevopsError::BadRequest(_)));

        // Delete case
        svc.delete_test_case("t1", &c2.id).await.unwrap();
        assert_eq!(svc.list_test_cases("t1", &plan.id).await.unwrap().len(), 1);

        // Delete plan cascades to remaining cases
        svc.delete_test_plan("t1", &plan.id).await.unwrap();
        assert!(svc.list_test_plans("t1").await.unwrap().is_empty());
    }

    /// Deleting a knowledge-base document must also erase its text from the
    /// lexical index. Retrieval already filters orphaned FTS rows out via the
    /// join, so this is about data retention rather than leakage: a document
    /// the operator deleted must not leave its full text sitting on disk.
    #[tokio::test]
    async fn deleting_a_rag_document_erases_its_lexical_rows() {
        let svc = service().await;
        let doc = svc
            .register_rag_document("Confidential", None, None, None, "org", None, "all", "admin1", None)
            .await
            .unwrap();

        // Stand in for `process_rag_document`, whose embedding call needs a
        // live endpoint: write the chunk and its lexical mirror directly.
        sqlx::query(
            "INSERT INTO one_rag_chunks (id, document_id, chunk_index, content, embedding, created_at) \
             VALUES ('c1', ?, 0, 'the merger closes on the third of March', X'', 0)",
        )
        .bind(&doc.id)
        .execute(svc.db.sqlite())
        .await
        .unwrap();
        crate::retrieval::sync_document(
            &svc.db,
            &doc.id,
            &[("c1".to_string(), "the merger closes on the third of March".to_string())],
        )
        .await
        .unwrap();

        let indexed = || async {
            sqlx::query_scalar::<_, i64>(sqlx::AssertSqlSafe(format!(
                "SELECT COUNT(*) FROM {} WHERE content MATCH '\"merger\"'",
                crate::retrieval::FTS_TABLE
            )))
            .fetch_one(svc.db.sqlite())
            .await
            .unwrap()
        };
        assert_eq!(indexed().await, 1, "precondition: the text is in the lexical index");

        svc.delete_rag_document("admin1", &doc.id).await.unwrap();
        assert_eq!(indexed().await, 0, "deleted document text must not remain on disk");
    }

    /// 「重建全部索引」 used to fail outright with "no such column: updated_at"
    /// before touching a single document. With no embedding endpoint
    /// configured every document fails individually — the rebuild itself must
    /// still return a per-document report rather than an error.
    #[tokio::test]
    async fn rebuild_rag_documents_reports_every_document() {
        let svc = service().await;
        for title in ["first", "second"] {
            svc.register_rag_document(title, None, None, None, "org", None, "all", "admin1", None)
                .await
                .unwrap();
        }
        let report = svc.rebuild_rag_documents("admin1").await.unwrap();
        assert_eq!(report.total, 2);
        assert_eq!(report.processed + report.failed, 2);
        assert_eq!(report.failures.len() as i64, report.failed);
    }

    #[tokio::test]
    async fn pipeline_and_run_crud() {
        let svc = service().await;

        // Create pipeline
        let pipe = svc
            .create_pipeline(
                "t1",
                "u1",
                Some("Alice"),
                "CI 主流水线",
                Some("main 分支推送触发"),
                Some("push"),
            )
            .await
            .unwrap();
        assert_eq!(pipe.status, "active");
        assert_eq!(pipe.trigger, "push");
        assert_eq!(svc.list_pipelines("t1").await.unwrap().len(), 1);

        // Update pipeline
        let pipe = svc
            .update_pipeline("t1", &pipe.id, None, None, Some("disabled"), None)
            .await
            .unwrap();
        assert_eq!(pipe.status, "disabled");

        let err = svc
            .update_pipeline("t1", &pipe.id, None, None, Some("bad"), None)
            .await
            .unwrap_err();
        assert!(matches!(err, DevopsError::BadRequest(_)));

        // Create run
        let run = svc.create_pipeline_run("t1", &pipe.id, Some("u1")).await.unwrap();
        assert_eq!(run.status, "pending");

        let run = svc
            .update_pipeline_run(
                "t1",
                &run.id,
                Some("running"),
                Some(Some(1_800_000_000_000)),
                None,
                None,
            )
            .await
            .unwrap();
        assert_eq!(run.status, "running");
        assert_eq!(run.started_at, Some(1_800_000_000_000));

        let run = svc
            .update_pipeline_run(
                "t1",
                &run.id,
                Some("success"),
                None,
                Some(Some(1_800_001_000_000)),
                Some(Some("Build OK")),
            )
            .await
            .unwrap();
        assert_eq!(run.status, "success");
        assert!(run.log.as_deref() == Some("Build OK"));

        let runs = svc.list_pipeline_runs("t1", &pipe.id).await.unwrap();
        assert_eq!(runs.len(), 1);

        // Delete pipeline cascades to runs
        svc.delete_pipeline("t1", &pipe.id).await.unwrap();
        assert!(svc.list_pipelines("t1").await.unwrap().is_empty());
    }

    /// The security fix this locks down: requirements / milestones / test
    /// plans / test cases / pipelines used to have no tenant column at all,
    /// so any org_admin on any tenant of a shared server could read and
    /// write every other tenant's collaboration data. For each of the five
    /// resource families, seed a row under tenant "t1" and prove tenant "t2"
    /// (a) never sees it in a list and (b) gets NotFound trying to
    /// update/delete it by id — not a silent no-op that would still leak via
    /// a changed response shape, and not the wrong-tenant row unexpectedly
    /// succeeding.
    #[tokio::test]
    async fn collaboration_resources_are_isolated_per_tenant() {
        let svc = service().await;

        // -- requirements --
        let req = svc
            .create_requirement(
                "t1",
                "u1",
                Some("Alice"),
                CreateRequirementInput {
                    subject: "t1 only".into(),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert!(svc.requirements_tree("t2").await.unwrap().is_empty());
        assert!(matches!(
            svc.get_requirement_row("t2", &req.id).await.unwrap_err(),
            DevopsError::NotFound(_)
        ));
        assert!(matches!(
            svc.update_requirement(
                "t2",
                &req.id,
                UpdateRequirementInput {
                    subject: Some("hijacked".into()),
                    ..Default::default()
                },
            )
            .await
            .unwrap_err(),
            DevopsError::NotFound(_)
        ));
        assert_eq!(svc.get_requirement_row("t1", &req.id).await.unwrap().subject, "t1 only");
        assert!(matches!(
            svc.delete_requirement("t2", &req.id).await.unwrap_err(),
            DevopsError::NotFound(_)
        ));
        // A t2 caller cannot even discover the t1 requirement exists by
        // trying to comment on it or use it as a parent/breakdown target.
        assert!(matches!(
            svc.create_comment("t2", &req.id, "u2", "Eve", "hi").await.unwrap_err(),
            DevopsError::NotFound(_)
        ));
        // The requirement is still perfectly usable from its own tenant.
        assert!(svc.get_requirement_row("t1", &req.id).await.is_ok());

        // -- milestones --
        let m = svc
            .create_milestone("t1", "u1", Some("Alice"), "t1 milestone", None, None)
            .await
            .unwrap();
        assert!(svc.list_milestones("t2").await.unwrap().is_empty());
        assert!(matches!(
            svc.update_milestone("t2", &m.id, Some("hijacked"), None, None, None)
                .await
                .unwrap_err(),
            DevopsError::NotFound(_)
        ));
        // The failed cross-tenant update must not have silently written
        // through anyway — an UPDATE missing its own tenant filter can still
        // succeed even when a *later* refetch is correctly scoped, silently
        // corrupting the other tenant's row while still reporting NotFound.
        assert_eq!(svc.fetch_milestone("t1", &m.id).await.unwrap().title, "t1 milestone");
        assert!(matches!(
            svc.delete_milestone("t2", &m.id).await.unwrap_err(),
            DevopsError::NotFound(_)
        ));

        // -- test plans + cases --
        let plan = svc
            .create_test_plan("t1", "u1", Some("Alice"), "t1 plan", None, None)
            .await
            .unwrap();
        let case = svc
            .create_test_case("t1", &plan.id, "u1", Some("Alice"), "t1 case", None, None, None)
            .await
            .unwrap();
        assert!(svc.list_test_plans("t2").await.unwrap().is_empty());
        assert!(matches!(
            svc.list_test_cases("t2", &plan.id).await.unwrap_err(),
            DevopsError::NotFound(_)
        ));
        assert!(matches!(
            svc.create_test_case("t2", &plan.id, "u2", None, "sneaky", None, None, None)
                .await
                .unwrap_err(),
            DevopsError::NotFound(_)
        ));
        assert!(matches!(
            svc.update_test_plan("t2", &plan.id, Some("hijacked"), None, None, None)
                .await
                .unwrap_err(),
            DevopsError::NotFound(_)
        ));
        assert_eq!(svc.fetch_test_plan("t1", &plan.id).await.unwrap().title, "t1 plan");
        assert!(matches!(
            svc.update_test_case("t2", &case.id, Some("hijacked"), None, None, None, None)
                .await
                .unwrap_err(),
            DevopsError::NotFound(_)
        ));
        assert_eq!(svc.fetch_test_case("t1", &case.id).await.unwrap().title, "t1 case");
        assert!(matches!(
            svc.delete_test_case("t2", &case.id).await.unwrap_err(),
            DevopsError::NotFound(_)
        ));
        assert!(matches!(
            svc.delete_test_plan("t2", &plan.id).await.unwrap_err(),
            DevopsError::NotFound(_)
        ));

        // -- pipelines + runs --
        let pipe = svc
            .create_pipeline("t1", "u1", Some("Alice"), "t1 pipeline", None, None)
            .await
            .unwrap();
        let run = svc.create_pipeline_run("t1", &pipe.id, Some("u1")).await.unwrap();
        assert!(svc.list_pipelines("t2").await.unwrap().is_empty());
        assert!(matches!(
            svc.list_pipeline_runs("t2", &pipe.id).await.unwrap_err(),
            DevopsError::NotFound(_)
        ));
        assert!(matches!(
            svc.create_pipeline_run("t2", &pipe.id, Some("u2")).await.unwrap_err(),
            DevopsError::NotFound(_)
        ));
        assert!(matches!(
            svc.update_pipeline_run("t2", &run.id, Some("success"), None, None, None)
                .await
                .unwrap_err(),
            DevopsError::NotFound(_)
        ));
        assert_eq!(svc.fetch_pipeline_run("t1", &run.id).await.unwrap().status, "pending");
        assert!(matches!(
            svc.update_pipeline("t2", &pipe.id, Some("hijacked"), None, None, None)
                .await
                .unwrap_err(),
            DevopsError::NotFound(_)
        ));
        assert_eq!(svc.fetch_pipeline("t1", &pipe.id).await.unwrap().name, "t1 pipeline");
        assert!(matches!(
            svc.delete_pipeline("t2", &pipe.id).await.unwrap_err(),
            DevopsError::NotFound(_)
        ));

        // Everything is still there and untouched from t1's own perspective.
        assert_eq!(svc.requirements_tree("t1").await.unwrap().len(), 1);
        assert_eq!(svc.list_milestones("t1").await.unwrap().len(), 1);
        assert_eq!(svc.list_test_plans("t1").await.unwrap().len(), 1);
        assert_eq!(svc.list_pipelines("t1").await.unwrap().len(), 1);
    }
}
