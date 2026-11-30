use super::{MemoryApp, setup, theme::*};
use eframe::egui::{self, Label, ScrollArea, TextEdit, Ui};
use my_memory::{
    Source,
    runtime::{Command, Snapshot},
    sources::{self, FolderInspection, Probe, ProbeStatus},
};
use std::{
    path::PathBuf,
    sync::mpsc::{Receiver, TryRecvError},
};

#[derive(Default)]
pub(super) struct Registration {
    path: String,
    result: Option<anyhow::Result<FolderInspection>>,
    job: Option<Receiver<anyhow::Result<FolderInspection>>>,
    open: bool,
    registering: bool,
}

impl Registration {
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
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.set_max_width(ui.available_width().min(940.));
                ui.label(title("연결"));
                self.setup.show(ui);
                ui.separator();
                if let Some(command) = pending_requests(ui, self.snapshot.as_ref()) {
                    self.command(command);
                }
                ui.separator();
                self.connected_sources(ui);
                ui.separator();
                ui.horizontal_wrapped(|ui| {
                    if ui.button("직접 폴더 연결").clicked() {
                        self.registration.open = !self.registration.open;
                    }
                    if self.registration.open {
                        ui.label(small("폴더를 확인해 지원되는 기록 형식을 찾습니다."));
                    }
                });
                if self.registration.open {
                    self.registration_form(ui);
                }
                ui.separator();
                self.setup.manual(ui);
            });
    }

    fn connected_sources(&mut self, ui: &mut Ui) {
        ui.horizontal_wrapped(|ui| {
            ui.label(title("연결된 기록"));
            if ui.button("다시 수집").clicked() {
                self.command(Command::Rescan);
            }
        });
        ui.label(small(
            "등록한 폴더의 대화를 로컬에 보관합니다. 창을 닫으면 수집이 종료됩니다.",
        ));
        let mut command = None;
        if let Some(snap) = &self.snapshot {
            if snap.sources.is_empty() {
                ui.label("아직 연결된 기록 폴더가 없습니다.");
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
        frame(CANVAS, 12, 12).corner_radius(5.).show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            if let Some(Ok(FolderInspection {
                report: probe,
                candidate: Some(candidate),
            })) = &form.result
            {
                ui.strong("이 폴더의 기록을 보관할까요?");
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
                            let archive = self.data_dir.clone();
                            let home = self.setup.home().map(|home| home.to_owned());
                            form.result = None;
                            match setup::spawn(ui.ctx(), move || {
                                let archive = archive.canonicalize()?;
                                sources::inspect_folder(&path, &archive, home.as_deref())
                            }) {
                                Ok(job) => form.job = Some(job),
                                Err(_) => {
                                    form.result = Some(Err(anyhow::anyhow!(
                                        "백그라운드 작업을 시작할 수 없습니다."
                                    )))
                                }
                            }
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
        ui.strong(provider(detected));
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
        ui.label("확인할 연결 요청이 없습니다.");
    }
    for error in &snapshot.setup_errors {
        ui.add(Label::new(egui::RichText::new(error).color(RED)).wrap());
    }
    for request in &snapshot.source_requests {
        frame(CANVAS, 12, 11)
            .stroke(egui::Stroke::new(1., BORDER))
            .corner_radius(5.)
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.strong(provider(request.provider));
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
    frame(CANVAS, 12, 11)
        .stroke(egui::Stroke::new(1., BORDER))
        .corner_radius(5.)
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            let watch_error = snap.watch_errors.get(&source.path);
            ui.horizontal_wrapped(|ui| {
                ui.strong(provider(source.provider));
                let (text, color) = if !source.enabled {
                    ("일시정지", MUTED)
                } else if source.error.is_some() {
                    ("수집 오류", RED)
                } else if watch_error.is_some() {
                    ("변경 감지 확인 필요", RED)
                } else {
                    ("변경 감지 중", GREEN)
                };
                ui.colored_label(color, text);
                let label = if source.enabled {
                    "일시정지"
                } else {
                    "수집 재개"
                };
                toggle = ui.small_button(label).clicked();
            });
            ui.add(
                Label::new(source.path.display().to_string())
                    .wrap()
                    .selectable(true),
            );
            ui.label(small(format!(
                "보관 세션 {}개 · 최근 수집 {}",
                source.session_count,
                source.last_success.as_deref().unwrap_or("없음")
            )));
            if let Some(report) = snap.reports.get(&source.id) {
                if report.interrupted {
                    ui.colored_label(ORANGE, "수집 중단 · 완료한 파일까지 반영됨");
                }
                ui.label(small(format!(
                    "파일 {}개 확인 · {}개 읽음 · 새 발언 {}개 · 미완성 파일 {}개",
                    report.files_seen,
                    report.files_parsed,
                    report.messages_added,
                    report.pending_files
                )));
            }
            if let Some(error) = &source.error {
                ui.add(Label::new(egui::RichText::new(error).color(RED)).wrap());
            }
            if let Some(error) = watch_error {
                ui.add(
                    Label::new(egui::RichText::new(format!("변경 감지 · {error}")).color(RED))
                        .wrap(),
                );
            }
        });
    toggle
}
