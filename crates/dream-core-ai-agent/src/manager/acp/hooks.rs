//! Built-in `PreSendHook`s for the ACP prompt pipeline.
//!
//! Each hook reads a one-shot flag on `AcpSession` (or a `pending_*`
//! field), consumes it, and prepends its block to the prompt. Failures
//! are reported via `ctx.runtime.emit(AgentStreamEvent::AcpPromptHookWarning(..))`
//! and the prompt is returned in a gracefully-degraded form.

use crate::capability::first_message_injector::{InjectionConfig, inject_first_message_prefix};
use crate::capability::local_ocr_skill::with_host_local_ocr_skill;
use crate::capability::prompt_pipeline::{PreSendHook, PromptCtx};
use crate::protocol::events::AgentStreamEvent;
use dream_core_api_types::AcpPromptHookWarningPayload;

/// Re-sends the assistant's rules with every prompt after the first.
///
/// The rules used to reach the agent exactly once, as a prefix on the prompt
/// that follows `session/new` ([`SessionNewPreludeHook`]). That made them an
/// ordinary line in the conversation body, with two consequences nobody
/// configuring an assistant would expect:
///
/// - **Compaction eats them.** A bridged CLI summarizes its own history when
///   the context fills; the summary keeps whatever the summarizer judged
///   important, and a scope rule stated hundreds of messages ago is routinely
///   not it. A field report traced three days of a "bilibili only" session
///   publishing to three other platforms to exactly this, once per compaction.
/// - **Resume drops them.** `pending_session_new_prelude` starts `false`, so a
///   session rebuilt after a restart never re-injected them at all.
///
/// Repeating the block per turn is the only form that survives both: it rides
/// in the newest user message, so earlier turns stay byte-identical and the
/// provider's prompt cache prefix is untouched. The cost is the block's tokens
/// once per turn.
///
/// Registered **before** [`SessionNewPreludeHook`] and skips while that hook's
/// one-shot flag is still pending, so the first prompt after `session/new`
/// carries the rules once, from there, alongside the skills index.
#[derive(Default)]
pub struct AssistantRulesHook;

#[async_trait::async_trait]
impl PreSendHook for AssistantRulesHook {
    async fn pre_send(&self, ctx: &mut PromptCtx<'_>, prompt: String) -> String {
        // Peek, never take: SessionNewPreludeHook owns that flag and runs next.
        if ctx.session.has_pending_session_new_prelude() {
            return prompt;
        }
        // Agents that take a system prompt already have the rules standing;
        // a second copy on every prompt would be paid for and ignored.
        if ctx.params.rules_in_system_prompt() {
            return prompt;
        }
        match ctx.params.preset_context.as_deref() {
            Some(rules) if !rules.trim().is_empty() => format_assistant_rules(rules, &prompt),
            _ => prompt,
        }
    }
}

/// The `[Assistant Rules]` block, in the shape `SessionNewPreludeHook`'s light
/// mode already uses, so a turn's prefix reads the same whichever hook added it.
pub(crate) fn format_assistant_rules(rules: &str, prompt: &str) -> String {
    format!("[Assistant Rules]\n{rules}\n[/Assistant Rules]\n\n{prompt}")
}

#[derive(Default)]
pub struct SessionNewPreludeHook;

#[async_trait::async_trait]
impl PreSendHook for SessionNewPreludeHook {
    async fn pre_send(&self, ctx: &mut PromptCtx<'_>, prompt: String) -> String {
        if !ctx.session.take_pending_session_new_prelude() {
            return prompt;
        }

        let metadata = &ctx.params.metadata;
        let skills = with_host_local_ocr_skill(&ctx.params.config.skills);
        let config = InjectionConfig {
            user_id: &ctx.params.user_id,
            // Already in the system prompt for agents that take one; the
            // skills index below still belongs on the first prompt either way.
            preset_context: if ctx.params.rules_in_system_prompt() {
                None
            } else {
                ctx.params.preset_context.as_deref()
            },
            // Every supported desktop host has one platform-specific local
            // OCR skill. It is a built-in default, not a user opt-in, so
            // bridged text-only sessions can inspect image attachments before
            // attempting a remote vision delegate.
            skills: &skills,
            native_skill_support: metadata
                .native_skills_dirs
                .as_ref()
                .is_some_and(|v: &Vec<String>| !v.is_empty()),
        };

        // inject_first_message_prefix currently swallows I/O errors and
        // downgrades internally; any failure surfaces as an unchanged
        // prompt. Wrap a catch_unwind-style boundary so once we add
        // explicit failure signalling, this hook stays the policy owner.
        inject_first_message_prefix(&prompt, ctx.skill_manager, config).await
    }
}

/// Emit a non-blocking toast warning back to the UI via the stream
/// channel. Used by hook adapters when their underlying helper fails
/// but the pipeline must keep the prompt flowing.
pub(crate) fn emit_hook_warning(ctx: &PromptCtx<'_>, hook: &'static str, message: impl Into<String>) {
    let payload = AcpPromptHookWarningPayload {
        hook: hook.to_owned(),
        message: message.into(),
    };
    let value = serde_json::to_value(payload).unwrap_or(serde_json::Value::Null);
    ctx.runtime.emit(AgentStreamEvent::AcpPromptHookWarning(value));
}

#[cfg(test)]
mod tests {
    //! Full-path hook tests live in tests/prompt_pipeline_integration.rs
    //! where a real AcpSession + AcpSessionParams + AgentRuntime triple
    //! is already wired for assertion. This module keeps unit-level
    //! property checks around the helpers that don't need ctx.
    use super::*;

    #[test]
    fn emit_hook_warning_payload_shape() {
        let payload = AcpPromptHookWarningPayload {
            hook: "session_new_prelude".into(),
            message: "boom".into(),
        };
        let v = serde_json::to_value(&payload).unwrap();
        assert_eq!(v["hook"], "session_new_prelude");
        assert_eq!(v["message"], "boom");
    }
}
