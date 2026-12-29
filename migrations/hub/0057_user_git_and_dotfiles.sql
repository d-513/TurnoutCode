-- Per-user Git identity (for sandboxes; auto-populated from host nodes when unset)
-- and optional sandbox dotfiles repository URL.
ALTER TABLE users ADD COLUMN git_name TEXT;
ALTER TABLE users ADD COLUMN git_email TEXT;
ALTER TABLE users ADD COLUMN dotfiles_repo TEXT;
