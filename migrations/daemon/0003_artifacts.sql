-- What this node last had from the Hub of each project's artifacts folder. A file that differs from it
-- was changed here (also while the Hub couldn't be reached) and is sent with this as its base.
CREATE TABLE artifacts (
    project_id  TEXT NOT NULL,
    path        TEXT NOT NULL,
    hash        TEXT NOT NULL,
    PRIMARY KEY (project_id, path)
);
