use super::{MemoryApp, setup, theme::*};
use eframe::egui::{self, Label, ScrollArea, TextEdit, Ui};
use my_memory::{
    Source,
    runtime::{Command, Snapshot},
    sources::{self, FolderInspection, Probe, ProbeStatus},
};
use std::{
    path::{Path, PathBuf},
    sync::mpsc::{Receiver, TryRecvError},
};

#[derive(Default)]
pub(super) struct Registration {
    path: String,
    result: Option<anyhow::Result<FolderInspection>>,
    job: Option<Receiver<anyhow::Result<FolderInspection>>>,
    open: bool,
    registering: bool,
    reveal: bool,
}

impl Registration {
    pub(super) fn open_form(&mut self) {
        self.open = true;
        self.reveal = true;
    }

    fn inspect_path(
        &mut self,
        ctx: &egui::Context,
        path: PathBuf,
        archive: PathBuf,
        home: Option<PathBuf>,
    ) {
        self.result = None;
        match setup::spawn(ctx, move || {
            let archive = archive.canonicalize()?;
            sources::inspect_folder(&path, &archive, home.as_deref())
        }) {
            Ok(job) => self.job = Some(job),
            Err(_) => {
                self.result = Some(Err(anyhow::anyhow!(
                    "백그라운드 작업을 시작할 수 없습니다."
                )))
            }
        }
    }

    fn open_discovered(
        &mut self,
        ctx: &egui::Context,
        path: PathBuf,
        archive: &Path,
        home: Option<&Path>,
    ) {
        if self.registering || self.job.is_some() {
            return;
        }
        self.path = path.display().to_string();
        self.open_form();
        self.inspect_path(ctx, path, archive.to_owned(), home.map(Path::to_owned));
    }

    pub(super) fn finish(&mut self, result: Result<(), String>) {
        match result {
            Ok(()) => *self = Self::default(),
            Err(message) => {
                self.registering = false;
                self.result = Some(Err(anyhow::Error::msg(message)));
            }
        }
    }
}

impl MemoryApp {
    pub(super) fn connections(&mut self, ui: &mut Ui) {
        ScrollArea::vertical()
            .id_salt("connection_settings")
            .animated(!self.registration.reveal)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                if let Some(path) = self.setup.show(ui, self.snapshot.as_ref()) {
                    self.registration.open_discovered(
                        ui.ctx(),
                        path,
                        &self.data_dir,
                        self.setup.home(),
                    );
                }
                ui.add_space(14.);
                ui.horizontal(|ui| {
                    ui.label(semibold("기록 경로", 20.));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("직접 폴더 연결").clicked() {
                            self.registration.open = !self.registration.open;
                        }
                        if self
                            .snapshot
                            .as_ref()
                            .is_some_and(|s| !s.sources.is_empty())
                            && ui.button("다시 수집").clicked()
                        {
                            self.command(Command::Rescan);
                        }
                    });
                });
                ui.label(
                    egui::RichText::new(
                        "원본 파일은 읽기만 합니다. 수집한 대화는 로컬 보관소에 따로 남습니다.",
                    )
                    .color(SECONDARY),
                );
                if self.registration.open {
                    let form = ui.scope(|ui| self.registration_form(ui));
                    if std::mem::take(&mut self.registration.reveal) {
                        form.response.scroll_to_me_animation(
                            Some(egui::Align::Center),
                            egui::style::ScrollAnimation::none(),
                        );
                    }
                }
                self.connected_sources(ui);
                ui.add_space(14.);
                if let Some(command) = pending_requests(ui, self.snapshot.as_ref()) {
                    self.command(command);
                }
                ui.add_space(14.);
                card(PAPER, 16, 10).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    egui::CollapsingHeader::new(medium("읽기 전용 MCP 설정", 13.))
                        .show(ui, |ui| self.setup.manual(ui));
                });
            });
    }

    fn connected_sources(&mut self, ui: &mut Ui) {
        let mut command = None;
        if let Some(snap) = &self.snapshot {
            if snap.sources.is_empty() {
                card(PAPER, 16, 14).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(small("아직 연결된 기록 폴더가 없습니다."));
                });
            }
            for source in &snap.sources {
                if source_card(ui, snap, source) {
                    command = Some(Command::SetEnabled(source.id, !source.enabled));
                }
            }
        }
        if let Some(command) = command {
            self.command(command);
        }
    }

    fn registration_form(&mut self, ui: &mut Ui) {
        let form = &mut self.registration;
        if form.registering {
            ui.label(small("확인한 폴더를 연결하는 중…"));
            return;
        }
        if let Some(job) = &form.job {
            match job.try_recv() {
                Ok(result) => {
                    form.job = None;
                    form.result = Some(result);
                }
                Err(TryRecvError::Disconnected) => {
                    form.job = None;
                    form.result = Some(Err(anyhow::anyhow!(
                        "폴더 확인을 완료하지 못했습니다. 다시 시도하세요."
                    )));
                }
                Err(TryRecvError::Empty) => (),
            }
        }
        let mut command = None;
        card(PAPER, 16, 12).show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            if let Some(Ok(FolderInspection {
                report: probe,
                candidate: Some(candidate),
            })) = &form.result
            {
                ui.label(title("이 폴더의 기록을 보관할까요?"));
                show_probe(ui, probe);
                ui.label(small(
                    "이 폴더와 하위 폴더의 지원되는 JSONL 대화를 읽습니다.",
                ));
                let edit = ui
                    .horizontal_wrapped(|ui| {
                        if primary(ui, "이 폴더 연결").clicked() {
                            command = Some(Command::Register(candidate.clone()));
                        }
                        ui.button("수정").clicked()
                    })
                    .inner;
                if edit {
                    form.result = None;
                }
                return;
            }
            ui.label("기록 폴더");
            ui.add_enabled_ui(form.job.is_none(), |ui| {
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .add(
                            TextEdit::singleline(&mut form.path)
                                .font(egui::FontId::monospace(12.))
                                .id_salt("direct_source_path")
                                .hint_text("폴더의 절대 경로")
                                .desired_width((ui.available_width() - 120.).clamp(100., 600.)),
                        )
                        .changed()
                    {
                        form.result = None;
                    }
                    if ui.button("폴더 선택…").clicked()
                        && let Some(path) = rfd::FileDialog::new()
                            .set_title("기록 폴더 선택")
                            .pick_folder()
                    {
                        form.path = path.display().to_string();
                        form.result = None;
                    }
                });
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .add_enabled(!form.path.is_empty(), egui::Button::new("형식 확인"))
                        .clicked()
                    {
                        let path = PathBuf::from(&form.path);
                        if path.is_absolute() {
                            form.inspect_path(
                                ui.ctx(),
                                path,
                                self.data_dir.clone(),
                                self.setup.home().map(Path::to_owned),
                            );
                        } else {
                            form.result =
                                Some(Err(anyhow::anyhow!("기록 폴더의 절대 경로를 입력하세요.")));
                        }
                    }
                    if ui.button("취소").clicked() {
                        *form = Default::default();
                    }
                });
            });
            if form.job.is_some() {
                ui.label(small("기록 형식을 확인하는 중…"));
            }
            match &form.result {
                Some(Ok(inspection)) => show_probe(ui, &inspection.report),
                Some(Err(error)) => {
                    ui.add(Label::new(egui::RichText::new(error.to_string()).color(RED)).wrap());
                }
                None => (),
            }
        });
        if let Some(command) = command {
            form.result = None;
            form.registering = true;
            if let Err(error) = self.runtime.command(command) {
                form.finish(Err(error.to_string()));
            }
        }
    }
}

fn show_probe(ui: &mut Ui, probe: &Probe) {
    if let Some(detected) = probe.provider {
        ui.label(semibold(provider(detected), 13.));
    }
    setup::path_label(ui, &probe.path);
    let status = match probe.status {
        ProbeStatus::Verified => "지원 형식 확인",
        ProbeStatus::Empty => "확인할 기록이 없습니다.",
        ProbeStatus::Unknown => "지원 형식을 확인할 수 없습니다.",
        ProbeStatus::Ambiguous => "형식이 섞여 있습니다. 형식별 하위 폴더를 선택하세요.",
        ProbeStatus::Unreadable => "폴더를 읽을 수 없습니다. 권한과 심볼릭 링크를 확인하세요.",
        ProbeStatus::LimitReached => "확인 한도에 도달했습니다. 더 좁은 폴더를 선택하세요.",
    };
    ui.label(small(status));
    ui.label(small(format!(
        "발견 파일{} {}개 · 표본 {}개{}",
        if probe.status == ProbeStatus::LimitReached {
            " 최소"
        } else {
            ""
        },
        probe.files_seen,
        probe.sampled_files,
        if probe.partial_content {
            " · 파일 내용 일부 확인"
        } else {
            ""
        }
    )));
    if probe.status != ProbeStatus::Verified {
        for child in &probe.child_directories {
            setup::path_label(ui, child);
        }
    }
}

fn pending_requests(ui: &mut Ui, snapshot: Option<&Snapshot>) -> Option<Command> {
    ui.label(title("연결 요청"));
    let snapshot = snapshot?;
    let mut command = None;
    if snapshot.source_requests.is_empty() {
        ui.label(small("확인할 연결 요청이 없습니다."));
    }
    for error in &snapshot.setup_errors {
        ui.add(Label::new(egui::RichText::new(error).color(RED)).wrap());
    }
    for request in &snapshot.source_requests {
        card(PAPER, 16, 12).show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.label(semibold(provider(request.provider), 13.));
            setup::path_label(ui, &request.path);
            ui.label(small(
                "이 폴더와 하위 폴더의 지원되는 JSONL 대화를 읽습니다.",
            ));
            ui.horizontal_wrapped(|ui| {
                let accept = if primary(ui, "확인하고 연결").clicked() {
                    Some(true)
                } else if ui.button("거절").clicked() {
                    Some(false)
                } else {
                    None
                };
                if let Some(accept) = accept {
                    command = Some(Command::ReviewSourceRequest {
                        id: request.id.clone(),
                        accept,
                    });
                }
            });
        });
    }
    command
}

fn source_card(ui: &mut Ui, snap: &Snapshot, source: &Source) -> bool {
    let mut toggle = false;
    let watch_error = snap.watch_errors.get(&source.path);
    let (text, color) = if !source.enabled {
        ("일시정지", MUTED)
    } else if source.error.is_some() {
        ("수집 오류", RED)
    } else if watch_error.is_some() {
        ("변경 감지 확인 필요", RED)
    } else if snap.watching.contains(&source.path) {
        ("새 기록 대기 중", GREEN)
    } else {
        ("변경 감지 대기", MUTED)
    };
    let report = snap.reports.get(&source.id);
    let path = source.path.display().to_string();
    let mut details = egui::collapsing_header::CollapsingState::load_with_default_open(
        ui.ctx(),
        ui.make_persistent_id(("source_details", source.id)),
        false,
    );
    card(if color == RED { ERROR_BG } else { PAPER }, 16, 9).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.allocate_ui_with_layout(
            egui::vec2(ui.available_width(), 40.),
            egui::Layout::right_to_left(egui::Align::Center),
            |ui| {
                let action = if source.enabled {
                    "일시정지"
                } else {
                    "수집 재개"
                };
                toggle = ui.button(action).clicked();
                if ui
                    .button(if details.is_open() {
                        "상세 접기"
                    } else {
                        "상세"
                    })
                    .clicked()
                {
                    details.toggle(ui);
                }
                ui.label(medium(text, 12.).color(color));
                let path_width = ui.available_width();
                ui.allocate_ui_with_layout(
                    egui::vec2(path_width, 36.),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        ui.set_width(path_width);
                        ui.spacing_mut().item_spacing.y = 2.;
                        ui.add(Label::new(mono_medium(&path, 12.)).truncate())
                            .on_hover_text(&path);
                        ui.label(small(provider(source.provider)));
                    },
                );
            },
        );
        if report.is_some_and(|report| report.interrupted) {
            ui.colored_label(ORANGE, "수집 중단 · 완료한 파일까지 반영됨");
        }
        details.show_body_unindented(ui, |ui| {
            setup::path_label(ui, &source.path);
            ui.label(small(format!(
                "보관 세션 {}개 · 최근 수집 {}",
                source.session_count,
                source.last_success.as_deref().unwrap_or("없음")
            )));
            if let Some(report) = report {
                ui.label(small(format!(
                    "파일 {}개 확인 · {}개 읽음 · 새 발언 {}개 · 미완성 파일 {}개",
                    report.files_seen,
                    report.files_parsed,
                    report.messages_added,
                    report.pending_files
                )));
            }
        });
        if let Some(error) = &source.error {
            ui.add(Label::new(egui::RichText::new(error).color(RED)).wrap());
        }
        if let Some(error) = watch_error {
            ui.add(
                Label::new(egui::RichText::new(format!("변경 감지 · {error}")).color(RED)).wrap(),
            );
        }
    });
    toggle
}
