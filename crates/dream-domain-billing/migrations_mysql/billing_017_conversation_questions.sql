-- MySQL twin of migrations/billing_017_conversation_questions.sql. Indexes are
-- declared inline so a re-run stays a no-op.
CREATE TABLE IF NOT EXISTS one_conversation_questions (
    id              VARCHAR(64)  NOT NULL PRIMARY KEY,
    enterprise_id   VARCHAR(191) NOT NULL,
    user_id         VARCHAR(191) NOT NULL,
    conversation_id VARCHAR(128) NOT NULL,
    message_id      VARCHAR(128) NOT NULL,
    content         MEDIUMTEXT   NOT NULL,
    asked_at        BIGINT       NOT NULL,
    created_at      BIGINT       NOT NULL,
    UNIQUE KEY uq_one_conv_questions_message (user_id, conversation_id, message_id),
    KEY idx_one_conv_questions_ent (enterprise_id, asked_at),
    KEY idx_one_conv_questions_conversation (conversation_id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_as_cs;
