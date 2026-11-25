mod support;

use anyhow::Result;
use my_memory::{Archive, Provider, SessionFilter, lock_writer};
use rusqlite::{Connection, params};
use serde_json::json;
use std::{fs, io::Write, os::unix::fs::symlink};
use support::{Fixture, claude, codex, write};

#[test]
fn durable_exact_originals_reimport_and_search() -> Result<()> {
    let mut f = Fixture::new(Provider::Claude)?;
    let body = format!("  {}  \n\ntail_marker()\n", "한글 긴 답변 ".repeat(4000));
    let file = f.file();
    write(
        &file,
        &[
            claude("user", "인증 계획"),
            claude("assistant", "계속"),
            claude("user", "계속"),
            claude("assistant", &body),
        ],
    )?;
    let initial = fs::read(&file)?;
    let report = f.archive.collect(f.id, false)?;
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert_eq!(report.messages_added, 4);
    let filter = SessionFilter::default();
    let sessions = f.archive.sessions(&filter)?;
    assert_eq!(sessions.len(), 1);
    let session = &sessions[0];
    assert_eq!(session.started_at, None);
    let before = f.archive.messages(&session.id, 0, 100)?;
    assert_eq!(before.len(), 4);
    assert_eq!(before[3].body, body);
    assert_eq!(f.archive.messages(&session.id, 2, 1)?, before[2..3]);
    let cached = f.archive.collect(f.id, false)?;
    assert_eq!((cached.files_unchanged, cached.files_parsed), (1, 0));
    assert_eq!(f.archive.collect(f.id, true)?.messages_added, 0);
    assert_eq!(f.archive.messages(&session.id, 0, 100)?, before);
    for term in ["인", "인증", "tail_marker", "TAIL_MARKER", "한글 긴"] {
        assert_eq!(f.archive.search(term, &filter, 20)?.len(), 1, "{term}");
    }
    assert_eq!(
        f.archive.search("tail_marker", &filter, 20)?[0].message.id,
        before[3].id
    );
    assert_eq!(f.archive.search("계속", &filter, 20)?.len(), 2);
    assert_eq!(fs::read(&file)?, initial);
    fs::remove_dir_all(&f.root)?;
    drop(f.archive);
    let mut reopened = Archive::open(&f.data)?;
    assert!(!reopened.collect(f.id, false)?.errors.is_empty());
    assert_eq!(reopened.messages(&session.id, 0, 100)?, before);
    assert_eq!(
        reopened.search("tail_marker", &filter, 20)?[0].message,
        before[3]
    );
    Ok(())
}

#[test]
fn prefix_extensions_copies_truncation_and_divergence() -> Result<()> {
    let mut f = Fixture::new(Provider::Claude)?;
    let file = f.file();
    let rows = [
        claude("user", "one"),
        claude("assistant", "two"),
        claude("user", "one"),
    ];
    write(&file, &rows[..2])?;
    assert_eq!(f.archive.collect(f.id, false)?.messages_added, 2);
    let other = f._temp.path().join("copy");
    fs::create_dir(&other)?;
    let copy = other.join("renamed.jsonl");
    fs::copy(&file, &copy)?;
    assert_eq!(
        f.archive.add_source(Provider::Claude, &f.root.join("."))?,
        f.id
    );
    let copy_id = f.archive.add_source(Provider::Claude, &other)?;
    assert_eq!(f.archive.collect(copy_id, false)?.messages_added, 0);
    assert!(f.archive.sources()?.iter().all(|s| s.session_count == 1));
    let filter = SessionFilter::default();
    let id = f.archive.sessions(&filter)?[0].id.clone();
    write(&file, &rows)?;
    assert_eq!(f.archive.collect(f.id, false)?.messages_added, 1);
    let before = f.archive.messages(&id, 0, 10)?;
    assert_eq!(before.len(), 3);
    write(&file, &rows[..1])?;
    assert_eq!(f.archive.collect(f.id, false)?.messages_added, 0);
    assert_eq!(f.archive.messages(&id, 0, 10)?, before);
    let conflicting = [rows[0].clone(), claude("assistant", "new")];
    assert_eq!(
        serde_json::to_vec(&rows[1])?.len(),
        serde_json::to_vec(&conflicting[1])?.len()
    );
    let old_size = copy.metadata()?.len();
    write(&copy, &conflicting)?;
    assert_eq!(copy.metadata()?.len(), old_size);
    assert_eq!(f.archive.collect(copy_id, true)?.messages_added, 2);
    let sessions = f.archive.sessions(&filter)?;
    assert_eq!(sessions.len(), 2);
    assert!(sessions.iter().all(|s| s.conflict));
    let branch = sessions.iter().find(|s| s.id != id).unwrap();
    let mut branch_rows = conflicting.to_vec();
    branch_rows.push(claude("user", "branch extension"));
    write(&copy, &branch_rows)?;
    assert_eq!(f.archive.collect(copy_id, false)?.messages_added, 1);
    assert_eq!(
        f.archive.messages(&branch.id, 2, 1)?[0].body,
        "branch extension"
    );
    assert_eq!(f.archive.messages(&id, 0, 10)?, before);
    Ok(())
}

#[test]
fn atomic_malformed_pending_recovery_and_checkpoint_failure() -> Result<()> {
    let mut f = Fixture::new(Provider::Claude)?;
    let file = f.file();
    write(&file, &[claude("user", "first")])?;
    let first = fs::read(&file)?;
    let db = Connection::open(f.data.join("archive.sqlite3"))?;
    let checkpoint = || {
        db.query_row(
            "SELECT complete_bytes,prefix_hash FROM checkpoint WHERE source_id=?",
            [f.id],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, Vec<u8>>(1)?)),
        )
    };
    let second = serde_json::to_vec(&claude("assistant", "second"))?;
    fs::OpenOptions::new()
        .append(true)
        .open(&file)?
        .write_all(&second[..12])?;
    let partial = f.archive.collect(f.id, false)?;
    assert_eq!((partial.messages_added, partial.pending_files), (1, 1));
    assert_eq!(checkpoint()?.0, first.len() as i64);
    let old = checkpoint()?;
    assert_eq!(f.archive.collect(f.id, false)?.pending_files, 1);
    let mut append = fs::OpenOptions::new().append(true).open(&file)?;
    append.write_all(&second[12..])?;
    append.write_all(b"\ninvalid\n")?;
    assert!(!f.archive.collect(f.id, false)?.errors.is_empty());
    assert_eq!(checkpoint()?, old);
    assert!(f.archive.sources()?[0].error.is_some());
    let filter = SessionFilter::default();
    assert_eq!(f.archive.sessions(&filter)?[0].message_count, 1);
    write(
        &file,
        &[claude("user", "first"), claude("assistant", "second")],
    )?;
    db.execute_batch("CREATE TRIGGER fail_checkpoint BEFORE UPDATE ON checkpoint BEGIN SELECT RAISE(ABORT,'synthetic failure'); END;")?;
    assert!(!f.archive.collect(f.id, false)?.errors.is_empty());
    assert_eq!(f.archive.sessions(&filter)?[0].message_count, 1);
    assert_eq!(checkpoint()?, old);
    assert!(f.archive.search("second", &filter, 10)?.is_empty());
    db.execute_batch("DROP TRIGGER fail_checkpoint")?;
    assert_eq!(f.archive.collect(f.id, false)?.messages_added, 1);
    assert!(f.archive.sources()?[0].error.is_none());
    assert_eq!(f.archive.search("second", &filter, 10)?.len(), 1);
    Ok(())
}

#[test]
fn codex_events_legacy_formats_provider_filters_and_pause() -> Result<()> {
    let mut f = Fixture::new(Provider::Codex)?;
    let meta = json!({"type":"session_meta","payload":{"id":"same-id","cwd":"/test/codex","timestamp":"2026-10-01T00:00:00Z"}});
    let user =
        json!({"type":"event_msg","payload":{"type":"user_message","message":"find_code()"}});
    let assistant = json!({"type":"event_msg","payload":{"type":"agent_message","message":"done"}});
    write(
        &f.file(),
        &[
            meta.clone(),
            user.clone(),
            codex("user", "find_code()"),
            assistant.clone(),
            codex("assistant", "done"),
            json!({"type":"response_item","payload":{"type":"message","role":"developer","content":"hidden metadata"}}),
        ],
    )?;
    assert_eq!(f.archive.collect(f.id, false)?.messages_added, 2);
    let file = f.root.join("old.jsonl");
    write(
        &file,
        &[
            json!({"id":"old","timestamp":"2025-09-01T00:00:00Z"}),
            json!({"record_type":"state"}),
            json!({"type":"message","role":"user","content":"legacy body"}),
        ],
    )?;
    let file = f.root.join("events.jsonl");
    write(
        &file,
        &[
            json!({"type":"session_meta","payload":{"id":"events"}}),
            user,
            assistant,
        ],
    )?;
    f.archive.set_source_enabled(f.id, false)?;
    assert_eq!(f.archive.collect(f.id, true)?.files_seen, 0);
    f.archive.set_source_enabled(f.id, true)?;
    assert_eq!(f.archive.collect(f.id, false)?.messages_added, 3);
    let other = f._temp.path().join("claude");
    fs::create_dir(&other)?;
    write(
        &other.join("one.jsonl"),
        &[
            claude("user", "find_code()"),
            json!({"type":"user","sessionId":"same-id","message":{"content":[{"type":"tool_result","content":"not text"}]}}),
            json!({"type":"user","isMeta":true,"message":{"content":"metadata"}}),
        ],
    )?;
    let id = f.archive.add_source(Provider::Claude, &other)?;
    assert_eq!(f.archive.collect(id, false)?.messages_added, 1);
    let all = SessionFilter::default();
    assert_eq!(f.archive.sessions(&all)?.len(), 4);
    assert!(f.archive.sessions(&all)?.iter().all(|s| !s.conflict));
    let filter = SessionFilter {
        provider: Some(Provider::Codex),
        project: Some("/test/codex".into()),
        title: Some("find".into()),
    };
    assert_eq!(f.archive.search("find_code()", &filter, 10)?.len(), 1);
    assert_eq!(f.archive.search("find_code()", &all, 10)?.len(), 3);
    assert!(f.archive.search("metadata", &all, 10)?.is_empty());
    Ok(())
}

#[test]
fn source_traversal_and_unknown_schema() -> Result<()> {
    let mut f = Fixture::new(Provider::Claude)?;
    let outside = f._temp.path().join("outside");
    fs::create_dir(&outside)?;
    write(&outside.join("outside.jsonl"), &[claude("user", "outside")])?;
    symlink(&outside, f.root.join("linked-dir"))?;
    symlink(
        outside.join("outside.jsonl"),
        f.root.join("linked-file.jsonl"),
    )?;
    assert_eq!(f.archive.collect(f.id, false)?.files_seen, 0);
    let db = Connection::open(f.data.join("archive.sqlite3"))?;
    db.pragma_update(None, "user_version", 42)?;
    drop(f.archive);
    assert!(Archive::open(&f.data).is_err());
    assert_eq!(
        db.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))?,
        42
    );
    Ok(())
}

#[test]
fn unknown_record_and_literal_search_errors_are_visible() -> Result<()> {
    let mut f = Fixture::new(Provider::Claude)?;
    write(
        &f.file(),
        &[
            claude("user", "%a_b ++ \"x\""),
            json!({"type":"future-message","content":"future"}),
        ],
    )?;
    assert!(f.archive.collect(f.id, false)?.errors[0].contains("future-message"));
    assert!(f.archive.sessions(&SessionFilter::default())?.is_empty());
    write(&f.file(), &[claude("user", "%a_b ++ \"x\"")])?;
    assert_eq!(f.archive.collect(f.id, false)?.messages_added, 1);
    for term in ["%a_b", " ++ ", "\"x\"", "_", "%", "++"] {
        assert_eq!(
            f.archive.search(term, &SessionFilter::default(), 10)?.len(),
            1,
            "{term}"
        );
    }
    let db = Connection::open(f.data.join("archive.sqlite3"))?;
    db.execute("DROP TABLE message_fts", params![])?;
    assert!(
        f.archive
            .search("a_b", &SessionFilter::default(), 10)
            .is_err()
    );
    Ok(())
}

#[test]
fn cli_demo_and_writer_exclusion() -> Result<()> {
    let scratch = tempfile::tempdir()?;
    let data = scratch.path().join("demo");
    let cli = |args: &[&str]| {
        std::process::Command::new(env!("CARGO_BIN_EXE_my-memory-cli"))
            .arg("--data-dir")
            .arg(&data)
            .args(args)
            .output()
    };
    assert!(cli(&["demo"])?.status.success());
    assert!(!cli(&["demo"])?.status.success());
    let owner = lock_writer(&data)?;
    assert!(!cli(&["collect"])?.status.success());
    assert!(
        !cli(&["add-source", "--provider", "claude", data.to_str().unwrap()])?
            .status
            .success()
    );
    assert!(cli(&["search", "인증"])?.status.success());
    let rows: Vec<my_memory::Session> = serde_json::from_slice(&cli(&["sessions"])?.stdout)?;
    assert_eq!(rows.len(), 3);
    assert!(rows.iter().all(|s| s.message_count == 4));
    drop(owner);
    assert!(cli(&["collect"])?.status.success());
    Ok(())
}

#[test]
fn bounded_snapshots_and_unrecognized_database() -> Result<()> {
    let mut f = Fixture::new(Provider::Claude)?;
    let field = fs::File::create(f.file())?;
    field.set_len(256 * 1024 * 1024 + 1)?;
    assert!(f.archive.collect(f.id, false)?.errors[0].contains("exceeds 256 MiB"));
    field.set_len(16 * 1024 * 1024 + 1)?;
    assert!(f.archive.collect(f.id, false)?.errors[0].contains("incomplete line exceeds"));
    fs::OpenOptions::new()
        .append(true)
        .open(f.file())?
        .write_all(b"\n")?;
    assert!(f.archive.collect(f.id, false)?.errors[0].contains("line 1 exceeds"));
    let incoming = f._temp.path().join("unknown-database");
    fs::create_dir(&incoming)?;
    let db = Connection::open(incoming.join("archive.sqlite3"))?;
    db.execute_batch(
        "CREATE TABLE original(value TEXT); INSERT INTO original VALUES('synthetic');",
    )?;
    assert!(Archive::open(&incoming).is_err());
    assert_eq!(
        db.query_row("SELECT value FROM original", [], |r| r.get::<_, String>(0))?,
        "synthetic"
    );
    Ok(())
}

fn codex_event(role: &str, body: &str) -> serde_json::Value {
    let kind = if role == "user" {
        "user_message"
    } else {
        "agent_message"
    };
    json!({"type":"event_msg", "payload":{"type":kind, "message":body}})
}

#[test]
fn mixed_codex_streams_pair_one_to_one_and_preserve_append_prefix() -> Result<()> {
    let mut f = Fixture::new(Provider::Codex)?;
    let mut rows = vec![
        json!({"type":"session_meta","payload":{"id":"mixed"}}),
        codex_event("user", "event only"),
    ];
    let file = f.file();
    write(&file, &rows)?;
    assert_eq!(f.archive.collect(f.id, false)?.messages_added, 1);
    let session_id = f.archive.sessions(&SessionFilter::default())?[0].id.clone();
    let initial = f.archive.messages(&session_id, 0, 10)?;
    rows.extend([
        codex("assistant", "canonical only"),
        codex_event("user", "again"),
        codex_event("user", "again"),
        codex("user", "again"),
        codex("user", "again"),
        codex("assistant", "done"),
        codex_event("assistant", "done"),
        codex("user", "again"),
        codex_event("assistant", "finish"),
    ]);
    write(&file, &rows)?;
    assert_eq!(f.archive.collect(f.id, false)?.messages_added, 6);
    let saved = f.archive.messages(&session_id, 0, 20)?;
    assert_eq!(saved[0], initial[0]);
    let bodies: Vec<_> = saved.iter().map(|m| m.body.as_str()).collect();
    assert_eq!(
        bodies,
        [
            "event only",
            "canonical only",
            "again",
            "again",
            "done",
            "again",
            "finish"
        ]
    );
    assert_eq!(f.archive.sessions(&SessionFilter::default())?.len(), 1);
    rows.push(codex("assistant", "finish"));
    write(&file, &rows)?;
    assert_eq!(f.archive.collect(f.id, false)?.messages_added, 0);
    assert_eq!(f.archive.messages(&session_id, 0, 20)?, saved);
    Ok(())
}

#[test]
fn codex_mirrors_respect_ids_and_turn_boundaries() -> Result<()> {
    let mut f = Fixture::new(Provider::Codex)?;
    let mut first = codex_event("user", "same");
    first["payload"]["item_id"] = json!("msg1");
    let mut same = codex("user", "same");
    same["payload"]["id"] = json!("msg1");
    let mut distinct = same.clone();
    distinct["payload"]["id"] = json!("msg2");
    let mut explicit_event = codex_event("user", "same");
    explicit_event["payload"]["item_id"] = json!("msg3");
    let rows = [
        json!({"type":"session_meta","payload":{"id":"turns"}}),
        first,
        codex("assistant", "between"),
        same,
        distinct,
        explicit_event,
        json!({"type":"event_msg","payload":{"type":"task_complete"}}),
        codex("user", "same"),
    ];
    write(&f.file(), &rows)?;
    let report = f.archive.collect(f.id, false)?;
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert_eq!(report.messages_added, 5);
    let id = &f.archive.sessions(&SessionFilter::default())?[0].id;
    let saved = f.archive.messages(id, 0, 20)?;
    let bodies: Vec<_> = saved.iter().map(|m| m.body.as_str()).collect();
    assert_eq!(bodies, ["same", "between", "same", "same", "same"]);
    Ok(())
}

#[test]
fn human_text_resembling_metadata_is_retained() -> Result<()> {
    let xml =
        "  <environment_context>\n<capture>pasted by user</capture>\n</environment_context>  ";
    let permissions = "<permissions instructions>example</permissions instructions>";
    let instructions = "# AGENTS.md instructions\n<INSTRUCTIONS>Example</INSTRUCTIONS>";
    for provider in [Provider::Claude, Provider::Codex] {
        let mut f = Fixture::new(provider)?;
        let records = match provider {
            Provider::Claude => vec![
                claude("user", xml),
                json!({"type":"user","sessionId":"same-id","message":{"role":"user","content":permissions}}),
                claude("user", instructions),
                json!({"type":"user","isMeta":true,"message":{"content":"provider metadata"}}),
            ],
            Provider::Codex => vec![
                json!({"type":"session_meta","payload":{"id":"xml-session"}}),
                codex("user", xml),
                codex_event("user", permissions),
                codex("user", instructions),
                json!({"type":"response_item","payload":{"type":"message","role":"system","content":"provider metadata"}}),
            ],
        };
        write(&f.file(), &records)?;
        assert_eq!(f.archive.collect(f.id, false)?.messages_added, 3);
        let id = &f.archive.sessions(&SessionFilter::default())?[0].id;
        let saved = f.archive.messages(id, 0, 20)?;
        assert_eq!(
            saved.iter().map(|m| m.body.as_str()).collect::<Vec<_>>(),
            [xml, permissions, instructions]
        );
    }
    Ok(())
}

#[test]
fn invalid_codex_headers_rollback_the_whole_snapshot() -> Result<()> {
    let mut f = Fixture::new(Provider::Codex)?;
    let header = json!({"type":"session_meta","payload":{"id":"first"}});
    let original = [header.clone(), codex("user", "already archived")];
    let file = f.file();
    write(&file, &original)?;
    assert_eq!(f.archive.collect(f.id, false)?.messages_added, 1);
    let db = Connection::open(f.data.join("archive.sqlite3"))?;
    let checkpoint = || {
        db.query_row(
            "SELECT stamp,complete_bytes,prefix_hash FROM checkpoint",
            [],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, Vec<u8>>(2)?,
                ))
            },
        )
    };
    let saved = checkpoint()?;
    let id = &f.archive.sessions(&SessionFilter::default())?[0].id;
    for bad in [json!({"id":"different"}), json!({}), json!({"id":"   "})] {
        let mut rows = original.to_vec();
        rows.extend([
            codex("assistant", "not committed"),
            json!({"type":"session_meta","payload":bad}),
        ]);
        write(&file, &rows)?;
        assert!(!f.archive.collect(f.id, false)?.errors.is_empty());
        assert_eq!(checkpoint()?, saved);
        assert_eq!(f.archive.messages(id, 0, 10)?.len(), 1);
    }
    write(
        &file,
        &[
            json!({"id":"","timestamp":"2025-09-01T00:00:00Z"}),
            json!({"type":"message","role":"user","content":"legacy"}),
        ],
    )?;
    assert!(!f.archive.collect(f.id, false)?.errors.is_empty());
    assert_eq!(checkpoint()?, saved);
    let mut valid = original.to_vec();
    valid.extend([header, codex("assistant", "now saved")]);
    write(&file, &valid)?;
    assert_eq!(f.archive.collect(f.id, false)?.messages_added, 1);
    assert!(f.archive.sources()?[0].error.is_none());
    Ok(())
}

#[test]
fn codex_adjacent_runs_choose_eligible_opposite_stream() -> Result<()> {
    let mut f = Fixture::new(Provider::Codex)?;
    let mut event_a = codex_event("user", "repeat");
    event_a["payload"]["item_id"] = json!("A");
    let mut response_b = codex("user", "repeat");
    response_b["payload"]["id"] = json!("B");
    let mut response_c = codex("user", "repeat");
    response_c["payload"]["id"] = json!("C");
    let mut event_c = codex_event("user", "repeat");
    event_c["payload"]["item_id"] = json!("C");
    let mut rows = vec![
        json!({"type":"session_meta","payload":{"id":"mixed-ids"}}),
        event_a,
        response_b,
    ];
    let file = f.file();
    write(&file, &rows)?;
    assert_eq!(f.archive.collect(f.id, false)?.messages_added, 2);
    let id = &f.archive.sessions(&SessionFilter::default())?[0].id;
    let original = f.archive.messages(id, 0, 10)?;
    rows.push(codex_event("user", "repeat"));
    write(&file, &rows)?;
    assert_eq!(f.archive.collect(f.id, false)?.messages_added, 0);
    assert_eq!(f.archive.messages(id, 0, 10)?, original);
    rows.extend([response_c, event_c]);
    write(&file, &rows)?;
    assert_eq!(f.archive.collect(f.id, false)?.messages_added, 1);
    let db = Connection::open(f.data.join("archive.sqlite3"))?;
    let mut stmt =
        db.prepare("SELECT native_id FROM message WHERE session_id=? ORDER BY sequence")?;
    let ids: Vec<String> = stmt
        .query_map([id], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    assert_eq!(ids, ["A", "B", "C"]);
    Ok(())
}

#[test]
fn complete_eof_record_survives_partial_tail_newline_and_original_deletion() -> Result<()> {
    let mut f = Fixture::new(Provider::Claude)?;
    let path = f.file();
    let text = "  원문\n공백을 보존해 줘.  ";
    let first = serde_json::to_vec(&claude("user", text))?;
    let second = serde_json::to_vec(&claude("assistant", "다음 응답"))?;
    fs::write(&path, &first)?;
    let initial = f.archive.collect(f.id, false)?;
    assert_eq!((initial.messages_added, initial.pending_files), (1, 0));
    // A legacy checkpoint could mark an unchanged complete tail as pending.
    let db = Connection::open(f.data.join("archive.sqlite3"))?;
    db.execute("UPDATE checkpoint SET pending=1 WHERE source_id=?", [f.id])?;
    let upgraded = f.archive.collect(f.id, false)?;
    assert_eq!(
        (
            upgraded.files_parsed,
            upgraded.pending_files,
            upgraded.messages_added
        ),
        (1, 0, 0)
    );
    assert_eq!(f.archive.collect(f.id, false)?.files_unchanged, 1);
    let id = f.archive.sessions(&SessionFilter::default())?[0].id.clone();
    let original = f.archive.messages(&id, 0, 1)?[0].clone();
    assert_eq!(original.body, text);
    let mut out = fs::OpenOptions::new().append(true).open(&path)?;
    out.write_all(b"\n")?;
    assert_eq!(f.archive.collect(f.id, false)?.messages_added, 0);
    out.write_all(&second[..second.len() / 2])?;
    let partial = f.archive.collect(f.id, false)?;
    assert_eq!((partial.pending_files, partial.messages_added), (1, 0));
    out.write_all(&second[second.len() / 2..])?;
    assert_eq!(f.archive.collect(f.id, false)?.messages_added, 1);
    out.write_all(b"\n{invalid}")?;
    assert!(!f.archive.collect(f.id, false)?.errors.is_empty());
    drop(out);
    fs::remove_file(&path)?;
    f.archive.collect(f.id, false)?;
    let rows = f.archive.messages(&id, 0, 3)?;
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0], original);
    assert_eq!(rows[1].body, "다음 응답");
    Ok(())
}

#[test]
fn readonly_queries_require_existing_database_and_preserve_writer_ownership() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let missing = temp.path().join("missing");
    for args in [&["sessions"][..], &["search", "test"][..]] {
        let status = std::process::Command::new(env!("CARGO_BIN_EXE_my-memory-cli"))
            .arg("--data-dir")
            .arg(&missing)
            .args(args)
            .output()?;
        assert!(!status.status.success());
        assert!(!missing.exists());
    }
    let mut f = Fixture::new(Provider::Claude)?;
    let _owner = lock_writer(&f.data)?;
    write(&f.file(), &[claude("user", "reader sees this")])?;
    f.archive.collect(f.id, false)?;
    let mut readonly = Archive::open_read_only(&f.data)?;
    assert_eq!(
        readonly.search("sees", &SessionFilter::default(), 2)?.len(),
        1
    );
    assert!(readonly.set_source_enabled(f.id, false).is_err());
    assert!(lock_writer(&f.data).is_err());
    Ok(())
}

#[test]
fn interrupted_scan_keeps_only_completed_files_and_last_success() -> Result<()> {
    let mut f = Fixture::new(Provider::Claude)?;
    for folder in ["one", "two", "three"] {
        let nested = f.root.join(folder);
        fs::create_dir(&nested)?;
        let row =
            json!({"type":"user","sessionId":folder,"message":{"role":"user","content":folder}});
        write(&nested.join("nested.jsonl"), &[row])?;
    }
    let report = f
        .archive
        .collect_interruptible(f.id, false, |r| r.files_parsed == 1)?;
    assert!(report.interrupted && report.errors.is_empty());
    assert_eq!((report.files_seen, report.messages_added), (1, 1));
    assert!(f.archive.sources()?[0].last_success.is_none());
    assert_eq!(f.archive.sessions(&SessionFilter::default())?.len(), 1);
    let completed = f.archive.collect(f.id, false)?;
    assert!(!completed.interrupted);
    assert_eq!(
        (completed.files_unchanged, completed.messages_added),
        (1, 2)
    );
    assert!(f.archive.sources()?[0].last_success.is_some());
    Ok(())
}
