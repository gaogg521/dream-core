//! Default the built-in Claude/Codex bridges to the user's own model.
//!
//! A user who has added a model provider should not have to discover the
//! bridge settings before Claude Code / Codex can run without a CLI sign-in.
//! When a bridge has never been configured, point it at the first enabled
//! provider's first usable text model. An existing row — enabled OR disabled —
//! is always left alone, so an explicit choice always wins. With no usable
//! model nothing is written and the CLI sign-in path stays the only option.

use serde_json::Value;

use crate::error::DbError;
use crate::models::Provider;
use crate::repository::{IClaudeBridgeConfigRepository, ICodexBridgeConfigRepository, IProviderRepository};

/// What [`ensure_default_bridge_configs`] actually wrote, for logging and tests.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct BridgeDefaults {
    pub codex: Option<(String, String)>,
    pub claude: Option<(String, String)>,
}

/// Which bridge a default is being picked for. The two differ only in protocol
/// requirements — see [`pick_default_target`].
#[derive(Clone, Copy)]
enum BridgeKind {
    Codex,
    Claude,
}

/// Ensure both bridges have a config, defaulting an unconfigured one to the
/// user's first usable model. Never overwrites an existing row.
pub async fn ensure_default_bridge_configs(
    provider_repo: &dyn IProviderRepository,
    codex_repo: &dyn ICodexBridgeConfigRepository,
    claude_repo: &dyn IClaudeBridgeConfigRepository,
) -> Result<BridgeDefaults, DbError> {
    let codex_configured = codex_repo.get().await?.is_some();
    let claude_configured = claude_repo.get().await?.is_some();
    if codex_configured && claude_configured {
        return Ok(BridgeDefaults::default());
    }

    // `list` ignores `user_id` — providers are deployment-global in this fork.
    let providers = provider_repo.list("system_default_user").await?;
    let mut applied = BridgeDefaults::default();

    if !codex_configured && let Some((provider_id, model)) = pick_default_target(&providers, BridgeKind::Codex) {
        // The Codex bridge authenticates its local endpoint with this token, so
        // a default needs a stored row — it cannot be computed on the fly.
        let token = dream_core_common::generate_id_with_length(Some(48));
        codex_repo
            .upsert(true, Some(&provider_id), Some(&model), &token)
            .await?;
        applied.codex = Some((provider_id, model));
    }
    if !claude_configured && let Some((provider_id, model)) = pick_default_target(&providers, BridgeKind::Claude) {
        claude_repo.upsert(true, Some(&provider_id), Some(&model)).await?;
        applied.claude = Some((provider_id, model));
    }
    Ok(applied)
}

/// First enabled provider (the repository lists them oldest-first) that has a
/// usable model for `kind`. A usable model is text-capable, not explicitly
/// disabled, and — for Claude — not known to speak a non-Anthropic protocol.
fn pick_default_target(providers: &[Provider], kind: BridgeKind) -> Option<(String, String)> {
    providers
        .iter()
        .filter(|provider| provider.enabled)
        .find_map(|provider| {
            let models: Vec<String> = serde_json::from_str(&provider.models).unwrap_or_default();
            let disabled = json_object(provider.model_enabled.as_deref().unwrap_or(""));
            let settings = json_object(&provider.model_settings);
            let protocols = json_object(provider.model_protocols.as_deref().unwrap_or(""));

            models
                .iter()
                .filter(|model| disabled.get(model.as_str()).and_then(Value::as_bool) != Some(false))
                .find(|model| {
                    let name = model.as_str();
                    is_text_model(name, &settings)
                        && match kind {
                            // Codex talks to the local bridge, which speaks the
                            // provider's own protocol — any protocol works.
                            BridgeKind::Codex => true,
                            // Claude Code speaks Anthropic Messages to the provider
                            // directly, so a provider known to speak another
                            // protocol would break. An unknown protocol is let
                            // through: the app cannot tell, and the user can
                            // still disable the bridge.
                            BridgeKind::Claude => !matches!(
                                protocols.get(name).and_then(Value::as_str),
                                Some("openai") | Some("gemini")
                            ),
                        }
                })
                .map(|model| (provider.id.clone(), model.clone()))
        })
}

/// Image / video / audio models cannot serve a coding-agent turn. A missing
/// `model_kind` is treated as text — that is the default for ordinary models.
fn is_text_model(model: &str, settings: &serde_json::Map<String, Value>) -> bool {
    !matches!(
        settings
            .get(model)
            .and_then(|value| value.get("model_kind"))
            .and_then(Value::as_str),
        Some("image") | Some("video") | Some("audio")
    )
}

fn json_object(raw: &str) -> serde_json::Map<String, Value> {
    serde_json::from_str::<Value>(raw)
        .ok()
        .and_then(|value| value.as_object().cloned())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::{
        CreateProviderParams, SqliteClaudeBridgeConfigRepository, SqliteCodexBridgeConfigRepository,
        SqliteProviderRepository, init_database_memory,
    };

    const USER: &str = "system_default_user";

    fn provider_params<'a>(
        id: &'a str,
        models: &'a str,
        model_settings: &'a str,
        model_protocols: Option<&'a str>,
        model_enabled: Option<&'a str>,
    ) -> CreateProviderParams<'a> {
        CreateProviderParams {
            id: Some(id),
            user_id: USER,
            platform: "custom",
            name: "Test Provider",
            base_url: "https://example.com/v1",
            api_key_encrypted: "enc",
            models,
            enabled: true,
            capabilities: r#"[{"type":"text"}]"#,
            context_limit: None,
            model_protocols,
            model_enabled,
            model_health: None,
            model_settings,
            bedrock_config: None,
            is_full_url: false,
            managed_by: None,
        }
    }

    async fn setup() -> (
        Arc<SqliteProviderRepository>,
        Arc<SqliteCodexBridgeConfigRepository>,
        Arc<SqliteClaudeBridgeConfigRepository>,
    ) {
        let db = init_database_memory().await.unwrap();
        (
            Arc::new(SqliteProviderRepository::new(db.pool().clone())),
            Arc::new(SqliteCodexBridgeConfigRepository::new(db.pool().clone())),
            Arc::new(SqliteClaudeBridgeConfigRepository::new(db.pool().clone())),
        )
    }

    #[tokio::test]
    async fn no_provider_leaves_both_bridges_unconfigured() {
        let (providers, codex, claude) = setup().await;
        let applied = ensure_default_bridge_configs(providers.as_ref(), codex.as_ref(), claude.as_ref())
            .await
            .unwrap();

        assert_eq!(applied, BridgeDefaults::default());
        assert!(codex.get().await.unwrap().is_none());
        assert!(claude.get().await.unwrap().is_none());
    }

    #[tokio::test]
    async fn text_model_defaults_both_bridges() {
        let (providers, codex, claude) = setup().await;
        providers
            .create(provider_params(
                "prov-1",
                r#"["deepseek-pro-latest"]"#,
                r#"{"deepseek-pro-latest":{"model_kind":"text"}}"#,
                None,
                None,
            ))
            .await
            .unwrap();

        let applied = ensure_default_bridge_configs(providers.as_ref(), codex.as_ref(), claude.as_ref())
            .await
            .unwrap();

        assert_eq!(
            applied,
            BridgeDefaults {
                codex: Some(("prov-1".into(), "deepseek-pro-latest".into())),
                claude: Some(("prov-1".into(), "deepseek-pro-latest".into())),
            }
        );
        let codex_config = codex.get().await.unwrap().unwrap();
        assert!(codex_config.enabled);
        assert_eq!(codex_config.provider_id.as_deref(), Some("prov-1"));
        assert_eq!(codex_config.model.as_deref(), Some("deepseek-pro-latest"));
        assert!(!codex_config.bearer_token.is_empty());
        let claude_config = claude.get().await.unwrap().unwrap();
        assert!(claude_config.enabled);
        assert_eq!(claude_config.provider_id.as_deref(), Some("prov-1"));
        assert_eq!(claude_config.model.as_deref(), Some("deepseek-pro-latest"));
    }

    #[tokio::test]
    async fn image_only_model_is_not_a_usable_default() {
        let (providers, codex, claude) = setup().await;
        providers
            .create(provider_params(
                "prov-image",
                r#"["seedream-5-0"]"#,
                r#"{"seedream-5-0":{"model_kind":"image"}}"#,
                None,
                None,
            ))
            .await
            .unwrap();

        let applied = ensure_default_bridge_configs(providers.as_ref(), codex.as_ref(), claude.as_ref())
            .await
            .unwrap();

        assert_eq!(applied, BridgeDefaults::default());
    }

    #[tokio::test]
    async fn explicitly_disabled_model_is_skipped() {
        let (providers, codex, claude) = setup().await;
        providers
            .create(provider_params(
                "prov-disabled",
                r#"["model-a","model-b"]"#,
                "{}",
                None,
                Some(r#"{"model-a":false}"#),
            ))
            .await
            .unwrap();

        let applied = ensure_default_bridge_configs(providers.as_ref(), codex.as_ref(), claude.as_ref())
            .await
            .unwrap();

        assert_eq!(applied.codex, Some(("prov-disabled".into(), "model-b".into())));
        assert_eq!(applied.claude, Some(("prov-disabled".into(), "model-b".into())));
    }

    #[tokio::test]
    async fn existing_config_is_never_overwritten() {
        let (providers, codex, claude) = setup().await;
        providers
            .create(provider_params("prov-1", r#"["model-a"]"#, "{}", None, None))
            .await
            .unwrap();
        // The user explicitly turned Codex off; Claude was never configured.
        codex.upsert(false, None, None, "existing-token").await.unwrap();

        let applied = ensure_default_bridge_configs(providers.as_ref(), codex.as_ref(), claude.as_ref())
            .await
            .unwrap();

        assert_eq!(applied.codex, None);
        assert_eq!(applied.claude, Some(("prov-1".into(), "model-a".into())));
        let codex_config = codex.get().await.unwrap().unwrap();
        assert!(!codex_config.enabled, "an explicit disable must win over the default");
        assert_eq!(codex_config.bearer_token, "existing-token");
    }

    #[tokio::test]
    async fn known_openai_protocol_skips_claude_but_still_defaults_codex() {
        let (providers, codex, claude) = setup().await;
        providers
            .create(provider_params(
                "prov-openai",
                r#"["gpt-4o"]"#,
                "{}",
                Some(r#"{"gpt-4o":"openai"}"#),
                None,
            ))
            .await
            .unwrap();

        let applied = ensure_default_bridge_configs(providers.as_ref(), codex.as_ref(), claude.as_ref())
            .await
            .unwrap();

        assert_eq!(applied.codex, Some(("prov-openai".into(), "gpt-4o".into())));
        assert_eq!(applied.claude, None);
        assert!(claude.get().await.unwrap().is_none());
    }

    #[tokio::test]
    async fn anthropic_protocol_defaults_both_bridges() {
        let (providers, codex, claude) = setup().await;
        providers
            .create(provider_params(
                "prov-anthropic",
                r#"["claude-sonnet-4"]"#,
                "{}",
                Some(r#"{"claude-sonnet-4":"anthropic"}"#),
                None,
            ))
            .await
            .unwrap();

        let applied = ensure_default_bridge_configs(providers.as_ref(), codex.as_ref(), claude.as_ref())
            .await
            .unwrap();

        assert_eq!(applied.codex, Some(("prov-anthropic".into(), "claude-sonnet-4".into())));
        assert_eq!(
            applied.claude,
            Some(("prov-anthropic".into(), "claude-sonnet-4".into()))
        );
    }
}
