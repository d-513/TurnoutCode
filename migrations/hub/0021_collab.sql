-- How new commits from origin come into a project's branches, once the user picked another way
-- than Turnout's default (rebase what only Turnout has, merge the rest). No row: the default.
CREATE TABLE project_bring_in (
    project_id TEXT PRIMARY KEY REFERENCES projects(id) ON DELETE CASCADE,
    way        TEXT NOT NULL   -- 'rebase' | 'merge'
);
