-- Steps instead of kinds: what a chat was created as becomes the step of its first message.
-- A chat that resolves a merge keeps doing so (its first message is a `reconcile` step).
UPDATE session_events SET payload_json = json_set(payload_json, '$.step', json('null'))
WHERE event_type = 'user_prompt';

UPDATE session_events SET payload_json = json_set(payload_json, '$.step',
    CASE (SELECT b.kind FROM blocks b WHERE b.id = session_events.block_id)
        WHEN 'merge' THEN 'reconcile'
        WHEN 'plan' THEN 'plan'
    END)
WHERE event_type = 'user_prompt'
  AND seq = (SELECT MIN(e.seq) FROM session_events e
             WHERE e.block_id = session_events.block_id AND e.event_type = 'user_prompt')
  AND (SELECT b.kind FROM blocks b WHERE b.id = session_events.block_id) IN ('merge', 'plan');

ALTER TABLE blocks DROP COLUMN kind;
ALTER TABLE blocks DROP COLUMN plan_mode;
