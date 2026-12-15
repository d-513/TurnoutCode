-- The agent the user's messages go to: the last one that got any, and not necessarily
-- `harness`, which is the one picked for the next message.
ALTER TABLE blocks ADD COLUMN agent TEXT;
-- session_events.seq of the last message that was given to an agent.
ALTER TABLE blocks ADD COLUMN delivered_seq INTEGER NOT NULL DEFAULT 0;
-- Highest seq among the events that were removed by going back, so that none is used twice.
ALTER TABLE blocks ADD COLUMN seq_floor INTEGER NOT NULL DEFAULT 0;
-- JSON `model::Work`: what the agent is doing. Means nothing without a row in lease_holds.
ALTER TABLE blocks ADD COLUMN work TEXT;
ALTER TABLE blocks DROP COLUMN pending_move;
-- The message of the user it belongs to (its own id for one). NULL: from before any was given to
-- an agent.
ALTER TABLE session_events ADD COLUMN turn TEXT;
UPDATE session_events SET turn = (
    SELECT p.id FROM session_events p
    WHERE p.block_id = session_events.block_id AND p.event_type = 'user_prompt' AND p.seq <= session_events.seq
    ORDER BY p.seq DESC LIMIT 1);

UPDATE blocks SET
    agent = (SELECT json_extract(payload_json, '$.harness') FROM session_events e
             WHERE e.block_id = blocks.id AND event_type = 'agent_msg' ORDER BY seq DESC LIMIT 1),
    delivered_seq = CASE WHEN status IN ('planned', 'blocked', 'queued_for_lease') THEN 0
                    ELSE (SELECT COALESCE(MAX(seq), 0) FROM session_events e
                          WHERE e.block_id = blocks.id AND event_type = 'user_prompt') END;
-- These used to hold the whole conversation.
UPDATE session_events SET payload_json = json_set(payload_json, '$.context', '') WHERE event_type = 'moved';
UPDATE session_events SET payload_json = json_remove(payload_json, '$.context') WHERE event_type = 'handoff';

CREATE TABLE pins (
    event_id        TEXT PRIMARY KEY REFERENCES session_events(id) ON DELETE CASCADE,
    block_id        TEXT NOT NULL REFERENCES blocks(id) ON DELETE CASCADE
);
CREATE INDEX idx_pins_block ON pins(block_id);
