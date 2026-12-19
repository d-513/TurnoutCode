-- Where a chat's title came from (`turnout_protocol::model::TitleSource`), so that nothing
-- automatic replaces the user's own name: prompt (the cut-down first message), helper (a one-shot
-- agent's), agent (its `session_info_update`), user, turnout (named by Turnout or by the agent
-- that started the chat).
ALTER TABLE blocks ADD COLUMN title_source TEXT NOT NULL DEFAULT 'prompt';
UPDATE blocks SET title_source = 'turnout'
 WHERE id IN (SELECT block_id FROM agent_chats)
    OR id IN (SELECT block_id FROM reviews)
    OR id IN (SELECT block_id FROM tasks)
    OR id IN (SELECT block_id FROM reconciles);
