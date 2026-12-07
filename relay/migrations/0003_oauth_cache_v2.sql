-- Keep the original table intact for rollback to the previous Worker version.
CREATE TABLE oauth_cache_v2 (
  config_id TEXT PRIMARY KEY NOT NULL,
  revision TEXT NOT NULL,
  issued_at INTEGER NOT NULL,
  expires_at INTEGER NOT NULL,
  ciphertext TEXT NOT NULL
) WITHOUT ROWID;
