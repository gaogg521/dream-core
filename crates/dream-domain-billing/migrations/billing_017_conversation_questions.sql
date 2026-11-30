-- one-billing 017: the questions a member typed, synced by their desktop
-- client while it is connected to the company. Only the user's own input is
-- stored here: no assistant replies, tool traffic or attachment contents (a
-- full transcript is still uploaded on demand only, see billing_009).
--
-- Keyed by (user_id, conversation_id, message_id): conversation ids are minted
-- by each member's own client, so they are only unique per member, and the
-- message id makes a retried upload idempotent.
CREATE TABLE IF NOT EXISTS one_conversation_questions (
    id              TEXT    PRIMARY KEY,
    enterprise_id   TEXT    NOT NULL,
    user_id         TEXT    NOT NULL,
    conversation_id TEXT    NOT NULL,
    message_id      TEXT    NOT NULL,
    content         TEXT    NOT NULL,
    asked_at        INTEGER NOT NULL,
    created_at      INTEGER NOT NULL
);
CREATE UNIQUE INDEX IF NOT EXISTS uq_one_conv_questions_message
    ON one_conversation_questions(user_id, conversation_id, message_id);
CREATE INDEX IF NOT EXISTS idx_one_conv_questions_ent
    ON one_conversation_questions(enterprise_id, asked_at DESC);
CREATE INDEX IF NOT EXISTS idx_one_conv_questions_conversation
    ON one_conversation_questions(conversation_id);
