-- Replace the constrained columns without rebuilding the service tables or their dependents.
ALTER TABLE services RENAME COLUMN link_mode TO previous_mode;
ALTER TABLE services ADD COLUMN link_mode TEXT NOT NULL DEFAULT 'auto'
    CHECK (link_mode IN ('auto', 'udp', 'tcp', 'relay'));
UPDATE services SET link_mode = previous_mode;
ALTER TABLE services DROP COLUMN previous_mode;

ALTER TABLE remote_services RENAME COLUMN link_mode TO previous_mode;
ALTER TABLE remote_services ADD COLUMN link_mode TEXT NOT NULL DEFAULT 'auto'
    CHECK (link_mode IN ('auto', 'udp', 'tcp', 'relay'));
UPDATE remote_services SET link_mode = previous_mode;
ALTER TABLE remote_services DROP COLUMN previous_mode;

ALTER TABLE grants ADD COLUMN path_strategy TEXT NOT NULL DEFAULT 'direct'
    CHECK (path_strategy IN ('direct', 'relay', 'latency'));
