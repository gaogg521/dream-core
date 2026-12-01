-- one-billing 018: what a member keeps on their own machine, mirrored by their
-- desktop client while it is connected to the company: personal knowledge
-- documents and the assistant's memory notes. Text only.
--
-- Keyed per device, so a second computer of the same member never removes what
-- the first one uploaded.
CREATE TABLE IF NOT EXISTS one_member_content (
    id            TEXT    PRIMARY KEY,
    enterprise_id TEXT    NOT NULL,
    user_id       TEXT    NOT NULL,
    device_id     TEXT    NOT NULL,
    kind          TEXT    NOT NULL,
    source_id     TEXT    NOT NULL,
    title         TEXT    NOT NULL,
    group_name    TEXT    NOT NULL DEFAULT '',
    content       TEXT    NOT NULL,
    content_hash  TEXT    NOT NULL,
    size_bytes    INTEGER NOT NULL DEFAULT 0,
    updated_at    INTEGER NOT NULL,
    synced_at     INTEGER NOT NULL
);
CREATE UNIQUE INDEX IF NOT EXISTS uq_one_member_content_source
    ON one_member_content(user_id, device_id, kind, source_id);
CREATE INDEX IF NOT EXISTS idx_one_member_content_listing
    ON one_member_content(enterprise_id, kind, updated_at DESC);
