-- Remove Firecracker built-in backend overrides and rows (replaced by Podman krun/kata microVMs).
DELETE FROM built_in_backend_settings WHERE backend_id LIKE '%/firecracker';
DELETE FROM sandbox_backends WHERE kind = 'firecracker';
