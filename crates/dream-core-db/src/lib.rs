#![warn(clippy::disallowed_types)]

//! SQLite database layer: init, migrations, repository traits, and implementations.
mod agent_binding;
mod bridge_defaults;
mod database;
mod dialect;
mod encryption_migration;
mod error;
mod instance_lock;
mod legacy_handoff;
pub mod licensed_state;
mod migrate_repair;
mod migrate_runner;
pub mod models;
mod mysql;
mod pool;
mod postgres;
mod repository;
pub mod testing;

pub use agent_binding::{
    AgentBindingResolution, binding_resolution_for_agent, resolve_agent_binding, resolve_agent_binding_for_user,
    resolve_agent_binding_from_rows, runtime_backend_for_agent,
};
pub use bridge_defaults::{BridgeDefaults, ensure_default_bridge_configs};
pub use database::{
    DATABASE_NEWER_THAN_APP_STAGE, Database, DatabaseInitError, DatabaseInitOptions, init_database,
    init_database_memory, init_database_staged, init_database_staged_with_options, init_database_with_options,
    latest_known_migration_version, maybe_copy_legacy_database,
};
pub use dialect::{DbValue, day_bucket_expr};
pub use encryption_migration::{EncryptionMigrationReport, encrypt_legacy_plaintext};
pub use error::{
    DbError, MISSING_TABLE_MESSAGE_MARKERS, SQLITE_BUSY_MESSAGE_MARKERS, SQLITE_UNIQUE_VIOLATION_MARKER,
    message_indicates_busy, message_indicates_missing_table, message_indicates_unique_violation,
};
pub use instance_lock::{DataDirInstanceGuard, instance_lock_path};
pub use migrate_runner::{MigrationSet, run_ledgered_migrations};
pub use models::{
    AgentMetadataRow, AssistantDefinitionRow, AssistantOverlayRow, AssistantOverrideRow, AssistantPreferenceRow,
    AssistantRow, ClaudeBridgeConfig, CodexBridgeConfig, ConversationArtifactRow, ConversationAssistantSnapshotRow,
    CreateAssistantParams, ExternalUserProjection, FolderRow, MarketplacePersonaRow, ProjectExplorerRow, ProjectKind,
    ProjectRow, Role, SkillImportRecordRow, SkillRow, UpdateAgentAvailabilitySnapshotParams,
    UpdateAgentHandshakeParams, UpdateAssistantParams, UpsertAgentMetadataParams, UpsertAssistantDefinitionParams,
    UpsertAssistantOverlayParams, UpsertAssistantPreferenceParams, UpsertConversationAssistantSnapshotParams,
    UpsertMarketplacePersonaParams, UpsertOverrideParams, UserStatus, UserType,
};
pub use mysql::{MySqlDatabase, init_database_mysql};
pub use pool::{DbBackend, DbPool};
pub use postgres::{PgDatabase, init_database_postgres};
pub use repository::channel::UpdatePluginStatusParams;
pub use repository::conversation::{
    ConversationFilters, ConversationRowUpdate, MessagePageCursor, MessagePageDirection, MessagePageParams,
    MessagePageResult, MessageRowUpdate, MessageSearchRow, MessageSearchScope, StaleRuntimeMessageRow,
};
pub use repository::cron::{
    ClaimCronRunParams, CronRunClaimResult, FinishCronRunParams, RecoverableCronRun, UpdateCronJobParams,
};
pub use repository::mcp_server::{CreateMcpServerParams, UpdateMcpServerParams};
pub use repository::oauth_token::UpsertOAuthTokenParams;
pub use repository::provider::{CreateProviderParams, UpdateProviderParams};
pub use repository::remote_agent::{CreateRemoteAgentParams, UpdateRemoteAgentParams};
pub use repository::skill::{CreateSkillImportRecordParams, UpsertSkillParams};
pub use repository::team::{UpdateTaskParams, UpdateTeamParams};
pub use repository::{
    ActivityCursor, CreateAcpSessionParams, FeedbackDiagnosticsDbContext, FeedbackDiagnosticsProfile,
    FeedbackDiagnosticsProfileResult, FeedbackDiagnosticsRequest, FeedbackDiagnosticsResult, IAcpSessionRepository,
    IAgentMetadataRepository, IAssistantDefinitionRepository, IAssistantMarketplaceRepository,
    IAssistantOverlayRepository, IAssistantOverrideRepository, IAssistantPreferenceRepository, IAssistantRepository,
    IChannelRepository, IClaudeBridgeConfigRepository, IClientPreferenceRepository, ICodexBridgeConfigRepository,
    IConversationRepository, ICronRepository, IFeedbackDiagnosticsRepository, IMcpServerRepository,
    IOAuthTokenRepository, IProjectStore, IProviderRepository, IRemoteAgentRepository, ISettingsRepository,
    ISkillRepository, ITeamRepository, IUserRepository, IWebuiDeviceRepository, PageDirection, PersistedSessionState,
    SaveRuntimeStateParams, SqliteAcpSessionRepository, SqliteAgentMetadataRepository,
    SqliteAssistantDefinitionRepository, SqliteAssistantMarketplaceRepository, SqliteAssistantOverlayRepository,
    SqliteAssistantOverrideRepository, SqliteAssistantPreferenceRepository, SqliteAssistantRepository,
    SqliteChannelRepository, SqliteClaudeBridgeConfigRepository, SqliteClientPreferenceRepository,
    SqliteCodexBridgeConfigRepository, SqliteConversationRepository, SqliteCronRepository,
    SqliteFeedbackDiagnosticsRepository, SqliteMcpServerRepository, SqliteOAuthTokenRepository, SqliteProjectStore,
    SqliteProviderRepository, SqliteRemoteAgentRepository, SqliteSettingsRepository, SqliteSkillRepository,
    SqliteTeamRepository, SqliteUserRepository, SqliteWebuiDeviceRepository, UserLoginEvent, WebuiDeviceSession,
};

// Re-export sqlx pool type for downstream crates
pub use sqlx::SqlitePool;

pub use repository::mfa::{
    AttemptBump, MFA_MAX_ATTEMPTS, MfaAuditEntry, MfaAuditRow, MfaChallengePurpose, MfaChallengeRow, MfaMode, MfaStore,
    SqliteMfaStore,
};
