-- Contents of artifacts that a sandbox wrote (files small enough to be a dashboard's). A dashboard made of
-- one starts with its own data only (`dashboards/rules.rs`). By content, not by path or node: it stays true
-- when the file is moved or copied, by whoever, and when the sandbox is gone.
CREATE TABLE sandbox_files (
    project_id  TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    hash        TEXT NOT NULL,
    PRIMARY KEY (project_id, hash)
) WITHOUT ROWID;

INSERT INTO sandbox_files (project_id, hash)
    SELECT DISTINCT a.project_id, a.hash FROM artifacts a JOIN nodes n ON n.id = a.node_id
    WHERE n.isolation_tier = 'sandboxed';
