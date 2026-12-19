-- Ports belong to chats, not to folders: each chat gets a block of the node's pool
-- (`turnout_protocol::ports`). A row stays after the chat let go of its block (`held` = 0) so that
-- the chat gets the same ports back when it returns, unless another chat needed them meanwhile.
CREATE TABLE port_blocks (
    block_id        TEXT PRIMARY KEY,
    start           INTEGER NOT NULL UNIQUE,
    held            INTEGER NOT NULL DEFAULT 1,
    updated_at      INTEGER NOT NULL
);

-- Folders no longer have port slots.
CREATE TABLE local_workspaces_new (
    project_id      TEXT NOT NULL,
    branch          TEXT NOT NULL,
    path            TEXT NOT NULL,
    kind            TEXT NOT NULL,
    created_at      INTEGER NOT NULL,
    PRIMARY KEY (project_id, branch)
);
INSERT INTO local_workspaces_new (project_id, branch, path, kind, created_at)
    SELECT project_id, branch, path, kind, created_at FROM local_workspaces;
DROP TABLE local_workspaces;
ALTER TABLE local_workspaces_new RENAME TO local_workspaces;
