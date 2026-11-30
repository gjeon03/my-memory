use super::theme::*;
use eframe::egui::{self, Button, Label, Ui};
use my_memory::bootstrap::{read_only_entry, read_only_json};
use std::path::{Path, PathBuf};

#[derive(Default)]
pub(super) struct McpConnection {
    command: Option<PathBuf>,
    config: Option<String>,
}

impl McpConnection {
    pub(super) fn inspect(command: Option<PathBuf>, data_dir: &Path) -> Self {
        let config = command
            .as_deref()
            .and_then(|command| read_only_entry(command, data_dir).ok())
            .map(|entry| read_only_json(&entry));
        Self { command, config }
    }

    pub(super) fn show(&self, ui: &mut Ui) {
        frame(PAPER, 12, 12)
            .stroke(egui::Stroke::new(1., BORDER))
            .corner_radius(5.)
            .show(ui, |ui| {
                ui.label(title("읽기 전용 MCP 설정"));
                ui.label(
                    "연결한 AI 클라이언트가 보관소에서 검색하고 조회한 원문을 받을 수 있습니다.",
                );
                if let Some(command) = &self.command {
                    ui.add(
                        Label::new(small(command.display().to_string()))
                            .wrap()
                            .selectable(true),
                    );
                }
                if let Some(config) = &self.config {
                    if ui.button("설정 복사").clicked() {
                        ui.ctx().copy_text(config.clone());
                    }
                    ui.label(small(
                        "JSON 설정에서 my-memory 항목을 병합한 뒤 MCP를 다시 연결하세요.",
                    ));
                } else {
                    ui.add_enabled(false, Button::new("설정 복사"));
                    ui.label(small(
                        "앱과 같은 폴더에 my-memory-mcp 실행 파일이 필요합니다.",
                    ));
                }
            });
    }
}
