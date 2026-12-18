use agent_client_protocol::v1::schema::Meta as SdkMeta;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Data for the `ToolCall` event.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolCallEventData {
    pub call_id: String,
    /// Skipped when empty: downstream storage merges frames with RFC 7396
    /// merge-patch, so an empty name would ERASE the stored one (the terminal
    /// ToolResult and turn-end closes legitimately carry no name).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    /// Skipped when null for the same reason: a null would DELETE the stored
    /// arguments under merge-patch semantics.
    #[serde(default, skip_serializing_if = "serde_json::Value::is_null")]
    pub args: serde_json::Value,
    pub status: ToolCallStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// The `call_id` of the Task/Agent call this call runs INSIDE (claude's
    /// frame-level `parent_tool_use_id`); `None` = the main agent's own call.
    /// Lets the frontend group/indent a subagent's internal steps under its
    /// launching Task row. Skipped when `None` (merge-patch: the terminal
    /// ToolResult frame legitimately repeats the call without it, and a null
    /// would DELETE the stored attribution).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_call_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AcpToolCallEventData {
    pub session_id: String,
    pub update: AcpToolCallUpdateData,
    #[serde(rename = "_meta", skip_serializing_if = "Option::is_none")]
    pub meta: Option<SdkMeta>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AcpToolCallUpdateData {
    #[serde(rename = "sessionUpdate")]
    pub session_update: AcpToolCallSessionUpdateKind,
    pub tool_call_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<AcpToolCallStatus>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<AcpToolCallKind>,
    #[serde(rename = "rawInput", skip_serializing_if = "Option::is_none")]
    pub raw_input: Option<Value>,
    #[serde(rename = "rawOutput", skip_serializing_if = "Option::is_none")]
    pub raw_output: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content: Option<Vec<AcpToolCallContentItem>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub locations: Option<Vec<AcpToolCallLocationItem>>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AcpToolCallSessionUpdateKind {
    ToolCall,
    ToolCallUpdate,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AcpToolCallStatus {
    Pending,
    InProgress,
    Completed,
    Failed,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AcpToolCallKind {
    Read,
    Edit,
    Execute,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AcpToolCallContentItem {
    Content {
        content: AcpToolCallTextBlock,
    },
    Diff {
        path: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        old_text: Option<String>,
        new_text: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AcpToolCallTextBlock {
    #[serde(rename = "type")]
    pub block_type: AcpToolCallTextBlockType,
    pub text: String,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AcpToolCallTextBlockType {
    Text,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AcpToolCallLocationItem {
    pub path: String,
}

/// Status of a tool call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolCallStatus {
    Running,
    Completed,
    Error,
    /// The turn ended (cancel/crash) while this call was still open, so no
    /// terminal ToolResult will ever arrive; emitted by the fold layer to
    /// close the call instead of leaving it `Running` forever.
    Canceled,
}

/// Status vocabulary of a `tool_group` ENTRY.
///
/// Deliberately NOT [`ToolCallStatus`]: the two channels have different wire
/// vocabularies on the frontend, and mixing them silently breaks the group.
///
/// - `tool_call` entries go through `normalizeToolCallStatus`, whose arms are
///   lowercase (`running` / `completed` / `error` / `canceled`) — matching
///   `ToolCallStatus`'s `rename_all = "snake_case"`.
/// - `tool_group` entries go through `normalizeToolGroupStatus`, whose arms are
///   the Gemini PascalCase set below, and whose `default:` arm returns
///   **`running`**.
///
/// So a snake_case value here does not merely render oddly — it misses every arm,
/// falls to `default:`, and pins the entry to a permanent spinner. It also keeps
/// `hasRunningToolMessages` true forever, which lights the conversation's running
/// indicator with nothing to ever clear it. (The frontend type is
/// `IMessageToolGroup['content'][number]['status']`.)
///
/// `ToolGroupEntry` previously reused `ToolCallStatus`; that was latent because no
/// production code emitted a `ToolGroup` — only a relay test did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ToolGroupStatus {
    Pending,
    Confirming,
    Executing,
    Success,
    Error,
    Canceled,
}

impl ToolGroupStatus {
    /// Terminal = the entry will not change again (drives the group row's
    /// persisted `finish` status).
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Success | Self::Error | Self::Canceled)
    }
}

/// A single entry in a `ToolGroup` event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolGroupEntry {
    pub call_id: String,
    pub name: String,
    pub status: ToolGroupStatus,
    #[serde(default)]
    pub description: Option<String>,
}

/// Claude Code's own marker for a tool call it never ran because a
/// permission rule rejected it (as opposed to the agent choosing not to, or
/// the run itself failing) — present on the `tool_call_update` notification
/// in `_meta.claudeCode.nonExecutionKind`. Verified against a real captured
/// response: `{"_meta":{"claudeCode":{"toolName":"Bash",
/// "nonExecutionKind":"permission-rule"}}}`.
fn is_permission_rule_denial(data: &AcpToolCallEventData) -> bool {
    matches!(data.update.status, Some(AcpToolCallStatus::Failed))
        && data
            .meta
            .as_ref()
            .and_then(|meta| meta.get("claudeCode"))
            .and_then(|claude_code| claude_code.get("nonExecutionKind"))
            .and_then(|kind| kind.as_str())
            == Some("permission-rule")
}

/// If `event` is a `tool_call_update` for a call our own security gate
/// denied, and `reasons` still holds that call's reason, replace the
/// adapter's fixed "User refused permission to run tool" text with it.
///
/// Claude Code decides what the model itself is told independently of this
/// notification (its own `RequestPermissionResponse` carries no reason field
/// for this outcome — verified against `claude-agent-acp@0.115.0`'s
/// `permissions.js`/`effects.js`, which never read `_meta` on this path).
/// This only overlays the copy of the event we broadcast to our own UI,
/// after the adapter has already decided and reported the call failed.
pub(crate) fn overlay_security_gate_denial_reason(
    event: &mut crate::protocol::events::AgentStreamEvent,
    reasons: &crate::manager::acp::permission_router::DenialReasonStore,
) {
    let crate::protocol::events::AgentStreamEvent::AcpToolCall(data) = event else {
        return;
    };
    if !is_permission_rule_denial(data) {
        return;
    }
    let Some(reason) = reasons.take(&data.update.tool_call_id) else {
        return;
    };
    data.update.content = Some(vec![AcpToolCallContentItem::Content {
        content: AcpToolCallTextBlock {
            block_type: AcpToolCallTextBlockType::Text,
            text: reason.clone(),
        },
    }]);
    data.update.raw_output = Some(Value::String(reason));
}

#[cfg(test)]
mod denial_reason_overlay_tests {
    use super::*;
    use crate::manager::acp::permission_router::DenialReasonStore;
    use crate::protocol::events::AgentStreamEvent;

    fn failed_permission_rule_call(tool_call_id: &str) -> AgentStreamEvent {
        AgentStreamEvent::AcpToolCall(AcpToolCallEventData {
            session_id: "session-1".into(),
            update: AcpToolCallUpdateData {
                session_update: AcpToolCallSessionUpdateKind::ToolCallUpdate,
                tool_call_id: tool_call_id.into(),
                status: Some(AcpToolCallStatus::Failed),
                title: Some("curl https://blocked.example/".into()),
                kind: Some(AcpToolCallKind::Execute),
                raw_input: None,
                raw_output: Some(Value::String("User refused permission to run tool".into())),
                content: Some(vec![AcpToolCallContentItem::Content {
                    content: AcpToolCallTextBlock {
                        block_type: AcpToolCallTextBlockType::Text,
                        text: "User refused permission to run tool".into(),
                    },
                }]),
                locations: None,
            },
            meta: Some(
                serde_json::json!({
                    "claudeCode": { "toolName": "Bash", "nonExecutionKind": "permission-rule" }
                })
                .as_object()
                .unwrap()
                .clone(),
            ),
        })
    }

    fn text_of(event: &AgentStreamEvent) -> &str {
        let AgentStreamEvent::AcpToolCall(data) = event else {
            panic!("expected AcpToolCall event");
        };
        let Some(AcpToolCallContentItem::Content { content }) = data.update.content.as_ref().and_then(|c| c.first())
        else {
            panic!("expected a text content item");
        };
        &content.text
    }

    #[test]
    fn replaces_the_generic_text_with_the_gates_own_reason() {
        let reasons = DenialReasonStore::default();
        reasons.record(
            "call-1",
            "blocked by your own tool rules: host 'blocked.example' is not on the allowed list",
        );
        let mut event = failed_permission_rule_call("call-1");

        overlay_security_gate_denial_reason(&mut event, &reasons);

        assert_eq!(
            text_of(&event),
            "blocked by your own tool rules: host 'blocked.example' is not on the allowed list"
        );
        let AgentStreamEvent::AcpToolCall(data) = &event else {
            unreachable!()
        };
        assert_eq!(
            data.update.raw_output,
            Some(Value::String(
                "blocked by your own tool rules: host 'blocked.example' is not on the allowed list".into()
            ))
        );
    }

    #[test]
    fn a_reason_is_claimed_once_a_duplicate_update_for_the_same_call_keeps_the_generic_text() {
        let reasons = DenialReasonStore::default();
        reasons.record(
            "call-1",
            "blocked by your own tool rules: host 'blocked.example' is not on the allowed list",
        );
        let mut first = failed_permission_rule_call("call-1");
        overlay_security_gate_denial_reason(&mut first, &reasons);

        let mut second = failed_permission_rule_call("call-1");
        overlay_security_gate_denial_reason(&mut second, &reasons);

        assert_eq!(text_of(&second), "User refused permission to run tool");
    }

    #[test]
    fn an_ordinary_failure_with_no_gate_marker_is_left_exactly_as_the_adapter_sent_it() {
        let reasons = DenialReasonStore::default();
        // No call() — the gate never denied this one; it failed for its own
        // reason (bad flag, dead host, whatever the agent itself reports).
        let mut event = failed_permission_rule_call("call-2");
        let AgentStreamEvent::AcpToolCall(data) = &mut event else {
            unreachable!()
        };
        data.meta = None;

        overlay_security_gate_denial_reason(&mut event, &reasons);

        assert_eq!(text_of(&event), "User refused permission to run tool");
    }

    #[test]
    fn a_stored_reason_with_no_matching_in_flight_failure_is_simply_never_claimed() {
        let reasons = DenialReasonStore::default();
        reasons.record("call-1", "blocked: host not allowed");
        // A tool_call (not a tool_call_update) for the same id, still pending —
        // the matching failed update hasn't arrived yet.
        let mut event = AgentStreamEvent::AcpToolCall(AcpToolCallEventData {
            session_id: "session-1".into(),
            update: AcpToolCallUpdateData {
                session_update: AcpToolCallSessionUpdateKind::ToolCall,
                tool_call_id: "call-1".into(),
                status: Some(AcpToolCallStatus::Pending),
                title: Some("curl https://blocked.example/".into()),
                kind: Some(AcpToolCallKind::Execute),
                raw_input: None,
                raw_output: None,
                content: None,
                locations: None,
            },
            meta: None,
        });

        overlay_security_gate_denial_reason(&mut event, &reasons);

        // Still sitting there for the actual failed update to claim.
        assert_eq!(reasons.take("call-1"), Some("blocked: host not allowed".to_owned()));
    }
}
