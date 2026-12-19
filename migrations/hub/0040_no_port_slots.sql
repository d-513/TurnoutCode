-- Ports belong to chats, handed out by their node (`turnout_protocol::ports`), not to folders:
-- workspaces lose their port slot.
CREATE TABLE workspaces_new (
    node_id         TEXT NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
    project_id      TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    branch          TEXT NOT NULL,
    path            TEXT NOT NULL,
    kind            TEXT NOT NULL,               -- 'worktree' | 'clone'
    updated_at      INTEGER NOT NULL,
    PRIMARY KEY (node_id, project_id, branch)
);
INSERT INTO workspaces_new (node_id, project_id, branch, path, kind, updated_at)
    SELECT node_id, project_id, branch, path, kind, updated_at FROM workspaces;
DROP TABLE workspaces;
ALTER TABLE workspaces_new RENAME TO workspaces;
