-- Nodes recorded before sandbox backends (0032) have `providers` in their capabilities instead of `executors`, which
-- no longer decodes. Incus/Proxmox now live in `sandbox_backends`; executors come back when the node reconnects.
UPDATE nodes
SET capabilities_json = json_set(json_remove(capabilities_json, '$.providers'), '$.executors', json('[]'))
WHERE json_type(capabilities_json, '$.executors') IS NULL;
