-- A commit the user asked for while an agent worked on the branch: made when its turn ends.
CREATE TABLE pending_commits (
    project_id      TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    branch          TEXT NOT NULL,
    message         TEXT NOT NULL,
    push            INTEGER NOT NULL,       -- then push the branch to origin
    queued_at       INTEGER NOT NULL,
    PRIMARY KEY (project_id, branch)
);
