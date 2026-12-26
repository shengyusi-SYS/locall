ALTER TABLE invitations ADD COLUMN service_id TEXT;
ALTER TABLE invitations ADD COLUMN service_name TEXT;
ALTER TABLE invitations ADD COLUMN target_generation INTEGER;

CREATE TABLE pairing_shares (
    pairing_id TEXT PRIMARY KEY,
    service_id TEXT NOT NULL,
    service_name TEXT NOT NULL,
    target_generation INTEGER NOT NULL,
    requested_port INTEGER,
    grant_generation INTEGER,
    grant_ready INTEGER NOT NULL DEFAULT 0,
    entry_id TEXT,
    ended INTEGER NOT NULL DEFAULT 0,
    last_error TEXT
);
