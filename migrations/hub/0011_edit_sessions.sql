-- The user edits a branch by hand. Like a hold in `lease_holds` it keeps the branch where it is (on
-- its node, or on the Hub if no node has it) and everybody else off it. A branch has at most one.
CREATE TABLE edit_sessions (
    id              TEXT PRIMARY KEY,
    project_id      TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    branch          TEXT NOT NULL,
    opened_at       INTEGER NOT NULL,
    seen_at         INTEGER NOT NULL,       -- last request; it ends when that is too long ago
    UNIQUE (project_id, branch)
);
