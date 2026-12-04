//! Enterprise configuration backup / restore (P1-1).
//!
//! Procurement due diligence asks "how do I back this up and how do I get it
//! back", and until now the answer was "you can't". This exports the
//! enterprise-side configuration — project groups, memberships, departments,
//! invites, companies, SSO wiring and the shared registries — as a
//! single versioned JSON document, and restores it idempotently.
//!
//! # Deliberate exclusions
//!
//! * **Commercial grants and installation identity.** Configuration restores
//!   cannot activate a subscription or transplant its deployment binding.
//!
//! * **User conversations and messages.** Orders of magnitude larger than the
//!   config, and personal rather than organizational data. A "restore" that
//!   replayed someone's chat history into a new deployment would be a privacy
//!   problem, not a feature.
//! * **Secrets.** A backup file gets downloaded, emailed and checked into
//!   places nobody audits. Shipping IdP client secrets, LDAP bind passwords, MCP
//!   credentials or the exit-password hash inside it would turn every copy into
//!   a credential leak. They are stripped on export and must be re-entered
//!   on a new deployment. Existing credentials are retained on an in-place
//!   restore — see [`REDACTED`] and [`is_secret_column`].
//!
//! # Why the schema is read at runtime
//!
//! Columns are discovered with `PRAGMA table_info` rather than hardcoded.
//! Migrations add and drop columns over time (`one_tenants` gained then dropped
//! its SSO binding columns, for instance), and a hardcoded list would silently
//! stop round-tripping the columns it had gone stale on.

use serde::{Deserialize, Serialize};
use sqlx::Row;

use dream_core_db::{DbBackend, DbPool, DbValue};

use crate::error::OrgError;

/// Bundle format version. Bump on any breaking change to the envelope; import
/// refuses anything it does not recognize rather than half-applying it.
pub const BACKUP_VERSION: u32 = 1;

/// Placeholder written in place of every redacted value, so a restored row is
/// obviously incomplete rather than subtly wrong.
pub const REDACTED: &str = "__REDACTED__";

/// Tables included in a backup, in dependency order so a sequential restore
/// never inserts a child before its parent.
///
/// Spans several crates' tables by design: this is a backup of the deployment's
/// enterprise configuration, not of one crate. Reading sibling tables through
/// the shared pool is the same cross-crate pattern `one-devops::user_org_role`
/// already uses. Every table is optional at runtime — a deployment that never
/// ran another crate's migrations simply has nothing to export for it.
const BACKUP_TABLES: &[&str] = &[
    // one-org
    "one_tenants",
    "one_user_org",
    "one_active_tenant",
    "one_departments",
    "one_tenant_invites",
    // one-enterprise
    "one_enterprises",
    "one_enterprise_members",
    // Vendor grants and the installation identity never travel through config
    // backups. Reactivate the signed key on the destination deployment.
    // one-billing T8: the media ledger is unlike `one_usage_events` (excluded
    // above for being unbounded event telemetry) — it is the actual record of
    // what was generated, and losing it on a restore is losing the artifacts'
    // only durable trail (the files themselves are not part of this backup;
    // only their paths and metadata are).
    "one_media_assets",
    "one_media_ledger_settings",
    // one-sso (provider wiring; identities are per-user login state, not config)
    "one_sso_providers",
    // one-devops shared registries
    "one_skill_registry",
    "one_mcp_registry",
    "one_provider_registry",
    "one_rag_libraries",
    "one_rag_documents",
    "one_rag_config",
    "one_content_categories",
    "one_content_tags",
    "one_personal_agents",
    "one_employee_grants",
    "one_content_tag_links",
    "one_market_sources",
    "one_market_imports",
    "one_scenes",
    "one_scene_members",
    "one_resource_grants",
    "one_resource_grant_modes",
    "one_console_settings",
    "one_security_policy",
    "one_runtime_policy",
    "one_scan_policy",
    "one_dlp_rules",
    "one_api_assets",
    "one_config_sets",
    "one_config_entries",
    "one_im_pipelines",
    "one_smtp_config",
    "one_memory_config",
    "one_memory_collections",
    "one_memory_grants",
];

/// One table's rows, as JSON objects keyed by column name.
type TableRows = Vec<serde_json::Map<String, serde_json::Value>>;

/// A restorable snapshot of the deployment's enterprise configuration.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupBundle {
    pub version: u32,
    /// When the export ran (ms epoch), for the operator's own bookkeeping.
    pub exported_at: i64,
    /// The project group whose admin exported it. Recorded for provenance; the
    /// bundle itself is deployment-wide.
    pub exported_by_tenant: String,
    /// True when any value in the bundle was stripped — always true in practice,
    /// and surfaced so the restore UI can warn about re-entering credentials.
    pub contains_redactions: bool,
    /// Table name → rows.
    pub tables: std::collections::BTreeMap<String, TableRows>,
}

/// Columns holding credentials, keyed by table.
///
/// `one_sso_providers.config` is opaque JSON whose secret keys live in one-sso's
/// private `secret_keys()`. one-org is the same architectural layer and cannot
/// depend on it, so rather than duplicate a list that would drift, the whole
/// blob goes through [`redact_json_secrets`], which strips by key *pattern* and
/// therefore also catches secret fields added later.
fn is_secret_column(table: &str, column: &str) -> bool {
    match (table, column) {
        // A bcrypt hash is crackable offline once the file leaves the machine.
        ("one_tenants", "exit_password_hash") => true,
        ("one_mcp_registry", "secrets_json") => true,
        _ => {
            // Generic net for anything credential-shaped, so a new column does
            // not silently start leaking.
            let lower = column.to_ascii_lowercase();
            [
                "secret",
                "password",
                "token",
                "credential",
                "api_key",
                "apikey",
                "private_key",
            ]
            .iter()
            .any(|needle| lower.contains(needle))
        }
    }
}

/// Columns whose value is JSON that may itself contain secrets.
fn is_json_config_column(table: &str, column: &str) -> bool {
    matches!(
        (table, column),
        ("one_sso_providers", "config")
            | ("one_api_assets", "auth_config")
            | ("one_personal_agents", "model")
            | ("one_personal_agents", "automation_config")
    ) || column.ends_with("_json")
}

/// Strip credential-shaped keys from a JSON config, keeping everything else so
/// a restore still recovers endpoints, app ids and redirect URIs.
fn redact_json_secrets(raw: &str) -> serde_json::Value {
    let Ok(mut value) = serde_json::from_str::<serde_json::Value>(raw) else {
        // Unparseable config: drop it rather than risk exporting a secret we
        // could not inspect.
        return serde_json::Value::String(REDACTED.to_string());
    };
    fn redact(value: &mut serde_json::Value) {
        match value {
            serde_json::Value::Object(obj) => {
                for (key, child) in obj {
                    if is_secret_column("", key) || key.to_ascii_lowercase().contains("privatekey") {
                        if !child.is_null() {
                            *child = serde_json::Value::String(REDACTED.into());
                        }
                    } else {
                        redact(child);
                    }
                }
            }
            serde_json::Value::Array(items) => {
                for child in items {
                    redact(child);
                }
            }
            _ => {}
        }
    }
    redact(&mut value);
    value
}

/// Column names of `table`, or `None` when the table does not exist.
async fn table_columns(pool: &DbPool, table: &str) -> Result<Option<Vec<String>>, OrgError> {
    // Table names come from the private `BACKUP_TABLES` constant, never from a
    // request, so interpolating them is safe (PRAGMA takes no bind parameters).
    match pool.backend() {
        DbBackend::Sqlite => {
            let rows = sqlx::query(sqlx::AssertSqlSafe(format!("PRAGMA table_info({table})")))
                .fetch_all(pool.sqlite())
                .await?;
            if rows.is_empty() {
                return Ok(None);
            }
            let mut columns = Vec::with_capacity(rows.len());
            for row in rows {
                columns.push(row.try_get::<String, _>("name")?);
            }
            Ok(Some(columns))
        }
        DbBackend::MySql => {
            let present: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM information_schema.columns WHERE table_schema = DATABASE() AND table_name = ?",
            )
            .bind(table)
            .fetch_one(pool.mysql())
            .await?;
            if present == 0 {
                return Ok(None);
            }
            let columns: Vec<String> = sqlx::query_scalar(
                "SELECT column_name FROM information_schema.columns WHERE table_schema = DATABASE() AND table_name = ? ORDER BY ordinal_position",
            )
            .bind(table)
            .fetch_all(pool.mysql())
            .await?;
            Ok(Some(columns))
        }
    }
}

/// Export one table as JSON rows, redacting as it goes.
///
/// Rows are materialized by SQLite's own `json_object()` so INTEGER/TEXT/REAL/
/// NULL all keep their JSON types without per-column decoding guesswork. No
/// exported table holds a BLOB (chunk embeddings are excluded), which is the one
/// case `json_object` cannot represent.
async fn export_table(pool: &DbPool, table: &str) -> Result<Option<TableRows>, OrgError> {
    let Some(columns) = table_columns(pool, table).await? else {
        return Ok(None);
    };
    let pairs = columns
        .iter()
        .map(|c| format!("'{c}', \"{c}\""))
        .collect::<Vec<_>>()
        .join(", ");
    let sql = match pool.backend() {
        DbBackend::Sqlite => format!("SELECT json_object({pairs}) AS row_json FROM {table}"),
        // MySQL has no json_object() in the SQLite sense (JSON_OBJECT builds
        // JSON but returns a JSON value, not text with the same shape); export
        // the row as JSON via JSON_OBJECT too but cast to CHAR for a text read.
        DbBackend::MySql => {
            // `JSON_OBJECT` accepts native column values directly (no
            // `TO_JSON_STRING` wrapper — that's a BigQuery function, not
            // MySQL), same as the SQLite branch's `json_object` above.
            let pairs = columns
                .iter()
                .map(|c| format!("'{c}', `{c}`"))
                .collect::<Vec<_>>()
                .join(", ");
            format!("SELECT CAST(JSON_OBJECT({pairs}) AS CHAR) AS row_json FROM {table}")
        }
    };
    let raw_rows: Vec<String> = match pool.backend() {
        DbBackend::Sqlite => sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .fetch_all(pool.sqlite())
            .await?
            .into_iter()
            .map(|r| r.try_get("row_json"))
            .collect::<Result<_, _>>()?,
        DbBackend::MySql => sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .fetch_all(pool.mysql())
            .await?
            .into_iter()
            .map(|r| {
                r.try_get::<Option<String>, _>("row_json")
                    .map(|v| v.unwrap_or_default())
            })
            .collect::<Result<_, _>>()?,
    };

    let mut out: TableRows = Vec::with_capacity(raw_rows.len());
    for raw in raw_rows {
        let Ok(serde_json::Value::Object(mut obj)) = serde_json::from_str::<serde_json::Value>(&raw) else {
            continue;
        };
        for column in &columns {
            // A NULL secret column stays NULL: replacing it with the marker
            // would claim a credential existed where none did.
            if is_secret_column(table, column) && !obj.get(column).is_some_and(|v| v.is_null()) {
                obj.insert(column.clone(), serde_json::Value::String(REDACTED.to_string()));
            } else if is_json_config_column(table, column)
                && let Some(serde_json::Value::String(raw_config)) = obj.get(column)
            {
                let redacted = redact_json_secrets(raw_config);
                // Keep the wire type a string: the column stores JSON text, and
                // a restore writes it straight back.
                obj.insert(column.clone(), serde_json::Value::String(redacted.to_string()));
            }
        }
        if table == "one_config_entries"
            && obj
                .get("sensitive")
                .is_some_and(|v| v.as_i64() == Some(1) || v.as_bool() == Some(true))
        {
            obj.insert("value".into(), serde_json::Value::String(REDACTED.into()));
        }
        out.push(obj);
    }
    Ok(Some(out))
}

/// Build a full backup bundle.
pub async fn export_bundle(pool: &DbPool, tenant_id: &str, now_ms: i64) -> Result<BackupBundle, OrgError> {
    let mut tables = std::collections::BTreeMap::new();
    for table in BACKUP_TABLES {
        if let Some(rows) = export_table(pool, table).await? {
            tables.insert((*table).to_string(), rows);
        }
    }
    Ok(BackupBundle {
        version: BACKUP_VERSION,
        exported_at: now_ms,
        exported_by_tenant: tenant_id.to_string(),
        contains_redactions: true,
        tables,
    })
}

/// Outcome of a restore, per table, so the operator can see what landed.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportReport {
    pub tables_applied: usize,
    pub rows_applied: usize,
    /// Tables excluded by policy or absent from the deployment schema.
    pub tables_skipped: Vec<String>,
}

/// Restore a bundle.
///
/// Idempotent by construction: every row is inserted or updated in place,
/// so importing the same bundle twice
/// converges instead of duplicating or failing. Runs in one transaction — a
/// partially-restored org (members without their project group, say) would be
/// worse than no restore at all.
///
/// Redacted credentials never overwrite working credentials. JSON settings
/// containing redactions are retained as a whole for existing rows. New rows
/// need their credentials configured after import.
pub async fn import_bundle(pool: &DbPool, bundle: &BackupBundle) -> Result<ImportReport, OrgError> {
    if bundle.version != BACKUP_VERSION {
        return Err(OrgError::BadRequest(format!(
            "unsupported backup version {} (this build reads version {})",
            bundle.version, BACKUP_VERSION
        )));
    }

    let mut report = ImportReport {
        tables_applied: 0,
        rows_applied: 0,
        tables_skipped: Vec::new(),
    };

    // Resolve schemas before taking a transaction connection. A single-connection
    // pool otherwise deadlocks while PRAGMA/information_schema waits for that connection.
    let mut schemas = std::collections::BTreeMap::new();
    for table in BACKUP_TABLES {
        if bundle.tables.contains_key(*table) {
            schemas.insert(*table, table_columns(pool, table).await?);
        }
    }
    report.tables_skipped.extend(
        bundle
            .tables
            .keys()
            .filter(|name| !BACKUP_TABLES.contains(&name.as_str()))
            .cloned(),
    );
    let has_chunks = table_columns(pool, "one_rag_chunks").await?.is_some();
    let mut tx = pool.begin().await?;
    for table in BACKUP_TABLES {
        let Some(rows) = bundle.tables.get(*table) else {
            continue;
        };
        // Validate against the live schema, not the bundle's own key set: a
        // bundle from a newer build may carry columns this one has no place for.
        let Some(live_columns) = schemas.get(table).and_then(Option::as_ref) else {
            report.tables_skipped.push((*table).to_string());
            continue;
        };
        if rows.is_empty() {
            continue;
        }

        for (row_index, row) in rows.iter().enumerate() {
            let columns: Vec<&String> = live_columns.iter().filter(|c| row.contains_key(*c)).collect();
            if columns.is_empty() {
                continue;
            }
            let placeholders = vec!["?"; columns.len()].join(", ");
            // Redacted values cannot replace a working credential on the same
            // deployment. New rows get an empty credential instead of a fake key.
            let updates: Vec<_> = columns
                .iter()
                .filter(|c| {
                    !row.get(c.as_str())
                        .is_some_and(|v| v.as_str().is_some_and(|s| s.contains(REDACTED)))
                })
                .collect();
            // SQLite: INSERT OR REPLACE; MySQL: REPLACE INTO (same delete+insert
            // semantics on the PK/unique key). Values ride as DbValues.
            //
            // Identifier quoting diverges too: MySQL's default sql_mode (no
            // ANSI_QUOTES) treats a double-quoted token as a string literal,
            // not an identifier, so `"col"` in `REPLACE INTO t ("col") ...`
            // is a syntax error there — backticks are required.
            let statement = match tx.backend() {
                DbBackend::MySql => {
                    let column_list = columns.iter().map(|c| format!("`{c}`")).collect::<Vec<_>>().join(", ");
                    let updates = updates
                        .iter()
                        .map(|c| format!("`{c}` = VALUES(`{c}`)"))
                        .collect::<Vec<_>>()
                        .join(", ");
                    let updates = if updates.is_empty() {
                        format!("`{}` = `{}`", columns[0], columns[0])
                    } else {
                        updates
                    };
                    format!(
                        "INSERT INTO {table} ({column_list}) VALUES ({placeholders}) ON DUPLICATE KEY UPDATE {updates}"
                    )
                }
                _ => {
                    let column_list = columns
                        .iter()
                        .map(|c| format!("\"{c}\""))
                        .collect::<Vec<_>>()
                        .join(", ");
                    let updates = updates
                        .iter()
                        .map(|c| format!("\"{c}\" = excluded.\"{c}\""))
                        .collect::<Vec<_>>()
                        .join(", ");
                    let conflict = if updates.is_empty() {
                        "DO NOTHING".into()
                    } else {
                        format!("DO UPDATE SET {updates}")
                    };
                    format!("INSERT INTO {table} ({column_list}) VALUES ({placeholders}) ON CONFLICT {conflict}")
                }
            };
            let mut params: Vec<DbValue> = Vec::with_capacity(columns.len());
            for column in &columns {
                params.push(match row.get(*column) {
                    Some(serde_json::Value::Null) | None => DbValue::Null,
                    Some(serde_json::Value::Bool(b)) => DbValue::Int(i64::from(*b)),
                    Some(serde_json::Value::Number(n)) => {
                        if let Some(i) = n.as_i64() {
                            DbValue::Int(i)
                        } else {
                            DbValue::Real(n.as_f64().unwrap_or_default())
                        }
                    }
                    Some(serde_json::Value::String(val)) if val == REDACTED => {
                        DbValue::Text(if column.ends_with("_json") {
                            "{}".into()
                        } else {
                            String::new()
                        })
                    }
                    Some(serde_json::Value::String(val)) => DbValue::Text(val.clone()),
                    // Nested JSON is stored as text in these tables.
                    Some(other) => DbValue::Text(other.to_string()),
                });
            }
            if let Err(error) = tx.execute(&statement, &params).await {
                // Invalid input is actionable by the operator, unlike a database
                // outage. Do not echo database messages: they can contain values.
                if let sqlx::Error::Database(database) = &error
                    && (matches!(
                        database.kind(),
                        sqlx::error::ErrorKind::NotNullViolation
                            | sqlx::error::ErrorKind::UniqueViolation
                            | sqlx::error::ErrorKind::ForeignKeyViolation
                            | sqlx::error::ErrorKind::CheckViolation
                    ) || database.code().as_deref() == Some("1364"))
                {
                    return Err(OrgError::BadRequest(format!(
                        "invalid backup row: {table}, row {}; required fields or data constraints are not satisfied",
                        row_index + 1
                    )));
                }
                return Err(error.into());
            }
            if *table == "one_rag_documents"
                && has_chunks
                && let Some(id) = row.get("id").and_then(serde_json::Value::as_str)
            {
                tx.execute(
                    "DELETE FROM one_rag_chunks WHERE document_id = ?",
                    &[DbValue::Text(id.into())],
                )
                .await?;
                tx.execute(
                    "UPDATE one_rag_documents SET status = 'pending', chunk_count = 0 WHERE id = ?",
                    &[DbValue::Text(id.into())],
                )
                .await?;
            }
            report.rows_applied += 1;
        }
        report.tables_applied += 1;
    }
    tx.commit().await?;
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::OrgService;
    use dream_core_db::{IUserRepository, SqliteUserRepository};
    use std::sync::Arc;

    async fn pool() -> sqlx::SqlitePool {
        let pool = sqlx::SqlitePool::connect(":memory:").await.unwrap();
        sqlx::raw_sql(
            "CREATE TABLE one_tenants (id TEXT PRIMARY KEY, name TEXT NOT NULL, exit_password_hash TEXT, created_at INTEGER NOT NULL DEFAULT 0, updated_at INTEGER NOT NULL DEFAULT 0);
             CREATE TABLE one_user_org (user_id TEXT NOT NULL, tenant_id TEXT NOT NULL, role TEXT NOT NULL DEFAULT 'member', created_at INTEGER NOT NULL DEFAULT 0, updated_at INTEGER NOT NULL DEFAULT 0, PRIMARY KEY (user_id, tenant_id));
             CREATE TABLE one_sso_providers (provider TEXT PRIMARY KEY, enabled INTEGER NOT NULL DEFAULT 0, config TEXT NOT NULL DEFAULT '{}', updated_at INTEGER NOT NULL DEFAULT 0);",
        )
        .execute(&pool)
        .await
        .unwrap();
        pool
    }

    #[tokio::test]
    async fn configuration_restore_never_imports_vendor_grants_or_installation_identity() {
        let sqlite = pool().await;
        sqlx::raw_sql("CREATE TABLE one_enterprise_license (enterprise_id TEXT PRIMARY KEY, tier TEXT); CREATE TABLE one_license_activation (license_id TEXT PRIMARY KEY, license_key TEXT); CREATE TABLE one_license_installation (singleton_id INTEGER PRIMARY KEY, fingerprint TEXT); INSERT INTO one_enterprise_license VALUES ('ent', 'free'); INSERT INTO one_license_installation VALUES (1, 'original');").execute(&sqlite).await.unwrap();
        let db = DbPool::Sqlite(sqlite.clone());
        let mut bundle = export_bundle(&db, "t1", 0).await.unwrap();
        assert!(!bundle.tables.contains_key("one_enterprise_license"));
        assert!(!bundle.tables.contains_key("one_license_activation"));
        for (table, row) in [
            (
                "one_enterprise_license",
                serde_json::json!({"enterprise_id":"ent", "tier":"enterprise"}),
            ),
            (
                "one_license_activation",
                serde_json::json!({"license_id":"forged", "license_key":"unsigned"}),
            ),
            (
                "one_license_installation",
                serde_json::json!({"singleton_id":1, "fingerprint":"foreign"}),
            ),
        ] {
            bundle
                .tables
                .insert(table.into(), vec![row.as_object().unwrap().clone()]);
        }
        let report = import_bundle(&db, &bundle).await.unwrap();
        for table in [
            "one_enterprise_license",
            "one_license_activation",
            "one_license_installation",
        ] {
            assert!(report.tables_skipped.contains(&table.to_owned()));
        }
        let tier: String = sqlx::query_scalar("SELECT tier FROM one_enterprise_license")
            .fetch_one(&sqlite)
            .await
            .unwrap();
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM one_license_activation")
            .fetch_one(&sqlite)
            .await
            .unwrap();
        let fingerprint: String = sqlx::query_scalar("SELECT fingerprint FROM one_license_installation")
            .fetch_one(&sqlite)
            .await
            .unwrap();
        assert_eq!(tier, "free");
        assert_eq!(count, 0);
        assert_eq!(fingerprint, "original");
    }

    async fn seed(pool: &sqlx::SqlitePool) {
        sqlx::raw_sql(
            "INSERT INTO one_tenants (id, name, exit_password_hash) VALUES ('t1', 'Group One', '$2b$12$realhash');
             INSERT INTO one_user_org (user_id, tenant_id, role) VALUES ('u1', 't1', 'org_admin');
             INSERT INTO one_user_org (user_id, tenant_id, role) VALUES ('u2', 't1', 'member');
             INSERT INTO one_sso_providers (provider, enabled, config) VALUES ('oidc', 1, '{\"issuer\":\"https://idp.example.com\",\"clientId\":\"abc\",\"clientSecret\":\"TOPSECRET\"}');",
        )
        .execute(pool)
        .await
        .unwrap();
    }

    /// Real MySQL, both ends: exports from one MySQL-backed tenant and
    /// restores into a second, separate MySQL database — the two real bugs
    /// review found (`export_table`'s MySQL branch calling the nonexistent
    /// `TO_JSON_STRING` BigQuery function, and `import_bundle` quoting
    /// column names with `"double quotes"`, which MySQL's default sql_mode
    /// treats as a string literal rather than an identifier) would each make
    /// this fail immediately. Requires `DREAM_TEST_MYSQL_URL`; skipped when
    /// unset.
    #[tokio::test]
    async fn export_and_import_round_trip_on_mysql() {
        let Some(source_db) = dream_core_db::testing::mysql_test_pool().await else {
            eprintln!("skipping: DREAM_TEST_MYSQL_URL not set");
            return;
        };
        let Some(dest_db) = dream_core_db::testing::mysql_test_pool().await else {
            eprintln!("skipping: DREAM_TEST_MYSQL_URL not set");
            return;
        };
        crate::migrate::run_one_migrations(&source_db.pool).await.unwrap();
        crate::migrate::run_one_migrations(&dest_db.pool).await.unwrap();

        let sqlite_db = dream_core_db::init_database_memory().await.unwrap();
        let user_repo: Arc<dyn IUserRepository> = Arc::new(SqliteUserRepository::new(sqlite_db.pool().clone()));
        let source_service = Arc::new(OrgService::new(
            source_db.pool.clone(),
            user_repo.clone(),
            std::sync::Arc::new(dream_core_db::SqliteConversationRepository::new(
                sqlite_db.pool().clone(),
            )),
            std::env::temp_dir().join(format!("one-org-backup-src-{}", uuid::Uuid::now_v7())),
            [7u8; 32],
        ));
        let (tenant_id, _) = source_service
            .create_tenant("system_default_user", "Acme Backup Co")
            .await
            .unwrap();

        let bundle = export_bundle(&source_db.pool, &tenant_id, 1000).await.unwrap();
        assert!(
            bundle.tables["one_tenants"].len() == 1,
            "the export's JSON_OBJECT read must actually return the row"
        );

        let report = import_bundle(&dest_db.pool, &bundle).await.unwrap();
        assert!(report.rows_applied > 0);

        let restored_name: String = sqlx::query_scalar("SELECT name FROM one_tenants WHERE id = ?")
            .bind(&tenant_id)
            .fetch_one(dest_db.pool.mysql())
            .await
            .unwrap();
        assert_eq!(restored_name, "Acme Backup Co");

        // Idempotent: importing the same bundle again must not error or duplicate.
        import_bundle(&dest_db.pool, &bundle).await.unwrap();
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM one_tenants WHERE id = ?")
            .bind(&tenant_id)
            .fetch_one(dest_db.pool.mysql())
            .await
            .unwrap();
        assert_eq!(count, 1);

        sqlite_db.close().await;
        source_db.cleanup().await.unwrap();
        dest_db.cleanup().await.unwrap();
    }

    #[tokio::test]
    async fn export_captures_rows_and_skips_absent_tables() {
        let pool = pool().await;
        seed(&pool).await;
        let bundle = export_bundle(&DbPool::Sqlite(pool.clone()), "t1", 1000).await.unwrap();

        assert_eq!(bundle.version, BACKUP_VERSION);
        assert_eq!(bundle.exported_at, 1000);
        assert_eq!(bundle.tables["one_user_org"].len(), 2);
        // Tables this deployment has no schema for are simply absent, not empty.
        assert!(!bundle.tables.contains_key("one_departments"));
    }

    /// The security-critical assertion: nothing credential-shaped may leave the
    /// deployment inside a downloadable file.
    #[tokio::test]
    async fn export_redacts_every_secret() {
        let pool = pool().await;
        seed(&pool).await;
        let bundle = export_bundle(&DbPool::Sqlite(pool.clone()), "t1", 0).await.unwrap();
        let serialized = serde_json::to_string(&bundle).unwrap();

        assert!(!serialized.contains("$2b$12$realhash"), "exit password hash leaked");
        assert!(!serialized.contains("TOPSECRET"), "OIDC client secret leaked");

        // Non-secret config survives so a restore is still useful.
        let sso = &bundle.tables["one_sso_providers"][0];
        let config = sso["config"].as_str().unwrap();
        assert!(config.contains("idp.example.com"), "issuer should survive redaction");
        assert!(config.contains("abc"), "clientId should survive redaction");
        assert!(config.contains(REDACTED));
    }

    #[tokio::test]
    async fn api_asset_credentials_are_redacted_and_retained_on_in_place_restore() {
        let pool = pool().await;
        seed(&pool).await;
        sqlx::query("CREATE TABLE one_api_assets (id TEXT PRIMARY KEY, auth_config TEXT)")
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO one_api_assets VALUES ('asset', ?)")
            .bind(r#"{"token":"API_ASSET_SECRET"}"#)
            .execute(&pool)
            .await
            .unwrap();
        let db = DbPool::Sqlite(pool.clone());
        let bundle = export_bundle(&db, "t1", 0).await.unwrap();
        assert!(!serde_json::to_string(&bundle).unwrap().contains("API_ASSET_SECRET"));
        assert!(
            bundle.tables["one_api_assets"][0]["auth_config"]
                .as_str()
                .unwrap()
                .contains(REDACTED)
        );
        import_bundle(&db, &bundle).await.unwrap();
        let config: String = sqlx::query_scalar("SELECT auth_config FROM one_api_assets WHERE id = 'asset'")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert!(config.contains("API_ASSET_SECRET"));
    }

    #[tokio::test]
    async fn import_restores_into_an_empty_deployment() {
        let source = pool().await;
        seed(&source).await;
        let bundle = export_bundle(&DbPool::Sqlite(source.clone()), "t1", 0).await.unwrap();

        let target = pool().await;
        let report = import_bundle(&DbPool::Sqlite(target.clone()), &bundle).await.unwrap();
        assert!(report.rows_applied >= 4);

        let members: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM one_user_org")
            .fetch_one(&target)
            .await
            .unwrap();
        assert_eq!(members, 2);
        let name: String = sqlx::query_scalar("SELECT name FROM one_tenants WHERE id = 't1'")
            .fetch_one(&target)
            .await
            .unwrap();
        assert_eq!(name, "Group One");
    }

    /// Restoring twice must converge — an operator retrying a failed download
    /// must not end up with doubled memberships.
    #[tokio::test]
    async fn import_is_idempotent() {
        let source = pool().await;
        seed(&source).await;
        let bundle = export_bundle(&DbPool::Sqlite(source.clone()), "t1", 0).await.unwrap();

        let target = pool().await;
        import_bundle(&DbPool::Sqlite(target.clone()), &bundle).await.unwrap();
        import_bundle(&DbPool::Sqlite(target.clone()), &bundle).await.unwrap();

        let members: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM one_user_org")
            .fetch_one(&target)
            .await
            .unwrap();
        assert_eq!(members, 2, "re-import must not duplicate rows");
    }

    #[tokio::test]
    async fn restore_preserves_unbacked_children_and_existing_credentials() {
        let pool = pool().await;
        seed(&pool).await;
        sqlx::raw_sql("CREATE TABLE child (id TEXT PRIMARY KEY, tenant_id TEXT REFERENCES one_tenants(id) ON DELETE CASCADE); INSERT INTO child VALUES ('child1', 't1');")
            .execute(&pool).await.unwrap();
        let mut bundle = export_bundle(&DbPool::Sqlite(pool.clone()), "t1", 0).await.unwrap();
        bundle.tables.get_mut("one_tenants").unwrap()[0].insert("name".into(), serde_json::json!("Restored company"));
        import_bundle(&DbPool::Sqlite(pool.clone()), &bundle).await.unwrap();
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM child")
                .fetch_one(&pool)
                .await
                .unwrap(),
            1
        );
        assert_eq!(
            sqlx::query_scalar::<_, String>("SELECT name FROM one_tenants WHERE id='t1'")
                .fetch_one(&pool)
                .await
                .unwrap(),
            "Restored company"
        );
        assert_eq!(
            sqlx::query_scalar::<_, String>("SELECT exit_password_hash FROM one_tenants WHERE id='t1'")
                .fetch_one(&pool)
                .await
                .unwrap(),
            "$2b$12$realhash"
        );
        assert!(
            sqlx::query_scalar::<_, String>("SELECT config FROM one_sso_providers WHERE provider='oidc'")
                .fetch_one(&pool)
                .await
                .unwrap()
                .contains("TOPSECRET")
        );
    }

    #[tokio::test]
    async fn restore_works_with_one_connection_and_reports_unknown_tables() {
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect(":memory:")
            .await
            .unwrap();
        sqlx::query("CREATE TABLE one_tenants(id TEXT PRIMARY KEY, name TEXT)")
            .execute(&pool)
            .await
            .unwrap();
        let bundle: BackupBundle = serde_json::from_value(serde_json::json!({"version":1,"exportedAt":0,"exportedByTenant":"t1","containsRedactions":false,"tables":{"one_tenants":[{"id":"t1","name":"Company"}],"unsupported_table":[]}})).unwrap();
        let report = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            import_bundle(&DbPool::Sqlite(pool.clone()), &bundle),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(report.rows_applied, 1);
        assert_eq!(report.tables_skipped, vec!["unsupported_table"]);
    }

    #[test]
    fn nested_json_credentials_are_redacted() {
        let redacted =
            redact_json_secrets(r#"{"servers":[{"auth":{"apiKey":"NESTED_SECRET"},"url":"https://example.org"}]}"#)
                .to_string();
        assert!(!redacted.contains("NESTED_SECRET"));
        assert!(redacted.contains("https://example.org"));
        assert!(redacted.contains(REDACTED));
    }

    #[tokio::test]
    async fn import_rejects_an_unknown_version() {
        let target = pool().await;
        let bundle = BackupBundle {
            version: BACKUP_VERSION + 1,
            exported_at: 0,
            exported_by_tenant: "t1".into(),
            contains_redactions: true,
            tables: Default::default(),
        };
        let err = import_bundle(&DbPool::Sqlite(target.clone()), &bundle)
            .await
            .unwrap_err();
        assert!(
            matches!(err, OrgError::BadRequest(ref m) if m.contains("unsupported backup version")),
            "expected a version refusal, got {err:?}"
        );
    }

    #[tokio::test]
    async fn invalid_restore_row_reports_position_without_values_and_rolls_back() {
        let target = pool().await;
        seed(&target).await;
        let db = DbPool::Sqlite(target.clone());
        let mut bundle = export_bundle(&db, "t1", 0).await.unwrap();
        let rows = bundle.tables.get_mut("one_tenants").unwrap();
        rows[0].insert("name".into(), serde_json::json!("Should roll back"));
        rows.push(
            serde_json::json!({"id":"PRIVATE_ROW_VALUE"})
                .as_object()
                .unwrap()
                .clone(),
        );

        let error = import_bundle(&db, &bundle).await.unwrap_err();
        assert!(matches!(&error, OrgError::BadRequest(message)
            if message.contains("one_tenants, row 2") && !message.contains("PRIVATE_ROW_VALUE")));
        let name: String = sqlx::query_scalar("SELECT name FROM one_tenants WHERE id = 't1'")
            .fetch_one(&target)
            .await
            .unwrap();
        assert_eq!(name, "Group One");
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM one_tenants")
            .fetch_one(&target)
            .await
            .unwrap();
        assert_eq!(count, 1);
    }

    /// A bundle from a newer build may carry columns this deployment lacks;
    /// those must be dropped rather than blowing up the whole restore.
    #[tokio::test]
    async fn import_ignores_columns_this_schema_does_not_have() {
        let source = pool().await;
        seed(&source).await;
        let mut bundle = export_bundle(&DbPool::Sqlite(source.clone()), "t1", 0).await.unwrap();
        for row in bundle.tables.get_mut("one_tenants").unwrap() {
            row.insert("some_future_column".into(), serde_json::Value::String("x".into()));
        }

        let target = pool().await;
        import_bundle(&DbPool::Sqlite(target.clone()), &bundle).await.unwrap();
        let name: String = sqlx::query_scalar("SELECT name FROM one_tenants WHERE id = 't1'")
            .fetch_one(&target)
            .await
            .unwrap();
        assert_eq!(name, "Group One");
    }

    /// The bundle is deployment-wide, not per-project-group — it deliberately
    /// carries every tenant's rows so a restore can rebuild the whole
    /// deployment.
    ///
    /// That is exactly why the route must be gated on `RequireSystemAdmin`
    /// rather than `RequireOrgAdmin`: an org_admin only administers their own
    /// group, so exposing this to them would hand group A's admin the full
    /// roster of group B. This test pins the scope so nobody "fixes" the guard
    /// back down without noticing what the payload actually contains.
    #[tokio::test]
    async fn bundle_spans_every_tenant_not_just_the_callers() {
        let pool = pool().await;
        sqlx::raw_sql(
            "INSERT INTO one_tenants (id, name) VALUES ('t1', 'Group One');
             INSERT INTO one_tenants (id, name) VALUES ('t2', 'Group Two');
             INSERT INTO one_user_org (user_id, tenant_id, role) VALUES ('a', 't1', 'org_admin');
             INSERT INTO one_user_org (user_id, tenant_id, role) VALUES ('b', 't2', 'member');",
        )
        .execute(&pool)
        .await
        .unwrap();

        // Exported *as* t1's admin — yet t2's rows are in the bundle.
        let bundle = export_bundle(&DbPool::Sqlite(pool.clone()), "t1", 0).await.unwrap();
        let tenant_ids: Vec<&str> = bundle.tables["one_tenants"]
            .iter()
            .filter_map(|row| row["id"].as_str())
            .collect();
        assert!(
            tenant_ids.contains(&"t1") && tenant_ids.contains(&"t2"),
            "backup is deployment-wide, so it must not be reachable by a mere org_admin"
        );
        assert_eq!(bundle.tables["one_user_org"].len(), 2);
    }
}
