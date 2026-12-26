-- Old endpoint snapshots contained unverified IP hints. Only reuse their relay URLs.
DELETE FROM peer_addresses WHERE peer_id NOT IN (SELECT peer_id FROM devices WHERE mutual=1);
ALTER TABLE peer_addresses RENAME COLUMN address TO relays;
ALTER TABLE peer_addresses ADD COLUMN ipv4 TEXT;
ALTER TABLE peer_addresses ADD COLUMN ipv6 TEXT;

ALTER TABLE pairings ADD COLUMN route TEXT;
ALTER TABLE pairings ADD COLUMN peer_name TEXT;
ALTER TABLE invitations ADD COLUMN window_peer TEXT;
