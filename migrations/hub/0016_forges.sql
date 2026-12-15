-- Git hosts other than GitHub: accounts per host, pull requests of any forge.

-- One account per host name (`gitlab.example.com`). `base_url` is the web address, which may
-- have a port or a path (`https://example.com/gitea`). The token is sealed with
-- TURNOUT_SECRET_KEY (associated data: the row id) and never leaves the Hub.
CREATE TABLE git_hosts (
    id              TEXT PRIMARY KEY,
    kind            TEXT NOT NULL,          -- 'github' | 'gitlab' | 'gitea'
    base_url        TEXT NOT NULL,
    host            TEXT NOT NULL UNIQUE,
    encrypted_token BLOB,
    updated_at      INTEGER NOT NULL
);

CREATE TABLE pull_requests (
    project_id      TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    number          INTEGER NOT NULL,
    forge           TEXT NOT NULL,          -- ForgeKind
    branch          TEXT NOT NULL,
    title           TEXT NOT NULL,
    url             TEXT NOT NULL,
    state           TEXT NOT NULL,          -- 'draft' | 'open' | 'merged' | 'closed'
    ci_status       TEXT,                   -- 'pending' | 'success' | 'failure'
    unresolved_cnt  INTEGER NOT NULL DEFAULT 0,
    updated_at      INTEGER NOT NULL,
    PRIMARY KEY (project_id, number)
);
INSERT INTO pull_requests (project_id, number, forge, branch, title, url, state, ci_status, unresolved_cnt, updated_at)
    SELECT project_id, pr_number, 'github', branch, title, '', state, ci_status, unresolved_cnt, updated_at FROM github_prs;
DROP TABLE github_prs;

ALTER TABLE github_sync_state RENAME TO origin_sync_state;

-- Which forge and repository follow from `origin_url` and `git_hosts`.
ALTER TABLE projects DROP COLUMN github_owner;
ALTER TABLE projects DROP COLUMN github_repo;

UPDATE hub_settings SET key = 'origin_poll_secs' WHERE key = 'github_poll_secs';
