-- turnoutd local cache: ~/.turnout/local_cache.db (blueprint §6 Offline Mode).
-- Owned by workstream W4 (daemon). Queries use runtime-checked sqlx (`sqlx::query`), not
-- the compile-time macros (DATABASE_URL points at the Hub schema).
-- PRAGMAs (WAL, foreign_keys) are set on connect.

-- Singleton key/value: node_id, hub_endpoint_id, last_connected_at, ...
CREATE TABLE meta (
    key             TEXT PRIMARY KEY,
    value           TEXT NOT NULL
);

-- Mirror of Hub rows relevant to this node (projects, blocks, deps, events) so the
-- Desktop UI keeps working offline. JSON bodies are protocol model structs.
CREATE TABLE cached_projects (
    id              TEXT PRIMARY KEY,
    body_json       TEXT NOT NULL,
    updated_at      INTEGER NOT NULL
);

CREATE TABLE cached_blocks (
    id              TEXT PRIMARY KEY,
    project_id      TEXT NOT NULL,
    branch          TEXT NOT NULL,
    status          TEXT NOT NULL,
    body_json       TEXT NOT NULL,
    created_offline INTEGER NOT NULL DEFAULT 0,
    updated_at      INTEGER NOT NULL
);

CREATE TABLE cached_block_dependencies (
    parent_block_id  TEXT NOT NULL,
    child_block_id   TEXT NOT NULL,
    require_approval INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (parent_block_id, child_block_id)
);

CREATE TABLE cached_session_events (
    id              TEXT PRIMARY KEY,
    block_id        TEXT NOT NULL,
    seq             INTEGER NOT NULL,
    event_type      TEXT NOT NULL,
    payload_json    TEXT NOT NULL,
    created_at      INTEGER NOT NULL,
    synced          INTEGER NOT NULL DEFAULT 0
);
CREATE UNIQUE INDEX idx_cached_events_block_seq ON cached_session_events(block_id, seq);

-- Leases this node holds/held, with the epoch/seq it last synced (reconnect reconciliation).
CREATE TABLE local_leases (
    project_id      TEXT NOT NULL,
    branch          TEXT NOT NULL,
    lease_epoch     INTEGER NOT NULL,
    base_epoch      INTEGER NOT NULL,
    base_seq        INTEGER NOT NULL,
    latest_seq      INTEGER NOT NULL,
    base_commit     TEXT,
    offline         INTEGER NOT NULL DEFAULT 0,
    updated_at      INTEGER NOT NULL,
    PRIMARY KEY (project_id, branch)
);

-- Local workspaces (paths + port slots).
CREATE TABLE local_workspaces (
    project_id      TEXT NOT NULL,
    branch          TEXT NOT NULL,
    path            TEXT NOT NULL,
    slot_id         INTEGER NOT NULL UNIQUE,
    kind            TEXT NOT NULL,
    created_at      INTEGER NOT NULL,
    PRIMARY KEY (project_id, branch)
);

-- Outbox of operations to replay to the Hub on reconnect (idempotent by op_id).
CREATE TABLE outbox (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    op_id           TEXT NOT NULL UNIQUE,        -- UUIDv7
    kind            TEXT NOT NULL,               -- e.g. 'session_event' | 'block_upsert' | 'cas_commit'
    payload_json    TEXT NOT NULL,
    created_at      INTEGER NOT NULL,
    attempts        INTEGER NOT NULL DEFAULT 0,
    sent_at         INTEGER
);
CREATE INDEX idx_outbox_pending ON outbox(sent_at, id);
