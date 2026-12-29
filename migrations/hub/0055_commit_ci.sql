-- Cached commit-level CI/CD status & checks from GitHub, GitLab, and Gitea/Forgejo.
-- `state` is a `CommitCiState` snake_case string, or `'none'` when the commit was polled
-- and the forge reported no checks/statuses/pipelines yet.
CREATE TABLE commit_ci (
    project_id  TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    sha         TEXT NOT NULL,
    state       TEXT NOT NULL,
    checks_json TEXT NOT NULL,
    etag        TEXT,
    updated_at  INTEGER NOT NULL,
    PRIMARY KEY (project_id, sha)
);

CREATE INDEX idx_commit_ci_project_updated ON commit_ci (project_id, updated_at DESC);
