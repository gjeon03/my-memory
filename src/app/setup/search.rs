use super::{Outcome, SetupUi, path_label};
use crate::app::theme::*;
use eframe::egui::{Button, CollapsingHeader, Ui};
use my_memory::{
    bootstrap,
    runtime::Snapshot,
    sources::{
        self, ProbeStatus, SearchIssueKind, SearchReport, SearchRootKind, UnsupportedFormat,
    },
};
use std::path::{Path, PathBuf};

#[derive(Default)]
pub(super) struct SearchUi {
    extended: bool,
    pub(super) running: bool,
    pub(super) report: Option<SearchReport>,
    narrowed: Option<PathBuf>,
    pub(super) mcp_scope_changed: bool,
}

impl SearchUi {
    pub(super) fn reset_scope(&mut self) {
        self.report = None;
        self.narrowed = None;
    }
}

enum Action {
    Connect(PathBuf),
    Narrow(PathBuf),
    Include(PathBuf),
}

impl SetupUi {
    fn request_search(&mut self, ui: &Ui) {
        if self.progress.is_some() {
            return;
        }
        let paths = self.paths.clone();
        let narrowed = self.search.narrowed.clone();
        let extended = self.search.extended;
        self.error = None;
        self.search.report = None;
        self.launch(ui.ctx(), move || {
            let result = (|| {
                let archive = paths.archive.canonicalize()?;
                let home = paths.home.is_absolute().then_some(paths.home.as_path());
                let excluded = paths.excluded.iter().cloned().collect::<Vec<_>>();
                let scope = match narrowed {
                    Some(path) => {
                        bootstrap::search_roots(&[], &[path], &excluded, &archive, home, false)?
                    }
                    None => bootstrap::search_roots(
                        &paths.default_roots(),
                        &paths.extra_roots(),
                        &excluded,
                        &archive,
                        home,
                        extended,
                    )?,
                };
                sources::search_sources(&scope, &archive, home)
            })();
            Outcome::Searched(result)
        });
        self.search.running = self.progress.is_some();
    }

    pub(super) fn show_search(
        &mut self,
        ui: &mut Ui,
        snapshot: Option<&Snapshot>,
    ) -> Option<PathBuf> {
        ui.add_space(4.);
        let mut action = None;
        card(PAPER, 16, 12).show(ui, |ui| {
            ui.set_width(ui.available_width());
            let available = self.progress.is_none();
            ui.add_enabled_ui(available, |ui| {
                ui.horizontal_wrapped(|ui| {
                    let label = if self.search.report.is_some() { "다시 탐색" } else { "기록 찾기" };
                    if primary(ui, label).clicked() {
                        self.request_search(ui);
                    }
                    if ui.checkbox(&mut self.search.extended, "앱 데이터 폴더도 탐색").changed() {
                        self.search.reset_scope();
                    }
                    if self.search.narrowed.is_some() && ui.button("기본 탐색 범위로 돌아가기").clicked() {
                        self.search.narrowed = None;
                        self.request_search(ui);
                    }
                    if ui.add_enabled(self.paths.extra.len() < 125, Button::new("탐색 폴더 선택…")).clicked()
                        && let Some(path) = rfd::FileDialog::new().set_title("탐색 폴더 선택").pick_folder()
                        && self.include_search_path(&path)
                    {
                        self.search.narrowed = None;
                        self.request_search(ui);
                    }
                });
            });
            if let Some(path) = &self.search.narrowed {
                path_label(ui, path);
            } else {
                ui.label(small(if self.search.extended {
                    "기본·추가 폴더와 홈의 숨김 앱 폴더, Library/Application Support의 개별 앱 폴더를 탐색합니다."
                } else {
                    "Claude Code와 Codex의 기본 기록 폴더 및 직접 추가한 폴더를 탐색합니다."
                }));
            }
            if self.search.running {
                ui.label(small("기록을 찾는 중…"));
            }
            if self.search.mcp_scope_changed {
                ui.label(small("MCP에 새 범위를 적용하려면 AI로 설정하기에서 설치 미리보기를 검토·적용하고 클라이언트를 다시 연결하세요."));
            }
            if let Some(report) = &self.search.report {
                let planned_roots = self.paths.default_roots().into_iter()
                    .filter(|path| !self.paths.excluded.contains(path))
                    .chain(self.paths.extra_roots()).collect::<Vec<_>>();
                action = show_report(ui, report, snapshot, &planned_roots, available, self.paths.extra.len() < 125);
            }
        });
        match action {
            Some(Action::Connect(path)) => Some(path),
            Some(Action::Narrow(path)) => {
                self.search.narrowed = Some(path);
                self.request_search(ui);
                None
            }
            Some(Action::Include(path)) => {
                self.include_search_path(&path);
                None
            }
            None => None,
        }
    }

    fn include_search_path(&mut self, path: &Path) -> bool {
        let Some(path) = path.to_str() else {
            self.error = Some("UTF-8로 표시할 수 있는 탐색 폴더를 선택하세요.".into());
            return false;
        };
        if self.paths.extra.len() >= 125 || self.paths.extra.iter().any(|item| item == path) {
            return false;
        }
        self.paths.extra.push(path.into());
        self.search.mcp_scope_changed = true;
        self.invalidate();
        true
    }
}

fn show_report(
    ui: &mut Ui,
    report: &SearchReport,
    snapshot: Option<&Snapshot>,
    planned_roots: &[PathBuf],
    available: bool,
    can_add: bool,
) -> Option<Action> {
    ui.separator();
    if report.incomplete {
        ui.label(semibold("일부 범위만 확인했습니다.", 13.));
    } else if report
        .candidates
        .iter()
        .all(|item| item.probe.status == ProbeStatus::Empty)
    {
        ui.label(small("선택한 범위에서 기록 후보를 찾지 못했습니다."));
    }
    if report.results_truncated {
        ui.label(small(
            "표시 한도에 도달했습니다. 탐색 폴더를 좁혀 다시 시도하세요.",
        ));
    }

    let mut action = None;
    for item in &report.candidates {
        let probe = &item.probe;
        if probe.status == ProbeStatus::Empty && item.origin != SearchRootKind::Default {
            continue;
        }
        ui.add_space(4.);
        let connected = snapshot
            .is_some_and(|snap| snap.sources.iter().any(|source| source.path == probe.path));
        let status = if connected {
            "이미 연결됨"
        } else if let Some(format) = item.unsupported_format {
            match format {
                UnsupportedFormat::Database => "미지원 데이터베이스 후보",
                UnsupportedFormat::Json => "미지원 JSON 후보",
            }
        } else {
            match probe.status {
                ProbeStatus::Verified => "지원 형식 확인",
                ProbeStatus::Empty => "기록 없음",
                ProbeStatus::Unknown => "지원 형식 미확인",
                ProbeStatus::Ambiguous => "여러 기록 형식",
                ProbeStatus::Unreadable => "읽기 불가",
                ProbeStatus::LimitReached => "확인 한도에 도달함",
            }
        };
        ui.horizontal_wrapped(|ui| {
            ui.label(semibold(status, 13.));
            ui.label(small(match item.origin {
                SearchRootKind::Default => "기본 폴더",
                SearchRootKind::Explicit => "선택한 폴더",
                SearchRootKind::App => "앱 데이터",
            }));
            if let Some(detected) = probe.provider {
                ui.label(small(provider(detected)));
            }
        });
        path_label(ui, &probe.path);
        if item.unsupported_format.is_some() {
            ui.label(small(
                "파일 이름으로 찾은 후보입니다. 읽을 수 있는 어댑터가 없습니다.",
            ));
        } else if probe.partial_content {
            ui.label(small("파일 내용 일부 확인"));
        }
        ui.add_enabled_ui(available, |ui| {
            if probe.status == ProbeStatus::Verified {
                ui.horizontal_wrapped(|ui| {
                    if !connected && ui.button("연결 확인").clicked() {
                        action = Some(Action::Connect(probe.path.clone()));
                    }
                    if !planned_roots.contains(&probe.path)
                        && ui
                            .add_enabled(can_add, Button::new("MCP 범위에 추가"))
                            .clicked()
                    {
                        action = Some(Action::Include(probe.path.clone()));
                    }
                });
            }
            if item.unsupported_format.is_none()
                && matches!(
                    probe.status,
                    ProbeStatus::LimitReached | ProbeStatus::Ambiguous | ProbeStatus::Unknown
                )
                && (probe.drilldown_truncated || probe.child_directories.is_empty())
                && ui.small_button("이 폴더에서 범위 선택…").clicked()
                && let Some(path) = rfd::FileDialog::new()
                    .set_title("하위 탐색 폴더 선택")
                    .set_directory(&probe.path)
                    .pick_folder()
                && path.starts_with(&probe.path)
            {
                action = Some(Action::Narrow(path));
            }
            for child in &probe.child_directories {
                ui.horizontal_wrapped(|ui| {
                    if ui.small_button("하위 폴더 탐색").clicked() {
                        action = Some(Action::Narrow(child.clone()));
                    }
                    path_label(ui, child);
                });
            }
        });
    }

    CollapsingHeader::new("탐색 범위 및 상세 상태").show(ui, |ui| {
        for root in &report.roots {
            path_label(ui, &root.path);
        }
        for issue in &report.issues {
            ui.label(small(match issue.kind {
                SearchIssueKind::Missing => "폴더 없음",
                SearchIssueKind::Unreadable => "폴더를 읽을 수 없음",
                SearchIssueKind::RootChanged => "탐색 경로가 변경됨",
                SearchIssueKind::RootLimit => "탐색 범위 128곳 한도",
                SearchIssueKind::DirectoryLimit => "하위 폴더 수 한도",
                SearchIssueKind::EntryLimit => "탐색 항목 수 한도",
                SearchIssueKind::DepthLimit => "하위 폴더 깊이 한도",
                SearchIssueKind::ValidationLimit => "형식 확인 한도",
                SearchIssueKind::ResultLimit => "결과 수 한도",
            }));
            path_label(ui, &issue.path);
        }
    });
    action
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::synthetic_connection_app;

    #[test]
    fn scope_change_clears_a_narrowed_search() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let base = temp.path().canonicalize()?;
        let ctx = eframe::egui::Context::default();
        let mut app = synthetic_connection_app(&ctx, &base)?;
        let excluded = base.join("home/.claude/projects");
        let setup = &mut app.setup;
        setup.search.narrowed = Some(excluded.join("fixture"));
        setup.search.report = Some(SearchReport::default());
        setup.paths.excluded.insert(excluded);
        setup.scope_changed();
        assert!(setup.search.narrowed.is_none());
        assert!(setup.search.report.is_none());
        assert!(setup.search.mcp_scope_changed);
        Ok(())
    }
}
