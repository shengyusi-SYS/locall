ALTER TABLE services ADD COLUMN parallel INTEGER NOT NULL DEFAULT 1 CHECK (parallel IN (1, 2, 4));
ALTER TABLE remote_services ADD COLUMN parallel INTEGER NOT NULL DEFAULT 1 CHECK (parallel IN (1, 2, 4));
