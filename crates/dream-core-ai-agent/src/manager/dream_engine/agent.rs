use std::collections::HashMap;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{Arc, Mutex as StdMutex, PoisonError, RwLock};
use std::time::{Duration, SystemTime};

use dream_core_api_types::{
    AcpConfigOptionDto, AcpConfigSelectOptionDto, AgentErrorCode, AgentErrorOwnership, AgentErrorResolution,
    AgentErrorResolutionKind, AgentModeResponse, ConfigOptionConfirmation, GetConfigOptionsResponse,
    SetConfigOptionResponse, SlashCommandItem,
};
use dream_core_common::auto_workspace::has_auto_workspace_structure;
use dream_core_common::{
    AgentKillReason, AgentType, Confirmation, ConversationStatus, ErrorChain, TimestampMs, generate_short_id, now_ms,
};
use dream_engine_agent::ask_user_tool::AskUserTool;
use dream_engine_agent::bootstrap::AgentBootstrap;
use dream_engine_agent::engine::{AgentEngine, AgentResult};
use dream_engine_agent::output::OutputSink;
use dream_engine_agent::pending_input::PendingInput;
use dream_engine_agent::session::Session;
use dream_engine_config::compat::ProviderCompat;
use dream_engine_config::config::{CliArgs, Config, McpServerConfig, ProviderType};
use dream_engine_mcp::manager::McpManager;
use dream_engine_protocol::commands::{ApprovalScope, SessionMode};
use dream_engine_protocol::{
    AskAnswer, AskUserManager, AskUserOutcome, ToolApprovalManager, ToolApprovalResult, ToolCallGuard,
};

use crate::capability::engine_memory_recall::{
    RecalledMemory, engine_memory_lookup_timeout, format_engine_memory_prefix, saved_memory_candidates,
    select_saved_memory,
};
use crate::capability::memory_recall::{Recalled, TurnMemoryRecall, company_memory_tip, format_prefix, recall_hits};
use dream_engine_types::message::{StopReason, TokenUsage};
use serde_json::Value;
use tokio::sync::{Mutex, Notify, broadcast};
use tokio::time::timeout;
use tracing::{debug, error, info, warn};

use crate::agent_runtime::AgentRuntime;
use crate::agent_task::IAgentTask;
use crate::capability::backend_output_sink::BackendOutputSink;
use crate::capability::backend_protocol_sink::BackendProtocolSink;
use crate::capability::image_input::resolve_image_input_capability;
use crate::dev_prompt_dump::{AgentFinalInputDump, dump_agent_final_input};
use crate::error::AgentError;
use crate::protocol::events::{AgentStreamEvent, TipType, TipsEventData, ToolCallStatus};
use crate::protocol::send_error::AgentSendError;
use crate::types::{DreamEngineResolvedConfig, SendMessageData};

use super::content::build_content_blocks;
use super::error::{engine_error_to_send_error, engine_runtime_error_summary};

/// Ceiling on agentic turns within one user message, when the conversation
/// does not set its own.
///
/// A backstop, not a working limit: a genuinely hard task can legitimately
/// spend 50-100 turns, so this sits well clear of normal work and only catches
/// a run that is never going to converge. Without it the loop is unbounded —
/// one report had a single turn still running after 183 minutes, producing
/// nothing and spending tokens the whole time, because the only way out was
/// the user pressing stop.
const DEFAULT_MAX_TURNS_PER_TURN: usize = 150;

fn turn_budget(configured: Option<usize>) -> usize {
    configured.unwrap_or(DEFAULT_MAX_TURNS_PER_TURN)
}

/// How long a turn may emit nothing, *with no tool running*, before we call it
/// stalled.
///
/// Deliberately an idle limit and not a total one. The failure being fixed is
/// a turn that is not doing anything, and a total cap cannot tell that apart
/// from a turn that is simply long: Team Mode members routinely work well past
/// any wall-clock number worth setting, and killing one mid-flight for being
/// productive too long would be a worse bug than the one being fixed.
///
/// The clock is also suspended entirely while a tool call is in flight — see
/// [`stalled_for`]. A build or test run can legitimately be silent for hours,
/// and from the event stream that is indistinguishable from a tool that has
/// hung, so the benefit of the doubt goes to the long one. What is left for
/// this window to catch is silence with *nothing executing*: a provider that
/// accepted the request and stopped answering, or an engine that lost its way
/// between steps. Thirty minutes is far past any real gap of that kind, while
/// still being noticed in the same sitting rather than after three hours.
const TURN_IDLE_LIMIT: Duration = Duration::from_secs(30 * 60);

/// Rejection text for a mid-turn message that arrived after the turn ended.
/// The conversation layer matches on "no active turn to steer" to fall back to
/// a new turn (`steer_rejection_is_turn_ended`), so the phrase must stay.
const MIDTURN_TURN_ENDED: &str = "no active turn to steer: the dream turn already ended";

/// How one turn ended. Named rather than `Option<Result<_>>` because there are
/// now three outcomes, and "timed out" must not be mistaken for "cancelled" —
/// a cancel is the user's own doing and finishes quietly, a timeout is ours
/// and has to say so.
enum TurnOutcome<T> {
    Completed(T),
    Cancelled,
    TimedOut,
}

/// Resolves once the turn has emitted nothing for `idle` *and* no tool call is
/// in flight.
///
/// Watches the same event stream the UI renders, so "made progress" means
/// exactly what the user sees: any text, tool call, or thinking frame resets
/// the clock.
///
/// Tool calls additionally suspend it. A `ToolCall` frame with status
/// `Running` opens a call and a terminal status closes it; while any call is
/// open the window cannot expire. This is what makes the limit safe for the
/// case that motivated it — a team member running a long build or test suite
/// is silent for as long as that takes, and nothing in the stream
/// distinguishes that from a tool that has hung. The trade-off is explicit: a
/// genuinely hung *tool* is not caught here and the user must stop it. Silence
/// with nothing executing — a provider that stopped answering, an engine lost
/// between steps — is what this catches, and for that no legitimate gap comes
/// anywhere near the window.
async fn stalled_for(mut events: broadcast::Receiver<AgentStreamEvent>, idle: Duration) {
    let mut running_calls: std::collections::HashSet<String> = std::collections::HashSet::new();

    loop {
        // With a tool executing there is no deadline at all; just wait for the
        // next frame so the in-flight set stays current.
        let next = if running_calls.is_empty() {
            match tokio::time::timeout(idle, events.recv()).await {
                Err(_elapsed) => return, // silent for the whole window, nothing running
                Ok(next) => next,
            }
        } else {
            events.recv().await
        };

        match next {
            Ok(AgentStreamEvent::ToolCall(data)) => match data.status {
                ToolCallStatus::Running => {
                    running_calls.insert(data.call_id);
                }
                ToolCallStatus::Completed | ToolCallStatus::Error | ToolCallStatus::Canceled => {
                    running_calls.remove(&data.call_id);
                }
            },
            // Any other event is progress; the timeout above already reset.
            Ok(_) => {}
            // Events arrived faster than this watcher drained them —
            // emphatically progress, but the in-flight set is now unreliable,
            // so clear it rather than hold the window open on a call whose
            // terminal frame may have been the one dropped.
            Err(broadcast::error::RecvError::Lagged(_)) => running_calls.clear(),
            // The sender is gone, so no event can ever arrive and "idle" stops
            // meaning anything. Park instead of firing: the run future is
            // about to resolve on its own, and reporting a stall on a turn
            // that already finished would be a lie.
            Err(broadcast::error::RecvError::Closed) => std::future::pending().await,
        }
    }
}

/// The user-facing error for a turn we stopped ourselves. `detail` names which
/// limit was hit; the localized title and body come from the code.
fn turn_limit_send_error(detail: String) -> AgentSendError {
    AgentSendError::new(
        "The request was stopped because it was not converging",
        AgentErrorCode::DreamTurnLimitReached,
        AgentErrorOwnership::Dream,
        Some(detail),
        // Retryable: an unproductive loop often does not repeat, and the user
        // has nothing to fix on their side first.
        true,
        false,
        Some(AgentErrorResolution::new(AgentErrorResolutionKind::Retry, None)),
    )
}

fn resolve_engine_config(cli_args: &CliArgs) -> Result<Config, AgentError> {
    let mut config =
        Config::resolve(cli_args).map_err(|e| AgentError::internal(format!("Config resolve failed: {e}")))?;

    // Dream UI owns the embedded runtime policy. Standalone dream max-token
    // settings must not leak in from global or workspace config files.
    config.max_tokens = None;
    let default_transport = match config.provider {
        ProviderType::Anthropic | ProviderType::Vertex => ProviderCompat::anthropic_defaults().transport,
        ProviderType::OpenAI => ProviderCompat::openai_defaults().transport,
        ProviderType::Bedrock => ProviderCompat::bedrock_defaults().transport,
        ProviderType::Ollama => ProviderCompat::ollama_defaults().transport,
    };
    config.compat.transport.default_max_tokens = default_transport.default_max_tokens;
    config.compat.transport.model_max_tokens = default_transport.model_max_tokens;

    Ok(config)
}

/// Apply the user's declared context window, if there is one.
///
/// `declared` is the window on file for this model — per model in the
/// provider's model settings, or per provider via `context_limit`. It wins
/// outright, and the Ollama native transport also receives it as
/// `options.num_ctx` so the daemon actually allocates that much; a local model
/// otherwise answers inside 4k no matter what it supports.
///
/// Nothing else is decided here, deliberately. `CompactConfig`'s own defaults
/// give an undeclared model a 1M window and put autocompact at 80% of whatever
/// window the session ends up with, and `compact::emergency` keeps the hard
/// block above that trigger — re-deriving any of it on this side is how the two
/// copies drift apart. A workspace `.dream.toml` still overrides all of it
/// through the same config resolution, which is also how compaction gets
/// exercised without waiting for a session to climb to 80% of a million tokens.
fn apply_context_window_policy(config: &mut Config, declared: Option<u32>) {
    if let Some(context_window) = declared {
        config.compact.context_window = context_window as usize;
        config.compat.transport.num_ctx = Some(context_window);
    }
}

#[derive(Clone, Debug)]
struct DreamEngineFinalInputDumpContext {
    dump_dir: PathBuf,
    provider: String,
    model: String,
    base_url: Option<String>,
    system_prompt: Option<String>,
    session_mode: Option<String>,
    skills: Vec<String>,
    mcp_servers: HashMap<String, McpServerConfig>,
    runtime_env: Vec<(String, String)>,
}

fn build_engine_final_input_dump_value(
    conversation_id: &str,
    workspace: &str,
    context: &DreamEngineFinalInputDumpContext,
    data: &SendMessageData,
) -> Value {
    serde_json::json!({
        "kind": "dream-final-input",
        "backend": "dream",
        "conversation_id": conversation_id,
        "session_id": "none",
        "msg_id": data.msg_id,
        "turn_id": data.turn_id.as_deref().unwrap_or("none"),
        "input": {
            "system_prompt": context.system_prompt.as_deref(),
            "user_content": &data.content,
        },
        "resolved_context": {
            "provider": &context.provider,
            "model": &context.model,
            "base_url": context.base_url.as_deref(),
            "workspace": {
                "path": workspace,
            },
            "session_mode": context.session_mode.as_deref(),
            "skills": &context.skills,
            "mcp_servers": serde_json::to_value(&context.mcp_servers).unwrap_or(Value::Null),
            "runtime_env": &context.runtime_env,
        },
    })
}

pub struct DreamEngineAgentManager {
    runtime: AgentRuntime,
    engine: Mutex<AgentEngine>,
    /// Static slash command metadata captured at bootstrap so UI lookups do
    /// not wait behind an active `engine.run()` turn.
    slash_commands: Vec<SlashCommandItem>,
    /// Holds `Arc<McpManager>` instances alive for the duration of this agent's
    /// lifetime and explicitly closes their transports before replacement or
    /// eviction. Drop provides cleanup for paths without an awaited teardown.
    mcp_managers: Vec<Arc<McpManager>>,
    approval_manager: Arc<ToolApprovalManager>,
    /// Questions raised by the engine's `AskUserQuestion` tool, waiting for
    /// the user's answer from the question dialog.
    ask_manager: Arc<AskUserManager>,
    /// Company memory to prepend to each outgoing prompt, and whose it is.
    /// `None` outside an enterprise deployment.
    memory: Option<TurnMemory>,
    /// The directory of the assistant's own saved memory for this session, when memory is on.
    memory_dir: Option<PathBuf>,
    /// Saved-memory files already put in front of the model in this conversation, with the
    /// modification time they had then, so an unchanged file is not repeated every turn.
    saved_memory_sent: StdMutex<HashMap<String, SystemTime>>,
    confirmations: Arc<RwLock<Vec<Confirmation>>>,
    final_input_dump: Option<DreamEngineFinalInputDumpContext>,
    /// Signalled by `cancel()` to abort an in-flight `engine.run()` via
    /// `tokio::select!` in `send_message()`.
    cancel_notify: Arc<Notify>,
    /// Signalled after an in-flight turn emits its terminal event.
    turn_finished_notify: Arc<Notify>,
    /// The engine's mid-run inbox, held outside `engine` so a message can be
    /// handed to a running turn without waiting for the lock the turn holds.
    pending_input: PendingInput,
    /// Session token totals already handed to the host, so each turn's usage
    /// frame can say what that turn alone spent.
    reported_usage: StdMutex<TokenUsage>,
}

impl Drop for DreamEngineAgentManager {
    fn drop(&mut self) {
        // Tool proxies may still retain a manager. Explicitly close transports
        // rather than relying on the final Arc release to terminate processes.
        self.schedule_mcp_shutdown();
    }
}

/// Leading characters of a request matched against saved memory.
const SAVED_MEMORY_QUERY_CHARS: usize = 2000;

/// The company memory a conversation can recall, bound to the member it
/// belongs to.
///
/// Carried as a pair because recall is per-user and the engine manager has no
/// other reason to know who is talking.
#[derive(Clone)]
pub struct TurnMemory {
    pub recall: Arc<dyn TurnMemoryRecall>,
    pub user_id: String,
}

impl DreamEngineAgentManager {
    fn schedule_mcp_shutdown(&self) {
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let managers = self.mcp_managers.clone();
            handle.spawn(async move {
                for manager in managers {
                    manager.shutdown().await;
                }
            });
        }
    }

    pub(crate) async fn install_team_mcp_guard(
        &self,
        repo: Arc<dyn dream_core_db::IMcpServerRepository>,
        user_id: String,
        server_ids: std::collections::HashMap<String, String>,
    ) {
        let mut engine = self.engine.lock().await;
        let registry = engine.registry_mut();
        let endpoints = self
            .mcp_managers
            .iter()
            .flat_map(|manager| manager.all_tools())
            .filter_map(|(server, tool)| {
                server_ids
                    .get(server)
                    .map(|id| (server.to_owned(), tool.name.clone(), id.clone()))
            })
            .collect::<Vec<_>>();
        let tool_server_ids = super::call_guard::team_mcp_tool_bindings(registry, &endpoints);
        let inner = registry.call_guard().cloned();
        engine.set_tool_call_guard(Arc::new(super::call_guard::TeamMcpCallGuard {
            inner,
            repo,
            user_id,
            tool_server_ids,
        }));
    }
    /// Tell the member which company memory this turn drew on.
    ///
    /// The recalled text is prepended to what the model reads and is not part of
    /// what the member typed, so without this a turn quietly knows things the
    /// member cannot account for. A tip rather than a hidden detail: they can
    /// see that company memory is in play, and what, and turn the switch off.
    fn announce_recalled_memory(&self, hits: &[String]) {
        let _ = self
            .runtime
            .event_sender()
            .send(AgentStreamEvent::Tips(company_memory_tip(hits)));
    }

    /// Prepend the member's readable company memory to this turn's text.
    ///
    /// The engine has no prompt-hook pipeline of its own, so the injection
    /// happens here — the last point before the content becomes engine blocks.
    /// Without it the "recall my company memory in conversations" switch was
    /// true on the settings page and false in the product: the recall port was
    /// only ever consulted on the ACP path, and this is the default one.
    async fn with_recalled_memory(&self, content: &str, has_attachments: bool) -> String {
        // Never use a filename as a memory request or a search term.
        let (text, has_attachments) = content
            .rsplit_once(dream_core_common::constants::FILES_MARKER)
            .map_or((content, has_attachments), |(text, _)| (text.trim_end(), true));
        let query = text
            .rsplit_once("\n\n[SYSTEM NOTE: ")
            .filter(|(_, note)| {
                note.ends_with(']')
                    && (note.starts_with("Continue in this conversation.")
                        || note.starts_with("Stay in this conversation"))
            })
            .map_or(text, |(user_text, _)| user_text);
        let query = crate::capability::memory_recall::recall_subject(query);
        if query.is_empty() {
            return content.to_owned();
        }
        let normalized = query.to_ascii_lowercase();
        // A continuation has no new subject for either memory source.
        if matches!(
            normalized.trim().trim_end_matches(['。', '.', '！', '!']),
            "继续" | "请继续" | "重试" | "continue" | "please continue" | "retry"
        ) {
            return content.to_owned();
        }
        if [
            "只使用下面的材料",
            "只使用以下材料",
            "仅依据题面",
            "所有材料都在本条消息",
            "只读下列文件",
            "仅使用本条消息",
            "不需要记忆",
            "不要使用记忆",
            "不要参考记忆",
            "不要结合记忆",
            "不要结合之前的记忆",
            "不要参考之前的记忆",
            "不要调用记忆",
            "不要调取记忆",
            "不要召回记忆",
            "不使用记忆",
            "无需记忆",
            "do not use memory",
            "do not use saved memory",
            "don't use memory",
            "don't use saved memory",
            "use only the materials below",
            "use only the information in this message",
        ]
        .iter()
        .any(|scope| normalized.contains(scope))
        {
            return content.to_owned();
        }
        // Treat the supplied files as the source of truth. A topic match alone
        // (e.g. two candidates' interviews) does not authorize mixing in prior facts.
        if has_attachments
            && ![
                "结合记忆",
                "结合之前的记忆",
                "参考之前的记忆",
                "参考记忆",
                "使用记忆",
                "调用记忆",
                "调取记忆",
                "召回记忆",
                "记忆中",
                "记忆里",
                "之前记住",
                "use memory",
                "use my memory",
                "use saved memory",
                "from memory",
                "what you remember",
            ]
            .iter()
            .any(|hint| normalized.contains(hint))
        {
            return content.to_owned();
        }
        let saved = self.recall_saved_memory(query).await;
        let company = self.recall_company_memory(query).await;
        format!("{saved}{company}{content}")
    }

    /// The company-memory block for this turn, or an empty string.
    async fn recall_company_memory(&self, content: &str) -> String {
        let Some(memory) = self.memory.as_ref() else {
            return String::new();
        };
        match recall_hits(memory.recall.as_ref(), &memory.user_id, content).await {
            Recalled::Hits(hits) => {
                self.announce_recalled_memory(&hits);
                format_prefix(&hits)
            }
            Recalled::None => String::new(),
            Recalled::TimedOut => {
                warn!(
                    conversation_id = %self.runtime.conversation_id(),
                    "memory recall timed out; sending the turn without company memory"
                );
                String::new()
            }
        }
    }

    /// The assistant's own saved memories that this request mentions, or an empty string.
    ///
    /// Only a short index of recent memories is in the system prompt; this is what brings the
    /// rest in, by matching the request against each memory's name, description and index line.
    /// Bounded by a time budget like company recall: a lookup must never delay the turn.
    async fn recall_saved_memory(&self, content: &str) -> String {
        let Some(dir) = self.memory_dir.clone() else {
            return String::new();
        };
        let sent = self
            .saved_memory_sent
            .lock()
            .map(|guard| guard.clone())
            .unwrap_or_default();
        let query: String = content.chars().take(SAVED_MEMORY_QUERY_CHARS).collect();
        let timeout = engine_memory_lookup_timeout(&dir);
        let lookup = tokio::task::spawn_blocking(move || {
            let candidates = saved_memory_candidates(&dir, &query, &sent);
            (query, candidates)
        });
        let (query, candidates) = match tokio::time::timeout(timeout, lookup).await {
            Ok(Ok(found)) => found,
            Ok(Err(error)) => {
                warn!(
                    conversation_id = %self.runtime.conversation_id(),
                    error = %error,
                    "saved memory lookup failed; sending the turn without it"
                );
                return String::new();
            }
            Err(_) => {
                warn!(
                    conversation_id = %self.runtime.conversation_id(),
                    "saved memory lookup timed out; sending the turn without it"
                );
                return String::new();
            }
        };
        let recall = self.memory.as_ref().map(|memory| memory.recall.as_ref());
        let found = select_saved_memory(&query, candidates, recall).await;
        if found.is_empty() {
            return String::new();
        }
        if let Ok(mut sent) = self.saved_memory_sent.lock() {
            for memory in &found {
                sent.insert(memory.filename.clone(), memory.modified);
            }
        }
        self.announce_saved_memory(&found);
        format_engine_memory_prefix(&found)
    }

    /// Tell the person which of the assistant's saved memories this turn brought in.
    fn announce_saved_memory(&self, memories: &[RecalledMemory]) {
        let items = memories
            .iter()
            .map(|memory| format!("· {}", memory.name))
            .collect::<Vec<_>>()
            .join("\n");
        let _ = self.runtime.event_sender().send(AgentStreamEvent::Tips(TipsEventData {
            content: format!("Brought in {} saved memory item(s):\n{items}", memories.len()),
            tip_type: TipType::Info,
            code: Some("ENGINE_MEMORY_RECALLED".to_owned()),
            params: Some(serde_json::json!({ "count": memories.len(), "items": items })),
            supersedes_key: None,
        }));
    }

    pub async fn new(
        conversation_id: String,
        workspace: String,
        config_extra: DreamEngineResolvedConfig,
        resume_session: Option<Session>,
        call_guard: Option<Arc<dyn ToolCallGuard>>,
        memory: Option<TurnMemory>,
    ) -> Result<Self, AgentError> {
        let runtime = AgentRuntime::new(conversation_id.clone(), workspace.clone(), 128);
        let sink: Arc<dyn OutputSink> = Arc::new(BackendOutputSink::new(
            runtime.event_sender(),
            config_extra.model.clone(),
        ));
        let runtime_env = config_extra.runtime_env.clone();
        let image_input_override = config_extra.compat_overrides.image_input;
        let image_input_capability = image_input_override.unwrap_or_else(|| {
            resolve_image_input_capability(
                &config_extra.provider,
                config_extra.base_url.as_deref(),
                &config_extra.model,
            )
        });
        info!(
            conversation_id = %conversation_id,
            provider = %config_extra.provider,
            model = %config_extra.model,
            image_input_capability = ?image_input_capability,
            image_input_source = if image_input_override.is_some() { "provider_settings" } else { "catalog" },
            "Resolved image input capability for DreamEngine model"
        );
        let final_input_dump = config_extra
            .prompt_dump_dir
            .clone()
            .map(|dump_dir| DreamEngineFinalInputDumpContext {
                dump_dir,
                provider: config_extra.provider.clone(),
                model: config_extra.model.clone(),
                base_url: config_extra.base_url.clone(),
                system_prompt: config_extra.system_prompt.clone(),
                session_mode: config_extra.session_mode.clone(),
                skills: config_extra.skills.clone(),
                mcp_servers: config_extra.extra_mcp_servers.clone(),
                runtime_env: config_extra.runtime_env.clone(),
            });

        let cli_args = CliArgs {
            provider: Some(config_extra.provider.clone()),
            api_key: Some(config_extra.api_key.clone()),
            base_url: config_extra.base_url.clone(),
            model: Some(config_extra.model.clone()),
            max_tokens: None,
            // Never `None` here. The engine treats an absent budget as
            // "iterate forever" (`TurnTracker::limit_reached` can only fire on
            // `Some`), and the desktop never sets one — the `maxTurns` field
            // exists in the conversation config type but nothing writes it — so
            // every ordinary conversation ran unbounded. The tool-loop breakers
            // do not cover this: all of them, the cycle detector included, key
            // off *failing* tool calls, so a model that keeps making
            // successful-but-unproductive calls trips none of them and burns
            // tokens until the user notices and presses stop.
            max_turns: Some(turn_budget(config_extra.max_turns)),
            max_tool_call_malformed_turns: config_extra.max_tool_call_malformed_turns,
            max_tool_call_failure_turns: config_extra.max_tool_call_failure_turns,
            system_prompt: config_extra.system_prompt.clone(),
            profile: None,
            auto_approve: config_extra.session_mode.as_deref() == Some("yolo"),
            thinking: None,
            thinking_budget: None,
            project_dir: Some(PathBuf::from(&workspace)),
        };

        let mut config = resolve_engine_config(&cli_args)?;

        // C1-4 cost attribution: company-channel sessions carry
        // `x-dream-conversation-id` on every LLM request so the model proxy
        // can stamp usage rows with this conversation. None for personal
        // providers.
        config.extra_headers = config_extra.extra_headers.clone();

        apply_context_window_policy(&mut config, config_extra.context_window);

        // Backend-specific overrides
        config.bedrock = config_extra.bedrock_config;
        config.session.enabled = true;
        config.session.directory = config_extra.session_directory.to_string_lossy().into_owned();
        config.compat.image_input = Some(image_input_capability);
        // Lets dream's `ReadImage` tool turn images into text for a model that
        // cannot see them. Resolved by the factory from the user's configured
        // providers; `None` here means the tool will report images as
        // unreadable rather than let the agent guess.
        config.vision = config_extra.vision_model;
        // On-device OCR, tried before that delegate when the caller asks for
        // text. Free, exact and never leaves the machine, so a screenshot does
        // not cost a paid vision call. `None` restores the vision-only path.
        config.local_ocr = config_extra.local_ocr;
        // Why there is no delegate, when the factory knows a reason more
        // specific than "none configured" — today: the company's model
        // allowlist excluded every vision-capable model this user has. Without
        // it `ReadImage` tells them to add a vision model in Settings, which
        // for a policy refusal is both wrong and impossible to act on.
        let vision_unavailable_reason = config_extra.vision_unavailable_reason;

        if let Some(mode) = config_extra.compat_overrides.openai_api_mode {
            config.compat.transport.openai_api_mode = Some(mode);
        }
        if let Some(field) = config_extra.compat_overrides.max_tokens_field {
            config.compat.transport.max_tokens_field = Some(field);
        }
        if let Some(path) = config_extra.compat_overrides.api_path {
            config.compat.transport.api_path = Some(path);
        }

        if !config_extra.extra_mcp_servers.is_empty() {
            config.mcp.servers.extend(config_extra.extra_mcp_servers.clone());
        }

        let is_resume = resume_session.is_some();
        // What a resumed session already spent was reported when it was spent.
        let reported_usage = resume_session
            .as_ref()
            .map(|session| session.total_usage.clone())
            .unwrap_or_default();
        let provider_label = config.provider_label.clone();

        // A conversation running in a directory the app provisioned for it has no project of its own,
        // so what it learns about the person belongs to them, not to a folder that is discarded.
        let shared_memory = has_auto_workspace_structure(&workspace);
        let mut bootstrap = AgentBootstrap::new(config, &workspace, sink)
            .shared_memory(shared_memory)
            .host_skills(config_extra.host_skills)
            .runtime_env(runtime_env)
            .vision_unavailable_reason(vision_unavailable_reason);
        if let Some(session) = resume_session {
            info!(
                conversation_id = %conversation_id,
                session_id = %session.id,
                message_count = session.messages.len(),
                "Resuming DreamEngine session"
            );
            bootstrap = bootstrap.resume(session);
        }

        let result = bootstrap
            .build()
            .await
            .map_err(|e| AgentError::internal(format!("Agent bootstrap failed: {e}")))?;

        let mut engine = result.engine;
        if !is_resume && let Err(e) = engine.init_session(&provider_label, &workspace, Some(&conversation_id)) {
            error!(
                conversation_id = %conversation_id,
                error = %ErrorChain(&*e),
                "Failed to init session, continuing without persistence"
            );
        }

        let approval_manager = Arc::new(ToolApprovalManager::new());

        if let Some(mode_str) = &config_extra.session_mode {
            let mode = parse_session_mode(mode_str);
            approval_manager.set_mode(mode);
            info!(
                conversation_id = %conversation_id,
                session_mode = mode_str,
                "DreamEngine initial session mode applied"
            );
        }

        let confirmations = Arc::new(RwLock::new(Vec::new()));
        let protocol_sink = BackendProtocolSink::new(runtime.event_sender(), confirmations.clone());
        // Before the approval manager, because it is the thing approval cannot
        // override: see `manager::dream_engine::call_guard`.
        if let Some(guard) = call_guard {
            engine.set_tool_call_guard(guard);
        }
        engine.set_approval_manager(approval_manager.clone());
        let protocol_sink = Arc::new(protocol_sink);
        engine.set_protocol_writer(protocol_sink.clone());
        let ask_manager = Arc::new(AskUserManager::new());
        engine
            .registry_mut()
            .register(Box::new(AskUserTool::new(ask_manager.clone(), protocol_sink)));
        let slash_commands = engine
            .slash_command_list()
            .into_iter()
            .map(|(command, description)| SlashCommandItem {
                command,
                description,
                completion_behavior: None,
                empty_turn_tip_code: None,
                empty_turn_tip_params: None,
            })
            .collect();

        runtime.transition_to(ConversationStatus::Pending);
        let pending_input = engine.pending_input();

        Ok(Self {
            runtime,
            engine: Mutex::new(engine),
            slash_commands,
            mcp_managers: result.mcp_managers,
            approval_manager,
            ask_manager,
            memory,
            memory_dir: result.memory_dir,
            saved_memory_sent: StdMutex::new(HashMap::new()),
            confirmations,
            final_input_dump,
            cancel_notify: Arc::new(Notify::new()),
            turn_finished_notify: Arc::new(Notify::new()),
            pending_input,
            reported_usage: StdMutex::new(reported_usage),
        })
    }

    fn request_stop(&self, reason: Option<AgentKillReason>, operation: &'static str) -> bool {
        let was_running = self.runtime.status() == Some(ConversationStatus::Running);

        if let Ok(mut confs) = self.confirmations.write() {
            confs.clear();
        }

        if was_running {
            self.cancel_notify.notify_waiters();
        }

        info!(
            conversation_id = %self.runtime.conversation_id(),
            ?reason,
            was_running,
            operation,
            "DreamEngine stop signal requested"
        );

        was_running
    }

    fn dump_engine_final_input(&self, data: &SendMessageData) {
        let Some(context) = self.final_input_dump.as_ref() else {
            return;
        };

        let value = build_engine_final_input_dump_value(
            self.runtime.conversation_id(),
            self.runtime.workspace(),
            context,
            data,
        );
        let input = value.get("input").cloned().unwrap_or(Value::Null);
        let resolved_context = value.get("resolved_context").cloned().unwrap_or(Value::Null);

        match dump_agent_final_input(
            &context.dump_dir,
            AgentFinalInputDump {
                kind: "dream-final-input",
                backend: "dream",
                conversation_id: self.runtime.conversation_id(),
                session_id: None,
                msg_id: Some(data.msg_id.as_str()),
                turn_id: data.turn_id.as_deref(),
                input,
                resolved_context,
            },
        ) {
            Ok(path) => {
                debug!(
                    conversation_id = %self.runtime.conversation_id(),
                    msg_id = %data.msg_id,
                    path = %path.display(),
                    "DEV agent final input dump written"
                );
            }
            Err(error) => {
                warn!(
                    conversation_id = %self.runtime.conversation_id(),
                    msg_id = %data.msg_id,
                    error = %error,
                    "DEV agent final input dump failed"
                );
            }
        }
    }
}

/// What the session has spent since the totals in `reported`. The engine only
/// keeps running totals; anything that bills per turn needs the difference.
pub(crate) fn usage_since(total: &TokenUsage, reported: &TokenUsage) -> TokenUsage {
    TokenUsage {
        input_tokens: total.input_tokens.saturating_sub(reported.input_tokens),
        output_tokens: total.output_tokens.saturating_sub(reported.output_tokens),
        cache_creation_tokens: total
            .cache_creation_tokens
            .saturating_sub(reported.cache_creation_tokens),
        cache_read_tokens: total.cache_read_tokens.saturating_sub(reported.cache_read_tokens),
    }
}

/// Token counts in the renderer's terms.
///
/// ⚠️ **The two `input_tokens` mean opposite things.** The engine's
/// `TokenUsage::input_tokens` is the FULL provider input — cache reads and cache
/// writes included (see its doc comment). The renderer's field of the same name
/// means the input that cache did NOT cover, because that is what makes its
/// cache hit-rate (`cached_read / (cached_read + input)`) mean anything. Passing
/// the engine's number through unchanged double-counts the cached tokens and
/// reports a hit rate far below the truth, so the cached parts are subtracted.
fn usage_breakdown(usage: &TokenUsage) -> Value {
    // Saturating: a provider reporting cache figures larger than its own input
    // total would otherwise underflow into a huge number. Clamping to zero reads
    // as "all of it came from cache", the truthful reading of that report.
    let fresh_input = usage
        .input_tokens
        .saturating_sub(usage.cache_read_tokens)
        .saturating_sub(usage.cache_creation_tokens);

    serde_json::json!({
        "input_tokens": fresh_input,
        "output_tokens": usage.output_tokens,
        "cached_read_tokens": usage.cache_read_tokens,
        "cached_write_tokens": usage.cache_creation_tokens,
    })
}

/// Build the usage frame for one finished dream turn. Pure (FCIS core).
///
/// `usage` is the engine's running total for the **session**, which is what
/// `_meta` shows; the caller adds `_meta.turn` for this turn's own share.
///
/// `used` is context occupancy rather than the turn's own total: the indicator
/// answers "how much of the window is gone", and a per-turn sum would reset with
/// every message. `size` of 0 is the renderer's own encoding for "window
/// unknown", which is exactly what a configuration without one resolves to.
pub(crate) fn build_turn_usage_frame(context_usage: u64, context_window: u64, usage: Option<&TokenUsage>) -> Value {
    let Some(usage) = usage else {
        // No per-turn figures to report: a cancelled or failed turn produced no
        // `AgentResult`, and a between-turns snapshot has none either. Occupancy
        // still moved — the tokens were spent — so the headline is sent without
        // a breakdown rather than withheld entirely. `_meta` is omitted, not
        // zeroed: the renderer keeps the last breakdown it had, and zeros would
        // erase it.
        return serde_json::json!({
            "used": context_usage,
            "size": context_window,
        });
    };

    serde_json::json!({
        "used": context_usage,
        "size": context_window,
        "_meta": usage_breakdown(usage),
    })
}

/// The end-of-turn frame: [`build_turn_usage_frame`] plus `_meta.turn`, the
/// share of the totals not yet reported. `reported` advances to the new totals,
/// so a turn that ended without a result is picked up by the next one.
pub(crate) fn build_turn_end_usage_frame(
    context_usage: u64,
    context_window: u64,
    total: Option<&TokenUsage>,
    reported: &mut TokenUsage,
) -> Value {
    let mut frame = build_turn_usage_frame(context_usage, context_window, total);
    if let Some(total) = total {
        frame["_meta"]["turn"] = usage_breakdown(&usage_since(total, reported));
        *reported = total.clone();
    }
    frame
}

#[async_trait::async_trait]
impl IAgentTask for DreamEngineAgentManager {
    fn agent_type(&self) -> AgentType {
        AgentType::DreamEngine
    }

    fn conversation_id(&self) -> &str {
        self.runtime.conversation_id()
    }

    fn workspace(&self) -> &str {
        self.runtime.workspace()
    }

    fn status(&self) -> Option<ConversationStatus> {
        self.runtime.status()
    }

    fn last_activity_at(&self) -> TimestampMs {
        self.runtime.last_activity_at()
    }

    fn subscribe(&self) -> broadcast::Receiver<AgentStreamEvent> {
        self.runtime.subscribe()
    }

    /// The engine folds a message into a running turn at its next step
    /// boundary — see [`Self::deliver_midturn`].
    fn supports_midturn_delivery(&self) -> bool {
        true
    }

    async fn send_message(&self, data: SendMessageData) -> Result<(), AgentSendError> {
        let started_at = now_ms();
        info!(
            conversation_id = %self.runtime.conversation_id(),
            msg_id = %data.msg_id,
            turn_id = data.turn_id.as_deref().unwrap_or("none"),
            "DreamEngine send_message started"
        );
        self.runtime.bump_activity();
        self.runtime.reset_for_new_turn(ConversationStatus::Running);
        self.dump_engine_final_input(&data);

        // Keep attachment paths in the provider-independent history. Images
        // are loaded on demand by dream's ViewImage tool.
        debug!(
            attachment_count = data.files.len(),
            "Building structured DreamEngine content blocks"
        );
        // Company memory is prepended to what the engine sees, not to what was
        // persisted as the member's message — same contract as the ACP hook, so
        // the transcript still shows what they actually typed.
        let content = self.with_recalled_memory(&data.content, !data.files.is_empty()).await;
        let content_blocks = build_content_blocks(&content, &data.files);
        debug!(
            block_count = content_blocks.len(),
            "Built structured DreamEngine content blocks"
        );

        // One anchor for both history stores: the conversation-layer turn id
        // is stamped onto this turn's DB message rows (BackendTurnBound →
        // stream persistence, mirroring the codex reader) AND onto the
        // engine's session messages, so an at-turn fork can cut both at the
        // same point.
        let turn_anchor = data
            .turn_id
            .clone()
            .unwrap_or_else(|| format!("turn_{}", generate_short_id()));
        let _ = self
            .runtime
            .event_sender()
            .send(AgentStreamEvent::BackendTurnBound(turn_anchor.clone()));

        let mut engine = self.engine.lock().await;
        engine.set_next_turn_id(Some(turn_anchor));

        let result = tokio::select! {
            res = engine.run_with_blocks(content_blocks, &data.msg_id) => TurnOutcome::Completed(res),
            _ = self.cancel_notify.notified() => {
                info!(
                    conversation_id = %self.runtime.conversation_id(),
                    "DreamEngine engine.run() cancelled by stop signal"
                );
                engine.abort_current_turn("Tool execution canceled by user");
                TurnOutcome::Cancelled
            }
            // Last line of defence. The turn budget bounds how many times the
            // model may act; nothing bounded how long one attempt may hang, so
            // a stalled provider read left the turn running with the user
            // watching a spinner — observed at 183 minutes.
            _ = stalled_for(self.runtime.subscribe(), TURN_IDLE_LIMIT) => {
                warn!(
                    conversation_id = %self.runtime.conversation_id(),
                    idle_secs = TURN_IDLE_LIMIT.as_secs(),
                    "DreamEngine turn produced nothing for the idle limit; aborting"
                );
                engine.abort_current_turn("Turn stalled with no output");
                TurnOutcome::TimedOut
            }
        };

        let elapsed_ms = now_ms() - started_at;
        self.runtime.bump_activity();

        let send_result = match result {
            // The engine reports an exhausted turn budget as a *successful*
            // run with `StopReason::MaxTurns` and an English line on the
            // output stream. Surface it as the structured, localized error it
            // actually is, so it reads the same as the wall-clock stop below
            // instead of arriving as untranslated prose.
            TurnOutcome::Completed(Ok(run_result)) if run_result.stop_reason == StopReason::MaxTurns => {
                warn!(
                    conversation_id = %self.runtime.conversation_id(),
                    elapsed_ms,
                    turns = run_result.turns,
                    "DreamEngine turn stopped at the turn budget"
                );
                self.emit_turn_usage(&engine, Some(&run_result));
                let send_error = turn_limit_send_error(format!(
                    "Stopped after {} agentic turns without converging.",
                    run_result.turns
                ));
                self.runtime.emit_error_data(send_error.stream_error().clone());
                Err(send_error)
            }
            TurnOutcome::Completed(Ok(run_result)) => {
                info!(
                    conversation_id = %self.runtime.conversation_id(),
                    elapsed_ms,
                    "DreamEngine engine.run() completed, emitting Finish"
                );
                // BEFORE the Finish: the relay stops forwarding a turn once it
                // sees Finish, so a usage frame emitted after it is dropped.
                self.emit_turn_usage(&engine, Some(&run_result));
                self.runtime.emit_finish(None);
                Ok(())
            }
            TurnOutcome::TimedOut => {
                // Same accounting as the cancel and error branches: whatever
                // the stalled turn already spent is spent.
                self.emit_turn_usage(&engine, None);
                let send_error = turn_limit_send_error(format!(
                    "Stopped after producing nothing for {} minutes.",
                    TURN_IDLE_LIMIT.as_secs() / 60
                ));
                self.runtime.emit_error_data(send_error.stream_error().clone());
                Err(send_error)
            }
            TurnOutcome::Completed(Err(e)) => {
                let summary = engine_runtime_error_summary(&e);
                error!(
                    conversation_id = %self.runtime.conversation_id(),
                    elapsed_ms,
                    error = %ErrorChain(&e),
                    "DreamEngine engine.run() failed, emitting Error"
                );
                error!(
                    target: "dream_feedback_diagnostics",
                    diagnostic_event = "feedback.runtime.dream_engine_error",
                    conversation_id = %self.runtime.conversation_id(),
                    msg_id = %data.msg_id,
                    turn_id = data.turn_id.as_deref().unwrap_or("none"),
                    elapsed_ms,
                    error_kind = summary.kind,
                    provider_error_class = summary.provider_error_class,
                    http_status = summary.http_status,
                    failure_count = summary.failure_count,
                    failure_limit = summary.failure_limit,
                    "feedback.runtime.dream_engine_error"
                );
                // Occupancy without a breakdown: the turn produced no
                // `AgentResult`, but the tokens it burned before failing are
                // gone all the same, and an indicator frozen at the previous
                // number reads as "that attempt was free".
                self.emit_turn_usage(&engine, None);
                let send_error = engine_error_to_send_error(&e);
                self.runtime.emit_error_data(send_error.stream_error().clone());
                Err(send_error)
            }
            TurnOutcome::Cancelled => {
                // Cancelled mid-turn. Same reasoning as the error branch: the
                // work already sent to the provider was paid for.
                self.emit_turn_usage(&engine, None);
                self.runtime.emit_finish(None);
                Ok(())
            }
        };
        self.turn_finished_notify.notify_waiters();
        send_result
    }

    async fn cancel(&self) -> Result<(), AgentError> {
        self.request_stop(None, "cancel");
        Ok(())
    }

    fn kill(&self, reason: Option<AgentKillReason>) -> Result<(), AgentError> {
        self.request_stop(reason, "kill");
        self.schedule_mcp_shutdown();
        Ok(())
    }
}

impl DreamEngineAgentManager {
    /// Report the turn's token usage, so the context indicator has something to
    /// show for a dream conversation.
    ///
    /// It had nothing: the only emitter that carries token counts
    /// (`BackendOutputSink::emit_stream_end`) is called exclusively by
    /// `dream-engine-cli` after its own `engine.run()` returns. This path runs
    /// the same engine in-process and converged the turn with
    /// `emit_finish(None)` alone, discarding the `AgentResult` — so the frontend
    /// received a `finish` frame carrying nothing but `session_id` and left the
    /// meter blank, while the engine had the numbers all along.
    ///
    /// Emitted as `AcpContextUsage` rather than as fields on `Finish`. The name
    /// is historical (`broadcast_usage_frame` in `session_agent.rs` says it
    /// "fires for every backend"); the shape `{used, size, _meta}` is the one
    /// the renderer already reads, and unlike `Finish` it can carry a context
    /// WINDOW — which is what turns a raw token count into the percentage the
    /// indicator exists to show.
    ///
    /// ⚠️ `TokenUsage::input_tokens` from the engine is the **full** provider
    /// input, cache reads and cache writes included (see its doc comment). The
    /// renderer's `input_tokens` means the opposite — the fresh input that cache
    /// did NOT cover — because that is what makes a cache hit-rate meaningful
    /// (`cached_read / (cached_read + input)`). Passing the engine's value
    /// through unchanged would double-count the cached tokens and report a hit
    /// rate far below the truth, so the cached parts are subtracted here.
    /// The context snapshot for `GET /api/conversations/:id/usage`.
    ///
    /// Without this the dispatch in `agent_task.rs` returned `None` for this
    /// variant, so the endpoint answered `used: null` for every dream
    /// conversation — and the renderer's hydrate-from-snapshot path (the one
    /// that covers a fresh install, a second machine, or a failed write-back)
    /// had nothing to read. It was one unwritten match arm, not a missing
    /// persistence layer.
    ///
    /// No `_meta`: a snapshot is not a turn, and the last turn's breakdown is
    /// not retained. The live frame carries the breakdown; this carries the
    /// headline the indicator needs to render at all.
    ///
    /// `try_lock` rather than `lock`: the engine mutex is held for the whole
    /// duration of a turn, which can be minutes. Blocking an HTTP handler behind
    /// that to fetch a number the live stream is already delivering would trade
    /// a missing figure for a hung request.
    pub fn context_usage_snapshot(&self) -> Option<Value> {
        let engine = self.engine.try_lock().ok()?;
        let status = engine.context_status();
        // Nothing has been counted yet — the conversation has not run a turn.
        // `None` keeps the endpoint's "no usage" answer rather than reporting a
        // window with zero used, which would render as a real 0% reading.
        if status.context_usage == 0 {
            return None;
        }
        Some(build_turn_usage_frame(
            status.context_usage,
            status.context_window,
            None,
        ))
    }

    fn emit_turn_usage(&self, engine: &AgentEngine, result: Option<&AgentResult>) {
        let status = engine.context_status();
        let usage = result.map(|r| &r.usage);
        let frame = {
            let mut reported = self.reported_usage.lock().unwrap_or_else(PoisonError::into_inner);
            build_turn_end_usage_frame(status.context_usage, status.context_window, usage, &mut reported)
        };

        debug!(
            conversation_id = %self.runtime.conversation_id(),
            context_usage = status.context_usage,
            context_window = status.context_window,
            input_tokens = usage.map(|u| u.input_tokens),
            output_tokens = usage.map(|u| u.output_tokens),
            cache_read = usage.map(|u| u.cache_read_tokens),
            cache_write = usage.map(|u| u.cache_creation_tokens),
            "DreamEngine turn usage reported"
        );

        self.runtime.emit(AgentStreamEvent::AcpContextUsage(frame));
    }

    pub fn kill_and_wait(&self, reason: Option<AgentKillReason>) -> Pin<Box<dyn Future<Output = ()> + Send>> {
        let was_running = self.request_stop(reason, "kill");
        let turn_finished_notify = Arc::clone(&self.turn_finished_notify);
        let runtime = self.runtime.clone();
        let conversation_id = self.runtime.conversation_id().to_owned();
        let managers = self.mcp_managers.clone();

        Box::pin(async move {
            if was_running
                && timeout(Duration::from_secs(5), async {
                    while runtime.status() == Some(ConversationStatus::Running) {
                        turn_finished_notify.notified().await;
                    }
                })
                .await
                .is_err()
            {
                warn!(
                    conversation_id,
                    "Timed out waiting for the DreamEngine turn to finish after kill"
                );
            }
            for manager in managers {
                manager.shutdown().await;
            }
        })
    }
}

/// DreamEngine-specific operations reached through `AgentInstance::DreamEngine(..)`
/// matches in the routes + services.
impl DreamEngineAgentManager {
    /// Hand a message to the turn that is running right now.
    ///
    /// The engine picks it up before its next model request — after the tool
    /// call in flight, or, if the model was already writing its final answer,
    /// by taking one more step to answer this too. Nothing here waits on the
    /// engine lock: the running turn holds it until it ends.
    ///
    /// When no turn is running the engine's inbox refuses the message; that
    /// comes back as the "no active turn to steer" rejection, which the
    /// conversation layer answers by opening a new turn for it.
    pub async fn deliver_midturn(&self, data: SendMessageData) -> Result<(), AgentSendError> {
        let content = self.with_recalled_memory(&data.content, !data.files.is_empty()).await;
        let content_blocks = build_content_blocks(&content, &data.files);
        if self.pending_input.push(content_blocks) {
            self.runtime.bump_activity();
            info!(
                conversation_id = %self.runtime.conversation_id(),
                msg_id = %data.msg_id,
                "DreamEngine mid-turn message queued for the running turn"
            );
            Ok(())
        } else {
            info!(
                conversation_id = %self.runtime.conversation_id(),
                msg_id = %data.msg_id,
                "DreamEngine mid-turn message refused: the turn already ended"
            );
            Err(AgentSendError::from_agent_error(AgentError::BadRequest(
                MIDTURN_TURN_ENDED.into(),
            )))
        }
    }

    pub fn confirm(&self, _msg_id: &str, call_id: &str, data: Value, always_allow: bool) -> Result<(), AgentError> {
        if let Ok(mut confs) = self.confirmations.write() {
            confs.retain(|c| c.call_id != call_id);
        }

        let value = data.get("value").and_then(|v| v.as_str()).unwrap_or("cancel");

        let is_cancel = value == "cancel";

        debug!(
            conversation_id = %self.runtime.conversation_id(),
            call_id,
            value,
            always_allow,
            "DreamEngine confirm"
        );

        if is_cancel {
            self.approval_manager.resolve(
                call_id,
                ToolApprovalResult::Denied {
                    reason: "User denied the tool request".into(),
                },
            );
        } else {
            let scope = if always_allow {
                ApprovalScope::Always
            } else {
                ApprovalScope::Once
            };
            self.approval_manager.approve(call_id, scope);
        }
        Ok(())
    }

    /// Answer a question raised by the `AskUserQuestion` tool. `answers: None`
    /// means the user dismissed the dialog.
    pub fn answer_ask(
        &self,
        request_id: &str,
        answers: Option<Vec<dream_core_api_types::AskQuestionAnswer>>,
    ) -> Result<(), AgentError> {
        if let Ok(mut confs) = self.confirmations.write() {
            confs.retain(|c| c.call_id != request_id);
        }
        let declined = answers.is_none();
        let outcome = match answers {
            Some(list) => AskUserOutcome::Answered(
                list.into_iter()
                    .map(|a| AskAnswer {
                        question: a.question,
                        labels: a.labels,
                    })
                    .collect(),
            ),
            None => AskUserOutcome::Declined,
        };
        if !self.ask_manager.resolve(request_id, outcome) {
            warn!(
                conversation_id = %self.runtime.conversation_id(),
                request_id,
                "DreamEngine ask answer for a question that is no longer pending"
            );
            return Err(AgentError::BadRequest(
                "This question is no longer waiting for an answer".into(),
            ));
        }
        info!(
            conversation_id = %self.runtime.conversation_id(),
            request_id,
            declined,
            "DreamEngine ask answered"
        );
        Ok(())
    }

    pub fn get_confirmations(&self) -> Vec<Confirmation> {
        self.confirmations.read().map(|c| c.clone()).unwrap_or_default()
    }

    pub fn check_approval(&self, action: &str, _command_type: Option<&str>) -> bool {
        self.approval_manager.is_auto_approved(action)
    }

    pub async fn mode(&self) -> Result<AgentModeResponse, AgentError> {
        Ok(AgentModeResponse {
            mode: self.approval_manager.current_mode(),
            initialized: true,
        })
    }

    pub async fn set_mode(&self, mode: &str) -> Result<(), AgentError> {
        let prev = self.approval_manager.current_mode();
        self.approval_manager.set_mode(parse_session_mode(mode));
        info!(
            conversation_id = %self.runtime.conversation_id(),
            from = prev,
            to = mode,
            "DreamEngine session mode switched"
        );
        Ok(())
    }

    pub async fn config_options(&self) -> Result<GetConfigOptionsResponse, AgentError> {
        Ok(GetConfigOptionsResponse {
            config_options: vec![dream_engine_mode_config_option(self.approval_manager.current_mode())],
        })
    }

    pub async fn set_config_option(&self, option_id: &str, value: &str) -> Result<SetConfigOptionResponse, AgentError> {
        let option_id = option_id.trim();
        let value = value.trim();

        if option_id != DREAM_ENGINE_MODE_OPTION_ID {
            return Err(AgentError::bad_request(format!(
                "Config option '{option_id}' is not available"
            )));
        }
        if !is_dream_engine_session_mode(value) {
            return Err(AgentError::bad_request(format!(
                "Value '{value}' is not selectable for config option '{option_id}'"
            )));
        }

        self.set_mode(value).await?;
        Ok(SetConfigOptionResponse {
            confirmation: ConfigOptionConfirmation::Observed,
            config_options: Some(self.config_options().await?.config_options),
        })
    }

    pub async fn get_slash_commands(&self) -> Result<Vec<SlashCommandItem>, AgentError> {
        Ok(self.slash_commands.clone())
    }
}

const DREAM_ENGINE_MODE_OPTION_ID: &str = "mode";

fn is_dream_engine_session_mode(s: &str) -> bool {
    matches!(s, "default" | "auto_edit" | "yolo")
}

fn dream_engine_mode_config_option(current_value: String) -> AcpConfigOptionDto {
    AcpConfigOptionDto {
        id: DREAM_ENGINE_MODE_OPTION_ID.to_owned(),
        name: Some("Mode".to_owned()),
        label: None,
        description: None,
        category: Some("mode".to_owned()),
        option_type: "select".to_owned(),
        current_value: Some(current_value),
        options: vec![
            dream_engine_mode_select_option("default", "Default"),
            dream_engine_mode_select_option("auto_edit", "Auto Edit"),
            dream_engine_mode_select_option("yolo", "YOLO"),
        ],
    }
}

fn dream_engine_mode_select_option(value: &str, name: &str) -> AcpConfigSelectOptionDto {
    AcpConfigSelectOptionDto {
        value: value.to_owned(),
        name: Some(name.to_owned()),
        label: None,
        description: None,
    }
}

fn parse_session_mode(s: &str) -> SessionMode {
    match s {
        "auto_edit" => SessionMode::AutoEdit,
        "yolo" => SessionMode::Yolo,
        _ => SessionMode::Default,
    }
}

#[cfg(test)]
#[path = "agent_test.rs"]
mod agent_test;
