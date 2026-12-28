-- Pinning chats: keeps a chat in the sidebar's Pinned group and at the top of its branch.
-- Synced across devices via Hub; NULL = unpinned, Unix ms = pinned timestamp.
ALTER TABLE blocks ADD COLUMN pinned_at INTEGER;
