CREATE TABLE oauth_cache (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    revision TEXT NOT NULL,
    expires_at INTEGER NOT NULL,
    ciphertext TEXT NOT NULL
);
