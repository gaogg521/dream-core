use std::fs::OpenOptions;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::time::{Duration, Instant};

use fs2::FileExt;
use sqlx::migrate::Migrator;
use sqlx::pool::PoolOptions;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode};
use sqlx::{ConnectOptions, Sqlite, SqlitePool};
use tracing::{error, info, warn};

use crate::error::DbError;

/// Maximum number of connections in the pool.
const MAX_CONNECTIONS: u32 = 5;

/// SQLite busy timeout in milliseconds.
const BUSY_TIMEOUT_MS: u64 = 5000;
const STARTUP_FILE_RETRY_DELAYS: [Duration; 5] = [
    Duration::from_millis(50),
    Duration::from_millis(100),
    Duration::from_millis(200),
    Duration::from_millis(400),
    Duration::from_millis(800),
];

static DB_MIGRATOR: Migrator = sqlx::migrate!();
// Historical special-case for the MCP schema reconciliation fallback.
// Keep this pinned to migration version 7 even as newer migrations land.
const MCP_SCHEMA_RECONCILIATION_MIGRATION_VERSION: i64 = 7;
const RECOVERABLE_DATABASE_CORRUPTION_STAGE: &str = "database.recoverable_corruption";
/// Stage reported when the database was created by a NEWER app version than
/// this binary: `_sqlx_migrations` contains a version the embedded migrator
/// does not know (sqlx `MigrateError::VersionMissing`). This is a downgrade
/// scenario, not a broken migration — the fix is upgrading the app, so hosts
/// (Dream UI) surface a dedicated "upgrade required" dialog instead of the
/// generic migration-failure one (Sentry ELECTRON-31Z).
pub const DATABASE_NEWER_THAN_APP_STAGE: &str = "database.newer_than_app";

/// Highest migration version embedded in this binary, i.e. the newest schema
/// this build can open. `None` only if the migrations directory is empty.
pub fn latest_known_migration_version() -> Option<i64> {
    DB_MIGRATOR.iter().map(|m| m.version).max()
}

/// Wraps a SQLite connection pool with lifecycle management.
#[derive(Clone, Debug)]
pub struct Database {
    pool: SqlitePool,
    /// Single-connection pool used only by the post-startup integrity check.
    ///
    /// It exists so the check does not borrow from `pool` for the seconds it
    /// takes to read every page, and so its statement is exempt from sqlx's
    /// slow-statement warning. It must be a pool rather than a bare
    /// `SqliteConnection`: `close()` is the one gate that guarantees no SQLite
    /// handle on this file is still open, and on Windows a leftover handle
    /// makes the corruption-recovery rename fail with
    /// `ERROR_SHARING_VIOLATION`, naming no other program because the holder is
    /// this process.
    integrity_pool: Option<SqlitePool>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DatabaseInitOptions {
    pub recover_corrupted_database: bool,
}

#[derive(Debug)]
pub struct DatabaseInitError {
    stage: &'static str,
    source: DbError,
}

impl DatabaseInitError {
    pub fn new(stage: &'static str, source: DbError) -> Self {
        Self { stage, source }
    }

    pub fn stage(&self) -> &'static str {
        self.stage
    }

    pub fn into_source(self) -> DbError {
        self.source
    }

    fn source(&self) -> &DbError {
        &self.source
    }
}

impl std::fmt::Display for DatabaseInitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.stage, self.source)
    }
}

impl std::error::Error for DatabaseInitError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.source)
    }
}

impl Database {
    /// Returns a reference to the underlying connection pool.
    pub fn pool(&self) -> &SqlitePool {
        &self.pool
    }

    /// Closes all connections in the pool.
    ///
    /// Also closes the integrity-check pool, which may still be reading the
    /// file. Waiting for it is deliberate: the caller's next move may be to
    /// rename this file, and that needs every handle gone.
    pub async fn close(&self) {
        self.pool.close().await;
        if let Some(pool) = &self.integrity_pool {
            pool.close().await;
        }
    }
}

/// Initialize a file-backed SQLite database.
///
/// Creates the database file and parent directories if they don't exist,
/// configures pragmas (foreign_keys, busy_timeout, journal_mode=WAL),
/// runs migrations, and ensures the system default user exists.
///
/// If initialization fails on an existing file, only explicit corruption-like
/// failures attempt recovery by backing up the corrupted file and creating a
/// fresh database. Migration mismatches and lock contention fail fast.
pub async fn init_database(path: &Path) -> Result<Database, DbError> {
    init_database_with_options(path, DatabaseInitOptions::default())
        .await
        .map_err(DatabaseInitError::into_source)
}

pub async fn init_database_with_options(
    path: &Path,
    options: DatabaseInitOptions,
) -> Result<Database, DatabaseInitError> {
    init_database_staged_with_options(path, options).await
}

pub async fn init_database_staged(path: &Path) -> Result<Database, DatabaseInitError> {
    init_database_staged_with_options(path, DatabaseInitOptions::default()).await
}

pub async fn init_database_staged_with_options(
    path: &Path,
    options: DatabaseInitOptions,
) -> Result<Database, DatabaseInitError> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent).map_err(|e| {
            DatabaseInitError::new(
                "database.open",
                DbError::Init(format!("Failed to create database directory: {e}")),
            )
        })?;
    }

    match try_init_file_staged(path).await {
        Ok(db) => Ok(db),
        Err(e) if path.exists() && options.recover_corrupted_database && should_attempt_recovery(e.source()) => {
            warn!(
                code = "BOOTSTRAP_DATABASE_CORRUPTION_REBUILD_AUTHORIZED",
                stage = e.stage(),
                "Authorized corrupted database backup and rebuild"
            );
            recover_and_retry(path, e.into_source()).await
        }
        Err(e) if path.exists() && should_attempt_recovery(e.source()) => {
            warn!(
                code = "BOOTSTRAP_DATABASE_CORRUPTION_REQUIRES_USER_CONFIRMATION",
                stage = e.stage(),
                "Database corruption-like startup failure requires user confirmation before rebuild"
            );
            Err(DatabaseInitError::new(
                RECOVERABLE_DATABASE_CORRUPTION_STAGE,
                e.into_source(),
            ))
        }
        Err(e) => Err(e),
    }
}

/// Initialize an in-memory SQLite database (for testing).
///
/// Uses a single connection to ensure all queries share the same in-memory database.
/// Note: WAL journal mode is not available for in-memory databases.
pub async fn init_database_memory() -> Result<Database, DbError> {
    let opts = SqliteConnectOptions::from_str("sqlite::memory:")
        .map_err(|e| DbError::Init(format!("Invalid memory connection string: {e}")))?
        .foreign_keys(true)
        .busy_timeout(Duration::from_millis(BUSY_TIMEOUT_MS));

    let pool = PoolOptions::<Sqlite>::new()
        .max_connections(1)
        .connect_with(opts)
        .await
        .map_err(DbError::Query)?;

    // In-memory DBs are not shared across processes, so no advisory lock is
    // needed (and there is no on-disk path we could create one against).
    run_migrations(&pool).await?;
    ensure_system_user(&pool).await?;

    info!("In-memory database initialized");
    Ok(Database {
        pool,
        integrity_pool: None,
    })
}

/// Copy the legacy `dream.db` to the new target path if the target does not exist.
///
/// This enables safe upgrades: the old database remains untouched and the backend
/// operates exclusively on the copy. The copy is atomic (write to `.tmp`, then rename)
/// so a crash mid-copy leaves no half-written target file.
pub fn maybe_copy_legacy_database(target: &Path) -> Result<(), DbError> {
    if target.exists() {
        return Ok(());
    }

    let legacy = target.with_file_name("aionui.db");
    if !legacy.exists() {
        return Ok(());
    }

    let lock_path = migrate_lock_path(target);
    let _guard = match MigrateLockGuard::acquire(&lock_path) {
        Ok(guard) => Some(guard),
        Err(e) => {
            warn!(
                lock = %lock_path.display(),
                error = %e,
                "Could not acquire legacy database copy lock; continuing without it"
            );
            None
        }
    };
    if target.exists() {
        return Ok(());
    }

    let tmp = target.with_extension("db.tmp");
    retry_startup_file_op("copy legacy database", &legacy, || std::fs::copy(&legacy, &tmp))
        .map_err(|e| DbError::Init(format!("Failed to copy legacy database: {e}")))?;
    if target.exists() {
        let _ = std::fs::remove_file(&tmp);
        return Ok(());
    }
    match retry_startup_file_op("rename temp database", &tmp, || std::fs::rename(&tmp, target)) {
        Ok(()) => {}
        Err(e) if target.exists() => {
            warn!(
                target = %target.display(),
                tmp = %tmp.display(),
                error = %e,
                "Legacy database target appeared after rename failed; using existing target"
            );
            let _ = std::fs::remove_file(&tmp);
        }
        Err(e) => return Err(DbError::Init(format!("Failed to rename temp database: {e}"))),
    }

    let _ = std::fs::remove_file(target.with_extension("db-wal"));
    let _ = std::fs::remove_file(target.with_extension("db-shm"));

    info!("Copied legacy database {} -> {}", legacy.display(), target.display());
    Ok(())
}

async fn try_init_file_staged(path: &Path) -> Result<Database, DatabaseInitError> {
    // Serialize the whole file-backed startup path, not only the sqlx
    // migrator. Opening a fresh SQLite file also runs connection-level PRAGMAs
    // such as WAL setup, which can race before migrations start.
    let lock_path = migrate_lock_path(path);
    let _guard = match MigrateLockGuard::acquire(&lock_path) {
        Ok(guard) => Some(guard),
        Err(e) => {
            // Don't fail startup if flock isn't available (e.g. on some
            // network filesystems) - fall back to SQLite busy-timeout and
            // retry-on-conflict behavior below.
            warn!("Could not acquire database startup lock {}: {e}", lock_path.display());
            None
        }
    };

    let opts = SqliteConnectOptions::new()
        .filename(path)
        .create_if_missing(true)
        .foreign_keys(true)
        .busy_timeout(Duration::from_millis(BUSY_TIMEOUT_MS))
        .journal_mode(SqliteJournalMode::Wal);

    let pool = PoolOptions::<Sqlite>::new()
        .max_connections(MAX_CONNECTIONS)
        .connect_with(opts.clone())
        .await
        .map_err(|e| DatabaseInitError::new("database.open", DbError::Query(e)))?;

    // A failure here must not leave this pool's SQLite handles open. The
    // caller's very next move on a corruption-like error is to RENAME this
    // file for the backup, and on Windows renaming a file any handle still
    // holds fails with ERROR_SHARING_VIOLATION (os error 32) — the whole
    // rebuild dies with "另一个程序正在使用此文件" naming no other program,
    // because the holder is this process. Dropping a sqlx pool only *asks*
    // its per-connection worker threads to close, so the close is awaited.
    // POSIX renames an open file happily, which is why this only ever showed
    // up on Windows.
    if let Err(e) = run_migrations_staged(&pool).await {
        pool.close().await;
        return Err(e);
    }

    // Discard the bootstrap pool and reconnect on a FRESH pool before any
    // business query runs. Migrations DROP+rebuild tables (e.g. 030 rebuilt
    // `users` from 9 to 16 columns); connections opened before the DDL can
    // still serve stale schema through sqlx's per-connection statement cache
    // and SQLite's connection-level schema snapshot. On a real upgraded
    // database this made the first post-migration `SELECT * FROM users`
    // return the OLD column layout: row decoding panicked in the sqlx
    // worker, the startup secret resolution saw "no system user", silently
    // derived a brand-new encryption key, and every previously encrypted
    // credential (provider API keys, channel configs) failed to decrypt for
    // that session (ELECTRON-3T0). A fresh pool has no pre-DDL state.
    pool.close().await;
    let pool = PoolOptions::<Sqlite>::new()
        .max_connections(MAX_CONNECTIONS)
        .connect_with(opts.clone())
        .await
        .map_err(|e| DatabaseInitError::new("database.reopen", DbError::Query(e)))?;

    // Same reason as the migration failure above: seeding is still inside the
    // window where the caller may have to move this file aside.
    if let Err(e) = ensure_system_user(&pool).await {
        pool.close().await;
        return Err(DatabaseInitError::new("database.seed", e));
    }

    info!("Database initialized at {}", path.display());
    let integrity_pool = open_integrity_pool(opts, path).await;
    if let Some(pool) = integrity_pool.clone() {
        spawn_quick_check(pool, path);
    }
    Ok(Database { pool, integrity_pool })
}

/// Opens the single connection the integrity check runs on.
///
/// `create_if_missing(false)`: the database is already open by this point, so a
/// missing file means the path is wrong and the check must say so instead of
/// conjuring an empty file that passes.
async fn open_integrity_pool(opts: SqliteConnectOptions, path: &Path) -> Option<SqlitePool> {
    let opts = opts.create_if_missing(false).disable_statement_logging();
    match PoolOptions::<Sqlite>::new().max_connections(1).connect_with(opts).await {
        Ok(pool) => Some(pool),
        Err(e) => {
            warn!(path = %path.display(), "Database quick_check could not open the file: {e}");
            None
        }
    }
}

/// Check the file's page structure in the background and shout if it is damaged.
///
/// SQLite only notices a damaged page when a query happens to read it, so a file can
/// start up fine and then fail one list query with a bare 500 while everything else
/// works. Startup recovery cannot see that, so this runs once per start (off the
/// startup path: `quick_check` reads every page) and leaves a log line that names the
/// file, instead of the damage surfacing as an inexplicably empty history.
///
/// It runs on a connection of its own rather than on the shared pool. Reading every
/// page of a large database takes real time — 15 s on an 810 MB file in the field —
/// and the pool has only `MAX_CONNECTIONS`, so borrowing one of them for that long
/// took a fifth of the pool out of service during the exact moment the UI fires its
/// opening burst of list queries.
///
/// The statement is also exempt from sqlx's slow-statement warning (`WARN` for
/// anything over a second, by default). It is slow by design, and a line in the log
/// that reads like a fault every single start is worse than no line: it was one of
/// the warnings in a field report that had to be triaged before it could be dismissed.
/// The duration is reported here instead, as the fact it is.
fn spawn_quick_check(pool: SqlitePool, path: &Path) {
    let path = path.to_path_buf();
    tokio::spawn(async move {
        let verdict = run_quick_check(&pool).await;
        // Release the handle as soon as the check is done, so it is not held
        // for the life of the process. Harmless if `Database::close` got here
        // first — closing a closed pool is a no-op.
        pool.close().await;
        match verdict {
            IntegrityVerdict::Ok { elapsed } => info!(
                path = %path.display(),
                elapsed_ms = elapsed.as_millis() as u64,
                "Database quick_check passed"
            ),
            IntegrityVerdict::Damaged { verdict } => error!(
                code = "DATABASE_FILE_DAMAGED",
                path = %path.display(),
                verdict,
                "Database quick_check found damage; reads of the affected tables will fail"
            ),
            IntegrityVerdict::Unreadable => error!(
                code = "DATABASE_FILE_DAMAGED",
                path = %path.display(),
                "Database quick_check could not read the file: it is damaged"
            ),
            IntegrityVerdict::Incomplete(e) => {
                warn!(path = %path.display(), "Database quick_check did not complete: {e}")
            }
            IntegrityVerdict::Unopenable(e) => {
                warn!(path = %path.display(), "Database quick_check could not open the file: {e}")
            }
        }
    });
}

/// What the integrity check found. Separated from the logging above so it can
/// be exercised against real files, damaged ones included.
#[derive(Debug)]
enum IntegrityVerdict {
    /// The file's pages are intact.
    Ok { elapsed: Duration },
    /// SQLite named the damage.
    Damaged { verdict: String },
    /// SQLite could not read far enough to name it.
    Unreadable,
    /// The check did not finish for a reason other than damage (locked file,
    /// interrupted, out of memory).
    Incomplete(DbError),
    /// A connection could not be opened at all.
    Unopenable(String),
}

/// Reads every page of the database on the integrity pool's one connection.
async fn run_quick_check(pool: &SqlitePool) -> IntegrityVerdict {
    let mut conn = match pool.acquire().await {
        Ok(conn) => conn,
        Err(e) => return IntegrityVerdict::Unopenable(e.to_string()),
    };

    let started = Instant::now();
    let verdict = sqlx::query_scalar::<_, String>("PRAGMA quick_check(1)")
        .fetch_one(&mut *conn)
        .await;
    let elapsed = started.elapsed();
    drop(conn);

    match verdict {
        Ok(verdict) if verdict.eq_ignore_ascii_case("ok") => IntegrityVerdict::Ok { elapsed },
        Ok(verdict) => IntegrityVerdict::Damaged { verdict },
        Err(e) => {
            let e = DbError::Query(e);
            if e.is_corruption() {
                IntegrityVerdict::Unreadable
            } else {
                IntegrityVerdict::Incomplete(e)
            }
        }
    }
}

/// Path of the cross-process advisory lock file used to serialize concurrent
/// migrators on the same database.
///
/// We put it next to the DB file so it lives on the same filesystem (avoids
/// odd flock semantics across mount points) and gets cleaned up alongside the
/// DB if a user resets their data directory.
fn migrate_lock_path(db_path: &Path) -> PathBuf {
    let mut p = db_path.to_path_buf();
    let new_name = match p.file_name().and_then(|s| s.to_str()) {
        Some(name) => format!("{name}.migrate.lock"),
        None => "one.migrate.lock".to_string(),
    };
    p.set_file_name(new_name);
    p
}

fn retry_startup_file_op<T, F>(operation: &str, path: &Path, mut op: F) -> std::io::Result<T>
where
    F: FnMut() -> std::io::Result<T>,
{
    for (attempt, delay) in STARTUP_FILE_RETRY_DELAYS.iter().enumerate() {
        match op() {
            Ok(value) => return Ok(value),
            Err(e) if is_retryable_startup_file_error(&e) => {
                warn!(
                    operation,
                    path = %path.display(),
                    attempt = attempt + 1,
                    retry_after_ms = delay.as_millis(),
                    raw_os_error = ?e.raw_os_error(),
                    error = %e,
                    "Startup file operation failed; retrying"
                );
                std::thread::sleep(*delay);
            }
            Err(e) => return Err(e),
        }
    }
    op()
}

fn is_retryable_startup_file_error(error: &std::io::Error) -> bool {
    match error.kind() {
        std::io::ErrorKind::Interrupted
        | std::io::ErrorKind::PermissionDenied
        | std::io::ErrorKind::TimedOut
        | std::io::ErrorKind::WouldBlock => true,
        _ => matches!(error.raw_os_error(), Some(5 | 32 | 33)),
    }
}

async fn run_migrations(pool: &SqlitePool) -> Result<(), DbError> {
    run_migrations_staged(pool)
        .await
        .map_err(DatabaseInitError::into_source)
}

async fn run_migrations_staged(pool: &SqlitePool) -> Result<(), DatabaseInitError> {
    // File-backed callers hold a cross-process startup lock before opening the
    // SQLite pool. sqlx-sqlite's Migrate impl has no-op
    // lock()/unlock() and the migrator does list_applied → apply without an
    // outer transaction, so two processes opening the same DB simultaneously
    // (e.g. Electron auto-update spawning v2.1.1 while v2.0.x is still
    // shutting down, or `dreamcore doctor` racing the server) can both decide
    // to apply the same version and the slower one's INSERT into
    // `_sqlx_migrations` blows up with `UNIQUE constraint failed:
    // _sqlx_migrations.version`. The outer startup lock also covers
    // schema-repair and connection PRAGMAs before migration execution.
    ensure_schema_columns(pool)
        .await
        .map_err(|e| DatabaseInitError::new("database.schema_repair", e))?;
    // Migration 002 rebuilds tables via RENAME+DROP. Two pragmas are needed:
    // - foreign_keys=OFF: prevents DROP TABLE from triggering ON DELETE CASCADE
    // - legacy_alter_table=ON: prevents ALTER TABLE RENAME from rewriting FK
    //   references in other tables (SQLite 3.26+ rewrites them by default)
    // Both must be set outside a transaction (sqlx wraps each migration in one).
    let mut conn = pool
        .acquire()
        .await
        .map_err(|e| DatabaseInitError::new("database.migration", DbError::Query(e)))?;
    sqlx::query("PRAGMA foreign_keys = OFF; PRAGMA legacy_alter_table = ON")
        .execute(&mut *conn)
        .await
        .map_err(|e| DatabaseInitError::new("database.migration", DbError::Query(e)))?;

    // Idempotent pre-migration repair for migration 030 (`user_scope`): normalize
    // benign historical inconsistencies so 030's fail-hard CHECK(ok=1) assertions
    // do not abort startup (Sentry ELECTRON-31Z / ELECTRON-31X). No-op unless the
    // gate (max applied version == 29) holds. Runs on the migrator's own
    // connection, inside the caller's cross-process startup lock, with
    // foreign_keys already OFF.
    crate::migrate_repair::repair_user_scope_preconditions(&mut conn)
        .await
        .map_err(|e| DatabaseInitError::new("database.migration", e))?;

    let result = run_migrations_with_retry(&mut conn).await.map_err(|e| {
        if let Some(db_version) = e.missing_migration_version() {
            // Downgrade: the DB holds a migration this binary doesn't ship.
            // warn (not error) — the database is intact; the app is just older
            // than the data. Versions are needed at info+ to diagnose from
            // production logs which release the user must return to.
            warn!(
                db_migration_version = db_version,
                app_migration_version = latest_known_migration_version(),
                "Database was created by a newer app version; refusing to open (downgrade detected)"
            );
            DatabaseInitError::new(DATABASE_NEWER_THAN_APP_STAGE, e)
        } else {
            DatabaseInitError::new("database.migration", e)
        }
    });

    sqlx::query("PRAGMA foreign_keys = ON; PRAGMA legacy_alter_table = OFF")
        .execute(&mut *conn)
        .await
        .map_err(|e| DatabaseInitError::new("database.migration", DbError::Query(e)))?;
    result
}

/// Run sqlx migrations with one retry on `_sqlx_migrations` UNIQUE conflict.
///
/// The advisory file lock above already serialises well-behaved processes,
/// but a UNIQUE conflict can still leak through when:
/// - flock() failed (network FS, sandbox restrictions) and we proceeded.
/// - Two processes that both bypassed the lock raced.
///
/// In every UNIQUE-conflict scenario the failing migration's transaction was
/// rolled back, so re-running `sqlx::migrate!().run` is safe: the second
/// pass sees the row that the winner committed, checksum matches (same
/// shipped binary), and the migration is treated as already applied.
async fn run_migrations_with_retry(conn: &mut sqlx::SqliteConnection) -> Result<(), DbError> {
    match DB_MIGRATOR.run(&mut *conn).await {
        Ok(()) => Ok(()),
        Err(e) if is_migrations_table_unique_conflict(&e) => {
            warn!("Concurrent migrator detected (UNIQUE conflict on _sqlx_migrations); retrying");
            DB_MIGRATOR.run(&mut *conn).await.map_err(DbError::Migration)
        }
        Err(sqlx::migrate::MigrateError::VersionMismatch(version))
            if version == MCP_SCHEMA_RECONCILIATION_MIGRATION_VERSION =>
        {
            if align_reconciled_mcp_migration_checksum(&mut *conn).await? {
                warn!(
                    "Aligned checksum for reconciled MCP migration {}; retrying",
                    MCP_SCHEMA_RECONCILIATION_MIGRATION_VERSION
                );
                DB_MIGRATOR.run(&mut *conn).await.map_err(DbError::Migration)
            } else {
                Err(DbError::Migration(sqlx::migrate::MigrateError::VersionMismatch(
                    version,
                )))
            }
        }
        Err(sqlx::migrate::MigrateError::VersionMismatch(version)) => {
            let realigned = align_line_ending_only_checksums(&mut *conn).await?;
            if realigned.is_empty() {
                return Err(DbError::Migration(sqlx::migrate::MigrateError::VersionMismatch(
                    version,
                )));
            }
            warn!(
                versions = ?realigned,
                "Applied migrations differ from the shipped ones only by line endings; \
                 realigned their checksums and retrying"
            );
            DB_MIGRATOR.run(&mut *conn).await.map_err(DbError::Migration)
        }
        Err(e) => Err(DbError::Migration(e)),
    }
}

/// Strip `\r` so two renderings of the same migration text hash identically.
fn normalize_line_endings(bytes: &[u8]) -> Vec<u8> {
    bytes.iter().copied().filter(|byte| *byte != b'\r').collect()
}

/// Re-align stored checksums for already-applied migrations whose shipped text
/// now differs **only** by line endings.
///
/// sqlx checksums the raw bytes of each migration, so the same commit checked
/// out under `core.autocrlf=true` (the Windows default, and what a fresh clone
/// or a CI runner gets) hashes differently from one checked out with LF. A
/// build produced on a differently-configured machine therefore refuses to
/// start on every existing install with "migration N was previously applied but
/// has been modified", even though not a single statement changed.
///
/// This only rewrites a checksum when the migration's text is byte-identical
/// after removing `\r`. Any real edit still fails the version check, so the
/// guarantee that applied migrations are immutable is preserved.
async fn align_line_ending_only_checksums(conn: &mut sqlx::SqliteConnection) -> Result<Vec<i64>, DbError> {
    let applied: Vec<(i64, Vec<u8>)> = sqlx::query_as("SELECT version, checksum FROM _sqlx_migrations")
        .fetch_all(&mut *conn)
        .await
        .map_err(DbError::Query)?;

    let mut realigned = Vec::new();
    for (version, stored_checksum) in applied {
        let Some(migration) = DB_MIGRATOR.iter().find(|migration| migration.version == version) else {
            continue;
        };
        if *migration.checksum == stored_checksum[..] {
            continue;
        }
        // Only a line-ending difference may be papered over. The stored row
        // keeps the checksum, not the text, so compare by re-hashing the
        // shipped migration in both renderings.
        let shipped_lf = normalize_line_endings(migration.sql.as_str().as_bytes());
        let stored_matches_lf = {
            use sha2::{Digest, Sha384};
            let mut hasher = Sha384::new();
            hasher.update(&shipped_lf);
            hasher.finalize().to_vec() == stored_checksum
        };
        let stored_matches_crlf = {
            use sha2::{Digest, Sha384};
            let mut crlf = Vec::with_capacity(shipped_lf.len() * 2);
            for byte in &shipped_lf {
                if *byte == b'\n' {
                    crlf.push(b'\r');
                }
                crlf.push(*byte);
            }
            let mut hasher = Sha384::new();
            hasher.update(&crlf);
            hasher.finalize().to_vec() == stored_checksum
        };
        if !stored_matches_lf && !stored_matches_crlf {
            continue;
        }

        sqlx::query("UPDATE _sqlx_migrations SET checksum = ? WHERE version = ?")
            .bind(&*migration.checksum)
            .bind(version)
            .execute(&mut *conn)
            .await
            .map_err(DbError::Query)?;
        realigned.push(version);
    }
    Ok(realigned)
}

/// Detect the specific "another process inserted this version first" error.
///
/// sqlx wraps the SQLite error inside `MigrateError::Execute(sqlx::Error)`.
/// We match on the textual message rather than the SQLite extended error code
/// because sqlx loses the structured code by the time it bubbles up here.
fn is_migrations_table_unique_conflict(err: &sqlx::migrate::MigrateError) -> bool {
    let msg = err.to_string();
    msg.contains("UNIQUE constraint failed: _sqlx_migrations.version")
}

/// RAII guard that holds an exclusive file lock for the lifetime of the
/// migration run. Drop unlocks and best-effort closes the file handle.
struct MigrateLockGuard {
    file: std::fs::File,
}

impl MigrateLockGuard {
    fn acquire(path: &Path) -> std::io::Result<Self> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(path)?;
        // Blocking lock — fs2 has no async variant. We're inside an async
        // context but startup blocks anyway and the critical section is
        // bounded (single-process migration run), so this is acceptable.
        FileExt::lock_exclusive(&file)?;
        Ok(Self { file })
    }
}

impl Drop for MigrateLockGuard {
    fn drop(&mut self) {
        let _ = FileExt::unlock(&self.file);
    }
}

/// Ensure columns expected by Rust models exist in the database.
///
/// `CREATE TABLE IF NOT EXISTS` does not modify existing tables, so columns
/// added after a table was first created may be missing. This function
/// safely adds any missing columns via `ALTER TABLE ADD COLUMN`.
async fn ensure_schema_columns(pool: &SqlitePool) -> Result<(), DbError> {
    reconcile_mcp_server_schema(pool).await?;
    crate::legacy_handoff::ensure_legacy_handoff_schema(pool).await?;
    Ok(())
}

async fn reconcile_mcp_server_schema(pool: &SqlitePool) -> Result<(), DbError> {
    let table_exists: bool =
        sqlx::query_scalar("SELECT COUNT(*) > 0 FROM sqlite_master WHERE type='table' AND name='mcp_servers'")
            .fetch_one(pool)
            .await
            .map_err(DbError::Query)?;
    if !table_exists {
        return Ok(());
    }

    let has_status: bool =
        sqlx::query_scalar("SELECT COUNT(*) > 0 FROM pragma_table_info('mcp_servers') WHERE name = 'status'")
            .fetch_one(pool)
            .await
            .map_err(DbError::Query)?;
    let has_last_test_status: bool =
        sqlx::query_scalar("SELECT COUNT(*) > 0 FROM pragma_table_info('mcp_servers') WHERE name = 'last_test_status'")
            .fetch_one(pool)
            .await
            .map_err(DbError::Query)?;

    let has_deleted_at: bool =
        sqlx::query_scalar("SELECT COUNT(*) > 0 FROM pragma_table_info('mcp_servers') WHERE name = 'deleted_at'")
            .fetch_one(pool)
            .await
            .map_err(DbError::Query)?;

    let clean_pre_migration = has_status && !has_last_test_status && !has_deleted_at;
    if clean_pre_migration {
        return Ok(());
    }

    if has_status && !has_last_test_status {
        sqlx::query("ALTER TABLE mcp_servers RENAME COLUMN status TO last_test_status")
            .execute(pool)
            .await
            .map_err(DbError::Query)?;
        info!("Renamed mcp_servers.status to last_test_status");
    } else if !has_status && !has_last_test_status {
        sqlx::query("ALTER TABLE mcp_servers ADD COLUMN last_test_status TEXT NOT NULL DEFAULT 'disconnected'")
            .execute(pool)
            .await
            .map_err(DbError::Query)?;
        info!("Added missing column mcp_servers.last_test_status");
    }

    if !has_deleted_at {
        sqlx::query("ALTER TABLE mcp_servers ADD COLUMN deleted_at INTEGER")
            .execute(pool)
            .await
            .map_err(DbError::Query)?;
        info!("Added missing column mcp_servers.deleted_at");
    }

    sqlx::query("CREATE INDEX IF NOT EXISTS idx_mcp_servers_deleted_at ON mcp_servers(deleted_at)")
        .execute(pool)
        .await
        .map_err(DbError::Query)?;

    record_reconciled_mcp_migration(pool).await?;

    Ok(())
}

async fn record_reconciled_mcp_migration(pool: &SqlitePool) -> Result<(), DbError> {
    let Some(migration) = DB_MIGRATOR
        .iter()
        .find(|migration| migration.version == MCP_SCHEMA_RECONCILIATION_MIGRATION_VERSION)
    else {
        return Ok(());
    };

    sqlx::query(
        r#"
CREATE TABLE IF NOT EXISTS _sqlx_migrations (
    version BIGINT PRIMARY KEY,
    description TEXT NOT NULL,
    installed_on TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP,
    success BOOLEAN NOT NULL,
    checksum BLOB NOT NULL,
    execution_time BIGINT NOT NULL
)
        "#,
    )
    .execute(pool)
    .await
    .map_err(DbError::Query)?;

    let already_applied: bool =
        sqlx::query_scalar("SELECT COUNT(*) > 0 FROM _sqlx_migrations WHERE version = ? AND success = 1")
            .bind(MCP_SCHEMA_RECONCILIATION_MIGRATION_VERSION)
            .fetch_one(pool)
            .await
            .map_err(DbError::Query)?;
    if already_applied {
        return Ok(());
    }

    sqlx::query(
        r#"
INSERT INTO _sqlx_migrations (version, description, success, checksum, execution_time)
VALUES (?, ?, TRUE, ?, 0)
        "#,
    )
    .bind(migration.version)
    .bind(&*migration.description)
    .bind(&*migration.checksum)
    .execute(pool)
    .await
    .map_err(DbError::Query)?;
    info!("Recorded reconciled MCP schema migration {}", migration.version);
    Ok(())
}

async fn align_reconciled_mcp_migration_checksum(conn: &mut sqlx::SqliteConnection) -> Result<bool, DbError> {
    let has_status: bool =
        sqlx::query_scalar("SELECT COUNT(*) > 0 FROM pragma_table_info('mcp_servers') WHERE name = 'status'")
            .fetch_one(&mut *conn)
            .await
            .map_err(DbError::Query)?;
    let has_last_test_status: bool =
        sqlx::query_scalar("SELECT COUNT(*) > 0 FROM pragma_table_info('mcp_servers') WHERE name = 'last_test_status'")
            .fetch_one(&mut *conn)
            .await
            .map_err(DbError::Query)?;
    let has_deleted_at: bool =
        sqlx::query_scalar("SELECT COUNT(*) > 0 FROM pragma_table_info('mcp_servers') WHERE name = 'deleted_at'")
            .fetch_one(&mut *conn)
            .await
            .map_err(DbError::Query)?;

    if has_status || !has_last_test_status || !has_deleted_at {
        return Ok(false);
    }

    let Some(migration) = DB_MIGRATOR
        .iter()
        .find(|migration| migration.version == MCP_SCHEMA_RECONCILIATION_MIGRATION_VERSION)
    else {
        return Ok(false);
    };

    let updated = sqlx::query("UPDATE _sqlx_migrations SET checksum = ? WHERE version = ?")
        .bind(&*migration.checksum)
        .bind(MCP_SCHEMA_RECONCILIATION_MIGRATION_VERSION)
        .execute(&mut *conn)
        .await
        .map_err(DbError::Query)?;

    Ok(updated.rows_affected() > 0)
}

/// Ensure the system default user exists.
///
/// Uses INSERT OR IGNORE so it is safe to call on every startup.
/// The system user has an empty password hash, which signals "needs setup".
/// Username defaults to `admin` — matches the legacy web-host login flow so
/// users upgrading from pre-M6 builds keep the same login username.
async fn ensure_system_user(pool: &SqlitePool) -> Result<(), DbError> {
    let now = dream_core_common::now_ms();
    sqlx::query(
        "INSERT OR IGNORE INTO users (id, username, password_hash, created_at, updated_at) \
         VALUES (?, ?, ?, ?, ?)",
    )
    .bind("system_default_user")
    .bind("admin")
    .bind("")
    .bind(now)
    .bind(now)
    .execute(pool)
    .await
    .map_err(DbError::Query)?;
    Ok(())
}

/// `<db><suffix>` for SQLite's `-wal` / `-shm` sidecars.
///
/// `None` for a path with no file name, so a malformed path can never resolve
/// back to the database itself (this helper's callers delete what it returns).
fn sqlite_sidecar_path(db_path: &Path, suffix: &str) -> Option<PathBuf> {
    let name = db_path.file_name()?.to_str()?;
    Some(db_path.with_file_name(format!("{name}{suffix}")))
}

/// Move `<db>-wal` / `<db>-shm` to sit beside the database they belong to,
/// after that database has been renamed to `backup_path`.
///
/// Leaving them behind is wrong twice over:
///   * the backup is not restorable without them — a WAL carries every
///     committed transaction that was not checkpointed yet, which in practice
///     is the user's most recent data (megabytes, on a live install);
///   * SQLite is about to CREATE a fresh database at the old path, and a WAL
///     belonging to a *different* database sitting next to it is a corruption
///     hazard in its own right.
///
/// If a sidecar cannot be moved it is deleted: a stale WAL adopted by the
/// rebuilt database is worse than losing a sidecar of an already-corrupt one.
fn relocate_sqlite_sidecars(db_path: &Path, backup_path: &Path) {
    for suffix in ["-wal", "-shm"] {
        let (Some(from), Some(to)) = (
            sqlite_sidecar_path(db_path, suffix),
            sqlite_sidecar_path(backup_path, suffix),
        ) else {
            continue;
        };
        if !from.exists() {
            continue;
        }
        match retry_startup_file_op("database.backup.sidecar", &from, || std::fs::rename(&from, &to)) {
            Ok(()) => info!(
                from = %from.display(),
                to = %to.display(),
                "Moved SQLite sidecar alongside the corrupted-database backup"
            ),
            Err(e) => {
                warn!(
                    path = %from.display(),
                    error = %e,
                    "Could not move SQLite sidecar aside; deleting it so the rebuilt database cannot adopt it"
                );
                let _ = retry_startup_file_op("database.backup.sidecar.remove", &from, || std::fs::remove_file(&from));
            }
        }
    }
}

async fn recover_and_retry(path: &Path, original_error: DbError) -> Result<Database, DatabaseInitError> {
    let backup_path = PathBuf::from(format!("{}.backup.{}", path.display(), dream_core_common::now_ms()));
    warn!("Backing up corrupted database to: {}", backup_path.display());

    // Retry the rename with the same backoff every other startup file
    // operation uses. os error 32 (ERROR_SHARING_VIOLATION) is already in
    // `is_retryable_startup_file_error` for exactly this shape of problem: a
    // pool that just reported the corruption hands its SQLite handles to
    // background worker threads to close, so the file can still be held for a
    // moment after the error surfaced.
    retry_startup_file_op("database.backup.rename", path, || std::fs::rename(path, &backup_path)).map_err(|e| {
        DatabaseInitError::new(
            "database.recovery",
            DbError::Init(format!(
                "Recovery failed: could not backup corrupted database: {e}. \
                 Original error: {original_error}"
            )),
        )
    })?;
    relocate_sqlite_sidecars(path, &backup_path);

    match try_init_file_staged(path).await {
        Ok(db) => {
            warn!(
                code = "BOOTSTRAP_RECOVERED_DATABASE_CORRUPTION",
                stage = "database.recovery",
                backup_path = %backup_path.display(),
                "Database recovered after corruption-like startup failure"
            );
            Ok(db)
        }
        Err(retry_err) => Err(DatabaseInitError::new(
            "database.recovery",
            DbError::Init(format!(
                "Recovery failed after backup: {retry_err}. Original error: {original_error}"
            )),
        )),
    }
}

fn should_attempt_recovery(err: &DbError) -> bool {
    match err {
        DbError::Migration(sqlx::migrate::MigrateError::VersionMismatch(_)) => false,
        DbError::Migration(_) => is_corruption_like_error(err),
        // A decrypt/encrypt failure means the AES key doesn't match the data
        // (e.g. `data_secret` changed without re-encrypting), not a corrupted
        // database file — recovering by nuking and recreating the DB would
        // destroy data that a correct key could still read.
        DbError::NotFound(_) | DbError::Conflict(_) | DbError::Crypto(_) => false,
        DbError::Query(_) | DbError::Init(_) => is_corruption_like_error(err),
    }
}

fn is_corruption_like_error(err: &DbError) -> bool {
    err.is_corruption()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Connection options for a database file, as `init_database` builds them.
    fn file_opts(path: &Path) -> SqliteConnectOptions {
        SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(true)
            .foreign_keys(true)
            .busy_timeout(Duration::from_millis(BUSY_TIMEOUT_MS))
            .journal_mode(SqliteJournalMode::Wal)
    }

    #[tokio::test]
    async fn the_integrity_check_opens_a_real_database_on_its_own_connection() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("one-backend.db");
        let db = init_database(&path).await.expect("init");

        // Its own connection, not one borrowed from the pool: reading every
        // page of a large file took 15 s in the field, and the pool only has
        // MAX_CONNECTIONS to lend.
        let integrity = open_integrity_pool(file_opts(&path), &path)
            .await
            .expect("integrity pool");
        let verdict = run_quick_check(&integrity).await;
        integrity.close().await;
        assert!(
            matches!(verdict, IntegrityVerdict::Ok { .. }),
            "a freshly migrated database should pass: {verdict:?}"
        );

        // The pool is untouched and still serves queries.
        sqlx::query_scalar::<_, i64>("SELECT 1")
            .fetch_one(db.pool())
            .await
            .expect("pool still usable");
    }

    #[tokio::test]
    async fn damage_written_into_the_file_is_still_caught() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("one-backend.db");
        {
            let db = init_database(&path).await.expect("init");
            // Checkpoint and close so the damage below is what a reader sees.
            sqlx::query("PRAGMA wal_checkpoint(TRUNCATE)")
                .execute(db.pool())
                .await
                .expect("checkpoint");
            db.pool.close().await;
        }

        // Overwrite a page in the middle of the file, leaving page 1 (the
        // header) intact — exactly the shape that opens fine and then fails one
        // list query with a bare 500.
        let mut bytes = std::fs::read(&path).expect("read db");
        let page_size = u16::from_be_bytes([bytes[16], bytes[17]]) as usize;
        let page_size = if page_size <= 1 { 65536 } else { page_size };
        assert!(bytes.len() > page_size * 3, "need a few pages to damage one");
        let start = page_size * 2;
        bytes[start..start + page_size].fill(0x5a);
        std::fs::write(&path, &bytes).expect("write damaged db");

        let integrity = open_integrity_pool(file_opts(&path), &path)
            .await
            .expect("integrity pool");
        let verdict = run_quick_check(&integrity).await;
        integrity.close().await;
        assert!(
            matches!(verdict, IntegrityVerdict::Damaged { .. } | IntegrityVerdict::Unreadable),
            "a damaged page must still be reported: {verdict:?}"
        );
    }

    #[tokio::test]
    async fn a_missing_file_is_reported_rather_than_created() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("not-there.db");

        assert!(
            open_integrity_pool(file_opts(&path), &path).await.is_none(),
            "the check must not conjure an empty file that passes"
        );
        assert!(!path.exists(), "nothing should have been created");
    }

    /// Hash exactly the way sqlx does, so the fixtures below stand in for a row
    /// that a differently-configured checkout really would have written.
    fn sqlx_checksum(bytes: &[u8]) -> Vec<u8> {
        use sha2::{Digest, Sha384};
        let mut hasher = Sha384::new();
        hasher.update(bytes);
        hasher.finalize().to_vec()
    }

    fn to_crlf(bytes: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(bytes.len() * 2);
        for byte in bytes {
            if *byte == b'\n' {
                out.push(b'\r');
            }
            out.push(*byte);
        }
        out
    }

    #[tokio::test]
    async fn realigns_checksums_that_differ_only_by_line_endings() {
        let db = init_database_memory().await.expect("in-memory db");
        let mut conn = db.pool().acquire().await.expect("conn");

        // Rewrite every applied checksum to the *other* line-ending rendering,
        // reproducing a DB written by a build from a differently-configured
        // checkout.
        let mut rewritten = 0usize;
        for migration in DB_MIGRATOR.iter() {
            let lf = normalize_line_endings(migration.sql.as_str().as_bytes());
            let other = if *migration.checksum == sqlx_checksum(&lf)[..] {
                sqlx_checksum(&to_crlf(&lf))
            } else {
                sqlx_checksum(&lf)
            };
            let updated = sqlx::query("UPDATE _sqlx_migrations SET checksum = ? WHERE version = ?")
                .bind(other)
                .bind(migration.version)
                .execute(&mut *conn)
                .await
                .expect("seed stale checksum");
            rewritten += updated.rows_affected() as usize;
        }
        assert!(rewritten > 0, "expected applied migrations to seed");

        let realigned = align_line_ending_only_checksums(&mut conn).await.expect("realign");
        assert_eq!(realigned.len(), rewritten, "every stale checksum should realign");

        // A second migrate run must now succeed rather than VersionMismatch.
        run_migrations_with_retry(&mut conn).await.expect("migrations rerun");
    }

    #[tokio::test]
    async fn leaves_a_genuinely_modified_migration_alone() {
        let db = init_database_memory().await.expect("in-memory db");
        let mut conn = db.pool().acquire().await.expect("conn");

        let victim = DB_MIGRATOR.iter().next().expect("at least one migration").version;
        sqlx::query("UPDATE _sqlx_migrations SET checksum = ? WHERE version = ?")
            .bind(sqlx_checksum(b"-- a real edit, not a line-ending difference\n"))
            .bind(victim)
            .execute(&mut *conn)
            .await
            .expect("seed edited checksum");

        let realigned = align_line_ending_only_checksums(&mut conn).await.expect("realign");
        assert!(
            !realigned.contains(&victim),
            "a semantically changed migration must never be silently realigned"
        );
    }

    #[test]
    fn recovery_skips_migration_version_mismatch() {
        let err = DbError::Migration(sqlx::migrate::MigrateError::VersionMismatch(6));

        assert!(
            !should_attempt_recovery(&err),
            "migration checksum mismatch must not trigger recovery"
        );
    }

    #[test]
    fn recovery_skips_lock_contention_errors() {
        let err = DbError::Init("database is locked".into());

        assert!(
            !should_attempt_recovery(&err),
            "lock contention must not trigger recovery"
        );
    }

    #[test]
    fn recovery_allows_corruption_like_errors() {
        let err = DbError::Init("database disk image is malformed".into());

        assert!(
            should_attempt_recovery(&err),
            "corruption-like failures should trigger recovery"
        );
    }

    #[test]
    fn recovery_allows_corruption_like_migration_errors_when_authorized() {
        let err = DbError::Migration(sqlx::migrate::MigrateError::ExecuteMigration(
            sqlx::Error::Protocol("database disk image is malformed".into()),
            13,
        ));

        assert!(should_attempt_recovery(&err));
    }

    #[test]
    fn recovery_skips_non_corruption_migration_errors() {
        let err = DbError::Migration(sqlx::migrate::MigrateError::ExecuteMigration(
            sqlx::Error::Protocol("UNIQUE constraint failed: tasks.id".into()),
            13,
        ));

        assert!(!should_attempt_recovery(&err));
    }

    #[tokio::test]
    async fn migration_preserves_fk_references() {
        let db = init_database_memory().await.unwrap();
        let pool = db.pool();

        let fk_table: String = sqlx::query_scalar(
            "SELECT \"table\" FROM pragma_foreign_key_list('messages') WHERE \"from\"='conversation_id'",
        )
        .fetch_one(pool)
        .await
        .unwrap();

        assert_eq!(fk_table, "conversations");
    }

    #[test]
    fn migrations_table_unique_conflict_detected_from_message() {
        // Build the same Execute(sqlx::Error) shape that surfaces when two
        // processes race on `INSERT INTO _sqlx_migrations`. The detector has
        // to match on the textual message because the SQLite extended code
        // is not preserved on the path through MigrateError.
        let inner = sqlx::Error::Protocol("UNIQUE constraint failed: _sqlx_migrations.version".to_string());
        let err = sqlx::migrate::MigrateError::Execute(inner);
        assert!(is_migrations_table_unique_conflict(&err));
    }

    #[test]
    fn migrations_table_unique_conflict_ignores_other_errors() {
        let other = sqlx::migrate::MigrateError::VersionMismatch(3);
        assert!(!is_migrations_table_unique_conflict(&other));

        let unrelated = sqlx::migrate::MigrateError::Execute(sqlx::Error::Protocol(
            "UNIQUE constraint failed: users.username".to_string(),
        ));
        assert!(!is_migrations_table_unique_conflict(&unrelated));
    }

    #[test]
    fn migrate_lock_path_sits_next_to_db() {
        let db = Path::new("/var/lib/one/one-backend.db");
        let lock = migrate_lock_path(db);
        assert_eq!(lock.parent(), db.parent());
        assert_eq!(lock.file_name().unwrap(), "one-backend.db.migrate.lock");
    }

    #[test]
    fn startup_file_retry_handles_windows_transient_lock_errors() {
        for code in [5, 32, 33] {
            let err = std::io::Error::from_raw_os_error(code);
            assert!(
                is_retryable_startup_file_error(&err),
                "Windows startup file error {code} should be retryable"
            );
        }
    }

    #[test]
    fn startup_file_retry_rejects_non_transient_errors() {
        let err = std::io::Error::new(std::io::ErrorKind::NotFound, "missing file");
        assert!(!is_retryable_startup_file_error(&err));
    }

    // --- Corrupted-database recovery, exercised against a real file ---
    //
    // The tests above only classify errors; nothing covered what recovery
    // actually DOES to the files. That gap shipped a rebuild that could never
    // succeed on Windows: the pool that discovered the corruption still held
    // the database open, and renaming an open file there fails with
    // ERROR_SHARING_VIOLATION. On Linux (where CI runs) the same rename
    // succeeds, so no test could have caught it without touching the disk.

    /// Build a real database, close it, then damage it the way a crash does:
    /// intact page 1 header, garbage further in — so opening succeeds and the
    /// corruption only surfaces once a query runs.
    async fn corrupt_database_after_open(path: &Path) {
        use std::io::{Seek, SeekFrom, Write};

        let db = init_database_staged(path)
            .await
            .expect("build a healthy database first");
        db.close().await;

        let mut file = OpenOptions::new().write(true).open(path).expect("open db for damage");
        file.seek(SeekFrom::Start(4096)).expect("seek past the header page");
        file.write_all(&[0xA5u8; 96 * 1024]).expect("overwrite pages");
        file.flush().expect("flush damage");
    }

    #[tokio::test]
    async fn recovery_rebuilds_after_corruption_surfaces_on_an_open_pool() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("one-backend.db");
        corrupt_database_after_open(&path).await;

        let db = init_database_staged_with_options(
            &path,
            DatabaseInitOptions {
                recover_corrupted_database: true,
            },
        )
        .await
        .expect("recovery must rebuild the database, not fail on a file this process itself holds");
        db.close().await;

        let names: Vec<String> = std::fs::read_dir(dir.path())
            .expect("read dir")
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        assert!(
            names.iter().any(|name| name.starts_with("one-backend.db.backup.")),
            "the corrupt database must be kept as a backup, got {names:?}"
        );
    }

    /// Sidecar relocation is unit-tested rather than driven end-to-end: the
    /// only way a `-wal` survives to recovery time is an unclean exit (the
    /// live incident left a 4.1 MB one behind a killed process), and a clean
    /// `close()` checkpoints and deletes it. A hand-written stand-in does not
    /// work either — SQLite validates the WAL header when it opens the
    /// database and discards an invalid one before recovery is reached.
    #[test]
    fn sidecars_travel_with_the_database_they_belong_to() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db_path = dir.path().join("one-backend.db");
        let backup_path = dir.path().join("one-backend.db.backup.1788000000000");

        std::fs::write(&backup_path, b"the corrupt database, already moved").expect("backup");
        let wal = sqlite_sidecar_path(&db_path, "-wal").expect("wal path");
        let shm = sqlite_sidecar_path(&db_path, "-shm").expect("shm path");
        std::fs::write(&wal, b"COMMITTED-BUT-UNCHECKPOINTED").expect("wal");
        std::fs::write(&shm, b"shm").expect("shm");

        relocate_sqlite_sidecars(&db_path, &backup_path);

        // The backup is only restorable with its WAL: that file holds every
        // transaction committed since the last checkpoint.
        assert_eq!(
            std::fs::read(dir.path().join("one-backend.db.backup.1788000000000-wal")).expect("moved wal"),
            b"COMMITTED-BUT-UNCHECKPOINTED"
        );
        assert!(dir.path().join("one-backend.db.backup.1788000000000-shm").exists());
        // And nothing is left at the live path for the rebuilt database to adopt.
        assert!(
            !wal.exists(),
            "a WAL from another database must not sit beside the new one"
        );
        assert!(!shm.exists());
    }

    #[test]
    fn sidecar_path_never_resolves_back_to_the_database() {
        // The callers delete what this returns, so a path with no file name
        // must yield nothing rather than the directory itself.
        assert_eq!(sqlite_sidecar_path(Path::new(".."), "-wal"), None);
        assert_eq!(
            sqlite_sidecar_path(Path::new("/data/one-backend.db"), "-wal"),
            Some(PathBuf::from("/data/one-backend.db-wal"))
        );
    }
}
