-- The models an agent offered on a node, the last time that node reported them
-- (`DaemonEvent::Models`). Settings offers them for the agent that does git work.
CREATE TABLE agent_models (
    node_id     TEXT NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
    harness     TEXT NOT NULL,
    models_json TEXT NOT NULL,
    updated_at  INTEGER NOT NULL,
    PRIMARY KEY (node_id, harness)
);
