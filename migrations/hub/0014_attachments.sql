-- Messages carry the artifacts attached to them.
UPDATE session_events
SET payload_json = json_set(payload_json, '$.attachments', json('[]'))
WHERE event_type = 'user_prompt' AND json_extract(payload_json, '$.attachments') IS NULL;
