-- Nothing is lost: where a branch was before it moved other than forward (an undo point, with
-- its commit kept under `refs/turnout/undo/<branch>/<created_at>`), and where it was when a
-- message was given to an agent. Both are kept for 30 days; the uncommitted work in them keeps its
-- blobs in the vault.
CREATE TABLE undo_points (
    id            TEXT PRIMARY KEY,       -- UUIDv7
    project_id    TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    branch        TEXT NOT NULL,
    commit_sha    TEXT NOT NULL,
    manifest_json TEXT,                   -- uncommitted work then; NULL = none
    reason        TEXT NOT NULL,          -- UndoReason
    by_name       TEXT,                   -- a chat's title or a node's name
    created_at    INTEGER NOT NULL,
    UNIQUE (project_id, branch, created_at)
);

CREATE TABLE message_states (
    event_id      TEXT PRIMARY KEY REFERENCES session_events(id) ON DELETE CASCADE,
    block_id      TEXT NOT NULL REFERENCES blocks(id) ON DELETE CASCADE,
    project_id    TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    branch        TEXT NOT NULL,
    commit_sha    TEXT NOT NULL,
    manifest_json TEXT,
    created_at    INTEGER NOT NULL
);
CREATE INDEX message_states_branch ON message_states (project_id, branch, created_at);
