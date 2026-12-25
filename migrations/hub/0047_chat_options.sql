-- Per-chat model choice (`NULL` = agent default) and built-in tool toggles (browser, virtual screen).
ALTER TABLE blocks ADD COLUMN model TEXT;
ALTER TABLE blocks ADD COLUMN use_browser INTEGER NOT NULL DEFAULT 1;
ALTER TABLE blocks ADD COLUMN use_desktop INTEGER NOT NULL DEFAULT 1;
