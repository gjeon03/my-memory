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
        fs::write(file, serde_json::to_vec(&record)?)?;
        if name == "registered" {
            db.add_source(my_memory::Provider::Claude, &child)?;
            // Registration succeeded before the app stopped. Later collection
            // can independently fail without undoing registration.
            fs::write(transcript, "{\"unrecognized\":true}\n")?;
        }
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
