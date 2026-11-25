use super::*;
use std::fs::{self, File};
use std::io::Write;
use std::time::{Duration, Instant};

use anyhow::{Result, ensure};
use my_memory::Archive;

fn wait_for(app: &mut MemoryApp, ready: impl Fn(&MemoryApp) -> bool) -> Result<()> {
    let end = Instant::now() + Duration::from_secs(5);
    loop {
        app.listen();
        ensure!(app.error.is_none(), "app error: {:?}", app.error);
        if ready(app) {
            return Ok(());
        }
        ensure!(Instant::now() < end, "app did not reach the expected state");
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn successive_queries_and_hit_on_second_transcript_page() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let data = temp.path().join("archive");
    let root = temp.path().join("synthetic");
    fs::create_dir(&root)?;
    let mut file = File::create(root.join("dialog.jsonl"))?;
    let body = format!(
        "{}결정은 SQLite로{}",
        "이전 ".repeat(20),
        " 이후".repeat(100)
    );
    for n in 0..30 {
        let text = if n == 27 {
            body.as_str()
        } else {
            "다른 발언"
        };
        let record = serde_json::json!({"sessionId":"page-test","type":"user","cwd":"/example","message":{"role":"user","content":text}});
        writeln!(file, "{record}")?;
    }
    drop(file);
    let mut db = Archive::open(&data)?;
    db.add_source(Provider::Claude, &root)?;
    drop(db);
    let mut app = MemoryApp::new(&Context::default(), &data)?;
    wait_for(&mut app, |a| a.messages.len() == PAGE)?;
    app.text = "다른 발언".into();
    app.refresh_search();
    app.text = "sqlite".into();
    app.refresh_search();
    wait_for(&mut app, |a| !a.search_busy)?;
    ensure!(app.hits.len() == 1);
    let hit = &app.hits[0];
    ensure!(hit.sequence == 27 && &hit.excerpt[hit.highlight.clone()] == "SQLite");
    ensure!(hit.excerpt.starts_with('…') && hit.excerpt.ends_with('…'));
    app.open_hit(0);
    wait_for(&mut app, |a| a.messages.len() == 5)?;
    ensure!(app.offset == 25 && app.target == Some(27) && app.messages[2].body == body);
    ensure!(app.from_search && app.text == "sqlite" && app.hit_index == 0);
    app.text = records::reference(app.session.as_ref().unwrap(), Some(27));
    ensure!(app.open_reference() && app.target == Some(27));
    app.filter.provider = Some(Provider::Codex);
    app.filters_changed();
    wait_for(&mut app, |a| !a.search_busy)?;
    ensure!(app.filtered().count() == 0 && app.session.is_none() && app.messages.is_empty());
    Ok(())
}
