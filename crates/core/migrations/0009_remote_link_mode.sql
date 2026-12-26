ALTER TABLE remote_services ADD COLUMN link_mode TEXT NOT NULL DEFAULT 'auto'
    CHECK (link_mode IN ('auto', 'udp', 'tcp'));
