-- The repo's check (`.turnout.toml` `check_cmd`) per branch: the last run that finished, and
-- whether one is running now. Written from the `check` session events nodes report.
CREATE TABLE branch_checks (
    project_id    TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    branch        TEXT NOT NULL,
    running_since INTEGER,
    -- Last finished run; all NULL until there is one.
    state         TEXT,          -- 'passed' | 'failed' | 'timed_out'
    command       TEXT,
    exit_code     INTEGER,
    duration_ms   INTEGER,
    commit_sha    TEXT,
    dirty         INTEGER,
    block_id      TEXT,
    finished_at   INTEGER,
    PRIMARY KEY (project_id, branch)
);
