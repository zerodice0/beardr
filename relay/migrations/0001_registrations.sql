CREATE TABLE registrations (
    send_hash TEXT PRIMARY KEY NOT NULL,
    manage_hash TEXT NOT NULL UNIQUE,
    fcm_ciphertext TEXT NOT NULL,
    revision TEXT NOT NULL,
    minute INTEGER NOT NULL DEFAULT 0,
    minute_count INTEGER NOT NULL DEFAULT 0
) WITHOUT ROWID;
