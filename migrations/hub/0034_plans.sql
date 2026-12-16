-- The agent's task lists are `plan` events; a chat's list is the latest one (`db::blocks`), so
-- finding it must not read all of the chat's events.
CREATE INDEX idx_session_events_type ON session_events(block_id, event_type, seq);
