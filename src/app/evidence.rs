use super::{MemoryApp, search::ResultRow, semantic_search::error_text, theme::*};
use eframe::egui::{self, ComboBox, Ui};
use my_memory::search_service::{
    Command, EvidenceCandidate, EvidenceKind, EvidenceModel, EvidenceRequest, EvidenceResult,
    JobKind, MAX_EVIDENCE_CANDIDATES, MAX_EVIDENCE_EXCERPT_CHARS, SearchError,
};
use rustix::fs::{Mode, OFlags, open};
use std::{
    collections::BTreeSet,
    fs::File,
    io::{Read, Write},
    path::{Path, PathBuf},
};

const PREFERENCES_FILE: &str = "evidence-key-path.json";
const PREFERENCES_LIMIT: u64 = 65_536;

#[derive(Default)]
enum Verdict {
    #[default]
    Empty,
    Pending {
        model: EvidenceModel,
        query: String,
        candidates: Vec<EvidenceCandidate>,
    },
    Complete(EvidenceResult),
    Failed {
        error: SearchError,
        candidates: Vec<EvidenceCandidate>,
    },
}

pub(super) struct EvidenceUi {
    pub(super) expanded: bool,
    model: EvidenceModel,
    selected: Option<BTreeSet<String>>,
    preferences: PathBuf,
    credential_file: Option<PathBuf>,
    fallback_file: Option<PathBuf>,
    preference_error: bool,
    environment_key: bool,
    verdict: Verdict,
}

impl EvidenceUi {
    pub(super) fn new(data_dir: &Path, fallback_file: Option<PathBuf>) -> Self {
        let preferences = data_dir.join(PREFERENCES_FILE);
        let saved = load_preference(&preferences);
        Self {
            expanded: false,
            model: EvidenceModel::default(),
            selected: None,
            preferences,
            preference_error: saved.is_err(),
            credential_file: saved.ok().flatten(),
            fallback_file,
            environment_key: std::env::var("GEMINI_API_KEY").map_or_else(
                |e| matches!(e, std::env::VarError::NotUnicode(_)),
                |v| !v.trim().is_empty(),
            ),
            verdict: Verdict::Empty,
        }
    }

    pub(super) fn invalidate(&mut self) {
        self.verdict = Verdict::Empty;
    }

    pub(super) fn reset_selection(&mut self) {
        self.selected = None;
    }

    pub(super) fn begin(
        &mut self,
        model: EvidenceModel,
        query: String,
        candidates: Vec<EvidenceCandidate>,
    ) {
        self.verdict = Verdict::Pending {
            model,
            query,
            candidates,
        };
    }

    pub(super) fn candidates(&self) -> Option<&[EvidenceCandidate]> {
        match &self.verdict {
            Verdict::Empty => None,
            Verdict::Pending { candidates, .. } | Verdict::Failed { candidates, .. } => {
                Some(candidates)
            }
            Verdict::Complete(result) => Some(&result.candidates),
        }
    }

    pub(super) fn receive(&mut self, result: EvidenceResult) {
        if let Verdict::Pending {
            model,
            query,
            candidates,
        } = &self.verdict
            && *model == result.model
            && *query == result.query
            && *candidates == result.candidates
            && result.judgments.len() == candidates.len()
            && result
                .judgments
                .iter()
                .zip(candidates)
                .all(|(judgment, candidate)| judgment.id == candidate.id())
        {
            self.verdict = Verdict::Complete(result);
        } else {
            self.fail(SearchError::CloudResponse);
        }
    }

    pub(super) fn fail(&mut self, error: SearchError) {
        let candidates = match std::mem::take(&mut self.verdict) {
            Verdict::Pending { candidates, .. } | Verdict::Failed { candidates, .. } => candidates,
            Verdict::Complete(result) => result.candidates,
            Verdict::Empty => Vec::new(),
        };
        self.verdict = Verdict::Failed { error, candidates };
    }

    fn save_path(&mut self, path: Option<PathBuf>) {
        self.preference_error = save_preference(&self.preferences, path.as_deref()).is_err();
        if !self.preference_error {
            self.credential_file = path;
        }
    }

    pub(super) fn selection(&self, ids: impl Iterator<Item = String>) -> BTreeSet<String> {
        ids.filter(|id| {
            self.selected
                .as_ref()
                .is_none_or(|selected| selected.contains(id))
        })
        .take(MAX_EVIDENCE_CANDIDATES)
        .collect()
    }

    pub(super) fn set_selection(&mut self, selection: BTreeSet<String>) {
        self.selected = Some(selection);
    }
}

impl MemoryApp {
    pub(super) fn evidence_selection(&self) -> BTreeSet<String> {
        self.search
            .evidence
            .selection(self.result_rows().map(|row| row.message_id().to_owned()))
    }

    pub(super) fn evidence_candidates(
        &self,
        selection: &BTreeSet<String>,
    ) -> Vec<EvidenceCandidate> {
        self.result_rows()
            .filter(|row| selection.contains(row.message_id()))
            .map(ResultRow::candidate)
            .collect()
    }

    pub(super) fn reconcile_evidence_candidates(&mut self) {
        let Some(previous) = self.search.evidence.candidates() else {
            return;
        };
        let current = self.evidence_candidates(&self.evidence_selection());
        if previous.len() != current.len()
            || !previous
                .iter()
                .zip(current)
                .all(|(old, new)| old.has_same_transmitted_content(&new))
        {
            self.search.invalidate_evidence();
        }
    }

    pub(super) fn evidence_controls(&mut self, ui: &mut Ui, selection: &BTreeSet<String>) {
        let busy = self.search.active(JobKind::Evidence);
        let available = self.search.available();
        let evidence = &mut self.search.evidence;
        if ui
            .selectable_label(evidence.expanded, "Google 근거 확인")
            .clicked()
        {
            evidence.expanded = !evidence.expanded;
        }
        if !evidence.expanded {
            return;
        }
        if !available {
            ui.colored_label(
                RED,
                "근거 확인 작업자를 시작하지 못했습니다. 앱을 다시 열어 시도하세요.",
            );
            return;
        }

        let count = selection.len();
        ui.label(small(format!(
            "선택한 결과 {count}개 (최대 {MAX_EVIDENCE_CANDIDATES}개). Google에 검색어와 각 후보의 발췌(최대 {MAX_EVIDENCE_EXCERPT_CHARS}자), 도구·역할·날짜·프로젝트 경로·발언 ID에서 만든 후보 해시를 보냅니다."
        )));
        ui.horizontal_wrapped(|ui| {
            ui.label(small(
                "무료 사용량에서는 Google이 입력과 응답을 제품 개선에 이용할 수 있습니다.",
            ));
            ui.hyperlink_to(
                "Google 데이터 사용 약관",
                "https://aistudio.google.com/docs/terms#data-use-unpaid",
            );
        });
        let previous_model = evidence.model;
        ui.horizontal_wrapped(|ui| {
            ui.add_enabled_ui(!busy, |ui| {
                ComboBox::from_id_salt("evidence_model")
                    .selected_text(model_label(evidence.model))
                    .show_ui(ui, |ui| {
                        for model in [EvidenceModel::Decision, EvidenceModel::FlashLite] {
                            ui.selectable_value(&mut evidence.model, model, model_label(model));
                        }
                    });
                if evidence.environment_key {
                    ui.label(small("환경 변수의 Gemini 키 사용 중"));
                } else {
                    if let Some(file) = evidence
                        .credential_file
                        .as_ref()
                        .or(evidence.fallback_file.as_ref())
                    {
                        ui.label(small(
                            file.file_name()
                                .unwrap_or(file.as_os_str())
                                .to_string_lossy(),
                        ))
                        .on_hover_text(file.display().to_string());
                    }
                    if ui.button(".env 파일 연결").clicked()
                        && let Some(path) = rfd::FileDialog::new()
                            .set_title("Gemini API 키가 있는 .env 파일 선택 (⌘⇧.로 숨김 파일 표시)")
                            .pick_file()
                    {
                        evidence.save_path(Some(path));
                        evidence.invalidate();
                    }
                    if evidence.credential_file.is_some() && ui.small_button("연결 해제").clicked()
                    {
                        evidence.save_path(None);
                        evidence.invalidate();
                    }
                }
            });
        });
        if evidence.model != previous_model {
            evidence.invalidate();
        }
        if evidence.preference_error {
            ui.colored_label(
                RED,
                ".env 경로 설정을 읽거나 저장하지 못했습니다. 보관소의 파일 권한을 확인하세요.",
            );
        }
        let has_credential = evidence.environment_key
            || evidence.credential_file.is_some()
            || evidence.fallback_file.is_some();
        let mut open = None;
        let mut run = false;
        let mut cancel = false;
        ui.horizontal_wrapped(|ui| {
            if busy {
                let pending = match evidence.verdict {
                    Verdict::Pending { ref candidates, .. } => candidates.len(),
                    _ => count,
                };
                ui.label(small(format!("후보 {pending}개 확인 중")));
                cancel = ui.button("근거 확인 취소").clicked();
            } else {
                run = ui
                    .add_enabled(count != 0 && has_credential, egui::Button::new("근거 확인"))
                    .clicked();
                if !has_credential {
                    ui.label(small(
                        "근거 확인을 사용하려면 Gemini 키가 있는 .env 파일을 연결하세요.",
                    ));
                }
            }
        });
        match &evidence.verdict {
            Verdict::Failed { error, .. } => {
                ui.colored_label(
                    if *error == SearchError::Cancelled {
                        MUTED
                    } else {
                        RED
                    },
                    error_text(*error),
                );
            }
            Verdict::Complete(result) => {
                ui.label(small(format!(
                    "AI 해석 · {} · 후보 {}개 · {}",
                    model_label(result.model),
                    result.candidates.len(),
                    if result.answerable {
                        format!("근거 있음 · {}", relation(result.kind))
                    } else {
                        "근거 부족".to_owned()
                    },
                )));
                ui.horizontal_wrapped(|ui| {
                    for (index, (candidate, judgment)) in
                        result.candidates.iter().zip(&result.judgments).enumerate()
                    {
                        ui.push_id(index, |ui| {
                            if ui
                                .small_button(format!(
                                    "원문 {} · {} · {:.1}/3",
                                    index + 1,
                                    relation(judgment.kind),
                                    judgment.score
                                ))
                                .on_hover_text(&candidate.excerpt)
                                .clicked()
                            {
                                open = Some(candidate.clone());
                            }
                        });
                    }
                });
            }
            _ => {}
        }
        if let Some(candidate) = open {
            self.open_source(
                candidate.session,
                candidate.sequence,
                Some((candidate.message_id, candidate.byte_range)),
            );
        }
        if cancel {
            self.search.cancel(JobKind::Evidence);
        }
        if run {
            self.request_evidence(selection);
        }
        ui.separator();
    }

    fn request_evidence(&mut self, selection: &BTreeSet<String>) {
        if self.search.active(JobKind::Evidence) {
            return;
        }
        let candidates = self.evidence_candidates(selection);
        if candidates.is_empty() || candidates.len() > MAX_EVIDENCE_CANDIDATES {
            return;
        }
        let model = self.search.evidence.model;
        let query = self.text.trim().to_owned();
        let credential_file = self.search.evidence.credential_file.clone();
        let submitted = self.search.submit(Command::Evidence(EvidenceRequest {
            model,
            query: query.clone(),
            candidates: candidates.clone(),
            credential_file,
        }));
        self.search.evidence.begin(model, query, candidates);
        if !submitted {
            self.search.evidence.fail(SearchError::CloudTransport);
        }
    }
}

fn model_label(model: EvidenceModel) -> &'static str {
    match model {
        EvidenceModel::Decision => "Gemini Decision 1",
        EvidenceModel::FlashLite => "Gemini 3.5 Flash-Lite",
    }
}

fn relation(kind: EvidenceKind) -> &'static str {
    match kind {
        EvidenceKind::Decision => "확정",
        EvidenceKind::Proposal => "제안",
        EvidenceKind::Superseded => "대체됨",
        EvidenceKind::Unresolved => "미해결",
        EvidenceKind::Irrelevant => "관련 없음",
    }
}

fn load_preference(path: &Path) -> anyhow::Result<Option<PathBuf>> {
    let fd = match open(
        path,
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK,
        Mode::empty(),
    ) {
        Ok(fd) => fd,
        Err(error) if error == rustix::io::Errno::NOENT => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let file = File::from(fd);
    anyhow::ensure!(file.metadata()?.is_file(), "Invalid evidence settings file");
    let mut bytes = Vec::new();
    file.take(PREFERENCES_LIMIT + 1).read_to_end(&mut bytes)?;
    anyhow::ensure!(
        bytes.len() as u64 <= PREFERENCES_LIMIT,
        "Evidence settings file is too large"
    );
    Ok(serde_json::from_slice(&bytes)?)
}

fn save_preference(path: &Path, selected: Option<&Path>) -> anyhow::Result<()> {
    let _ = load_preference(path)?;
    let directory = path
        .parent()
        .ok_or_else(|| anyhow::anyhow!("Missing evidence settings directory"))?;
    let mut staged = tempfile::NamedTempFile::new_in(directory)?;
    serde_json::to_writer(staged.as_file_mut(), &selected)?;
    staged.write_all(b"\n")?;
    staged.as_file().sync_all()?;
    staged.persist(path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saves_only_the_path_and_never_reads_the_selected_file() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let prefs = dir.path().join(PREFERENCES_FILE);
        let selected = dir.path().join(".env");
        std::fs::write(&selected, "GEMINI_API_KEY=synthetic-key-do-not-store")?;
        save_preference(&prefs, Some(&selected))?;
        assert_eq!(
            load_preference(&prefs)?.as_deref(),
            Some(selected.as_path())
        );
        assert!(!std::fs::read_to_string(&prefs)?.contains("synthetic-key"));
        save_preference(&prefs, None)?;
        assert_eq!(load_preference(&prefs)?, None);
        assert!(selected.exists());
        Ok(())
    }
}
