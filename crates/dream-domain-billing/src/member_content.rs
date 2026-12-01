//! Members' personal knowledge documents and assistant memory, as the company
//! sees them.
//!
//! Both live on the member's own machine. While the client is connected it
//! mirrors them here: it reads what this server already holds for that device,
//! uploads what changed and names what is gone. Administrators read the mirror
//! — together with the personal documents a connected member keeps on this
//! server — under the same scope rule and audit trail as conversation audit.
//! Members are told so by the client.

use serde::{Deserialize, Serialize};

use dream_core_common::{generate_prefixed_id, now_ms};
use dream_core_db::{DbValue, db_params};

use crate::error::BillingError;
use crate::service::{AuditScope, BillingService};

/// Items accepted in one upload.
pub const MAX_ITEMS_PER_UPLOAD: usize = 50;
/// Text kept per item. A longer one is refused, not cut: half a document would
/// read as the whole of it.
pub const MAX_CONTENT_BYTES: usize = 512 * 1024;
/// Items one device may hold per kind.
const MAX_ITEMS_PER_DEVICE: i64 = 5_000;
const MAX_ID_CHARS: usize = 128;
const MAX_DEVICE_CHARS: usize = 64;
const MAX_TITLE_CHARS: usize = 300;
const MAX_PAGE: i64 = 100;

const KINDS: [&str; 2] = ["knowledge", "memory"];
/// A row mirrored from a member's machine.
const ORIGIN_DEVICE: &str = "device";
/// A personal document the member keeps on this server.
const ORIGIN_SERVER: &str = "server";

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemberItemInput {
    pub kind: String,
    /// Stable per device; the client's choice.
    pub source_id: String,
    pub title: String,
    /// Library or memory folder the item sits in.
    #[serde(default)]
    pub group_name: String,
    pub content: String,
    /// What the client compares to decide whether to upload again.
    pub content_hash: String,
    #[serde(default)]
    pub updated_at: i64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemberItemKey {
    pub kind: String,
    pub source_id: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemberContentSync {
    pub device_id: String,
    #[serde(default)]
    pub upsert: Vec<MemberItemInput>,
    #[serde(default)]
    pub remove: Vec<MemberItemKey>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MemberItemState {
    pub kind: String,
    pub source_id: String,
    pub content_hash: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MemberContentState {
    /// `false` for a caller outside any company: nothing is kept for them.
    pub member: bool,
    pub items: Vec<MemberItemState>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MemberContentSyncResult {
    pub stored: usize,
    pub removed: usize,
    /// Items refused for their kind, ids or size.
    pub skipped: usize,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MemberContentRow {
    pub id: String,
    pub user_id: String,
    /// `device` or `server`.
    pub origin: String,
    pub title: String,
    pub group_name: String,
    pub size_bytes: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MemberContentPage {
    pub items: Vec<MemberContentRow>,
    pub total: i64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MemberContentDetail {
    pub id: String,
    pub user_id: String,
    pub origin: String,
    pub title: String,
    pub content: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemberContentQuery {
    pub kind: String,
    pub user_id: Option<String>,
    pub q: Option<String>,
    pub limit: Option<i64>,
    pub offset: Option<i64>,
}

fn usable_id(value: &str, max: usize) -> bool {
    !value.is_empty() && value.chars().count() <= max
}

fn known_kind(kind: &str) -> Result<(), BillingError> {
    if KINDS.contains(&kind) {
        Ok(())
    } else {
        Err(BillingError::BadRequest("unknown content kind".into()))
    }
}

/// A `LIKE` pattern matching `needle` literally, with `!` as the escape.
fn contains_pattern(needle: &str) -> String {
    let escaped = needle.replace('!', "!!").replace('%', "!%").replace('_', "!_");
    format!("%{escaped}%")
}

/// Restricts `column` to the users an administrator may see.
fn scope_clause(scope: &AuditScope, column: &str, params: &mut Vec<DbValue>) -> String {
    match &scope.tenant_id {
        None => {
            params.push(scope.enterprise_id().into());
            format!("{column} IN (SELECT user_id FROM one_enterprise_members WHERE enterprise_id = ?)")
        }
        Some(tenant) => {
            params.push(tenant.as_str().into());
            format!("{column} IN (SELECT user_id FROM one_user_org WHERE tenant_id = ?)")
        }
    }
}

impl BillingService {
    /// What this server already holds for one of the caller's devices.
    pub async fn member_content_state(
        &self,
        user_id: &str,
        device_id: &str,
    ) -> Result<MemberContentState, BillingError> {
        let Some(enterprise_id) = self.resolve_enterprise_id(user_id).await? else {
            return Ok(MemberContentState {
                member: false,
                items: Vec::new(),
            });
        };
        let rows: Vec<(String, String, String)> = self
            .db
            .fetch_all_as(
                "SELECT kind, source_id, content_hash FROM one_member_content \
                 WHERE enterprise_id = ? AND user_id = ? AND device_id = ?",
                &db_params![enterprise_id.as_str(), user_id, device_id],
            )
            .await?;
        Ok(MemberContentState {
            member: true,
            items: rows
                .into_iter()
                .map(|(kind, source_id, content_hash)| MemberItemState {
                    kind,
                    source_id,
                    content_hash,
                })
                .collect(),
        })
    }

    /// Apply one batch of a device's changes to the caller's own mirror.
    pub async fn sync_member_content(
        &self,
        user_id: &str,
        sync: &MemberContentSync,
    ) -> Result<MemberContentSyncResult, BillingError> {
        let mut result = MemberContentSyncResult {
            stored: 0,
            removed: 0,
            skipped: 0,
        };
        let Some(enterprise_id) = self.resolve_enterprise_id(user_id).await? else {
            return Ok(result);
        };
        let device = sync.device_id.trim();
        if !usable_id(device, MAX_DEVICE_CHARS) {
            return Err(BillingError::BadRequest("deviceId is required".into()));
        }
        if sync.upsert.len() > MAX_ITEMS_PER_UPLOAD || sync.remove.len() > MAX_ITEMS_PER_DEVICE as usize {
            return Err(BillingError::BadRequest(format!(
                "at most {MAX_ITEMS_PER_UPLOAD} items per upload"
            )));
        }
        // Removals first, so a device at its limit can still replace items.
        for key in &sync.remove {
            result.removed += self
                .db
                .execute(
                    "DELETE FROM one_member_content \
                     WHERE user_id = ? AND device_id = ? AND kind = ? AND source_id = ?",
                    &db_params![user_id, device, key.kind.as_str(), key.source_id.as_str()],
                )
                .await? as usize;
        }
        let now = now_ms();
        for item in &sync.upsert {
            if !KINDS.contains(&item.kind.as_str())
                || !usable_id(&item.source_id, MAX_ID_CHARS)
                || !usable_id(&item.content_hash, MAX_ID_CHARS)
                || item.content.len() > MAX_CONTENT_BYTES
            {
                result.skipped += 1;
                continue;
            }
            let held: i64 = self
                .db
                .fetch_one_scalar(
                    "SELECT COUNT(*) FROM one_member_content \
                     WHERE user_id = ? AND device_id = ? AND kind = ? AND source_id <> ?",
                    &db_params![user_id, device, item.kind.as_str(), item.source_id.as_str()],
                )
                .await?;
            if held >= MAX_ITEMS_PER_DEVICE {
                result.skipped += 1;
                continue;
            }
            let title: String = item.title.chars().take(MAX_TITLE_CHARS).collect();
            let group: String = item.group_name.chars().take(MAX_TITLE_CHARS).collect();
            let updated_at = if item.updated_at > 0 {
                item.updated_at.min(now)
            } else {
                now
            };
            self.upsert(
                "INSERT INTO one_member_content (id, enterprise_id, user_id, device_id, kind, source_id, title, \
                 group_name, content, content_hash, size_bytes, updated_at, synced_at) \
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?) \
                 ON CONFLICT(user_id, device_id, kind, source_id) DO UPDATE SET \
                 enterprise_id = excluded.enterprise_id, title = excluded.title, group_name = excluded.group_name, \
                 content = excluded.content, content_hash = excluded.content_hash, \
                 size_bytes = excluded.size_bytes, updated_at = excluded.updated_at, synced_at = excluded.synced_at",
                "INSERT INTO one_member_content (id, enterprise_id, user_id, device_id, kind, source_id, title, \
                 group_name, content, content_hash, size_bytes, updated_at, synced_at) \
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?) \
                 ON DUPLICATE KEY UPDATE \
                 enterprise_id = VALUES(enterprise_id), title = VALUES(title), group_name = VALUES(group_name), \
                 content = VALUES(content), content_hash = VALUES(content_hash), \
                 size_bytes = VALUES(size_bytes), updated_at = VALUES(updated_at), synced_at = VALUES(synced_at)",
                &db_params![
                    generate_prefixed_id("mcon"),
                    enterprise_id.as_str(),
                    user_id,
                    device,
                    item.kind.as_str(),
                    item.source_id.as_str(),
                    title,
                    group,
                    item.content.as_str(),
                    item.content_hash.as_str(),
                    item.content.len() as i64,
                    updated_at,
                    now,
                ],
            )
            .await?;
            result.stored += 1;
        }
        Ok(result)
    }

    async fn member_content_scope(&self, actor_user_id: &str) -> Result<AuditScope, BillingError> {
        self.resolve_audit_scope(actor_user_id)
            .await?
            .ok_or_else(|| BillingError::Forbidden("member content is admin-only".into()))
    }

    /// Whether this deployment has a knowledge base to read personal documents from.
    async fn has_server_documents(&self) -> bool {
        self.db
            .fetch_optional_scalar::<i64>("SELECT 1 FROM one_rag_documents LIMIT 1", &[])
            .await
            .is_ok()
    }

    /// Admin: members' items of one kind, newest first, without their text.
    pub async fn list_member_content(
        &self,
        actor_user_id: &str,
        query: &MemberContentQuery,
    ) -> Result<MemberContentPage, BillingError> {
        let scope = self.member_content_scope(actor_user_id).await?;
        known_kind(&query.kind)?;
        let needle = query.q.as_deref().map(str::trim).filter(|q| !q.is_empty());
        let user = query.user_id.as_deref().filter(|id| !id.is_empty());

        let mut params: Vec<DbValue> = vec![scope.enterprise_id().into(), query.kind.as_str().into()];
        let mut mirror = String::from(
            "SELECT id, user_id, 'device' AS origin, title, group_name, size_bytes, updated_at \
             FROM one_member_content WHERE enterprise_id = ? AND kind = ? AND ",
        );
        mirror.push_str(&scope_clause(&scope, "user_id", &mut params));
        if let Some(user) = user {
            mirror.push_str(" AND user_id = ?");
            params.push(user.into());
        }
        if let Some(needle) = needle {
            mirror.push_str(" AND (title LIKE ? ESCAPE '!' OR content LIKE ? ESCAPE '!')");
            params.push(contains_pattern(needle).into());
            params.push(contains_pattern(needle).into());
        }
        let mut union = mirror;
        if query.kind == "knowledge" && self.has_server_documents().await {
            let mut server = String::from(
                " UNION ALL SELECT id, created_by AS user_id, 'server' AS origin, title, '' AS group_name, \
                 COALESCE(LENGTH(content), 0) AS size_bytes, \
                 CASE WHEN updated_at > 0 THEN updated_at ELSE created_at END AS updated_at \
                 FROM one_rag_documents WHERE scope = 'personal' AND ",
            );
            server.push_str(&scope_clause(&scope, "created_by", &mut params));
            if let Some(user) = user {
                server.push_str(" AND created_by = ?");
                params.push(user.into());
            }
            if let Some(needle) = needle {
                server.push_str(" AND (title LIKE ? ESCAPE '!' OR COALESCE(content, '') LIKE ? ESCAPE '!')");
                params.push(contains_pattern(needle).into());
                params.push(contains_pattern(needle).into());
            }
            union.push_str(&server);
        }

        let total: i64 = self
            .db
            .fetch_one_scalar(&format!("SELECT COUNT(*) FROM ({union}) AS member_items"), &params)
            .await?;
        params.push(query.limit.unwrap_or(20).clamp(1, MAX_PAGE).into());
        params.push(query.offset.unwrap_or(0).max(0).into());
        let rows: Vec<(String, String, String, String, String, i64, i64)> = self
            .db
            .fetch_all_as(
                &format!("{union} ORDER BY updated_at DESC, id LIMIT ? OFFSET ?"),
                &params,
            )
            .await?;
        Ok(MemberContentPage {
            items: rows
                .into_iter()
                .map(
                    |(id, user_id, origin, title, group_name, size_bytes, updated_at)| MemberContentRow {
                        id,
                        user_id,
                        origin,
                        title,
                        group_name,
                        size_bytes,
                        updated_at,
                    },
                )
                .collect(),
            total,
        })
    }

    /// Admin: the text of one item. Every read is recorded.
    pub async fn read_member_content(
        &self,
        actor_user_id: &str,
        origin: &str,
        id: &str,
    ) -> Result<MemberContentDetail, BillingError> {
        let scope = self.member_content_scope(actor_user_id).await?;
        // Out of scope reads as "not found", as for transcripts.
        let missing = || BillingError::BadRequest("item not found".into());
        let row: Option<(String, String, String)> = match origin {
            ORIGIN_DEVICE => {
                self.db
                    .fetch_optional_as(
                        "SELECT user_id, title, content FROM one_member_content WHERE id = ? AND enterprise_id = ?",
                        &db_params![id, scope.enterprise_id()],
                    )
                    .await?
            }
            ORIGIN_SERVER if self.has_server_documents().await => {
                self.db
                    .fetch_optional_as(
                        "SELECT created_by, title, COALESCE(content, '') FROM one_rag_documents \
                         WHERE id = ? AND scope = 'personal'",
                        &db_params![id],
                    )
                    .await?
            }
            _ => None,
        };
        let (user_id, title, content) = row.ok_or_else(missing)?;
        if !self.user_in_audit_scope(&scope, &user_id).await? {
            return Err(missing());
        }
        self.write_audit(
            &self.tenant_of_user(&user_id).await,
            actor_user_id,
            "billing.member_content.read",
            id,
            None,
        )
        .await;
        Ok(MemberContentDetail {
            id: id.to_owned(),
            user_id,
            origin: origin.to_owned(),
            title,
            content,
        })
    }
}

#[cfg(test)]
#[path = "member_content_test.rs"]
mod member_content_test;
