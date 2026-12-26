-- An empty peer identifies a service provided by this node. Remote settings
-- outlive directory refreshes and belong to the paired device.
CREATE TABLE service_transport (
    peer_id TEXT NOT NULL,
    service_id TEXT NOT NULL,
    tuning TEXT NOT NULL,
    PRIMARY KEY (peer_id, service_id)
);
CREATE TRIGGER remove_local_transport AFTER DELETE ON services BEGIN
    DELETE FROM service_transport WHERE peer_id='' AND service_id=OLD.id;
END;
CREATE TRIGGER remove_remote_transport AFTER DELETE ON devices BEGIN
    DELETE FROM service_transport WHERE peer_id=OLD.peer_id;
END;
