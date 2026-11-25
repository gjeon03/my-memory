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

#[test]
fn catalog_refresh_preserves_browsing_and_narrow_search_shows_both_results() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let data = temp.path().join("archive");
    let root = temp.path().join("source");
    fs::create_dir(&root)?;
    let add = |n: usize| -> Result<()> {
        let body = if n < 2 {
            format!("Visible result {n} {}", "This synthetic conversation wraps onto a second line in the narrow search results. ".repeat(2))
        } else {
            format!("Other session {n}")
        };
        let record = serde_json::json!({"sessionId":format!("synthetic-{n}"),"type":"user","message":{"role":"user","content":body}});
        fs::write(root.join(format!("{n}.jsonl")), format!("{record}\n"))?;
        Ok(())
    };
    for n in 0..26 {
        add(n)?;
    }
    let mut db = Archive::open(&data)?;
    db.add_source(Provider::Claude, &root)?;
    drop(db);
    let ctx = Context::default();
    let mut app = MemoryApp::new(&ctx, &data)?;
    wait_for(&mut app, |a| {
        a.catalog.len() == 26 && !a.messages.is_empty()
    })?;
    let selected = app.session.clone();
    app.list_page = 1;
    add(26)?;
    app.command(Command::Rescan);
    wait_for(&mut app, |a| a.catalog.len() == 27)?;
    ensure!(app.session == selected && app.list_page == 1);

    app.text = "Visible result".into();
    app.refresh_search();
    wait_for(&mut app, |a| !a.search_busy && a.hits.len() == 2)?;
    let render = || egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(920., 640.),
        )),
        ..Default::default()
    };
    let mut output = ctx.run_ui(render(), |ui| {
        Panel::top("bar").exact_size(48.).show(ui, |_| {});
        CentralPanel::default()
            .frame(frame(CANVAS, 20, 18))
            .show(ui, |ui| app.search_view(ui));
    });
    output.textures_delta.clear();
    for hit in &app.hits {
        let visible = output.shapes.iter().any(|shape| {
            if let egui::Shape::Text(text) = &shape.shape {
                return text.galley.text() == hit.excerpt
                    && shape.clip_rect.contains_rect(text.visual_bounding_rect());
            }
            false
        });
        ensure!(visible, "search result clipped at 920×640: {}", hit.excerpt);
    }
    Ok(())
}
