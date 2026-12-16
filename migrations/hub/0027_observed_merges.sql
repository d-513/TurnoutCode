-- Merges the Hub sees in Git history (agents' `git merge` in their folders, fast-forwards, merges
-- pushed from outside) are recorded next to the ones it makes itself, once per merged tip.
ALTER TABLE branch_merges ADD COLUMN block_id TEXT REFERENCES blocks(id) ON DELETE SET NULL;
DELETE FROM branch_merges WHERE id NOT IN (
    SELECT MIN(id) FROM branch_merges GROUP BY project_id, head, base, head_commit
);
CREATE UNIQUE INDEX ux_branch_merges_tip ON branch_merges(project_id, head, base, head_commit);

-- Where each branch was when the Hub last looked (`observe.rs`): what moved since is read from
-- Git, whoever moved it.
CREATE TABLE seen_heads (
    project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    branch     TEXT NOT NULL,
    sha        TEXT NOT NULL,
    PRIMARY KEY (project_id, branch)
);
