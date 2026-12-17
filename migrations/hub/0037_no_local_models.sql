-- The local-model agents (Ollama, llama.cpp, LM Studio) are gone. Chats and messages that named them
-- go to Claude Code; their bindings and the opencode login credential are dropped.
UPDATE blocks SET harness = 'claude_code' WHERE harness IN ('ollama','llama_cpp','lm_studio');
UPDATE blocks SET agent = NULL WHERE agent IN ('ollama','llama_cpp','lm_studio');
UPDATE blocks SET work = json_set(work, '$.harness', 'claude_code')
    WHERE work IS NOT NULL AND json_extract(work, '$.harness') IN ('ollama','llama_cpp','lm_studio');
UPDATE session_events SET payload_json = json_set(payload_json, '$.harness', 'claude_code')
    WHERE event_type = 'agent_msg' AND json_extract(payload_json, '$.harness') IN ('ollama','llama_cpp','lm_studio');
UPDATE session_events SET payload_json = json_set(payload_json,
        '$.from', CASE WHEN json_extract(payload_json, '$.from') IN ('ollama','llama_cpp','lm_studio') THEN 'claude_code' ELSE json_extract(payload_json, '$.from') END,
        '$.to', CASE WHEN json_extract(payload_json, '$.to') IN ('ollama','llama_cpp','lm_studio') THEN 'claude_code' ELSE json_extract(payload_json, '$.to') END)
    WHERE event_type = 'handoff'
      AND (json_extract(payload_json, '$.from') IN ('ollama','llama_cpp','lm_studio') OR json_extract(payload_json, '$.to') IN ('ollama','llama_cpp','lm_studio'));
DELETE FROM harness_profile_bindings WHERE harness IN ('ollama','llama_cpp','lm_studio');
DELETE FROM credentials WHERE tool = 'opencode';
