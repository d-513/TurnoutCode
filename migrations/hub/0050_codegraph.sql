-- Per-project Code Graph configuration and observable job state.
-- Graph nodes, edges, FTS5 index, and content-addressed extraction cache live in isolated
-- per-project SQLite files under <data_dir>/codegraph/<project_id>.db so hub.db stays lean.

CREATE TABLE project_codegraph_config (
    project_id          TEXT PRIMARY KEY REFERENCES projects(id) ON DELETE CASCADE,
    enabled             INTEGER NOT NULL DEFAULT 0,
    cross_project       INTEGER NOT NULL DEFAULT 1,
    index_all_branches  INTEGER NOT NULL DEFAULT 0,
    max_file_bytes      INTEGER NOT NULL DEFAULT 1048576,
    exclude_globs_json  TEXT NOT NULL DEFAULT '[]',
    updated_at          INTEGER NOT NULL
);

CREATE TABLE project_codegraph_status (
    project_id          TEXT PRIMARY KEY REFERENCES projects(id) ON DELETE CASCADE,
    status              TEXT NOT NULL DEFAULT 'disabled',
    phase               TEXT,
    files_done          INTEGER NOT NULL DEFAULT 0,
    files_total         INTEGER NOT NULL DEFAULT 0,
    file_count          INTEGER NOT NULL DEFAULT 0,
    symbol_count        INTEGER NOT NULL DEFAULT 0,
    edge_count          INTEGER NOT NULL DEFAULT 0,
    languages_json      TEXT NOT NULL DEFAULT '{}',
    branches_json       TEXT NOT NULL DEFAULT '[]',
    scip_json           TEXT,
    disk_bytes          INTEGER NOT NULL DEFAULT 0,
    last_indexed_at     INTEGER,
    last_duration_ms    INTEGER,
    last_error          TEXT,
    warnings_json       TEXT NOT NULL DEFAULT '[]',
    updated_at          INTEGER NOT NULL
);
