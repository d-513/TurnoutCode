-- A chat that was started in a sandbox only ever moves to another sandbox, never onto a
-- computer, unless the user moves it there.
ALTER TABLE blocks ADD COLUMN sandbox_only INTEGER NOT NULL DEFAULT 0;
UPDATE blocks SET sandbox_only = 1
 WHERE target_node_id IN (SELECT id FROM nodes WHERE isolation_tier = 'sandboxed');
