use agent_client_protocol::v1::schema::{
    CompactionStatus, CompactionUpdate, ContentBlock, PermissionOption,
    PermissionOptionKind as SdkPermissionOptionKind, RequestPermissionRequest, SessionNotification, SessionUpdate,
    ToolCallContent as SdkToolCallContent, ToolCallLocation as SdkToolCallLocation,
    ToolCallStatus as SdkToolCallStatus, ToolCallUpdate as SdkToolCallUpdate, ToolKind as SdkToolKind,
};
use tracing::{debug, info};

use super::permission::{
    AcpPermissionEventData, AcpPermissionOptionData, AcpPermissionOptionKind, AcpPermissionRequestData,
    AcpPermissionToolCall,
};
use super::session_updates::{AvailableCommandsEventData, PlanEventData, ThinkingEventData};
use super::tool_call::{
    AcpToolCallContentItem, AcpToolCallEventData, AcpToolCallKind, AcpToolCallLocationItem,
    AcpToolCallSessionUpdateKind, AcpToolCallStatus, AcpToolCallTextBlock, AcpToolCallTextBlockType,
    AcpToolCallUpdateData,
};
use super::{AgentStreamEvent, TextEventData};

/// Convert an SDK [`SessionNotification`] into zero or more [`AgentStreamEvent`]s.
pub(crate) fn session_notification_to_events(notif: &SessionNotification) -> Vec<AgentStreamEvent> {
    let session_id = notif.session_id.to_string();
    let mut events = Vec::new();

    match &notif.update {
        SessionUpdate::AgentMessageChunk(chunk) => {
            if let ContentBlock::Text(text) = &chunk.content {
                if let Some(model) = codex_fallback_metadata_warning_model(&text.text) {
                    info!(
                        session_id = %session_id,
                        model,
                        "codex fallback model-metadata warning suppressed from the chat stream"
                    );
                } else {
                    events.push(AgentStreamEvent::Text(TextEventData {
                        content: text.text.clone(),
                    }));
                }
            }
        }

        SessionUpdate::AgentThoughtChunk(chunk) => {
            if let ContentBlock::Text(text) = &chunk.content {
                events.push(AgentStreamEvent::Thinking(ThinkingEventData {
                    content: text.text.clone(),
                    subject: None,
                    duration: None,
                    status: Some("in_progress".into()),
                }));
            }
        }

        SessionUpdate::UserMessageChunk(_chunk) => {}

        SessionUpdate::ToolCall(tc) => {
            events.push(AgentStreamEvent::AcpToolCall(AcpToolCallEventData {
                session_id,
                update: AcpToolCallUpdateData {
                    session_update: AcpToolCallSessionUpdateKind::ToolCall,
                    tool_call_id: tc.tool_call_id.to_string(),
                    status: Some(map_sdk_tool_status(&tc.status)),
                    title: Some(tc.title.clone()),
                    kind: Some(map_sdk_tool_kind(&tc.kind)),
                    raw_input: tc.raw_input.clone(),
                    raw_output: None,
                    content: map_tool_call_content(&tc.content),
                    locations: map_tool_call_locations(&tc.locations),
                },
                meta: tc.meta.clone(),
            }));
        }

        SessionUpdate::ToolCallUpdate(tcu) => {
            let mut raw_output = sanitize_raw_output(tcu.fields.raw_output.clone());
            let status = normalize_tool_status(tcu.fields.status.as_ref(), raw_output.as_ref());
            normalize_raw_output_status(&mut raw_output, status.as_ref());

            events.push(AgentStreamEvent::AcpToolCall(AcpToolCallEventData {
                session_id,
                update: AcpToolCallUpdateData {
                    session_update: AcpToolCallSessionUpdateKind::ToolCallUpdate,
                    tool_call_id: tcu.tool_call_id.to_string(),
                    status,
                    title: tcu.fields.title.clone(),
                    kind: tcu.fields.kind.as_ref().map(map_sdk_tool_kind),
                    raw_input: tcu.fields.raw_input.clone(),
                    raw_output,
                    content: tcu
                        .fields
                        .content
                        .as_ref()
                        .and_then(|content| map_tool_call_content(content)),
                    locations: tcu
                        .fields
                        .locations
                        .as_ref()
                        .and_then(|locations| map_tool_call_locations(locations)),
                },
                meta: tcu.meta.clone(),
            }));
        }

        SessionUpdate::Plan(plan) => {
            let entries: Vec<serde_json::Value> = plan
                .entries
                .iter()
                .map(|e| serde_json::to_value(e).unwrap_or_default())
                .collect();

            events.push(AgentStreamEvent::Plan(PlanEventData {
                session_id: Some(session_id),
                entries,
            }));
        }

        SessionUpdate::AvailableCommandsUpdate(update) => {
            events.push(AgentStreamEvent::AvailableCommands(AvailableCommandsEventData {
                commands: update.available_commands.clone(),
            }));
        }

        SessionUpdate::CurrentModeUpdate(update) => {
            events.push(AgentStreamEvent::AcpModeInfo(
                serde_json::to_value(update).unwrap_or_default(),
            ));
        }

        SessionUpdate::ConfigOptionUpdate(update) => {
            events.push(AgentStreamEvent::AcpConfigOption(
                serde_json::to_value(update).unwrap_or_default(),
            ));
        }

        SessionUpdate::SessionInfoUpdate(update) => {
            events.push(AgentStreamEvent::AcpSessionInfo(
                serde_json::to_value(update).unwrap_or_default(),
            ));
        }

        SessionUpdate::UsageUpdate(update) => {
            events.push(AgentStreamEvent::AcpContextUsage(
                serde_json::to_value(update).unwrap_or_default(),
            ));
        }

        // Rendered as the same card the agent used to send itself: before we
        // advertised `session.compaction`, the adapter reported a compaction as
        // a synthetic `Compact conversation` tool call with kind `think`
        // (verified: claude-agent-acp 0.115.0
        // dist/tool-calls/reporters/compaction.js). Declaring the capability
        // replaces that report with `compaction_update`, so translating it back
        // into the same shape keeps the card — and fills in the one thing that
        // report never carried: what the compaction actually summarised.
        //
        // `summary` has patch semantics: omitted leaves the stored summary
        // unchanged, `null` and `[]` both clear it (verified:
        // agent-client-protocol-schema-1.25.0/src/v1/client.rs:805-812). So
        // `content` is only set when this update actually carries summary text;
        // a status-only update must not be read as "the summary is gone".
        SessionUpdate::CompactionUpdate(update) => {
            let summary = compaction_summary_text(update);
            let first = !matches!(update.status, CompactionStatus::InProgress);
            events.push(AgentStreamEvent::AcpToolCall(AcpToolCallEventData {
                session_id,
                update: AcpToolCallUpdateData {
                    session_update: if first {
                        AcpToolCallSessionUpdateKind::ToolCallUpdate
                    } else {
                        AcpToolCallSessionUpdateKind::ToolCall
                    },
                    tool_call_id: update.compaction_id.to_string(),
                    status: Some(map_compaction_status(&update.status)),
                    title: Some(COMPACTION_TITLE.to_owned()),
                    // `Think` maps to `Execute` for every other tool call, so
                    // the compaction card keeps the same kind it always had.
                    kind: Some(AcpToolCallKind::Execute),
                    raw_input: None,
                    raw_output: None,
                    content: summary.map(|text| {
                        vec![AcpToolCallContentItem::Content {
                            content: AcpToolCallTextBlock {
                                block_type: AcpToolCallTextBlockType::Text,
                                text,
                            },
                        }]
                    }),
                    locations: None,
                },
                meta: None,
            }));
        }

        _ => {
            debug!("Unknown SessionUpdate variant received, skipping");
        }
    }

    events
}

/// Exact text of the warning `codex` emits when the configured model slug is
/// not in its built-in model catalog (verified: openai/codex rust-v0.172.0
/// `codex-rs/core/src/session/turn_context.rs` `maybe_emit_model_warnings_for_turn`).
/// codex-acp forwards that `Warning` event to clients that do not declare
/// session notices as a standalone agent message chunk
/// `"Warning: {message}\n\n"` (verified: @agentclientprotocol/codex-acp 2.13.0
/// `dist/index.js` `createWarningEvent`). Every bridged non-OpenAI model hits
/// it on every turn, so it is noise in the transcript; the bridge already
/// supplies `model_context_window` for the part that matters.
const CODEX_FALLBACK_METADATA_WARNING_PREFIX: &str = "Warning: Model metadata for `";
const CODEX_FALLBACK_METADATA_WARNING_SUFFIX: &str =
    "` not found. Defaulting to fallback metadata; this can degrade performance and cause issues.";

/// Return the model slug when `text` is exactly codex's fallback-metadata
/// warning chunk (optionally followed by whitespace), otherwise `None`.
/// Anything else, including model output that merely quotes the warning,
/// passes through untouched.
fn codex_fallback_metadata_warning_model(text: &str) -> Option<&str> {
    let slug = text
        .trim_end()
        .strip_prefix(CODEX_FALLBACK_METADATA_WARNING_PREFIX)?
        .strip_suffix(CODEX_FALLBACK_METADATA_WARNING_SUFFIX)?;
    (!slug.is_empty() && !slug.contains('`') && !slug.contains('\n')).then_some(slug)
}

pub(crate) fn permission_request_to_event_data(request: &RequestPermissionRequest) -> AcpPermissionEventData {
    AcpPermissionEventData::Request(AcpPermissionRequestData {
        session_id: request.session_id.to_string(),
        tool_call: map_permission_tool_call(&request.tool_call),
        options: request.options.iter().map(map_permission_option).collect(),
        meta: request.meta.clone(),
    })
}

fn map_sdk_tool_status(sdk: &SdkToolCallStatus) -> AcpToolCallStatus {
    match sdk {
        SdkToolCallStatus::Pending => AcpToolCallStatus::Pending,
        SdkToolCallStatus::InProgress => AcpToolCallStatus::InProgress,
        SdkToolCallStatus::Completed => AcpToolCallStatus::Completed,
        SdkToolCallStatus::Failed => AcpToolCallStatus::Failed,
        _ => AcpToolCallStatus::Pending,
    }
}

const ACP_RAW_OUTPUT_INLINE_IMAGE_LIMIT: usize = 64 * 1024;

fn sanitize_raw_output(raw_output: Option<serde_json::Value>) -> Option<serde_json::Value> {
    let mut value = raw_output?;
    sanitize_inline_image_result(&mut value);
    Some(value)
}

fn sanitize_inline_image_result(value: &mut serde_json::Value) {
    let Some(obj) = value.as_object_mut() else {
        return;
    };

    let saved_path = obj
        .get("saved_path")
        .and_then(|v| v.as_str())
        .filter(|path| !path.is_empty())
        .map(str::to_owned);
    // Strip any oversized inline-image `result` regardless of whether the image was
    // saved to disk. Older codex versions and interrupted/failed generations may emit
    // the multi-MB base64 without a `saved_path`; that payload must never reach the
    // WebSocket broadcast or SQLite either. `saved_path` only decides whether we attach
    // the structured `image { path, mime_type, source }` object below.
    let should_omit = obj
        .get("result")
        .and_then(|v| v.as_str())
        .map(is_probably_inline_image_result)
        .unwrap_or(false);

    if !should_omit {
        if obj.get("image").is_none()
            && let Some(path) = saved_path.as_deref().filter(|path| is_probably_image_path(path))
        {
            insert_image_output(obj, path);
        }
        return;
    }

    let result_len = obj.get("result").and_then(|v| v.as_str()).map(str::len).unwrap_or(0);
    obj.remove("result");
    obj.insert("result_omitted".to_owned(), serde_json::Value::Bool(true));
    obj.insert(
        "result_omitted_reason".to_owned(),
        serde_json::Value::String("image_base64".to_owned()),
    );
    obj.insert(
        "result_bytes".to_owned(),
        serde_json::Value::Number(serde_json::Number::from(result_len)),
    );

    if let Some(path) = saved_path {
        insert_image_output(obj, &path);
    }
}

fn is_probably_inline_image_result(value: &str) -> bool {
    value.len() > ACP_RAW_OUTPUT_INLINE_IMAGE_LIMIT
        && (value.starts_with("iVBORw0KGgo")
            || value.starts_with("/9j/")
            || value.starts_with("UklGR")
            || value.starts_with("data:image/"))
}

fn mime_type_from_image_path(path: &str) -> &'static str {
    let lower = path.to_ascii_lowercase();
    if lower.ends_with(".jpg") || lower.ends_with(".jpeg") {
        "image/jpeg"
    } else if lower.ends_with(".webp") {
        "image/webp"
    } else if lower.ends_with(".gif") {
        "image/gif"
    } else {
        "image/png"
    }
}

fn is_probably_image_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.ends_with(".png")
        || lower.ends_with(".jpg")
        || lower.ends_with(".jpeg")
        || lower.ends_with(".webp")
        || lower.ends_with(".gif")
}

fn insert_image_output(obj: &mut serde_json::Map<String, serde_json::Value>, path: &str) {
    let mime_type = mime_type_from_image_path(path);
    obj.insert(
        "image".to_owned(),
        serde_json::json!({
            "path": path,
            "mime_type": mime_type,
            "source": "codex_image_generation"
        }),
    );
}

fn normalize_tool_status(
    sdk_status: Option<&SdkToolCallStatus>,
    raw_output: Option<&serde_json::Value>,
) -> Option<AcpToolCallStatus> {
    let image_saved = raw_output
        .and_then(|v| v.get("image"))
        .and_then(|v| v.get("path"))
        .and_then(|v| v.as_str())
        .filter(|path| !path.is_empty())
        .is_some();

    // Only force `completed` when the image is on disk AND the agent did not already
    // report a terminal status. Codex stalls by leaving the final event as
    // `generating`/`in_progress`, but a genuine `failed` must be preserved as-is.
    match (image_saved, sdk_status.map(map_sdk_tool_status)) {
        (true, None | Some(AcpToolCallStatus::Pending | AcpToolCallStatus::InProgress)) => {
            Some(AcpToolCallStatus::Completed)
        }
        (_, status) => status,
    }
}

fn normalize_raw_output_status(raw_output: &mut Option<serde_json::Value>, status: Option<&AcpToolCallStatus>) {
    let Some(AcpToolCallStatus::Completed) = status else {
        return;
    };
    let Some(obj) = raw_output.as_mut().and_then(|v| v.as_object_mut()) else {
        return;
    };
    obj.insert("status".to_owned(), serde_json::Value::String("completed".to_owned()));
}

/// Title of the compaction card, matching the one the adapter sends on the
/// tool-call presentation (verified: claude-agent-acp 0.115.0
/// `dist/tool-calls/reporters/compaction.js` `const TITLE`).
const COMPACTION_TITLE: &str = "Compact conversation";

/// The summary text this update carries, or `None` when it carries none.
///
/// `None` covers both "omitted" (leave what is stored alone) and "cleared":
/// neither should overwrite a card that already shows a summary with an empty
/// one, and a cleared summary has no text to show either way.
fn compaction_summary_text(update: &CompactionUpdate) -> Option<String> {
    // `Option<Option<&T>>`: the outer layer is "was the field present at all",
    // the inner one "was it JSON null" (verified:
    // agent-client-protocol-schema-1.25.0/src/serde_util.rs:669). Both absent
    // and null mean this update carries no summary text to show.
    let blocks = update.summary.as_opt_ref().flatten()?;
    let text = blocks
        .iter()
        .filter_map(|block| match block {
            ContentBlock::Text(text) => Some(text.text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n\n");
    (!text.trim().is_empty()).then_some(text)
}

/// A compaction's status in the tool-call vocabulary. `Cancelled` has no
/// counterpart there — ACP's `ToolCallStatus` never had one — and reads as
/// `Failed` rather than as a silently completed compaction.
fn map_compaction_status(status: &CompactionStatus) -> AcpToolCallStatus {
    match status {
        CompactionStatus::InProgress => AcpToolCallStatus::InProgress,
        CompactionStatus::Completed => AcpToolCallStatus::Completed,
        CompactionStatus::Failed | CompactionStatus::Cancelled => AcpToolCallStatus::Failed,
        _ => AcpToolCallStatus::Completed,
    }
}

fn map_sdk_tool_kind(kind: &SdkToolKind) -> AcpToolCallKind {
    match kind {
        SdkToolKind::Read | SdkToolKind::Search => AcpToolCallKind::Read,
        SdkToolKind::Edit | SdkToolKind::Delete | SdkToolKind::Move => AcpToolCallKind::Edit,
        SdkToolKind::Execute
        | SdkToolKind::Think
        | SdkToolKind::Fetch
        | SdkToolKind::SwitchMode
        | SdkToolKind::Other
        | _ => AcpToolCallKind::Execute,
    }
}

fn map_sdk_permission_option_kind(kind: SdkPermissionOptionKind) -> AcpPermissionOptionKind {
    match kind {
        SdkPermissionOptionKind::AllowOnce => AcpPermissionOptionKind::AllowOnce,
        SdkPermissionOptionKind::AllowAlways => AcpPermissionOptionKind::AllowAlways,
        SdkPermissionOptionKind::RejectOnce => AcpPermissionOptionKind::RejectOnce,
        SdkPermissionOptionKind::RejectAlways => AcpPermissionOptionKind::RejectAlways,
        _ => AcpPermissionOptionKind::RejectOnce,
    }
}

fn map_permission_tool_call(tool_call: &SdkToolCallUpdate) -> AcpPermissionToolCall {
    AcpPermissionToolCall {
        tool_call_id: tool_call.tool_call_id.to_string(),
        status: tool_call.fields.status.as_ref().map(map_sdk_tool_status),
        title: tool_call.fields.title.clone(),
        kind: tool_call.fields.kind.as_ref().map(map_sdk_tool_kind),
        raw_input: tool_call.fields.raw_input.clone(),
        raw_output: tool_call.fields.raw_output.clone(),
        content: tool_call
            .fields
            .content
            .as_ref()
            .and_then(|content| map_tool_call_content(content)),
        locations: tool_call
            .fields
            .locations
            .as_ref()
            .and_then(|locations| map_tool_call_locations(locations)),
        meta: tool_call.meta.clone(),
    }
}

fn map_permission_option(option: &PermissionOption) -> AcpPermissionOptionData {
    AcpPermissionOptionData {
        option_id: option.option_id.to_string(),
        name: option.name.clone(),
        kind: map_sdk_permission_option_kind(option.kind),
        meta: option.meta.clone(),
    }
}

fn map_tool_call_content(content: &[SdkToolCallContent]) -> Option<Vec<AcpToolCallContentItem>> {
    let items: Vec<AcpToolCallContentItem> = content
        .iter()
        .filter_map(|item| match item {
            SdkToolCallContent::Content(content) => match &content.content {
                ContentBlock::Text(text) => Some(AcpToolCallContentItem::Content {
                    content: AcpToolCallTextBlock {
                        block_type: AcpToolCallTextBlockType::Text,
                        text: text.text.clone(),
                    },
                }),
                _ => None,
            },
            SdkToolCallContent::Diff(diff) => Some(AcpToolCallContentItem::Diff {
                path: diff.path.to_string_lossy().into_owned(),
                old_text: diff.old_text.clone(),
                new_text: diff.new_text.clone(),
            }),
            SdkToolCallContent::Terminal(_) => None,
            _ => None,
        })
        .collect();

    if items.is_empty() { None } else { Some(items) }
}

fn map_tool_call_locations(locations: &[SdkToolCallLocation]) -> Option<Vec<AcpToolCallLocationItem>> {
    (!locations.is_empty()).then(|| {
        locations
            .iter()
            .map(|loc| AcpToolCallLocationItem {
                path: loc.path.to_string_lossy().into_owned(),
            })
            .collect()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_client_protocol::schema::MaybeUndefined;
    use agent_client_protocol::v1::schema::ContentChunk;

    const CODEX_WARNING_CHUNK: &str = "Warning: Model metadata for `z-ai/glm-5.3-flash` not found. \
         Defaulting to fallback metadata; this can degrade performance and cause issues.\n\n";

    fn agent_text_chunk(text: &str) -> SessionNotification {
        SessionNotification::new(
            "sess-1",
            SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::from(text))),
        )
    }

    #[test]
    fn codex_fallback_metadata_warning_chunk_is_dropped() {
        assert_eq!(
            codex_fallback_metadata_warning_model(CODEX_WARNING_CHUNK),
            Some("z-ai/glm-5.3-flash")
        );
        assert!(session_notification_to_events(&agent_text_chunk(CODEX_WARNING_CHUNK)).is_empty());
    }

    #[test]
    fn text_quoting_the_warning_alongside_other_content_passes_through() {
        let quoted = format!("The log said: {CODEX_WARNING_CHUNK}");
        let events = session_notification_to_events(&agent_text_chunk(&quoted));
        assert_eq!(events.len(), 1);
        match &events[0] {
            AgentStreamEvent::Text(text) => assert_eq!(text.content, quoted),
            other => panic!("expected a text event, got {other:?}"),
        }
    }

    #[test]
    fn other_codex_warnings_pass_through() {
        let other = "Warning: Model `gpt-5` is deprecated.\n\n";
        assert_eq!(codex_fallback_metadata_warning_model(other), None);
        assert_eq!(session_notification_to_events(&agent_text_chunk(other)).len(), 1);

        let empty_slug = "Warning: Model metadata for `` not found. \
             Defaulting to fallback metadata; this can degrade performance and cause issues.";
        assert_eq!(codex_fallback_metadata_warning_model(empty_slug), None);
    }

    // --- context compaction (C3) ----------------------------------------
    //
    // These pin the two things that make the card trustworthy: a status-only
    // update must not read as "the summary is gone", and a cancelled
    // compaction must not read as a completed one.

    fn compaction(update: CompactionUpdate) -> SessionNotification {
        SessionNotification::new("sess-1", SessionUpdate::CompactionUpdate(update))
    }

    fn compaction_card(notification: &SessionNotification) -> AcpToolCallUpdateData {
        let events = session_notification_to_events(notification);
        match events.into_iter().next() {
            Some(AgentStreamEvent::AcpToolCall(data)) => data.update,
            other => panic!("expected a tool-call card, got {other:?}"),
        }
    }

    #[test]
    fn a_completed_compaction_carries_its_summary_as_the_card_content() {
        let mut update = CompactionUpdate::new("cmp-1", CompactionStatus::Completed);
        update.summary = MaybeUndefined::Value(vec![ContentBlock::from("Only ever post to bilibili.")]);

        let card = compaction_card(&compaction(update));
        assert_eq!(card.title.as_deref(), Some("Compact conversation"));
        let content = card.content.expect("a completed compaction with a summary shows it");
        match &content[0] {
            AcpToolCallContentItem::Content { content } => {
                assert_eq!(content.text, "Only ever post to bilibili.");
            }
            other => panic!("expected text content, got {other:?}"),
        }
    }

    #[test]
    fn a_status_only_update_carries_no_content_rather_than_empty_content() {
        // `summary` omitted means "leave what you have"; sending empty content
        // would blank a card that is already showing the summary.
        let update = CompactionUpdate::new("cmp-1", CompactionStatus::InProgress);
        assert!(compaction_card(&compaction(update)).content.is_none());
    }

    #[test]
    fn a_cleared_summary_is_not_reported_as_text() {
        let mut update = CompactionUpdate::new("cmp-1", CompactionStatus::Completed);
        update.summary = MaybeUndefined::Null;
        assert!(compaction_card(&compaction(update)).content.is_none());

        let mut emptied = CompactionUpdate::new("cmp-2", CompactionStatus::Completed);
        emptied.summary = MaybeUndefined::Value(Vec::new());
        assert!(compaction_card(&compaction(emptied)).content.is_none());
    }

    #[test]
    fn a_cancelled_compaction_does_not_read_as_a_completed_one() {
        let update = CompactionUpdate::new("cmp-1", CompactionStatus::Cancelled);
        let card = compaction_card(&compaction(update));
        assert!(
            matches!(card.status, Some(AcpToolCallStatus::Failed)),
            "a compaction that never finished must not show as finished: {:?}",
            card.status
        );
    }

    #[test]
    fn an_in_progress_compaction_opens_the_card_and_a_terminal_one_updates_it() {
        let opening = compaction_card(&compaction(CompactionUpdate::new(
            "cmp-1",
            CompactionStatus::InProgress,
        )));
        assert!(matches!(opening.session_update, AcpToolCallSessionUpdateKind::ToolCall));

        let closing = compaction_card(&compaction(CompactionUpdate::new("cmp-1", CompactionStatus::Completed)));
        assert!(matches!(
            closing.session_update,
            AcpToolCallSessionUpdateKind::ToolCallUpdate
        ));
    }
}
