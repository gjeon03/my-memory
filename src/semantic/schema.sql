CREATE TABLE indexed_message (
    model_fingerprint TEXT NOT NULL,
    chunker_fingerprint TEXT NOT NULL,
    message_id TEXT NOT NULL,
    body_hash BLOB NOT NULL CHECK(length(body_hash)=32),
    chunk_count INTEGER NOT NULL CHECK(chunk_count>=0),
    PRIMARY KEY(model_fingerprint,chunker_fingerprint,message_id)
) WITHOUT ROWID;
CREATE TABLE chunk (
    model_fingerprint TEXT NOT NULL,
    chunker_fingerprint TEXT NOT NULL,
    message_id TEXT NOT NULL,
    byte_start INTEGER NOT NULL CHECK(byte_start>=0),
    byte_end INTEGER NOT NULL CHECK(byte_end>byte_start),
    fingerprint BLOB NOT NULL CHECK(length(fingerprint)=32),
    embedding BLOB NOT NULL CHECK(length(embedding)=3072),
    PRIMARY KEY(model_fingerprint,chunker_fingerprint,message_id,byte_start),
    FOREIGN KEY(model_fingerprint,chunker_fingerprint,message_id)
        REFERENCES indexed_message(model_fingerprint,chunker_fingerprint,message_id) ON DELETE CASCADE
) WITHOUT ROWID;
