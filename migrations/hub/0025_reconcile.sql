-- A Reconcile step: something is being brought into `branch` and conflicted. The chat finishes the
-- merge in the branch's folder, then goes on as a plain chat. One row per unfinished step; a
-- finished one leaves its merge in `branch_merges`.
CREATE TABLE reconciles (
    block_id   TEXT PRIMARY KEY REFERENCES blocks(id) ON DELETE CASCADE,
    -- The message that started it.
    event_id   TEXT,
    project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    -- Receives.
    branch     TEXT NOT NULL,
    -- 'merge': `source` into `branch`. 'pull': origin/<branch>. 'replay': the branch's own
    -- commits on top of origin/<branch>.
    kind       TEXT NOT NULL,
    source     TEXT NOT NULL,
    -- The commit that has to be in `branch` for it to be done.
    theirs     TEXT NOT NULL,
    paths      TEXT NOT NULL DEFAULT '[]',
    message    TEXT NOT NULL,
    -- Wait for the user's approval before the merge is committed.
    approve    INTEGER NOT NULL DEFAULT 0,
    -- Branches brought into `branch` after this one (JSON array).
    queue      TEXT NOT NULL DEFAULT '[]',
    created_at INTEGER NOT NULL
);
CREATE UNIQUE INDEX idx_reconciles_branch ON reconciles(project_id, branch);

-- Unfinished conflict chats of before: they resolved on `head`, with `base` coming in.
INSERT OR IGNORE INTO reconciles
    (block_id, project_id, branch, kind, source, theirs, paths, message, approve, created_at)
SELECT r.block_id, b.project_id, r.head, r.kind,
       CASE r.kind WHEN 'merge' THEN r.base ELSE r.head END,
       r.theirs, r.paths, COALESCE(r.message, 'Merge ' || r.base || ' into ' || r.head),
       NOT r.auto_finish, b.created_at
FROM merge_requests r JOIN blocks b ON b.id = r.block_id
WHERE r.theirs IS NOT NULL
  AND b.status NOT IN ('completed', 'failed', 'stopped', 'merged');

DROP TABLE merge_requests;

-- "Keep up to date with `base`".
CREATE TABLE branch_follows (
    project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    branch     TEXT NOT NULL,
    base       TEXT NOT NULL,
    -- Tip of `base` that conflicted, and where: not tried again until `base` moves.
    tried      TEXT,
    conflicts  TEXT NOT NULL DEFAULT '[]',
    PRIMARY KEY (project_id, branch)
);
