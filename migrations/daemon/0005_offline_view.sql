-- The desktop app reads chats from here while the Hub can't be reached (`local_view.rs`): events
-- remember the message they belong to, and the user's messages are kept too. Those take the seq of
-- the event before them, so a seq is no longer unique.
ALTER TABLE cached_session_events ADD COLUMN turn TEXT;
DROP INDEX idx_cached_events_block_seq;
CREATE INDEX idx_cached_events_block ON cached_session_events(block_id, seq);
