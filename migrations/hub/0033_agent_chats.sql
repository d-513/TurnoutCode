-- Chats that agents start (subagents and detached chats), the families they make up, what a chat
-- waits for from them, and reports held back until the chat can be told once.

-- `block_id` was started by chat `parent`. `root`: the user's chat at the top of the family.
CREATE TABLE agent_chats (
    block_id   TEXT PRIMARY KEY REFERENCES blocks(id) ON DELETE CASCADE,
    parent     TEXT NOT NULL REFERENCES blocks(id) ON DELETE CASCADE,
    root       TEXT NOT NULL REFERENCES blocks(id) ON DELETE CASCADE,
    depth      INTEGER NOT NULL,
    detached   INTEGER NOT NULL,
    -- (parent, MCP call): a repeated call starts one chat.
    spawn_call TEXT NOT NULL,
    -- What the chat said with `report` this turn, instead of its last answer.
    report     TEXT,
    -- `context: fork`: the parent's conversation, handed over with the message `fork_event`.
    fork_event   TEXT,
    fork_context TEXT,
    created_at INTEGER NOT NULL,
    UNIQUE (parent, spawn_call)
);
CREATE INDEX agent_chats_parent ON agent_chats (parent);
CREATE INDEX agent_chats_root ON agent_chats (root);

-- Per family (`root` = its first chat, the one the user started).
CREATE TABLE agent_families (
    root        TEXT PRIMARY KEY REFERENCES blocks(id) ON DELETE CASCADE,
    -- Turns that agents started since the user last wrote in the family.
    agent_turns INTEGER NOT NULL DEFAULT 0,
    paused      INTEGER NOT NULL DEFAULT 0
);

-- `wait`: `parent` is told once when `any_of` one / all of the `child` chats of a `wait_id` are done.
CREATE TABLE agent_waits (
    wait_id    TEXT NOT NULL,
    parent     TEXT NOT NULL REFERENCES blocks(id) ON DELETE CASCADE,
    child      TEXT NOT NULL REFERENCES blocks(id) ON DELETE CASCADE,
    any_of     INTEGER NOT NULL,
    created_at INTEGER NOT NULL,
    fired_at   INTEGER,
    PRIMARY KEY (wait_id, child)
);
CREATE INDEX agent_waits_parent ON agent_waits (parent);

-- A report on its way to `parent`. It becomes a message in the chat when the chat can be told:
-- idle, and not waiting for others.
CREATE TABLE held_reports (
    parent     TEXT NOT NULL REFERENCES blocks(id) ON DELETE CASCADE,
    child      TEXT NOT NULL REFERENCES blocks(id) ON DELETE CASCADE,
    kind       TEXT NOT NULL,             -- `AgentMessageKind`
    text       TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    PRIMARY KEY (parent, child)
);
