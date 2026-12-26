ALTER TABLE services ADD COLUMN kind TEXT NOT NULL DEFAULT 'port';
ALTER TABLE services ADD COLUMN program TEXT;

CREATE TABLE service_endpoints (
    id TEXT PRIMARY KEY,
    service_id TEXT NOT NULL REFERENCES services(id) ON DELETE CASCADE,
    name TEXT,
    target TEXT NOT NULL,
    web_url TEXT,
    state TEXT NOT NULL DEFAULT 'ready'
);
CREATE INDEX service_endpoints_service ON service_endpoints(service_id);
INSERT INTO service_endpoints(id, service_id, target, web_url) SELECT id, id, target, web_url FROM services;
ALTER TABLE services DROP COLUMN target;
ALTER TABLE services DROP COLUMN web_url;

ALTER TABLE entries ADD COLUMN endpoint_id TEXT NOT NULL DEFAULT '';
UPDATE entries SET endpoint_id=service_id;
CREATE INDEX entries_endpoint ON entries(peer_id, service_id, endpoint_id);

ALTER TABLE remote_services ADD COLUMN endpoints TEXT NOT NULL DEFAULT '[]';
UPDATE remote_services SET endpoints=json_array(json_object('id', id, 'port', port, 'web_url', web_url, 'state', 'ready')) WHERE port IS NOT NULL;
ALTER TABLE remote_services DROP COLUMN port;
ALTER TABLE remote_services DROP COLUMN web_url;

ALTER TABLE invitations ADD COLUMN endpoints TEXT;
ALTER TABLE invitations DROP COLUMN web_url;

ALTER TABLE pairing_shares ADD COLUMN endpoints TEXT NOT NULL DEFAULT '[]';
ALTER TABLE pairing_shares ADD COLUMN conflicts TEXT NOT NULL DEFAULT '[]';
ALTER TABLE pairing_shares ADD COLUMN received INTEGER NOT NULL DEFAULT 0;
ALTER TABLE pairing_shares ADD COLUMN requested_ports TEXT NOT NULL DEFAULT '[]';
UPDATE pairing_shares SET received=entry_id IS NOT NULL;
UPDATE pairing_shares SET requested_ports=json_array(json_object('endpoint_id', service_id, 'port', requested_port)) WHERE requested_port IS NOT NULL;
UPDATE pairing_shares SET last_error=NULL WHERE json_extract(last_error, '$.code')='PORT_IN_USE';
ALTER TABLE pairing_shares DROP COLUMN web_url;
ALTER TABLE pairing_shares DROP COLUMN requested_port;
ALTER TABLE pairing_shares DROP COLUMN entry_id;
