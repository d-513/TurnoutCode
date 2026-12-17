-- A merged branch is not over: its chats were `merged` (terminal) and refused messages. Now a merge is only a
-- fact about the branch (`branch_merges`), and the chats are plain finished chats.
UPDATE blocks SET status = 'completed' WHERE status = 'merged';

-- Archived branches: out of the timeline's lines, the pickers and the sidebar (their chats sit under
-- "Archived"), the branch and its history stay. The user's choice, `PUT …/branches/archive`; it ends by
-- itself when work starts on the branch again (a chat, a commit, uncommitted work, a push).
CREATE TABLE archived_branches (
    project_id  TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    branch      TEXT NOT NULL,
    archived_at INTEGER NOT NULL,
    -- The tip when it was archived: a different one means that work arrived.
    tip         TEXT,
    PRIMARY KEY (project_id, branch)
);
