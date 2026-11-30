use super::*;
use std::fs::{self, File};
use std::io::Write;
use std::time::{Duration, Instant};

use anyhow::{Result, ensure};
use my_memory::{Archive, Provider};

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
        a.snapshot.is_some()
            && a.query_errors
                .get(&QueryKind::Catalog)
                .is_some_and(|(generation, _)| {
                    Some(generation) == a.generations.get(&QueryKind::Catalog)
                })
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

pub(super) fn connection_frame(
    ctx: &Context,
    app: &mut MemoryApp,
    events: Vec<egui::Event>,
) -> egui::FullOutput {
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(640., 750.),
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

pub(super) fn visible_connection_labels(output: &egui::FullOutput) -> impl Iterator<Item = &str> {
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

pub(super) fn click_connection_label(
    ctx: &Context,
    app: &mut MemoryApp,
    label: &str,
) -> Result<()> {
    let output = connection_frame(ctx, app, vec![]);
    let pos = label_position(&output, label).ok_or_else(|| {
        anyhow::anyhow!(
            "connection control is outside the viewport: {label} (visible: {:?})",
            visible_connection_labels(&output).collect::<Vec<_>>()
        )
    })?;
    for events in pointer_click(pos) {
        connection_frame(ctx, app, events);
    }
    Ok(())
}

fn label_position(output: &egui::FullOutput, label: &str) -> Option<egui::Pos2> {
    output.shapes.iter().find_map(|shape| {
        let egui::Shape::Text(text) = &shape.shape else {
            return None;
        };
        let visible = text.visual_bounding_rect().intersect(shape.clip_rect);
        (text.galley.text() == label && visible.is_positive()).then(|| visible.center())
    })
}

fn pointer_click(pos: egui::Pos2) -> [Vec<egui::Event>; 2] {
    let button = |pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    [
        vec![egui::Event::PointerMoved(pos), button(true)],
        vec![button(false)],
    ]
}

pub(super) fn wait_for_connection_label(
    ctx: &Context,
    app: &mut MemoryApp,
    label: &str,
) -> Result<()> {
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

pub(super) fn synthetic_connection_app(ctx: &Context, base: &Path) -> Result<MemoryApp> {
    let home = base.join("home");
    let archive = base.join("archive");
    let mcp = base.join("app/my-memory-mcp");
    fs::create_dir_all(home.join(".claude/projects"))?;
    fs::create_dir_all(mcp.parent().unwrap())?;
    fs::write(&mcp, "#!/bin/sh\n")?;
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(&mcp, fs::Permissions::from_mode(0o755))?;
    let mut app = MemoryApp::new(ctx, &archive)?;
    app.setup = setup::SetupUi::with_paths(
        home.clone(),
        home.join(".claude"),
        home.join(".codex"),
        archive,
        Some(mcp),
        base.as_os_str().to_owned(),
    );
    app.view = View::Connections;
    Ok(app)
}

fn shell_frame(
    ctx: &Context,
    app: &mut MemoryApp,
    width: f32,
    events: Vec<egui::Event>,
) -> egui::FullOutput {
    let mut output = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(width, 860.),
            )),
            events,
            ..Default::default()
        },
        |ui| app.shell(ui),
    );
    output.textures_delta.clear();
    output
}

fn click_shell(
    ctx: &Context,
    app: &mut MemoryApp,
    width: f32,
    label: &str,
    x: Option<f32>,
) -> Result<()> {
    let frame = shell_frame(ctx, app, width, vec![]);
    let mut pos = label_position(&frame, label)
        .ok_or_else(|| anyhow::anyhow!("missing shell control: {label}"))?;
    if let Some(x) = x {
        pos.x = x;
    }
    for events in pointer_click(pos) {
        shell_frame(ctx, app, width, events);
    }
    Ok(())
}

#[test]
fn empty_archive_opens_setup_and_manual_entry_without_writing_settings() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let base = temp.path().canonicalize()?;
    let ctx = Context::default();
    let mut app = synthetic_connection_app(&ctx, &base)?;
    app.change_view(View::Records);
    wait_for(&mut app, |a| a.catalog_ready && a.snapshot.is_some())?;
    let frame = shell_frame(&ctx, &mut app, 1360., vec![]);
    ensure!(label_position(&frame, "표시할 세션이 없습니다.").is_none());
    click_shell(&ctx, &mut app, 1360., "AI로 설정하기", None)?;
    ensure!(app.view == View::Connections);
    let frame = shell_frame(&ctx, &mut app, 1360., vec![]);
    ensure!(label_position(&frame, "설치 미리보기").is_some());
    click_shell(&ctx, &mut app, 1360., "기록", Some(204.))?;
    ensure!(app.view == View::Records);
    click_shell(&ctx, &mut app, 640., "직접 폴더 연결", None)?;
    ensure!(app.view == View::Connections);
    shell_frame(&ctx, &mut app, 640., vec![]);
    let frame = shell_frame(&ctx, &mut app, 640., vec![]);
    ensure!(
        label_position(&frame, "폴더의 절대 경로").is_some(),
        "manual entry did not scroll into view: {:?}",
        visible_connection_labels(&frame).collect::<Vec<_>>()
    );
    click_shell(&ctx, &mut app, 640., "기록", None)?;
    ensure!(app.view == View::Records);
    ensure!(
        Archive::open_read_only(&app.data_dir)?
            .sources()?
            .is_empty()
    );
    ensure!(!base.join("home/.claude.json").exists());
    Ok(())
}

#[test]
fn sidebar_row_edge_filters_sessions_and_toolbar_search_opens_matching_message() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let base = temp.path().canonicalize()?;
    let archive = base.join("archive");
    let root = base.join("records");
    fs::create_dir(&root)?;
    let body = "A unique navigation fixture";
    let record = serde_json::json!({"sessionId":"fixture", "type":"user","message":{"role":"user","content":body}});
    fs::write(root.join("dialog.jsonl"), format!("{record}\n"))?;
    Archive::open(&archive)?.add_source(Provider::Claude, &root)?;
    let ctx = Context::default();
    let mut app = synthetic_connection_app(&ctx, &base)?;
    app.change_view(View::Records);
    wait_for(&mut app, |a| a.messages.len() == 1)?;
    click_shell(&ctx, &mut app, 1360., "Codex", Some(204.))?;
    ensure!(app.filter.provider == Some(Provider::Codex) && app.session.is_none());
    let frame = shell_frame(&ctx, &mut app, 1360., vec![]);
    ensure!(label_position(&frame, "필터 초기화").is_some());
    click_shell(&ctx, &mut app, 1360., "모든 도구", Some(204.))?;
    wait_for(&mut app, |a| a.messages.len() == 1)?;
    click_shell(&ctx, &mut app, 640., "기록에서 검색", None)?;
    shell_frame(
        &ctx,
        &mut app,
        640.,
        vec![egui::Event::Text("navigation".into())],
    );
    wait_for(&mut app, |a| !a.search_busy && a.hits.len() == 1)?;
    ensure!(app.view == View::Search);
    shell_frame(
        &ctx,
        &mut app,
        640.,
        vec![egui::Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }],
    );
    wait_for(&mut app, |a| {
        a.view == View::Records && a.target == Some(0) && a.messages.len() == 1
    })?;
    ensure!(app.messages[0].body == body);
    Ok(())
}

#[test]
fn narrow_expanded_source_keeps_watch_errors_and_action_bounds_separate() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let ctx = Context::default();
    let mut app = synthetic_connection_app(&ctx, &temp.path().canonicalize()?)?;
    wait_for(&mut app, |a| a.snapshot.is_some())?;
    let path = app.data_dir.join("long-component".repeat(12));
    let snapshot = app.snapshot.as_mut().unwrap();
    snapshot.sources.push(my_memory::Source {
        id: 1,
        provider: Provider::Codex,
        path: path.clone(),
        enabled: true,
        last_success: None,
        error: None,
        session_count: 0,
    });
    snapshot
        .watch_errors
        .insert(path.clone(), "watch fixture error".into());
    click_connection_label(&ctx, &mut app, "상세")?;
    for (enabled, status, action) in [
        (true, "변경 감지 확인 필요", "일시정지"),
        (false, "일시정지", "수집 재개"),
    ] {
        app.snapshot.as_mut().unwrap().sources[0].enabled = enabled;
        let frame = connection_frame(&ctx, &mut app, vec![]);
        let labels: Vec<_> = visible_connection_labels(&frame).collect();
        ensure!(labels.contains(&"변경 감지 · watch fixture error"));
        ensure!(labels.contains(&path.to_str().unwrap()));
        let text_rect = |label: &str| {
            frame
                .shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) if text.galley.text() == label => {
                        Some(text.visual_bounding_rect())
                    }
                    _ => None,
                })
                .ok_or_else(|| anyhow::anyhow!("missing text: {label}"))
        };
        let button_rect = |label: &str| -> Result<egui::Rect> {
            let center = text_rect(label)?.center();
            frame
                .shapes
                .iter()
                .filter_map(|shape| match &shape.shape {
                    egui::Shape::Rect(rect) if rect.rect.contains(center) => Some(rect.rect),
                    _ => None,
                })
                .min_by(|a, b| a.area().total_cmp(&b.area()))
                .ok_or_else(|| anyhow::anyhow!("missing button: {label}"))
        };
        let detail = button_rect("상세 접기")?;
        let action = button_rect(action)?;
        ensure!(text_rect(status)?.right() < detail.left() && detail.right() < action.left());
        ensure!(action.right() <= 640.);
    }
    Ok(())
}

fn scroll_connections(ctx: &Context, app: &mut MemoryApp, points: f32) -> Result<()> {
    connection_frame(
        ctx,
        app,
        vec![
            egui::Event::PointerMoved(egui::pos2(550., 590.)),
            egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: egui::vec2(0., points),
                phase: egui::TouchPhase::Move,
                source: egui::MouseWheelSource::Wheel,
                modifiers: egui::Modifiers::NONE,
            },
        ],
    );
    for _ in 0..60 {
        connection_frame(ctx, app, vec![]);
        if !ctx.input(|input| input.is_scrolling()) {
            return Ok(());
        }
    }
    anyhow::bail!("synthetic mouse-wheel scroll did not settle")
}

fn scroll_to_connection_label(ctx: &Context, app: &mut MemoryApp, label: &str) -> Result<()> {
    for _ in 0..12 {
        let frame = connection_frame(ctx, app, vec![]);
        if visible_connection_labels(&frame).any(|text| text == label) {
            return Ok(());
        }
        scroll_connections(ctx, app, -140.)?;
    }
    wait_for_connection_label(ctx, app, label)
}

#[test]
fn connection_request_can_be_confirmed_and_install_preview_applied_by_pointer() -> Result<()> {
    use my_memory::{
        setup::{Inbox, RequestStatus},
        sources::Discovery,
    };
    let temp = tempfile::tempdir()?;
    let base = temp.path().canonicalize()?;
    let ctx = Context::default();
    let mut app = synthetic_connection_app(&ctx, &base)?;
    let home = base.join("home");
    let data = base.join("archive");
    let root = home.join(".claude/projects");
    let settings = home.join(".claude.json");
    fs::write(&settings, b"{\"credential\": \"keep-private\"}")?;
    let fixture = serde_json::json!({
        "type": "user", "sessionId": "pending",
        "message": {"role": "user", "content": "Confirmed through the connection view"}
    });
    fs::write(root.join("conversation.jsonl"), format!("{fixture}\n"))?;
    wait_for(&mut app, |a| a.snapshot.is_some())?;
    let inbox = Inbox::open(&data, Some(&home))?;
    let discovery = Discovery::new(std::slice::from_ref(&root), &data, Some(&home))?;
    let request = inbox.propose(&discovery, &root)?;
    wait_for_connection_label(&ctx, &mut app, "확인하고 연결")?;
    let output = connection_frame(&ctx, &mut app, vec![]);
    let labels: Vec<_> = visible_connection_labels(&output).collect();
    assert!(labels.contains(&"AI로 설정하기"));
    assert!(labels.contains(&"연결 요청"));
    assert!(labels.contains(&"거절"));
    assert!(labels.contains(&root.to_str().unwrap()));
    assert!(labels.iter().all(|text| !text.contains("Pinloom")));

    click_connection_label(&ctx, &mut app, "확인하고 연결")?;
    wait_for(&mut app, |a| a.catalog.len() == 1)?;
    assert_eq!(inbox.status(&request.id)?.status, RequestStatus::Connected);
    click_connection_label(&ctx, &mut app, "AI로 설정하기")?;
    wait_for_connection_label(&ctx, &mut app, "설치 미리보기")?;
    click_connection_label(&ctx, &mut app, "설치 미리보기")?;
    scroll_to_connection_label(&ctx, &mut app, "적용할 설정")?;
    scroll_to_connection_label(&ctx, &mut app, settings.to_str().unwrap())?;
    let output = connection_frame(&ctx, &mut app, vec![]);
    let labels: Vec<_> = visible_connection_labels(&output).collect();
    assert!(labels.contains(&settings.to_str().unwrap()));
    assert!(labels.iter().all(|text| !text.contains("keep-private")));
    assert_eq!(fs::read(&settings)?, b"{\"credential\": \"keep-private\"}");

    scroll_to_connection_label(&ctx, &mut app, "my-memory-setup · 저장")?;
    let output = connection_frame(&ctx, &mut app, vec![]);
    assert!(visible_connection_labels(&output).all(|text| !text.contains("keep-private")));

    scroll_to_connection_label(&ctx, &mut app, "설정 적용")?;
    click_connection_label(&ctx, &mut app, "설정 적용")?;
    scroll_connections(&ctx, &mut app, 2000.)?;
    scroll_to_connection_label(&ctx, &mut app, "설정 준비 완료 · 클라이언트 재연결 필요")?;
    let installed: serde_json::Value = serde_json::from_slice(&fs::read(&settings)?)?;
    assert_eq!(installed["credential"], "keep-private");
    assert_eq!(
        installed["mcpServers"]["my-memory-setup"]["args"][4],
        root.to_str().unwrap()
    );
    assert!(
        home.join(".claude/skills/my-memory-setup/SKILL.md")
            .is_file()
    );
    Ok(())
}

#[test]
fn direct_connection_detects_supported_records_after_keyboard_input() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let base = temp.path().canonicalize()?;
    let ctx = Context::default();
    let mut app = synthetic_connection_app(&ctx, &base)?;
    let root = base.join("manual");
    fs::create_dir(&root)?;
    let fixture = serde_json::json!({
        "type": "user", "sessionId": "direct",
        "message": {"role": "user", "content": "Manually collected fixture"}
    });
    wait_for_connection_label(&ctx, &mut app, "AI CLI")?;
    wait_for_connection_label(&ctx, &mut app, "읽기 전용 MCP 설정")?;
    click_connection_label(&ctx, &mut app, "직접 폴더 연결")?;
    wait_for_connection_label(&ctx, &mut app, "기록 폴더")?;
    scroll_to_connection_label(&ctx, &mut app, "형식 확인")?;
    click_connection_label(&ctx, &mut app, "폴더의 절대 경로")?;
    connection_frame(
        &ctx,
        &mut app,
        vec![egui::Event::Text(root.display().to_string())],
    );
    click_connection_label(&ctx, &mut app, "형식 확인")?;
    wait_for_connection_label(&ctx, &mut app, "확인할 기록이 없습니다.")?;

    fs::write(root.join("conversation.jsonl"), format!("{fixture}\n"))?;
    click_connection_label(&ctx, &mut app, "형식 확인")?;
    scroll_to_connection_label(&ctx, &mut app, "지원 형식 확인")?;
    assert!(app.snapshot.as_ref().unwrap().sources.is_empty());
    fs::rename(&root, base.join("original"))?;
    fs::create_dir(&root)?;
    let mut replacement = fixture;
    replacement["message"]["content"] = "Freshly confirmed fixture".into();
    fs::write(root.join("new.jsonl"), format!("{replacement}\n"))?;

    click_connection_label(&ctx, &mut app, "이 폴더 연결")?;
    scroll_to_connection_label(&ctx, &mut app, "형식 확인")?;
    let output = connection_frame(&ctx, &mut app, vec![]);
    assert!(
        visible_connection_labels(&output)
            .any(|text| text.contains("형식 확인을 다시 눌러 주세요"))
    );
    let reader = Archive::open_read_only(&app.data_dir)?;
    assert!(reader.sources()?.is_empty());
    assert!(
        reader
            .search("Freshly confirmed fixture", &SessionFilter::default(), 1)?
            .is_empty()
    );

    click_connection_label(&ctx, &mut app, "형식 확인")?;
    scroll_to_connection_label(&ctx, &mut app, "지원 형식 확인")?;
    click_connection_label(&ctx, &mut app, "이 폴더 연결")?;
    wait_for(&mut app, |a| a.catalog.len() == 1 && !a.messages.is_empty())?;
    assert_eq!(app.messages[0].body, "Freshly confirmed fixture");
    let sources = &app.snapshot.as_ref().unwrap().sources;
    assert_eq!(sources.len(), 1);
    assert_eq!(sources[0].provider, Provider::Claude);
    assert_eq!(sources[0].path, root);
    Ok(())
}

#[path = "../../tests/support/legacy_archive.rs"]
mod legacy_fixture;

#[test]
fn connection_view_preserves_the_legacy_transcript() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let base = temp.path().canonicalize()?;
    let data = base.join("archive");
    let (session_id, message_id) = legacy_fixture::seed(&data)?;
    let ctx = Context::default();
    let mut app = synthetic_connection_app(&ctx, &base)?;
    wait_for_connection_label(&ctx, &mut app, "AI로 설정하기")?;
    wait_for(&mut app, |app| !app.messages.is_empty())?;
    app.change_view(View::Records);
    wait_for(&mut app, |app| !app.messages.is_empty())?;
    assert_eq!(app.session.as_deref(), Some(session_id.as_str()));
    assert_eq!(app.messages[0].id, message_id);
    assert_eq!(app.messages[0].body, legacy_fixture::BODY);
    assert!(
        rendered_labels(&ctx, &mut app)
            .iter()
            .any(|line| line.contains(legacy_fixture::BODY.trim()))
    );
    app.change_view(View::Search);
    app.text = legacy_fixture::QUERY.into();
    app.refresh_search();
    wait_for(&mut app, |app| !app.search_busy)?;
    assert_eq!(app.hits[0].session.id, session_id);
    Ok(())
}

#[test]
fn explicit_app_search_opens_confirmation_and_previews_only_selected_mcp_roots() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let base = temp.path().canonicalize()?;
    let ctx = Context::default();
    let mut app = synthetic_connection_app(&ctx, &base)?;
    let home = base.join("home");
    let settings = home.join(".claude.json");
    let workbench = home.join(".sample-workbench");
    let mixed = workbench.join("profiles/one/sessions");
    let profile = mixed.join("chronology");
    let other = workbench.join("profiles/two/sessions");
    let output = |path: &Path| {
        serde_json::json!({
            "type": "session_meta", "payload": {"id": path.parent().unwrap().file_name().unwrap().to_str().unwrap()}
        })
    };
    for path in [&profile, &other] {
        fs::create_dir_all(path)?;
        fs::write(path.join("rollout.jsonl"), format!("{}\n", output(path)))?;
    }
    fs::write(
        mixed.join("session-claude.jsonl"),
        r#"{"type":"user","sessionId":"mixed","message":{"content":"Fixture"}}"#.to_owned() + "\n",
    )?;
    wait_for_connection_label(&ctx, &mut app, "기록 찾기")?;
    click_connection_label(&ctx, &mut app, "기록 찾기")?;
    wait_for_connection_label(
        &ctx,
        &mut app,
        "선택한 범위에서 기록 후보를 찾지 못했습니다.",
    )?;
    assert!(
        label_position(
            &connection_frame(&ctx, &mut app, vec![]),
            profile.to_str().unwrap()
        )
        .is_none()
    );

    click_connection_label(&ctx, &mut app, "앱 데이터 폴더도 탐색")?;
    click_connection_label(&ctx, &mut app, "기록 찾기")?;
    wait_for_connection_label(&ctx, &mut app, "여러 기록 형식")?;
    click_connection_label(&ctx, &mut app, "하위 폴더 탐색")?;
    wait_for_connection_label(&ctx, &mut app, "기본 탐색 범위로 돌아가기")?;
    wait_for_connection_label(&ctx, &mut app, "지원 형식 확인")?;
    click_connection_label(&ctx, &mut app, "MCP 범위에 추가")?;
    click_connection_label(&ctx, &mut app, "연결 확인")?;
    wait_for_connection_label(&ctx, &mut app, "이 폴더의 기록을 보관할까요?")?;
    assert!(
        Archive::open_read_only(&app.data_dir)?
            .sources()?
            .is_empty()
    );
    assert!(!settings.exists());

    scroll_connections(&ctx, &mut app, 2000.)?;
    click_connection_label(&ctx, &mut app, "AI로 설정하기")?;
    wait_for_connection_label(&ctx, &mut app, "설치 미리보기")?;
    click_connection_label(&ctx, &mut app, "설치 미리보기")?;
    scroll_to_connection_label(&ctx, &mut app, "설정 도구의 읽기 범위")?;
    let default = home.join(".claude/projects");
    let args = serde_json::to_string(&[
        "--data-dir",
        app.data_dir.to_str().unwrap(),
        "--setup",
        "--allow-root",
        default.to_str().unwrap(),
        "--allow-root",
        profile.to_str().unwrap(),
    ])?;
    scroll_connections(&ctx, &mut app, 2000.)?;
    scroll_to_connection_label(&ctx, &mut app, &args)?;
    assert!(!settings.exists());
    assert!(
        Archive::open_read_only(&app.data_dir)?
            .sources()?
            .is_empty()
    );
    Ok(())
}
