-- Credentials taken back while the chat's node was offline: sent again once it is back.
-- No foreign keys on chat and credential: either may be gone by then, the folder on the node isn't.
CREATE TABLE credential_removals (
    node_id       TEXT NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
    block_id      TEXT NOT NULL,
    credential_id TEXT NOT NULL,
    requested_at  INTEGER NOT NULL,
    PRIMARY KEY (node_id, block_id, credential_id)
);
