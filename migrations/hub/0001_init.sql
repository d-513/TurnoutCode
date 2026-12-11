-- Turnout Code V1 — Hub core schema (verbatim from docs/V1_Blueprint.md §9).
-- NOTE: `PRAGMA foreign_keys = ON` and `PRAGMA journal_mode = WAL` cannot run inside the
-- sqlx migration transaction; they are set on every connection by
-- `crates/hub/src/db/mod.rs` (SqliteConnectOptions::foreign_keys(true).journal_mode(Wal)).
-- All *_at columns are Unix epoch milliseconds. IDs are UUIDv7 strings.
CREATE TABLE projects (
    id              TEXT PRIMARY KEY,       -- UUIDv7
    name            TEXT NOT NULL,
    bare_repo_path  TEXT NOT NULL,
    origin_url      TEXT,
    github_owner    TEXT,
    github_repo     TEXT,
    default_branch  TEXT NOT NULL DEFAULT 'main',
    created_at      INTEGER NOT NULL
);

CREATE TABLE nodes (
    id                TEXT PRIMARY KEY,     -- UUIDv7
    parent_node_id    TEXT REFERENCES nodes(id) ON DELETE SET NULL,
    name              TEXT NOT NULL,
    endpoint_id       TEXT UNIQUE,          -- iroh EndpointId (null while provisioning)
    isolation_tier    TEXT NOT NULL,        -- 'host' | 'sandboxed'
    capabilities_json TEXT NOT NULL,        -- { runner: {...}, providers: [...] }
    provider_instance TEXT,                 -- VM/container ID on parent provider
    status            TEXT NOT NULL,        -- 'provisioning'|'online'|'offline'|'destroying'
    last_seen_at      INTEGER NOT NULL
);

CREATE TABLE branch_leases (
    project_id      TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    branch          TEXT NOT NULL,
    holder_node_id  TEXT REFERENCES nodes(id),
    lease_epoch     INTEGER NOT NULL DEFAULT 1, -- Fencing token (incremented on Force Unlock)
    active_count    INTEGER NOT NULL DEFAULT 0, -- Parallel local blocks on holder_node_id
    latest_seq      INTEGER NOT NULL DEFAULT 0,
    base_commit     TEXT,
    updated_at      INTEGER NOT NULL,
    PRIMARY KEY (project_id, branch)
);

CREATE TABLE cas_snapshots (
    project_id      TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    branch          TEXT NOT NULL,
    seq             INTEGER NOT NULL,
    lease_epoch     INTEGER NOT NULL,
    base_commit     TEXT NOT NULL,
    manifest_json   TEXT NOT NULL,
    created_by_node TEXT REFERENCES nodes(id),
    created_at      INTEGER NOT NULL,
    PRIMARY KEY (project_id, branch, seq)
);

CREATE TABLE blocks (
    id              TEXT PRIMARY KEY,       -- UUIDv7 (safe for offline creation)
    project_id      TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    branch          TEXT NOT NULL,
    parent_branch   TEXT,
    title           TEXT NOT NULL,
    kind            TEXT NOT NULL,          -- 'chat' | 'task' | 'plan' | 'merge'
    status          TEXT NOT NULL,          -- 'planned'|'blocked'|'queued_for_lease'|'running'|'needs_approval'|'completed'|'failed'|'merged'
    harness         TEXT NOT NULL,
    permission_mode TEXT NOT NULL,          -- 'auto' | 'bypass' | 'ask'
    target_node_id  TEXT REFERENCES nodes(id),
    plan_mode       INTEGER NOT NULL DEFAULT 0,
    files_changed   INTEGER NOT NULL DEFAULT 0,
    lines_added     INTEGER NOT NULL DEFAULT 0,
    lines_deleted   INTEGER NOT NULL DEFAULT 0,
    created_at      INTEGER NOT NULL,
    updated_at      INTEGER NOT NULL
);

CREATE TABLE block_dependencies (
    parent_block_id  TEXT NOT NULL REFERENCES blocks(id) ON DELETE CASCADE,
    child_block_id   TEXT NOT NULL REFERENCES blocks(id) ON DELETE CASCADE,
    require_approval INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (parent_block_id, child_block_id)
);

CREATE TABLE lease_queue (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    project_id      TEXT NOT NULL,
    branch          TEXT NOT NULL,
    block_id        TEXT NOT NULL REFERENCES blocks(id) ON DELETE CASCADE,
    target_node_id  TEXT NOT NULL REFERENCES nodes(id),
    enqueued_at     INTEGER NOT NULL
);

CREATE TABLE session_events (
    id              TEXT PRIMARY KEY,       -- UUIDv7
    block_id        TEXT NOT NULL REFERENCES blocks(id) ON DELETE CASCADE,
    seq             INTEGER NOT NULL,
    event_type      TEXT NOT NULL,          -- 'user_prompt'|'agent_msg'|'tool_call'|'diff'|'handoff'|'approval_req'|'approval_res'
    payload_json    TEXT NOT NULL,
    created_at      INTEGER NOT NULL
);

CREATE TABLE github_prs (
    project_id      TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    pr_number       INTEGER NOT NULL,
    branch          TEXT NOT NULL,
    title           TEXT NOT NULL,
    state           TEXT NOT NULL,          -- 'draft' | 'open' | 'merged' | 'closed'
    ci_status       TEXT,                   -- 'pending' | 'success' | 'failure'
    unresolved_cnt  INTEGER NOT NULL DEFAULT 0,
    updated_at      INTEGER NOT NULL,
    PRIMARY KEY (project_id, pr_number)
);

CREATE TABLE harness_profiles (
    id              TEXT PRIMARY KEY,
    name            TEXT NOT NULL UNIQUE,
    encrypted_blob  BLOB NOT NULL,          -- Encrypted creds + MCP JSON + config overlay
    updated_at      INTEGER NOT NULL
);

CREATE INDEX idx_session_events_block ON session_events(block_id, seq);
CREATE INDEX idx_lease_queue_branch ON lease_queue(project_id, branch, id);
CREATE INDEX idx_nodes_parent ON nodes(parent_node_id);
