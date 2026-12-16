-- The Gemini CLI agent is gone (Antigravity is Google's agent). Chats and messages that named it
-- go to Claude Code; its login and profile bindings are dropped.
UPDATE blocks SET harness = 'claude_code' WHERE harness = 'gemini';
UPDATE blocks SET agent = NULL WHERE agent = 'gemini';
UPDATE blocks SET work = json_set(work, '$.harness', 'claude_code')
    WHERE work IS NOT NULL AND json_extract(work, '$.harness') = 'gemini';
UPDATE session_events SET payload_json = json_set(payload_json, '$.harness', 'claude_code')
    WHERE event_type = 'agent_msg' AND json_extract(payload_json, '$.harness') = 'gemini';
UPDATE session_events SET payload_json = json_set(payload_json,
        '$.from', CASE json_extract(payload_json, '$.from') WHEN 'gemini' THEN 'claude_code' ELSE json_extract(payload_json, '$.from') END,
        '$.to', CASE json_extract(payload_json, '$.to') WHEN 'gemini' THEN 'claude_code' ELSE json_extract(payload_json, '$.to') END)
    WHERE event_type = 'handoff'
      AND 'gemini' IN (json_extract(payload_json, '$.from'), json_extract(payload_json, '$.to'));
UPDATE tasks SET json = REPLACE(json, '"reviewer":"gemini"', '"reviewer":"claude_code"');
DELETE FROM harness_profile_bindings WHERE harness = 'gemini';
DELETE FROM credentials WHERE tool = 'gemini';
