-- Existing grants and entries are independent of the invitation that created them.
UPDATE invitations SET revoked=1 WHERE service_id IS NOT NULL;
DROP TABLE pairing_shares;
ALTER TABLE invitations DROP COLUMN service_id;
ALTER TABLE invitations DROP COLUMN service_name;
ALTER TABLE invitations DROP COLUMN target_generation;
ALTER TABLE invitations DROP COLUMN endpoints;

ALTER TABLE devices ADD COLUMN guest INTEGER NOT NULL DEFAULT 0;
ALTER TABLE remote_services ADD COLUMN expires_at INTEGER;

CREATE TABLE share_links (
    id TEXT PRIMARY KEY,
    service_id TEXT NOT NULL REFERENCES services(id) ON DELETE CASCADE,
    token_hash TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    claim_until INTEGER NOT NULL,
    expires_at INTEGER,
    ended INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX service_links ON share_links(service_id);

-- Keep the receipt when a grant is revoked. A retry must not grant access again.
CREATE TABLE share_claims (
    link_id TEXT NOT NULL REFERENCES share_links(id) ON DELETE CASCADE,
    peer_id TEXT NOT NULL,
    name TEXT NOT NULL,
    claimed_at INTEGER NOT NULL,
    PRIMARY KEY(link_id, peer_id)
);
ALTER TABLE grants ADD COLUMN share_link_id TEXT REFERENCES share_links(id) ON DELETE CASCADE;

-- Admission and the directory see the same deadline, including while the app is waking.
CREATE VIEW grant_status AS
SELECT g.peer_id, g.service_id, g.pairing_id, g.target_generation, g.grant_generation,
       g.path_strategy, g.path_pin, g.share_link_id, l.expires_at,
       g.enabled AND (l.ended IS NULL OR l.ended=0)
                 AND (l.expires_at IS NULL OR l.expires_at>unixepoch('subsec')*1000) AS enabled
FROM grants g LEFT JOIN share_links l ON l.id=g.share_link_id;

-- A retired guest may still need a final empty directory to drop stale entries.
-- Keep the transport contact out of the device list once both sides are idle.
CREATE VIEW visible_devices AS
SELECT d.* FROM devices d
WHERE d.mutual=1 AND (
    d.guest=0
    OR EXISTS (SELECT 1 FROM grant_status g WHERE g.peer_id=d.peer_id AND g.enabled=1)
    OR EXISTS (SELECT 1 FROM remote_services r WHERE r.peer_id=d.peer_id
               AND (r.expires_at IS NULL OR r.expires_at>unixepoch('subsec')*1000))
);
