-- Branches the user deleted. While a row exists, nothing a node sends brings the branch back and
-- its old chats don't go on there. Creating a branch of that name removes it again.
CREATE TABLE deleted_branches (
    project_id  TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    branch      TEXT NOT NULL,
    head_commit TEXT,             -- its last commit on the Hub
    lease_epoch INTEGER NOT NULL, -- what a new branch of that name starts with
    deleted_at  INTEGER NOT NULL,
    PRIMARY KEY (project_id, branch)
);

-- Folders to delete as soon as their node is online.
CREATE TABLE folder_removals (
    node_id      TEXT NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
    project_id   TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    branch       TEXT NOT NULL,
    branch_too   INTEGER NOT NULL, -- the branch was deleted, not only its folder
    force        INTEGER NOT NULL,
    requested_at INTEGER NOT NULL,
    PRIMARY KEY (node_id, project_id, branch)
);

-- Only the newest snapshot of a branch is ever read, and the others keep their blobs alive.
DELETE FROM cas_snapshots WHERE seq < (
    SELECT MAX(s.seq) FROM cas_snapshots s
    WHERE s.project_id = cas_snapshots.project_id AND s.branch = cas_snapshots.branch
);
CREATE TRIGGER only_newest_snapshot AFTER INSERT ON cas_snapshots BEGIN
    DELETE FROM cas_snapshots
    WHERE project_id = NEW.project_id AND branch = NEW.branch AND seq < NEW.seq;
END;
