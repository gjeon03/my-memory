use std::{fs, path::Path};

use anyhow::Result;
use rusqlite::{Connection, params};
use sha2::{Digest, Sha256};

pub const NATIVE_ID: &str = "pinloom:artifact-session";
pub const BODY: &str = "  preserved archive 원문 🧵\n\n";
pub const QUERY: &str = "archive 원문";
pub const DATE: &str = "2026-11-30T00:00:00Z";

pub fn seed(data_dir: &Path) -> Result<(String, String)> {
    fs::create_dir_all(data_dir)?;
    let mut db = Connection::open(data_dir.join("archive.sqlite3"))?;
    db.pragma_update(None, "foreign_keys", true)?;
    let tx = db.transaction()?;
    tx.execute_batch(include_str!("../../src/schema.sql"))?;
    tx.execute_batch(include_str!("../../src/schema-v2.sql"))?;
    let session_id = format!("pinloom-claude-{:x}", Sha256::digest(NATIVE_ID));
    let message_id = format!("{session_id}:0");
    let digest = Sha256::digest(format!("user\0{BODY}"));
    tx.execute(
        "INSERT INTO session VALUES(?1,'claude',?2,'Imported session','/synthetic/imported',?3,?3,1)",
        params![session_id, NATIVE_ID, DATE],
    )?;
    tx.execute(
        "INSERT INTO message VALUES(?1,?2,0,'user',?3,?4,NULL,'artifact-message',1,?5)",
        params![message_id, session_id, BODY, DATE, digest.as_slice()],
    )?;
    for batch in 0..6 {
        let hash = format!("{:x}", Sha256::digest(format!("synthetic export {batch}")));
        tx.execute(
            "INSERT INTO import_batch VALUES(?1,?2,?3)",
            params![hash, format!("2026-11-30T00:00:0{batch}Z"), DATE],
        )?;
        tx.execute(
            "INSERT INTO import_session VALUES(?1,?2,'artifact-project','artifact-session',
             'Imported project','/synthetic/imported','provider-original')",
            params![hash, session_id],
        )?;
        tx.execute(
            "INSERT INTO import_message VALUES(?1,?2,'artifact-message','original-mirror',1,'pinned detail',?3)",
            params![hash, message_id, DATE],
        )?;
    }
    tx.commit()?;
    Ok((session_id, message_id))
}
