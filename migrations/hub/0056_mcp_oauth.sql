-- Hub MCP Server OAuth 2.1 authorization server tables (RFC 7591 / 7636 / 7009 / 8414 / 9728).
-- Stores dynamically registered MCP clients, short-lived single-use PKCE authorization codes,
-- and hashed OAuth access/refresh tokens strictly scoped per Hub user.

CREATE TABLE oauth_clients (
    client_id                  TEXT PRIMARY KEY,
    client_secret_hash         TEXT,
    client_name                TEXT NOT NULL,
    client_uri                 TEXT,
    redirect_uris_json         TEXT NOT NULL,
    grant_types_json           TEXT NOT NULL,
    response_types_json        TEXT NOT NULL,
    token_endpoint_auth_method TEXT NOT NULL,
    scope                      TEXT NOT NULL DEFAULT 'mcp:full',
    created_at                 INTEGER NOT NULL
);

CREATE TABLE oauth_auth_codes (
    code_hash             TEXT PRIMARY KEY,
    client_id             TEXT NOT NULL REFERENCES oauth_clients(client_id) ON DELETE CASCADE,
    user_id               TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    redirect_uri          TEXT NOT NULL,
    scope                 TEXT NOT NULL,
    code_challenge        TEXT NOT NULL,
    code_challenge_method TEXT NOT NULL,
    resource              TEXT,
    created_at            INTEGER NOT NULL,
    expires_at            INTEGER NOT NULL,
    used_at               INTEGER
);

CREATE INDEX idx_oauth_auth_codes_expires ON oauth_auth_codes(expires_at);

CREATE TABLE oauth_tokens (
    id                 TEXT PRIMARY KEY,
    client_id          TEXT NOT NULL REFERENCES oauth_clients(client_id) ON DELETE CASCADE,
    user_id            TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    access_token_hash  TEXT NOT NULL UNIQUE,
    refresh_token_hash TEXT UNIQUE,
    scope              TEXT NOT NULL,
    resource           TEXT,
    created_at         INTEGER NOT NULL,
    access_expires_at  INTEGER NOT NULL,
    refresh_expires_at INTEGER,
    last_used_at       INTEGER,
    revoked_at         INTEGER
);

CREATE INDEX idx_oauth_tokens_user ON oauth_tokens(user_id);
CREATE INDEX idx_oauth_tokens_client ON oauth_tokens(client_id);
