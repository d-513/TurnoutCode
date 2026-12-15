-- Tasks: a chat that Turnout keeps at work, round by round, until its check passes and a reviewer
-- agrees, or it needs the user. `json` is `turnout_protocol::tasks::Task`; its state and round are
-- compared on every change, so that only one of two racing events moves it on.
CREATE TABLE trials (
    id         TEXT PRIMARY KEY,          -- UUIDv7
    project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    json       TEXT NOT NULL,             -- `turnout_protocol::tasks::Trial`
    created_at INTEGER NOT NULL
);

CREATE TABLE tasks (
    block_id TEXT PRIMARY KEY REFERENCES blocks(id) ON DELETE CASCADE,
    trial_id TEXT REFERENCES trials(id) ON DELETE SET NULL,
    json     TEXT NOT NULL
);
CREATE INDEX tasks_trial ON tasks (trial_id);

-- Chats Turnout started to review a task's round, or to compare the attempts of a Try.
CREATE TABLE reviews (
    block_id   TEXT PRIMARY KEY REFERENCES blocks(id) ON DELETE CASCADE,
    task_block TEXT REFERENCES blocks(id) ON DELETE CASCADE,
    trial_id   TEXT REFERENCES trials(id) ON DELETE CASCADE
);
