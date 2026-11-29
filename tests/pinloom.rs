use std::fs;
use std::os::unix::fs::symlink;
use std::path::Path;
use std::process::{Command, Output};

use anyhow::Result;
use my_memory::pinloom::PinloomImport;
use my_memory::{Archive, Provider, SessionFilter};
use rusqlite::Connection;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const DATE: &str = "2026-11-26T11:00:00Z";
const FIRST: &str = "  첫 번째 대화\n\n정확하게 보존 🧵  \n";
const PIN_DATE: &str = "2026-11-27T01:02:03Z";

fn message(id: &str, role: &str, content: &str) -> Value {
    json!({
        "id": id, "role": role, "content": content, "createdAt": DATE,
        "pinned": false, "pinTitle": null, "pinnedAt": null,
        "planItemId": null, "sourceMessageId": null, "toolUse": null, "model": null
    })
}

fn session(id: &str, agent: &str, messages: Vec<Value>) -> Value {
    json!({
        "id": id, "projectId": "p1", "agent": agent, "agentSessionId": "agent-origin",
        "title": "Synthetic conversation", "createdAt": DATE, "updatedAt": DATE,
        "planId": null, "nextImageNumber": 1, "lastSyncedMessageId": null,
        "messages": messages
    })
}

fn project(id: &str, sessions: Vec<Value>) -> Value {
    json!({
        "id": id, "name": "Synthetic project", "cwd": "/synthetic/project",
        "groupId": null, "favorite": false, "createdAt": DATE, "updatedAt": DATE,
        "sessions": sessions
    })
}

fn export(projects: Vec<Value>) -> Value {
    let sessions = projects
        .iter()
        .flat_map(|p| p["sessions"].as_array().unwrap());
    let counts = json!({
        "projects": projects.len(),
        "sessions": sessions.clone().count(),
        "messages": sessions.map(|s| s["messages"].as_array().unwrap().len()).sum::<usize>()
    });
    json!({
        "kind": "pinloom-db-export", "schemaVersion": 2, "exportedAt": DATE,
        "counts": counts, "projects": projects
    })
}

fn mixed_export() -> Value {
    let mut first = message("pin-1", "user", FIRST);
    first["createdAt"] = json!("2026-11-26T12:00:00Z");
    first["pinned"] = json!(true);
    first["pinTitle"] = json!("Pin title");
    first["pinnedAt"] = json!(PIN_DATE);
    let mut mirror = message("pin-mirror", "user", FIRST);
    mirror["sourceMessageId"] = json!("not-in-this-export");
    mirror["model"] = json!("synthetic-model");
    let mut tool = message("tool-1", "tool", "excluded tool output");
    tool["pinned"] = json!(true);
    export(vec![project(
        "p1",
        vec![
            session(
                "s1",
                "claude",
                vec![
                    first,
                    tool,
                    mirror,
                    message("blank", "assistant", "\n \u{2003}"),
                ],
            ),
            session(
                "s2",
                "codex",
                vec![message("codex-1", "assistant", "Codex answer")],
            ),
            session(
                "s3",
                "Claude",
                vec![message("other", "user", "excluded agent")],
            ),
            session(
                "s4",
                "codex",
                vec![message("system", "system", "excluded role")],
            ),
        ],
    )])
}

fn write_export(path: &Path, value: &Value) -> Result<String> {
    let bytes = serde_json::to_vec(value)?;
    fs::write(path, &bytes)?;
    Ok(format!("{:x}", Sha256::digest(bytes)))
}

#[test]
fn preview_import_and_provenance_preserve_exact_dialogue() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("export.json");
    let hash = write_export(&path, &mixed_export())?;
    let data = temp.path().join("archive");
    let input = PinloomImport::read(&path)?;
    let preview = input.preview();
    assert_eq!(preview.sha256, hash);
    assert_eq!(preview.exported_at, DATE);
    assert_eq!(
        (preview.projects, preview.sessions, preview.messages),
        (1, 4, 7)
    );
    assert_eq!((preview.import_sessions, preview.import_messages), (2, 3));
    assert_eq!((preview.pins, preview.mirrored_messages), (1, 1));
    assert_eq!(
        (
            preview.unsupported_sessions,
            preview.excluded_role_messages,
            preview.empty_messages
        ),
        (1, 2, 1)
    );
    assert!(!serde_json::to_string(preview)?.contains("Synthetic project"));
    assert!(!data.exists());

    let mut archive = Archive::open(&data)?;
    let first = archive.import_pinloom(&input, |_| true)?;
    assert_eq!((first.sessions_completed, first.messages_added), (2, 3));
    assert!(!first.interrupted);
    assert!(first.error.is_none());
    assert_eq!(archive.import_pinloom(&input, |_| true)?.messages_added, 0);
    assert!(archive.sources()?.is_empty());
    let sessions = archive.sessions(&SessionFilter::default())?;
    assert_eq!(sessions.len(), 2);
    let claude = sessions
        .iter()
        .find(|s| s.native_id == "pinloom:s1")
        .unwrap();
    assert_eq!(claude.provider.as_str(), "claude");
    assert_eq!(claude.project.as_deref(), Some("/synthetic/project"));
    assert_eq!(claude.title, "Synthetic conversation");
    let messages = archive.messages(&claude.id, 0, 10)?;
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[0].body, FIRST);
    assert_eq!(messages[1].body, FIRST);
    assert_eq!(
        messages[0].timestamp.as_deref(),
        Some("2026-11-26T12:00:00Z")
    );
    assert_eq!(messages[1].timestamp.as_deref(), Some(DATE));
    assert_eq!(messages[1].model.as_deref(), Some("synthetic-model"));
    assert_eq!(
        archive
            .search("정확하게", &SessionFilter::default(), 10)?
            .len(),
        2
    );
    assert_eq!(
        sessions
            .iter()
            .find(|s| s.native_id == "pinloom:s2")
            .unwrap()
            .provider
            .as_str(),
        "codex"
    );
    assert_eq!(format!("{:x}", Sha256::digest(fs::read(&path)?)), hash);

    let db = Connection::open(data.join("archive.sqlite3"))?;
    let original = db.query_row(
        "SELECT original_project_id, original_session_id, project_name, project_cwd, agent_session_id
         FROM import_session WHERE batch_hash=?1 AND session_id=?2",
        (&hash, &claude.id),
        |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?,
            r.get::<_, String>(3)?, r.get::<_, String>(4)?)),
    )?;
    assert_eq!(
        original,
        (
            "p1".into(),
            "s1".into(),
            "Synthetic project".into(),
            "/synthetic/project".into(),
            "agent-origin".into()
        )
    );
    let pin = db.query_row(
        "SELECT original_message_id, pinned, pin_title, pinned_at FROM import_message
         WHERE batch_hash=?1 AND message_id=?2",
        (&hash, &messages[0].id),
        |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, bool>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
            ))
        },
    )?;
    assert_eq!(
        pin,
        ("pin-1".into(), true, "Pin title".into(), PIN_DATE.into())
    );
    let mirror = db.query_row(
        "SELECT original_message_id, source_message_id FROM import_message WHERE batch_hash=?1 AND message_id=?2",
        (&hash, &messages[1].id),
        |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
    )?;
    assert_eq!(mirror, ("pin-mirror".into(), "not-in-this-export".into()));
    let imports = Archive::open_read_only(&data)?.pinloom_imports()?;
    assert_eq!(imports.len(), 1);
    assert_eq!(imports[0].sha256, hash);
    assert_eq!(imports[0].exported_at, DATE);
    assert!(!imports[0].imported_at.is_empty());
    assert_eq!((imports[0].sessions, imports[0].messages), (2, 3));
    Ok(())
}

#[test]
fn v1_optional_fields_and_validated_snapshot() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("export.json");
    let mut value = mixed_export();
    value["schemaVersion"] = json!(1);
    for project in value["projects"].as_array_mut().unwrap() {
        project.as_object_mut().unwrap().remove("favorite");
        for session in project["sessions"].as_array_mut().unwrap() {
            for message in session["messages"].as_array_mut().unwrap() {
                let fields = message.as_object_mut().unwrap();
                fields.remove("pinnedAt");
                fields.remove("model");
            }
        }
    }
    let sha256 = write_export(&path, &value)?;
    let input = PinloomImport::read(&path)?;
    fs::write(path, b"file was replaced after preview")?;
    let mut archive = Archive::open(&temp.path().join("archive"))?;
    assert_eq!(archive.import_pinloom(&input, |_| true)?.messages_added, 3);
    assert_eq!(archive.pinloom_imports()?[0].sha256, sha256);
    Ok(())
}

#[test]
fn rejects_invalid_exports_without_leaking_input_values() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("export.json");
    let valid = mixed_export();
    let mut duplicate_project = valid.clone();
    duplicate_project["projects"]
        .as_array_mut()
        .unwrap()
        .push(project("p1", vec![]));
    duplicate_project["counts"]["projects"] = json!(2);
    let mut moved_session = valid["projects"][0]["sessions"][0].clone();
    moved_session["projectId"] = json!("p2");
    let mut duplicate_session = valid.clone();
    duplicate_session["projects"]
        .as_array_mut()
        .unwrap()
        .push(project("p2", vec![moved_session]));
    duplicate_session["counts"]["projects"] = json!(2);
    duplicate_session["counts"]["sessions"] = json!(5);
    duplicate_session["counts"]["messages"] = json!(11);
    let mut duplicate_message = valid.clone();
    duplicate_message["projects"][0]["sessions"][2]["messages"][0]["id"] = json!("pin-1");
    let mut wrong_owner = valid.clone();
    wrong_owner["projects"][0]["sessions"][2]["projectId"] = json!("unknown");
    let mut blank_id = valid.clone();
    blank_id["projects"][0]["sessions"][2]["messages"][0]["id"] = json!("  ");
    let mut wrong_count = valid.clone();
    wrong_count["counts"]["sessions"] = json!(3);
    let mut wrong_kind = valid.clone();
    wrong_kind["kind"] = json!("private_synthetic_marker");
    let mut wrong_version = valid.clone();
    wrong_version["schemaVersion"] = json!(3);
    let mut wrong_type = valid.clone();
    wrong_type["projects"][0]["sessions"][2]["messages"][0]["pinned"] =
        json!("private_synthetic_marker");

    for (invalid, expected) in [
        (&duplicate_project, "project ID"),
        (&duplicate_session, "session ID"),
        (&duplicate_message, "message ID"),
        (&wrong_owner, "projectId"),
        (&blank_id, "message ID"),
        (&wrong_count, "counts"),
        (&wrong_kind, "kind"),
        (&wrong_version, "version"),
        (&wrong_type, "JSON"),
    ] {
        write_export(&path, invalid)?;
        let error = PinloomImport::read(&path)
            .err()
            .expect("invalid export accepted");
        let error = format!("{error:#}");
        assert!(error.contains(expected), "{error}");
        assert!(!error.contains("private_synthetic_marker"), "{error}");
    }

    fs::write(&path, br#"{"content":"private_synthetic_marker",!"#)?;
    let malformed = PinloomImport::read(&path)
        .err()
        .expect("malformed JSON accepted");
    assert!(!format!("{malformed:#}").contains("private_synthetic_marker"));
    Ok(())
}

#[test]
fn rejects_symlinks_directories_fifos_and_oversized_files() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("export.json");
    write_export(&path, &mixed_export())?;
    let link = temp.path().join("link.json");
    symlink(path, &link)?;
    assert!(PinloomImport::read(&link).is_err());
    assert!(PinloomImport::read(temp.path()).is_err());

    let fifo = temp.path().join("pipe.json");
    assert!(Command::new("mkfifo").arg(&fifo).status()?.success());
    assert!(PinloomImport::read(&fifo).is_err());

    let large = temp.path().join("large.json");
    fs::File::create(&large)?.set_len(256 * 1024 * 1024 + 1)?;
    let error = PinloomImport::read(&large)
        .err()
        .expect("oversized export accepted");
    assert!(format!("{error:#}").contains("256 MiB"));
    Ok(())
}

#[test]
fn cancelled_and_failed_imports_resume_without_partial_session_writes() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let data = temp.path().join("archive");
    let path = temp.path().join("export.json");
    write_export(&path, &mixed_export())?;
    let input = PinloomImport::read(&path)?;
    let mut archive = Archive::open(&data)?;
    let cancel = archive.import_pinloom(&input, |_| false)?;
    assert!(cancel.interrupted);
    assert_eq!((cancel.sessions_completed, cancel.messages_added), (0, 0));
    assert!(archive.pinloom_imports()?.is_empty());

    let mut progress = Vec::new();
    let cancel = archive.import_pinloom(&input, |report| {
        progress.push((report.sessions_completed, report.messages_added));
        report.sessions_completed < 1
    })?;
    assert!(cancel.interrupted);
    assert_eq!(progress, [(0, 0), (1, 2)]);
    assert_eq!((cancel.sessions_completed, cancel.messages_added), (1, 2));
    assert_eq!(archive.pinloom_imports()?[0].sessions, 1);

    let db = Connection::open(data.join("archive.sqlite3"))?;
    db.execute_batch(
        "CREATE TRIGGER fail_import BEFORE INSERT ON import_message
         WHEN NEW.original_message_id = 'codex-1' BEGIN SELECT RAISE(ABORT, 'private_synthetic_marker'); END;",
    )?;
    let partial = archive.import_pinloom(&input, |_| true)?;
    assert_eq!((partial.sessions_completed, partial.messages_added), (1, 0));
    assert!(!partial.interrupted);
    assert!(
        !partial
            .error
            .expect("import should fail")
            .contains("private_synthetic_marker")
    );
    assert_eq!(archive.sessions(&SessionFilter::default())?.len(), 1);
    assert!(
        archive
            .search("Codex answer", &SessionFilter::default(), 10)?
            .is_empty()
    );
    assert_eq!(archive.pinloom_imports()?[0].messages, 2);

    db.execute_batch("DROP TRIGGER fail_import")?;
    let resumed = archive.import_pinloom(&input, |_| true)?;
    assert_eq!((resumed.sessions_completed, resumed.messages_added), (2, 1));
    assert!(resumed.error.is_none());
    assert_eq!(archive.pinloom_imports()?[0].messages, 3);
    Ok(())
}

#[test]
fn updated_exports_extend_fork_and_preserve_longer_history() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("export.json");
    let mut archive = Archive::open(&temp.path().join("archive"))?;
    let mut apply = |messages| -> Result<_> {
        let hash = write_export(
            &path,
            &export(vec![project("p1", vec![session("s1", "claude", messages)])]),
        )?;
        let report = archive.import_pinloom(&PinloomImport::read(&path)?, |_| true)?;
        assert!(report.error.is_none());
        Ok((hash, report.messages_added))
    };
    let first = vec![message("first", "user", "first body")];
    let mut longer = first.clone();
    longer.push(message("next", "assistant", "next body"));
    let mut fork = first.clone();
    fork.push(message("next", "assistant", "changed body"));
    fork.push(message("last", "user", "third body"));
    let (hash, added) = apply(first.clone())?;
    assert_eq!(added, 1);
    assert_eq!(apply(longer)?.1, 1);
    assert_eq!(apply(fork)?.1, 3);
    assert_eq!(apply(first.clone())?.1, 0);
    let mut shorter = first;
    shorter[0]["pinTitle"] = json!("Different metadata in shorter input");
    assert_eq!(apply(shorter)?.1, 0);

    let sessions = archive.sessions(&SessionFilter::default())?;
    assert_eq!(sessions.len(), 2);
    assert!(
        sessions
            .iter()
            .all(|s| s.conflict && s.native_id == "pinloom:s1")
    );
    let original = sessions.iter().find(|s| s.message_count == 2).unwrap();
    assert_eq!(archive.messages(&original.id, 1, 10)?[0].body, "next body");
    let branch = sessions.iter().find(|s| s.message_count == 3).unwrap();
    assert_eq!(archive.messages(&branch.id, 1, 10)?[0].body, "changed body");
    let imports = archive.pinloom_imports()?;
    assert_eq!(imports.len(), 4);
    let original_batch = imports.iter().find(|batch| batch.sha256 == hash).unwrap();
    assert_eq!((original_batch.sessions, original_batch.messages), (1, 1));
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
    assert!(read_only.pinloom_imports()?.is_empty());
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
    assert!(archive.pinloom_imports()?.is_empty());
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

fn cli(data: &Path, command: &str, path: &Path, apply: bool) -> Result<Output> {
    let mut process = Command::new(env!("CARGO_BIN_EXE_my-memory-cli"));
    process.arg("--data-dir").arg(data).arg(command).arg(path);
    if apply {
        process.arg("--apply");
    }
    Ok(process.output()?)
}

#[test]
fn cli_requires_explicit_apply_and_inspection_never_creates_a_destination() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("export.json");
    let data = temp.path().join("archive");
    write_export(&path, &mixed_export())?;
    let inspected = cli(&data, "inspect-pinloom", &path, false)?;
    assert!(
        inspected.status.success(),
        "{}",
        String::from_utf8_lossy(&inspected.stderr)
    );
    let preview: Value = serde_json::from_slice(&inspected.stdout)?;
    assert_eq!(preview["import_messages"], 3);
    assert!(!data.exists());

    let refused = cli(&data, "import-pinloom", &path, false)?;
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("--apply"));
    assert!(!data.exists());

    let malformed = temp.path().join("malformed.json");
    fs::write(&malformed, b"{!")?;
    assert!(
        !cli(&data, "import-pinloom", &malformed, true)?
            .status
            .success()
    );
    assert!(!data.exists());
    let applied = cli(&data, "import-pinloom", &path, true)?;
    assert!(
        applied.status.success(),
        "{}",
        String::from_utf8_lossy(&applied.stderr)
    );
    let report: Value = serde_json::from_slice(&applied.stdout)?;
    assert_eq!(report["messages_added"], 3);
    assert_eq!(
        Archive::open_read_only(&data)?.pinloom_imports()?[0].sessions,
        2
    );
    Ok(())
}

#[test]
fn native_session_id_colliding_with_later_pinloom_import_stays_separate() -> Result<()> {
    assert_colliding_session_namespaces(false)
}

#[test]
fn pinloom_session_id_colliding_with_later_native_collection_stays_separate() -> Result<()> {
    assert_colliding_session_namespaces(true)
}

fn assert_colliding_session_namespaces(import_first: bool) -> Result<()> {
    let temp = tempfile::tempdir()?;
    let source = temp.path().join("source");
    fs::create_dir(&source)?;
    let native = json!({
        "type": "user", "sessionId": "pinloom:s1", "timestamp": DATE,
        "cwd": "/synthetic/native", "message": {"role": "user", "content": FIRST}
    });
    let title = json!({"type":"custom-title","customTitle":"Native title"});
    fs::write(source.join("native.jsonl"), format!("{title}\n{native}\n"))?;

    let path = temp.path().join("export.json");
    write_export(&path, &mixed_export())?;
    let input = PinloomImport::read(&path)?;
    let mut archive = Archive::open(&temp.path().join("archive"))?;
    let source_id = archive.add_source(Provider::Claude, &source)?;
    if import_first {
        assert_eq!(archive.import_pinloom(&input, |_| true)?.messages_added, 3);
        assert_eq!(archive.collect(source_id, true)?.messages_added, 1);
    } else {
        assert_eq!(archive.collect(source_id, true)?.messages_added, 1);
        assert_eq!(archive.import_pinloom(&input, |_| true)?.messages_added, 3);
    }

    let sessions = archive.sessions(&SessionFilter::default())?;
    assert_eq!(sessions.len(), 3);
    let matching = sessions
        .iter()
        .filter(|s| s.native_id == "pinloom:s1")
        .collect::<Vec<_>>();
    assert_eq!(matching.len(), 2);
    assert!(matching.iter().all(|s| !s.conflict));
    let native = matching.iter().find(|s| s.message_count == 1).unwrap();
    let imported = matching.iter().find(|s| s.message_count == 2).unwrap();
    assert_eq!(
        native.id,
        format!("claude-{:x}", Sha256::digest(b"pinloom:s1"))
    );
    assert_ne!(native.id, imported.id);
    assert_eq!(native.title, "Native title");
    assert_eq!(native.project.as_deref(), Some("/synthetic/native"));
    let native_messages = archive.messages(&native.id, 0, 10)?;
    assert_eq!(native_messages.len(), 1);
    assert_eq!(native_messages[0].body, FIRST);
    assert_eq!(imported.title, "Synthetic conversation");
    assert_eq!(imported.project.as_deref(), Some("/synthetic/project"));
    let imported_messages = archive.messages(&imported.id, 0, 10)?;
    assert_eq!(imported_messages.len(), 2);
    assert!(imported_messages.iter().all(|m| m.body == FIRST));
    assert_eq!(archive.sources()?[0].session_count, 1);
    assert_eq!(archive.collect(source_id, true)?.messages_added, 0);
    assert_eq!(archive.import_pinloom(&input, |_| true)?.messages_added, 0);
    let hits = archive.search("정확하게", &SessionFilter::default(), 10)?;
    assert_eq!(hits.len(), 3);
    assert!(hits.iter().all(|hit| !hit.session.conflict));
    Ok(())
}

#[test]
fn cli_prints_committed_counts_and_exits_nonzero_on_partial_failure() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("export.json");
    let data = temp.path().join("archive");
    write_export(&path, &mixed_export())?;
    drop(Archive::open(&data)?);
    let db = Connection::open(data.join("archive.sqlite3"))?;
    db.execute_batch(
        "CREATE TRIGGER fail_import BEFORE INSERT ON import_session
         WHEN NEW.original_session_id = 's2' BEGIN SELECT RAISE(ABORT, 'private_synthetic_marker'); END;",
    )?;
    let output = cli(&data, "import-pinloom", &path, true)?;
    assert!(!output.status.success());
    let report: Value = serde_json::from_slice(&output.stdout)?;
    assert_eq!(report["sessions_completed"], 1);
    assert_eq!(report["messages_added"], 2);
    assert_eq!(report["interrupted"], false);
    assert!(report["error"].is_string());
    assert!(!String::from_utf8_lossy(&output.stdout).contains("private_synthetic_marker"));
    assert!(!String::from_utf8_lossy(&output.stderr).contains("private_synthetic_marker"));
    assert_eq!(
        Archive::open_read_only(&data)?.pinloom_imports()?[0].sessions,
        1
    );
    Ok(())
}
