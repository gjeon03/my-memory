#[allow(dead_code)]
mod support;

use std::{
    path::PathBuf,
    process::{Command as ProcessCommand, Stdio},
    sync::mpsc::{self, Receiver},
    time::{Duration, Instant},
};

use anyhow::Result;
use my_memory::{
    Provider, Session, SessionFilter, runtime,
    search_service::{
        Answer, Command, Event, EvidenceCandidate, EvidenceModel, EvidenceRequest, JobKind,
        SearchConfig, SearchError, SearchService,
    },
    semantic::SemanticHit,
};
use support::{Fixture, claude, write};

struct Probe {
    service: SearchService,
    repaint: Receiver<()>,
    pids: Vec<Option<u32>>,
}

impl Probe {
    fn new(config: SearchConfig) -> Result<Self> {
        let (sender, repaint) = mpsc::channel();
        let service = SearchService::start(config, move || {
            let _ = sender.send(());
        })?;
        Ok(Self {
            service,
            repaint,
            pids: Vec::new(),
        })
    }

    fn wait_for<T>(
        &mut self,
        seconds: u64,
        mut select: impl FnMut(Event) -> Option<T>,
    ) -> Result<T> {
        let deadline = Instant::now() + Duration::from_secs(seconds);
        loop {
            while let Ok(event) = self.service.try_recv() {
                if let Event::Model(state) = &event {
                    self.pids.push(state.process_id);
                }
                if let Some(value) = select(event) {
                    return Ok(value);
                }
            }
            self.repaint
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))?;
        }
    }

    fn finish(&mut self, target: u64, kind: JobKind) -> Result<Result<Answer, SearchError>> {
        self.wait_for(70, move |event| {
            if let Event::Finished {
                generation,
                kind: actual,
                result,
            } = event
            {
                assert_eq!(generation, target);
                assert_eq!(actual, kind);
                return Some(result);
            }
            None
        })
    }

    fn command(&mut self, generation: u64, command: Command) -> Result<Answer> {
        let kind = command.kind();
        assert!(self.service.submit(generation, command));
        Ok(self.finish(generation, kind)??)
    }
}

fn collect(fixture: &mut Fixture, bodies: &[&str]) -> Result<usize> {
    let records: Vec<_> = bodies.iter().map(|body| claude("user", body)).collect();
    write(&fixture.file(), &records)?;
    let report = fixture.archive.collect(fixture.id, false)?;
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    Ok(report.messages_added)
}

fn fixture_config(fixture: &Fixture) -> SearchConfig {
    SearchConfig {
        data_dir: fixture.data.clone(),
        runtime_path: None,
        model_path: None,
        credential_file: None,
    }
}

fn search(query: &str, filter: SessionFilter) -> Command {
    Command::Search {
        query: query.to_owned(),
        filter,
        limit: 8,
    }
}

#[test]
fn missing_model_is_not_downloaded_by_search_or_index() -> Result<()> {
    let mut fixture = Fixture::new(Provider::Claude)?;
    assert_eq!(collect(&mut fixture, &["one synthetic message"])?, 1);
    let mut probe = Probe::new(fixture_config(&fixture))?;
    let answer = probe.command(1, search("message", SessionFilter::default()))?;
    let Answer::Search { hits, status } = answer else {
        panic!("expected a search result")
    };
    assert!(hits.is_empty());
    assert_eq!(status.pending_messages(), 1);
    assert!(probe.service.submit(2, Command::Index));
    assert_eq!(
        probe.finish(2, JobKind::Index)?.unwrap_err(),
        SearchError::ModelMissing
    );
    assert!(!fixture.data.join("models").exists());
    assert_eq!(probe.pids, [None]);
    Ok(())
}

#[test]
fn invalid_explicit_artifact_is_preserved() -> Result<()> {
    let fixture = Fixture::new(Provider::Claude)?;
    let path = fixture.data.join("invalid.gguf");
    std::fs::write(&path, "synthetic invalid artifact")?;
    let mut config = fixture_config(&fixture);
    config.model_path = Some(path.clone());
    let mut probe = Probe::new(config)?;
    assert!(probe.service.submit(1, Command::Prepare));
    assert_eq!(
        probe.finish(1, JobKind::Prepare)?.unwrap_err(),
        SearchError::ModelIntegrity
    );
    assert_eq!(std::fs::read_to_string(path)?, "synthetic invalid artifact");
    assert_eq!(probe.pids, [None]);
    Ok(())
}

#[test]
fn evidence_ignores_an_unselected_env_file_in_the_data_directory() -> Result<()> {
    const PROBE: &str = "MY_MEMORY_TEST_UNSELECTED_CREDENTIAL";
    if std::env::var_os(PROBE).is_none() {
        let result = ProcessCommand::new(std::env::current_exe()?)
            .args([
                "--exact",
                "evidence_ignores_an_unselected_env_file_in_the_data_directory",
            ])
            .env_remove("GEMINI_API_KEY")
            .env(PROBE, "1")
            .output()?;
        anyhow::ensure!(
            result.status.success(),
            "credential scope regression failed: {}",
            String::from_utf8_lossy(&result.stdout)
        );
        return Ok(());
    }
    assert!(std::env::var_os("GEMINI_API_KEY").is_none());
    let mut fixture = Fixture::new(Provider::Claude)?;
    let source_text = "Synthetic candidate";
    collect(&mut fixture, &[source_text])?;
    // A duplicate assignment makes accidental file selection observable without making a network request.
    std::fs::write(
        fixture.data.join(".env"),
        "GEMINI_API_KEY=synthetic-value\nGEMINI_API_KEY=synthetic-other-value\n",
    )?;
    let doc = fixture
        .archive
        .semantic_batch(&SessionFilter::default(), None, 1)?
        .documents
        .remove(0);
    let candidate = EvidenceCandidate::from(&SemanticHit {
        message_id: doc.message.id,
        session: doc.session,
        sequence: doc.message.sequence,
        role: doc.message.role,
        timestamp: doc.message.timestamp,
        byte_range: 0..source_text.len(),
        excerpt: source_text.to_owned(),
        score: 1.0,
    });
    let mut probe = Probe::new(fixture_config(&fixture))?;
    for (generation, credential_file, error) in [
        (1, None, SearchError::CredentialMissing),
        (
            2,
            Some(fixture.data.join(".env")),
            SearchError::CredentialFile,
        ),
    ] {
        assert!(probe.service.submit(
            generation,
            Command::Evidence(EvidenceRequest {
                model: EvidenceModel::Decision,
                query: "Synthetic question".to_owned(),
                candidates: vec![candidate.clone()],
                credential_file,
            })
        ));
        assert_eq!(
            probe.finish(generation, JobKind::Evidence)?.unwrap_err(),
            error
        );
    }
    Ok(())
}

#[test]
fn newer_search_discards_buffered_results_and_cancel_does_not_poison_later_searches() -> Result<()>
{
    let mut fixture = Fixture::new(Provider::Claude)?;
    collect(&mut fixture, &["synthetic archive"])?;
    let mut probe = Probe::new(fixture_config(&fixture))?;
    let default_filter = SessionFilter::default();
    assert!(
        probe
            .service
            .submit(1, search("older", default_filter.clone()))
    );
    // The initial model event and completed search are in the mailbox before the new query.
    for _ in 0..2 {
        probe.repaint.recv_timeout(Duration::from_secs(5))?;
    }
    for generation in 2..=100 {
        assert!(
            probe
                .service
                .submit(generation, search("newer", default_filter.clone()))
        );
    }
    probe.service.cancel(JobKind::Search);
    assert_eq!(
        probe.finish(100, JobKind::Search)?.unwrap_err(),
        SearchError::Cancelled
    );
    let filtered = SessionFilter {
        provider: Some(Provider::Codex),
        ..default_filter
    };
    let Answer::Search { status, .. } = probe.command(101, search("reuse", filtered))? else {
        panic!("expected a search result");
    };
    assert_eq!(status.total_messages, 0);
    Ok(())
}

#[test]
#[ignore = "requires the pinned local llama.cpp and model files"]
fn native_search_smoke() -> Result<()> {
    let mut fixture = Fixture::new(Provider::Claude)?;
    let mut config = SearchConfig::new(fixture.data.clone());
    config.credential_file = None;
    assert!(config.runtime_path.is_some(), "set MY_MEMORY_LLAMA_SERVER");
    assert!(config.model_path.is_some(), "set MY_MEMORY_EMBEDDING_MODEL");
    let tail = format!(
        "{}\n프로젝트의 고유 별칭은 노을우체통으로 확정했습니다.",
        "금요일 회의 알림을 확인하고 달력에 새 일정을 적었습니다.\n".repeat(225),
    );
    let original = [
        "독립 SQLite 보관소는 원본 파일을 삭제해도 대화를 보존합니다.",
        &tail,
    ];
    assert_eq!(collect(&mut fixture, &original)?, 2);

    let started = Instant::now();
    let mut probe = Probe::new(config)?;
    assert!(matches!(
        probe.command(1, Command::Prepare)?,
        Answer::Prepared
    ));
    assert_eq!(probe.pids, [None]);
    let Answer::Indexed { added, status } = probe.command(2, Command::Index)? else {
        panic!("expected indexing result");
    };
    assert_eq!(added, 2);
    assert_eq!(status.pending_messages(), 0);
    assert!(status.indexed_chunks > 2);
    let process = probe
        .pids
        .last()
        .copied()
        .flatten()
        .expect("owned process PID");
    println!(
        "native index: {:?}; test PID {}; model PID {process}",
        started.elapsed(),
        std::process::id()
    );
    report_process(process);

    let appended = [original[0], original[1], "결제 방식은 Toss로 결정했습니다."];
    assert_eq!(collect(&mut fixture, &appended)?, 1);
    let filter = SessionFilter {
        project: Some("/synthetic/project".to_owned()),
        ..Default::default()
    };
    let Answer::Search { hits, status } =
        probe.command(3, search("프로젝트 별칭 노을우체통", filter.clone()))?
    else {
        panic!("expected search result");
    };
    assert_eq!(status.pending_messages(), 1);
    let hit = hits.first().expect("matching result");
    assert_eq!(hit.sequence, 1);
    assert!(hit.byte_range.start > 0);
    assert!(hit.excerpt.contains("노을우체통"));
    let stored = fixture.archive.messages(&hit.session.id, hit.sequence, 1)?;
    assert_eq!(&stored[0].body[hit.byte_range.clone()], hit.excerpt);

    let Answer::Indexed { added: 1, status } = probe.command(4, Command::Index)? else {
        panic!("expected one incrementally indexed message");
    };
    assert_eq!(status.pending_messages(), 0);
    let Answer::Indexed { added: 0, .. } = probe.command(5, Command::Index)? else {
        panic!("expected no additional indexing");
    };

    let idle_start = Instant::now();
    probe.wait_for(35, |event| match event {
        Event::Model(state) if state.process_id.is_none() => Some(()),
        _ => None,
    })?;
    println!(
        "native idle unload: {:?} since index completion",
        idle_start.elapsed()
    );
    assert!(!process_exists(process));

    probe.command(6, search("원본 삭제 뒤 보관", filter))?;
    let process = probe
        .pids
        .last()
        .copied()
        .flatten()
        .expect("restarted model PID");
    let shutdown = Instant::now();
    probe.service.shutdown();
    assert!(!process_exists(process));
    println!("native shutdown: {:?}", shutdown.elapsed());
    Ok(())
}

#[test]
fn keyword_candidate_retains_real_message_id_and_source_excerpt() -> Result<()> {
    let mut fixture = Fixture::new(Provider::Claude)?;
    let body = format!(
        "{} SQLite {}",
        "한국어 문장 😀 ".repeat(50),
        "뒤쪽 문자열 ".repeat(50)
    );
    collect(&mut fixture, &[&body])?;
    let keyword = runtime::Runtime::start(&fixture.data, || {})?;
    keyword.query(
        10,
        runtime::Query::Search {
            text: "sqlite".into(),
            filter: SessionFilter::default(),
            limit: 1,
        },
    )?;
    let hit = loop {
        if let runtime::Event::Answer {
            generation: 10,
            result: Ok(runtime::Answer::Search(mut hits)),
            ..
        } = keyword.events.recv_timeout(Duration::from_secs(2))?
        {
            break hits.remove(0);
        }
    };
    assert!(hit.excerpt.starts_with('…') && hit.excerpt.ends_with('…'));
    assert_eq!(&hit.excerpt[hit.highlight.clone()], "SQLite");
    let source = &fixture.archive.messages(&hit.session.id, hit.sequence, 1)?[0];
    let candidate = EvidenceCandidate::from(&hit);
    assert_eq!(candidate.message_id, source.id);
    assert_eq!(candidate.excerpt, source.body[candidate.byte_range]);
    Ok(())
}

#[test]
#[ignore = "downloads the pinned 310 MB artifact into a temporary directory"]
fn native_model_download_smoke() -> Result<()> {
    assert_eq!(
        std::env::var("MY_MEMORY_DOWNLOAD_SMOKE").as_deref(),
        Ok("1")
    );
    let fixture = Fixture::new(Provider::Claude)?;
    let mut probe = Probe::new(fixture_config(&fixture))?;
    let started = Instant::now();
    assert!(probe.service.submit(1, Command::Prepare));
    let answer = probe.wait_for(610, |event| match event {
        Event::Finished { result, .. } => Some(result),
        _ => None,
    })??;
    assert!(matches!(answer, Answer::Prepared));
    let model_dir = fixture.data.join("models");
    let mut files = std::fs::read_dir(model_dir)?;
    let file = files.next().expect("prepared artifact")?;
    assert_eq!(file.file_name(), "embeddinggemma-2-Q8_0.gguf");
    assert_eq!(file.metadata()?.len(), 309_855_456);
    assert!(files.next().is_none());
    assert!(probe.pids.iter().all(Option::is_none));
    println!("model prepared over HTTPS: {:?}", started.elapsed());
    Ok(())
}

fn report_process(pid: u32) {
    let _ = ProcessCommand::new("/bin/ps")
        .args([
            "-p",
            &format!("{},{pid}", std::process::id()),
            "-o",
            "pid,rss,%cpu",
        ])
        .status();
}

fn process_exists(pid: u32) -> bool {
    ProcessCommand::new("/bin/ps")
        .args(["-p", &pid.to_string(), "-o", "pid="])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

#[test]
#[ignore = "sends only the hard-coded synthetic candidates to Google with explicit opt-in"]
fn google_evidence_smoke() -> Result<()> {
    assert_eq!(std::env::var("MY_MEMORY_CLOUD_SMOKE").as_deref(), Ok("1"));
    let fixture = Fixture::new(Provider::Claude)?;
    let session = Session {
        id: "synthetic-smoke".to_owned(),
        provider: Provider::Claude,
        native_id: "test".to_owned(),
        title: "Synthetic checkout discussion".to_owned(),
        project: Some("/synthetic/checkout".to_owned()),
        started_at: None,
        updated_at: None,
        message_count: 3,
        conflict: false,
    };
    let snippets = [
        "초기에 Stripe를 결제 공급자로 제안했습니다.",
        "비교가 끝날 때까지 결제 공급자 선정은 보류했습니다.",
        "최종적으로 Toss Payments를 채택했고, 이전 Stripe 제안은 철회했습니다.",
    ];
    let candidates: Vec<_> = snippets
        .iter()
        .enumerate()
        .map(|(sequence, excerpt)| {
            EvidenceCandidate::from(&SemanticHit {
                session: session.clone(),
                message_id: format!("synthetic-checkout-{sequence}"),
                sequence,
                role: "assistant".to_owned(),
                timestamp: Some(format!("2026-01-0{}T00:00:00Z", sequence + 1)),
                byte_range: 0..excerpt.len(),
                excerpt: (*excerpt).to_owned(),
                score: 0.9,
            })
        })
        .collect();

    let config = SearchConfig {
        credential_file: std::env::var_os("MY_MEMORY_ENV_FILE").map(PathBuf::from),
        ..fixture_config(&fixture)
    };
    let mut probe = Probe::new(config)?;
    for (index, model) in [EvidenceModel::Decision, EvidenceModel::FlashLite]
        .into_iter()
        .enumerate()
    {
        let started = Instant::now();
        let answer = probe.command(
            index as u64 + 1,
            Command::Evidence(EvidenceRequest {
                model,
                query: "최종 선정된 결제 공급자는 무엇인가요?".to_owned(),
                candidates: candidates.clone(),
                credential_file: None,
            }),
        )?;
        let Answer::Evidence(result) = answer else {
            panic!("expected evidence result");
        };
        assert_eq!(result.candidates, candidates);
        assert_eq!(result.judgments.len(), candidates.len());
        for (judgment, source) in result.judgments.iter().zip(&candidates) {
            assert_eq!(judgment.id, source.id());
        }
        println!(
            "{} {:?}: {} candidates, answerable {}, kind {:?}",
            model.id(),
            started.elapsed(),
            result.judgments.len(),
            result.answerable,
            result.kind
        );
    }
    Ok(())
}
