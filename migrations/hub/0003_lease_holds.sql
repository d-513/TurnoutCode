-- Turnout Code V1 — per-block lease holds (W2 scheduler).
-- `branch_leases.active_count` is derived from this table (COUNT of holds for the branch),
-- which makes acquire/release idempotent per block (daemon retries, duplicate status
-- events, Force Unlock fencing).
CREATE TABLE lease_holds (
    block_id        TEXT PRIMARY KEY REFERENCES blocks(id) ON DELETE CASCADE,
    project_id      TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    branch          TEXT NOT NULL,
    node_id         TEXT NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
    lease_epoch     INTEGER NOT NULL,
    acquired_at     INTEGER NOT NULL
);

CREATE INDEX idx_lease_holds_branch ON lease_holds(project_id, branch);
CREATE INDEX idx_lease_queue_block ON lease_queue(block_id);
