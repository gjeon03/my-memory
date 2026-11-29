use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use my_memory::pinloom::{ImportPreview, ImportRecord, ImportReport};
use my_memory::runtime::{Answer, Command, Event, Query, Runtime, Snapshot};
use my_memory::{Archive, Provider, SessionFilter, lock_writer};

#[path = "support/pinloom_fixture.rs"]
mod pinloom_fixture;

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
    let root = temp.path().join("explicit");
    fs::create_dir(&root)?;
    append(&root, "opted in")?;
    let runtime = Runtime::start(&data, || {})?;
    snapshot(&runtime, |s| s.sources.is_empty())?;
    ensure!(query_count(&runtime, "opted in", 1)? == 0);
    runtime.command(Command::Register(Provider::Claude, root.join("absent")))?;
    let end = Instant::now() + WAIT;
    loop {
        if let Event::Error(e) = runtime
            .events
            .recv_timeout(end.saturating_duration_since(Instant::now()))?
        {
            ensure!(e.contains("existing directory"));
            break;
        }
    }
    runtime.command(Command::Register(Provider::Claude, root))?;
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

fn wait_event<T>(runtime: &Runtime, select: impl Fn(Event) -> Option<T>) -> Result<T> {
    let end = Instant::now() + WAIT;
    loop {
        let event = runtime
            .events
            .recv_timeout(end.saturating_duration_since(Instant::now()))?;
        if let Event::Error(error) = event {
            bail!("worker error: {error}");
        }
        if let Some(result) = select(event) {
            return Ok(result);
        }
    }
}

fn inspect(runtime: &Runtime, token: u64, path: &Path) -> Result<Result<ImportPreview, String>> {
    runtime.command(Command::InspectPinloom {
        token,
        path: path.to_path_buf(),
    })?;
    wait_event(runtime, |event| match event {
        Event::PinloomInspected {
            token: received,
            result,
        } if received == token => Some(result),
        _ => None,
    })
}

fn send_apply(runtime: &Runtime, token: u64, cancelled: Arc<AtomicBool>) -> Result<()> {
    runtime.command(Command::ApplyPinloom { token, cancelled })
}

fn import_finished(
    runtime: &Runtime,
    token: u64,
) -> Result<(ImportReport, Option<Vec<ImportRecord>>)> {
    wait_event(runtime, |event| match event {
        Event::PinloomFinished {
            token: received,
            report,
            imports,
        } if received == token => Some((report, imports)),
        _ => None,
    })
}

#[test]
fn pinloom_cancel_invalidates_preview_and_only_the_confirmed_snapshot_is_applied() -> Result<()> {
    use pinloom_fixture::write_export;

    let temp = tempfile::tempdir()?;
    let data = temp.path().join("archive");
    let first = temp.path().join("first.json");
    let second = temp.path().join("second.json");
    write_export(&first, "first", 1, "unconfirmed marker")?;
    write_export(&second, "second", 1, "fixed snapshot marker")?;
    let runtime = Runtime::start(&data, || {})?;
    snapshot(&runtime, |s| s.pinloom_imports.is_empty())?;

    let cancelled = Arc::new(AtomicBool::new(false));
    assert!(inspect(&runtime, 1, &first)?.is_ok());
    runtime.command(Command::CancelPinloom { token: 1 })?;
    wait_event(&runtime, |event| {
        matches!(event, Event::PinloomCancelled { token: 1 }).then_some(())
    })?;
    send_apply(&runtime, 1, cancelled.clone())?;
    let (report, imports) = import_finished(&runtime, 1)?;
    assert!(report.error.is_some() && imports.is_none());
    assert_eq!(query_count(&runtime, "unconfirmed marker", 1)?, 0);

    assert!(inspect(&runtime, 2, &first)?.is_ok());
    assert!(inspect(&runtime, 3, &temp.path().join("missing.json"))?.is_err());
    send_apply(&runtime, 2, cancelled.clone())?;
    assert!(import_finished(&runtime, 2)?.0.error.is_some());

    assert!(inspect(&runtime, 4, &first)?.is_ok());
    let preview = inspect(&runtime, 5, &second)?.map_err(anyhow::Error::msg)?;
    assert_eq!(preview.import_sessions, 1);
    send_apply(&runtime, 4, cancelled.clone())?;
    assert!(import_finished(&runtime, 4)?.0.error.is_some());
    write_export(&second, "second", 1, "changed after preview")?;
    send_apply(&runtime, 5, cancelled.clone())?;
    let (report, imports) = import_finished(&runtime, 5)?;
    assert!(report.error.is_none());
    assert_eq!((report.sessions_completed, report.messages_added), (1, 1));
    let imports = imports.context("committed import record")?;
    assert_eq!(imports.len(), 1);
    assert_eq!(imports[0].sha256, preview.sha256);
    assert_eq!(query_count(&runtime, "fixed snapshot marker", 2)?, 1);
    assert_eq!(query_count(&runtime, "changed after preview", 3)?, 0);
    assert_eq!(query_count(&runtime, "unconfirmed marker", 4)?, 0);

    send_apply(&runtime, 5, cancelled)?;
    assert!(import_finished(&runtime, 5)?.0.error.is_some());
    runtime.command(Command::Rescan)?;
    let refreshed = snapshot(&runtime, |s| s.pinloom_imports == imports)?;
    assert!(refreshed.sources.is_empty() && refreshed.watching.is_empty());
    Ok(())
}

#[test]
fn pinloom_apply_cancels_between_sessions_and_resumes_without_duplicates() -> Result<()> {
    use pinloom_fixture::write_export;

    let temp = tempfile::tempdir()?;
    let data = temp.path().join("archive");
    let path = temp.path().join("backup.json");
    write_export(&path, "cancel", 3, "worker cancellation fixture")?;
    let cancelled = Arc::new(AtomicBool::new(false));
    let armed = Arc::new(AtomicBool::new(false));
    let runtime = Runtime::start(&data, {
        let cancelled = cancelled.clone();
        let armed = armed.clone();
        move || {
            // The first progress event is emitted synchronously after the first session commits.
            if armed.swap(false, Ordering::AcqRel) {
                cancelled.store(true, Ordering::Release);
            }
        }
    })?;
    snapshot(&runtime, |s| s.pinloom_imports.is_empty())?;
    assert!(inspect(&runtime, 1, &path)?.is_ok());
    armed.store(true, Ordering::Release);
    send_apply(&runtime, 1, cancelled)?;
    let progress = wait_event(&runtime, |event| match event {
        Event::PinloomProgress { token: 1, report } => Some(report),
        _ => None,
    })?;
    assert_eq!(progress.sessions_completed, 1);
    let (partial, imports) = import_finished(&runtime, 1)?;
    assert!(partial.interrupted && partial.error.is_none());
    assert_eq!((partial.sessions_completed, partial.messages_added), (1, 1));
    assert_eq!(imports.context("partial import record")?[0].sessions, 1);
    assert_eq!(query_count(&runtime, "worker cancellation fixture", 1)?, 1);

    assert!(inspect(&runtime, 2, &path)?.is_ok());
    send_apply(&runtime, 2, Arc::new(AtomicBool::new(false)))?;
    let (resumed, imports) = import_finished(&runtime, 2)?;
    assert!(!resumed.interrupted && resumed.error.is_none());
    assert_eq!((resumed.sessions_completed, resumed.messages_added), (3, 2));
    let imports = imports.context("completed import record")?;
    assert_eq!(imports.len(), 1);
    assert_eq!((imports[0].sessions, imports[0].messages), (3, 3));
    assert_eq!(query_count(&runtime, "worker cancellation fixture", 2)?, 3);
    Ok(())
}
