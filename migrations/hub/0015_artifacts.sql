-- One shared folder per project for work that isn't code (`turnout_protocol::artifacts`): the files as
-- they are now, each a blob in the vault, and who changed it last. No history.
CREATE TABLE artifacts (
    project_id  TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    path        TEXT NOT NULL,
    hash        TEXT NOT NULL,
    size        INTEGER NOT NULL,
    kind        TEXT NOT NULL,
    title       TEXT,
    created_at  INTEGER NOT NULL,
    updated_at  INTEGER NOT NULL,
    block_id    TEXT REFERENCES blocks(id) ON DELETE SET NULL,  -- NULL: the user
    branch      TEXT,
    node_id     TEXT REFERENCES nodes(id) ON DELETE SET NULL,
    PRIMARY KEY (project_id, path)
);

-- Goes up with every accepted change of a project's folder.
CREATE TABLE artifact_versions (
    project_id  TEXT PRIMARY KEY REFERENCES projects(id) ON DELETE CASCADE,
    version     INTEGER NOT NULL
);
