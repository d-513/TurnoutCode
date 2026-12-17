-- The slash commands an agent offered on a node, the last time that node reported them
-- (`DaemonEvent::Commands`). The message bar shows them before a session exists and offline.
CREATE TABLE agent_commands (
    node_id       TEXT NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
    harness       TEXT NOT NULL,
    commands_json TEXT NOT NULL,
    updated_at    INTEGER NOT NULL,
    PRIMARY KEY (node_id, harness)
);
