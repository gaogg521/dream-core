use std::sync::Arc;

use async_trait::async_trait;
use dashmap::DashMap;
use dream_core_common::{
    AgentKillReason, AgentType, ConversationStatus, ErrorChain, OnConversationDelete, ProviderWithModel, TimestampMs,
    now_ms,
};
use futures_util::future::{BoxFuture, join_all};
use tokio::sync::OnceCell;
use tracing::{debug, info};

use crate::active_lease::ActiveLeaseRegistry;
use crate::agent_task::AgentInstance;
use crate::error::AgentError;
use crate::runtime_token::{RuntimeTokenScope, RuntimeTokenService, TEAM_RUNTIME_TOKEN_SESSION_GENERATION};
use crate::types::{BuildTaskOptions, RUNTIME_TOKEN_ENV, RuntimeCapabilities};

/// Factory function that creates an [`AgentInstance`] from build options.
///
/// Async so the factory can do real I/O (spawn a CLI process, negotiate the
/// ACP initialize handshake, etc.) without needing to `block_on` inside the
/// `IWorkerTaskManager` call site. Returning `BoxFuture` keeps the trait
/// object-safe for DI.
pub type AgentFactory =
    Arc<dyn Fn(BuildTaskOptions) -> BoxFuture<'static, Result<AgentInstance, AgentError>> + Send + Sync>;

/// Manages the lifecycle of active Agent tasks.
///
/// Each conversation has at most one active task (keyed by conversation ID).
/// The trait is object-safe for dependency injection.
#[async_trait]
pub trait IWorkerTaskManager: Send + Sync {
    /// Get an existing task by conversation ID.
    fn get_task(&self, conversation_id: &str) -> Option<AgentInstance>;

    /// Get an existing task or build a new one if none exists.
    ///
    /// Concurrent callers with the same `conversation_id` block on a shared
    /// [`OnceCell`] so the factory runs at most once per conversation —
    /// avoiding the race where two concurrent HTTP requests (e.g.
    /// `/messages` + `/runtime/ensure`) would each spawn their own CLI process and
    /// ACP connection, with one of them leaking.
    async fn get_or_build_task(
        &self,
        conversation_id: &str,
        options: BuildTaskOptions,
    ) -> Result<AgentInstance, AgentError>;

    /// Kill and remove a task.
    fn kill(&self, conversation_id: &str, reason: Option<AgentKillReason>) -> Result<(), AgentError>;

    /// Kill a task and return a future that resolves when the process has terminated.
    fn kill_and_wait(
        &self,
        conversation_id: &str,
        reason: Option<AgentKillReason>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>;

    /// Kill, remove, and wait for all active tasks to stop.
    async fn clear(&self);

    /// Number of active tasks (useful for diagnostics).
    fn active_count(&self) -> usize;

    /// Conversation IDs for active tasks, used by callers that need to apply
    /// owner-aware filtering outside the task manager.
    fn active_conversation_ids(&self) -> Vec<String> {
        Vec::new()
    }

    /// Collect tasks eligible for idle cleanup.
    ///
    /// Returns conversation IDs of tasks that:
    /// - are ACP or DreamEngine agents
    /// - have `status == None` or `status == Some(Finished)`
    /// - have been idle longer than `idle_threshold_ms`
    /// - are not protected by an active foreground lease
    fn collect_idle(&self, idle_threshold_ms: TimestampMs) -> Vec<String>;
}

#[derive(Clone)]
struct ManagedAgentTask {
    agent: AgentInstance,
    runtime_capabilities: RuntimeCapabilities,
    model: Option<ProviderWithModel>,
}

/// Per-conversation slot: an [`OnceCell`] that the first concurrent caller
/// initialises by running the factory, and that every subsequent caller
/// awaits. Failed initialisations leave the cell empty so the next caller
/// may retry; the slot itself is only removed on `kill` / `clear`.
type TaskSlot = Arc<OnceCell<ManagedAgentTask>>;

/// Default implementation of [`IWorkerTaskManager`] using a concurrent hash map.
pub struct WorkerTaskManagerImpl {
    tasks: Arc<DashMap<String, TaskSlot>>,
    build_locks: Arc<DashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    factory: AgentFactory,
    active_leases: Arc<ActiveLeaseRegistry>,
    runtime_token_service: Option<Arc<RuntimeTokenService>>,
}

impl WorkerTaskManagerImpl {
    fn clone_shared(&self) -> Self {
        Self {
            tasks: self.tasks.clone(),
            build_locks: self.build_locks.clone(),
            factory: self.factory.clone(),
            active_leases: self.active_leases.clone(),
            runtime_token_service: self.runtime_token_service.clone(),
        }
    }

    pub fn new(factory: AgentFactory) -> Self {
        Self::new_with_active_leases(factory, Arc::new(ActiveLeaseRegistry::new()))
    }

    pub fn new_with_active_leases(factory: AgentFactory, active_leases: Arc<ActiveLeaseRegistry>) -> Self {
        Self {
            tasks: Arc::new(DashMap::new()),
            build_locks: Arc::new(DashMap::new()),
            factory,
            active_leases,
            runtime_token_service: None,
        }
    }

    pub fn with_runtime_token_service(mut self, runtime_token_service: Arc<RuntimeTokenService>) -> Self {
        self.runtime_token_service = Some(runtime_token_service);
        self
    }

    /// Look up a fully-initialised instance by conversation id.
    fn initialised_instance(&self, conversation_id: &str) -> Option<AgentInstance> {
        self.tasks
            .get(conversation_id)
            .and_then(|slot| slot.get().map(|managed| managed.agent.clone()))
    }

    fn initialised_managed_task(&self, conversation_id: &str) -> Option<ManagedAgentTask> {
        self.tasks.get(conversation_id).and_then(|slot| slot.get().cloned())
    }

    fn invalidate_runtime_tokens(&self, conversation_id: &str) {
        if let Some(service) = &self.runtime_token_service {
            service.invalidate_conversation_id(conversation_id);
        }
    }

    fn refresh_runtime_token_for_new_task(&self, options: &mut BuildTaskOptions) {
        let Some(service) = &self.runtime_token_service else {
            return;
        };
        // Helper scope for every conversation; team scopes only when team-bound.
        let mut scopes = vec![RuntimeTokenScope::ConversationHelper];
        if options.context.team.is_some() {
            scopes.extend([RuntimeTokenScope::TeamContext, RuntimeTokenScope::TeamCall]);
        }
        let issue = service.issue(
            options.context.conversation.user_id.clone(),
            options.context.conversation.conversation_id.clone(),
            TEAM_RUNTIME_TOKEN_SESSION_GENERATION,
            scopes,
        );
        options.context.runtime_env.retain(|(key, _)| key != RUNTIME_TOKEN_ENV);
        options
            .context
            .runtime_env
            .push((RUNTIME_TOKEN_ENV.to_owned(), issue.token));
    }
}

impl WorkerTaskManagerImpl {
    fn lifecycle_gate(&self, conversation_id: &str) -> Arc<tokio::sync::Mutex<()>> {
        self.build_locks
            .entry(conversation_id.to_owned())
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
            .clone()
    }

    fn remove_and_wait(
        &self,
        conversation_id: &str,
        reason: Option<AgentKillReason>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> {
        if let Some((id, slot)) = self.tasks.remove(conversation_id) {
            self.invalidate_runtime_tokens(&id);
            let agent_type = slot.get().map(|managed| managed.agent.agent_type());
            if matches!(reason, Some(AgentKillReason::IdleTimeout)) {
                info!(
                    conversation_id = %id,
                    ?agent_type,
                    reason = %"IdleTimeout",
                    "Idle kill: task removed from manager"
                );
            } else {
                info!(conversation_id = %id, ?reason, "Killing agent task (awaitable)");
            }
            if let Some(managed) = slot.get() {
                return managed.agent.kill_and_wait(reason);
            }
            return Box::pin(async move {
                match slot
                    .get_or_try_init(|| async { Err(AgentError::internal("task slot removed before initialization")) })
                    .await
                {
                    Ok(managed) => managed.agent.clone().kill_and_wait(reason).await,
                    Err(error) => {
                        debug!(
                            conversation_id = %id,
                            ?reason,
                            error = %ErrorChain(&error),
                            "Kill requested for task slot that did not finish initialization"
                        );
                    }
                }
            });
        }
        Box::pin(std::future::ready(()))
    }
}

#[async_trait]
impl IWorkerTaskManager for WorkerTaskManagerImpl {
    fn get_task(&self, conversation_id: &str) -> Option<AgentInstance> {
        self.initialised_instance(conversation_id)
    }

    async fn get_or_build_task(
        &self,
        conversation_id: &str,
        mut options: BuildTaskOptions,
    ) -> Result<AgentInstance, AgentError> {
        // Retain a stable per-conversation gate across slot replacement. A
        // second ensure request must not start a new generation while the
        // first request is still closing the previous MCP transports.
        let gate = self.lifecycle_gate(conversation_id);
        let _build_guard = gate.lock().await;
        let model = (options.context.agent_type() == AgentType::DreamEngine).then(|| options.context.model.clone());
        if let Some(existing) = self.initialised_managed_task(conversation_id) {
            let model_changed = options.apply_model_selection && model.is_some() && existing.model != model;
            let capabilities_changed = !existing.runtime_capabilities.satisfies(&options.runtime_capabilities);
            if model_changed || capabilities_changed {
                info!(
                    conversation_id,
                    model_changed, capabilities_changed, "Rebuilding agent task"
                );
                let reason = capabilities_changed.then_some(AgentKillReason::RuntimeCapabilityChanged);
                self.remove_and_wait(conversation_id, reason).await;
                self.refresh_runtime_token_for_new_task(&mut options);
            }
        }

        // Atomically obtain the per-conversation slot. `DashMap::entry` is
        // synchronous and side-effect-free — only an empty OnceCell is
        // allocated on the miss path, so concurrent callers for the same id
        // all end up holding the same `Arc<OnceCell>`.
        let slot: TaskSlot = self
            .tasks
            .entry(conversation_id.to_owned())
            .or_insert_with(|| Arc::new(OnceCell::new()))
            .clone();

        // `OnceCell::get_or_try_init` serialises concurrent initialisers:
        // the first caller to reach it runs the factory, every other caller
        // awaits the same future and ends up with the same instance. On
        // failure the cell stays empty so a later caller can retry.
        let factory = self.factory.clone();
        let runtime_capabilities = options.runtime_capabilities.clone();
        let managed = slot
            .get_or_try_init(|| async move {
                let agent = factory(options).await?;
                Ok::<ManagedAgentTask, AgentError>(ManagedAgentTask {
                    agent,
                    runtime_capabilities,
                    model,
                })
            })
            .await?;
        Ok(managed.agent.clone())
    }

    fn kill(&self, conversation_id: &str, reason: Option<AgentKillReason>) -> Result<(), AgentError> {
        let gate = self.lifecycle_gate(conversation_id);
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            match gate.clone().try_lock_owned() {
                Ok(guard) => {
                    let wait = self.remove_and_wait(conversation_id, reason);
                    handle.spawn(async move {
                        let _guard = guard;
                        wait.await;
                    });
                }
                Err(_) => {
                    handle.spawn(self.kill_and_wait(conversation_id, reason));
                }
            }
        } else if let Some((id, slot)) = self.tasks.remove(conversation_id) {
            // Offline callers cannot own an asynchronously initialized runtime.
            self.invalidate_runtime_tokens(&id);
            if let Some(managed) = slot.get() {
                managed.agent.kill(reason)?;
            }
        }
        Ok(())
    }

    fn kill_and_wait(
        &self,
        conversation_id: &str,
        reason: Option<AgentKillReason>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> {
        let gate = self.lifecycle_gate(conversation_id);
        let manager = self.clone_shared();
        let id = conversation_id.to_owned();
        Box::pin(async move {
            let _guard = gate.lock().await;
            manager.remove_and_wait(&id, reason).await;
        })
    }

    async fn clear(&self) {
        let keys: Vec<String> = self.tasks.iter().map(|r| r.key().clone()).collect();
        join_all(keys.iter().map(|id| self.kill_and_wait(id, None))).await;
    }

    fn active_count(&self) -> usize {
        self.tasks.iter().filter(|entry| entry.value().get().is_some()).count()
    }

    fn active_conversation_ids(&self) -> Vec<String> {
        self.tasks
            .iter()
            .filter_map(|entry| entry.value().get().map(|_| entry.key().clone()))
            .collect()
    }

    fn collect_idle(&self, idle_threshold_ms: TimestampMs) -> Vec<String> {
        let now = now_ms();
        self.tasks
            .iter()
            .filter_map(|entry| {
                let agent = &entry.value().get()?.agent;
                let agent_type = agent.agent_type();
                let status = agent.status();
                let last_activity_at = agent.last_activity_at();
                let idle_ms = now.saturating_sub(last_activity_at);

                let idle_status = matches!(status, None | Some(ConversationStatus::Finished))
                    || (agent_type == AgentType::DreamEngine && status == Some(ConversationStatus::Pending));
                if !matches!(agent_type, AgentType::Acp | AgentType::DreamEngine)
                    || !idle_status
                    || idle_ms <= idle_threshold_ms
                {
                    return None;
                }

                // A live background container (workflow / background bash /
                // background subagent) outlives its turn with status=Finished
                // and emits no mid-flight frames, so idle_ms alone misreads a
                // busy agent as idle. Killing it orphans the work and drops the
                // CLI's completion report. Protection is logged at info: this
                // fires at most once per scan per agent and is exactly what a
                // production "background task vanished" report needs.
                let live_background_tasks = agent.live_background_tasks();
                if live_background_tasks > 0 {
                    info!(
                        conversation_id = %entry.key(),
                        ?status,
                        idle_ms,
                        live_background_tasks,
                        reason = %"LiveBackgroundTask",
                        "Idle scan: live background task protects idle agent"
                    );
                    return None;
                }

                if let Some(expires_at) = self.active_leases.active_until(entry.key()) {
                    debug!(
                        conversation_id = %entry.key(),
                        ?status,
                        idle_ms,
                        lease_expires_in_ms = expires_at.saturating_sub(now),
                        reason = %"ActiveLease",
                        "Idle scan: active lease protects idle agent"
                    );
                    return None;
                }

                let idle_class = if status == Some(ConversationStatus::Finished) {
                    "Finished"
                } else {
                    "WarmupOnly"
                };
                info!(
                    conversation_id = %entry.key(),
                    ?agent_type,
                    ?status,
                    idle_ms,
                    threshold_ms = idle_threshold_ms,
                    idle_class = %idle_class,
                    reason = %"IdleTimeout",
                    "Idle scan: selected idle agent"
                );
                Some(entry.key().clone())
            })
            .collect()
    }
}

/// Wired up by `dream-app` so deleting a conversation tears down its
/// agent process. Without this hook, ACP/dream subprocesses keep
/// streaming events for a `conversation_id` whose DB row is already gone
/// (Sentry ELECTRON-1BD).
#[async_trait]
impl OnConversationDelete for WorkerTaskManagerImpl {
    async fn on_conversation_deleted(&self, _user_id: &str, conversation_id: &str) {
        self.kill_and_wait(conversation_id, Some(AgentKillReason::ConversationDeleted))
            .await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_task::{IAgentTask, IMockAgent};
    use crate::protocol::events::AgentStreamEvent;
    use crate::runtime_token::RuntimeTokenError;
    use crate::session_context::{
        AcpSessionBuildContext, AgentSessionContext, AgentSessionKind, ConversationContext, WorkspaceContext,
    };
    use crate::types::{CONVERSATION_RUNTIME_CONTEXT_VERSION, SendMessageData};
    use dream_core_common::{AgentKillReason, AgentType, ConversationStatus, ProviderWithModel};
    use futures_util::FutureExt;
    use std::sync::atomic::{AtomicI64, Ordering};
    use tokio::sync::broadcast;

    /// A minimal mock agent for testing task manager logic. Lives behind
    /// the `AgentInstance::Mock` trait-object variant so we don't have to
    /// stand up a real `AcpAgentManager` just to exercise lifecycle
    /// dispatch.
    struct MockAgent {
        agent_type: AgentType,
        conversation_id: String,
        workspace: String,
        status: Option<ConversationStatus>,
        last_activity: AtomicI64,
        live_background_tasks: usize,
        killed: Arc<std::sync::atomic::AtomicUsize>,
        kill_barrier: Option<(Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>)>,
        event_tx: broadcast::Sender<AgentStreamEvent>,
    }

    impl MockAgent {
        fn new(conversation_id: &str, status: Option<ConversationStatus>) -> Self {
            let (event_tx, _) = broadcast::channel(16);
            Self {
                agent_type: AgentType::Acp,
                conversation_id: conversation_id.to_owned(),
                workspace: "/tmp/test".to_owned(),
                status,
                last_activity: AtomicI64::new(now_ms()),
                live_background_tasks: 0,
                killed: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
                kill_barrier: None,
                event_tx,
            }
        }

        fn with_kill_counter(mut self, killed: Arc<std::sync::atomic::AtomicUsize>) -> Self {
            self.killed = killed;
            self
        }

        fn with_agent_type(mut self, t: AgentType) -> Self {
            self.agent_type = t;
            self
        }

        fn with_last_activity(mut self, ts: TimestampMs) -> Self {
            self.last_activity = AtomicI64::new(ts);
            self
        }

        fn with_live_background_tasks(mut self, count: usize) -> Self {
            self.live_background_tasks = count;
            self
        }
    }

    #[async_trait::async_trait]
    impl IAgentTask for MockAgent {
        fn agent_type(&self) -> AgentType {
            self.agent_type
        }
        fn conversation_id(&self) -> &str {
            &self.conversation_id
        }
        fn workspace(&self) -> &str {
            &self.workspace
        }
        fn status(&self) -> Option<ConversationStatus> {
            self.status
        }
        fn last_activity_at(&self) -> TimestampMs {
            self.last_activity.load(Ordering::Relaxed)
        }
        fn live_background_tasks(&self) -> usize {
            self.live_background_tasks
        }
        fn subscribe(&self) -> broadcast::Receiver<AgentStreamEvent> {
            self.event_tx.subscribe()
        }
        async fn send_message(
            &self,
            _data: SendMessageData,
        ) -> Result<(), crate::protocol::send_error::AgentSendError> {
            Ok(())
        }
        async fn cancel(&self) -> Result<(), AgentError> {
            Ok(())
        }
        fn kill(&self, _reason: Option<AgentKillReason>) -> Result<(), AgentError> {
            self.killed.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }

    impl IMockAgent for MockAgent {
        fn kill_and_wait(
            &self,
            reason: Option<AgentKillReason>,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> {
            let _ = self.kill(reason);
            let barrier = self.kill_barrier.clone();
            Box::pin(async move {
                if let Some((started, release)) = barrier {
                    started.notify_one();
                    release.notified().await;
                }
            })
        }
    }

    fn make_options(conversation_id: &str) -> BuildTaskOptions {
        BuildTaskOptions::new(AgentSessionContext {
            conversation: ConversationContext {
                conversation_id: conversation_id.into(),
                user_id: "user-1".into(),
                agent_type: AgentType::Acp,
                source: None,
            },
            workspace: WorkspaceContext {
                path: "/tmp/test".into(),
                stored_path: "/tmp/test".into(),
                is_custom: true,
            },
            model: ProviderWithModel {
                provider_id: "p1".into(),
                model: "test".into(),
                use_model: None,
            },
            skills: vec![],
            runtime_env: vec![],
            team: None,
            kind: AgentSessionKind::Acp(Box::new(AcpSessionBuildContext {
                config: Default::default(),
                team: None,
                belongs_to_team: false,
                session_id: None,
                session_snapshot: None,
            })),
        })
    }

    fn make_team_options_with_runtime_token(conversation_id: &str, runtime_token: &str) -> BuildTaskOptions {
        let mut options = make_options(conversation_id);
        let team = dream_core_api_types::TeamSessionBinding {
            team_id: "team-1".into(),
            slot_id: Some("slot-1".into()),
            role: Some("leader".into()),
            runtime_seed: Default::default(),
            mcp: None,
        };
        options.context.team = Some(team.clone());
        if let AgentSessionKind::Acp(context) = &mut options.context.kind {
            context.team = Some(team);
            context.belongs_to_team = true;
        }
        options
            .context
            .runtime_env
            .push((RUNTIME_TOKEN_ENV.to_owned(), runtime_token.to_owned()));
        options.runtime_capabilities.conversation_runtime_context_version = Some(CONVERSATION_RUNTIME_CONTEXT_VERSION);
        options
    }

    fn mock_instance(agent: MockAgent) -> AgentInstance {
        AgentInstance::Mock(Arc::new(agent))
    }

    fn managed_instance(agent: AgentInstance) -> ManagedAgentTask {
        ManagedAgentTask {
            agent,
            runtime_capabilities: RuntimeCapabilities::default(),
            model: None,
        }
    }

    fn make_manager() -> WorkerTaskManagerImpl {
        let factory: AgentFactory = Arc::new(|opts: BuildTaskOptions| {
            async move { Ok(mock_instance(MockAgent::new(opts.conversation_id(), None))) }.boxed()
        });
        WorkerTaskManagerImpl::new(factory)
    }

    fn capture_logs(max_level: tracing::Level, f: impl FnOnce()) -> String {
        use std::io::Write;
        use std::sync::{Arc, Mutex};
        use tracing_subscriber::fmt;

        #[derive(Clone)]
        struct SharedBuf(Arc<Mutex<Vec<u8>>>);

        impl Write for SharedBuf {
            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(buf);
                Ok(buf.len())
            }

            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }

        let buffer = Arc::new(Mutex::new(Vec::<u8>::new()));
        let make_writer = {
            let buffer = Arc::clone(&buffer);
            move || SharedBuf(Arc::clone(&buffer))
        };

        let subscriber = fmt::Subscriber::builder()
            .with_max_level(max_level)
            .with_writer(make_writer)
            .with_ansi(false)
            .finish();

        tracing::subscriber::with_default(subscriber, f);

        String::from_utf8(buffer.lock().unwrap().clone()).unwrap()
    }

    /// Two [`AgentInstance`]s point to the same underlying agent iff they
    /// share an `Arc` — check by pointer identity on the inner trait object.
    fn same_mock(a: &AgentInstance, b: &AgentInstance) -> bool {
        match (a, b) {
            (AgentInstance::Mock(x), AgentInstance::Mock(y)) => Arc::ptr_eq(x, y),
            _ => false,
        }
    }

    #[test]
    fn get_task_returns_none_when_empty() {
        let mgr = make_manager();
        assert!(mgr.get_task("nonexistent").is_none());
    }

    #[tokio::test]
    async fn get_or_build_creates_task() {
        let mgr = make_manager();
        let instance = mgr.get_or_build_task("conv-1", make_options("conv-1")).await.unwrap();
        assert_eq!(instance.conversation_id(), "conv-1");
        assert_eq!(mgr.active_count(), 1);
    }

    #[tokio::test]
    async fn active_conversation_ids_returns_initialized_tasks() {
        let mgr = make_manager();
        mgr.get_or_build_task("conv-1", make_options("conv-1")).await.unwrap();
        mgr.get_or_build_task("conv-2", make_options("conv-2")).await.unwrap();

        let mut ids = mgr.active_conversation_ids();
        ids.sort();

        assert_eq!(ids, vec!["conv-1".to_owned(), "conv-2".to_owned()]);
    }

    #[tokio::test]
    async fn get_or_build_returns_existing() {
        let mgr = make_manager();
        let h1 = mgr.get_or_build_task("conv-1", make_options("conv-1")).await.unwrap();
        let h2 = mgr.get_or_build_task("conv-1", make_options("conv-1")).await.unwrap();
        assert!(same_mock(&h1, &h2));
        assert_eq!(mgr.active_count(), 1);
    }

    #[tokio::test]
    async fn dream_engine_model_selection_replaces_the_task_only_at_a_turn_boundary() {
        let mgr = make_manager();
        let mut options = make_options("conv-1");
        options.context.conversation.agent_type = AgentType::DreamEngine;
        let running = mgr.get_or_build_task("conv-1", options.clone()).await.unwrap();

        options.context.model.use_model = Some("next-model".into());
        let ensured = mgr.get_or_build_task("conv-1", options.clone()).await.unwrap();
        assert!(same_mock(&running, &ensured));

        options.apply_model_selection = true;
        let next_turn = mgr.get_or_build_task("conv-1", options.clone()).await.unwrap();
        assert!(!same_mock(&running, &next_turn));
        let same_model = mgr.get_or_build_task("conv-1", options).await.unwrap();
        assert!(same_mock(&next_turn, &same_model));
    }

    #[tokio::test]
    async fn get_or_build_rebuilds_when_existing_task_lacks_requested_runtime_context_capability() {
        let mgr = make_manager();
        let h1 = mgr.get_or_build_task("conv-1", make_options("conv-1")).await.unwrap();
        let mut options = make_options("conv-1");
        options.runtime_capabilities.conversation_runtime_context_version = Some(CONVERSATION_RUNTIME_CONTEXT_VERSION);

        let h2 = mgr.get_or_build_task("conv-1", options).await.unwrap();

        assert!(!same_mock(&h1, &h2));
        assert_eq!(mgr.active_count(), 1);
    }

    #[tokio::test]
    async fn capability_rebuild_refreshes_runtime_token_after_killing_existing_task() {
        let runtime_tokens = Arc::new(RuntimeTokenService::new());
        let old_issue = runtime_tokens.issue(
            "user-1",
            "conv-1",
            TEAM_RUNTIME_TOKEN_SESSION_GENERATION,
            [RuntimeTokenScope::TeamContext, RuntimeTokenScope::TeamCall],
        );
        let observed_tokens = Arc::new(std::sync::Mutex::new(Vec::new()));
        let factory: AgentFactory = Arc::new({
            let observed_tokens = Arc::clone(&observed_tokens);
            move |opts: BuildTaskOptions| {
                let observed_tokens = Arc::clone(&observed_tokens);
                async move {
                    if let Some((_, token)) = opts
                        .context
                        .runtime_env
                        .iter()
                        .find(|(key, _)| key == RUNTIME_TOKEN_ENV)
                    {
                        observed_tokens.lock().unwrap().push(token.clone());
                    }
                    Ok(mock_instance(MockAgent::new(opts.conversation_id(), None)))
                }
                .boxed()
            }
        });
        let mgr = WorkerTaskManagerImpl::new(factory).with_runtime_token_service(Arc::clone(&runtime_tokens));
        let h1 = mgr.get_or_build_task("conv-1", make_options("conv-1")).await.unwrap();

        let h2 = mgr
            .get_or_build_task(
                "conv-1",
                make_team_options_with_runtime_token("conv-1", &old_issue.token),
            )
            .await
            .unwrap();

        assert!(!same_mock(&h1, &h2));
        let tokens = observed_tokens.lock().unwrap().clone();
        assert_eq!(tokens.len(), 1);
        assert_ne!(tokens[0], old_issue.token);
        assert_eq!(
            runtime_tokens.validate(
                Some(&old_issue.token),
                "user-1",
                "conv-1",
                RuntimeTokenScope::TeamCall,
                TEAM_RUNTIME_TOKEN_SESSION_GENERATION,
            ),
            Err(RuntimeTokenError::Unknown)
        );
        runtime_tokens
            .validate(
                Some(&tokens[0]),
                "user-1",
                "conv-1",
                RuntimeTokenScope::TeamCall,
                TEAM_RUNTIME_TOKEN_SESSION_GENERATION,
            )
            .unwrap();
    }

    #[tokio::test]
    async fn get_or_build_is_single_flight_under_concurrency() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let calls = Arc::new(AtomicUsize::new(0));
        let calls_for_factory = Arc::clone(&calls);
        let factory: AgentFactory = Arc::new(move |opts: BuildTaskOptions| {
            let calls = Arc::clone(&calls_for_factory);
            async move {
                // Simulate a slow build (CLI spawn + initialize handshake).
                tokio::time::sleep(std::time::Duration::from_millis(30)).await;
                calls.fetch_add(1, Ordering::SeqCst);
                Ok(mock_instance(MockAgent::new(opts.conversation_id(), None)))
            }
            .boxed()
        });
        let mgr = Arc::new(WorkerTaskManagerImpl::new(factory));

        // Ten concurrent callers all racing on the same conversation id.
        let mut joins = Vec::new();
        for _ in 0..10 {
            let mgr = Arc::clone(&mgr);
            joins.push(tokio::spawn(async move {
                mgr.get_or_build_task("conv-race", make_options("conv-race")).await
            }));
        }
        let handles: Vec<_> = futures_util::future::join_all(joins)
            .await
            .into_iter()
            .map(|r| r.unwrap().unwrap())
            .collect();

        assert_eq!(calls.load(Ordering::SeqCst), 1, "factory must run only once");
        assert_eq!(mgr.active_count(), 1);
        for h in handles.iter().skip(1) {
            assert!(same_mock(&handles[0], h), "all callers see the same handle");
        }
    }

    #[tokio::test]
    async fn get_or_build_retries_after_failure() {
        use std::sync::atomic::{AtomicBool, Ordering};

        let fail_next = Arc::new(AtomicBool::new(true));
        let flag = Arc::clone(&fail_next);
        let factory: AgentFactory = Arc::new(move |opts: BuildTaskOptions| {
            let flag = Arc::clone(&flag);
            async move {
                if flag.swap(false, Ordering::SeqCst) {
                    Err(AgentError::internal("first call fails"))
                } else {
                    Ok(mock_instance(MockAgent::new(opts.conversation_id(), None)))
                }
            }
            .boxed()
        });
        let mgr = WorkerTaskManagerImpl::new(factory);

        // First call fails, slot stays empty.
        assert!(mgr.get_or_build_task("conv-1", make_options("conv-1")).await.is_err());
        // Second call retries and succeeds.
        let h = mgr.get_or_build_task("conv-1", make_options("conv-1")).await.unwrap();
        assert_eq!(h.conversation_id(), "conv-1");
        assert_eq!(mgr.active_count(), 1);
    }

    #[tokio::test]
    async fn kill_and_wait_waits_for_in_flight_build_and_kills_result() {
        let build_started = Arc::new(tokio::sync::Notify::new());
        let release_build = Arc::new(tokio::sync::Notify::new());
        let killed = Arc::new(std::sync::atomic::AtomicUsize::new(0));

        let factory: AgentFactory = Arc::new({
            let build_started = Arc::clone(&build_started);
            let release_build = Arc::clone(&release_build);
            let killed = Arc::clone(&killed);
            move |opts: BuildTaskOptions| {
                let build_started = Arc::clone(&build_started);
                let release_build = Arc::clone(&release_build);
                let killed = Arc::clone(&killed);
                async move {
                    build_started.notify_one();
                    release_build.notified().await;
                    Ok(mock_instance(
                        MockAgent::new(opts.conversation_id(), None).with_kill_counter(killed),
                    ))
                }
                .boxed()
            }
        });
        let mgr = Arc::new(WorkerTaskManagerImpl::new(factory));

        let build = {
            let mgr = Arc::clone(&mgr);
            tokio::spawn(async move { mgr.get_or_build_task("conv-1", make_options("conv-1")).await })
        };
        build_started.notified().await;

        let wait = mgr.kill_and_wait("conv-1", Some(AgentKillReason::TeamMcpRebuild));
        let wait_task = tokio::spawn(async move {
            wait.await;
        });

        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        assert!(
            !wait_task.is_finished(),
            "kill_and_wait must wait for the in-flight build before returning"
        );

        release_build.notify_one();
        build.await.unwrap().unwrap();
        wait_task.await.unwrap();

        assert_eq!(killed.load(Ordering::SeqCst), 1);
        assert_eq!(mgr.active_count(), 0);
    }

    #[tokio::test]
    async fn kill_and_wait_invalidates_runtime_tokens_for_removed_task() {
        let runtime_tokens = Arc::new(RuntimeTokenService::new());
        let issue = runtime_tokens.issue(
            "user-1",
            "conv-1",
            TEAM_RUNTIME_TOKEN_SESSION_GENERATION,
            [RuntimeTokenScope::TeamContext, RuntimeTokenScope::TeamCall],
        );
        let mgr = make_manager().with_runtime_token_service(Arc::clone(&runtime_tokens));
        mgr.get_or_build_task("conv-1", make_options("conv-1")).await.unwrap();

        mgr.kill_and_wait("conv-1", Some(AgentKillReason::IdleTimeout)).await;

        assert_eq!(
            runtime_tokens.validate(
                Some(&issue.token),
                "user-1",
                "conv-1",
                RuntimeTokenScope::TeamCall,
                TEAM_RUNTIME_TOKEN_SESSION_GENERATION,
            ),
            Err(RuntimeTokenError::Unknown)
        );
    }

    #[tokio::test]
    async fn get_task_finds_existing() {
        let mgr = make_manager();
        mgr.get_or_build_task("conv-1", make_options("conv-1")).await.unwrap();
        let handle = mgr.get_task("conv-1");
        assert!(handle.is_some());
        assert_eq!(handle.unwrap().conversation_id(), "conv-1");
    }

    #[tokio::test]
    async fn kill_removes_task() {
        let mgr = make_manager();
        mgr.get_or_build_task("conv-1", make_options("conv-1")).await.unwrap();
        assert_eq!(mgr.active_count(), 1);

        mgr.kill("conv-1", Some(AgentKillReason::IdleTimeout)).unwrap();
        assert_eq!(mgr.active_count(), 0);
        assert!(mgr.get_task("conv-1").is_none());
    }

    #[test]
    fn kill_nonexistent_is_ok() {
        let factory: AgentFactory = Arc::new(|_| async { unreachable!() }.boxed());
        let mgr = WorkerTaskManagerImpl::new(factory);
        assert!(mgr.kill("nothing", None).is_ok());
    }

    #[tokio::test]
    async fn clear_removes_all() {
        let mgr = make_manager();
        mgr.get_or_build_task("conv-1", make_options("conv-1")).await.unwrap();
        mgr.get_or_build_task("conv-2", make_options("conv-2")).await.unwrap();
        assert_eq!(mgr.active_count(), 2);

        mgr.clear().await;
        assert_eq!(mgr.active_count(), 0);
    }

    #[test]
    fn collect_idle_finds_finished_and_warmup_only_stale_acp_tasks() {
        let factory: AgentFactory = Arc::new(|_| async { unreachable!() }.boxed());
        let mgr = WorkerTaskManagerImpl::new(factory);

        // Helper: insert a pre-initialised slot bypassing the async factory path.
        let insert = |id: &str, instance: AgentInstance| {
            let cell: OnceCell<ManagedAgentTask> = OnceCell::new();
            cell.set(managed_instance(instance)).ok();
            mgr.tasks.insert(id.into(), Arc::new(cell));
        };

        // ACP + Finished + old activity → should be collected
        insert(
            "conv-stale",
            mock_instance(
                MockAgent::new("conv-stale", Some(ConversationStatus::Finished)).with_last_activity(now_ms() - 600_000),
            ),
        );

        // ACP + warmup-only + old activity → should be collected
        insert(
            "conv-warmup-only",
            mock_instance(MockAgent::new("conv-warmup-only", None).with_last_activity(now_ms() - 600_000)),
        );

        // ACP + Finished + recent activity → should NOT be collected
        insert(
            "conv-recent",
            mock_instance(
                MockAgent::new("conv-recent", Some(ConversationStatus::Finished)).with_last_activity(now_ms()),
            ),
        );

        // ACP + Running + old activity → should NOT be collected
        insert(
            "conv-running",
            mock_instance(
                MockAgent::new("conv-running", Some(ConversationStatus::Running))
                    .with_last_activity(now_ms() - 600_000),
            ),
        );

        // DreamEngine + Finished + old activity must release its MCP processes.
        insert(
            "conv-dream-engine",
            mock_instance(
                MockAgent::new("conv-dream-engine", Some(ConversationStatus::Finished))
                    .with_agent_type(AgentType::DreamEngine)
                    .with_last_activity(now_ms() - 600_000),
            ),
        );
        // Opening history without sending a prompt must not pin MCP processes forever.
        insert(
            "conv-dream-warmup",
            mock_instance(
                MockAgent::new("conv-dream-warmup", Some(ConversationStatus::Pending))
                    .with_agent_type(AgentType::DreamEngine)
                    .with_last_activity(now_ms() - 600_000),
            ),
        );
        insert(
            "conv-dream-running",
            mock_instance(
                MockAgent::new("conv-dream-running", Some(ConversationStatus::Running))
                    .with_agent_type(AgentType::DreamEngine)
                    .with_last_activity(now_ms() - 600_000),
            ),
        );

        let idle = mgr.collect_idle(300_000); // 5-min threshold
        assert_eq!(idle.len(), 4);
        assert!(idle.contains(&"conv-stale".to_owned()));
        assert!(idle.contains(&"conv-warmup-only".to_owned()));
        assert!(idle.contains(&"conv-dream-engine".to_owned()));
        assert!(idle.contains(&"conv-dream-warmup".to_owned()));
        assert!(!idle.contains(&"conv-dream-running".to_owned()));
    }

    #[tokio::test]
    async fn every_teardown_path_blocks_the_next_generation_until_close_finishes() {
        for path in 0..3 {
            let started = Arc::new(tokio::sync::Notify::new());
            let release = Arc::new(tokio::sync::Notify::new());
            let builds = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let factory: AgentFactory = Arc::new({
                let started = started.clone();
                let release = release.clone();
                let builds = builds.clone();
                move |opts| {
                    let mut agent = MockAgent::new(opts.conversation_id(), None);
                    if builds.fetch_add(1, Ordering::SeqCst) == 0 {
                        agent.kill_barrier = Some((started.clone(), release.clone()));
                    }
                    async move { Ok(mock_instance(agent)) }.boxed()
                }
            });
            let manager = Arc::new(WorkerTaskManagerImpl::new(factory));
            let _retained_old = manager.get_or_build_task("same", make_options("same")).await.unwrap();
            let stop = {
                let manager = manager.clone();
                tokio::spawn(async move {
                    match path {
                        0 => {
                            manager
                                .kill_and_wait("same", Some(AgentKillReason::RuntimeRestart))
                                .await
                        }
                        1 => manager.clear().await,
                        _ => manager.kill("same", Some(AgentKillReason::TeamMcpRebuild)).unwrap(),
                    }
                })
            };
            tokio::time::timeout(std::time::Duration::from_secs(1), started.notified())
                .await
                .unwrap();
            let ensure = {
                let manager = manager.clone();
                tokio::spawn(async move { manager.get_or_build_task("same", make_options("same")).await })
            };
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            assert_eq!(
                builds.load(Ordering::SeqCst),
                1,
                "path {path} started a new generation before teardown"
            );
            assert!(!ensure.is_finished());
            release.notify_one();
            stop.await.unwrap();
            ensure.await.unwrap().unwrap();
            assert_eq!(builds.load(Ordering::SeqCst), 2);
        }
    }

    #[test]
    fn collect_idle_skips_tasks_with_active_lease() {
        let active_leases = Arc::new(crate::ActiveLeaseRegistry::new());
        active_leases.renew("conv-active");
        let factory: AgentFactory = Arc::new(|_| async { unreachable!() }.boxed());
        let mgr = WorkerTaskManagerImpl::new_with_active_leases(factory, active_leases);

        let cell: OnceCell<ManagedAgentTask> = OnceCell::new();
        cell.set(managed_instance(mock_instance(
            MockAgent::new("conv-active", Some(ConversationStatus::Finished))
                .with_agent_type(AgentType::DreamEngine)
                .with_last_activity(now_ms() - 600_000),
        )))
        .ok();
        mgr.tasks.insert("conv-active".into(), Arc::new(cell));

        let captured = capture_logs(tracing::Level::DEBUG, || {
            let idle = mgr.collect_idle(300_000);
            assert!(idle.is_empty());
        });

        assert!(captured.contains("reason=ActiveLease"));
        assert!(captured.contains("lease_expires_in_ms="));
    }

    // A background task (workflow / background bash / background subagent)
    // legitimately outlives its turn with status=Finished and no frames, so
    // idle_ms alone misreads a busy agent as idle. Live-verified misfire:
    // five IdleTimeout kills over 2026-08-08..10 each cut down a 10-45 min
    // `just push` gate running as a claude background bash.
    #[test]
    fn collect_idle_skips_tasks_with_live_background_tasks() {
        let factory: AgentFactory = Arc::new(|_| async { unreachable!() }.boxed());
        let mgr = WorkerTaskManagerImpl::new(factory);

        let cell: OnceCell<ManagedAgentTask> = OnceCell::new();
        cell.set(managed_instance(mock_instance(
            MockAgent::new("conv-bg", Some(ConversationStatus::Finished))
                .with_agent_type(AgentType::DreamEngine)
                .with_last_activity(now_ms() - 600_000)
                .with_live_background_tasks(1),
        )))
        .ok();
        mgr.tasks.insert("conv-bg".into(), Arc::new(cell));

        let captured = capture_logs(tracing::Level::INFO, || {
            let idle = mgr.collect_idle(300_000);
            assert!(
                idle.is_empty(),
                "live background task must protect the agent, got {idle:?}"
            );
        });

        assert!(captured.contains("reason=LiveBackgroundTask"));
        assert!(captured.contains("live_background_tasks=1"));
    }

    #[test]
    fn collect_idle_logs_selected_agent_with_idle_fields() {
        let manager = WorkerTaskManagerImpl::new(Arc::new(|_options| {
            async { Err(AgentError::bad_gateway("not used")) }.boxed()
        }));
        let now = now_ms();
        let agent =
            Arc::new(MockAgent::new("conv_idle", Some(ConversationStatus::Finished)).with_last_activity(now - 10_000));
        let slot = Arc::new(OnceCell::new());
        assert!(slot.set(managed_instance(AgentInstance::Mock(agent))).is_ok());
        manager.tasks.insert("conv_idle".to_owned(), slot);

        let captured = capture_logs(tracing::Level::INFO, || {
            let ids = manager.collect_idle(5_000);
            assert_eq!(ids, vec!["conv_idle".to_owned()]);
        });

        assert!(captured.contains("Idle scan: selected idle agent"));
        assert!(captured.contains("conversation_id=conv_idle"));
        assert!(captured.contains("agent_type=Acp"));
        assert!(captured.contains("status=Some(Finished)"));
        assert!(captured.contains("idle_ms="));
        assert!(captured.contains("threshold_ms=5000"));
        assert!(captured.contains("idle_class=Finished"));
        assert!(captured.contains("reason=IdleTimeout"));
    }

    #[test]
    fn kill_and_wait_logs_idle_task_removed_with_agent_type() {
        let manager = WorkerTaskManagerImpl::new(Arc::new(|_options| {
            async { Err(AgentError::bad_gateway("not used")) }.boxed()
        }));
        let agent = Arc::new(MockAgent::new("conv_idle", Some(ConversationStatus::Finished)));
        let slot = Arc::new(OnceCell::new());
        assert!(slot.set(managed_instance(AgentInstance::Mock(agent))).is_ok());
        manager.tasks.insert("conv_idle".to_owned(), slot);

        let captured = capture_logs(tracing::Level::INFO, || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(manager.kill_and_wait("conv_idle", Some(AgentKillReason::IdleTimeout)));
        });

        assert!(captured.contains("Idle kill: task removed from manager"));
        assert!(captured.contains("conversation_id=conv_idle"));
        assert!(captured.contains("agent_type=Some(Acp)"));
        assert!(captured.contains("reason=IdleTimeout"));
    }

    #[test]
    fn collect_idle_empty_when_no_tasks() {
        let mgr = make_manager();
        let idle = mgr.collect_idle(300_000);
        assert!(idle.is_empty());
    }
}
