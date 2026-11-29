use super::theme::*;
use eframe::egui::{self, Label, ProgressBar, TextEdit, Ui};
use my_memory::{
    pinloom::{ImportPreview, ImportRecord, ImportReport},
    runtime::{Command, Runtime},
};
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

#[derive(Default)]
enum State {
    #[default]
    Idle,
    Inspecting(u64),
    Preview(u64, ImportPreview),
    Applying {
        token: u64,
        total: usize,
        progress: ImportReport,
        cancelled: Arc<AtomicBool>,
    },
    Cancelling(u64),
}

#[derive(Default)]
pub(super) struct ImportUi {
    path: String,
    selected_file: Option<PathBuf>,
    sequence: u64,
    state: State,
    error: Option<String>,
    last_report: Option<ImportReport>,
}

enum Action {
    Inspect,
    Apply,
    Cancel,
}

impl ImportUi {
    pub(super) fn inspected(&mut self, token: u64, result: Result<ImportPreview, String>) {
        if matches!(self.state, State::Inspecting(expected) if expected == token) {
            self.state = match result {
                Ok(preview) => State::Preview(token, preview),
                Err(error) => {
                    self.error = Some(format!("백업 검사 오류 · {error}"));
                    State::Idle
                }
            };
        }
    }

    pub(super) fn cancelled(&mut self, token: u64) {
        if matches!(self.state, State::Cancelling(expected) if expected == token) {
            self.state = State::Idle;
        }
    }

    pub(super) fn progress(&mut self, token: u64, report: ImportReport) {
        if let State::Applying {
            token: expected,
            progress,
            ..
        } = &mut self.state
            && *expected == token
        {
            *progress = report;
        }
    }

    pub(super) fn finished(&mut self, token: u64, report: ImportReport) -> bool {
        if matches!(self.state, State::Applying { token: expected, .. } if expected == token) {
            self.state = State::Idle;
            self.last_report = Some(report);
            true
        } else {
            false
        }
    }

    fn send(&mut self, runtime: &Runtime, command: Command, next: State) {
        match runtime.command(command) {
            Ok(()) => self.state = next,
            Err(error) => {
                self.error = Some(format!("가져오기 작업을 시작할 수 없습니다. · {error}"));
                self.state = State::Idle;
            }
        }
    }

    fn act(&mut self, runtime: &Runtime, action: Action) {
        match (action, &self.state) {
            (Action::Inspect, State::Idle) => {
                let path = self
                    .selected_file
                    .clone()
                    .unwrap_or_else(|| PathBuf::from(&self.path));
                if !path.is_absolute() {
                    self.error = Some("백업 파일의 절대 경로를 입력하세요.".into());
                    return;
                }
                self.sequence += 1;
                let token = self.sequence;
                self.error = None;
                self.send(
                    runtime,
                    Command::InspectPinloom { token, path },
                    State::Inspecting(token),
                );
            }
            (Action::Apply, State::Preview(token, preview)) => {
                let token = *token;
                let total = preview.import_sessions;
                let cancelled = Arc::new(AtomicBool::new(false));
                self.send(
                    runtime,
                    Command::ApplyPinloom {
                        token,
                        cancelled: cancelled.clone(),
                    },
                    State::Applying {
                        token,
                        total,
                        progress: ImportReport::default(),
                        cancelled,
                    },
                );
            }
            (Action::Cancel, State::Inspecting(token) | State::Preview(token, _)) => {
                let token = *token;
                self.send(
                    runtime,
                    Command::CancelPinloom { token },
                    State::Cancelling(token),
                );
            }
            (Action::Cancel, State::Applying { cancelled, .. }) => {
                cancelled.store(true, Ordering::Release);
            }
            _ => {}
        }
    }

    fn path_input(&mut self, ui: &mut Ui) -> Option<Action> {
        let input = ui.add(
            TextEdit::singleline(&mut self.path)
                .hint_text("백업 JSON 파일의 절대 경로")
                .desired_width(ui.available_width())
                .id_salt("pinloom_backup_path"),
        );
        if input.changed() {
            self.selected_file = None;
        }
        ui.horizontal_wrapped(|ui| {
            if ui.button("JSON 파일 선택…").clicked()
                && let Some(path) = rfd::FileDialog::new()
                    .set_title("Pinloom 백업 JSON 선택")
                    .add_filter("JSON", &["json"])
                    .pick_file()
            {
                self.path = path.display().to_string();
                self.selected_file = Some(path);
                self.error = None;
            }
            ui.add_enabled_ui(!self.path.trim().is_empty(), |ui| {
                primary(ui, "백업 검사")
                    .clicked()
                    .then_some(Action::Inspect)
            })
            .inner
        })
        .inner
    }

    fn operation(&mut self, ui: &mut Ui) -> Option<Action> {
        if matches!(self.state, State::Idle) {
            return self.path_input(ui);
        }
        ui.add(Label::new(small(&self.path)).wrap().selectable(true));

        match &self.state {
            State::Idle => None,
            State::Inspecting(_) => {
                ui.horizontal_wrapped(|ui| {
                    ui.spinner();
                    ui.label("백업 검사 중");
                    ui.button("취소").clicked().then_some(Action::Cancel)
                })
                .inner
            }
            State::Preview(_, preview) => show_preview(ui, preview),
            State::Applying {
                total,
                progress,
                cancelled,
                ..
            } => {
                ui.strong("백업 가져오는 중");
                ui.add(
                    ProgressBar::new(progress.sessions_completed as f32 / (*total).max(1) as f32)
                        .fill(ORANGE)
                        .text(format!("세션 {} / {}", progress.sessions_completed, total)),
                );
                ui.label(small(format!(
                    "새로 보관한 발언 {}개",
                    progress.messages_added
                )));
                if cancelled.load(Ordering::Acquire) {
                    ui.label("현재 세션 저장 후 중단하는 중");
                    None
                } else {
                    ui.button("취소").clicked().then_some(Action::Cancel)
                }
            }
            State::Cancelling(_) => {
                ui.label("검사 취소 중");
                None
            }
        }
    }

    pub(super) fn show(&mut self, ui: &mut Ui, runtime: &Runtime) {
        frame(PAPER, 12, 12)
            .stroke(egui::Stroke::new(1., BORDER))
            .corner_radius(5.)
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.label(title("Pinloom 백업 가져오기"));
                ui.add(
                    Label::new(small(
                        "Pinloom에서 내보낸 JSON 백업의 Claude Code·Codex 대화를 보관합니다.",
                    ))
                    .wrap(),
                );
                if let Some(action) = self.operation(ui) {
                    self.act(runtime, action);
                }
                if let Some(error) = &self.error {
                    ui.add(Label::new(egui::RichText::new(error).color(RED)).wrap());
                }
                if let Some(report) = &self.last_report {
                    ui.separator();
                    show_report(ui, report);
                }
            });
    }
}

fn show_preview(ui: &mut Ui, preview: &ImportPreview) -> Option<Action> {
    ui.strong("백업 미리보기");
    ui.add(Label::new(small(format!("내보낸 시각 {}", preview.exported_at))).wrap());
    ui.label(format!(
        "백업에 프로젝트 {}개 · 세션 {}개 · 발언 {}개",
        preview.projects, preview.sessions, preview.messages
    ));
    ui.label(format!(
        "가져올 세션 {}개 · 발언 {}개 · 핀 {}개 · 미러 발언 {}개",
        preview.import_sessions, preview.import_messages, preview.pins, preview.mirrored_messages
    ));
    ui.label(small(format!(
        "제외 · 지원하지 않는 도구의 세션 {}개 · 도구 호출 등 기타 역할의 발언 {}개 · 빈 발언 {}개",
        preview.unsupported_sessions, preview.excluded_role_messages, preview.empty_messages
    )));
    ui.label(small("확인하면 지금 검사한 내용만 가져옵니다. 확인 전에 파일이 바뀌어도 이 미리보기의 내용이 적용됩니다."));
    ui.horizontal_wrapped(|ui| {
        let apply = ui
            .add_enabled_ui(preview.import_sessions != 0, |ui| {
                primary(ui, "확인하고 가져오기").clicked()
            })
            .inner;
        if ui.button("취소").clicked() {
            Some(Action::Cancel)
        } else if apply {
            Some(Action::Apply)
        } else {
            None
        }
    })
    .inner
}

fn show_report(ui: &mut Ui, report: &ImportReport) {
    let (status, color) = if report.error.is_some() {
        ("가져오기 오류", RED)
    } else if report.interrupted {
        ("가져오기 중단", ORANGE)
    } else {
        ("가져오기 완료", GREEN)
    };
    ui.colored_label(color, status);
    ui.label(small(format!(
        "처리한 세션 {}개 · 새로 보관한 발언 {}개",
        report.sessions_completed, report.messages_added
    )));
    if let Some(error) = &report.error {
        ui.add(Label::new(small(error)).wrap());
    }
    if (report.interrupted || report.error.is_some()) && report.sessions_completed != 0 {
        ui.label(small(
            "처리한 세션은 보관되어 있습니다. 같은 백업을 검사해 다시 가져올 수 있습니다.",
        ));
    }
}

pub(super) fn show_history(ui: &mut Ui, imports: &[ImportRecord]) {
    ui.label(title("백업 가져오기 내역"));
    if imports.is_empty() {
        ui.label(small("가져온 백업이 없습니다."));
    }
    for record in imports {
        frame(CANVAS, 12, 11)
            .stroke(egui::Stroke::new(1., BORDER))
            .corner_radius(5.)
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.strong(format!("Pinloom · 보관 세션 {}개", record.sessions));
                ui.add(Label::new(small(format!("내보낸 시각 {}", record.exported_at))).wrap());
                ui.add(Label::new(small(format!("가져온 시각 {}", record.imported_at))).wrap());
            });
    }
}
