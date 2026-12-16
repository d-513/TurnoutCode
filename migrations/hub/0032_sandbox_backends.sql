-- Sandbox backends the Hub drives itself (Incus, Proxmox; hub/src/sandboxes/). Executors
-- (Firecracker) are not stored: they come from nodes' capabilities.
CREATE TABLE sandbox_backends (
    id              TEXT PRIMARY KEY,            -- UUIDv7
    name            TEXT NOT NULL,
    kind            TEXT NOT NULL,               -- 'incus' | 'proxmox'
    route_json      TEXT NOT NULL,               -- BackendRoute
    settings_json   TEXT NOT NULL,               -- non-secret settings
    secret_names    TEXT NOT NULL DEFAULT '[]',  -- JSON array of the names that are set
    sealed_secrets  BLOB,                        -- JSON {name: value}, sealed with TURNOUT_SECRET_KEY
    created_at      INTEGER NOT NULL
);

-- The backend that made a sandbox (`SandboxBackend.id`; executors: `<node id>/<kind>`).
ALTER TABLE nodes ADD COLUMN sandbox_backend TEXT;
