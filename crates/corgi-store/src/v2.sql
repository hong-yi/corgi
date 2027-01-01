-- Preserve the original routing even before the planner has a task.
ALTER TABLE requests ADD COLUMN lead_provider TEXT CHECK (lead_provider IN ('codex','claude','pi'));
ALTER TABLE requests ADD COLUMN worker_provider TEXT CHECK (worker_provider IN ('codex','claude','pi'));
ALTER TABLE requests ADD COLUMN cancelling INTEGER NOT NULL DEFAULT 0;
ALTER TABLE requests ADD COLUMN worker_turn INTEGER NOT NULL DEFAULT 0;
ALTER TABLE attempts ADD COLUMN session TEXT;

-- Rebuild only tasks to lift v1's UNIQUE(request_id) and fake-only check.
-- All existing references, including event payloads, keep their original IDs.
CREATE TABLE tasks_v2 (
    id INTEGER PRIMARY KEY CHECK (id > 0),
    request_id INTEGER NOT NULL REFERENCES requests,
    provider TEXT NOT NULL DEFAULT 'fake' CHECK (provider IN ('fake','codex','claude','pi')),
    parent_id INTEGER REFERENCES tasks_v2,
    body TEXT,
    CHECK ((parent_id IS NULL) = (body IS NULL)),
    CHECK (parent_id IS NULL OR (parent_id < id AND provider <> 'fake'))
) STRICT;
INSERT INTO tasks_v2 (id, request_id, provider) SELECT id, request_id, provider FROM tasks;
DROP TABLE tasks;
ALTER TABLE tasks_v2 RENAME TO tasks;
-- One root per request. NULL keys let siblings share this same lookup index.
CREATE UNIQUE INDEX request_tasks ON tasks(request_id, CASE WHEN parent_id IS NULL THEN 1 END);

UPDATE requests SET cancelling = 1 WHERE id IN (
    SELECT t.request_id FROM attempts a JOIN tasks t ON t.id = a.task_id
    WHERE a.finished_ms IS NULL AND a.control = 'cancel'
);

-- Page by distinct requests within one project even when several reports are unread.
ALTER TABLE requests ADD COLUMN unread INTEGER NOT NULL DEFAULT 0 CHECK (unread >= 0);
UPDATE requests SET unread = (
    SELECT count(*) FROM tasks t JOIN attempts a ON a.task_id = t.id
    WHERE t.request_id = requests.id AND a.report IS NOT NULL AND a.read_ms IS NULL
);
DROP INDEX unread;
CREATE INDEX inbox ON requests(project_id, id) WHERE unread > 0;
