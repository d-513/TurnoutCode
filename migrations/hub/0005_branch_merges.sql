-- Merges performed on the Hub's mirror (POST /projects/{id}/branches/merge).
CREATE TABLE branch_merges (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    project_id  TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    head        TEXT NOT NULL,
    base        TEXT NOT NULL,
    head_commit TEXT NOT NULL,  -- tip of `head` that was merged
    commit_sha  TEXT NOT NULL,  -- tip of `base` afterwards
    merged_at   INTEGER NOT NULL
);
CREATE INDEX idx_branch_merges_head ON branch_merges(project_id, head, id);

-- A conflict-resolving merge chat: approving it performs this merge.
CREATE TABLE merge_requests (
    block_id TEXT PRIMARY KEY REFERENCES blocks(id) ON DELETE CASCADE,
    head     TEXT NOT NULL,
    base     TEXT NOT NULL,
    message  TEXT
);
