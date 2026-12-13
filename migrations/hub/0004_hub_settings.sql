-- Mutable global Hub settings (PATCH /api/v1/settings). Key/value overrides on top of the
-- env/CLI config (`HubConfig`); a missing key means "use the configured default".
-- Keys: preview_domain, github_poll_secs, default_branch.
CREATE TABLE hub_settings (
    key         TEXT PRIMARY KEY,
    value       TEXT NOT NULL,
    updated_at  INTEGER NOT NULL
);
