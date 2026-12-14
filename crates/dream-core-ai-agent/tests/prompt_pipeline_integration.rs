//! Integration tests for the ACP prompt pipeline.
//!
//! Unlike acp_agent_integration.rs, these tests do not exercise
//! AcpAgentManager or the JSON-RPC protocol. They construct a
//! PromptPipeline with the built-in hooks and invoke
//! pre_send against a real PromptCtx, asserting the observable
//! prompt transformation.

use std::collections::HashMap;
use std::sync::Arc;

use dream_core_ai_agent::capability::AcpVisionPolicy;
use dream_core_ai_agent::capability::prompt_pipeline::{PromptCtx, PromptPipeline};
use dream_core_ai_agent::factory::acp_assembler::{AcpSessionParams, WorkspaceInfo, assemble_acp_params};
use dream_core_ai_agent::manager::acp::{
    AcpSession, AssistantRulesHook, ImageAttachmentVisionHook, SessionNewPreludeHook,
};
use dream_core_ai_agent::registry::AgentRegistry;
use dream_core_ai_agent::shared_kernel::ModelId;
use dream_core_ai_agent::{AcpBuildExtra, AcpSkillManager, AgentRuntime};
use dream_core_db::{SqliteAgentMetadataRepository, init_database_memory};

// ── Fixtures ──────────────────────────────────────────────────────────────────

async fn fixture_params(
    backend: &str,
    preset_context: Option<&str>,
    is_custom_workspace: bool,
) -> Arc<AcpSessionParams> {
    fixture_params_with_vision_policy(
        backend,
        preset_context,
        is_custom_workspace,
        AcpVisionPolicy::NotBridged,
    )
    .await
}

async fn fixture_params_with_vision_policy(
    backend: &str,
    preset_context: Option<&str>,
    is_custom_workspace: bool,
    vision_policy: AcpVisionPolicy,
) -> Arc<AcpSessionParams> {
    let db = init_database_memory().await.unwrap();
    let repo = Arc::new(SqliteAgentMetadataRepository::new(db.pool().clone()));
    let registry = AgentRegistry::new(repo);
    registry.hydrate().await.unwrap();

    let metadata = registry
        .find_builtin_by_backend(backend)
        .await
        .expect("seeded backend row must exist");

    let config = AcpBuildExtra {
        agent_id: None,
        backend: Some(backend.to_owned()),
        cli_path: None,
        agent_name: None,
        custom_agent_id: None,
        preset_context: preset_context.map(str::to_owned),
        skills: vec![],
        preset_assistant_id: None,
        session_mode: None,
        current_model_id: None,
        thought_level: None,
        cron_job_id: None,
        team_mcp_stdio_config: None,
        mcp_server_ids: None,
        session_mcp_servers: vec![],
        user_id: None,
        fork: None,
    };

    Arc::new(
        assemble_acp_params(
            "conv-pp-test".into(),
            "user-pp-test".into(),
            WorkspaceInfo {
                path: "/tmp".into(),
                is_custom: is_custom_workspace,
            },
            metadata,
            dream_core_common::CommandSpec {
                command: "/usr/bin/true".into(),
                args: vec![],
                env: vec![],
                cwd: None,
            },
            config,
            Vec::new(),
            None,
            std::env::temp_dir(),
            false,
            vision_policy,
            None,
        )
        .await,
    )
}

fn fixture_skill_manager() -> Arc<AcpSkillManager> {
    let tmp = tempfile::TempDir::new().unwrap();
    let paths = Arc::new(dream_core_extension::resolve_skill_paths(tmp.path(), tmp.path()));
    // tmp dir needs to live until the test finishes.
    // mem::forget is acceptable in test code — we just don't need the Drop cleanup.
    std::mem::forget(tmp);
    AcpSkillManager::new(paths)
}

fn fixture_runtime() -> AgentRuntime {
    AgentRuntime::new("conv-pp-test", "/tmp", 64)
}

/// Mirrors `AcpAgentManager::build`'s registration, order included — a
/// pipeline that differs from production's makes every assertion here a
/// statement about a pipeline nobody runs.
fn make_pipeline() -> PromptPipeline {
    PromptPipeline::new(vec![
        Arc::new(AssistantRulesHook),
        Arc::new(SessionNewPreludeHook),
        Arc::new(ImageAttachmentVisionHook::default()),
    ])
}

/// How many `[Assistant Rules]` blocks a prompt carries.
fn rules_blocks(prompt: &str) -> usize {
    prompt.matches("[Assistant Rules]").count()
}

// ── Tests ─────────────────────────────────────────────────────────────────────

/// First prompt after session/new: prelude block injected, flag consumed.
#[tokio::test(flavor = "current_thread")]
async fn brand_new_first_prompt_injects_preset_context() {
    let params = fixture_params("claude", Some("Rule A"), true).await;
    let skill_manager = fixture_skill_manager();
    let runtime = fixture_runtime();
    let mut session = AcpSession::new(None, None, HashMap::new());

    // Simulate: open_session_new just succeeded.
    session.mark_pending_session_new_prelude();

    let pipeline = make_pipeline();

    let mut ctx = PromptCtx {
        session: &mut session,
        params: &params,
        skill_manager: &skill_manager,
        runtime: &runtime,
        files: &[],
    };

    let out = pipeline.pre_send(&mut ctx, "hello".into()).await;
    assert!(out.contains("[Assistant Rules]"), "prelude block missing: {out}");
    assert!(out.contains("Rule A"), "preset_context missing: {out}");
    assert!(out.ends_with("hello"), "user content should be at the end: {out}");

    // Flag must have been consumed.
    assert!(
        !session.take_pending_session_new_prelude(),
        "pending_session_new_prelude must be false after pre_send consumed it"
    );
}

/// Second prompt: the rules come back, because compaction would otherwise have
/// eaten the only copy. Used to assert pure passthrough — that assertion WAS
/// the defect: a "bilibili only" session drifted to three other platforms once
/// per compaction because its rules lived solely in the first message.
#[tokio::test(flavor = "current_thread")]
async fn second_prompt_carries_the_rules_again() {
    let params = fixture_params("claude", Some("Rule A"), true).await;
    let skill_manager = fixture_skill_manager();
    let runtime = fixture_runtime();
    let mut session = AcpSession::new(None, None, HashMap::new());
    session.mark_pending_session_new_prelude();

    let pipeline = make_pipeline();

    // First prompt consumes the flag.
    {
        let mut ctx = PromptCtx {
            session: &mut session,
            params: &params,
            skill_manager: &skill_manager,
            runtime: &runtime,
            files: &[],
        };
        let _ = pipeline.pre_send(&mut ctx, "first".into()).await;
    }

    // Second prompt: flag already consumed.
    let mut ctx = PromptCtx {
        session: &mut session,
        params: &params,
        skill_manager: &skill_manager,
        runtime: &runtime,
        files: &[],
    };
    let out = pipeline.pre_send(&mut ctx, "second".into()).await;
    assert_eq!(
        rules_blocks(&out),
        1,
        "the rules must ride along once per turn, not zero and not twice: {out}"
    );
    assert!(out.contains("Rule A"), "rules body missing: {out}");
    assert!(out.ends_with("second"), "user content should be at the end: {out}");
}

/// Resume path: no `mark_pending_session_new_prelude`, so the prelude hook
/// stays silent — and the rules hook is why the rules still arrive. Before it
/// existed, a session rebuilt after a restart ran with no rules at all for the
/// rest of its life.
#[tokio::test(flavor = "current_thread")]
async fn resume_path_still_carries_the_rules() {
    let params = fixture_params("claude", Some("Rule A"), true).await;
    let skill_manager = fixture_skill_manager();
    let runtime = fixture_runtime();

    // Resume: session opened by open_session_resume which does NOT call
    // mark_pending_session_new_prelude. The flag stays false.
    let mut session = AcpSession::new(None, None, HashMap::new());

    let pipeline = make_pipeline();

    let mut ctx = PromptCtx {
        session: &mut session,
        params: &params,
        skill_manager: &skill_manager,
        runtime: &runtime,
        files: &[],
    };

    let out = pipeline.pre_send(&mut ctx, "continue the story".into()).await;
    assert_eq!(rules_blocks(&out), 1, "resume must still carry the rules: {out}");
    assert!(out.contains("Rule A"), "rules body missing: {out}");
    assert!(
        out.ends_with("continue the story"),
        "user content should be last: {out}"
    );
}

/// A session with no rules configured must not grow a `[Assistant Rules]`
/// block out of nothing — an empty one would be a standing instruction that
/// says nothing, spending tokens every turn to do it.
#[tokio::test(flavor = "current_thread")]
async fn a_session_without_rules_is_left_alone() {
    let skill_manager = fixture_skill_manager();
    let runtime = fixture_runtime();
    let pipeline = make_pipeline();

    for preset in [None, Some(""), Some("   \n  ")] {
        let params = fixture_params("claude", preset, true).await;
        let mut session = AcpSession::new(None, None, HashMap::new());
        let mut ctx = PromptCtx {
            session: &mut session,
            params: &params,
            skill_manager: &skill_manager,
            runtime: &runtime,
            files: &[],
        };
        let out = pipeline.pre_send(&mut ctx, "hi".into()).await;
        assert_eq!(out, "hi", "unexpected injection for preset {preset:?}: {out}");
    }
}

#[tokio::test(flavor = "current_thread")]
async fn observed_model_change_does_not_inject_model_identity_reminder() {
    let params = fixture_params("claude", None, true).await;
    let skill_manager = fixture_skill_manager();
    let runtime = fixture_runtime();
    let mut session = AcpSession::new(None, None, HashMap::new());
    session.apply_observed_model(ModelId::new("claude-opus-4"));

    let pipeline = make_pipeline();

    let mut ctx = PromptCtx {
        session: &mut session,
        params: &params,
        skill_manager: &skill_manager,
        runtime: &runtime,
        files: &[],
    };

    let out = pipeline.pre_send(&mut ctx, "who are you?".to_owned()).await;

    assert_eq!(out, "who are you?");
    assert!(!out.contains("<system-reminder>"));
    assert!(!out.contains("claude-opus-4"));
}

#[tokio::test(flavor = "current_thread")]
async fn text_only_bridge_replaces_image_path_with_an_honest_notice() {
    let params = fixture_params_with_vision_policy(
        "claude",
        None,
        true,
        AcpVisionPolicy::Unavailable {
            reason: Some("No allowed vision delegate is configured.".into()),
        },
    )
    .await;
    let skill_manager = fixture_skill_manager();
    let runtime = fixture_runtime();
    let mut session = AcpSession::new(None, None, HashMap::new());
    let pipeline = make_pipeline();
    let image_path = r"C:\\attachments\\diagram.png".to_owned();
    let content = format!(
        "Please inspect this.\n\n{}\n{}",
        dream_core_common::constants::FILES_MARKER,
        image_path
    );

    let mut ctx = PromptCtx {
        session: &mut session,
        params: &params,
        skill_manager: &skill_manager,
        runtime: &runtime,
        files: std::slice::from_ref(&image_path),
    };
    let out = pipeline.pre_send(&mut ctx, content).await;

    assert!(out.contains("No allowed vision delegate is configured."));
    assert!(out.contains("Do NOT guess"));
    assert!(!out.ends_with(&image_path));
}

/// Skeleton: unlock once inject_first_message_prefix surfaces errors.
#[tokio::test(flavor = "current_thread")]
#[ignore = "SessionNewPreludeHook relies on inject_first_message_prefix which currently swallows I/O errors internally; unlocking this test requires surfacing a fallible boundary"]
async fn prelude_io_failure_emits_prompt_hook_warning() {
    // When inject_first_message_prefix exposes an error path, the hook
    // should call emit_hook_warning("session_new_prelude", ...) and
    // return the user content unchanged. Subscribers on runtime.subscribe()
    // must then receive an AgentStreamEvent::AcpPromptHookWarning whose
    // payload deserializes to AcpPromptHookWarningPayload with
    // hook == "session_new_prelude".
    let _ = fixture_params("claude", Some("ctx"), true).await;
}

struct FixedRecall(Vec<String>);
#[async_trait::async_trait]
impl dream_core_ai_agent::capability::memory_recall::TurnMemoryRecall for FixedRecall {
    async fn recall(&self, _: &str, _: &str) -> Vec<String> {
        self.0.clone()
    }
}

#[tokio::test]
async fn acp_company_recall_is_visible_only_when_memory_was_injected() {
    use dream_core_ai_agent::capability::prompt_pipeline::PreSendHook;
    use dream_core_ai_agent::manager::acp::memory_prompt_hook::MemoryPromptHook;
    use dream_core_ai_agent::protocol::events::AgentStreamEvent;
    let params = fixture_params("claude", None, true).await;
    let skill_manager = fixture_skill_manager();
    let runtime = fixture_runtime();
    let mut events = runtime.subscribe();
    let mut session = AcpSession::new(None, None, HashMap::new());
    let mut ctx = PromptCtx {
        session: &mut session,
        params: &params,
        skill_manager: &skill_manager,
        runtime: &runtime,
        files: &[],
    };
    let hook = MemoryPromptHook {
        recall: Arc::new(FixedRecall(vec!["中文企业知识\n部署密钥每周轮换".into()])),
    };
    let out = hook.pre_send(&mut ctx, "如何轮换？".into()).await;
    assert!(out.contains("[Relevant Memory]"));
    let AgentStreamEvent::Tips(tip) = events.try_recv().unwrap() else {
        panic!("missing attribution");
    };
    assert_eq!(tip.code.as_deref(), Some("TEAM_MEMORY_RECALLED"));
    assert_eq!(tip.params.unwrap()["count"], 1);
    let empty = MemoryPromptHook {
        recall: Arc::new(FixedRecall(vec![])),
    };
    assert_eq!(empty.pre_send(&mut ctx, "无关问题".into()).await, "无关问题");
    assert!(events.try_recv().is_err());
}
