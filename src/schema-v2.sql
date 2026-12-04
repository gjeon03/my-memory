CREATE TABLE import_batch (
    sha256 TEXT NOT NULL PRIMARY KEY,
    exported_at TEXT NOT NULL,
    imported_at TEXT NOT NULL
);
CREATE TABLE import_session (
    batch_hash TEXT NOT NULL REFERENCES import_batch(sha256),
    session_id TEXT NOT NULL REFERENCES session(id),
    original_project_id TEXT NOT NULL,
    original_session_id TEXT NOT NULL,
    project_name TEXT NOT NULL,
    project_cwd TEXT NOT NULL,
    agent_session_id TEXT,
    PRIMARY KEY(batch_hash, session_id),
    UNIQUE(batch_hash, original_session_id)
);
CREATE INDEX import_session_origin ON import_session(session_id, batch_hash);
CREATE TABLE import_message (
    batch_hash TEXT NOT NULL REFERENCES import_batch(sha256),
    message_id TEXT NOT NULL REFERENCES message(id),
    original_message_id TEXT NOT NULL,
    source_message_id TEXT,
    pinned INTEGER NOT NULL CHECK(pinned IN (0, 1)),
    pin_title TEXT,
    pinned_at TEXT,
    PRIMARY KEY(batch_hash, message_id)
);
CREATE INDEX import_message_origin ON import_message(message_id, batch_hash);
PRAGMA user_version=2;
