-- Remove Proxmox backends, add project scoping for sandboxes, and allow Hub-stored settings
-- (such as hub_url and default image) for built-in backends (`<node_id>/<kind>`).

DELETE FROM sandbox_backends WHERE kind = 'proxmox';

ALTER TABLE nodes ADD COLUMN project_id TEXT REFERENCES projects(id) ON DELETE SET NULL;

CREATE INDEX idx_nodes_project_sandbox
    ON nodes(project_id, sandbox_backend)
    WHERE isolation_tier = 'sandboxed';

CREATE TABLE built_in_backend_settings (
    backend_id    TEXT PRIMARY KEY,
    settings_json TEXT NOT NULL,
    updated_at    INTEGER NOT NULL
);
