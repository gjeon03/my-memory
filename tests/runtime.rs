use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use my_memory::runtime::{Answer, Command, Event, Query, Runtime, Snapshot};
use my_memory::{Archive, Provider, SessionFilter, lock_writer};

const WAIT: Duration = Duration::from_secs(10);

fn append(root: &Path, text: &str) -> Result<()> {
    let mut out = OpenOptions::new()
        .create(true)
        .append(true)
        .open(root.join("example.jsonl"))?;
    let record = serde_json::json!({"sessionId":"runtime-synthetic","type":"user","message":{"role":"user","content":text}});
    writeln!(out, "{record}")?;
    Ok(())
}

fn snapshot(runtime: &Runtime, predicate: impl Fn(&Snapshot) -> bool) -> Result<Snapshot> {
    let end = Instant::now() + WAIT;
    while Instant::now() < end {
        match runtime
            .events
            .recv_timeout(end.saturating_duration_since(Instant::now()))?
        {
            Event::Collected(s) if predicate(&s) => return Ok(s),
            Event::Error(e) => bail!("worker error: {e}"),
            _ => {}
        }
    }
    bail!("collector did not reach the expected state")
}

fn query_count(runtime: &Runtime, text: &str, generation: u64) -> Result<usize> {
    runtime.query(
        generation,
        Query::Search {
            text: text.into(),
            filter: SessionFilter::default(),
            limit: 8,
        },
    )?;
    let end = Instant::now() + WAIT;
    loop {
        match runtime
            .events
            .recv_timeout(end.saturating_duration_since(Instant::now()))?
        {
            Event::Answer {
                generation: g,
                result,
                ..
            } if g == generation => match result.map_err(anyhow::Error::msg)? {
                Answer::Search(hits) => return Ok(hits.len()),
                _ => bail!("wrong result type"),
            },
            Event::Error(e) => bail!("{e}"),
            _ => {}
        }
    }
}

#[test]
fn startup_watcher_pause_resume_and_shutdown() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let data = temp.path().join("archive");
    let root = temp.path().join("input");
    fs::create_dir(&root)?;
    append(&root, "startup")?;
    let mut db = Archive::open(&data)?;
    let id = db.add_source(Provider::Claude, &root)?;
    drop(db);
    let runtime = Runtime::start(&data, || {})?;
    ensure!(Runtime::start(&data, || {}).is_err());
    ensure!(lock_writer(&data).is_err());
    snapshot(&runtime, |s| {
        s.reports.get(&id).is_some_and(|r| r.messages_added == 1) && s.watching.len() == 1
    })?;
    ensure!(query_count(&runtime, "startup", 1)? == 1);
    append(&root, "observed append")?;
    snapshot(&runtime, |s| {
        s.reports.get(&id).is_some_and(|r| r.messages_added == 1)
    })?;
    ensure!(query_count(&runtime, "observed", 2)? == 1);
    runtime.command(Command::SetEnabled(id, false))?;
    snapshot(&runtime, |s| !s.sources[0].enabled && s.watching.is_empty())?;
    append(&root, "paused")?;
    runtime.command(Command::Rescan)?;
    snapshot(&runtime, |s| !s.sources[0].enabled && s.watching.is_empty())?;
    ensure!(query_count(&runtime, "paused", 3)? == 0);
    ensure!(query_count(&runtime, "startup", 4)? == 1);
    runtime.command(Command::SetEnabled(id, true))?;
    snapshot(&runtime, |s| s.sources[0].enabled && !s.watching.is_empty())?;
    ensure!(query_count(&runtime, "paused", 5)? == 1);
    drop(runtime);
    let _new_owner = lock_writer(&data).context("worker did not release the lock on shutdown")?;
    Ok(())
}

#[test]
fn missing_root_recovers_on_manual_reconcile_and_keeps_archive() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let data = temp.path().join("archive");
    let root = temp.path().join("input");
    fs::create_dir(&root)?;
    append(&root, "already archived")?;
    let mut db = Archive::open(&data)?;
    let id = db.add_source(Provider::Claude, &root)?;
    db.collect(id, false)?;
    drop(db);
    fs::rename(&root, temp.path().join("moved"))?;
    let runtime = Runtime::start(&data, || {})?;
    snapshot(&runtime, |s| {
        s.sources[0].error.is_some() && s.watching.is_empty()
    })?;
    ensure!(query_count(&runtime, "already archived", 8)? == 1);
    fs::create_dir(&root)?;
    append(&root, "new root")?;
    runtime.command(Command::Rescan)?;
    snapshot(&runtime, |s| {
        s.sources[0].error.is_none() && s.watching.len() == 1
    })?;
    ensure!(query_count(&runtime, "new root", 9)? == 1);
    Ok(())
}

#[test]
fn registration_requires_a_real_source_and_empty_archive_stays_empty() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let data = temp.path().join("archive");
    let root = temp.path().canonicalize()?.join("explicit");
    fs::create_dir(&root)?;
    append(&root, "opted in")?;
    let runtime = Runtime::start(&data, || {})?;
    snapshot(&runtime, |s| s.sources.is_empty())?;
    ensure!(query_count(&runtime, "opted in", 1)? == 0);
    let absent = root.join("absent");
    let inspect = |path: &Path| my_memory::sources::inspect_folder(path, &data, None);
    assert!(inspect(&absent)?.candidate.is_none());
    fs::create_dir(&absent)?;
    append(&absent, "unavailable fixture")?;
    let unavailable = inspect(&absent)?.candidate.unwrap();
    fs::rename(&absent, temp.path().join("unavailable"))?;
    let register = |candidate| -> Result<Result<(), String>> {
        runtime.command(Command::Register(candidate))?;
        let deadline = Instant::now() + WAIT;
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
    };
    let error = register(unavailable)?.unwrap_err();
    ensure!(error.contains("형식 확인을 다시 눌러 주세요") && error.contains("No such file"));

    let inspected = inspect(&root)?.candidate.unwrap();
    let session = root.join("example.jsonl");
    let original = fs::read(&session)?;
    fs::write(
        &session,
        "{\"type\":\"session_meta\",\"payload\":{\"id\":\"synthetic\"}}\n",
    )?;
    ensure!(
        register(inspected)?
            .unwrap_err()
            .contains("source format changed")
    );

    let excluded = data.canonicalize()?.join("inside-archive");
    fs::create_dir(&excluded)?;
    append(&excluded, "excluded fixture")?;
    let different_archive = temp.path().join("other-archive");
    let outside_scope = my_memory::sources::inspect_folder(&excluded, &different_archive, None)?;
    ensure!(
        register(outside_scope.candidate.unwrap())?
            .unwrap_err()
            .contains("outside the archive")
    );
    ensure!(Archive::open_read_only(&data)?.sources()?.is_empty());
    fs::write(&session, original)?;
    register(inspect(&root)?.candidate.unwrap())?.map_err(anyhow::Error::msg)?;
    snapshot(&runtime, |s| {
        s.sources.len() == 1 && s.sources[0].session_count == 1
    })?;
    ensure!(query_count(&runtime, "opted in", 2)? == 1);
    Ok(())
}

#[test]
fn changed_ancestor_invalidates_watch_even_if_leaf_identity_is_preserved() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let data = temp.path().join("archive");
    let parent = temp.path().join("parent");
    let root = parent.join("source");
    fs::create_dir_all(&root)?;
    append(&root, "archived while connected")?;
    let mut db = Archive::open(&data)?;
    db.add_source(Provider::Claude, &root)?;
    drop(db);
    let runtime = Runtime::start(&data, || {})?;
    snapshot(&runtime, |s| {
        s.watching.len() == 1 && s.sources[0].session_count == 1
    })?;
    let moved = temp.path().join("renamed");
    fs::rename(&parent, &moved)?;
    std::os::unix::fs::symlink(&moved, &parent)?;
    runtime.command(Command::Rescan)?;
    snapshot(&runtime, |s| {
        s.watching.is_empty() && !s.watch_errors.is_empty() && s.sources[0].error.is_some()
    })?;
    ensure!(query_count(&runtime, "archived while connected", 1)? == 1);
    Ok(())
}

#[test]
fn pause_and_shutdown_yield_a_partially_imported_source() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let data = temp.path().join("db");
    let root = temp.path().join("input");
    fs::create_dir(&root)?;
    const FILES: u32 = 100;
    let body = "synthetic local record ".repeat(900);
    for i in 0..FILES {
        let message = serde_json::json!({"sessionId":format!("stop-{i}"),"type":"user","message":{"role":"user","content":body}});
        fs::write(root.join(format!("{i}.jsonl")), format!("{message}\n"))?;
    }
    let mut db = Archive::open(&data)?;
    let id = db.add_source(Provider::Claude, &root)?;
    drop(db);
    let observer = rusqlite::Connection::open_with_flags(
        data.join("archive.sqlite3"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )?;
    let count = || {
        observer.query_row("SELECT count(*) FROM session", [], |row| {
            row.get::<_, u32>(0)
        })
    };
    let wait_for_commit = |previous| -> Result<()> {
        let until = Instant::now() + WAIT;
        while count()? <= previous {
            ensure!(
                Instant::now() < until,
                "timed out waiting for file transaction"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        Ok(())
    };
    let runtime = Runtime::start(&data, || {})?;
    wait_for_commit(0)?;
    runtime.command(Command::SetEnabled(id, false))?;
    let paused = snapshot(&runtime, |s| !s.sources[0].enabled)?;
    let kept = count()?;
    ensure!(kept < FILES && paused.reports[&id].interrupted);
    ensure!(paused.sources[0].last_success.is_none());
    runtime.command(Command::SetEnabled(id, true))?;
    wait_for_commit(kept)?;
    drop(runtime);
    ensure!(count()? < FILES);
    let _owner = lock_writer(&data)?;
    Ok(())
}
