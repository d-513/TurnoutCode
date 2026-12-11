-- Turnout Code V1 — auxiliary Hub tables required by the implementation but not listed in
-- the blueprint's core schema. Owned by workstream W2 (hub core); W3 reads/writes
-- `github_sync_state` and `join_tokens` (validation on iroh handshake).

-- One-time join tokens minted by POST /api/v1/nodes/join-tokens or by the scheduler when
-- asking a provider to spawn a child VM. Only the BLAKE3 hash of the token is stored.
CREATE TABLE join_tokens (
    token_hash      TEXT PRIMARY KEY,            -- hex blake3(token)
    node_id         TEXT NOT NULL,               -- node id the joining daemon will receive
    parent_node_id  TEXT REFERENCES nodes(id) ON DELETE CASCADE,
    name            TEXT NOT NULL,
    expires_at      INTEGER NOT NULL,
    used_at         INTEGER
);

-- Bearer session tokens issued by POST /api/v1/auth/login (hash only).
CREATE TABLE api_sessions (
    token_hash      TEXT PRIMARY KEY,
    created_at      INTEGER NOT NULL,
    expires_at      INTEGER NOT NULL
);

-- Workspaces on nodes: (node, project, branch) -> path + deterministic port slot.
CREATE TABLE workspaces (
    node_id         TEXT NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
    project_id      TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    branch          TEXT NOT NULL,
    path            TEXT NOT NULL,
    slot_id         INTEGER NOT NULL,            -- ports: 10000 + slot_id * 100
    kind            TEXT NOT NULL,               -- 'worktree' | 'clone'
    updated_at      INTEGER NOT NULL,
    PRIMARY KEY (node_id, project_id, branch),
    UNIQUE (node_id, slot_id)
);

-- GitHub ETag polling state (W3 github sync).
CREATE TABLE github_sync_state (
    project_id      TEXT PRIMARY KEY REFERENCES projects(id) ON DELETE CASCADE,
    pulls_etag      TEXT,
    last_polled_at  INTEGER NOT NULL DEFAULT 0,
    last_fetch_at   INTEGER NOT NULL DEFAULT 0
);

-- Hub -> node harness profile assignment (which profile a block's harness should use).
CREATE TABLE harness_profile_bindings (
    harness         TEXT PRIMARY KEY,            -- HarnessKind
    profile_id      TEXT NOT NULL REFERENCES harness_profiles(id) ON DELETE CASCADE
);

CREATE INDEX idx_blocks_project_branch ON blocks(project_id, branch);
CREATE INDEX idx_blocks_status ON blocks(status);
CREATE UNIQUE INDEX idx_session_events_block_seq ON session_events(block_id, seq);
