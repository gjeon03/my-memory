use eframe::egui::{
    self, Align, CentralPanel, Color32, Label, Panel, RichText, ScrollArea, Sense, Stroke, Ui,
};

use super::{MemoryApp, PAGE, View, theme::*};
use my_memory::{Session, runtime::QueryKind};

pub(super) fn reference(session: &str, seq: Option<usize>) -> String {
    let mut link = format!("my-memory://session/{session}");
    if let Some(n) = seq {
        link.push_str(&format!("/message/{n}"));
    }
    link
}

fn conflict_label(session: &Session) -> String {
    let hash = session.id.rsplit('-').next().unwrap_or(&session.id);
    let short_id: String = hash.chars().take(8).collect();
    format!("원본 ID 충돌 · {short_id}")
}

fn render_body(ui: &mut Ui, body: &str) {
    let mut in_code = false;
    let mut part = String::new();
    let flush = |ui: &mut Ui, part: &mut String, code: bool| {
        if part.is_empty() {
            return;
        }
        let text = part.strip_suffix('\n').unwrap_or(part);
        if code {
            frame(SIDE, 10, 9).corner_radius(4.).show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.add(
                    Label::new(RichText::new(text).monospace().size(14.))
                        .wrap()
                        .selectable(true),
                );
            });
        } else {
            ui.add(
                Label::new(RichText::new(text).size(16.))
                    .wrap()
                    .selectable(true),
            );
        }
        part.clear();
    };
    for line in body.split_inclusive('\n') {
        if line.trim_start().starts_with("```") {
            if in_code {
                part.push_str(line);
                flush(ui, &mut part, true);
            } else {
                flush(ui, &mut part, false);
                part.push_str(line);
            }
            in_code = !in_code;
        } else {
            part.push_str(line);
        }
    }
    flush(ui, &mut part, in_code);
}

impl MemoryApp {
    pub(super) fn records(&mut self, ui: &mut Ui, width: f32) {
        Panel::left("session_list")
            .resizable(true)
            .default_size(if width < 940. { 190. } else { 245. })
            .size_range(165.0..=width.min(1280.) * 0.28)
            .frame(frame(PAPER, 0, 0))
            .show(ui, |ui| self.list(ui, width < 940.));
        if width >= 1210. && self.session.is_some() {
            Panel::right("session_info")
                .resizable(true)
                .default_size(208.)
                .size_range(165.0..=235.)
                .frame(frame(PAPER, 16, 18))
                .show(ui, |ui| self.details(ui));
        }
        CentralPanel::default()
            .frame(frame(CANVAS, 12, 16))
            .show(ui, |ui| self.transcript(ui));
    }

    fn list(&mut self, ui: &mut Ui, compact: bool) {
        frame(PAPER, 13, 13).show(ui, |ui| {
            ui.label(title("기록"));
            if compact {
                self.filter_controls(ui);
            }
            if self.catalog_ready && !self.query_errors.contains_key(&QueryKind::Catalog) {
                ui.label(small(format!("세션 {}개", self.filtered().count())));
            }
        });
        ui.separator();
        if self.query_failure(ui, QueryKind::Catalog) {
            return;
        }
        if !self.catalog_ready {
            ui.label(small("세션 목록 여는 중"));
            return;
        }
        let visible: Vec<_> = self.filtered().collect();
        let mut chosen = None;
        let total = visible.len();
        let mut page = self.list_page.min(total.saturating_sub(1) / PAGE);
        if total > PAGE {
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(page > 0, egui::Button::new("이전"))
                    .clicked()
                {
                    page -= 1;
                }
                ui.label(small(format!("{}/{}", page + 1, total.div_ceil(PAGE))));
                if ui
                    .add_enabled((page + 1) * PAGE < total, egui::Button::new("다음"))
                    .clicked()
                {
                    page += 1;
                }
            });
        }
        ScrollArea::vertical()
            .id_salt(("sessions", page))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 0.;
                for s in visible.into_iter().skip(page * PAGE).take(PAGE) {
                    let selected = self.session.as_ref() == Some(&s.id);
                    let row = frame(if selected { PEACH } else { PAPER }, 13, 13)
                        .show(ui, |ui| {
                            ui.set_min_width(ui.available_width());
                            ui.spacing_mut().item_spacing.y = 5.;
                            ui.add(
                                Label::new(
                                    RichText::new(shortened(&s.title, 100)).strong().size(15.),
                                )
                                .truncate(),
                            );
                            if s.conflict {
                                ui.label(small(conflict_label(s)).color(ORANGE));
                            }
                            ui.add(
                                Label::new(small(format!(
                                    "{} · {}",
                                    provider(s.provider),
                                    date(s.updated_at.as_deref())
                                )))
                                .truncate(),
                            );
                            ui.add(
                                Label::new(small(
                                    s.project.as_deref().unwrap_or("프로젝트 미기록"),
                                ))
                                .truncate(),
                            );
                        })
                        .response;
                    if selected {
                        ui.painter().rect_filled(
                            egui::Rect::from_min_size(
                                row.rect.min,
                                egui::vec2(3., row.rect.height()),
                            ),
                            0.,
                            ORANGE,
                        );
                    }
                    ui.painter().hline(
                        row.rect.x_range(),
                        row.rect.bottom(),
                        Stroke::new(1., BORDER),
                    );
                    let button = row
                        .interact(Sense::click())
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .on_hover_text(&s.title);
                    button.widget_info(|| {
                        egui::WidgetInfo::labeled(egui::Role::Button, true, &s.title)
                    });
                    if button.clicked() {
                        chosen = Some(s.id.clone());
                    }
                }
                if total == 0 {
                    frame(PAPER, 13, 12).show(ui, |ui| {
                        ui.label(small("표시할 세션이 없습니다."));
                    });
                }
            });
        self.list_page = page;
        if let Some(id) = chosen {
            self.from_search = false;
            self.select(id, None);
        }
    }

    fn selected(&self) -> Option<&Session> {
        self.catalog
            .iter()
            .find(|s| Some(&s.id) == self.session.as_ref())
    }
    fn details(&self, ui: &mut Ui) {
        let Some(s) = self.selected() else { return };
        ui.label(title("세션 정보"));
        ui.separator();
        for (key, value) in [
            ("도구", provider(s.provider)),
            ("프로젝트 경로", s.project.as_deref().unwrap_or("미기록")),
            ("원본 세션 ID", &s.native_id),
            ("최근 발언", s.updated_at.as_deref().unwrap_or("미기록")),
        ] {
            ui.add_space(7.);
            ui.label(small(key));
            ui.add(Label::new(value).wrap().selectable(true));
        }
        if s.conflict {
            ui.colored_label(ORANGE, "같은 원본 ID에 다른 이력이 있습니다.");
        }
        ui.add_space(16.);
        ui.separator();
        ui.label(small("세션 정리 · 주제 연결은 후속 단계에서 제공됩니다."));
    }
    fn transcript(&mut self, ui: &mut Ui) {
        if self.from_search && ui.button("‹  검색 결과로 돌아가기").clicked() {
            self.view = View::Search;
            return;
        }
        let Some(s) = self.selected().cloned() else {
            ui.add_space(20.);
            if self.query_errors.contains_key(&QueryKind::Catalog) {
                ui.label(title("세션 목록을 확인할 수 없습니다."));
                return;
            }
            if !self.catalog_ready {
                ui.label(title("세션 목록 여는 중"));
                return;
            }
            ui.label(title(if self.snapshot.is_none() {
                "보관소 여는 중"
            } else {
                "보관된 대화가 없습니다"
            }));
            if self.snapshot.is_some() {
                if self.snapshot.as_ref().is_some_and(|s| s.sources.is_empty()) {
                    ui.label("Claude Code 또는 Codex 기록 폴더를 연결해 시작하세요.");
                    if primary(ui, "기록 폴더 연결").clicked() {
                        self.view = View::Connections;
                    }
                } else {
                    ui.label(small("연결 상태와 선택한 필터를 확인하세요."));
                }
            }
            return;
        };
        ui.add(Label::new(title(&s.title)).wrap());
        if s.conflict {
            ui.colored_label(ORANGE, conflict_label(&s));
        }
        ui.horizontal_wrapped(|ui| {
            ui.label(small(format!(
                "{} · {} · 발언 {}개",
                provider(s.provider),
                s.project.as_deref().unwrap_or("프로젝트 미기록"),
                s.message_count
            )));
            if ui.small_button("세션 참조 복사").clicked() {
                ui.ctx().copy_text(reference(&s.id, None));
            }
        });
        ui.separator();
        if self.query_failure(ui, QueryKind::Transcript) {
            return;
        }
        if s.message_count > PAGE {
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(self.offset > 0, egui::Button::new("이전 발언"))
                    .clicked()
                {
                    self.change_page(self.offset.saturating_sub(PAGE));
                }
                ui.label(small(format!(
                    "{}–{} / {}",
                    self.offset + 1,
                    (self.offset + PAGE).min(s.message_count),
                    s.message_count
                )));
                if ui
                    .add_enabled(
                        self.offset + PAGE < s.message_count,
                        egui::Button::new("다음 발언"),
                    )
                    .clicked()
                {
                    self.change_page(self.offset + PAGE);
                }
            });
        }
        ScrollArea::vertical()
            .id_salt(("transcript", &s.id, self.offset))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for m in &self.messages {
                    let is_target = self.target == Some(m.sequence);
                    let block = frame(
                        if is_target {
                            PEACH
                        } else {
                            Color32::TRANSPARENT
                        },
                        10,
                        9,
                    )
                    .corner_radius(5.)
                    .stroke(if is_target {
                        Stroke::new(1., ORANGE)
                    } else {
                        Stroke::NONE
                    });
                    let response = block
                        .show(ui, |ui| {
                            ui.set_min_width(ui.available_width());
                            ui.horizontal_wrapped(|ui| {
                                ui.label(small(role(&m.role, s.provider)).strong());
                                if let Some(ts) = &m.timestamp {
                                    ui.label(small(ts.get(11..16).unwrap_or(ts)))
                                        .on_hover_text(ts);
                                }
                                ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                                    if ui
                                        .small_button("참조")
                                        .on_hover_text("이 발언의 앱 내부 참조 복사")
                                        .clicked()
                                    {
                                        ui.ctx().copy_text(reference(&s.id, Some(m.sequence)));
                                    }
                                    if ui
                                        .small_button("복사")
                                        .on_hover_text("전체 발언 복사")
                                        .clicked()
                                    {
                                        ui.ctx().copy_text(m.body.clone());
                                    }
                                });
                            });
                            render_body(ui, &m.body);
                        })
                        .response;
                    if self.scroll_target && is_target {
                        response.scroll_to_me(Some(Align::Center));
                        self.scroll_target = false;
                    }
                }
            });
    }
    fn change_page(&mut self, offset: usize) {
        self.offset = offset;
        self.target = None;
        self.messages.clear();
        self.refresh_transcript();
    }
}
