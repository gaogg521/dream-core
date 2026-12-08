#![warn(clippy::disallowed_types)]

//! Shared primitives: error types, enums, ID generation, crypto, timestamps, and pagination.
pub mod auto_workspace;
pub mod constants;
pub mod data_paths;
pub mod dlp;
pub mod legacy_env;
pub mod mcp_policy;
pub mod recall_terms;
pub mod upload_paths;
pub mod user_paths;

mod agent_bridge;
mod backend_capabilities;
mod case_convert;
mod crypto;
mod enums;
mod error;
pub mod error_extract;
pub mod governance_caller;
mod hooks;
mod id;
pub mod license;
pub mod license_key;
mod pagination;
mod timestamp;
mod tool_schema;
mod types;

pub use agent_bridge::{
    CLAUDE_BRIDGE_HOME_DIR_NAME, CLAUDE_CONFIG_DIR_ENV_KEY, CLAUDE_SHARED_MEMORY_DIR_NAME, CODEX_HOME_ENV_KEY,
    CODEX_MCP_ISOLATED_HOME_DIR_NAME, claude_bridge_home, claude_shared_memory_dir, codex_mcp_isolated_home,
    ensure_claude_bridge_home, ensure_claude_shared_memory_dir, ensure_codex_mcp_isolated_home,
};
pub use backend_capabilities::{CapabilityOrigin, McpTransportCapabilities, ResolvedBackendCapabilities};
pub use case_convert::{camel_to_snake, normalize_keys_to_snake_case};
pub use crypto::{
    CryptoError, ENCRYPTED_FIELD_PREFIX, decrypt_field, decrypt_string, encrypt_field, encrypt_string,
    is_encrypted_field,
};
pub use data_paths::{
    AGENT_SESSIONS_DIR, AdoptOutcome, BACKEND_DB_NAME, LEGACY_AGENT_SESSIONS_DIR, LEGACY_BACKEND_DB_NAME,
    LEGACY_PROCESS_REGISTRY_DIR, PROCESS_REGISTRY_DIR, adopt_current_name, agent_sessions_dir, backend_db_path,
    process_registry_dir, resolve_with_legacy,
};
pub use enums::{
    AgentKillReason, AgentType, ConversationSource, ConversationStatus, FileChangeOperation, McpServerStatus,
    McpSource, MessagePosition, MessageStatus, MessageType, PreviewContentType, ProtocolType, RemoteAgentAuthType,
    RemoteAgentProtocol, RemoteAgentStatus,
};
#[allow(clippy::disallowed_types)]
pub use error::{
    ApiError, ApiErrorLogContext, ErrorChain, WorkspacePathValidationError, validate_workspace_path_availability,
};
pub use hooks::OnConversationDelete;
pub use id::{
    fnv1a_hex8, generate_id, generate_id_with_length, generate_prefixed_id, generate_short_id, snapshot_conversation_id,
};
pub use legacy_env::{ADOPTED_ENV_SUFFIXES, adopt_legacy_env};
pub use pagination::PaginatedResult;
pub use timestamp::{TimestampMs, now_ms};
pub use tool_schema::{IncompatibilityReason, SchemaIncompatibility, is_tool_compatible, validate_tool};
pub use types::{CommandSpec, Confirmation, ConfirmationOption, EnvVar, ProviderWithModel, UpdateType, VersionInfo};
pub use upload_paths::{LEGACY_UPLOAD_ROOT_DIR, UPLOAD_ROOT_DIR, upload_root, upload_roots, within_any_root};
pub use user_paths::{UserDirNameError, user_dir_name};
