mod search;

use super::{mcp_connection::McpConnection, theme::*};
use eframe::egui::{self, Button, Context, Label, TextEdit, Ui};
use my_memory::bootstrap::{
    self, AI_REQUEST, Applied, Client, InstallPreview, InstallReport, InstallSpec, RootStatus,
    SERVER_NAMES,
};
use my_memory::{Provider, runtime::Snapshot};
use std::{
    collections::BTreeSet,
    ffi::OsString,
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, TryRecvError},
};

pub(super) fn spawn<T: Send + 'static>(
    ctx: &Context,
    run: impl FnOnce() -> T + Send + 'static,
) -> std::io::Result<Receiver<T>> {
    let ctx = ctx.clone();
    let (send, recv) = mpsc::channel();
    std::thread::Builder::new()
        .name("my-memory-connection".into())
        .spawn(move || {
            let _ = send.send(run());
            ctx.request_repaint();
        })?;
    Ok(recv)
}

#[derive(Clone)]
struct Paths {
    home: PathBuf,
    claude_home: String,
    codex_home: String,
    config: String,
    skills: String,
    archive: PathBuf,
    mcp: Option<PathBuf>,
    search_path: OsString,
    extra: Vec<String>,
    excluded: BTreeSet<PathBuf>,
}

impl Paths {
    fn default_roots(&self) -> [PathBuf; 3] {
        bootstrap::default_roots(Path::new(&self.claude_home), Path::new(&self.codex_home))
    }

    fn extra_roots(&self) -> Vec<PathBuf> {
        self.extra
            .iter()
            .filter(|path| !path.is_empty())
            .map(PathBuf::from)
            .collect()
    }

    fn settings(&self, client: Client) -> (PathBuf, PathBuf) {
        client.settings(
            &self.home,
            Path::new(&self.claude_home),
            Path::new(&self.codex_home),
        )
    }

    fn set_defaults(&mut self, client: Client) {
        let (config, skills) = self.settings(client);
        self.config = config.to_string_lossy().into_owned();
        self.skills = skills.to_string_lossy().into_owned();
    }
}

struct Inspection {
    executables: [Option<PathBuf>; 2],
    archive: PathBuf,
    roots: Vec<(PathBuf, RootStatus)>,
    manual: McpConnection,
}

enum Outcome {
    Inspected(Inspection),
    Searched(anyhow::Result<my_memory::sources::SearchReport>),
    Previewed(Box<anyhow::Result<InstallPreview>>),
    Applied(InstallReport, Option<String>),
}

pub(super) struct SetupUi {
    paths: Paths,
    client: Client,
    expanded: bool,
    edit_paths: bool,
    inspect_needed: bool,
    search: search::SearchUi,
    inspection: Option<Inspection>,
    preview: Option<InstallPreview>,
    progress: Option<Receiver<Outcome>>,
    report: Option<InstallReport>,
    error: Option<String>,
}

impl SetupUi {
    pub(super) fn new(archive: &Path) -> Self {
        let path_env = |var| std::env::var_os(var).map(PathBuf::from);
        let home = path_env("HOME").unwrap_or_default();
        let claude = path_env("CLAUDE_CONFIG_DIR").unwrap_or_else(|| home.join(".claude"));
        let codex = path_env("CODEX_HOME").unwrap_or_else(|| home.join(".codex"));
        let mcp = std::env::current_exe()
            .ok()
            .and_then(|path| bootstrap::sibling_mcp(&path));
        Self::with_paths(
            home,
            claude,
            codex,
            archive.to_owned(),
            mcp,
            std::env::var_os("PATH").unwrap_or_default(),
        )
    }

    pub(super) fn with_paths(
        home: PathBuf,
        claude: PathBuf,
        codex: PathBuf,
        archive: PathBuf,
        mcp: Option<PathBuf>,
        search_path: OsString,
    ) -> Self {
        let client = Client::Claude;
        let mut paths = Paths {
            home,
            claude_home: claude.to_string_lossy().into_owned(),
            codex_home: codex.to_string_lossy().into_owned(),
            config: String::new(),
            skills: String::new(),
            archive,
            mcp,
            search_path,
            extra: Vec::new(),
            excluded: BTreeSet::new(),
        };
        paths.set_defaults(client);
        Self {
            paths,
            client,
            expanded: false,
            edit_paths: false,
            inspect_needed: true,
            search: search::SearchUi::default(),
            inspection: None,
            preview: None,
            progress: None,
            report: None,
            error: None,
        }
    }

    pub(super) fn home(&self) -> Option<&Path> {
        self.paths.home.is_absolute().then_some(&self.paths.home)
    }

    fn launch(&mut self, ctx: &Context, work: impl FnOnce() -> Outcome + Send + 'static) {
        match spawn(ctx, work) {
            Ok(receiver) => self.progress = Some(receiver),
            Err(_) => {
                self.error = Some("백그라운드 작업을 시작할 수 없습니다. 다시 시도하세요.".into())
            }
        }
    }

    fn inspect(&mut self, ctx: &Context) {
        let paths = self.paths.clone();
        self.inspect_needed = false;
        self.error = None;
        self.launch(ctx, move || {
            let archive = paths
                .archive
                .canonicalize()
                .unwrap_or_else(|_| paths.archive.clone());
            let home = paths.home.is_absolute().then_some(paths.home.as_path());
            let roots = paths
                .default_roots()
                .into_iter()
                .map(|path| {
                    let status = bootstrap::root_status(&path, &archive, home);
                    (path, status)
                })
                .collect();
            let executables = [Client::Claude, Client::Codex]
                .map(|client| client.executable_with_home(&paths.search_path, home));
            let manual = McpConnection::inspect(paths.mcp, &archive);
            Outcome::Inspected(Inspection {
                executables,
                archive,
                roots,
                manual,
            })
        });
    }

    fn poll(&mut self) {
        let Some(job) = &self.progress else { return };
        let result = job.try_recv();
        if matches!(result, Err(TryRecvError::Empty)) {
            return;
        }
        self.progress = None;
        self.search.running = false;
        match result {
            Ok(Outcome::Inspected(inspection)) => self.inspection = Some(inspection),
            Ok(Outcome::Searched(result)) => match result {
                Ok(report) => self.search.report = Some(report),
                Err(error) => self.error = Some(error.to_string()),
            },
            Ok(Outcome::Previewed(result)) => match *result {
                Ok(preview) => self.preview = Some(preview),
                Err(error) => self.error = Some(error.to_string()),
            },
            Ok(Outcome::Applied(report, error)) => {
                if error.is_none() {
                    self.search.mcp_scope_changed = false;
                }
                self.report = Some(report);
                self.error = error;
            }
            Err(_) => {
                self.error =
                    Some("백그라운드 작업이 끝나지 않았습니다. 경로를 다시 확인하세요.".into())
            }
        }
    }

    fn invalidate(&mut self) {
        self.preview = None;
        self.report = None;
        self.error = None;
    }

    fn scope_changed(&mut self) {
        self.invalidate();
        self.search.reset_scope();
        self.search.mcp_scope_changed = true;
    }

    fn request_preview(&mut self, ctx: &Context) {
        self.invalidate();
        let Some(inspection) = &self.inspection else {
            return;
        };
        let Some(mcp_executable) = self.paths.mcp.clone() else {
            self.error = Some("앱과 같은 폴더의 MCP 실행 파일을 확인하세요.".into());
            return;
        };
        let paths = self.paths.clone();
        let client = self.client;
        let archive = inspection.archive.clone();
        self.launch(ctx, move || {
            let result = (|| {
                let home = paths.home.is_absolute().then_some(paths.home.as_path());
                let mut roots: Vec<_> = paths
                    .default_roots()
                    .into_iter()
                    .filter(|path| {
                        !paths.excluded.contains(path)
                            && bootstrap::root_status(path, &archive, home) == RootStatus::Available
                    })
                    .collect();
                roots.extend(paths.extra_roots());
                anyhow::ensure!(
                    !roots.is_empty(),
                    "사용 가능한 기본 폴더가 없습니다. 탐색 폴더를 추가하세요."
                );
                let excluded = paths.excluded.iter().cloned().collect::<Vec<_>>();
                bootstrap::preview_with_exclusions(
                    InstallSpec {
                        client,
                        home: paths.home,
                        config: PathBuf::from(paths.config),
                        skills: PathBuf::from(paths.skills),
                        mcp_executable,
                        archive,
                        roots,
                    },
                    &excluded,
                )
            })();
            Outcome::Previewed(Box::new(result))
        });
    }

    fn apply(&mut self, ctx: &Context) {
        if let Some(preview) = self.preview.take() {
            self.launch(ctx, move || match bootstrap::apply(&preview) {
                Ok(report) => Outcome::Applied(report, None),
                Err(failure) => Outcome::Applied(failure.report, Some(failure.message)),
            });
        }
    }

    pub(super) fn open(&mut self) {
        self.expanded = true;
    }

    pub(super) fn show(&mut self, ui: &mut Ui, snapshot: Option<&Snapshot>) -> Option<PathBuf> {
        self.poll();
        if self.inspect_needed && self.progress.is_none() {
            self.inspect(ui.ctx());
        }
        ui.label(semibold("AI CLI", 20.));
        ui.label(
            egui::RichText::new(
                "CLI 설치 여부와 관계없이 지원되는 기록 폴더를 연결할 수 있습니다.",
            )
            .color(SECONDARY),
        );
        ui.add_space(3.);
        card(PAPER, 16, 8).show(ui, |ui| {
            ui.set_width(ui.available_width());
            let cell_width = (ui.available_width() - 106.).max(160.) / 3. - 8.;
            ui.horizontal(|ui| {
                for text in ["도구", "CLI 실행기", "기록 경로"] {
                    table_cell(ui, cell_width, 20., caption(text));
                }
            });
            for (index, (client, provider)) in [
                (Client::Claude, Provider::Claude),
                (Client::Codex, Provider::Codex),
            ]
            .into_iter()
            .enumerate()
            {
                ui.separator();
                ui.horizontal(|ui| {
                    table_cell(ui, cell_width, 28., semibold(client.label(), 13.));
                    let (state, color) = match &self.inspection {
                        Some(info) if info.executables[index].is_some() => ("사용 가능", GREEN),
                        Some(_) => ("설치 경로 미확인", MUTED),
                        None if self.progress.is_some() => ("확인 중", MUTED),
                        None if self.error.is_some() => ("확인 실패", RED),
                        None => ("확인 필요", MUTED),
                    };
                    table_cell(ui, cell_width, 28., medium(state, 12.).color(color));
                    let count = snapshot.map(|snap| {
                        snap.sources
                            .iter()
                            .filter(|s| s.provider == provider)
                            .count()
                    });
                    let sources = match count {
                        Some(0) => "미연결".to_owned(),
                        Some(n) => format!("연결됨 · {n}곳"),
                        None => "확인 중".to_owned(),
                    };
                    table_cell(
                        ui,
                        cell_width,
                        28.,
                        medium(sources, 12.).color(if count.is_some_and(|n| n > 0) {
                            GREEN
                        } else {
                            MUTED
                        }),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if self.expanded && self.client == client {
                            ui.label(medium("설정 보는 중", 12.).color(MUTED));
                        } else if ui
                            .add_enabled(self.progress.is_none(), Button::new("AI로 설정하기"))
                            .clicked()
                        {
                            if self.client != client {
                                self.client = client;
                                self.paths.set_defaults(client);
                                self.invalidate();
                                self.inspection = None;
                                self.inspect(ui.ctx());
                            }
                            self.open();
                        }
                    });
                });
            }
        });
        if self.expanded {
            ui.add_space(4.);
            card(PAPER, 16, 12).show(ui, |ui| self.configuration(ui));
        }
        let selected = self.show_search(ui, snapshot);
        if let Some(error) = &self.error {
            ui.add(Label::new(egui::RichText::new(error).color(RED)).wrap());
            if !self.expanded && ui.button("기본 경로 확인").clicked() {
                self.inspect(ui.ctx());
            }
        }
        selected
    }

    fn configuration(&mut self, ui: &mut Ui) {
        ui.set_width(ui.available_width());
        ui.label(title(format!("{} 연결 설정", self.client.label())));
        ui.label("AI가 허용한 폴더에서 기록 형식을 확인하고 연결을 제안합니다. 보관은 앱에서 확인한 뒤 시작합니다.");
        ui.add_enabled_ui(self.progress.is_none(), |ui| {
            self.show_paths(ui);
            self.show_roots(ui);
            ui.horizontal_wrapped(|ui| {
                if ui
                    .add_enabled(self.inspection.is_some(), primary_button("설치 미리보기"))
                    .clicked()
                {
                    self.request_preview(ui.ctx());
                }
                if ui.button("AI 요청 복사").clicked() {
                    ui.ctx().copy_text(AI_REQUEST.into());
                }
            });
        });
        ui.label(small("설정을 적용한 뒤 AI 클라이언트를 다시 시작하거나 MCP를 다시 연결하고, 복사한 요청을 보내세요."));
        if self.progress.is_some() {
            ui.label(small("확인하는 중…"));
        }
        if let Some(preview) = &self.preview
            && show_preview(ui, preview)
        {
            self.apply(ui.ctx());
        }
        if let Some(report) = &self.report {
            ui.label(small(format!(
                "클라이언트 설정 {} · 설정 스킬 {}",
                apply_status(report.config),
                apply_status(report.skill)
            )));
            if let Some(backup) = &report.backup {
                ui.label("복원용 설정 백업");
                path_label(ui, backup);
            }
            if let Some(saved) = &report.concurrent_save {
                ui.label("다른 프로그램이 저장한 설정의 복구 위치");
                path_label(ui, saved);
            }
            if self.error.is_none() {
                ui.colored_label(GREEN, "설정 준비 완료 · 클라이언트 재연결 필요");
            }
        }
    }

    fn show_paths(&mut self, ui: &mut Ui) {
        let mut recheck = false;
        ui.horizontal_wrapped(|ui| {
            if ui.button("경로 설정").clicked() {
                self.edit_paths = !self.edit_paths;
            }
            if ui.button("기본 경로 확인").clicked() {
                recheck = true;
            }
        });
        if self.edit_paths {
            let previous = self.paths.settings(self.client);
            let homes_changed = path_edit(ui, "Claude Code 기록 홈", &mut self.paths.claude_home)
                | path_edit(ui, "Codex 기록 홈", &mut self.paths.codex_home);
            if homes_changed {
                let (config, skills) = self.paths.settings(self.client);
                if self.paths.config == previous.0.to_string_lossy() {
                    self.paths.config = config.to_string_lossy().into_owned();
                }
                if self.paths.skills == previous.1.to_string_lossy() {
                    self.paths.skills = skills.to_string_lossy().into_owned();
                }
                self.scope_changed();
                self.inspection = None;
                self.inspect_needed = true;
            }
            if path_edit(ui, "클라이언트 설정 파일", &mut self.paths.config)
                | path_edit(ui, "스킬 상위 폴더", &mut self.paths.skills)
            {
                self.invalidate();
            }
            if self.client == Client::Claude {
                ui.label(small(
                    "사용자 지정 Claude 프로필은 설정 파일 경로도 확인하세요.",
                ));
            }
        }
        if recheck {
            self.invalidate();
            self.inspection = None;
            self.inspect(ui.ctx());
        }
        if let Some(inspection) = &self.inspection {
            if let Some(path) = &inspection.executables[usize::from(self.client == Client::Codex)] {
                ui.label(small("확인한 클라이언트 실행 파일"));
                path_label(ui, path);
            } else {
                ui.label(small(
                    "PATH와 표준 설치 위치에서 클라이언트 실행 파일을 찾지 못했습니다.",
                ));
            }
        } else if self.progress.is_none() {
            ui.label(small("기록 홈을 바꿨다면 기본 경로 확인을 선택하세요."));
        }
    }

    fn show_roots(&mut self, ui: &mut Ui) {
        let mut changed = false;
        if let Some(inspection) = &self.inspection {
            ui.label(small("기본 탐색 폴더"));
            for (path, status) in &inspection.roots {
                ui.horizontal_wrapped(|ui| {
                    if *status == RootStatus::Available {
                        let mut include = !self.paths.excluded.contains(path);
                        if ui.checkbox(&mut include, "포함").changed() {
                            if include {
                                self.paths.excluded.remove(path);
                            } else {
                                self.paths.excluded.insert(path.clone());
                            }
                            changed = true;
                        }
                        ui.add(
                            Label::new(mono(path.display().to_string()).color(MUTED))
                                .wrap()
                                .selectable(true),
                        );
                    } else {
                        let status = if *status == RootStatus::Missing {
                            "폴더 없음"
                        } else {
                            "사용 불가"
                        };
                        ui.add(
                            Label::new(mono(format!("{status} · {}", path.display())).color(MUTED))
                                .wrap()
                                .selectable(true),
                        );
                    }
                });
            }
        }
        let mut remove = None;
        for (i, path) in self.paths.extra.iter_mut().enumerate() {
            ui.horizontal_wrapped(|ui| {
                changed |= ui
                    .add(
                        TextEdit::singleline(path)
                            .font(egui::FontId::monospace(12.))
                            .hint_text("추가 탐색 폴더의 절대 경로")
                            .desired_width((ui.available_width() - 69.).clamp(90., 520.)),
                    )
                    .changed();
                if ui.small_button("빼기").clicked() {
                    remove = Some(i);
                }
            });
        }
        if let Some(i) = remove {
            self.paths.extra.remove(i);
            changed = true;
        }
        if ui
            .add_enabled(self.paths.extra.len() < 125, Button::new("탐색 폴더 추가"))
            .clicked()
        {
            self.paths.extra.push(String::new());
            changed = true;
        }
        if changed {
            self.scope_changed();
        }
    }

    pub(super) fn manual(&self, ui: &mut Ui) {
        if let Some(inspection) = &self.inspection {
            inspection.manual.show(ui);
        } else {
            McpConnection::default().show(ui);
        }
    }
}

fn table_cell(ui: &mut Ui, width: f32, height: f32, text: egui::RichText) {
    ui.allocate_ui_with_layout(
        egui::vec2(width, height),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.set_width(width);
            ui.add(Label::new(text).truncate());
        },
    );
}

fn path_edit(ui: &mut Ui, caption: &str, value: &mut String) -> bool {
    ui.label(caption);
    ui.add(
        TextEdit::singleline(value)
            .font(egui::FontId::monospace(12.))
            .desired_width(ui.available_width().min(600.)),
    )
    .changed()
}

pub(super) fn path_label(ui: &mut Ui, path: &Path) {
    ui.add(
        Label::new(mono(path.display().to_string()))
            .wrap()
            .selectable(true),
    );
}

fn apply_status(status: Applied) -> &'static str {
    match status {
        Applied::Pending => "미적용",
        Applied::AlreadyCurrent => "이미 준비됨",
        Applied::Written => "저장됨",
    }
}

fn show_preview(ui: &mut Ui, preview: &InstallPreview) -> bool {
    ui.separator();
    ui.label(title("적용할 설정"));
    ui.label("클라이언트 설정 파일");
    path_label(ui, preview.config());
    ui.label(if preview.will_install_skill() {
        "설치할 스킬"
    } else {
        "이미 설치된 스킬"
    });
    path_label(ui, preview.skill());
    for (i, name) in SERVER_NAMES.iter().enumerate() {
        let state = if preview.entry_changes()[i] {
            "저장"
        } else {
            "이미 준비됨"
        };
        ui.label(semibold(format!("{name} · {state}"), 13.));
        let entry = &preview.entries()[i];
        ui.add(Label::new(mono(&entry.command)).wrap().selectable(true));
        ui.add(
            Label::new(small(
                serde_json::to_string(&entry.args).unwrap_or_default(),
            ))
            .wrap()
            .selectable(true),
        );
    }
    ui.label("설정 도구의 읽기 범위");
    for root in preview.roots() {
        path_label(ui, root);
    }
    ui.label(small("위 폴더와 하위 폴더에서 어댑터가 지원하는 형식을 확인합니다. 조회 도구는 선택한 보관소를 읽습니다."));
    if preview.will_back_up() {
        ui.label(small("적용 전에 기존 설정 파일의 복원용 사본을 같은 폴더에 사용자 전용 권한(0600)으로 저장합니다."));
    } else if preview.entry_changes().contains(&true) {
        ui.label(small(
            "새 설정 파일을 만들므로 백업할 기존 설정이 없습니다.",
        ));
    }
    primary(ui, "설정 적용").clicked()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{
        click_connection_label, connection_frame, synthetic_connection_app,
        visible_connection_labels, wait_for, wait_for_connection_label,
    };

    #[test]
    fn collapsed_inspection_worker_failure_is_visible_and_retry_recovers() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let ctx = Context::default();
        let base = temp.path().canonicalize()?;
        let mut app = synthetic_connection_app(&ctx, &base)?;
        let local = base.join("home/.local/bin");
        std::fs::create_dir_all(&local)?;
        let cli = local.join("claude");
        std::fs::write(&cli, "#!/bin/sh\n")?;
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o755))?;
        wait_for(&mut app, |a| a.snapshot.is_some())?;
        let (sender, receiver) = mpsc::channel();
        app.setup.inspect_needed = false;
        app.setup.progress = Some(receiver);
        drop(sender);
        let frame = connection_frame(&ctx, &mut app, vec![]);
        let labels: Vec<_> = visible_connection_labels(&frame).collect();
        assert_eq!(
            labels
                .iter()
                .filter(|text| text.contains("백그라운드 작업이 끝나지 않았습니다"))
                .count(),
            1
        );
        assert_eq!(
            labels.iter().filter(|text| **text == "확인 실패").count(),
            2
        );
        assert!(!labels.contains(&"확인 중"));
        click_connection_label(&ctx, &mut app, "기본 경로 확인")?;
        wait_for_connection_label(&ctx, &mut app, "사용 가능")?;
        assert_eq!(
            app.setup.inspection.as_ref().unwrap().executables[0],
            Some(cli)
        );
        assert!(app.setup.error.is_none());
        assert!(!app.setup.expanded);
        Ok(())
    }
}
