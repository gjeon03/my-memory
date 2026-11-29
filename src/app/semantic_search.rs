use super::{MemoryApp, View, evidence::EvidenceUi, theme::*};
use eframe::egui::{self, Context, Ui};
use my_memory::{
    runtime::QueryKind,
    search_service::{
        Answer, Command, Event, JobKind, ModelState, Progress, SearchConfig, SearchError,
        SearchService,
    },
    semantic::{SemanticHit, SemanticStatus},
};
use std::{
    path::Path,
    time::{Duration, Instant},
};

pub(super) const RESULT_LIMIT: usize = 200;
const DEBOUNCE: Duration = Duration::from_millis(250);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum SearchMode {
    #[default]
    Original,
    Semantic,
}

#[derive(Default)]
enum Maintenance {
    #[default]
    Ready,
    Running(JobKind, Option<Progress>),
    Prepared,
    Indexed(usize),
    Failed(JobKind, SearchError),
}

pub(super) struct SearchUi {
    pub(super) mode: SearchMode,
    pub(super) hits: Vec<SemanticHit>,
    pub(super) evidence: EvidenceUi,
    pub(super) search_result: Option<Result<SemanticStatus, SearchError>>,
    service: Option<SearchService>,
    jobs: [Option<u64>; 5],
    generation: u64,
    due: Option<Instant>,
    model: Option<ModelState>,
    pub(super) coverage: Option<Result<SemanticStatus, SearchError>>,
    coverage_current: bool,
    maintenance: Maintenance,
    pub(super) results_need_refresh: bool,
}

impl SearchUi {
    pub(super) fn new(ctx: &Context, data_dir: &Path) -> Self {
        let config = SearchConfig::new(data_dir.to_path_buf());
        let evidence = EvidenceUi::new(data_dir, config.credential_file.clone());
        let repaint = ctx.clone();
        let service = SearchService::start(config, move || repaint.request_repaint()).ok();
        Self {
            mode: SearchMode::Original,
            hits: Vec::new(),
            evidence,
            search_result: None,
            service,
            jobs: [None; 5],
            generation: 0,
            due: None,
            model: None,
            coverage: None,
            coverage_current: false,
            maintenance: Maintenance::Ready,
            results_need_refresh: false,
        }
    }

    pub(super) fn available(&self) -> bool {
        self.service.is_some()
    }

    pub(super) fn submit(&mut self, command: Command) -> bool {
        let kind = command.kind();
        self.generation += 1;
        if self
            .service
            .as_ref()
            .is_some_and(|s| s.submit(self.generation, command))
        {
            self.jobs[kind as usize] = Some(self.generation);
            true
        } else {
            false
        }
    }

    pub(super) fn active(&self, kind: JobKind) -> bool {
        self.jobs[kind as usize].is_some()
    }

    pub(super) fn cancel(&mut self, kind: JobKind) {
        if let Some(service) = &self.service {
            service.cancel(kind);
        }
    }

    pub(super) fn invalidate_evidence(&mut self) {
        self.cancel(JobKind::Evidence);
        self.jobs[JobKind::Evidence as usize] = None;
        self.evidence.invalidate();
    }

    pub(super) fn cancel_search(&mut self) {
        self.due = None;
        self.cancel(JobKind::Search);
        self.jobs[JobKind::Search as usize] = None;
    }

    pub(super) fn search_pending(&self) -> bool {
        self.due.is_some() || self.active(JobKind::Search)
    }

    fn next_event(&self) -> Option<Event> {
        self.service.as_ref()?.try_recv().ok()
    }

    fn is_current(&self, generation: u64, kind: JobKind) -> bool {
        self.jobs[kind as usize] == Some(generation)
    }
}

impl MemoryApp {
    pub(super) fn change_view(&mut self, view: View) {
        if self.view == view {
            return;
        }
        self.view = view;
        if view == View::Search {
            self.request_coverage();
        } else {
            self.search.cancel_search();
            self.search.cancel(JobKind::Status);
            self.search.jobs[JobKind::Status as usize] = None;
            if self.search.active(JobKind::Evidence) {
                self.search.invalidate_evidence();
            }
        }
    }

    pub(super) fn change_search_mode(&mut self, mode: SearchMode) {
        if self.search.mode == mode {
            return;
        }
        self.search.mode = mode;
        if mode == SearchMode::Semantic {
            self.search.coverage = None;
            self.request_coverage();
        } else {
            self.search.cancel(JobKind::Status);
            self.search.jobs[JobKind::Status as usize] = None;
        }
        self.search_scope_changed();
    }

    pub(super) fn search_scope_changed(&mut self) {
        self.hit_index = 0;
        self.hit_limit = super::PAGE;
        self.hits.clear();
        self.search.hits.clear();
        self.search.search_result = None;
        self.search.results_need_refresh = false;
        self.search.cancel_search();
        self.search.invalidate_evidence();
        self.search.evidence.reset_selection();
        if self.search.mode == SearchMode::Original {
            self.refresh_search();
        } else {
            *self.generations.entry(QueryKind::Search).or_default() += 1;
            self.query_errors.remove(&QueryKind::Search);
            self.search_busy = false;
            self.schedule_semantic_search(DEBOUNCE);
        }
    }

    fn schedule_semantic_search(&mut self, delay: Duration) {
        if self.view == View::Search
            && self.search.available()
            && !self.text.trim().is_empty()
            && !self.text.starts_with("my-memory://session/")
        {
            self.search.due = Some(Instant::now() + delay);
        }
    }

    pub(super) fn refresh_semantic_search(&mut self) {
        self.search.cancel_search();
        self.search.invalidate_evidence();
        self.schedule_semantic_search(Duration::ZERO);
    }

    pub(super) fn request_coverage(&mut self) {
        if self.view == View::Search && self.search.mode == SearchMode::Semantic {
            self.search.coverage_current = false;
            self.search.submit(Command::Status {
                filter: self.filter.clone(),
            });
        }
    }

    pub(super) fn refresh_after_collection(&mut self) {
        if self.search.mode == SearchMode::Semantic {
            self.request_coverage();
        } else if !self.text.is_empty() {
            self.refresh_search();
        }
    }

    pub(super) fn tick_search(&mut self, ctx: &Context) {
        let Some(due) = self.search.due else { return };
        let remaining = due.saturating_duration_since(Instant::now());
        if remaining != Duration::ZERO {
            ctx.request_repaint_after(remaining);
            return;
        }
        self.search.due = None;
        self.search.submit(Command::Search {
            query: self.text.clone(),
            filter: self.filter.clone(),
            limit: (self.hit_limit + 1).min(RESULT_LIMIT),
        });
    }

    pub(super) fn listen_search(&mut self) {
        while let Some(event) = self.search.next_event() {
            self.handle_search_event(event);
        }
    }

    pub(super) fn handle_search_event(&mut self, event: Event) {
        match event {
            Event::Model(state) => self.search.model = Some(state),
            Event::Progress {
                generation,
                kind,
                progress,
            } if self.search.is_current(generation, kind)
                && matches!(kind, JobKind::Prepare | JobKind::Index) =>
            {
                self.search.maintenance = Maintenance::Running(kind, Some(progress));
            }
            Event::Finished {
                generation,
                kind,
                result,
            } if self.search.is_current(generation, kind) => {
                self.search.jobs[kind as usize] = None;
                match result {
                    Ok(Answer::Prepared) => {
                        self.search.maintenance = Maintenance::Prepared;
                    }
                    Ok(Answer::Indexed { added, .. }) => {
                        self.search.maintenance = Maintenance::Indexed(added);
                        self.search.results_need_refresh |=
                            added != 0 && self.search.search_result.is_some();
                        self.request_coverage();
                    }
                    Ok(Answer::Status(status)) => {
                        self.search.coverage = Some(Ok(status));
                        self.search.coverage_current = true;
                    }
                    Ok(Answer::Search { hits, status }) => {
                        self.search.hits = hits;
                        self.hit_index = self
                            .hit_index
                            .min(self.search.hits.len().min(self.hit_limit).saturating_sub(1));
                        self.search.search_result = Some(Ok(status));
                        self.search.results_need_refresh = false;
                    }
                    Ok(Answer::Evidence(result)) => self.search.evidence.receive(result),
                    Err(error) => match kind {
                        JobKind::Status => {
                            self.search.coverage = Some(Err(error));
                            self.search.coverage_current = true;
                        }
                        JobKind::Search => self.search.search_result = Some(Err(error)),
                        JobKind::Evidence => self.search.evidence.fail(error),
                        JobKind::Prepare | JobKind::Index => {
                            self.search.maintenance = Maintenance::Failed(kind, error);
                            if kind == JobKind::Index {
                                self.search.results_need_refresh |=
                                    self.search.search_result.is_some();
                                self.request_coverage();
                            }
                        }
                    },
                }
            }
            _ => {}
        }
    }

    pub(super) fn semantic_controls(&mut self, ui: &mut Ui) {
        if !self.search.available() {
            ui.colored_label(
                RED,
                "의미 검색 작업자를 시작하지 못했습니다. 앱을 다시 열거나 원문 검색을 사용하세요.",
            );
            return;
        }
        let running = match &self.search.maintenance {
            Maintenance::Running(kind, _) => Some(*kind),
            _ => None,
        };
        ui.horizontal_wrapped(|ui| {
            let has_model = self.search.model.is_some_and(|m| m.available);
            if ui
                .add_enabled(
                    running.is_none(),
                    egui::Button::new(if has_model {
                        "모델 확인"
                    } else {
                        "모델 준비 · 약 310 MB"
                    }),
                )
                .on_hover_text("모델 파일을 검증하고, 필요하면 다운로드합니다.")
                .clicked()
                && self.search.submit(Command::Prepare)
            {
                self.search.maintenance = Maintenance::Running(JobKind::Prepare, None);
            }
            if ui
                .add_enabled(
                    running.is_none() && has_model,
                    egui::Button::new("색인 업데이트"),
                )
                .on_hover_text(
                    "선택한 필터와 관계없이 전체 보관소에서 아직 색인되지 않은 발언을 처리합니다.",
                )
                .clicked()
                && self.search.submit(Command::Index)
            {
                self.search.maintenance = Maintenance::Running(JobKind::Index, None);
            }
            if let Some(kind) = running
                && ui.button("작업 취소").clicked()
            {
                self.search.cancel(kind);
            }
            ui.label(small(match self.search.model {
                Some(ModelState {
                    process_id: Some(_),
                    ..
                }) => "모델 가동 중 · 30초 유휴 시 종료",
                Some(ModelState {
                    available: true, ..
                }) => "모델 파일 있음 · 프로세스 종료",
                Some(_) => "모델 준비 필요",
                None => "모델 파일 확인 중",
            }));
        });
        match &self.search.maintenance {
            Maintenance::Ready => {}
            Maintenance::Running(kind, None) => {
                ui.label(small(if *kind == JobKind::Prepare {
                    "모델 준비 대기 중"
                } else {
                    "전체 보관소 색인 확인 중"
                }));
            }
            Maintenance::Running(_, Some(progress)) => show_progress(ui, progress),
            Maintenance::Prepared => {
                ui.label(small("모델 파일을 검증했습니다."));
            }
            Maintenance::Indexed(added) => {
                ui.label(small(format!(
                    "전체 보관소의 발언 {added}개를 새로 색인했습니다."
                )));
            }
            Maintenance::Failed(kind, error) => {
                let recovery = if *kind == JobKind::Index {
                    " 색인 업데이트를 다시 누르면 저장된 작업부터 이어갑니다."
                } else {
                    ""
                };
                ui.colored_label(
                    if *error == SearchError::Cancelled {
                        MUTED
                    } else {
                        RED
                    },
                    format!("{}{recovery}", error_text(*error)),
                );
            }
        }

        match self.search.coverage {
            Some(Ok(status)) => {
                let latest = if self.search.coverage_current {
                    "현재 범위"
                } else {
                    "직전 확인"
                };
                ui.label(small(format!(
                    "{latest} · 발언 {}/{}개 색인 · 업데이트 필요 {}개{}",
                    status.indexed_messages,
                    status.total_messages,
                    status.pending_messages(),
                    if self.search.coverage_current {
                        ""
                    } else {
                        " · 확인 중"
                    },
                )));
            }
            Some(Err(error)) if self.search.coverage_current => {
                ui.horizontal_wrapped(|ui| {
                    ui.colored_label(RED, error_text(error));
                    if ui.small_button("색인 상태 다시 확인").clicked() {
                        self.request_coverage();
                    }
                });
            }
            _ => {
                ui.label(small("색인 상태 확인 중"));
            }
        }
    }

    pub(super) fn semantic_results_ready(&mut self, ui: &mut Ui) -> bool {
        if !self.search.available() {
            return false;
        }
        if self.search.search_pending() {
            ui.horizontal(|ui| {
                ui.label(small("의미 검색 중"));
                if ui.small_button("검색 취소").clicked() {
                    self.search.cancel_search();
                }
            });
            return false;
        }
        if let Some(Err(error)) = self.search.search_result {
            ui.colored_label(RED, error_text(error));
        }
        let coverage = if self.search.coverage_current {
            self.search.coverage.and_then(Result::ok)
        } else {
            None
        };
        let newly_indexed = self
            .search
            .search_result
            .is_some_and(|result| result.is_ok_and(|status| status.indexed_chunks == 0))
            && coverage.is_some_and(|status| status.indexed_chunks > 0);
        if newly_indexed {
            ui.label(small("새로 색인된 발언이 있습니다. 다시 검색하세요."));
        } else if self.search.results_need_refresh {
            ui.label(small("최신 색인을 반영하려면 다시 검색하세요."));
        }
        if (newly_indexed
            || self.search.results_need_refresh
            || !matches!(self.search.search_result, Some(Ok(_))))
            && ui.button("다시 검색").clicked()
        {
            self.refresh_semantic_search();
        }
        let Some(Ok(status)) = self.search.search_result else {
            return false;
        };
        if status.indexed_chunks == 0 && !newly_indexed {
            let current = coverage.unwrap_or(status);
            let text = if current.total_messages == 0 {
                "선택한 범위에 보관된 발언이 없습니다. 필터 또는 연결을 확인하세요."
            } else if current.pending_messages() == 0 {
                "선택한 범위에 검색할 본문이 없습니다."
            } else {
                "선택한 범위에 색인된 발언이 없습니다. 모델 준비와 색인 업데이트 후 다시 검색하세요."
            };
            ui.label(text);
        }
        status.indexed_chunks > 0
    }
}

fn show_progress(ui: &mut Ui, progress: &Progress) {
    let (fraction, text) = match *progress {
        Progress::VerifyingModel { bytes, total } => (
            bytes as f32 / total.max(1) as f32,
            "모델 파일 검증 중".to_owned(),
        ),
        Progress::DownloadingModel { bytes, total } => (
            bytes as f32 / total.max(1) as f32,
            format!(
                "모델 다운로드 · {:.1} / {:.1} MB",
                bytes as f64 / 1e6,
                total as f64 / 1e6
            ),
        ),
        Progress::LoadingModel => {
            ui.label(small("모델 시작 중"));
            return;
        }
        Progress::Indexing { processed, total } => (
            processed as f32 / total.max(1) as f32,
            format!("전체 보관소 색인 · {processed} / {total}개 확인"),
        ),
    };
    ui.add(egui::ProgressBar::new(fraction).text(text));
}

pub(super) fn error_text(error: SearchError) -> String {
    match error {
        SearchError::Cancelled => "작업을 취소했습니다.",
        SearchError::Archive => "보관소를 읽지 못했습니다. 연결 상태를 확인한 뒤 다시 시도하세요.",
        SearchError::Index => "의미 색인을 열거나 갱신하지 못했습니다. 파일 권한과 디스크 공간을 확인하세요.",
        SearchError::InvalidQuery | SearchError::EvidenceInput => "검색어가 비어 있거나 너무 깁니다. 질문을 줄인 뒤 다시 시도하세요.",
        SearchError::RuntimeUnavailable => "로컬 런타임을 시작하지 못했습니다. Apple Silicon용 앱 번들 또는 개발 런타임 경로를 확인하세요.",
        SearchError::ModelMissing => "모델 준비를 먼저 실행하세요.",
        SearchError::ModelFile => "모델 파일을 읽거나 저장하지 못했습니다. 경로와 파일 권한을 확인하세요.",
        SearchError::ModelIntegrity => "모델 파일이 지정된 버전과 다릅니다. 기존 파일을 별도 위치로 옮기고 모델 준비를 다시 실행하세요.",
        SearchError::ModelDownload => "다운로드에 실패했습니다. 네트워크를 확인하고 모델 준비를 다시 실행하세요.",
        SearchError::ModelStartup => "로컬 모델을 시작하지 못했습니다. 잠시 후 다시 시도하세요.",
        SearchError::Embedding => "로컬 모델이 발언 또는 검색어를 처리하지 못했습니다. 다시 시도하세요.",
        SearchError::CredentialFile => ".env 파일에서 Gemini 키를 읽지 못했습니다. 파일과 GEMINI_API_KEY 항목을 확인하세요.",
        SearchError::CredentialMissing => "Gemini API 키를 찾지 못했습니다. 키가 있는 .env 파일을 연결하세요.",
        SearchError::CloudTransport => "Google에 연결하지 못했습니다. 네트워크를 확인하고 다시 시도하세요.",
        SearchError::CloudHttp(code) => return format!("Google이 요청을 거절했습니다 (HTTP {code}). API 키와 모델 사용 권한을 확인하세요."),
        SearchError::CloudResponse => "Google의 응답을 해석하지 못했습니다. 다시 시도하거나 모델을 바꿔 보세요.",
    }.to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{rendered_labels, wait_for};
    use my_memory::{
        Archive, Provider, runtime,
        search_service::{EvidenceJudgment, EvidenceKind, EvidenceResult, MAX_EVIDENCE_CANDIDATES},
    };

    fn evidence_refresh_after_collection(completed: bool) -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let data = temp.path().join("archive");
        let source = temp.path().join("source");
        std::fs::create_dir(&source)?;
        let add = |index: usize| -> anyhow::Result<()> {
            let row = serde_json::json!({
                "sessionId": format!("evidence-synthetic-{index}"),
                "type": "user",
                "message": {"role": "user", "content": format!("needle candidate {index}")},
                "timestamp": format!("2026-11-30T00:00:{index:02}Z"),
                "cwd": "/synthetic/project",
            });
            std::fs::write(source.join(format!("{index}.jsonl")), format!("{row}\n"))?;
            Ok(())
        };
        for index in 0..MAX_EVIDENCE_CANDIDATES {
            add(index)?;
        }
        let mut archive = Archive::open(&data)?;
        archive.add_source(Provider::Claude, &source)?;
        drop(archive);

        let ctx = Context::default();
        let mut app = MemoryApp::new(&ctx, &data)?;
        app.change_view(View::Search);
        app.text = "needle".into();
        app.refresh_search();
        wait_for(&mut app, |a| {
            a.hits.len() == MAX_EVIDENCE_CANDIDATES && !a.search_busy
        })?;

        let candidates = app.evidence_candidates(&app.evidence_selection());
        let generation = 10_000;
        let make_response = || {
            let judgments = candidates
                .iter()
                .map(|candidate| EvidenceJudgment {
                    id: candidate.id().into(),
                    score: 3.,
                    kind: EvidenceKind::Decision,
                })
                .collect();
            Event::Finished {
                generation,
                kind: JobKind::Evidence,
                result: Ok(Answer::Evidence(EvidenceResult {
                    model: Default::default(),
                    query: "needle".into(),
                    candidates: candidates.clone(),
                    judgments,
                    answerable: true,
                    kind: EvidenceKind::Decision,
                })),
            }
        };
        app.search.jobs[JobKind::Evidence as usize] = Some(generation);
        app.search
            .evidence
            .begin(Default::default(), app.text.clone(), candidates.clone());
        if completed {
            app.handle_search_event(make_response());
        }
        app.refresh_search();
        wait_for(&mut app, |a| !a.search_busy)?;
        assert_eq!(
            app.search.evidence.candidates(),
            Some(candidates.as_slice())
        );
        assert_eq!(app.search.active(JobKind::Evidence), !completed);

        add(MAX_EVIDENCE_CANDIDATES)?;
        app.command(runtime::Command::Rescan);
        wait_for(&mut app, |a| {
            a.hits.len() == MAX_EVIDENCE_CANDIDATES + 1 && !a.search_busy
        })?;
        let current = app.evidence_candidates(&app.evidence_selection());
        assert_eq!(current.len(), candidates.len());
        assert!(
            current[0]
                .excerpt
                .contains(&format!("needle candidate {MAX_EVIDENCE_CANDIDATES}"))
        );
        assert_ne!(current[0].id(), candidates[0].id());
        assert!(!app.search.active(JobKind::Evidence));
        assert!(app.search.evidence.candidates().is_none());

        app.handle_search_event(make_response());
        assert!(app.search.evidence.candidates().is_none());
        Ok(())
    }

    #[test]
    fn collection_invalidates_pending_evidence_and_rejects_a_late_response() -> anyhow::Result<()> {
        evidence_refresh_after_collection(false)
    }

    #[test]
    fn collection_invalidates_completed_evidence_when_the_candidates_change() -> anyhow::Result<()>
    {
        evidence_refresh_after_collection(true)
    }

    #[test]
    fn positive_coverage_after_empty_query_offers_retry_without_starting_search()
    -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let ctx = Context::default();
        let mut app = MemoryApp::new(&ctx, temp.path())?;
        app.change_view(View::Search);
        app.change_search_mode(SearchMode::Semantic);
        app.text = "새로 색인된 기록".into();
        app.search.search_result = Some(Ok(SemanticStatus {
            total_messages: 1,
            indexed_messages: 0,
            indexed_chunks: 0,
        }));
        assert!(
            !rendered_labels(&ctx, &mut app)
                .iter()
                .any(|label| label == "다시 검색")
        );
        app.handle_search_event(Event::Finished {
            generation: app.search.jobs[JobKind::Status as usize].unwrap(),
            kind: JobKind::Status,
            result: Ok(Answer::Status(SemanticStatus {
                total_messages: 1,
                indexed_messages: 1,
                indexed_chunks: 1,
            })),
        });
        assert!(
            rendered_labels(&ctx, &mut app)
                .iter()
                .any(|label| label == "다시 검색")
        );
        assert!(!app.search.search_pending());
        Ok(())
    }

    #[test]
    fn collection_keeps_semantic_results_and_queues_only_coverage() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let ctx = Context::default();
        let mut app = MemoryApp::new(&ctx, temp.path())?;
        app.change_view(View::Search);
        app.change_search_mode(SearchMode::Semantic);
        app.text = "이전 검색".into();
        let result = SemanticStatus {
            total_messages: 10,
            indexed_messages: 4,
            indexed_chunks: 9,
        };
        app.search.search_result = Some(Ok(result));
        app.refresh_after_collection();
        assert!(app.search.active(JobKind::Status));
        assert!(!app.search.search_pending());
        assert!(!app.search.active(JobKind::Evidence));
        assert_eq!(app.search.search_result, Some(Ok(result)));
        Ok(())
    }

    #[test]
    fn scope_change_rejects_older_events_before_debounced_search() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let ctx = Context::default();
        let mut app = MemoryApp::new(&ctx, temp.path())?;
        app.change_view(View::Search);
        app.change_search_mode(SearchMode::Semantic);
        app.text = "첫 검색".into();
        app.refresh_semantic_search();
        app.tick_search(&ctx);
        let old_query = app.search.jobs[JobKind::Search as usize].unwrap();
        let old_status = app.search.jobs[JobKind::Status as usize].unwrap();

        app.filter.provider = Some(Provider::Codex);
        app.filters_changed();
        app.text = "새 검색".into();
        app.search_scope_changed();
        assert!(app.search.search_pending());
        assert!(app.search.due.is_some());
        assert!(!app.search.active(JobKind::Search));
        for (generation, kind) in [(old_query, JobKind::Search), (old_status, JobKind::Status)] {
            app.handle_search_event(Event::Finished {
                generation,
                kind,
                result: Err(SearchError::Index),
            });
        }
        assert_eq!(app.search.search_result, None);
        assert_eq!(app.search.coverage, None);
        app.change_view(View::Records);
        assert!(!app.search.search_pending());
        assert!(!app.search.active(JobKind::Status));
        Ok(())
    }
}
