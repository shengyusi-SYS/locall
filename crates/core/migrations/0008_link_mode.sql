-- Both former preferences allowed fallback.
ALTER TABLE services ADD COLUMN link_mode TEXT NOT NULL DEFAULT 'auto'
    CHECK (link_mode IN ('auto', 'udp', 'tcp'));
ALTER TABLE services DROP COLUMN link_preference;
