-- The local-model agents are gone: forget their sessions.
DELETE FROM agent_prompts WHERE harness IN ('ollama','llama_cpp','lm_studio');
DELETE FROM agent_sessions WHERE harness IN ('ollama','llama_cpp','lm_studio');
