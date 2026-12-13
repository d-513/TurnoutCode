-- Branches created in Turnout (POST /projects/{id}/branches, a chat on a new branch, or a
-- node that published one). Branches that came from origin have no row.
CREATE TABLE project_branches (
    project_id    TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    branch        TEXT NOT NULL,
    parent_branch TEXT,
    created_at    INTEGER NOT NULL,
    PRIMARY KEY (project_id, branch)
);

-- 'merge': head into base. 'pull': origin/<base> into <base>, where head = base.
ALTER TABLE merge_requests ADD COLUMN kind TEXT NOT NULL DEFAULT 'merge';
ALTER TABLE merge_requests ADD COLUMN auto_finish INTEGER NOT NULL DEFAULT 0;
-- Commit the agent was asked to merge, and the files that conflicted (JSON array).
ALTER TABLE merge_requests ADD COLUMN theirs TEXT;
ALTER TABLE merge_requests ADD COLUMN paths TEXT NOT NULL DEFAULT '[]';
-- Times the agent was asked again because the other side had moved.
ALTER TABLE merge_requests ADD COLUMN retries INTEGER NOT NULL DEFAULT 0;
