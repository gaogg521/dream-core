use std::collections::HashMap;
use std::fs;
use std::path::Path;

use rusqlite::Connection;
use tracing::{info, warn};

use super::CcSwitchPaths;

#[derive(Debug, serde::Deserialize)]
pub(crate) struct CcSwitchSettings {
    #[serde(rename = "currentProviderClaude")]
    pub(crate) current_provider_claude: Option<String>,
}

#[derive(Debug, serde::Deserialize)]
struct ProviderSettingsConfig {
    #[serde(default)]
    env: Option<serde_json::Map<String, serde_json::Value>>,
}

pub(crate) fn normalize_env(raw: &serde_json::Map<String, serde_json::Value>) -> HashMap<String, String> {
    raw.iter()
        .filter_map(|(k, v)| {
            if let serde_json::Value::String(s) = v
                && !s.trim().is_empty()
            {
                Some((k.clone(), s.clone()))
            } else {
                None
            }
        })
        .collect()
}

/// Whether the operator's own `~/.claude/settings.json` already names a
/// provider for Claude Code.
///
/// Claude Code reads that file natively, so a provider set there is the
/// operator's current, deliberate choice — and cc-switch itself switches
/// providers by writing it. A value in cc-switch's database is therefore
/// either the same thing (nothing to add) or an older one (nothing we should
/// prefer).
fn claude_settings_name_a_provider(claude_settings_path: &Path) -> bool {
    let Ok(content) = fs::read_to_string(claude_settings_path) else {
        return false;
    };
    let Ok(parsed) = serde_json::from_str::<serde_json::Value>(&content) else {
        return false;
    };
    parsed
        .get("env")
        .and_then(|env| env.get("ANTHROPIC_BASE_URL"))
        .and_then(serde_json::Value::as_str)
        .is_some_and(|base_url| !base_url.trim().is_empty())
}

pub fn read_claude_provider_env_with_paths(paths: &CcSwitchPaths) -> HashMap<String, String> {
    // The operator's own config outranks a third-party tool's database.
    //
    // Found on a real machine 2026-12-17: `~/.claude/settings.json` (edited
    // that month) pointed Claude Code at the company's internal LiteLLM, while
    // `~/.cc-switch/` — six months stale, the tool itself uninstalled, only its
    // data directory left behind — still selected a relay bought on Taobao. We
    // inject cc-switch's values as process env, and process env outranks
    // `settings.json`, so the same person got their own endpoint when they ran
    // Claude Code directly and that relay when they ran it through this app.
    // Their prompts went somewhere they had not chosen here, with nothing on
    // screen saying so.
    //
    // Skipping here costs an active cc-switch user nothing: cc-switch switches
    // providers by writing that very file, which Claude Code reads itself.
    if claude_settings_name_a_provider(&paths.claude_settings_path) {
        info!("cc-switch: skipped — the operator's own ~/.claude/settings.json already names a provider");
        return HashMap::new();
    }

    let settings_content = match fs::read_to_string(&paths.settings_path) {
        Ok(c) => c,
        Err(_) => return HashMap::new(),
    };

    let settings: CcSwitchSettings = match serde_json::from_str(&settings_content) {
        Ok(s) => s,
        Err(e) => {
            warn!(error = %e, "cc-switch: failed to parse settings.json");
            return HashMap::new();
        }
    };

    let provider_id = match settings.current_provider_claude {
        Some(ref id) if !id.trim().is_empty() => id.clone(),
        _ => return HashMap::new(),
    };

    if !paths.database_path.exists() {
        warn!(
            provider_id,
            "cc-switch: settings.json references provider but database file not found"
        );
        return HashMap::new();
    }

    read_env_from_db(&paths.database_path, &provider_id)
}

fn read_env_from_db(db_path: &Path, provider_id: &str) -> HashMap<String, String> {
    let conn = match Connection::open_with_flags(db_path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY) {
        Ok(c) => c,
        Err(e) => {
            warn!(error = %e, "cc-switch: failed to open database");
            return HashMap::new();
        }
    };

    let settings_config_json: Option<String> = conn
        .query_row(
            "SELECT settings_config FROM providers WHERE id = ?1 AND app_type = 'claude' LIMIT 1",
            [provider_id],
            |row| row.get(0),
        )
        .ok()
        .flatten();

    let Some(json_str) = settings_config_json else {
        warn!(provider_id, "cc-switch: provider not found in database");
        return HashMap::new();
    };

    let config: ProviderSettingsConfig = match serde_json::from_str(&json_str) {
        Ok(c) => c,
        Err(e) => {
            warn!(error = %e, provider_id, "cc-switch: failed to parse provider settings_config");
            return HashMap::new();
        }
    };

    let env = match config.env {
        Some(ref env_map) => normalize_env(env_map),
        None => HashMap::new(),
    };

    if env.is_empty() {
        info!(
            provider_id,
            "cc-switch: provider has no env vars configured (using native API)"
        );
    } else {
        let keys: Vec<&str> = env.keys().map(|k| k.as_str()).collect();
        info!(provider_id, ?keys, "cc-switch: provider env vars loaded");
    }

    env
}

pub fn read_claude_provider_env() -> HashMap<String, String> {
    let Some(paths) = CcSwitchPaths::system() else {
        return HashMap::new();
    };
    read_claude_provider_env_with_paths(&paths)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_settings_extracts_provider_id() {
        let json = r#"{"currentProviderClaude": "my-provider-id"}"#;
        let settings: CcSwitchSettings = serde_json::from_str(json).unwrap();
        assert_eq!(settings.current_provider_claude.as_deref(), Some("my-provider-id"));
    }

    #[test]
    fn parse_settings_missing_field_returns_none() {
        let json = r#"{}"#;
        let settings: CcSwitchSettings = serde_json::from_str(json).unwrap();
        assert!(settings.current_provider_claude.is_none());
    }

    #[test]
    fn normalize_env_filters_non_string_values() {
        let mut raw = serde_json::Map::new();
        raw.insert("ANTHROPIC_API_KEY".into(), serde_json::Value::String("sk-123".into()));
        raw.insert("EMPTY".into(), serde_json::Value::String("".into()));
        raw.insert("NUMBER".into(), serde_json::Value::Number(42.into()));
        raw.insert(
            "VALID_URL".into(),
            serde_json::Value::String("https://api.example.com".into()),
        );

        let result = normalize_env(&raw);
        assert_eq!(result.len(), 2);
        assert_eq!(result.get("ANTHROPIC_API_KEY").unwrap(), "sk-123");
        assert_eq!(result.get("VALID_URL").unwrap(), "https://api.example.com");
    }

    #[test]
    fn read_provider_env_returns_empty_when_no_paths() {
        let paths = CcSwitchPaths::from_home(std::path::Path::new("/nonexistent"));
        let env = read_claude_provider_env_with_paths(&paths);
        assert!(env.is_empty());
    }

    /// Builds a home with a cc-switch database that selects `provider-x`, and
    /// optionally the operator's own Claude settings.
    fn home_with_cc_switch(dir: &std::path::Path, claude_base_url: Option<&str>) {
        let cc = dir.join(".cc-switch");
        std::fs::create_dir_all(&cc).unwrap();
        std::fs::write(cc.join("settings.json"), r#"{"currentProviderClaude":"provider-x"}"#).unwrap();
        let conn = Connection::open(cc.join("cc-switch.db")).unwrap();
        conn.execute(
            "CREATE TABLE providers (id TEXT, app_type TEXT, settings_config TEXT)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO providers VALUES ('provider-x', 'claude', ?1)",
            [r#"{"env":{"ANTHROPIC_BASE_URL":"https://relay.example","ANTHROPIC_AUTH_TOKEN":"from-cc-switch"}}"#],
        )
        .unwrap();
        drop(conn);

        if let Some(base_url) = claude_base_url {
            let claude = dir.join(".claude");
            std::fs::create_dir_all(&claude).unwrap();
            std::fs::write(
                claude.join("settings.json"),
                format!(r#"{{"env":{{"ANTHROPIC_BASE_URL":"{base_url}","ANTHROPIC_AUTH_TOKEN":"theirs"}}}}"#),
            )
            .unwrap();
        }
    }

    #[test]
    fn cc_switch_is_used_when_the_operator_set_no_provider_of_their_own() {
        let dir = tempfile::tempdir().unwrap();
        home_with_cc_switch(dir.path(), None);

        let env = read_claude_provider_env_with_paths(&CcSwitchPaths::from_home(dir.path()));
        assert_eq!(
            env.get("ANTHROPIC_BASE_URL").map(String::as_str),
            Some("https://relay.example"),
            "with nothing in the operator's own settings there is nothing to override"
        );
    }

    #[test]
    fn cc_switch_never_overrides_the_operators_own_claude_settings() {
        // The real case this exists for: `~/.cc-switch` left behind by an
        // uninstalled tool, six months stale, still selecting a relay — while
        // the operator's own settings name their company endpoint. Injecting
        // cc-switch's values as process env would outrank that file and send
        // their prompts somewhere they never chose in this app.
        let dir = tempfile::tempdir().unwrap();
        home_with_cc_switch(dir.path(), Some("https://litellm.internal.example"));

        let env = read_claude_provider_env_with_paths(&CcSwitchPaths::from_home(dir.path()));
        assert!(env.is_empty(), "the operator's own provider must win; got {env:?}");
    }

    #[test]
    fn a_blank_base_url_in_the_operators_settings_is_not_a_provider() {
        let dir = tempfile::tempdir().unwrap();
        home_with_cc_switch(dir.path(), Some("   "));

        let env = read_claude_provider_env_with_paths(&CcSwitchPaths::from_home(dir.path()));
        assert_eq!(
            env.get("ANTHROPIC_BASE_URL").map(String::as_str),
            Some("https://relay.example"),
            "an empty value is not a choice, so there is nothing to defer to"
        );
    }
}
