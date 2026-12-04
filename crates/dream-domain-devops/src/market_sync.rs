//! Remote content market (P1-1 round 2, align-openocta §4): admin-curated
//! HTTP(S) sources synced into the skill/MCP registries.
//!
//! The trust model lives in `015_market_sync.sql`'s doc comment — one
//! paragraph, the short version: nothing ships pre-trusted, a source exists
//! because an administrator typed its URL in (the same act and trust level
//! as a hand upload), import-time validation is the SAME frontmatter parser
//! uploads use, and there is deliberately no import-time sandbox — imported
//! content is data, and the runtime policy stack (send gate, terminal-tool
//! security gate, content inspection) is what governs whatever agents later
//! do with it.
//!
//! Wire format: an `index.json` manifest at the source URL —
//!
//! ```json
//! {
//!   "version": 1,
//!   "items": [
//!     { "kind": "skill", "name": "code-review",
//!       "path": "skills/code-review/SKILL.md" },
//!     { "kind": "mcp", "name": "jira",
//!       "mcp": { "type": "sse", "endpoint": "https://jira.example.com/mcp" } }
//!   ]
//! }
//! ```
//!
//! For skills the SKILL.md frontmatter is authoritative (name must match the
//! manifest item name — the mapping key has to stay stable across syncs);
//! manifest `title`/`description` are advisory. MCP items carry their
//! type/endpoint inline (CHECK-constrained to stdio/sse like every other
//! row) and never carry secrets — `has_keys` stays 0, credentials are a
//! per-deployment concern, not something a manifest distributes.
//!
//! Incremental semantics: per-item SHA-256 against `one_market_imports`,
//! optionally pinned IN the manifest (`sha256` per item): a matching pin
//! skips the item without fetching, a pin disagreeing with the fetched
//! payload is an integrity error (tamper detection), no pin → fetch and
//! compare the content hash as before. Same hash → skipped; changed → fetched and upserted
//! (UPDATE by the mapping's registry id, `origin` untouched — it is already
//! 'market'); a name colliding with a row this source did not import is an
//! ITEM error, never a takeover (D7 uniqueness + the no-hijack rule the
//! P1-6 publish path enforces); an item missing from the upstream index is
//! reported and its local row KEPT — published content must not vanish
//! because upstream shuffled its manifest.

use async_trait::async_trait;
use dream_core_db::{DbPool, db_params};
use futures_util::{StreamExt, stream};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;

use crate::error::DevopsError;
use crate::service::{DevopsService, new_id};
use dream_core_common::now_ms;

/// Cap on any single fetched payload (manifest or skill file). Skills are
/// small text files; 2 MiB is generous and keeps a hostile source from
/// streaming gigabytes into memory. The request body limit for uploads
/// (`BODY_LIMIT`, 10 MiB) is the analogous ceiling on the manual path.
const FETCH_CAP_BYTES: usize = 2 * 1024 * 1024;
const FETCH_CONCURRENCY: usize = 8;

/// Prefetch only a bounded batch. Registry/category writes still run in
/// manifest order, so faster network I/O cannot introduce name races.
struct BatchFetcher<'a> {
    upstream: &'a dyn MarketFetcher,
    payloads: HashMap<String, Result<Vec<u8>, String>>,
}

#[async_trait]
impl MarketFetcher for BatchFetcher<'_> {
    async fn fetch(&self, url: &str, max_bytes: usize) -> Result<Vec<u8>, String> {
        match self.payloads.get(url) {
            Some(Ok(bytes)) if bytes.len() > max_bytes => {
                Err(format!("payload too large ({} bytes, cap {max_bytes})", bytes.len()))
            }
            Some(result) => result.clone(),
            None => self.upstream.fetch(url, max_bytes).await,
        }
    }
}

async fn fetch_batch(fetcher: &dyn MarketFetcher, urls: Vec<String>) -> HashMap<String, Result<Vec<u8>, String>> {
    stream::iter(urls.into_iter().map(|url| async move {
        let result = fetcher.fetch(&url, FETCH_CAP_BYTES).await;
        (url, result)
    }))
    .buffer_unordered(FETCH_CONCURRENCY)
    .collect()
    .await
}

#[cfg(test)]
mod parallel_fetch_tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct DelayedFetcher {
        active: AtomicUsize,
        peak: AtomicUsize,
    }
    #[async_trait]
    impl MarketFetcher for DelayedFetcher {
        async fn fetch(&self, url: &str, _: usize) -> Result<Vec<u8>, String> {
            let active = self.active.fetch_add(1, Ordering::SeqCst) + 1;
            self.peak.fetch_max(active, Ordering::SeqCst);
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
            self.active.fetch_sub(1, Ordering::SeqCst);
            if url == "bad" {
                Err("HTTP 500".into())
            } else {
                Ok(url.as_bytes().to_vec())
            }
        }
    }

    #[tokio::test]
    async fn fetches_overlap_with_a_bounded_peak_and_isolate_failures() {
        let fetcher = DelayedFetcher {
            active: AtomicUsize::new(0),
            peak: AtomicUsize::new(0),
        };
        let mut urls: Vec<_> = (0..16).map(|n| n.to_string()).collect();
        urls.push("bad".into());
        let results = fetch_batch(&fetcher, urls).await;
        assert_eq!(results.len(), 17);
        assert_eq!(fetcher.peak.load(Ordering::SeqCst), FETCH_CONCURRENCY);
        assert_eq!(results["3"].as_ref().unwrap(), b"3");
        assert_eq!(results["bad"].as_ref().unwrap_err(), "HTTP 500");
        let cache = BatchFetcher {
            upstream: &fetcher,
            payloads: results,
        };
        assert!(cache.fetch("10", 1).await.is_err());
    }
}

/// The kinds a manifest may carry. Digital-employee templates are a
/// deliberate v1 exclusion: employees are owner-centric assets, and what a
/// market template means for ownership is the P1-2 design, not a sync detail.
const MARKET_KINDS: [&str; 2] = ["skill", "mcp"];

/// Fetches remote bytes. A trait so tests inject a fake and never touch the
/// network; the production impl is [`ReqwestFetcher`].
#[async_trait]
pub trait MarketFetcher: Send + Sync {
    async fn fetch(&self, url: &str, max_bytes: usize) -> Result<Vec<u8>, String>;
}

/// Production fetcher: one shared client, hard total-request timeout, and
/// the size cap enforced on the header (cheap) AND the body (authoritative —
/// a lying Content-Length must not help).
pub struct ReqwestFetcher {
    client: reqwest::Client,
}

impl ReqwestFetcher {
    pub fn new() -> Self {
        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(60))
            .build()
            .unwrap_or_default();
        Self { client }
    }
}

impl Default for ReqwestFetcher {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl MarketFetcher for ReqwestFetcher {
    async fn fetch(&self, url: &str, max_bytes: usize) -> Result<Vec<u8>, String> {
        let response = self
            .client
            .get(url)
            .send()
            .await
            .map_err(|e| format!("request failed: {e}"))?;
        if !response.status().is_success() {
            return Err(format!("HTTP {}", response.status()));
        }
        if let Some(len) = response.content_length()
            && len as usize > max_bytes
        {
            return Err(format!("payload too large ({len} bytes, cap {max_bytes})"));
        }
        let bytes = response.bytes().await.map_err(|e| format!("body read failed: {e}"))?;
        if bytes.len() > max_bytes {
            return Err(format!("payload too large ({} bytes, cap {max_bytes})", bytes.len()));
        }
        Ok(bytes.to_vec())
    }
}

/// One manifest entry. `title`/`description`/`version`/`category` are
/// advisory except for MCP items, whose inline `mcp` object is the payload.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ManifestItem {
    pub kind: String,
    pub name: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub category: Option<String>,
    /// Relative to the manifest URL's directory. Absolute URLs and traversal
    /// are item errors, not sync failures.
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub mcp: Option<ManifestMcp>,
    /// Optional integrity pin (hex SHA-256 of the item's payload). When the
    /// recorded mapping hash matches, the sync skips the item WITHOUT
    /// fetching; when it differs (or the item is new), the fetched payload's
    /// hash must equal the pin or the item errors — a publisher-pinned
    /// manifest doubles as tamper detection.
    #[serde(default)]
    pub sha256: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ManifestMcp {
    /// CHECK-constrained to `stdio` | `sse` on the table.
    pub r#type: String,
    pub endpoint: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct MarketManifest {
    pub version: i64,
    pub items: Vec<ManifestItem>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MarketSourceDto {
    pub id: String,
    pub name: String,
    pub url: String,
    pub enabled: bool,
    pub last_synced_at: Option<i64>,
    /// `"ok" | "error"`, absent until the first sync.
    pub last_sync_status: Option<String>,
    pub last_sync_error: Option<String>,
    pub created_by: String,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MarketSyncReportDto {
    pub source_id: String,
    pub total_indexed: usize,
    pub imported: u32,
    pub updated: u32,
    pub skipped: u32,
    /// `kind:name` entries present locally but gone from the upstream index.
    /// Local rows are KEPT — removal is an explicit admin action.
    pub removed: Vec<String>,
    /// Per-item failures; a bad item never fails the whole sync.
    pub errors: Vec<MarketSyncItemError>,
    /// Upstream entries whose name a self-built row already owns. They ARE imported, under a labelled name (see
    /// [`labelled_market_name`]); the self-built row is never touched. Listed on every sync so the clash stays
    /// visible instead of disappearing after the first import.
    #[serde(default)]
    pub conflicts: Vec<MarketSyncConflict>,
    pub synced_at: i64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MarketSyncConflict {
    /// `kind:name` of the upstream entry.
    pub item: String,
    /// The name it lives under in the registry (and, for a skill, in its SKILL.md frontmatter).
    pub imported_as: String,
    /// Why, in words an administrator can act on.
    pub reason: String,
}

/// The source a manifest item is being synced from.
struct SourceRef<'a> {
    id: &'a str,
    name: &'a str,
    /// The manifest URL; item paths resolve against it.
    url: &'a str,
}

/// The registry name for a market entry whose own name a self-built row already owns.
///
/// Skills carry the source's name in full-width brackets — skill names are free text (often CJK) and this reads
/// naturally next to the original. MCP server names become config keys and tool-name prefixes in the agent CLIs,
/// which only accept `[A-Za-z0-9_-]`, so they get an ASCII suffix. `attempt` > 0 disambiguates further when the
/// labelled name itself is taken.
pub fn labelled_market_name(kind: &str, name: &str, source_name: &str, attempt: usize) -> String {
    let counter = if attempt == 0 {
        String::new()
    } else {
        format!(" {}", attempt + 1)
    };
    if kind == "skill" {
        let source: String = source_name.trim().chars().take(24).collect();
        let source = if source.is_empty() { "market".to_owned() } else { source };
        format!("{name}（{source}{counter}）")
    } else if attempt == 0 {
        format!("{name}-market")
    } else {
        format!("{name}-market-{}", attempt + 1)
    }
}

/// Rewrite the `name:` line of a SKILL.md frontmatter block. Members' engines identify a skill by this name, so a
/// relabelled market skill must carry the new name inside its content too, or two skills with one name reach them.
pub fn with_frontmatter_name(content: &str, name: &str) -> String {
    let normalized = content.replace("\r\n", "\n");
    let Some(rest) = normalized.strip_prefix("---\n") else {
        return content.to_owned();
    };
    let Some(end) = rest.find("\n---") else {
        return content.to_owned();
    };
    let (front, body) = rest.split_at(end);
    let mut replaced = false;
    let front: Vec<String> = front
        .lines()
        .map(|line| {
            if !replaced && line.trim_start().starts_with("name:") && !line.starts_with(char::is_whitespace) {
                replaced = true;
                format!("name: {name}")
            } else {
                line.to_owned()
            }
        })
        .collect();
    if !replaced {
        return content.to_owned();
    }
    format!("---\n{}{}", front.join("\n"), body)
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MarketSyncItemError {
    pub item: String,
    pub error: String,
}

type SourceRow = (
    String,
    String,
    String,
    String,
    bool,
    Option<i64>,
    Option<String>,
    Option<String>,
    String,
    i64,
    i64,
);

fn row_to_source(row: SourceRow) -> MarketSourceDto {
    let (
        id,
        _tenant,
        name,
        url,
        enabled,
        last_synced_at,
        last_sync_status,
        last_sync_error,
        created_by,
        created_at,
        updated_at,
    ) = row;
    MarketSourceDto {
        id,
        name,
        url,
        enabled,
        last_synced_at,
        last_sync_status,
        last_sync_error,
        created_by,
        created_at,
        updated_at,
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

/// Resolve a manifest-relative path against the manifest URL's directory.
/// Absolute URLs and `..` traversal are rejected — a manifest may point
/// anywhere in ITS OWN source tree, not at arbitrary hosts.
fn resolve_item_url(manifest_url: &str, path: &str) -> Result<String, String> {
    let path = path.trim().trim_start_matches('/');
    if path.is_empty() {
        return Err("item path is empty".into());
    }
    if path.contains("://") {
        return Err("item path must be relative to the source".into());
    }
    if path.split('/').any(|seg| seg == "..") {
        return Err("item path must not traverse upward".into());
    }
    let base = manifest_url
        .rsplit_once('/')
        .map(|(dir, _)| dir)
        .unwrap_or(manifest_url);
    Ok(format!("{base}/{path}"))
}

fn parse_manifest(bytes: &[u8]) -> Result<MarketManifest, String> {
    let manifest: MarketManifest =
        serde_json::from_slice(bytes).map_err(|e| format!("index.json is not a valid v1 manifest: {e}"))?;
    if manifest.version != 1 {
        return Err(format!("unsupported manifest version {}", manifest.version));
    }
    Ok(manifest)
}

impl DevopsService {
    // -- market sources (P1-1 round 2) -----------------------------------

    pub async fn list_market_sources(&self, tenant_id: &str) -> Result<Vec<MarketSourceDto>, DevopsError> {
        let rows: Vec<SourceRow> = self
            .db
            .fetch_all_as::<SourceRow>(
                "SELECT id, tenant_id, name, url, enabled, last_synced_at, last_sync_status, last_sync_error, \
                    created_by, created_at, updated_at \
             FROM one_market_sources WHERE tenant_id = ? ORDER BY created_at DESC",
                &db_params![tenant_id],
            )
            .await?;
        Ok(rows.into_iter().map(row_to_source).collect())
    }

    async fn get_market_source(&self, tenant_id: &str, id: &str) -> Result<SourceRow, DevopsError> {
        self.db
            .fetch_optional_as::<SourceRow>(
                "SELECT id, tenant_id, name, url, enabled, last_synced_at, last_sync_status, last_sync_error, \
                    created_by, created_at, updated_at \
             FROM one_market_sources WHERE tenant_id = ? AND id = ?",
                &db_params![tenant_id, id],
            )
            .await?
            .ok_or(DevopsError::NotFound("market source not found".into()))
    }

    pub async fn create_market_source(
        &self,
        tenant_id: &str,
        name: &str,
        url: &str,
        created_by: &str,
    ) -> Result<MarketSourceDto, DevopsError> {
        let name = name.trim();
        let url = url.trim();
        if name.is_empty() {
            return Err(DevopsError::BadRequest("source name is required".into()));
        }
        let scheme = url.split("://").next().unwrap_or_default().to_lowercase();
        if !matches!(scheme.as_str(), "http" | "https") || !url.contains("://") {
            return Err(DevopsError::BadRequest(
                "source url must be an http(s) URL pointing at an index.json".into(),
            ));
        }
        let id = new_id("msrc");
        let now = now_ms();
        self.db.execute(
            "INSERT INTO one_market_sources (id, tenant_id, name, url, enabled, created_by, created_at, updated_at) \
             VALUES (?, ?, ?, ?, 1, ?, ?, ?)",
        &db_params![&id, tenant_id, name, url, created_by, now, now])
        .await
        .map_err(|e| {
            if e.to_string().contains("UNIQUE") {
                DevopsError::BadRequest("a source with this name already exists".into())
            } else {
                DevopsError::from(e)
            }
        })?;
        Ok(row_to_source(self.get_market_source(tenant_id, &id).await?))
    }

    pub async fn update_market_source(
        &self,
        tenant_id: &str,
        id: &str,
        name: Option<&str>,
        url: Option<&str>,
        enabled: Option<bool>,
    ) -> Result<MarketSourceDto, DevopsError> {
        let existing = self.get_market_source(tenant_id, id).await?;
        let name = name.map(str::trim).filter(|n| !n.is_empty()).unwrap_or(&existing.2);
        let url = url.map(str::trim).filter(|u| !u.is_empty()).unwrap_or(&existing.3);
        let enabled = enabled.unwrap_or(existing.4);
        self.db
            .execute(
                "UPDATE one_market_sources SET name = ?, url = ?, enabled = ?, updated_at = ? WHERE id = ?",
                &db_params![name, url, enabled, now_ms(), id],
            )
            .await?;
        Ok(row_to_source(self.get_market_source(tenant_id, id).await?))
    }

    /// Deletes the source and its import mapping; registry rows imported
    /// from it are KEPT — they are published content now, and removing a
    /// source must not silently retract content members already see.
    pub async fn delete_market_source(&self, tenant_id: &str, id: &str) -> Result<(), DevopsError> {
        self.get_market_source(tenant_id, id).await?;
        let mut tx = self.db.begin().await?;
        tx.execute("DELETE FROM one_market_imports WHERE source_id = ?", &db_params![id])
            .await?;
        tx.execute("DELETE FROM one_market_sources WHERE id = ?", &db_params![id])
            .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Sync one source against its manifest. Synchronous and idempotent —
    /// the codebase adds no background schedulers, and an admin pressing
    /// "sync" wants the report, not a promise.
    pub async fn sync_market_source(
        &self,
        tenant_id: &str,
        source_id: &str,
        fetcher: &dyn MarketFetcher,
    ) -> Result<MarketSyncReportDto, DevopsError> {
        let (source_id, _tenant, source_name, source_url, enabled, _synced, _status, _err, _by, _created, _updated) =
            self.get_market_source(tenant_id, source_id).await?;
        if !enabled {
            return Err(DevopsError::BadRequest("source is disabled".into()));
        }

        let mut report = MarketSyncReportDto {
            source_id: source_id.clone(),
            total_indexed: 0,
            imported: 0,
            updated: 0,
            skipped: 0,
            removed: Vec::new(),
            errors: Vec::new(),
            conflicts: Vec::new(),
            synced_at: now_ms(),
        };

        // Local alias so both call sites read the same; the update itself is
        // `record_market_sync_result` (a closure borrowing &self cannot name
        // its async future's lifetime cleanly).

        let index_bytes = match fetcher.fetch(&source_url, FETCH_CAP_BYTES).await {
            Ok(bytes) => bytes,
            Err(e) => {
                self.record_market_sync_result(&source_id, "error", Some(format!("index fetch failed: {e}")))
                    .await;
                return Err(DevopsError::BadRequest(format!("index fetch failed: {e}")));
            }
        };
        let manifest = match parse_manifest(&index_bytes) {
            Ok(m) => m,
            Err(e) => {
                self.record_market_sync_result(&source_id, "error", Some(e.clone()))
                    .await;
                return Err(DevopsError::BadRequest(e));
            }
        };
        report.total_indexed = manifest.items.len();

        let started = std::time::Instant::now();
        for batch in manifest.items.chunks(FETCH_CONCURRENCY) {
            let mut urls = Vec::new();
            for item in batch {
                if item.kind != "skill" || item.name.trim().is_empty() {
                    continue;
                }
                // Preserve the no-network fast path for matching integrity pins.
                if let Some(pin) = &item.sha256 {
                    let existing: Option<(String,)> = self.db.fetch_optional_as(
                        "SELECT content_hash FROM one_market_imports WHERE source_id = ? AND kind = ? AND item_name = ?",
                        &db_params![&source_id, &item.kind, &item.name],
                    ).await?;
                    if existing.is_some_and(|(hash,)| pin.eq_ignore_ascii_case(&hash)) {
                        continue;
                    }
                }
                if let Some(path) = &item.path
                    && let Ok(url) = resolve_item_url(&source_url, path)
                    && !urls.contains(&url)
                {
                    urls.push(url);
                }
            }
            let batch_fetcher = BatchFetcher {
                upstream: fetcher,
                payloads: fetch_batch(fetcher, urls).await,
            };
            for item in batch {
                let label = format!("{}:{}", item.kind, item.name);
                if !MARKET_KINDS.contains(&item.kind.as_str()) {
                    report.errors.push(MarketSyncItemError {
                        item: label,
                        error: format!("unknown kind '{}'", item.kind),
                    });
                    continue;
                }
                if item.name.trim().is_empty() {
                    report.errors.push(MarketSyncItemError {
                        item: label,
                        error: "item name is empty".into(),
                    });
                    continue;
                }
                if let Err(e) = self
                    .sync_market_item(
                        tenant_id,
                        &SourceRef {
                            id: &source_id,
                            name: &source_name,
                            url: &source_url,
                        },
                        item,
                        &batch_fetcher,
                        &mut report,
                    )
                    .await
                {
                    report.errors.push(MarketSyncItemError { item: label, error: e });
                }
            }
        }

        // Items this source previously imported that are gone from the
        // upstream index: reported, rows kept (see the migration's doc).
        let known: Vec<(String, String)> = self
            .db
            .fetch_all_as::<(String, String)>(
                "SELECT kind, item_name FROM one_market_imports WHERE source_id = ?",
                &db_params![&source_id],
            )
            .await?;
        for (kind, name) in known {
            let still_listed = manifest.items.iter().any(|item| item.kind == kind && item.name == name);
            if !still_listed {
                report.removed.push(format!("{kind}:{name}"));
            }
        }

        self.record_market_sync_result(&source_id, "ok", None).await;
        tracing::info!(source_id = %source_id, total = report.total_indexed, imported = report.imported, updated = report.updated, skipped = report.skipped, errors = report.errors.len(), conflicts = report.conflicts.len(), elapsed_ms = started.elapsed().as_millis(), "content market synchronization finished");
        Ok(report)
    }

    /// One manifest item: fetch (skills) / validate / hash / upsert. Errors
    /// are the ITEM's, reported and isolated.
    async fn sync_market_item(
        &self,
        // Registry rows carry no tenant column (tenancy is scope-based, see
        // 013_content_origin.sql), but `one_content_categories` IS
        // tenant-scoped, so a manifest `category` is resolved to a category
        // row under this tenant — see `ensure_market_category`.
        tenant_id: &str,
        source: &SourceRef<'_>,
        item: &ManifestItem,
        fetcher: &dyn MarketFetcher,
        report: &mut MarketSyncReportDto,
    ) -> Result<(), String> {
        let (source_id, source_name, manifest_url) = (source.id, source.name, source.url);
        let table = if item.kind == "skill" {
            "one_skill_registry"
        } else {
            "one_mcp_registry"
        };
        // The registry row's current name comes along: a relabelled entry keeps its label on every update.
        let mapping: Option<(String, String, Option<String>)> = self
            .db
            .fetch_optional_as::<(String, String, Option<String>)>(
                &format!(
                    "SELECT m.registry_id, m.content_hash, r.name FROM one_market_imports m \
                     LEFT JOIN {table} r ON r.id = m.registry_id \
                     WHERE m.source_id = ? AND m.kind = ? AND m.item_name = ?"
                ),
                &db_params![source_id, &item.kind, &item.name],
            )
            .await
            .map_err(|e| format!("mapping lookup failed: {e}"))?;
        if let Some((_, _, Some(registry_name))) = &mapping
            && registry_name != &item.name
        {
            report.conflicts.push(MarketSyncConflict {
                item: format!("{}:{}", item.kind, item.name),
                imported_as: registry_name.clone(),
                reason: format!(
                    "a self-built {} is named '{}'; the market version is kept as '{registry_name}'",
                    item.kind, item.name
                ),
            });
        }

        // A publisher-pinned hash matching the recorded one skips the item
        // entirely — no fetch, no write. Everything below is for new or
        // changed items.
        if let (Some((_, existing_hash, _)), Some(declared)) = (&mapping, &item.sha256)
            && declared.eq_ignore_ascii_case(existing_hash)
        {
            report.skipped += 1;
            return Ok(());
        }

        // A manifest `category` is a display name; resolve it to a row in
        // `one_content_categories` (get-or-create under this tenant) so the
        // registry's `category_id` is a real reference the console's category
        // filter groups by. Absent category or missing table → None, exactly
        // as the raw-string write did before.
        let category_id = match item.category.as_deref().map(str::trim).filter(|c| !c.is_empty()) {
            Some(name) => self.ensure_market_category(tenant_id, &item.kind, name).await?,
            None => None,
        };

        let (payload_hash, import) = match item.kind.as_str() {
            "skill" => {
                let path = item
                    .path
                    .as_deref()
                    .ok_or("skill item requires a 'path' to its SKILL.md")?;
                let file_url = resolve_item_url(manifest_url, path)?;
                let bytes = fetcher.fetch(&file_url, FETCH_CAP_BYTES).await?;
                let content = String::from_utf8(bytes).map_err(|_| "SKILL.md must be UTF-8 text".to_string())?;
                let parsed = dream_core_cron::skill_file::validate_skill_content(&content)
                    .map_err(|e| format!("SKILL.md failed validation: {e}"))?;
                if parsed.name != item.name {
                    return Err(format!(
                        "manifest name '{}' does not match the SKILL.md frontmatter name '{}'",
                        item.name, parsed.name
                    ));
                }
                (
                    sha256_hex(content.as_bytes()),
                    MarketImport::Skill {
                        name: parsed.name,
                        description: parsed.description,
                        content,
                        category_id: category_id.clone(),
                    },
                )
            }
            "mcp" => {
                let mcp = item
                    .mcp
                    .as_ref()
                    .ok_or("mcp item requires an 'mcp' object with type and endpoint")?;
                if !matches!(mcp.r#type.as_str(), "stdio" | "sse") {
                    return Err(format!("mcp type must be 'stdio' or 'sse', got '{}'", mcp.r#type));
                }
                let canonical = serde_json::json!({ "type": mcp.r#type, "endpoint": mcp.endpoint });
                (
                    sha256_hex(canonical.to_string().as_bytes()),
                    MarketImport::Mcp {
                        name: item.name.clone(),
                        mcp_type: mcp.r#type.clone(),
                        endpoint: mcp.endpoint.clone(),
                        category_id: category_id.clone(),
                    },
                )
            }
            other => return Err(format!("unknown kind '{other}'")),
        };

        if let Some(declared) = &item.sha256
            && !payload_hash.eq_ignore_ascii_case(declared)
        {
            return Err(format!(
                "fetched payload hash {payload_hash} does not match the manifest pin {declared}"
            ));
        }

        if let Some((registry_id, existing_hash, registry_name)) = mapping {
            if existing_hash == payload_hash {
                report.skipped += 1;
                return Ok(());
            }
            let import = match registry_name {
                Some(registry_name) if registry_name != item.name => import.renamed(&registry_name),
                _ => import,
            };
            import.update_by_id(&self.db, &registry_id).await?;
            self.db.execute("UPDATE one_market_imports SET content_hash = ?, updated_at = ? WHERE source_id = ? AND kind = ? AND item_name = ?", &db_params![&payload_hash, now_ms(), source_id, &item.kind, &item.name])
                .await
                .map_err(|e| format!("mapping update failed: {e}"))?;
            report.updated += 1;
            return Ok(());
        }

        // New mapping. Names are unique across the registry (D7, enforced at
        // the app level — no DB UNIQUE on those tables): a collision with a
        // self-built row was already reported as a conflict above (and `upsert_new`
        // still refuses it if one appears in between); a collision with
        // another MARKET row is an adoption (update in place + mapping
        // created), which also makes delete-source-then-re-add idempotent
        // instead of piling up orphan rows.
        let mut registry_name = item.name.clone();
        let mut attempt = 0;
        while self.self_built_name_exists(&item.kind, &registry_name).await? {
            registry_name = labelled_market_name(&item.kind, &item.name, source_name, attempt);
            attempt += 1;
            if attempt > 20 {
                return Err(format!("no free name for '{}' next to self-built content", item.name));
            }
        }
        let import = if registry_name == item.name {
            import
        } else {
            report.conflicts.push(MarketSyncConflict {
                item: format!("{}:{}", item.kind, item.name),
                imported_as: registry_name.clone(),
                reason: format!(
                    "a self-built {} is named '{}'; the market version was imported as '{registry_name}'",
                    item.kind, item.name
                ),
            });
            import.renamed(&registry_name)
        };
        let new_id = import.upsert_new(&self.db, &registry_name, &item.kind).await?;
        self.db
            .execute(
                "INSERT INTO one_market_imports (source_id, kind, item_name, registry_id, content_hash, updated_at) \
             VALUES (?, ?, ?, ?, ?, ?)",
                &db_params![source_id, &item.kind, &item.name, &new_id, &payload_hash, now_ms()],
            )
            .await
            .map_err(|e| format!("mapping insert failed: {e}"))?;
        report.imported += 1;
        Ok(())
    }

    /// Whether a row of this kind and name exists that the market did not create.
    async fn self_built_name_exists(&self, kind: &str, name: &str) -> Result<bool, String> {
        let table = if kind == "skill" {
            "one_skill_registry"
        } else {
            "one_mcp_registry"
        };
        let origin: Option<String> = self
            .db
            .fetch_optional_scalar(&format!("SELECT origin FROM {table} WHERE name = ?"), &db_params![name])
            .await
            .map_err(|e| format!("collision check failed: {e}"))?;
        Ok(origin.is_some_and(|origin| origin != "market"))
    }

    /// Persist the sync outcome on the source row (status + error text).
    /// Best-effort by the same convention as every telemetry write here: a
    /// failed status update is logged, never propagated — the report the
    /// caller holds is the authoritative result.
    async fn record_market_sync_result(&self, source_id: &str, status: &str, error: Option<String>) {
        if let Err(e) = self.db.execute(
            "UPDATE one_market_sources SET last_synced_at = ?, last_sync_status = ?, last_sync_error = ? WHERE id = ?",
            &db_params![now_ms(), status, error, source_id],
        )
        .await
        {
            tracing::warn!(error = %e, source_id, "failed to record the market sync result");
        }
    }

    /// Get-or-create a flat (`parent_id IS NULL`) category row for a manifest
    /// `category` name and return its id.
    ///
    /// `one_content_categories` is a `dream-domain-employee` table (migration
    /// 007) — devops already depends on employee, and this file already writes
    /// raw SQL against several cross-domain tables, so a direct query is
    /// consistent. Tolerant of an absent table (`Ok(None)`): the app runner
    /// applies every domain's migrations, but a devops-only test pool may not
    /// have it, and losing the category is never worth failing an import.
    ///
    /// Two known boundaries, deliberate for v1:
    /// - categories are tenant-scoped while the registry rows they tag are
    ///   org-scoped (no tenant column) — a single-tenant enterprise deploy
    ///   (the norm) is unaffected; under multi-tenancy tenant B sees the skill
    ///   row but not tenant A's category name in its filter.
    /// - no `(tenant_id, resource_type, name)` unique index (007 has none), so
    ///   two syncs racing for the same new category under one tenant can
    ///   double-insert. Sync is a manual admin action and the 分类与标签 page
    ///   can merge; not worth a cross-dialect unique index on a TEXT column.
    async fn ensure_market_category(
        &self,
        tenant_id: &str,
        resource_type: &str,
        name: &str,
    ) -> Result<Option<String>, String> {
        let existing: Result<Option<String>, _> = self
            .db
            .fetch_optional_scalar(
                "SELECT id FROM one_content_categories \
                 WHERE tenant_id = ? AND resource_type = ? AND name = ? AND parent_id IS NULL",
                &db_params![tenant_id, resource_type, name],
            )
            .await;
        match existing {
            Ok(Some(id)) => return Ok(Some(id)),
            Ok(None) => {}
            Err(e) => {
                let msg = e.to_string();
                if msg.contains("no such table") || msg.contains("1146") || msg.contains("doesn't exist") {
                    return Ok(None);
                }
                return Err(format!("category lookup failed: {msg}"));
            }
        }
        let id = new_id("cat");
        let now = now_ms();
        self.db
            .execute(
                "INSERT INTO one_content_categories \
                 (id, tenant_id, parent_id, resource_type, name, sort_order, created_at, updated_at) \
                 VALUES (?, ?, NULL, ?, ?, 0, ?, ?)",
                &db_params![&id, tenant_id, resource_type, name, now, now],
            )
            .await
            .map_err(|e| format!("category insert failed: {e}"))?;
        Ok(Some(id))
    }
}

/// The registry write for one manifest item, split by kind. Both variants
/// write origin='market' and published=1 on INSERT — a market import is
/// published by definition (the admin synced it to distribute); UPDATE
/// paths keep whatever publish state the tenant set afterwards.
///
/// `category_id` is a `one_content_categories` row id already resolved from
/// the manifest's `category` name by `ensure_market_category` (or `None`).
enum MarketImport {
    Skill {
        name: String,
        description: String,
        content: String,
        category_id: Option<String>,
    },
    Mcp {
        name: String,
        mcp_type: String,
        endpoint: String,
        category_id: Option<String>,
    },
}

impl MarketImport {
    /// The same entry under another registry name; a skill's SKILL.md frontmatter is rewritten to match.
    fn renamed(self, new_name: &str) -> Self {
        match self {
            Self::Skill {
                description,
                content,
                category_id,
                ..
            } => Self::Skill {
                name: new_name.to_owned(),
                description,
                content: with_frontmatter_name(&content, new_name),
                category_id,
            },
            Self::Mcp {
                mcp_type,
                endpoint,
                category_id,
                ..
            } => Self::Mcp {
                name: new_name.to_owned(),
                mcp_type,
                endpoint,
                category_id,
            },
        }
    }

    async fn update_by_id(&self, pool: &DbPool, registry_id: &str) -> Result<(), String> {
        match self {
            Self::Skill {
                description,
                content,
                category_id,
                ..
            } => {
                pool.execute(
                    "UPDATE one_skill_registry SET description = ?, content = ?, category_id = ?, updated_at = ? WHERE id = ?",
                    &db_params![description, content, category_id, now_ms(), registry_id],
                )
                .await
                .map_err(|e| format!("registry update failed: {e}"))?;
            }
            Self::Mcp {
                mcp_type,
                endpoint,
                category_id,
                ..
            } => {
                pool.execute(
                    "UPDATE one_mcp_registry SET type = ?, endpoint = ?, category_id = ?, updated_at = ? WHERE id = ?",
                    &db_params![mcp_type, endpoint, category_id, now_ms(), registry_id],
                )
                .await
                .map_err(|e| format!("registry update failed: {e}"))?;
            }
        }
        Ok(())
    }

    /// Insert (no existing row) or adopt (an existing origin='market' row
    /// with this name), and return the registry id. A self-built row with
    /// the same name is an error — admin-authored content is never taken
    /// over by a sync.
    async fn upsert_new(&self, pool: &DbPool, item_name: &str, kind: &str) -> Result<String, String> {
        let table = if kind == "skill" {
            "one_skill_registry"
        } else {
            "one_mcp_registry"
        };
        let existing: Option<(String, String)> = pool
            .fetch_optional_as::<(String, String)>(
                &format!("SELECT id, origin FROM {table} WHERE name = ?"),
                &db_params![item_name],
            )
            .await
            .map_err(|e| format!("collision check failed: {e}"))?;
        if let Some((id, origin)) = existing {
            if origin != "market" {
                return Err(format!(
                    "name '{item_name}' is already taken by a self-built row; rename one of them"
                ));
            }
            // Adopt: another source (or a deleted-and-re-added one) owns this
            // market row. Update it into this source's shape.
            self.update_by_id(pool, &id).await?;
            return Ok(id);
        }
        let now = now_ms();
        match self {
            Self::Skill {
                name,
                description,
                content,
                category_id,
            } => {
                let id = new_id("oskill");
                pool.execute(
                    "INSERT INTO one_skill_registry \
                     (id, name, description, content, enabled, auto_active, scope, team_id, visibility, \
                      origin, category_id, published, created_by, created_at, updated_at) \
                     VALUES (?, ?, ?, ?, 1, 0, 'org', NULL, 'all', 'market', ?, 1, 'market-sync', ?, ?)",
                    &db_params![&id, name, description, content, category_id, now, now],
                )
                .await
                .map_err(|e| format!("registry insert failed: {e}"))?;
                Ok(id)
            }
            Self::Mcp {
                name,
                mcp_type,
                endpoint,
                category_id,
            } => {
                let id = new_id("omcp");
                pool.execute(
                    "INSERT INTO one_mcp_registry \
                     (id, name, type, endpoint, enabled, has_keys, secrets_json, scope, team_id, visibility, \
                      origin, category_id, published, created_by, created_at, updated_at) \
                     VALUES (?, ?, ?, ?, 1, 0, NULL, 'org', NULL, 'all', 'market', ?, 1, 'market-sync', ?, ?)",
                    &db_params![&id, name, mcp_type, endpoint, category_id, now, now],
                )
                .await
                .map_err(|e| format!("registry insert failed: {e}"))?;
                Ok(id)
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::Mutex;

    async fn setup() -> (sqlx::SqlitePool, DevopsService) {
        // Single connection so the in-memory database outlives one call.
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        crate::migrate::run_one_devops_migrations(&dream_core_db::DbPool::Sqlite(pool.clone()))
            .await
            .unwrap();
        // `one_content_categories` is an employee-domain table; the sync now
        // resolves manifest categories against it (see `ensure_market_category`).
        dream_domain_employee::migrate::run_one_employee_migrations(&dream_core_db::DbPool::Sqlite(pool.clone()))
            .await
            .unwrap();
        let service = DevopsService::new(dream_core_db::DbPool::Sqlite(pool.clone()));
        (pool, service)
    }

    /// Serves canned URLs; anything else is a 404-style error.
    struct FakeFetcher {
        responses: HashMap<String, &'static [u8]>,
        fetch_log: Mutex<Vec<String>>,
    }

    impl FakeFetcher {
        fn new(pairs: &[(&str, &'static [u8])]) -> Self {
            Self {
                responses: pairs.iter().map(|(u, b)| (u.to_string(), *b)).collect(),
                fetch_log: Mutex::new(Vec::new()),
            }
        }
    }

    #[async_trait]
    impl MarketFetcher for FakeFetcher {
        async fn fetch(&self, url: &str, _max: usize) -> Result<Vec<u8>, String> {
            self.fetch_log.lock().unwrap().push(url.to_owned());
            self.responses
                .get(url)
                .map(|b| b.to_vec())
                .ok_or_else(|| format!("HTTP 404 for {url}"))
        }
    }

    const MANIFEST: &str = r#"{"version":1,"items":[
        {"kind":"skill","name":"review-skill","path":"skills/review/SKILL.md"},
        {"kind":"mcp","name":"jira","mcp":{"type":"sse","endpoint":"https://jira.example.com/mcp"}}
    ]}"#;

    const SKILL_MD: &str = "---\nname: review-skill\ndescription: Reviews code\n---\n\nDo a review.";

    fn source_url() -> &'static str {
        "https://market.example.com/base/index.json"
    }

    fn skill_url() -> &'static str {
        "https://market.example.com/base/skills/review/SKILL.md"
    }

    async fn make_source(service: &DevopsService) -> String {
        service
            .create_market_source("t1", "acme", source_url(), "admin1")
            .await
            .unwrap()
            .id
    }

    async fn registry_row(pool: &sqlx::SqlitePool, table: &str, name: &str) -> Option<(String, String, i64)> {
        sqlx::query_as::<_, (String, String, i64)>(sqlx::AssertSqlSafe(format!(
            "SELECT id, origin, published FROM {table} WHERE name = ?"
        )))
        .bind(name)
        .fetch_optional(pool)
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn sync_imports_skills_and_mcp_with_market_origin() {
        let (pool, service) = setup().await;
        let id = make_source(&service).await;
        let fetcher = FakeFetcher::new(&[(source_url(), MANIFEST.as_bytes()), (skill_url(), SKILL_MD.as_bytes())]);

        let report = service.sync_market_source("t1", &id, &fetcher).await.unwrap();
        assert_eq!(report.total_indexed, 2);
        assert_eq!(report.imported, 2);
        assert_eq!(report.errors.len(), 0);

        let (_, _, published) = registry_row(&pool, "one_skill_registry", "review-skill")
            .await
            .expect("skill imported");
        assert_eq!(published, 1);
        let (_, mcp_origin, _) = registry_row(&pool, "one_mcp_registry", "jira")
            .await
            .expect("mcp imported");
        assert_eq!(mcp_origin, "market");

        let count: i64 = dream_core_db::DbPool::Sqlite(pool.clone())
            .fetch_one_scalar(
                "SELECT COUNT(*) FROM one_market_imports WHERE source_id = ?",
                &db_params![&id],
            )
            .await
            .unwrap();
        assert_eq!(count, 2);
    }

    #[tokio::test]
    async fn manifest_category_is_resolved_to_a_content_category_row() {
        let (pool, service) = setup().await;
        let id = make_source(&service).await;
        let manifest: &str = r#"{"version":1,"items":[
            {"kind":"skill","name":"review-skill","path":"skills/review/SKILL.md","category":"测试与安全"},
            {"kind":"mcp","name":"jira","category":"开发工具","mcp":{"type":"sse","endpoint":"https://jira.example.com/mcp"}}
        ]}"#;
        let fetcher = FakeFetcher::new(&[(source_url(), manifest.as_bytes()), (skill_url(), SKILL_MD.as_bytes())]);

        let report = service.sync_market_source("t1", &id, &fetcher).await.unwrap();
        assert_eq!(report.imported, 2);
        assert_eq!(report.errors.len(), 0);

        let pool = dream_core_db::DbPool::Sqlite(pool.clone());
        let cat_count: i64 = pool
            .fetch_one_scalar(
                "SELECT COUNT(*) FROM one_content_categories WHERE tenant_id = 't1'",
                &[],
            )
            .await
            .unwrap();
        assert_eq!(cat_count, 2);
        let skill_cat: (String, String) = pool
            .fetch_one_as(
                "SELECT c.name, c.resource_type FROM one_skill_registry s \
                 JOIN one_content_categories c ON c.id = s.category_id WHERE s.name = 'review-skill'",
                &[],
            )
            .await
            .unwrap();
        assert_eq!(skill_cat, ("测试与安全".to_owned(), "skill".to_owned()));
        let mcp_cat: (String, String) = pool
            .fetch_one_as(
                "SELECT c.name, c.resource_type FROM one_mcp_registry m \
                 JOIN one_content_categories c ON c.id = m.category_id WHERE m.name = 'jira'",
                &[],
            )
            .await
            .unwrap();
        assert_eq!(mcp_cat, ("开发工具".to_owned(), "mcp".to_owned()));

        // Re-sync with the SAME categories: no new category rows (get-or-create).
        service.sync_market_source("t1", &id, &fetcher).await.unwrap();
        let cat_count_after: i64 = pool
            .fetch_one_scalar(
                "SELECT COUNT(*) FROM one_content_categories WHERE tenant_id = 't1'",
                &[],
            )
            .await
            .unwrap();
        assert_eq!(
            cat_count_after, 2,
            "get-or-create must not duplicate existing categories"
        );
    }

    /// Real MySQL: `ensure_market_category`'s get-or-create runs the same
    /// SELECT / INSERT against MySQL, and the registry `category_id` must
    /// round-trip as a real reference. Requires `DREAM_TEST_MYSQL_URL`.
    #[tokio::test]
    async fn manifest_category_resolution_works_on_mysql() {
        let Some(mysql_db) = dream_core_db::testing::mysql_test_pool().await else {
            eprintln!("skipping: DREAM_TEST_MYSQL_URL not set");
            return;
        };
        crate::migrate::run_one_devops_migrations(&mysql_db.pool).await.unwrap();
        dream_domain_employee::migrate::run_one_employee_migrations(&mysql_db.pool)
            .await
            .unwrap();
        let service = DevopsService::new(mysql_db.pool.clone());
        let id = service
            .create_market_source("t1", "acme", source_url(), "admin1")
            .await
            .unwrap()
            .id;
        let manifest: &str = r#"{"version":1,"items":[
            {"kind":"skill","name":"review-skill","path":"skills/review/SKILL.md","category":"测试与安全"},
            {"kind":"mcp","name":"jira","category":"测试与安全","mcp":{"type":"sse","endpoint":"https://jira.example.com/mcp"}}
        ]}"#;
        let fetcher = FakeFetcher::new(&[(source_url(), manifest.as_bytes()), (skill_url(), SKILL_MD.as_bytes())]);

        let report = service.sync_market_source("t1", &id, &fetcher).await.unwrap();
        assert_eq!(report.imported, 2);
        assert_eq!(report.errors.len(), 0);

        // Same name, different resource_type → two distinct category rows.
        let cat_count: i64 = mysql_db
            .pool
            .fetch_one_scalar(
                "SELECT COUNT(*) FROM one_content_categories WHERE tenant_id = 't1'",
                &[],
            )
            .await
            .unwrap();
        assert_eq!(cat_count, 2);
        let joined: i64 = mysql_db
            .pool
            .fetch_one_scalar(
                "SELECT COUNT(*) FROM one_skill_registry s \
                 JOIN one_content_categories c ON c.id = s.category_id \
                 WHERE s.name = 'review-skill' AND c.name = '测试与安全'",
                &[],
            )
            .await
            .unwrap();
        assert_eq!(joined, 1);

        mysql_db.cleanup().await.unwrap();
    }

    #[tokio::test]
    async fn resync_with_a_matching_pin_skips_the_fetch_entirely() {
        let (pool, service) = setup().await;
        let id = make_source(&service).await;
        let fetcher = FakeFetcher::new(&[(source_url(), MANIFEST.as_bytes()), (skill_url(), SKILL_MD.as_bytes())]);
        service.sync_market_source("t1", &id, &fetcher).await.unwrap();

        // Second round: the manifest pins the content hashes, so the sync
        // skips BOTH items without fetching either payload — the index is
        // the only request.
        let pinned = format!(
            r#"{{"version":1,"items":[
            {{"kind":"skill","name":"review-skill","path":"skills/review/SKILL.md","sha256":"{skill_hash}"}},
            {{"kind":"mcp","name":"jira","sha256":"{mcp_hash}","mcp":{{"type":"sse","endpoint":"https://jira.example.com/mcp"}}}}
        ]}}"#,
            skill_hash = sha256_hex(SKILL_MD.as_bytes()),
            mcp_hash = sha256_hex(
                serde_json::json!({"type":"sse","endpoint":"https://jira.example.com/mcp"})
                    .to_string()
                    .as_bytes()
            ),
        );
        let pinned: &'static [u8] = Box::leak(pinned.into_bytes().into_boxed_slice());
        let fetcher2 = FakeFetcher::new(&[(source_url(), pinned)]);
        let report = service.sync_market_source("t1", &id, &fetcher2).await.unwrap();
        assert_eq!(report.imported, 0);
        assert_eq!(report.updated, 0);
        assert_eq!(report.skipped, 2, "matching pins skip without a fetch or a write");
        assert_eq!(
            fetcher2.fetch_log.lock().unwrap().len(),
            1,
            "only the index was fetched; payloads were skipped"
        );
        pool.close().await;
    }

    #[tokio::test]
    async fn a_pin_disagreeing_with_the_fetched_payload_is_an_integrity_error() {
        let (pool, service) = setup().await;
        let id = make_source(&service).await;
        let wrong_pin = "0".repeat(64);
        let pinned = format!(
            r#"{{"version":1,"items":[
            {{"kind":"skill","name":"review-skill","path":"skills/review/SKILL.md","sha256":"{wrong_pin}"}}
        ]}}"#
        );
        let pinned: &'static [u8] = Box::leak(pinned.into_bytes().into_boxed_slice());
        let fetcher = FakeFetcher::new(&[(source_url(), pinned), (skill_url(), SKILL_MD.as_bytes())]);

        let report = service.sync_market_source("t1", &id, &fetcher).await.unwrap();
        assert_eq!(report.imported, 0, "a tampered payload must not land");
        assert_eq!(report.errors.len(), 1);
        assert!(report.errors[0].error.contains("does not match the manifest pin"));
        pool.close().await;
    }

    #[tokio::test]
    async fn changed_content_updates_the_registry_row() {
        let (pool, service) = setup().await;
        let id = make_source(&service).await;
        let fetcher = FakeFetcher::new(&[(source_url(), MANIFEST.as_bytes()), (skill_url(), SKILL_MD.as_bytes())]);
        service.sync_market_source("t1", &id, &fetcher).await.unwrap();

        let changed: &'static [u8] = b"---\nname: review-skill\ndescription: Reviews code v2\n---\n\nUpdated body.";
        let fetcher2 = FakeFetcher::new(&[(source_url(), MANIFEST.as_bytes()), (skill_url(), changed)]);
        let report = service.sync_market_source("t1", &id, &fetcher2).await.unwrap();
        assert_eq!(report.updated, 1);
        assert_eq!(report.imported, 0);

        let row: (String,) = sqlx::query_as("SELECT content FROM one_skill_registry WHERE name = 'review-skill'")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert!(row.0.contains("Updated body."));
    }

    async fn seed_self_built_review_skill(service: &DevopsService) {
        service
            .upsert_skill(
                None,
                "review-skill",
                "admin's own",
                "own content",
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
    }

    #[tokio::test]
    async fn a_self_built_name_collision_imports_the_market_entry_under_a_labelled_name() {
        let (pool, service) = setup().await;
        seed_self_built_review_skill(&service).await;
        let id = make_source(&service).await;
        let fetcher = FakeFetcher::new(&[(source_url(), MANIFEST.as_bytes()), (skill_url(), SKILL_MD.as_bytes())]);

        let report = service.sync_market_source("t1", &id, &fetcher).await.unwrap();
        assert_eq!(report.imported, 2, "both entries are imported");
        assert!(
            report.errors.is_empty(),
            "a name owned by admin content is not a sync failure"
        );
        assert_eq!(report.conflicts.len(), 1);
        assert_eq!(report.conflicts[0].item, "skill:review-skill");
        assert_eq!(report.conflicts[0].imported_as, "review-skill（acme）");
        assert!(fetcher.fetch_log.lock().unwrap().contains(&skill_url().to_string()));

        let rows: Vec<(String, String, String)> =
            sqlx::query_as("SELECT name, origin, content FROM one_skill_registry ORDER BY origin, name")
                .fetch_all(&pool)
                .await
                .unwrap();
        assert_eq!(rows.len(), 2);
        let (market_name, market_origin, market_content) = &rows[0];
        assert_eq!(
            (market_name.as_str(), market_origin.as_str()),
            ("review-skill（acme）", "market")
        );
        let parsed = dream_core_cron::skill_file::validate_skill_content(market_content).unwrap();
        assert_eq!(
            parsed.name, "review-skill（acme）",
            "members' engines see the label too"
        );
        let (own_name, own_origin, own_content) = &rows[1];
        assert_eq!(
            (own_name.as_str(), own_origin.as_str(), own_content.as_str()),
            ("review-skill", "self_built", "own content"),
            "the self-built row is untouched"
        );
    }

    #[tokio::test]
    async fn a_labelled_entry_keeps_its_label_on_update_and_stays_listed_as_a_conflict() {
        let (pool, service) = setup().await;
        seed_self_built_review_skill(&service).await;
        let id = make_source(&service).await;
        let v1 = FakeFetcher::new(&[(source_url(), MANIFEST.as_bytes()), (skill_url(), SKILL_MD.as_bytes())]);
        service.sync_market_source("t1", &id, &v1).await.unwrap();

        let unchanged = service.sync_market_source("t1", &id, &v1).await.unwrap();
        assert_eq!(unchanged.conflicts.len(), 1, "still visible when nothing changed");
        assert_eq!(unchanged.imported, 0);

        const UPDATED: &str = "---\nname: review-skill\ndescription: Reviews code\n---\n\nDo a better review.";
        let v2 = FakeFetcher::new(&[(source_url(), MANIFEST.as_bytes()), (skill_url(), UPDATED.as_bytes())]);
        let report = service.sync_market_source("t1", &id, &v2).await.unwrap();
        assert_eq!(report.updated, 1);
        assert_eq!(report.conflicts.len(), 1);
        let (name, content): (String, String) =
            sqlx::query_as("SELECT name, content FROM one_skill_registry WHERE origin = 'market'")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(name, "review-skill（acme）");
        assert!(content.contains("Do a better review."));
        assert_eq!(
            dream_core_cron::skill_file::validate_skill_content(&content)
                .unwrap()
                .name,
            "review-skill（acme）"
        );
    }

    #[test]
    fn labels_are_readable_for_skills_and_identifier_safe_for_mcp() {
        assert_eq!(
            labelled_market_name("skill", "测试用例设计", "官方 One Work 内容", 0),
            "测试用例设计（官方 One Work 内容）"
        );
        assert_eq!(labelled_market_name("skill", "a", "src", 1), "a（src 2）");
        assert_eq!(labelled_market_name("skill", "a", "  ", 0), "a（market）");
        assert_eq!(labelled_market_name("mcp", "jira", "官方", 0), "jira-market");
        assert_eq!(labelled_market_name("mcp", "jira", "官方", 2), "jira-market-3");
    }

    #[test]
    fn only_the_top_level_frontmatter_name_is_rewritten() {
        let content = "---\r\nname: old\r\ndescription: d\r\nmeta:\r\n  name: nested\r\n---\r\n\r\nname: in body";
        let rewritten = with_frontmatter_name(content, "new（x）");
        assert!(rewritten.starts_with("---\nname: new（x）\n"));
        assert!(rewritten.contains("  name: nested"));
        assert!(rewritten.ends_with("name: in body"));
        assert_eq!(with_frontmatter_name("no frontmatter", "x"), "no frontmatter");
    }

    #[tokio::test]
    async fn items_missing_from_upstream_are_reported_and_rows_kept() {
        let (pool, service) = setup().await;
        let id = make_source(&service).await;
        let fetcher = FakeFetcher::new(&[(source_url(), MANIFEST.as_bytes()), (skill_url(), SKILL_MD.as_bytes())]);
        service.sync_market_source("t1", &id, &fetcher).await.unwrap();

        let mcp_only: &'static [u8] =
            br#"{"version":1,"items":[{"kind":"mcp","name":"jira","mcp":{"type":"sse","endpoint":"https://jira.example.com/mcp"}}]}"#;
        let fetcher2 = FakeFetcher::new(&[(source_url(), mcp_only)]);
        let report = service.sync_market_source("t1", &id, &fetcher2).await.unwrap();
        assert_eq!(report.removed, vec!["skill:review-skill".to_owned()]);
        assert!(
            registry_row(&pool, "one_skill_registry", "review-skill")
                .await
                .is_some()
        );
    }

    #[tokio::test]
    async fn source_level_failures_record_error_status() {
        let (_pool, service) = setup().await;
        let id = make_source(&service).await;
        let fetcher = FakeFetcher::new(&[]);

        let err = service.sync_market_source("t1", &id, &fetcher).await.unwrap_err();
        assert!(err.to_string().contains("index fetch failed"));

        let source = service.list_market_sources("t1").await.unwrap().remove(0);
        assert_eq!(source.last_sync_status.as_deref(), Some("error"));
        assert!(
            source
                .last_sync_error
                .as_deref()
                .unwrap()
                .contains("index fetch failed")
        );

        let bad: &'static [u8] = br#"{"version":9,"items":[]}"#;
        let fetcher2 = FakeFetcher::new(&[(source_url(), bad)]);
        let err2 = service.sync_market_source("t1", &id, &fetcher2).await.unwrap_err();
        assert!(err2.to_string().contains("unsupported manifest version"));
    }

    #[tokio::test]
    async fn disabled_sources_refuse_to_sync_and_delete_keeps_registry_rows() {
        let (pool, service) = setup().await;
        let id = make_source(&service).await;
        let fetcher = FakeFetcher::new(&[(source_url(), MANIFEST.as_bytes()), (skill_url(), SKILL_MD.as_bytes())]);
        service.sync_market_source("t1", &id, &fetcher).await.unwrap();

        service
            .update_market_source("t1", &id, None, None, Some(false))
            .await
            .unwrap();
        assert_eq!(
            service
                .sync_market_source("t1", &id, &fetcher)
                .await
                .unwrap_err()
                .code(),
            "BAD_REQUEST"
        );

        service.delete_market_source("t1", &id).await.unwrap();
        assert!(service.list_market_sources("t1").await.unwrap().is_empty());
        let mappings: i64 = dream_core_db::DbPool::Sqlite(pool.clone())
            .fetch_one_scalar("SELECT COUNT(*) FROM one_market_imports", &[])
            .await
            .unwrap();
        assert_eq!(mappings, 0);
        assert!(
            registry_row(&pool, "one_skill_registry", "review-skill")
                .await
                .is_some()
        );
    }

    #[tokio::test]
    async fn source_validation_and_tenant_isolation() {
        let (_pool, service) = setup().await;
        assert_eq!(
            service
                .create_market_source("t1", "x", "ftp://example.com/index.json", "admin1")
                .await
                .unwrap_err()
                .code(),
            "BAD_REQUEST"
        );
        assert_eq!(
            service
                .create_market_source("t1", "  ", "https://a.example.com/index.json", "admin1")
                .await
                .unwrap_err()
                .code(),
            "BAD_REQUEST"
        );
        service
            .create_market_source("t1", "acme", source_url(), "admin1")
            .await
            .unwrap();
        assert_eq!(
            service
                .create_market_source("t1", "acme", "https://b.example.com/index.json", "admin1")
                .await
                .unwrap_err()
                .code(),
            "BAD_REQUEST"
        );
        service
            .create_market_source("t2", "other-tenant", source_url(), "admin2")
            .await
            .unwrap();
        assert_eq!(service.list_market_sources("t1").await.unwrap().len(), 1);
    }
}
