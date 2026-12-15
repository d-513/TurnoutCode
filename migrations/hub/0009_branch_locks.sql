-- A branch opened by a chat that works on another one (the agent's `open_branch` tool): it uses
-- that branch's folder for a while, and no other chat starts there meanwhile. Like a hold in
-- `lease_holds` it keeps the lease on its node; unlike there, a branch has at most one.
CREATE TABLE branch_locks (
    project_id      TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    branch          TEXT NOT NULL,
    block_id        TEXT NOT NULL REFERENCES blocks(id) ON DELETE CASCADE,
    node_id         TEXT NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
    lease_epoch     INTEGER NOT NULL,
    acquired_at     INTEGER NOT NULL,
    PRIMARY KEY (project_id, branch)
);

CREATE INDEX idx_branch_locks_block ON branch_locks(block_id);
