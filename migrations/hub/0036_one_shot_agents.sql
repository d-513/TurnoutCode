-- Subagents are one-shot unless asked otherwise: they do their task, report and are finished,
-- and a branch made for them is deleted once nothing on it would be lost. Chats started before
-- this stay as they were (persistent), so nothing of theirs is deleted.
ALTER TABLE agent_chats ADD COLUMN persistent INTEGER NOT NULL DEFAULT 1;
-- The branch `spawn` made for a one-shot, until Turnout has deleted it.
ALTER TABLE agent_chats ADD COLUMN made_branch TEXT;
-- The chat that started it was told that the branch is kept (commits in no other branch).
ALTER TABLE agent_chats ADD COLUMN told_kept INTEGER NOT NULL DEFAULT 0;
