-- Replace boolean use_desktop / default_use_desktop with mutually exclusive
-- desktop_mode ('off' | 'isolated' | 'host').
ALTER TABLE projects ADD COLUMN default_desktop_mode TEXT NOT NULL DEFAULT 'off'
    CHECK (default_desktop_mode IN ('off', 'isolated', 'host'));
UPDATE projects
    SET default_desktop_mode = CASE WHEN default_use_desktop != 0 THEN 'isolated' ELSE 'off' END;
ALTER TABLE projects DROP COLUMN default_use_desktop;

ALTER TABLE blocks ADD COLUMN desktop_mode TEXT NOT NULL DEFAULT 'off'
    CHECK (desktop_mode IN ('off', 'isolated', 'host'));
UPDATE blocks
    SET desktop_mode = CASE WHEN use_desktop != 0 THEN 'isolated' ELSE 'off' END;
ALTER TABLE blocks DROP COLUMN use_desktop;
