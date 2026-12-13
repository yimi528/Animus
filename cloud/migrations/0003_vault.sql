-- Owner-isolated catalog for encrypted `.animus` portable backup archives in R2.
-- Plaintext files are rejected at every layer; R2 object keys use random server IDs.
CREATE TABLE IF NOT EXISTS vault_objects (
  id TEXT PRIMARY KEY,
  owner_user_id TEXT NOT NULL,
  kind TEXT NOT NULL CHECK (kind = 'backup'),
  name TEXT NOT NULL,
  size INTEGER NOT NULL CHECK (size BETWEEN 0 AND 4294967296),
  digest TEXT NOT NULL,
  received INTEGER NOT NULL DEFAULT 0 CHECK (received BETWEEN 0 AND size),
  created INTEGER NOT NULL,
  UNIQUE(owner_user_id, kind, digest, name)
);
CREATE INDEX IF NOT EXISTS vault_owner_order ON vault_objects(owner_user_id, created DESC, id DESC);
