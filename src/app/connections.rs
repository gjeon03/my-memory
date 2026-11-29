use super::{MemoryApp, pinloom_import, theme::*};
use eframe::egui::{self, Label, ScrollArea, TextEdit, Ui};
use my_memory::{Provider, runtime::Command};
use std::path::PathBuf;

#[derive(Default)]
pub(super) struct Registration {
    tool: Option<Provider>,
    path: String,
    confirm: Option<(Provider, PathBuf)>,
    open: bool,
}

impl MemoryApp {
    pub(super) fn connections(&mut self, ui: &mut Ui) {
        ScrollArea::vertical().id_salt("connection_settings").auto_shrink([false,false]).show(ui, |ui| {
            ui.set_max_width(ui.available_width().min(940.));
            ui.horizontal_wrapped(|ui| {
                ui.label(title("연결"));
                if primary(ui, "기록 폴더 추가").clicked() { self.registration.open = true; }
                if ui.button("다시 수집").clicked() { self.command(Command::Rescan); }
            });
            ui.add_space(3.);
            ui.label(small("등록한 폴더의 대화를 로컬에 보관합니다. 창을 닫으면 수집이 종료됩니다."));
            ui.separator();
            if self.registration.open { self.registration_form(ui); }
            let mut toggle = None;
            if let Some(snap) = &self.snapshot {
                if snap.sources.is_empty() { ui.label("아직 연결된 기록 폴더가 없습니다."); }
                for s in &snap.sources {
                    frame(CANVAS, 12, 11).stroke(egui::Stroke::new(1.,BORDER)).corner_radius(5.).show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        ui.horizontal_wrapped(|ui| {
                            ui.strong(provider(s.provider));
                            let watch_error = snap.watch_errors.get(&s.path);
                            let (text, color) = if !s.enabled { ("일시정지", MUTED) } else if s.error.is_some() { ("수집 오류", RED) } else if watch_error.is_some() { ("변경 감지 확인 필요", RED) } else { ("변경 감지 중", GREEN) };
                            ui.colored_label(color,text);
                            let label = if s.enabled { "일시정지" } else { "수집 재개" };
                            if ui.small_button(label).clicked() { toggle = Some((s.id, !s.enabled)); }
                        });
                        ui.add(Label::new(s.path.display().to_string()).wrap().selectable(true));
                        ui.label(small(format!("보관 세션 {}개 · 최근 수집 {}", s.session_count, s.last_success.as_deref().unwrap_or("없음"))));
                        if let Some(report) = snap.reports.get(&s.id) {
                            if report.interrupted { ui.colored_label(ORANGE, "수집 중단 · 완료한 파일까지 반영됨"); }
                            ui.label(small(format!("파일 {}개 확인 · {}개 읽음 · 새 발언 {}개 · 미완성 파일 {}개",report.files_seen,report.files_parsed,report.messages_added,report.pending_files)));
                        }
                        if let Some(err) = &s.error { ui.colored_label(RED,err); }
                        if let Some(err) = snap.watch_errors.get(&s.path) { ui.colored_label(RED, format!("변경 감지 · {err}")); }
                    });
                }
            }
            if let Some((id,enabled)) = toggle { self.command(Command::SetEnabled(id,enabled)); }
            ui.add_space(10.);
            self.pinloom_import.show(ui, &self.runtime);
            if let Some(snapshot) = &self.snapshot {
                ui.add_space(4.);
                pinloom_import::show_history(ui, &snapshot.pinloom_imports);
            }
            ui.add_space(10.);
            self.mcp_connection.show(ui);
        });
    }
    fn registration_form(&mut self, ui: &mut Ui) {
        let form = &mut self.registration;
        let mut cmd = None;
        frame(CANVAS, 12, 12).corner_radius(5.).show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            if let Some((tool, path)) = form.confirm.clone() {
                ui.strong("이 폴더의 기록을 보관할까요?");
                ui.label(provider(tool));
                ui.add(Label::new(path.display().to_string()).wrap());
                ui.label(small(
                    "이 폴더와 하위 폴더의 지원되는 JSONL 대화를 읽습니다.",
                ));
                ui.horizontal(|ui| {
                    if primary(ui, "확인하고 연결").clicked() {
                        cmd = Some(Command::Register(tool, path));
                    }
                    if ui.button("수정").clicked() {
                        form.confirm = None;
                    }
                });
            } else {
                let tool = form.tool.get_or_insert(Provider::Claude);
                ui.horizontal(|ui| {
                    ui.label("도구");
                    ui.selectable_value(tool, Provider::Claude, "Claude Code");
                    ui.selectable_value(tool, Provider::Codex, "Codex");
                });
                let selected_tool = *tool;
                ui.label("기록 폴더");
                ui.horizontal(|ui| {
                    ui.add(
                        TextEdit::singleline(&mut form.path)
                            .hint_text("폴더의 절대 경로")
                            .desired_width((ui.available_width() - 120.).clamp(100., 600.)),
                    );
                    if ui.button("폴더 선택…").clicked()
                        && let Some(path) = rfd::FileDialog::new()
                            .set_title("기록 폴더 선택")
                            .pick_folder()
                    {
                        form.path = path.display().to_string();
                    }
                });
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(!form.path.is_empty(), egui::Button::new("연결 검토"))
                        .clicked()
                    {
                        let path = PathBuf::from(&form.path);
                        if path.is_absolute() {
                            form.confirm = Some((selected_tool, path));
                        } else {
                            self.error = Some("기록 폴더의 절대 경로를 입력하세요.".into());
                        }
                    }
                    if ui.button("취소").clicked() {
                        *form = Default::default();
                    }
                });
            }
        });
        if let Some(cmd) = cmd {
            *form = Default::default();
            self.command(cmd);
        }
        ui.separator();
    }
}
