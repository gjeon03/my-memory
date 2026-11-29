use super::*;
use std::fs::{self, File};
use std::io::Write;
use std::time::{Duration, Instant};

use anyhow::{Result, ensure};
use my_memory::Archive;

pub(super) fn wait_for(app: &mut MemoryApp, ready: impl Fn(&MemoryApp) -> bool) -> Result<()> {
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

pub(super) fn rendered_labels(ctx: &Context, app: &mut MemoryApp) -> Vec<String> {
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(920., 640.),
        )),
        ..Default::default()
    };
    let mut output = ctx.run_ui(input, |ui| {
        if app.view == View::Search {
            CentralPanel::default().show(ui, |ui| app.search_view(ui));
        } else {
            app.records(ui, 920.);
        }
    });
    output.textures_delta.clear();
    output
        .shapes
        .iter()
        .filter_map(|shape| {
            if let egui::Shape::Text(text) = &shape.shape {
                Some(text.galley.text().to_string())
            } else {
                None
            }
        })
        .collect()
}

#[test]
fn authoritative_hit_catalog_failures_retries_and_narrow_conflicts() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let data = temp.path().join("archive");
    let root = temp.path().join("input");
    fs::create_dir(&root)?;
    for (file, answer) in [("first", "first branch"), ("second", "retained marker")] {
        let line = |role: &str, text: &str| serde_json::json!({"type":role,"sessionId":"shared-id","message":{"role":role,"content":text}});
        fs::write(
            root.join(format!("{file}.jsonl")),
            format!(
                "{}\n{}\n",
                line("user", "common title"),
                line("assistant", answer)
            ),
        )?;
    }
    let mut archive = Archive::open(&data)?;
    let id = archive.add_source(Provider::Claude, &root)?;
    archive.collect(id, true)?;
    archive.set_source_enabled(id, false)?;
    drop(archive);
    let db = rusqlite::Connection::open(data.join("archive.sqlite3"))?;
    db.execute_batch("ALTER TABLE session RENAME COLUMN title TO unavailable_title")?;
    let ctx = Context::default();
    let mut app = MemoryApp::new(&ctx, &data)?;
    wait_for(&mut app, |a| {
        a.query_errors.contains_key(&QueryKind::Catalog) && a.snapshot.is_some()
    })?;
    app.error = None;
    let labels = rendered_labels(&ctx, &mut app);
    ensure!(labels.iter().any(|l| l == "세션 목록을 읽지 못했습니다."));
    ensure!(!labels.iter().any(|l| l == "보관된 대화가 없습니다"));
    db.execute_batch("ALTER TABLE session RENAME COLUMN unavailable_title TO title")?;
    app.retry_query(QueryKind::Catalog);
    wait_for(&mut app, |a| a.catalog.len() == 2 && !a.messages.is_empty())?;
    ensure!(!app.query_errors.contains_key(&QueryKind::Catalog));
    ensure!(
        rendered_labels(&ctx, &mut app)
            .iter()
            .any(|l| l.contains("원본 ID 충돌"))
    );

    app.view = View::Search;
    app.text = "marker".into();
    app.refresh_search();
    wait_for(&mut app, |a| !a.search_busy && a.hits.len() == 1)?;
    let target = app.hits[0].session.id.clone();
    for empty in [false, true] {
        app.catalog.retain(|s| !empty && s.id != target);
        app.open_hit(0);
        ensure!(app.session.as_ref() == Some(&target) && app.target == Some(1));
        wait_for(&mut app, |a| a.catalog.len() == 2 && a.messages.len() == 2)?;
        ensure!(app.session.as_ref() == Some(&target) && app.messages[1].body == "retained marker");
    }

    app.view = View::Search;
    db.execute_batch("ALTER TABLE message_fts RENAME TO unavailable_fts")?;
    app.refresh_search();
    wait_for(&mut app, |a| {
        a.query_errors.contains_key(&QueryKind::Search)
    })?;
    app.error = None;
    let labels = rendered_labels(&ctx, &mut app);
    ensure!(labels.iter().any(|l| l == "원문 검색에 실패했습니다."));
    ensure!(
        !labels
            .iter()
            .any(|l| l == "retained marker" || l == "일치하는 발언이 없습니다.")
    );
    db.execute_batch("ALTER TABLE unavailable_fts RENAME TO message_fts")?;
    app.retry_query(QueryKind::Search);
    wait_for(&mut app, |a| {
        !a.search_busy && !a.query_errors.contains_key(&QueryKind::Search)
    })?;

    app.open_hit(0);
    db.execute_batch("ALTER TABLE message RENAME COLUMN model TO unavailable_model")?;
    app.refresh_transcript();
    wait_for(&mut app, |a| {
        a.query_errors.contains_key(&QueryKind::Transcript)
    })?;
    app.error = None;
    let labels = rendered_labels(&ctx, &mut app);
    ensure!(
        labels
            .iter()
            .any(|l| l == "이 페이지의 원문을 읽지 못했습니다.")
    );
    db.execute_batch("ALTER TABLE message RENAME COLUMN unavailable_model TO model")?;
    app.retry_query(QueryKind::Transcript);
    wait_for(&mut app, |a| {
        !a.query_errors.contains_key(&QueryKind::Transcript) && a.messages.len() == 2
    })?;
    ensure!(app.messages[1].body == "retained marker");
    Ok(())
}

#[test]
fn semantic_hit_scrolls_to_highlight_in_a_long_korean_code_tail() -> Result<()> {
    use my_memory::semantic::SemanticHit;
    use semantic_search::SearchMode;

    let temp = tempfile::tempdir()?;
    let data = temp.path().join("archive");
    let root = temp.path().join("source");
    fs::create_dir(&root)?;
    let alias = "let 노을우체통 = \"끝쪽 청크\";";
    let body = format!(
        "{}\n```rust\n{}{alias}\n```\n마지막 발언",
        "머리말의 앞쪽 기록에서 줄을 여러 번 감쌉니다. ".repeat(180),
        "let 앞부분 = 1;\n".repeat(100),
    );
    let start = body.find(alias).unwrap();
    let range = start..start + alias.len();
    let record = serde_json::json!({"sessionId":"tail-fixture","type":"assistant","message":{"role":"assistant","content":body}});
    fs::write(root.join("seed.jsonl"), format!("{record}\n"))?;
    let mut archive = Archive::open(&data)?;
    archive.add_source(Provider::Claude, &root)?;
    drop(archive);
    let ctx = Context::default();
    let mut app = MemoryApp::new(&ctx, &data)?;
    wait_for(&mut app, |a| a.messages.len() == 1)?;
    let message_id = app.messages[0].id.clone();
    app.search.mode = SearchMode::Semantic;
    app.search.hits.push(SemanticHit {
        session: app.catalog[0].clone(),
        message_id: message_id.clone(),
        sequence: 0,
        role: "assistant".into(),
        timestamp: None,
        byte_range: range.clone(),
        excerpt: alias.into(),
        score: 0.95,
    });
    app.view = View::Search;
    app.open_hit(0);
    wait_for(&mut app, |a| a.messages.len() == 1)?;
    ensure!(app.target_range == Some((message_id, range)));

    let input = || egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(920., 640.),
        )),
        ..Default::default()
    };
    let mut seen = false;
    for _ in 0..3 {
        let mut output = ctx.run_ui(input(), |ui| app.records(ui, 920.));
        output.textures_delta.clear();
        seen |= output.shapes.iter().any(|shape| {
            let egui::Shape::Text(text) = &shape.shape else {
                return false;
            };
            let job = &text.galley.job;
            let Some(section) = job.sections.iter().find(|section| {
                section.format.background != egui::Color32::TRANSPARENT
                    && &job.text[section.byte_range.start.0..section.byte_range.end.0] == alias
            }) else {
                return false;
            };
            let cursor = egui::text::CCursor {
                index: egui::text::CharIndex(
                    job.text[..section.byte_range.start.0].chars().count(),
                ),
                prefer_next_row: true,
            };
            let highlighted = text
                .galley
                .pos_from_cursor(cursor)
                .translate(text.pos.to_vec2());
            shape.clip_rect.contains_rect(highlighted)
        });
    }
    ensure!(
        seen,
        "The exact highlighted tail range was outside the transcript viewport"
    );
    Ok(())
}

#[path = "../../tests/support/pinloom_fixture.rs"]
mod pinloom_fixture;

fn connection_frame(
    ctx: &Context,
    app: &mut MemoryApp,
    events: Vec<egui::Event>,
) -> egui::FullOutput {
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(640., 450.),
        )),
        events,
        ..Default::default()
    };
    let mut output = ctx.run_ui(input, |ui| {
        CentralPanel::default()
            .frame(frame(CANVAS, 20, 18))
            .show(ui, |ui| app.connections(ui));
    });
    output.textures_delta.clear();
    output
}

fn visible_connection_labels(output: &egui::FullOutput) -> impl Iterator<Item = &str> {
    output.shapes.iter().filter_map(|shape| {
        let egui::Shape::Text(text) = &shape.shape else {
            return None;
        };
        shape
            .clip_rect
            .contains_rect(text.visual_bounding_rect())
            .then(|| text.galley.text())
    })
}

fn click_connection_label(ctx: &Context, app: &mut MemoryApp, label: &str) -> Result<()> {
    let output = connection_frame(ctx, app, vec![]);
    let pos = output
        .shapes
        .iter()
        .find_map(|shape| {
            let egui::Shape::Text(text) = &shape.shape else {
                return None;
            };
            let visible = text.visual_bounding_rect().intersect(shape.clip_rect);
            (text.galley.text() == label && visible.is_positive()).then(|| visible.center())
        })
        .ok_or_else(|| anyhow::anyhow!("connection control is outside the viewport: {label}"))?;
    let button = |pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    connection_frame(ctx, app, vec![egui::Event::PointerMoved(pos), button(true)]);
    connection_frame(ctx, app, vec![button(false)]);
    Ok(())
}

fn enter_backup_path(ctx: &Context, app: &mut MemoryApp, label: &str, path: &Path) -> Result<()> {
    click_connection_label(ctx, app, label)?;
    connection_frame(
        ctx,
        app,
        vec![
            egui::Event::Key {
                key: Key::A,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::COMMAND,
            },
            egui::Event::Text(path.to_str().unwrap().into()),
        ],
    );
    Ok(())
}

fn wait_for_connection_label(ctx: &Context, app: &mut MemoryApp, label: &str) -> Result<()> {
    wait_for(app, |a| a.snapshot.is_some())?;
    let end = Instant::now() + Duration::from_secs(5);
    loop {
        app.listen();
        let frame = connection_frame(ctx, app, vec![]);
        if visible_connection_labels(&frame).any(|text| text == label) {
            return Ok(());
        }
        ensure!(
            Instant::now() < end,
            "connection text is not fully visible: {label}"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn connection_import_buttons_cancel_and_refresh_after_a_partial_error() -> Result<()> {
    use pinloom_fixture::{DATE, write_export};

    let temp = tempfile::tempdir()?;
    let data = temp.path().join("archive");
    let first = temp.path().join(format!("{} 백업.json", "long".repeat(36)));
    let second = temp.path().join("partial.json");
    write_export(&first, "finished", 1, "evidence needle to retain")?;
    write_export(&second, "partial", 2, "second evidence needle")?;
    drop(Archive::open(&data)?);
    let db = rusqlite::Connection::open(data.join("archive.sqlite3"))?;
    db.execute_batch(
        "CREATE TRIGGER synthetic_abort BEFORE INSERT ON import_session
         WHEN NEW.original_session_id = 'partial-1'
         BEGIN SELECT RAISE(ABORT, 'synthetic test failure'); END;",
    )?;
    drop(db);

    let ctx = Context::default();
    let mut app = MemoryApp::new(&ctx, &data)?;
    app.change_view(View::Connections);
    wait_for(&mut app, |a| a.snapshot.is_some() && a.catalog_ready)?;
    wait_for_connection_label(&ctx, &mut app, "Pinloom 백업 가져오기")?;
    enter_backup_path(&ctx, &mut app, "백업 JSON 파일의 절대 경로", &first)?;
    click_connection_label(&ctx, &mut app, "백업 검사")?;
    wait_for_connection_label(&ctx, &mut app, "백업 미리보기")?;
    let preview = connection_frame(&ctx, &mut app, vec![]);
    assert!(visible_connection_labels(&preview).any(|text| text == first.to_str().unwrap()));
    assert!(visible_connection_labels(&preview).any(|text| text.contains("지금 검사한 내용만")));
    assert!(
        visible_connection_labels(&preview).any(|text| text.contains("핀 0개 · 미러 발언 0개"))
    );
    click_connection_label(&ctx, &mut app, "취소")?;
    wait_for_connection_label(&ctx, &mut app, "백업 검사")?;
    assert!(app.catalog.is_empty());
    assert!(
        !visible_connection_labels(&connection_frame(&ctx, &mut app, vec![]))
            .any(|text| text == "확인하고 가져오기")
    );

    click_connection_label(&ctx, &mut app, "백업 검사")?;
    wait_for_connection_label(&ctx, &mut app, "백업 미리보기")?;
    click_connection_label(&ctx, &mut app, "확인하고 가져오기")?;
    wait_for_connection_label(&ctx, &mut app, "가져오기 완료")?;
    app.text = "evidence needle".into();
    app.refresh_search();
    wait_for(&mut app, |a| !a.search_busy && a.hits.len() == 1)?;
    let candidates = app.evidence_candidates(&app.evidence_selection());
    assert_eq!(candidates.len(), 1);
    app.search
        .evidence
        .begin(Default::default(), app.text.clone(), candidates);
    assert!(app.search.evidence.candidates().is_some());

    enter_backup_path(&ctx, &mut app, first.to_str().unwrap(), &second)?;
    click_connection_label(&ctx, &mut app, "백업 검사")?;
    wait_for_connection_label(&ctx, &mut app, "백업 미리보기")?;
    assert!(
        visible_connection_labels(&connection_frame(&ctx, &mut app, vec![]))
            .any(|text| text == "가져오기 완료")
    );
    click_connection_label(&ctx, &mut app, "확인하고 가져오기")?;
    wait_for_connection_label(&ctx, &mut app, "가져오기 오류")?;
    wait_for(&mut app, |a| {
        a.catalog.len() == 2 && a.hits.len() == 2 && !a.search_busy
    })?;

    assert!(app.search.evidence.candidates().is_none());
    let snapshot = app.snapshot.as_ref().unwrap();
    assert!(snapshot.sources.is_empty() && snapshot.watching.is_empty());
    assert_eq!(snapshot.pinloom_imports.len(), 2);
    assert!(
        snapshot
            .pinloom_imports
            .iter()
            .all(|record| record.sessions == 1
                && record.exported_at == DATE
                && !record.imported_at.is_empty())
    );
    connection_frame(
        &ctx,
        &mut app,
        vec![
            egui::Event::PointerMoved(egui::pos2(500., 375.)),
            egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: egui::vec2(0., -800.),
                phase: egui::TouchPhase::Move,
                source: egui::MouseWheelSource::Unknown,
                modifiers: egui::Modifiers::NONE,
            },
        ],
    );
    wait_for_connection_label(&ctx, &mut app, "AI 연결 (MCP)")?;
    wait_for_connection_label(&ctx, &mut app, "설정 복사")?;
    Ok(())
}
