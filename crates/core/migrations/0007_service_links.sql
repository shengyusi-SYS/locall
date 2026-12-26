ALTER TABLE services ADD COLUMN link_preference TEXT NOT NULL DEFAULT 'automatic'
    CHECK (link_preference IN ('automatic', 'prefer_tcp'));
