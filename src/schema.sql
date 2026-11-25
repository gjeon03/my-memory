CREATE TABLE source (
    id INTEGER PRIMARY KEY, provider TEXT NOT NULL, path TEXT NOT NULL, enabled INTEGER NOT NULL DEFAULT 1,
    last_success TEXT, error TEXT, UNIQUE(provider, path)
);
CREATE TABLE session (
    id TEXT PRIMARY KEY, provider TEXT NOT NULL, native_id TEXT NOT NULL, title TEXT NOT NULL,
    project TEXT, started_at TEXT, updated_at TEXT, message_count INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX session_native ON session(provider, native_id);
CREATE TABLE message (
    id TEXT NOT NULL UNIQUE, session_id TEXT NOT NULL REFERENCES session(id), sequence INTEGER NOT NULL,
    role TEXT NOT NULL, body TEXT NOT NULL, timestamp TEXT, model TEXT, native_id TEXT,
    line INTEGER NOT NULL, digest BLOB NOT NULL, UNIQUE(session_id, sequence)
);
CREATE VIRTUAL TABLE message_fts USING fts5(body, content='message', content_rowid='rowid', tokenize='trigram');
CREATE TRIGGER index_message AFTER INSERT ON message BEGIN
    INSERT INTO message_fts(rowid, body) VALUES(new.rowid, new.body);
END;
CREATE TABLE checkpoint (
    source_id INTEGER NOT NULL REFERENCES source(id), path BLOB NOT NULL,
    stamp TEXT NOT NULL, complete_bytes INTEGER NOT NULL, prefix_hash BLOB NOT NULL,
    generation INTEGER NOT NULL, pending INTEGER NOT NULL, session_id TEXT REFERENCES session(id),
    PRIMARY KEY(source_id,path)
);
CREATE TABLE provenance (
    source_id INTEGER NOT NULL REFERENCES source(id), path BLOB NOT NULL,
    session_id TEXT NOT NULL REFERENCES session(id), PRIMARY KEY(source_id,path,session_id)
);
PRAGMA user_version=1;
