-- What the user decided about a dashboard (`turnout_protocol::dashboards`; its files are artifacts, its
-- data is a file of its own and never in this database). Only the authenticated user API writes
-- `mode`, `tell` and `paused`.
CREATE TABLE dashboard_state (
    project_id  TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    name        TEXT NOT NULL,
    -- The mode the user chose, and the hash of the backend.js it was chosen for: from `start_chats`
    -- up it holds only for that backend.
    mode        TEXT NOT NULL DEFAULT 'read_project',
    mode_hash   TEXT,
    -- Chats are told about it, for the description, prompt and branches that hashed to `tell_hash`.
    tell        INTEGER NOT NULL DEFAULT 0,
    tell_hash   TEXT,
    -- Chats started and messages sent since the user last said continue; `paused` once over the limit.
    turns       INTEGER NOT NULL DEFAULT 0,
    paused      INTEGER NOT NULL DEFAULT 0,
    -- When its folder vanished (its data goes 30 days later); null while it is there.
    gone_at     INTEGER,
    PRIMARY KEY (project_id, name)
);

-- Chats that a dashboard started (`chats.start`).
CREATE TABLE dashboard_chats (
    block_id    TEXT PRIMARY KEY REFERENCES blocks(id) ON DELETE CASCADE,
    project_id  TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    name        TEXT NOT NULL,
    created_at  INTEGER NOT NULL
);
CREATE INDEX dashboard_chats_by_dashboard ON dashboard_chats (project_id, name);
