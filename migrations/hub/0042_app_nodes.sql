-- The node chosen for a branch's applications (`turnout_protocol::apps`), kept for when the branch
-- has no node: `StartAppRequest.node_id`, remembered at each start that names one.
CREATE TABLE app_nodes (
    project_id      TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    branch          TEXT NOT NULL,
    node_id         TEXT NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
    updated_at      INTEGER NOT NULL,
    PRIMARY KEY (project_id, branch)
);
