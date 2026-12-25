-- Per-project default capabilities for new chats.
-- Headless browser is on by default; isolated virtual screen is opt-in (off by default).
ALTER TABLE projects ADD COLUMN default_use_browser INTEGER NOT NULL DEFAULT 1;
ALTER TABLE projects ADD COLUMN default_use_desktop INTEGER NOT NULL DEFAULT 0;
