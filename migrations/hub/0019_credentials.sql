-- Credentials: logins that agents can be given (docs/Credentials.md, crates/protocol/src/credentials.rs).
-- Agents' own logins live here too (a preset with agents); the Hub moves them out of
-- harness_profiles when it starts (hub/src/credentials.rs::adopt_agent_logins).

-- Values are sealed with TURNOUT_SECRET_KEY (associated data: the id); the names of variables
-- and files are kept in the clear so lists never need the key.
CREATE TABLE credentials (
    id              TEXT PRIMARY KEY,
    name            TEXT NOT NULL UNIQUE COLLATE NOCASE,
    tool            TEXT NOT NULL,          -- preset id ('gh', 'claude_code', 'custom', ...)
    policy          TEXT NOT NULL,          -- 'ask' | 'auto'
    on_computers    INTEGER NOT NULL,
    in_sandboxes    INTEGER NOT NULL,
    all_projects    INTEGER NOT NULL,
    check_cmd       TEXT,
    env_names       TEXT NOT NULL,          -- JSON array
    file_paths      TEXT NOT NULL,          -- JSON array, relative to the home directory
    encrypted       BLOB NOT NULL,          -- {"env": {..}, "files": {..}}
    read_from       TEXT,                   -- Use my login: node name
    read_at         INTEGER,
    updated_at      INTEGER NOT NULL
);

CREATE TABLE credential_projects (
    credential_id   TEXT NOT NULL REFERENCES credentials(id) ON DELETE CASCADE,
    project_id      TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    PRIMARY KEY (credential_id, project_id)
);

-- A credential and one chat: asked for, given (by policy or by the user), denied, removed.
-- The id is also the request id of the card in the chat.
CREATE TABLE credential_grants (
    id              TEXT PRIMARY KEY,
    credential_id   TEXT NOT NULL REFERENCES credentials(id) ON DELETE CASCADE,
    block_id        TEXT NOT NULL REFERENCES blocks(id) ON DELETE CASCADE,
    state           TEXT NOT NULL,          -- 'asked' | 'given' | 'denied' | 'removed'
    reason          TEXT,
    node_id         TEXT,                   -- where it was handed out last
    updated_at      INTEGER NOT NULL,
    UNIQUE (credential_id, block_id)
);
CREATE INDEX idx_credential_grants_block ON credential_grants(block_id);
