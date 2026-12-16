-- Voice input: the Hub's one cloud transcription provider (Settings → Voice, hub/src/voice.rs).
-- The key is sealed with TURNOUT_SECRET_KEY (associated data: the provider), like credentials.
CREATE TABLE voice_settings (
    id          INTEGER PRIMARY KEY CHECK (id = 1),
    provider    TEXT NOT NULL,          -- 'openai' | 'xai' | 'openrouter'
    model       TEXT NOT NULL,
    language    TEXT,                   -- ISO-639-1; NULL: detected
    sealed_key  BLOB,
    updated_at  INTEGER NOT NULL
);
