-- Per-node remembered folder for a project (overrides `<code_root>/<repo>` on this machine).
-- Absent = fall back to `<code_root>/<repo>` lazily when a chat/terminal/app runs here.
CREATE TABLE project_folders (
    project_id  TEXT PRIMARY KEY,
    path        TEXT NOT NULL,
    updated_at  INTEGER NOT NULL
);
