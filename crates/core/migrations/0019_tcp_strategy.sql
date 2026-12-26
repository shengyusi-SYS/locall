ALTER TABLE grants RENAME COLUMN path_strategy TO previous_strategy;
ALTER TABLE grants ADD COLUMN path_strategy TEXT NOT NULL DEFAULT 'direct'
    CHECK (path_strategy IN ('direct', 'tcp', 'relay', 'latency', 'bandwidth'));
UPDATE grants SET path_strategy = previous_strategy;
ALTER TABLE grants DROP COLUMN previous_strategy;
