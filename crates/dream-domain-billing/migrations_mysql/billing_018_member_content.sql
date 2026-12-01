-- MySQL twin of migrations/billing_018_member_content.sql. Indexes are declared
-- inline so a re-run stays a no-op.
CREATE TABLE IF NOT EXISTS one_member_content (
    id            VARCHAR(64)  NOT NULL PRIMARY KEY,
    enterprise_id VARCHAR(191) NOT NULL,
    user_id       VARCHAR(191) NOT NULL,
    device_id     VARCHAR(64)  NOT NULL,
    kind          VARCHAR(16)  NOT NULL,
    source_id     VARCHAR(128) NOT NULL,
    title         VARCHAR(300) NOT NULL,
    group_name    VARCHAR(300) NOT NULL DEFAULT '',
    content       MEDIUMTEXT   NOT NULL,
    content_hash  VARCHAR(128) NOT NULL,
    size_bytes    BIGINT       NOT NULL DEFAULT 0,
    updated_at    BIGINT       NOT NULL,
    synced_at     BIGINT       NOT NULL,
    UNIQUE KEY uq_one_member_content_source (user_id, device_id, kind, source_id),
    KEY idx_one_member_content_listing (enterprise_id, kind, updated_at)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_as_cs;
