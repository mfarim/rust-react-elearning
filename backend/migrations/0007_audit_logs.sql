-- Append-only audit trail for security-relevant actions: sign-ins, password changes, impersonation
-- (including every write made while impersonating), and account management by admins.
--
-- The application only ever inserts into this table; there is no update or delete endpoint.
-- actor_email is copied so the trail stays readable after a user is deleted.

CREATE TABLE audit_logs (
    id                   BIGSERIAL    PRIMARY KEY,
    actor_user_id        BIGINT       REFERENCES users (id) ON DELETE SET NULL,
    actor_email          VARCHAR(255) NOT NULL,
    impersonator_user_id BIGINT       REFERENCES users (id) ON DELETE SET NULL,
    action               VARCHAR(64)  NOT NULL,
    target_type          VARCHAR(32),
    target_id            BIGINT,
    details              JSONB        NOT NULL DEFAULT '{}'::jsonb,
    ip_address           VARCHAR(64),
    created_at           TIMESTAMP    NOT NULL DEFAULT NOW()
);

-- The admin page lists the newest entries first, optionally filtered by action or actor.
CREATE INDEX idx_audit_logs_created ON audit_logs (id DESC);
CREATE INDEX idx_audit_logs_action ON audit_logs (action, id DESC);
CREATE INDEX idx_audit_logs_actor ON audit_logs (actor_user_id, id DESC);
