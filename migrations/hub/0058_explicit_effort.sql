-- Backfill existing chats that stored NULL ("agent default") to an explicit effort level.
UPDATE blocks SET effort = 'high' WHERE effort IS NULL;
