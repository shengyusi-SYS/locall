ALTER TABLE services ADD COLUMN adapter TEXT;
ALTER TABLE remote_services ADD COLUMN adapter TEXT;
ALTER TABLE service_endpoints ADD COLUMN protocol TEXT NOT NULL DEFAULT 'tcp';
ALTER TABLE service_endpoints ADD COLUMN channel TEXT;

CREATE TABLE adapter_packages (
    digest TEXT PRIMARY KEY,
    package TEXT NOT NULL
);

CREATE TABLE client_approvals (
    peer_id TEXT NOT NULL REFERENCES devices(peer_id) ON DELETE CASCADE,
    digest TEXT NOT NULL,
    source TEXT NOT NULL,
    PRIMARY KEY(peer_id, digest)
);

-- TCP and UDP may listen on the same local address.
CREATE TABLE new_entries (
    id TEXT PRIMARY KEY,
    peer_id TEXT NOT NULL,
    service_id TEXT NOT NULL,
    endpoint_id TEXT NOT NULL,
    protocol TEXT NOT NULL DEFAULT 'tcp',
    listen_addr TEXT NOT NULL,
    enabled INTEGER NOT NULL DEFAULT 1,
    UNIQUE(peer_id, service_id, endpoint_id)
);
INSERT INTO new_entries
SELECT id,peer_id,service_id,endpoint_id,'tcp',listen_addr,enabled FROM entries;
DROP TABLE entries;
ALTER TABLE new_entries RENAME TO entries;
CREATE UNIQUE INDEX active_entries ON entries(protocol, listen_addr) WHERE enabled=1;
