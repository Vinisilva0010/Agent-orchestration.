-- Phase 7: people talk to agents on Telegram.
--
-- `server telegram` (a separate process from `server serve`, the only one that
-- holds the bot token) reads messages from the bot and acts for the person
-- linked to the chat, with the same rules as the web interface. It connects
-- with the server's role. Approvals are never decided on Telegram: the bot
-- sends a link to the workspace instead.

-- One-time codes a signed-in person creates in the interface and sends to the
-- bot as "/vincular CODE". Only the SHA-256 is kept; a code works once, for
-- 10 minutes.
CREATE TABLE telegram_link_codes (
    code_sha256  BYTEA       PRIMARY KEY CHECK (length(code_sha256) = 32),
    user_id      BIGINT      NOT NULL REFERENCES users (id),
    created_at   TIMESTAMPTZ NOT NULL DEFAULT now(),
    expires_at   TIMESTAMPTZ NOT NULL,
    used_at      TIMESTAMPTZ
);
CREATE INDEX telegram_link_codes_by_user ON telegram_link_codes (user_id);

-- A person's linked private chat, and the agent they are talking to there.
CREATE TABLE telegram_links (
    user_id    BIGINT      PRIMARY KEY REFERENCES users (id),
    chat_id    BIGINT      NOT NULL UNIQUE,
    agent_id   TEXT        REFERENCES agents (id),
    linked_at  TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- Tasks started from Telegram, and what the bot already told the chat about
-- each: the run status and the number of messages at that moment, so a new
-- answer in the same conversation is noticed too.
CREATE TABLE telegram_tasks (
    task_start_id      BIGINT      PRIMARY KEY REFERENCES task_starts (id),
    chat_id            BIGINT      NOT NULL,
    notified_status    TEXT,
    notified_messages  INTEGER     NOT NULL DEFAULT 0,
    created_at         TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX telegram_tasks_open ON telegram_tasks (task_start_id)
    WHERE notified_status IS NULL OR notified_status NOT IN ('refused');

-- Bot messages that carry an agent's answer: replying to one of them
-- continues that conversation.
CREATE TABLE telegram_answers (
    chat_id        BIGINT NOT NULL,
    message_id     BIGINT NOT NULL,
    task_start_id  BIGINT NOT NULL REFERENCES task_starts (id),
    PRIMARY KEY (chat_id, message_id)
);

-- Where the bot stopped reading updates, and its user name for the interface.
CREATE TABLE telegram_state (
    id             BOOLEAN PRIMARY KEY DEFAULT true CHECK (id),
    update_offset  BIGINT  NOT NULL DEFAULT 0,
    bot_username   TEXT    CHECK (bot_username IS NULL OR bot_username ~ '^[A-Za-z0-9_]{5,64}$')
);
INSERT INTO telegram_state DEFAULT VALUES;

GRANT SELECT, INSERT, UPDATE (used_at), DELETE ON telegram_link_codes TO ao_server;
GRANT SELECT, INSERT, UPDATE (agent_id), DELETE ON telegram_links TO ao_server;
GRANT SELECT, INSERT, UPDATE (notified_status, notified_messages) ON telegram_tasks TO ao_server;
GRANT SELECT, INSERT ON telegram_answers TO ao_server;
GRANT SELECT, UPDATE (update_offset, bot_username) ON telegram_state TO ao_server;

-- Linking and unlinking are security events.
CREATE FUNCTION audit_telegram_links() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp AS $$
BEGIN
    IF TG_OP = 'INSERT' THEN
        PERFORM audit_append('telegram.linked', NEW.user_id::text, '{}'::jsonb);
        RETURN NEW;
    ELSIF TG_OP = 'DELETE' THEN
        PERFORM audit_append('telegram.unlinked', OLD.user_id::text, '{}'::jsonb);
        RETURN OLD;
    END IF;
    RETURN NEW;
END;
$$;

CREATE TRIGGER telegram_links_audit
    AFTER INSERT OR DELETE ON telegram_links
    FOR EACH ROW EXECUTE FUNCTION audit_telegram_links();
