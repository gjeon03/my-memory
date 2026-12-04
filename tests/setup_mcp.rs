#[path = "support/mcp_client.rs"]
mod client;

use anyhow::{Context, Result, bail};
use client::{Client, error};
use my_memory::{
    Archive, SessionFilter,
    runtime::{Command, Event, Runtime, Snapshot},
    setup::Inbox,
    sources::Discovery,
};
use serde_json::{Value, json};
use std::{
    ffi::OsStr,
    fs,
    io::Write,
    os::unix::fs::{PermissionsExt, symlink},
    path::Path,
    time::{Duration, Instant},
};

const FORMAT: &str = "{\"type\":\"user\",\"sessionId\":\"stdio\",\"message\":{\"content\":\"synthetic local message\"}}\n";

fn snapshot(runtime: &Runtime, want: impl Fn(&Snapshot) -> bool) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(12);
    loop {
        match runtime
            .events
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))?
        {
            Event::Collected(s) if want(&s) => return Ok(()),
            Event::Error(e) => bail!("runtime error: {e}"),
            _ => (),
        }
    }
}

fn setup(data: &Path, roots: &[&Path]) -> Result<Client> {
    let mut args = vec![OsStr::new("--setup")];
    for r in roots {
        args.extend([OsStr::new("--allow-root"), r.as_os_str()]);
    }
    Ok(Client::connect_with(data, &args)?.0)
}

fn propose(client: &mut Client, path: &Path) -> Result<(Value, Value)> {
    let found = client.success("memory_discover_sources", json!({"paths":[path]}))?;
    let item = &found["candidates"][0];
    let candidate = item["candidate_id"]
        .as_str()
        .context("candidate expected")?;
    assert!(!found.to_string().contains("synthetic local message"));
    let req = client.success(
        "memory_configure_source",
        json!({"candidate_id": candidate}),
    )?;
    assert_eq!(req["status"], "pending_confirmation");
    Ok((item.clone(), req))
}

#[test]
fn closed_app_proposals_restart_confirmation_append_and_rejection() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let base = temp.path().canonicalize()?;
    let data = base.join("db");
    let root = base.join("approved");
    let child = root.join("sessions");
    let extra = base.join("custom");
    fs::create_dir_all(&child)?;
    fs::create_dir(&extra)?;
    fs::write(child.join("session.jsonl"), FORMAT)?;
    fs::write(extra.join("session.jsonl"), FORMAT)?;
    drop(Archive::open(&data)?);
    let mut cli = setup(&data, &[&root, &extra])?;
    let tools = cli.request("tools/list", json!({}))?;
    let tools = tools["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 3);
    assert!(
        tools
            .iter()
            .all(|t| t["name"].as_str().unwrap().starts_with("memory_"))
    );
    assert!(cli.call("memory_get_context", json!({}))?["error"].is_object());
    assert!(
        !error(cli.call(
            "memory_discover_sources",
            json!({"paths":[base.join("outside")]})
        )?)?
        .is_empty()
    );
    let (old, req) = propose(&mut cli, &child)?;
    let id = req["id"].as_str().unwrap();
    let pending = data.join("source-requests").join(format!("{id}.json"));
    assert_eq!(fs::metadata(&pending)?.permissions().mode() & 0o777, 0o600);
    assert_eq!(
        fs::metadata(pending.parent().unwrap())?
            .permissions()
            .mode()
            & 0o777,
        0o700
    );
    assert!(Archive::open_read_only(&data)?.sources()?.is_empty());
    cli.finish_clean()?;
    let mut cli = setup(&data, &[&root, &extra])?;
    assert!(
        error(cli.call(
            "memory_configure_source",
            json!({"candidate_id":old["candidate_id"]})
        )?)?
        .contains("discover")
    );
    assert_eq!(propose(&mut cli, &child)?.1["id"], id);
    let runtime = Runtime::start(&data, || {})?;
    snapshot(&runtime, |s| {
        s.source_requests.len() == 1 && s.sources.is_empty()
    })?;
    runtime.command(Command::ReviewSourceRequest {
        id: id.into(),
        accept: true,
    })?;
    snapshot(&runtime, |s| {
        s.source_requests.is_empty() && s.sources.len() == 1 && s.sources[0].session_count == 1
    })?;
    let connected = cli.success("memory_source_request_status", json!({"request_id":id}))?;
    assert_eq!(connected["status"], "connected");
    assert!(connected["source_id"].as_i64().is_some());
    runtime.command(Command::ReviewSourceRequest {
        id: id.into(),
        accept: true,
    })?;
    let (_, rejected) = propose(&mut cli, &extra)?;
    let second = rejected["id"].as_str().unwrap();
    snapshot(&runtime, |s| {
        s.source_requests.iter().any(|r| r.id == second)
    })?;
    runtime.command(Command::ReviewSourceRequest {
        id: second.into(),
        accept: false,
    })?;
    snapshot(&runtime, |s| s.source_requests.is_empty())?;
    assert_eq!(
        cli.success("memory_source_request_status", json!({"request_id":second}))?["status"],
        "rejected"
    );
    write!(
        fs::OpenOptions::new()
            .append(true)
            .open(child.join("session.jsonl"))?,
        "{}",
        FORMAT.replace("synthetic local message", "synthetic appended")
    )?;
    let reader = Archive::open_read_only(&data)?;
    snapshot(&runtime, |_| {
        reader
            .search("synthetic appended", &SessionFilter::default(), 2)
            .is_ok_and(|hits| hits.len() == 1)
    })?;
    assert_eq!(reader.sources()?.len(), 1);
    drop(runtime);
    let again = Runtime::start(&data, || {})?;
    snapshot(&again, |s| {
        s.sources.len() == 1 && s.source_requests.is_empty()
    })?;
    cli.finish_clean()
}

#[test]
fn changed_paths_invalid_records_and_symlinks_never_register() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let base = temp.path().canonicalize()?;
    let data = base.join("archive");
    let root = base.join("allow");
    let child = root.join("leaf");
    fs::create_dir_all(&child)?;
    fs::write(child.join("file.jsonl"), FORMAT)?;
    let mut db = Archive::open(&data)?;
    let scope = Discovery::new(std::slice::from_ref(&root), &data, None)?;
    let inbox = Inbox::open(&data, None)?;
    let req = inbox.propose(&scope, &child)?;
    fs::rename(&root, base.join("old"))?;
    symlink(base.join("old"), &root)?;
    let failed = inbox.resolve(&req.id, true, &mut db)?;
    assert_eq!(failed.status, my_memory::setup::RequestStatus::Failed);
    assert!(db.sources()?.is_empty());
    let bogus = "0123456789abcdef".repeat(2);
    fs::write(inbox.path().join(format!("{bogus}.json")), "{}")?;
    let (items, errors) = inbox.list()?;
    assert!(items.is_empty() && !errors.is_empty());
    assert!(inbox.resolve(&bogus, true, &mut db).is_err());
    assert!(inbox.status("../archive.sqlite3").is_err());
    assert!(db.sources()?.is_empty());
    let symlink_db = base.join("linked-db");
    symlink(&data, &symlink_db)?;
    assert!(Inbox::open(&symlink_db, None).is_err());
    let absent = base.join("missing");
    let cli = Client::spawn_with(
        absent.as_os_str(),
        &[
            "--setup".as_ref(),
            "--allow-root".as_ref(),
            child.as_os_str(),
        ],
    )?;
    assert!(!cli.finish()?.0.success());
    assert!(!absent.exists());
    let cli = Client::spawn_with(data.as_os_str(), &["--setup".as_ref()])?;
    assert!(!cli.finish()?.0.success());
    Ok(())
}

#[test]
fn recover_both_approval_crash_windows_without_another_confirmation() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let base = temp.path().canonicalize()?;
    let data = base.join("archive");
    let root = base.join("allowed");
    fs::create_dir_all(&root)?;
    let mut db = Archive::open(&data)?;
    let scope = Discovery::new(std::slice::from_ref(&root), &data, None)?;
    let inbox = Inbox::open(&data, None)?;
    let mut ids = Vec::new();
    for name in ["approved", "registered"] {
        let child = root.join(name);
        fs::create_dir(&child)?;
        let transcript = child.join("session.jsonl");
        fs::write(&transcript, FORMAT)?;
        let req = inbox.propose(&scope, &child)?;
        // Simulate process termination immediately after persisting approval.
        let file = inbox.path().join(format!("{}.json", req.id));
        let mut record: Value = serde_json::from_slice(&fs::read(&file)?)?;
        record["state"] = json!({"state":"approved"});
        if name == "registered" {
            let registered = inbox.resolve(&req.id, true, &mut db)?;
            assert!(registered.source_id.is_some());
            fs::rename(
                inbox
                    .path()
                    .join("finished")
                    .join(file.file_name().unwrap()),
                &file,
            )?;
            // Registration succeeded before the app stopped. Later collection
            // can independently fail without undoing registration.
            fs::write(transcript, "{\"unrecognized\":true}\n")?;
        }
        fs::write(file, serde_json::to_vec(&record)?)?;
        ids.push(req.id);
    }
    drop(db);
    let runtime = Runtime::start(&data, || {})?;
    snapshot(&runtime, |s| {
        s.source_requests.is_empty() && s.sources.len() == 2
    })?;
    for id in &ids {
        let req = inbox.status(id)?;
        assert_eq!(req.status, my_memory::setup::RequestStatus::Connected);
        assert!(req.source_id.is_some());
    }
    assert!(inbox.list()?.0.is_empty());
    drop(runtime);
    assert_eq!(Archive::open_read_only(&data)?.sources()?.len(), 2);
    Ok(())
}

#[test]
fn concurrent_proposals_share_a_pending_id_and_admit_at_most_64() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let base = temp.path().canonicalize()?;
    let data = base.join("archive");
    let root = base.join("allowed");
    let first = root.join("first");
    fs::create_dir_all(&first)?;
    fs::write(first.join("session.jsonl"), FORMAT)?;
    drop(Archive::open(&data)?);
    let scope = Discovery::new(std::slice::from_ref(&root), &data, None)?;
    let inbox = Inbox::open(&data, None)?;
    let ids: Result<Vec<_>> = std::thread::scope(|threads| {
        (0..6)
            .map(|_| threads.spawn(|| inbox.propose(&scope, &first).map(|r| r.id)))
            .collect::<Vec<_>>()
            .into_iter()
            .map(|h| h.join().unwrap())
            .collect()
    });
    let ids = ids?;
    assert!(ids.iter().all(|id| id == &ids[0]));
    for n in 1..=64 {
        let dir = root.join(n.to_string());
        fs::create_dir(&dir)?;
        fs::write(dir.join("session.jsonl"), FORMAT)?;
        let proposed = inbox.propose(&scope, &dir);
        if n < 64 {
            proposed?;
        } else {
            assert!(proposed.is_err());
        }
    }
    assert_eq!(inbox.list()?.0.len(), 64);
    let mut db = Archive::open(&data)?;
    inbox.resolve(&ids[0], false, &mut db)?;
    assert!(inbox.propose(&scope, &root.join("64")).is_ok());
    Ok(())
}

#[test]
fn candidate_reprobe_and_strict_request_records_fail_closed() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let base = temp.path().canonicalize()?;
    let data = base.join("db");
    let root = base.join("source");
    fs::create_dir(&root)?;
    let file = root.join("sample.jsonl");
    fs::write(&file, FORMAT)?;
    let mut db = Archive::open(&data)?;
    let mut cli = setup(&data, &[&root])?;
    let discovered = cli.success("memory_discover_sources", json!({}))?;
    let candidate = &discovered["candidates"][0]["candidate_id"];
    fs::write(&file, "{\"private-key-marker\":true}\n")?;
    let failure = error(cli.call("memory_configure_source", json!({"candidate_id":candidate}))?)?;
    assert!(!failure.contains("private-key-marker"));
    let unknown = cli.success("memory_discover_sources", json!({}))?;
    assert!(unknown["candidates"][0].get("candidate_id").is_none());
    fs::write(&file, FORMAT)?;
    let (_, record) = propose(&mut cli, &root)?;
    let id = record["id"].as_str().unwrap();
    let inbox = Inbox::open(&data, None)?;
    let path = inbox.path().join(format!("{id}.json"));
    let original = fs::read(&path)?;
    let mut bad: Value = serde_json::from_slice(&original)?;
    bad["outside_contract"] = json!(true);
    fs::write(&path, serde_json::to_vec(&bad)?)?;
    assert!(inbox.resolve(id, true, &mut db).is_err());
    fs::write(&path, vec![b' '; 16385])?;
    assert!(inbox.status(id).is_err());
    let other = base.join("other-private-file");
    fs::rename(&path, &other)?;
    fs::write(&other, &original)?;
    symlink(&other, &path)?;
    assert!(inbox.resolve(id, true, &mut db).is_err());
    assert_eq!(fs::read(&other)?, original);
    assert!(db.sources()?.is_empty());
    cli.finish_clean()
}

#[test]
fn interrupted_setup_registration_never_collects_a_replaced_directory() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let base = temp.path().canonicalize()?;
    let data = base.join("db");
    let root = base.join("allowed");
    let replaced = root.join("created-by-setup");
    let independent = root.join("independent");
    fs::create_dir_all(&replaced)?;
    fs::create_dir_all(&independent)?;
    for path in [&replaced, &independent] {
        fs::write(path.join("session.jsonl"), FORMAT)?;
    }
    let scope = Discovery::new(std::slice::from_ref(&root), &data, None)?;
    let mut db = Archive::open(&data)?;
    let existing = db.add_source(my_memory::Provider::Claude, &independent)?;
    let inbox = Inbox::open(&data, None)?;
    let mut ids = Vec::new();
    for (path, marker) in [
        (&replaced, "replacement must stay outside archive"),
        (&independent, "independent source recovered"),
    ] {
        let req = inbox.propose(&scope, path)?;
        let active = inbox.path().join(format!("{}.json", req.id));
        let mut intent: Value = serde_json::from_slice(&fs::read(&active)?)?;
        intent["state"] = json!({"state":"approved"});
        // Recreate the exact disk boundary: committed registration with only
        // the already validated approval intent persisted in the inbox.
        let registered = inbox.resolve(&req.id, true, &mut db)?;
        assert!(registered.source_id.is_some());
        fs::rename(
            inbox
                .path()
                .join("finished")
                .join(active.file_name().unwrap()),
            &active,
        )?;
        fs::write(&active, serde_json::to_vec(&intent)?)?;
        fs::rename(path, base.join(path.file_name().unwrap()))?;
        fs::create_dir(path)?;
        fs::write(
            path.join("new.jsonl"),
            FORMAT.replace("synthetic local message", marker),
        )?;
        ids.push(req.id);
    }
    drop(db);
    let runtime = Runtime::start(&data, || {})?;
    snapshot(&runtime, |s| {
        s.sources.len() == 2
            && s.watch_errors.contains_key(&replaced)
            && !s.watching.contains(&replaced)
            && s.sources
                .iter()
                .any(|s| s.id == existing && s.session_count == 1)
    })?;
    let reader = Archive::open_read_only(&data)?;
    for id in &ids {
        assert_eq!(
            inbox.status(id)?.status,
            my_memory::setup::RequestStatus::Failed
        );
    }
    assert!(
        reader
            .search(
                "replacement must stay outside archive",
                &SessionFilter::default(),
                3
            )?
            .is_empty()
    );
    assert_eq!(
        reader
            .search("independent source recovered", &SessionFilter::default(), 3)?
            .len(),
        1
    );
    Ok(())
}

#[test]
fn unknown_state_fields_never_trigger_approval_recovery() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let base = temp.path().canonicalize()?;
    let data = base.join("db");
    let root = base.join("allowed");
    fs::create_dir_all(&root)?;
    drop(Archive::open(&data)?);
    let scope = Discovery::new(std::slice::from_ref(&root), &data, None)?;
    let inbox = Inbox::open(&data, None)?;
    let mut records = Vec::new();
    for state in ["pending", "approved", "rejected"] {
        let child = root.join(state);
        fs::create_dir(&child)?;
        fs::write(child.join("session.jsonl"), FORMAT)?;
        let req = inbox.propose(&scope, &child)?;
        let file = inbox.path().join(format!("{}.json", req.id));
        let mut record: Value = serde_json::from_slice(&fs::read(&file)?)?;
        record["state"] = json!({"state":state,"unexpected":true});
        records.push((file, req.id, record));
    }
    for (file, _, record) in &records {
        fs::write(file, serde_json::to_vec(record)?)?;
    }
    let runtime = Runtime::start(&data, || {})?;
    snapshot(&runtime, |_| true)?;
    let (requests, errors) = inbox.list()?;
    assert_eq!(errors.len(), 3);
    assert!(requests.is_empty());
    for (_, id, _) in &records {
        assert!(inbox.status(id).is_err());
    }
    assert!(Archive::open_read_only(&data)?.sources()?.is_empty());
    Ok(())
}

#[test]
fn later_confirmation_rebinds_only_its_owned_source_and_preserves_pause() -> Result<()> {
    check_reapproval(false)
}

#[test]
fn manual_confirmation_rebinds_the_owned_source_and_preserves_pause() -> Result<()> {
    check_reapproval(true)
}

fn manual_result(runtime: &Runtime) -> Result<Result<(), String>> {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match runtime
            .events
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))?
        {
            Event::RegistrationFinished(result) => return Ok(result),
            Event::Error(error) => bail!("unexpected writer error: {error}"),
            _ => (),
        }
    }
}

fn check_reapproval(manual: bool) -> Result<()> {
    let temp = tempfile::tempdir()?;
    let base = temp.path().canonicalize()?;
    let data = base.join("db");
    let root = base.join("allowed");
    let path = root.join("sessions");
    let original = base.join("original");
    let replacement = base.join("replacement");
    fs::create_dir_all(&path)?;
    fs::write(path.join("a.jsonl"), FORMAT)?;
    let scope = Discovery::new(std::slice::from_ref(&root), &data, None)?;
    let mut db = Archive::open(&data)?;
    let inbox = Inbox::open(&data, None)?;
    let old = inbox.propose(&scope, &path)?;
    let file = format!("{}.json", old.id);
    let active = inbox.path().join(&file);
    let finished = inbox.path().join("finished").join(&file);
    let mut stale: Value = serde_json::from_slice(&fs::read(&active)?)?;
    stale["state"] = json!({"state":"approved"});
    let id = inbox.resolve(&old.id, true, &mut db)?.source_id.unwrap();
    db.set_source_enabled(id, false)?;
    let inspect = || -> Result<_> {
        my_memory::sources::inspect_folder(&path, &data, None)?
            .candidate
            .context("verified candidate expected")
    };
    let inspected = inspect()?;
    fs::rename(&path, &original)?;
    fs::create_dir(&path)?;
    fs::write(
        path.join("b.jsonl"),
        FORMAT.replace("synthetic local message", "freshly approved directory"),
    )?;
    let new = if manual {
        drop(db);
        let app = Runtime::start(&data, || {})?;
        snapshot(&app, |_| true)?;
        let observer = rusqlite::Connection::open_with_flags(
            data.join("archive.sqlite3"),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )?;
        let receipt = || {
            observer.query_row(
                "SELECT request_id,candidate FROM setup_source WHERE source_id=?",
                [id],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
            )
        };
        let approved = receipt()?;
        assert_eq!(approved.0, old.id);
        app.command(Command::Register(inspected))?;
        assert!(
            manual_result(&app)?
                .unwrap_err()
                .contains("root was replaced")
        );
        assert_eq!(receipt()?, approved);
        assert!(
            Archive::open_read_only(&data)?
                .search("freshly approved directory", &SessionFilter::default(), 1)?
                .is_empty()
        );
        app.command(Command::Register(inspect()?))?;
        manual_result(&app)?.map_err(anyhow::Error::msg)?;
        snapshot(&app, |s| {
            s.sources.len() == 1 && s.sources[0].id == id && !s.sources[0].enabled
        })?;
        drop(app);
        None
    } else {
        let req = inbox.propose(&scope, &path)?;
        assert_eq!(inbox.resolve(&req.id, true, &mut db)?.source_id, Some(id));
        assert!(!db.sources()?[0].enabled);
        drop(db);
        Some(req.id)
    };

    // An old approved intent cannot replace the newer receipt, even when the old
    // physical directory has returned and independently passes content validation.
    fs::rename(&path, &replacement)?;
    fs::rename(&original, &path)?;
    fs::rename(finished, &active)?;
    fs::write(&active, serde_json::to_vec(&stale)?)?;
    let app = Runtime::start(&data, || {})?;
    snapshot(&app, |s| s.sources.len() == 1 && !s.sources[0].enabled)?;
    assert_eq!(
        inbox.status(&old.id)?.status,
        my_memory::setup::RequestStatus::Failed
    );
    if let Some(new) = new {
        assert_eq!(
            inbox.status(&new)?.status,
            my_memory::setup::RequestStatus::Connected
        );
    }
    drop(app);
    fs::rename(&path, &original)?;
    fs::rename(&replacement, &path)?;
    let app = Runtime::start(&data, || {})?;
    snapshot(&app, |s| !s.sources[0].enabled)?;
    app.command(Command::SetEnabled(id, true))?;
    snapshot(&app, |s| {
        s.watching.contains(&path) && s.sources[0].session_count == 1
    })?;
    assert_eq!(
        Archive::open_read_only(&data)?
            .search("freshly approved directory", &SessionFilter::default(), 1)?
            .len(),
        1
    );
    Ok(())
}

#[test]
fn independently_registered_source_recovers_after_growth_beyond_discovery_budget() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let base = temp.path().canonicalize()?;
    let data = base.join("db");
    let path = base.join("independent");
    fs::create_dir(&path)?;
    fs::write(path.join("first.jsonl"), FORMAT)?;
    let scope = Discovery::new(std::slice::from_ref(&path), &data, None)?;
    let mut db = Archive::open(&data)?;
    let id = db.add_source(my_memory::Provider::Claude, &path)?;
    db.set_source_enabled(id, false)?;
    let inbox = Inbox::open(&data, None)?;
    let req = inbox.propose(&scope, &path)?;
    let name = format!("{}.json", req.id);
    let active = inbox.path().join(&name);
    let mut record: Value = serde_json::from_slice(&fs::read(&active)?)?;
    record["state"] = json!({"state":"approved"});
    assert_eq!(inbox.resolve(&req.id, true, &mut db)?.source_id, Some(id));
    fs::rename(inbox.path().join("finished").join(name), &active)?;
    fs::write(active, serde_json::to_vec(&record)?)?;
    for i in 0..256 {
        fs::write(path.join(format!("{i}.jsonl")), FORMAT)?;
    }
    assert_eq!(
        scope.discover(&[])?.remove(0).status,
        my_memory::sources::ProbeStatus::LimitReached
    );
    drop(db);
    let app = Runtime::start(&data, || {})?;
    snapshot(&app, |s| {
        s.sources.len() == 1 && s.sources[0].id == id && !s.sources[0].enabled
    })?;
    let status = inbox.status(&req.id)?;
    assert_eq!(status.status, my_memory::setup::RequestStatus::Connected);
    assert_eq!(status.source_id, Some(id));
    Ok(())
}

#[test]
fn setup_mcp_discovers_nested_stores_within_startup_roots() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let base = temp.path().canonicalize()?;
    let data = base.join("archive");
    let root = base.join("approved");
    let found = root.join("profiles/one/sessions");
    let outside = base.join("outside/sessions");
    let dependency = root.join("node_modules/hidden/sessions");
    let database = found.join("backup/history.sqlite");
    let export = root.join("other/sessions/backup/conversations.json");
    fs::create_dir_all(database.parent().unwrap())?;
    fs::create_dir_all(export.parent().unwrap())?;
    fs::create_dir_all(&dependency)?;
    fs::create_dir_all(&outside)?;
    fs::write(found.join("rollout.jsonl"), FORMAT)?;
    fs::write(outside.join("rollout.jsonl"), FORMAT)?;
    fs::write(dependency.join("rollout.jsonl"), FORMAT)?;
    fs::write(&database, "synthetic private database")?;
    fs::write(&export, "synthetic private JSON")?;
    symlink(&outside, root.join("linked"))?;
    drop(Archive::open(&data)?);

    let mut cli = setup(&data, &[&root])?;
    let report = cli.success("memory_discover_sources", json!({}))?;
    assert_eq!(report["roots"][0]["path"], root.to_str().unwrap());
    assert_eq!(report["work"]["validation_files"], 1);
    assert_eq!(report["incomplete"], false);
    assert!(!report.to_string().contains("synthetic"));
    let candidates = report["candidates"].as_array().unwrap();
    for (path, format) in [(&database, "database"), (&export, "json")] {
        let item = candidates
            .iter()
            .find(|item| item["path"] == path.to_str().unwrap())
            .unwrap();
        assert_eq!(item["unsupported_format"], format);
        assert!(item.get("candidate_id").is_none());
    }
    assert_eq!(candidates.len(), 4);
    let verified = candidates
        .iter()
        .find(|item| item["status"] == "verified")
        .unwrap();
    assert_eq!(verified["path"], found.to_str().unwrap());
    assert_eq!(verified["already_connected"], false);
    let req = cli.success(
        "memory_configure_source",
        json!({"candidate_id":verified["candidate_id"]}),
    )?;
    assert_eq!(req["status"], "pending_confirmation");
    assert!(Archive::open_read_only(&data)?.sources()?.is_empty());
    assert!(!error(cli.call("memory_discover_sources", json!({"paths":[&outside]}))?)?.is_empty());
    let dependency_error =
        error(cli.call("memory_discover_sources", json!({"paths":[dependency]}))?)?;
    assert!(dependency_error.contains("directory excluded from discovery"));
    let linked = cli.success(
        "memory_discover_sources",
        json!({"paths":[root.join("linked")]}),
    )?;
    assert_eq!(linked["incomplete"], true);
    assert_eq!(linked["candidates"].as_array().unwrap().len(), 0);
    let mut archive = Archive::open(&data)?;
    Inbox::open(&data, None)?.resolve(req["id"].as_str().unwrap(), true, &mut archive)?;
    let connected = cli.success("memory_discover_sources", json!({"paths":[&found]}))?;
    assert_eq!(connected["candidates"][0]["already_connected"], true);
    assert_eq!(
        connected["candidates"][0]["candidate_id"],
        verified["candidate_id"]
    );
    for i in 0..256 {
        fs::write(found.join(format!("rollout-{i:03}.jsonl")), FORMAT)?;
    }
    let limited = cli.success("memory_discover_sources", json!({"paths":[&found]}))?;
    let folder = &limited["candidates"][0];
    assert_eq!(folder["status"], "limit_reached");
    assert_eq!(folder["already_connected"], true);
    assert!(folder.get("candidate_id").is_none());
    cli.finish_clean()
}
