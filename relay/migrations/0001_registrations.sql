CREATE TABLE registrations (
    send_hash TEXT PRIMARY KEY NOT NULL,
    manage_hash TEXT NOT NULL UNIQUE,
    registration_id TEXT NOT NULL,
    fcm_ciphertext TEXT NOT NULL,
    revision TEXT NOT NULL,
    created_day INTEGER NOT NULL,
    last_used_day INTEGER NOT NULL,
    has_sent INTEGER NOT NULL DEFAULT 0,
    expires_day INTEGER GENERATED ALWAYS AS (
        CASE WHEN has_sent = 0 THEN created_day + 3 ELSE last_used_day + 90 END
    ) STORED,
    minute INTEGER NOT NULL DEFAULT 0,
    minute_count INTEGER NOT NULL DEFAULT 0
) WITHOUT ROWID;

CREATE INDEX registrations_expiry ON registrations(expires_day);

CREATE TABLE registration_budgets (
    day INTEGER NOT NULL,
    bucket TEXT NOT NULL,
    count INTEGER NOT NULL,
    PRIMARY KEY (day, bucket)
) WITHOUT ROWID;
