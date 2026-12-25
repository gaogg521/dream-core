//! The machine's own tool rules, enforced through the real gate.
//!
//! `tool_security`'s unit tests cover the decision; these cover the wiring,
//! which is where this feature could silently do nothing:
//!
//! - The policy service holds no database, so the gate loads the stored rules
//!   on its first call. A `GET /api/tool-security/local-policy` reads the store
//!   directly and would pass even if that load never happened — the route and
//!   the gate are two different readers.
//! - A conversation's own `extra.allowedHosts` is read through the
//!   conversation repository, keyed by the id the ACP path puts on the call
//!   context. A typo in that key is invisible to every unit test.
//!
//! Both are driven here against a real in-memory database.

use std::sync::Arc;

use dream_core_ai_agent::{ToolCallContext, ToolCallSecurityGate};
use dream_core_db::models::ConversationRow;
use dream_core_db::{
    IClientPreferenceRepository, IConversationRepository, SqliteClientPreferenceRepository,
    SqliteConversationRepository, init_database_memory,
};
use dream_core_system::{EnterpriseUpstreamService, ExternalReachLedger, LOCAL_TOOL_POLICY_KEY, ToolSecurityService};

const USER: &str = "system_default_user";

struct Fixture {
    gate: dream_core_app::LocalToolSecurityGate,
    conversations: Arc<dyn IConversationRepository>,
    reach: Arc<ExternalReachLedger>,
    _db: dream_core_db::Database,
}

/// A gate wired exactly as `AppServices` wires the personal build's, with the
/// stored policy already in the preference table — the state a machine is in
/// after its user saved rules and the app restarted.
async fn fixture(stored_policy: Option<&str>) -> Fixture {
    let db = init_database_memory().await.expect("in-memory database");
    let preferences: Arc<dyn IClientPreferenceRepository> =
        Arc::new(SqliteClientPreferenceRepository::new(db.pool().clone()));
    let conversations: Arc<dyn IConversationRepository> =
        Arc::new(SqliteConversationRepository::new(db.pool().clone()));

    if let Some(value) = stored_policy {
        preferences
            .upsert_batch(USER, &[(LOCAL_TOOL_POLICY_KEY, value)])
            .await
            .expect("store the policy");
    }

    let reach = Arc::new(ExternalReachLedger::new());
    let gate = dream_core_app::LocalToolSecurityGate {
        policy: Arc::new(ToolSecurityService::new()),
        upstream: Arc::new(EnterpriseUpstreamService::new()),
        events: None,
        conversations: Some(conversations.clone()),
        preferences: Some(preferences),
        reach: Some(reach.clone()),
    };
    Fixture {
        gate,
        conversations,
        reach,
        _db: db,
    }
}

/// A conversation carrying `extra`, as the ACP path would find it.
async fn seed_conversation(repo: &Arc<dyn IConversationRepository>, id: &str, extra: &str) {
    let row = ConversationRow {
        id: id.to_owned(),
        user_id: USER.to_owned(),
        name: "scoped".to_owned(),
        r#type: "acp".to_owned(),
        extra: extra.to_owned(),
        model: None,
        status: Some("finished".to_owned()),
        source: Some("dream".to_owned()),
        channel_chat_id: None,
        pinned: false,
        pinned_at: None,
        created_at: 0,
        updated_at: 0,
        project_id: None,
        folder_id: None,
        name_source: None,
    };
    repo.create(&row).await.expect("seed conversation");
}

fn context(conversation_id: &str) -> ToolCallContext {
    ToolCallContext {
        conversation_id: Some(conversation_id.to_owned()),
        ..ToolCallContext::default()
    }
}

#[tokio::test]
async fn the_gate_loads_the_stored_rules_on_its_first_call() {
    // The whole point of the feature: rules saved before this process started
    // must apply to the very first tool call, not only after something else
    // happens to push them in.
    let fx = fixture(Some(
        r#"{"allowedHosts":["bilibili.com"],"blockedCommandPatterns":["kimi-webbridge"]}"#,
    ))
    .await;

    let refusal = fx
        .gate
        .check(USER, "curl https://www.xiaoheihe.cn/post", true, false)
        .await
        .expect("the check itself must not fail")
        .expect("an off-list host must be refused");
    assert!(refusal.contains("www.xiaoheihe.cn"), "{refusal}");
    assert!(refusal.contains("your own tool rules"), "{refusal}");

    let blocked = fx
        .gate
        .check(USER, "kimi-webbridge.exe --serve", true, true)
        .await
        .expect("no failure")
        .expect("the user's own blocked text must be refused");
    assert!(blocked.contains("kimi-webbridge"), "{blocked}");

    assert_eq!(
        fx.gate
            .check(USER, "curl https://api.bilibili.com/x", true, false)
            .await
            .expect("no failure"),
        None,
        "an allowed host must pass"
    );
}

#[tokio::test]
async fn a_machine_with_no_stored_rules_allows_everything() {
    // The posture every existing install upgrades into. A guardrail that
    // starts refusing on upgrade would be a worse bug than the gap it closes.
    let fx = fixture(None).await;

    assert_eq!(
        fx.gate
            .check(USER, "curl https://anything.test/", true, true)
            .await
            .expect("no failure"),
        None
    );
}

#[tokio::test]
async fn an_unreadable_stored_policy_degrades_to_no_rules() {
    // Not to a failed tool call, and not to a refusal: a policy nobody can
    // parse is the same situation as a machine that never had one.
    let fx = fixture(Some("{not json at all")).await;

    assert_eq!(
        fx.gate
            .check(USER, "curl https://anything.test/", true, true)
            .await
            .expect("no failure"),
        None
    );
}

#[tokio::test]
async fn a_conversations_own_allowlist_is_read_from_its_extra() {
    // The key is `allowedHosts` in `conversation.extra`; a typo here is
    // invisible to every unit test because nothing else reads that field.
    let fx = fixture(None).await;
    seed_conversation(&fx.conversations, "conv-scoped", r#"{"allowedHosts":["bilibili.com"]}"#).await;

    let refusal = fx
        .gate
        .check_in_context(
            USER,
            "curl https://creator.douyin.com/upload",
            true,
            false,
            &context("conv-scoped"),
        )
        .await
        .expect("no failure")
        .expect("a host outside this conversation's list must be refused");
    assert!(refusal.contains("this conversation's allowed hosts"), "{refusal}");

    assert_eq!(
        fx.gate
            .check_in_context(
                USER,
                "curl https://member.bilibili.com/upload",
                true,
                false,
                &context("conv-scoped")
            )
            .await
            .expect("no failure"),
        None
    );
}

#[tokio::test]
async fn a_conversation_without_the_key_adds_no_restriction() {
    let fx = fixture(None).await;
    seed_conversation(&fx.conversations, "conv-plain", r#"{"session_mode":"yolo"}"#).await;

    assert_eq!(
        fx.gate
            .check_in_context(USER, "curl https://anything.test/", true, false, &context("conv-plain"))
            .await
            .expect("no failure"),
        None,
        "no list means no restriction, never 'allow nothing'"
    );
}

#[tokio::test]
async fn a_command_naming_no_url_is_decided_without_reading_the_conversation() {
    // The short-circuit that keeps this off the hot path: a session issues
    // hundreds of commands that name no host, and a conversation lookup on
    // each of them would be pure cost. Asserted through behaviour — a
    // conversation id that does not exist would make the read fail, and the
    // call must still be allowed.
    let fx = fixture(None).await;

    assert_eq!(
        fx.gate
            .check_in_context(
                USER,
                "cargo build --release",
                false,
                true,
                &context("conv-does-not-exist")
            )
            .await
            .expect("no failure"),
        None
    );
}

// --- D5: what the session actually reached ---------------------------------
//
// The tally is fed from `observe_tool_call`, NOT from the permission check.
// That distinction is the whole point and is why these are integration tests:
// `check_in_context` only runs when the agent asks permission, and a session
// whose mode auto-approves never asks — verified on a real Claude Code session,
// where a `Bash` call naming an off-allowlist host ran to completion with zero
// `request_permission` frames in the entire log. A tally fed from the check
// would have been empty in exactly the sessions the field report came from.

#[tokio::test]
async fn a_tool_call_is_tallied_even_though_it_never_asked_permission() {
    let fx = fixture(None).await;
    fx.gate
        .observe_tool_call(
            USER,
            "curl https://member.bilibili.com/x/web/arc/pre",
            &context("conv-reach"),
        )
        .await;

    let reach = fx.reach.summary("conv-reach").expect("the call was tallied");
    assert_eq!(reach.calls, 1);
    assert_eq!(reach.hosts.get("member.bilibili.com"), Some(&1));
}

#[tokio::test]
async fn the_permission_check_alone_does_not_tally() {
    // Both paths run for an asked-about call (the agent reports a tool_call
    // notification as well), so the check must not count it a second time.
    let fx = fixture(None).await;
    let decision = fx
        .gate
        .check_in_context(
            USER,
            "curl https://member.bilibili.com/x/web/arc/pre",
            true,
            false,
            &context("conv-reach"),
        )
        .await
        .expect("gate ran");
    assert_eq!(decision, None, "no rules are stored, so the call is allowed");
    assert!(
        fx.reach.summary("conv-reach").is_none(),
        "counting in both places would double every asked-about call"
    );
}

#[tokio::test]
async fn a_command_naming_no_host_leaves_the_tally_untouched() {
    let fx = fixture(None).await;
    fx.gate.observe_tool_call(USER, "ls -la", &context("conv-reach")).await;
    assert!(
        fx.reach.summary("conv-reach").is_none(),
        "`ls` is not an external operation; counting it would drown the real ones"
    );
}

#[tokio::test]
async fn a_call_with_no_conversation_is_not_pooled_into_a_shared_tally() {
    let fx = fixture(None).await;
    fx.gate
        .observe_tool_call(USER, "curl https://a.example/", &ToolCallContext::default())
        .await;
    assert!(
        fx.reach.summary("").is_none(),
        "a call with no conversation has no session to report against"
    );
}

#[tokio::test]
async fn the_first_touch_alarm_is_addressed_to_the_user_who_made_the_call() {
    // Broadcasting is not delivering. The websocket bridge routes by `user_id`
    // and drops an event that has neither it nor a place on its short global
    // whitelist — so the first version of this alarm was announced and then
    // thrown away, and the bar it feeds could never have appeared.
    let fx = fixture(None).await;
    let bus = Arc::new(dream_core_realtime::BroadcastEventBus::new(16));
    let mut events = bus.subscribe();
    let mut gate = fx.gate;
    gate.events = Some(bus.clone());

    gate.observe_tool_call(USER, "curl https://first.example/", &context("conv-alarm"))
        .await;

    let alarm = events.try_recv().expect("a first touch must be announced");
    assert_eq!(alarm.name, "conversation.externalHostReached");
    assert_eq!(
        alarm.data["user_id"], USER,
        "an event without user_id never reaches a browser"
    );
    assert_eq!(alarm.data["conversationId"], "conv-alarm");
    assert_eq!(alarm.data["hosts"][0], "first.example");

    gate.observe_tool_call(USER, "curl https://first.example/again", &context("conv-alarm"))
        .await;
    assert!(
        events.try_recv().is_err(),
        "a host already announced must not announce again"
    );
}

#[tokio::test]
async fn standalone_exclusions_are_loaded_without_an_allowlist() {
    let fx = fixture(Some(r#"{"blockedHosts":["example.org"]}"#)).await;
    let denied = fx
        .gate
        .check(USER, "open https://sub.example.org/", true, false)
        .await
        .unwrap();
    assert!(denied.unwrap().contains("sub.example.org"));
    assert!(
        fx.gate
            .check(USER, "open https://example.net/", true, false)
            .await
            .unwrap()
            .is_none()
    );
}
