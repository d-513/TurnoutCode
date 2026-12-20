-- What an agent's session was last told about the project's dashboards (JSON, `DashboardNote`s), so
-- that a message carries them only when they changed. Forgotten with the session.
CREATE TABLE agent_told (
    block_id        TEXT NOT NULL,
    harness         TEXT NOT NULL,
    dashboards      TEXT NOT NULL,
    PRIMARY KEY (block_id, harness)
);
