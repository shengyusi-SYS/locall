ALTER TABLE services ADD COLUMN enabled INTEGER NOT NULL DEFAULT 1;
ALTER TABLE remote_services ADD COLUMN enabled INTEGER NOT NULL DEFAULT 1;
ALTER TABLE entries ADD COLUMN service_enabled INTEGER NOT NULL DEFAULT 1;

-- A saved address is not a reservation. Only a live socket owns the port.
DROP INDEX active_entries;
CREATE VIEW entry_bindings AS
SELECT e.*, r.adapter IS NOT NULL AS grouped, coalesce(r.enabled, 1) AS provider_enabled
FROM entries e LEFT JOIN remote_services r ON r.peer_id=e.peer_id AND r.id=e.service_id;
