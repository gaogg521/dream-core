-- Declare that Claude Code takes a client-supplied system prompt through
-- `session/new`'s `_meta.systemPrompt`.
--
-- Why this is a catalog flag and not a `backend == "claude"` check: the
-- catalog row is the single source of truth for what an agent's CLI can do
-- (see `mode_normalize::agent_metadata_uses_meta_resume`). Backend-name
-- sniffing would also be wrong on the facts — the same `claude` backend name
-- covers adapter versions that predate the field.
--
-- Verified against the bundled adapter, not inferred:
-- `@agentclientprotocol/claude-agent-acp/dist/v1/acp-agent.js:8080` reads
-- `params._meta?.systemPrompt`, and `dist/client-system-prompt.js`
-- (`sessionSystemPrompt`) forwards an object's `append` into the SDK's
-- `{type:"preset", preset:"claude_code", append}`.
--
-- What it buys: an assistant's rules land in the system prompt, where Claude
-- Code already keeps `CLAUDE.md`-class standing instructions. That layer is
-- rebuilt every turn and is not part of the history a compaction summarizes,
-- so a rule stated there cannot be summarized away — which is exactly how a
-- session told to stay on one platform ended up publishing to three others.
--
-- Only rows that do not already carry the key are written: an operator who
-- turned it off must stay off.

UPDATE agent_metadata
SET behavior_policy = json_set(
        COALESCE(NULLIF(behavior_policy, ''), '{}'),
        '$.system_prompt_via_meta_field',
        json('true')
    ),
    updated_at = unixepoch('now','subsec')*1000
WHERE agent_id = '2d23ff1c'  -- Claude Code
  AND (behavior_policy IS NULL OR behavior_policy = '' OR json_valid(behavior_policy))
  AND json_extract(COALESCE(NULLIF(behavior_policy, ''), '{}'), '$.system_prompt_via_meta_field') IS NULL;
