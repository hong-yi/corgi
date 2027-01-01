-- Only the supervisor creates local projects. A root is a binding, never an identity.
CREATE TABLE projects (
    id INTEGER PRIMARY KEY CHECK (id > 0),
    name TEXT NOT NULL,
    root TEXT NOT NULL,
    created_ms INTEGER NOT NULL
) STRICT;

CREATE TABLE workspaces (
    workspace TEXT PRIMARY KEY,
    project_id INTEGER NOT NULL REFERENCES projects
) STRICT;
CREATE INDEX bindings ON workspaces(project_id);

CREATE TABLE requests (
    id INTEGER PRIMARY KEY CHECK (id > 0),
    project_id INTEGER NOT NULL REFERENCES projects,
    caller TEXT NOT NULL,
    submission_key TEXT NOT NULL,
    body TEXT NOT NULL,
    route TEXT NOT NULL CHECK (route IN ('lead', 'direct')),
    fake TEXT NOT NULL CHECK (fake IN ('complete', 'hold', 'approval')),
    state TEXT NOT NULL CHECK (state IN ('queued', 'planning', 'dispatched', 'succeeded', 'failed', 'cancelled')),
    saved_ms INTEGER NOT NULL,
    UNIQUE (project_id, caller, submission_key)
) STRICT;
CREATE INDEX pending ON requests(project_id, id) WHERE state IN ('queued', 'planning', 'dispatched');
CREATE INDEX history ON requests(project_id, id);

-- Phase one has at most one task per request. A lead gets its task at reservation.
CREATE TABLE tasks (
    id INTEGER PRIMARY KEY CHECK (id > 0),
    request_id INTEGER NOT NULL UNIQUE REFERENCES requests,
    provider TEXT NOT NULL DEFAULT 'fake' CHECK (provider = 'fake')
) STRICT;

CREATE TABLE attempts (
    id INTEGER PRIMARY KEY CHECK (id > 0),
    task_id INTEGER NOT NULL REFERENCES tasks,
    state TEXT NOT NULL CHECK (state IN ('starting', 'running', 'blocked', 'unknown', 'cancelling',
                                         'succeeded', 'failed', 'cancelled')),
    terminal TEXT,
    reason TEXT,
    action TEXT,
    control TEXT CHECK (control IN ('approve', 'release', 'cancel')),
    report TEXT,
    read_ms INTEGER,
    reserved_ms INTEGER NOT NULL,
    finished_ms INTEGER,
    CHECK ((state IN ('succeeded', 'failed', 'cancelled')) = (finished_ms IS NOT NULL)),
    CHECK ((state IN ('succeeded', 'failed')) = (report IS NOT NULL)),
    CHECK ((state IN ('blocked', 'unknown')) = (reason IS NOT NULL)),
    CHECK ((state = 'blocked') = (action IS NOT NULL)),
    CHECK (read_ms IS NULL OR report IS NOT NULL)
) STRICT;
CREATE UNIQUE INDEX active_task ON attempts(task_id) WHERE finished_ms IS NULL;
CREATE INDEX task_history ON attempts(task_id, id);
CREATE INDEX unread ON attempts(id) WHERE report IS NOT NULL AND read_ms IS NULL;

CREATE TABLE task_edges (
    task_id INTEGER NOT NULL REFERENCES tasks,
    prerequisite_id INTEGER NOT NULL REFERENCES tasks,
    PRIMARY KEY (task_id, prerequisite_id),
    CHECK (task_id <> prerequisite_id)
) STRICT;

CREATE TABLE worktree_leases (
    attempt_id INTEGER PRIMARY KEY REFERENCES attempts,
    common_dir TEXT NOT NULL,
    path TEXT NOT NULL,
    base_sha TEXT NOT NULL,
    branch TEXT NOT NULL,
    acquired_ms INTEGER NOT NULL,
    released_ms INTEGER
) STRICT;
CREATE UNIQUE INDEX leased_repo ON worktree_leases(common_dir) WHERE released_ms IS NULL;

CREATE TABLE events (
    sequence INTEGER PRIMARY KEY CHECK (sequence > 0),
    project_id INTEGER NOT NULL REFERENCES projects,
    request_id INTEGER NOT NULL REFERENCES requests,
    kind TEXT NOT NULL CHECK (json_valid(kind)),
    recorded_ms INTEGER NOT NULL
) STRICT;
CREATE INDEX replay ON events(project_id, sequence);

CREATE TABLE consumer_cursors (
    project_id INTEGER NOT NULL REFERENCES projects,
    consumer TEXT NOT NULL,
    sequence INTEGER NOT NULL CHECK (sequence >= 0),
    PRIMARY KEY (project_id, consumer)
) STRICT;

CREATE TABLE scheduler (
    singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
    last_project INTEGER REFERENCES projects
) STRICT;
INSERT INTO scheduler VALUES (1, NULL);
