-- How hard the agent should think; NULL = the agent's own default.
ALTER TABLE blocks ADD COLUMN effort TEXT;
-- session_events.seq of the last move (branch or node) whose context no agent has worked
-- with yet. Cleared when a turn completes.
ALTER TABLE blocks ADD COLUMN pending_move INTEGER;
