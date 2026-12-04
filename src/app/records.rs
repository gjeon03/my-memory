use eframe::egui::{
    self, Align, CentralPanel, Color32, Label, Panel, RichText, ScrollArea, Sense, Stroke, Ui,
};

use super::{MemoryApp, PAGE, View, theme::*};
use my_memory::{Provider, Session, runtime::QueryKind};
use std::ops::Range;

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

pub(super) fn render_body(
    ui: &mut Ui,
    body: &str,
    matched: Option<&Range<usize>>,
) -> Option<egui::Rect> {
    let matched = matched.filter(|range| !range.is_empty() && body.get((*range).clone()).is_some());
    let mut anchor = None;
    let mut in_code = false;
    let mut start = 0;
    let mut end = 0;
    for line in body.split_inclusive('\n') {
        if line.trim_start().starts_with("```") {
            if in_code {
                end += line.len();
            }
            if start < end {
                anchor = render_part(ui, &body[start..end], start, in_code, matched).or(anchor);
            }
            start = end;
            if !in_code {
                end += line.len();
            }
            in_code = !in_code;
        } else {
            end += line.len();
        }
    }
    if start < end {
        anchor = render_part(ui, &body[start..end], start, in_code, matched).or(anchor);
    }
    anchor
}

fn render_part(
    ui: &mut Ui,
    part: &str,
    start: usize,
    code: bool,
    matched: Option<&Range<usize>>,
) -> Option<egui::Rect> {
    let text = part.strip_suffix('\n').unwrap_or(part);
    let render = |ui: &mut Ui| {
        let highlight = matched
            .map(|range| {
                range.start.saturating_sub(start).min(text.len())
                    ..range.end.saturating_sub(start).min(text.len())
            })
            .filter(|range| !range.is_empty());
        if let Some(range) = highlight {
            let normal = egui::TextFormat {
                font_id: if code {
                    egui::FontId::monospace(13.)
                } else {
                    egui::FontId::proportional(14.)
                },
                color: INK,
                line_height: Some(if code { 19.5 } else { 21. }),
                ..Default::default()
            };
            let mark = egui::TextFormat {
                background: MATCH,
                ..normal.clone()
            };
            let mut job = egui::text::LayoutJob::default();
            job.wrap.max_width = ui.available_width();
            job.append(&text[..range.start], 0., normal.clone());
            job.append(&text[range.clone()], 0., mark);
            job.append(&text[range.end..], 0., normal);
            let galley = ui.fonts_mut(|fonts| fonts.layout_job(job));
            let response = ui.add(Label::new(galley.clone()).selectable(true));
            let offset = text.floor_char_boundary(range.start.midpoint(range.end));
            let cursor = egui::text::CCursor {
                index: egui::text::CharIndex(text[..offset].chars().count()),
                prefer_next_row: true,
            };
            Some(
                galley
                    .pos_from_cursor(cursor)
                    .translate(response.rect.min.to_vec2()),
            )
        } else {
            let text = if code {
                RichText::new(text)
                    .monospace()
                    .size(13.)
                    .line_height(Some(19.5))
            } else {
                RichText::new(text).size(14.).line_height(Some(21.))
            };
            ui.add(Label::new(text).wrap().selectable(true));
            None
        }
    };
    if code {
        card(PAPER, 12, 8)
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                render(ui)
            })
            .inner
    } else {
        render(ui)
    }
}

impl MemoryApp {
    pub(super) fn records(&mut self, ui: &mut Ui, width: f32) {
        let compact = width < 940.;
        if self.catalog_ready
            && self.catalog.is_empty()
            && !self.query_errors.contains_key(&QueryKind::Catalog)
        {
            CentralPanel::default()
                .frame(frame(CANVAS, 24, 16))
                .show(ui, |ui| {
                    if compact {
                        self.filter_controls(ui);
                    }
                    self.empty_archive(ui);
                });
            return;
        }
        Panel::left("session_list")
            .resizable(true)
            .default_size(if compact { 190. } else { 302. })
            .size_range(165.0..=width * 0.30)
            .frame(frame(PAPER, 0, 0))
            .show(ui, |ui| self.list(ui, compact));
        if width >= 1210. && self.session.is_some() {
            Panel::right("session_info")
                .resizable(true)
                .default_size(260.)
                .size_range(190.0..=320.)
                .frame(frame(PAPER, 20, 16))
                .show(ui, |ui| self.details(ui));
        }
        CentralPanel::default()
            .frame(frame(CANVAS, 24, 16))
            .show(ui, |ui| self.transcript(ui));
    }

    fn empty_archive(&mut self, ui: &mut Ui) {
        ui.add_space(((ui.available_height() - 148.) / 2.).max(0.));
        ui.vertical_centered(|ui| {
            let Some(snapshot) = &self.snapshot else {
                ui.label(title("보관소 여는 중"));
                return;
            };
            if snapshot.sources.is_empty() {
                ui.label(semibold("첫 기록 폴더를 연결하세요", 20.));
                ui.add_space(3.);
                ui.label(
                    RichText::new("Claude Code와 Codex의 대화를 이 Mac에 보관합니다.")
                        .color(SECONDARY),
                );
                ui.add_space(10.);
                ui.allocate_ui_with_layout(
                    egui::vec2(ui.available_width(), 32.),
                    egui::Layout::left_to_right(Align::Center),
                    |ui| {
                        let button_width = |label: &str| {
                            ui.painter()
                                .layout_no_wrap(
                                    label.to_owned(),
                                    egui::FontId::proportional(13.),
                                    INK,
                                )
                                .size()
                                .x
                        };
                        let buttons =
                            button_width("AI로 설정하기") + button_width("직접 폴더 연결") + 56.;
                        ui.add_space(((ui.available_width() - buttons) * 0.5).max(0.));
                        if primary(ui, "AI로 설정하기").clicked() {
                            self.setup.open();
                            self.change_view(View::Connections);
                        }
                        if ui
                            .add(egui::Button::new("직접 폴더 연결").min_size(egui::vec2(0., 32.)))
                            .clicked()
                        {
                            self.registration.open_form();
                            self.change_view(View::Connections);
                        }
                    },
                );
            } else {
                ui.label(semibold("아직 보관된 대화가 없습니다", 20.));
                ui.label(small(format!(
                    "기록 폴더 {}곳 연결됨 · {}",
                    snapshot.sources.len(),
                    self.status().0
                )));
                if ui.button("연결 상태 보기").clicked() {
                    self.change_view(View::Connections);
                }
            }
        });
    }

    fn list(&mut self, ui: &mut Ui, compact: bool) {
        frame(PAPER, 16, 12).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(title("기록"));
                if self.catalog_ready && !self.query_errors.contains_key(&QueryKind::Catalog) {
                    ui.label(small(format!("세션 {}개", self.filtered().count())));
                }
            });
            if compact {
                self.filter_controls(ui);
            } else {
                ui.horizontal(|ui| {
                    for (value, label) in [
                        (None, "전체"),
                        (Some(Provider::Claude), "Claude Code"),
                        (Some(Provider::Codex), "Codex"),
                    ] {
                        if chip(ui, self.filter.provider == value, label).clicked() {
                            self.filter.provider = value;
                            self.filters_changed();
                        }
                    }
                });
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
                    let row = frame(if selected { PEACH } else { PAPER }, 18, 12)
                        .show(ui, |ui| {
                            ui.set_min_width(ui.available_width());
                            ui.spacing_mut().item_spacing.y = 4.;
                            ui.add(Label::new(semibold(shortened(&s.title, 100), 13.)).truncate());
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
                                Label::new(
                                    mono(s.project.as_deref().unwrap_or("프로젝트 미기록"))
                                        .color(MUTED),
                                )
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
            ui.label(caption(key));
            let text = if key == "도구" {
                medium(value, 13.)
            } else {
                mono(value)
            };
            ui.add(Label::new(text).wrap().selectable(true));
        }
        if s.conflict {
            ui.colored_label(ORANGE, "같은 원본 ID에 다른 이력이 있습니다.");
        }
    }
    fn transcript(&mut self, ui: &mut Ui) {
        if self.from_search && ui.button("‹  검색 결과로 돌아가기").clicked() {
            self.change_view(View::Search);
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
            ui.label(title("선택한 필터에 맞는 세션이 없습니다"));
            if ui.button("필터 초기화").clicked() {
                self.filter = Default::default();
                self.filters_changed();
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
        ui.add_space(8.);
        ScrollArea::vertical()
            .id_salt(("transcript", &s.id, self.offset))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 20.;
                for m in &self.messages {
                    let is_target = self.target == Some(m.sequence);
                    let matched = self
                        .target_range
                        .as_ref()
                        .filter(|(id, _)| is_target && id == &m.id)
                        .map(|(_, range)| range);
                    let block = frame(
                        if is_target && matched.is_none() {
                            PEACH
                        } else {
                            Color32::TRANSPARENT
                        },
                        if is_target { 10 } else { 0 },
                        if is_target { 8 } else { 0 },
                    )
                    .corner_radius(8.)
                    .stroke(if is_target {
                        Stroke::new(1., ORANGE)
                    } else {
                        Stroke::NONE
                    });
                    let response = block.show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 4.;
                        ui.set_min_width(ui.available_width());
                        ui.horizontal_wrapped(|ui| {
                            ui.label(caption(role(&m.role, s.provider)));
                            if let Some(ts) = &m.timestamp {
                                ui.label(
                                    mono_medium(ts.get(11..16).unwrap_or(ts), 11.).color(MUTED),
                                )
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
                        render_body(ui, &m.body, matched)
                    });
                    if self.scroll_target && is_target {
                        if let Some(anchor) = response.inner {
                            ui.scroll_to_rect_animation(
                                anchor,
                                Some(Align::Center),
                                egui::style::ScrollAnimation::none(),
                            );
                        } else {
                            response.response.scroll_to_me(Some(Align::Center));
                        }
                        self.scroll_target = false;
                    }
                }
            });
    }
    fn change_page(&mut self, offset: usize) {
        self.offset = offset;
        self.target = None;
        self.target_range = None;
        self.scroll_target = false;
        self.messages.clear();
        self.refresh_transcript();
    }
}
