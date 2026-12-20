-- Posts to dashboards that the Hub hasn't answered yet (`runner/dashboards.rs`), in the order they were
-- made. Not in the outbox: each waits for the dashboard's answer, which may take long, and everything else
-- goes on meanwhile.
CREATE TABLE waiting_posts (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    block_id    TEXT NOT NULL,
    project_id  TEXT NOT NULL DEFAULT '',   -- '' if the chat isn't known here
    name        TEXT NOT NULL,              -- the dashboard
    post_json   TEXT NOT NULL,
    tries       INTEGER NOT NULL DEFAULT 0  -- how often the Hub was there and gave no final answer
);
CREATE INDEX waiting_posts_by_dashboard ON waiting_posts (project_id, name, id);
