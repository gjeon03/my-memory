use super::{MemoryApp, PAGE, View, theme::*};
use eframe::egui::{self, Align, ComboBox, Key, Label, ScrollArea, Sense, Ui};
use my_memory::Provider;

impl MemoryApp {
    pub(super) fn filter_controls(&mut self, ui: &mut Ui) {
        let previous = self.filter.clone();
        ui.horizontal_wrapped(|ui| {
            ComboBox::from_id_salt("filter_provider")
                .width(95.)
                .selected_text(self.filter.provider.map_or("모든 도구", provider))
                .show_ui(ui, |ui| {
                    for value in [None, Some(Provider::Claude), Some(Provider::Codex)] {
                        ui.selectable_value(
                            &mut self.filter.provider,
                            value,
                            value.map_or("모든 도구", provider),
                        );
                    }
                });
            let projects: std::collections::BTreeSet<_> = self
                .catalog
                .iter()
                .filter_map(|s| s.project.as_ref())
                .collect();
            ComboBox::from_id_salt("filter_project")
                .width(135.)
                .selected_text(shortened(
                    self.filter.project.as_deref().unwrap_or("모든 프로젝트"),
                    24,
                ))
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.filter.project, None, "모든 프로젝트");
                    for p in projects {
                        ui.selectable_value(&mut self.filter.project, Some(p.clone()), p);
                    }
                });
        });
        if self.filter != previous {
            self.filters_changed();
        }
    }
    pub(super) fn open_hit(&mut self, index: usize) {
        let Some(hit) = self.hits.get(index) else {
            return;
        };
        let (id, sequence) = (hit.session.id.clone(), hit.sequence);
        self.hit_index = index;
        self.from_search = true;
        self.view = View::Records;
        self.select(id, Some(sequence));
        self.sync_selection();
    }
    pub(super) fn open_reference(&mut self) -> bool {
        let Some(tail) = self.text.strip_prefix("my-memory://session/") else {
            return false;
        };
        let (id, seq) = if let Some((id, n)) = tail.split_once("/message/") {
            let Ok(n) = n.parse() else {
                return false;
            };
            (id, Some(n))
        } else {
            (tail, None)
        };
        let Some(s) = self
            .catalog
            .iter()
            .find(|s| s.id == id && seq.is_none_or(|n| n < s.message_count))
        else {
            return false;
        };
        let id = s.id.clone();
        self.filter = Default::default();
        self.from_search = true;
        self.view = View::Records;
        self.select(id, seq);
        self.sync_selection();
        true
    }
    pub(super) fn search_view(&mut self, ui: &mut Ui) {
        let available = ui.available_width();
        ui.horizontal(|ui| {
            ui.add_space(((available - 790.) / 2.).max(0.));
            ui.vertical(|ui| {
                ui.set_width((available - 10.).clamp(150., 780.));
                frame(PAPER, 16, 15)
                    .stroke(egui::Stroke::new(1., BORDER))
                    .corner_radius(5.)
                    .show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        ui.horizontal(|ui| {
                            ui.label(title("원문 검색"));
                            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                                if ui.small_button("기록으로").clicked() {
                                    self.view = View::Records;
                                }
                            });
                        });
                        self.filter_controls(ui);
                        ui.separator();
                        if self.text.is_empty() {
                            ui.label(small("검색어 또는 앱 내부 참조를 입력하세요."));
                            return;
                        }
                        if self.text.starts_with("my-memory://session/") {
                            if (primary(ui, "참조 열기").clicked()
                                || ui.input(|i| i.key_pressed(Key::Enter)))
                                && !self.open_reference()
                            {
                                self.error =
                                    Some("이 보관소에서 참조한 원문을 찾을 수 없습니다.".into());
                            }
                            return;
                        }
                        if self.search_busy {
                            ui.label(small("원문 검색 중"));
                            return;
                        }
                        let shown = self.hits.len().min(self.hit_limit);
                        let more = self.hits.len() > shown;
                        ui.label(small(if more {
                            format!("검색 결과 · {shown}개 표시")
                        } else {
                            format!("검색 결과 {shown}개")
                        }));
                        if shown == 0 {
                            ui.label("일치하는 발언이 없습니다.");
                            return;
                        }
                        let mut keyboard_move = false;
                        if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::ArrowDown)) {
                            self.hit_index = (self.hit_index + 1).min(shown - 1);
                            keyboard_move = true;
                        }
                        if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::ArrowUp)) {
                            self.hit_index = self.hit_index.saturating_sub(1);
                            keyboard_move = true;
                        }
                        let mut open = ui
                            .input(|i| i.key_pressed(Key::Enter))
                            .then_some(self.hit_index);
                        ScrollArea::vertical()
                            .id_salt(("search_results", &self.text))
                            .max_height((ui.available_height() - 42.).max(100.))
                            .show(ui, |ui| {
                                for (index, hit) in self.hits.iter().take(shown).enumerate() {
                                    let selected = self.hit_index == index;
                                    let row = frame(if selected { PEACH } else { PAPER }, 9, 8)
                                        .corner_radius(4.)
                                        .show(ui, |ui| {
                                            ui.set_min_width(ui.available_width());
                                            let mut line = egui::text::LayoutJob::default();
                                            let normal = egui::TextFormat {
                                                font_id: egui::FontId::proportional(16.),
                                                color: INK,
                                                ..Default::default()
                                            };
                                            let mark = egui::TextFormat {
                                                background: egui::Color32::from_rgb(255, 211, 175),
                                                ..normal.clone()
                                            };
                                            line.append(
                                                &hit.excerpt[..hit.highlight.start],
                                                0.,
                                                normal.clone(),
                                            );
                                            line.append(
                                                &hit.excerpt[hit.highlight.clone()],
                                                0.,
                                                mark,
                                            );
                                            line.append(
                                                &hit.excerpt[hit.highlight.end..],
                                                0.,
                                                normal,
                                            );
                                            ui.add(Label::new(line).wrap());
                                            ui.add(
                                                Label::new(small(format!(
                                                    "{} · {} · {} · {} · {}",
                                                    role(&hit.role, hit.session.provider),
                                                    shortened(&hit.session.title, 36),
                                                    provider(hit.session.provider),
                                                    hit.session
                                                        .project
                                                        .as_deref()
                                                        .unwrap_or("프로젝트 미기록"),
                                                    date(hit.timestamp.as_deref())
                                                )))
                                                .wrap(),
                                            );
                                        })
                                        .response
                                        .interact(Sense::click())
                                        .on_hover_cursor(egui::CursorIcon::PointingHand);
                                    row.widget_info(|| {
                                        egui::WidgetInfo::labeled(
                                            egui::Role::Button,
                                            true,
                                            shortened(&hit.excerpt, 80),
                                        )
                                    });
                                    if row.clicked() {
                                        open = Some(index);
                                    }
                                    if selected && keyboard_move {
                                        row.scroll_to_me(None);
                                    }
                                }
                                if more && ui.button("결과 더 보기").clicked() {
                                    self.hit_limit += PAGE;
                                    self.refresh_search();
                                }
                            });
                        if let Some(index) = open {
                            self.open_hit(index);
                        }
                    });
            });
        });
    }
}
