use std::collections::HashSet;
use std::path::Path;

use dream_core_extension::SkillSource;
use dream_engine_agent::skills::frontmatter::{parse_frontmatter, parse_skill_fields};
use dream_engine_agent::skills::types::{LoadedFrom, SkillMetadata, SkillSource as EngineSkillSource};

use super::AcpSkillManager;
use crate::error::AgentError;

impl AcpSkillManager {
    /// Resolve a session-local list without mutating the shared ACP discovery
    /// cache. Keep each authorized source root for scripts and other resources.
    pub(crate) async fn engine_skills_for_user(
        &self,
        user_id: &str,
        selected: &[String],
    ) -> Result<Vec<SkillMetadata>, AgentError> {
        let names: HashSet<&str> = selected.iter().map(String::as_str).collect();
        let available = self
            .list_available_skills_for_user(user_id)
            .await
            .map_err(|e| AgentError::internal(format!("Failed to resolve session skills: {e}")))?;
        let mut skills = Vec::new();
        for item in available {
            if !(names.contains(item.name.as_str()) || item.source == SkillSource::Team && item.auto_active) {
                continue;
            }
            let location = Path::new(&item.location);
            let manifest = if location.is_dir() {
                location.join("SKILL.md")
            } else {
                location.to_path_buf()
            };
            let content = match tokio::fs::read_to_string(&manifest).await {
                Ok(content) => content,
                Err(error)
                    if error.kind() == std::io::ErrorKind::NotFound
                        && matches!(item.source, SkillSource::Custom | SkillSource::Extension) =>
                {
                    // Imported skills are automatically selected for ordinary chats.
                    // A stale catalog row must not make every new chat unusable.
                    //
                    // The warning names a one-off action ("re-import or remove"), so it
                    // is worth exactly one line per skill: the condition cannot clear
                    // itself, and this runs on every chat, so repeating it says nothing
                    // new while burying everything else in the log.
                    self.report_missing_session_skill(&item.name, item.source).await;
                    continue;
                }
                Err(error) => {
                    return Err(AgentError::internal(format!(
                        "Failed to read selected skill manifest ({}): {error}",
                        item.name
                    )));
                }
            };
            let parsed = parse_frontmatter(&content);
            let root = manifest.parent().map(|path| path.to_string_lossy().into_owned());
            skills.push(parse_skill_fields(
                &parsed.frontmatter,
                &parsed.content,
                &item.name,
                EngineSkillSource::Managed,
                LoadedFrom::Managed,
                root.as_deref(),
            ));
        }
        skills.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(skills)
    }

    /// Warn the first time a selected skill's manifest is missing, then stay quiet.
    async fn report_missing_session_skill(&self, name: &str, source: SkillSource) {
        if self.reported_missing_skills.read().await.contains(name) {
            tracing::debug!(skill = %name, source = ?source, "Skipping missing optional session skill (already reported)");
            return;
        }
        // Re-check under the write lock: two chats resolving at once both pass the
        // read above, and the point of this is that the line appears exactly once.
        if !self.reported_missing_skills.write().await.insert(name.to_owned()) {
            tracing::debug!(skill = %name, source = ?source, "Skipping missing optional session skill (already reported)");
            return;
        }
        tracing::warn!(skill = %name, source = ?source,
            "Skipping missing optional session skill; re-import or remove its catalog entry");
    }
}

#[cfg(test)]
#[path = "engine_test.rs"]
mod engine_test;
