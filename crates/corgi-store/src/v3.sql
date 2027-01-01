-- Pin the immutable outcome shared by the user. Keep the instruction in body.
-- Neither column requires rewriting old rows or interpreting legacy task_edges.
ALTER TABLE requests ADD COLUMN source_attempt INTEGER REFERENCES attempts;
ALTER TABLE requests ADD COLUMN verification INTEGER NOT NULL DEFAULT 0;
