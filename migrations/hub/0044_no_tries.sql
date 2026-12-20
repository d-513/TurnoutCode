-- Try N× is gone: a task is only ever a chat of its own (steps stay). Drops the trials and what pointed at
-- them; the chats that were attempts or compared them stay ordinary chats.
DROP INDEX tasks_trial;

CREATE TABLE tasks_new (
    block_id TEXT PRIMARY KEY REFERENCES blocks(id) ON DELETE CASCADE,
    json     TEXT NOT NULL
);
INSERT INTO tasks_new (block_id, json) SELECT block_id, json_remove(json, '$.trial') FROM tasks;
DROP TABLE tasks;
ALTER TABLE tasks_new RENAME TO tasks;

CREATE TABLE reviews_new (
    block_id   TEXT PRIMARY KEY REFERENCES blocks(id) ON DELETE CASCADE,
    task_block TEXT NOT NULL REFERENCES blocks(id) ON DELETE CASCADE
);
INSERT INTO reviews_new (block_id, task_block) SELECT block_id, task_block FROM reviews WHERE task_block IS NOT NULL;
DROP TABLE reviews;
ALTER TABLE reviews_new RENAME TO reviews;

DROP TABLE trials;
