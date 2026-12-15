-- Snapshots say which files are executable or symlinks.
UPDATE cas_snapshots SET manifest_json = json_set(manifest_json, '$.modes', json('{}'))
WHERE json_type(manifest_json, '$.modes') IS NULL;
