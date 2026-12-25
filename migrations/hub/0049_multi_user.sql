-- Multi-user support (strict per-user isolation) + OIDC identities + personal API tokens.

CREATE TABLE users (
    id            TEXT PRIMARY KEY,
    username      TEXT NOT NULL UNIQUE COLLATE NOCASE,
    display_name  TEXT,
    email         TEXT COLLATE NOCASE,
    password_hash TEXT,
    role          TEXT NOT NULL DEFAULT 'user', -- 'admin' | 'user'
    disabled_at   INTEGER,
    created_at    INTEGER NOT NULL,
    updated_at    INTEGER NOT NULL
);
CREATE UNIQUE INDEX idx_users_email_unique ON users(email) WHERE email IS NOT NULL;

CREATE TABLE user_identities (
    id          TEXT PRIMARY KEY,
    user_id     TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    provider    TEXT NOT NULL,
    subject     TEXT NOT NULL,
    email       TEXT,
    created_at  INTEGER NOT NULL,
    UNIQUE(provider, subject)
);
CREATE INDEX idx_user_identities_user ON user_identities(user_id);

CREATE TABLE user_tokens (
    id           TEXT PRIMARY KEY,
    user_id      TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    label        TEXT NOT NULL,
    token_hash   TEXT NOT NULL UNIQUE,
    created_at   INTEGER NOT NULL,
    last_used_at INTEGER,
    expires_at   INTEGER
);
CREATE INDEX idx_user_tokens_user ON user_tokens(user_id);

-- Sessions now belong to a specific user.
DROP TABLE api_sessions;
CREATE TABLE api_sessions (
    token_hash  TEXT PRIMARY KEY,
    user_id     TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    created_at  INTEGER NOT NULL,
    expires_at  INTEGER NOT NULL
);
CREATE INDEX idx_api_sessions_user ON api_sessions(user_id);

-- Per-user ownership on top-level resources.
ALTER TABLE projects ADD COLUMN owner_user_id TEXT REFERENCES users(id) ON DELETE CASCADE;
CREATE INDEX idx_projects_owner ON projects(owner_user_id);

ALTER TABLE nodes ADD COLUMN owner_user_id TEXT REFERENCES users(id) ON DELETE CASCADE;
CREATE INDEX idx_nodes_owner ON nodes(owner_user_id);

ALTER TABLE join_tokens ADD COLUMN owner_user_id TEXT REFERENCES users(id) ON DELETE CASCADE;

ALTER TABLE sandbox_backends ADD COLUMN owner_user_id TEXT REFERENCES users(id) ON DELETE CASCADE;
CREATE INDEX idx_sandbox_backends_owner ON sandbox_backends(owner_user_id);

ALTER TABLE built_in_backend_settings ADD COLUMN owner_user_id TEXT REFERENCES users(id) ON DELETE CASCADE;

-- Per-user Git hosts (each user can configure their own github.com / gitlab account).
DROP TABLE git_hosts;
CREATE TABLE git_hosts (
    id              TEXT PRIMARY KEY,
    owner_user_id   TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    kind            TEXT NOT NULL,
    base_url        TEXT NOT NULL,
    host            TEXT NOT NULL,
    encrypted_token BLOB,
    updated_at      INTEGER NOT NULL,
    UNIQUE(owner_user_id, host)
);
CREATE INDEX idx_git_hosts_owner ON git_hosts(owner_user_id);

-- Per-user harness profiles & bindings (each user has their own agent configs).
DROP TABLE harness_profile_bindings;
DROP TABLE harness_profiles;
CREATE TABLE harness_profiles (
    id              TEXT PRIMARY KEY,
    owner_user_id   TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    name            TEXT NOT NULL,
    encrypted_blob  BLOB NOT NULL,
    updated_at      INTEGER NOT NULL,
    UNIQUE(owner_user_id, name)
);
CREATE INDEX idx_harness_profiles_owner ON harness_profiles(owner_user_id);

CREATE TABLE harness_profile_bindings (
    owner_user_id   TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    harness         TEXT NOT NULL,
    profile_id      TEXT NOT NULL REFERENCES harness_profiles(id) ON DELETE CASCADE,
    PRIMARY KEY (owner_user_id, harness)
);

-- Per-user credentials (each user has their own credential namespace).
DROP TABLE credential_grants;
DROP TABLE credential_projects;
DROP TABLE credentials;
CREATE TABLE credentials (
    id              TEXT PRIMARY KEY,
    owner_user_id   TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    name            TEXT NOT NULL COLLATE NOCASE,
    tool            TEXT NOT NULL,
    policy          TEXT NOT NULL,
    on_computers    INTEGER NOT NULL,
    in_sandboxes    INTEGER NOT NULL,
    all_projects    INTEGER NOT NULL,
    check_cmd       TEXT,
    env_names       TEXT NOT NULL,
    file_paths      TEXT NOT NULL,
    encrypted       BLOB NOT NULL,
    read_from       TEXT,
    read_at         INTEGER,
    updated_at      INTEGER NOT NULL,
    UNIQUE(owner_user_id, name COLLATE NOCASE)
);
CREATE INDEX idx_credentials_owner ON credentials(owner_user_id);

CREATE TABLE credential_projects (
    credential_id   TEXT NOT NULL REFERENCES credentials(id) ON DELETE CASCADE,
    project_id      TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    PRIMARY KEY (credential_id, project_id)
);

CREATE TABLE credential_grants (
    id              TEXT PRIMARY KEY,
    credential_id   TEXT NOT NULL REFERENCES credentials(id) ON DELETE CASCADE,
    block_id        TEXT NOT NULL REFERENCES blocks(id) ON DELETE CASCADE,
    state           TEXT NOT NULL,
    reason          TEXT,
    node_id         TEXT,
    updated_at      INTEGER NOT NULL,
    UNIQUE (credential_id, block_id)
);
CREATE INDEX idx_credential_grants_block ON credential_grants(block_id);

-- Per-user voice transcription provider & sealed API key.
DROP TABLE voice_settings;
CREATE TABLE voice_settings (
    user_id     TEXT PRIMARY KEY REFERENCES users(id) ON DELETE CASCADE,
    provider    TEXT NOT NULL,
    model       TEXT NOT NULL,
    language    TEXT,
    sealed_key  BLOB,
    updated_at  INTEGER NOT NULL
);
