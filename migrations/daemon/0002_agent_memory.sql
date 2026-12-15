-- An agent's session in a chat. It outlives the agent's process. The conversation ends at
-- `cursor`, as named by the agent in the session `cursor_session`, unless that is NULL.
CREATE TABLE agent_sessions (
    block_id        TEXT NOT NULL,
    harness         TEXT NOT NULL,
    session_id      TEXT NOT NULL,
    cursor_session  TEXT,
    cursor          TEXT,
    PRIMARY KEY (block_id, harness)
);
-- The user's messages that session has been given, oldest first, and the cursor right before each.
CREATE TABLE agent_prompts (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    block_id        TEXT NOT NULL,
    harness         TEXT NOT NULL,
    event_id        TEXT NOT NULL,
    cursor_session  TEXT,
    cursor          TEXT,
    UNIQUE (block_id, harness, event_id)
);
DELETE FROM meta WHERE key LIKE 'acp_session:%';
-- The message of the user that the agent was given last.
ALTER TABLE cached_blocks ADD COLUMN turn TEXT;
-- Waiting events don't say what they are about.
DELETE FROM outbox;
