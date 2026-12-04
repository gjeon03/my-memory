use std::fs;
use std::process::Command;

use anyhow::{Context, Result};
use my_memory::{Archive, Provider, SessionFilter};
use rusqlite::Connection;
use serde_json::json;
use sha2::{Digest, Sha256};

#[path = "support/legacy_archive.rs"]
mod legacy_archive;

#[test]
fn native_collection_keeps_legacy_messages_and_same_id_sessions_distinct() -> Result<()> {
    use legacy_archive::{BODY, DATE, NATIVE_ID, QUERY, seed};

    let temp = tempfile::tempdir()?;
    let data = temp.path().join("archive");
    let root = temp.path().join("native");
    let (legacy_session_id, legacy_message_id) = seed(&data)?;
    let filter = SessionFilter::default();
    let reader = Archive::open_read_only(&data)?;
    let before = reader.search(QUERY, &filter, 10)?;
    assert_eq!(before.len(), 1);
    assert_eq!(before[0].session.id, legacy_session_id);
    assert_eq!(before[0].message.id, legacy_message_id);
    assert_eq!(before[0].message.body, BODY);
    let cursor = reader.semantic_batch(&filter, None, 10)?.next_cursor;
    assert!(cursor.is_some());

    fs::create_dir(&root)?;
    let record = json!({
        "type": "user", "sessionId": NATIVE_ID, "timestamp": DATE,
        "message": {"role": "user", "content": BODY}
    });
    fs::write(root.join("dialog.jsonl"), format!("{record}\n"))?;
    let mut writer = Archive::open(&data)?;
    let source = writer.add_source(Provider::Claude, &root)?;
    let report = writer.collect(source, false)?;
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert_eq!(report.messages_added, 1);
    assert_eq!(writer.collect(source, true)?.messages_added, 0);
    assert_eq!(writer.sources()?[0].session_count, 1);

    let new_native_session_id = format!("claude-{:x}", Sha256::digest(NATIVE_ID));
    assert_ne!(legacy_session_id, new_native_session_id);
    let hits = reader.search(QUERY, &filter, 10)?;
    assert_eq!(hits.len(), 2);
    for (session_id, message_id) in [
        (legacy_session_id, legacy_message_id),
        (
            new_native_session_id.clone(),
            format!("{new_native_session_id}:0"),
        ),
    ] {
        let hit = hits
            .iter()
            .find(|hit| hit.session.id == session_id)
            .context("search did not return the expected session")?;
        assert_eq!(hit.session.native_id, NATIVE_ID);
        assert!(!hit.session.conflict);
        assert_eq!(hit.message.id, message_id);
        assert_eq!(hit.message.body, BODY);
    }
    let since = reader.semantic_batch(&filter, cursor, 10)?;
    assert_eq!(since.documents.len(), 1);
    assert_eq!(since.documents[0].session.id, new_native_session_id);
    Ok(())
}

#[test]
fn cli_removes_import_commands_and_preserves_native_help() -> Result<()> {
    let cli = env!("CARGO_BIN_EXE_my-memory-cli");
    let output = Command::new(cli).arg("--help").output()?;
    assert!(output.status.success());
    let help = String::from_utf8(output.stdout)?;
    let temp = tempfile::tempdir()?;
    let data = temp.path().join("uninitialized");
    for retired in ["inspect-pinloom", "import-pinloom"] {
        assert!(!help.contains(retired));
        let mut command = Command::new(cli);
        command.args(["--data-dir"]).arg(&data).arg(retired);
        command.arg(temp.path().join("nonexistent.json"));
        if retired == "import-pinloom" {
            command.arg("--apply");
        }
        let refused = command.output()?;
        assert!(!refused.status.success());
        assert!(String::from_utf8(refused.stderr)?.contains(help.trim()));
        assert!(!data.exists());
    }
    for remaining in ["demo", "add-source", "collect", "sessions", "search"] {
        assert!(help.contains(remaining));
    }
    Ok(())
}

#[test]
fn v1_read_only_and_atomic_migration_keep_archive_fts_and_checkpoint() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let data = temp.path();
    let db = Connection::open(data.join("archive.sqlite3"))?;
    db.execute_batch(include_str!("../src/schema.sql"))?;
    db.execute_batch(
        "INSERT INTO source(id,provider,path) VALUES(1,'claude','/synthetic/source');
         INSERT INTO session(id,provider,native_id,title,message_count) VALUES('s','claude','old','Existing',1);
         INSERT INTO message(id,session_id,sequence,role,body,line,digest)
             VALUES('m','s',0,'user','existing searchable dialogue',1,X'0102');
         INSERT INTO provenance VALUES(1,X'66696c65','s');
         INSERT INTO checkpoint VALUES(1,X'66696c65','stamp',42,X'0304',2,0,'s');",
    )?;
    let read_only = Archive::open_read_only(data)?;
    assert_eq!(
        read_only
            .search("searchable", &SessionFilter::default(), 10)?
            .len(),
        1
    );
    let version = || db.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0));
    assert_eq!(version()?, 1);

    db.execute_batch("CREATE TABLE import_message (unrecognized_column TEXT)")?;
    assert!(Archive::open(data).is_err());
    assert_eq!(version()?, 1);
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM sqlite_schema WHERE name IN ('import_batch','import_session')",
            [],
            |r| r.get::<_, i64>(0)
        )?,
        0
    );
    db.execute_batch("DROP TABLE import_message")?;

    let archive = Archive::open(data)?;
    assert_eq!(version()?, 2);
    assert_eq!(
        archive.messages("s", 0, 10)?[0].body,
        "existing searchable dialogue"
    );
    assert_eq!(
        archive
            .search("searchable", &SessionFilter::default(), 10)?
            .len(),
        1
    );
    assert_eq!(archive.sources()?[0].session_count, 1);
    let checkpoint = db.query_row(
        "SELECT complete_bytes,generation,prefix_hash,session_id FROM checkpoint WHERE source_id=1",
        [],
        |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, Vec<u8>>(2)?,
                r.get::<_, String>(3)?,
            ))
        },
    )?;
    assert_eq!(checkpoint, (42, 2, vec![3, 4], "s".into()));
    Ok(())
}
