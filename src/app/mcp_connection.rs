use super::theme::*;
use eframe::egui::{self, Button, Label, Ui};
use rustix::fs::{Access, AtFlags, CWD, accessat};
use serde_json::json;
use std::{
    fs,
    path::{Path, PathBuf},
};

const BINARY: &str = "my-memory-mcp";

pub(super) struct McpConnection {
    command: Option<PathBuf>,
    data_dir: Option<PathBuf>,
}

impl McpConnection {
    pub(super) fn new(data_dir: &Path) -> Self {
        Self {
            command: std::env::current_exe()
                .ok()
                .as_deref()
                .and_then(Path::parent)
                .map(|dir| dir.join(BINARY)),
            data_dir: data_dir.canonicalize().ok(),
        }
    }

    fn setup_json(&self) -> Option<String> {
        let command = self.command.as_deref()?.to_str()?;
        let data_dir = self.data_dir.as_deref()?.to_str()?;
        if !Path::new(command).is_absolute() || !Path::new(data_dir).is_absolute() {
            return None;
        }
        let metadata = fs::symlink_metadata(command).ok()?;
        if !metadata.is_file() {
            return None;
        }
        accessat(CWD, command, Access::EXEC_OK, AtFlags::EACCESS).ok()?;
        serde_json::to_string_pretty(&json!({
            "mcpServers": {
                "my-memory": {
                    "command": command,
                    "args": ["--data-dir", data_dir]
                }
            }
        }))
        .ok()
    }

    pub(super) fn show(&self, ui: &mut Ui) {
        let config = self.setup_json();
        frame(PAPER, 12, 12)
            .stroke(egui::Stroke::new(1., BORDER))
            .corner_radius(5.)
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.label(title("AI 연결 (MCP)"));
                ui.label("연결한 AI 클라이언트가 My Memory의 기록을 검색하고, 조회한 원문을 AI에 전달할 수 있습니다.");
                ui.label(small("설정을 복사해 사용 중인 클라이언트가 안내하는 MCP 설정 위치에 my-memory 항목을 병합하세요. 적용하려면 클라이언트를 다시 시작하거나 MCP를 다시 연결하세요."));
                if let Some(command) = &self.command {
                    ui.add(Label::new(small(command.display().to_string())).wrap().selectable(true));
                }
                if let Some(config) = config {
                    if primary(ui, "설정 복사").clicked() {
                        ui.ctx().copy_text(config);
                    }
                } else {
                    ui.add_enabled(false, Button::new("설정 복사"));
                    ui.label(small("앱과 같은 폴더의 MCP 실행 파일과 보관소 경로가 필요합니다. 개발 환경에서는 앱과 같은 프로필·타깃으로 my-memory-mcp를 빌드하세요."));
                }
            });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::Result;
    use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};

    #[test]
    fn executable_and_data_paths_serialize_without_changing_spaces_or_unicode() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let bin = temp.path().join("한글 앱").join(BINARY);
        fs::create_dir(bin.parent().unwrap())?;
        let data = temp.path().join("기록 \"보관\" \\ 경로");
        let connection = McpConnection {
            command: Some(bin.clone()),
            data_dir: Some(data.clone()),
        };

        assert!(connection.setup_json().is_none());
        fs::create_dir(&bin)?;
        assert!(connection.setup_json().is_none());
        fs::remove_dir(&bin)?;
        fs::write(&bin, "#!/bin/sh\n")?;
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o644))?;
        assert!(connection.setup_json().is_none());
        if fs::metadata(&bin)?.uid() != 0 {
            fs::set_permissions(&bin, fs::Permissions::from_mode(0o641))?;
            assert!(connection.setup_json().is_none());
        }
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o755))?;

        let config: serde_json::Value = serde_json::from_str(&connection.setup_json().unwrap())?;
        let server = &config["mcpServers"]["my-memory"];
        assert_eq!(server["command"], bin.to_str().unwrap());
        assert_eq!(server["args"], json!(["--data-dir", data]));

        let target = bin.with_file_name("other-executable");
        fs::rename(&bin, &target)?;
        symlink(&target, &bin)?;
        assert!(connection.setup_json().is_none());
        Ok(())
    }
}
