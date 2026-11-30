use super::{MemoryApp, View, search_input_id, theme::*};
use eframe::egui::{self, Align, Align2, Button, Key, Layout, RichText, TextEdit, Ui};
use my_memory::Provider;
use std::collections::BTreeSet;

fn nav_row(ui: &mut Ui, text: RichText, selected: bool, height: f32) -> egui::Response {
    let mut button = Button::new(())
        .left_text(text)
        .truncate()
        .selected(selected)
        .frame_when_inactive(selected)
        .min_size(egui::vec2(ui.available_width(), height))
        .stroke(egui::Stroke::NONE)
        .corner_radius(6.);
    if selected {
        button = button.fill(NEUTRAL_SELECTED);
    }
    ui.add(button)
}

impl MemoryApp {
    pub(super) fn bar(&mut self, ui: &mut Ui, compact: bool) {
        if ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, Key::F)) {
            self.change_view(View::Search);
            self.focus_search = true;
        }
        ui.horizontal_centered(|ui| {
            ui.spacing_mut().item_spacing.x = if compact { 8. } else { 16. };
            ui.label(semibold("My Memory", 13.));
            let width =
                (ui.available_width() - if compact { 240. } else { 170. }).clamp(150., 460.);
            let focused = ui.memory(|m| m.has_focus(search_input_id()));
            let input_frame = frame(PAPER, 12, 0)
                .corner_radius(8.)
                .stroke(egui::Stroke::new(
                    1.,
                    if focused { MUTED } else { BUTTON_BORDER },
                ));
            let edit = ui.add(
                TextEdit::singleline(&mut self.text)
                    .id(search_input_id())
                    .hint_text("기록에서 검색")
                    .desired_width(width)
                    .min_size(egui::vec2(0., 32.))
                    .align(Align2::LEFT_CENTER)
                    .suffix(mono_medium("⌘F", 11.).color(MUTED))
                    .frame(input_frame),
            );
            if self.focus_search {
                edit.request_focus();
                self.focus_search = false;
            }
            if edit.clicked() || edit.changed() {
                self.change_view(View::Search);
            }
            if edit.changed() {
                self.search_scope_changed();
            }
            if compact {
                for (view, label) in [(View::Records, "기록"), (View::Connections, "연결")] {
                    if chip(ui, self.view == view, label).clicked() {
                        self.change_view(view);
                    }
                }
            }
            let (status, color) = self.status();
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 8.;
                ui.label(small(status).color(if color == RED { RED } else { MUTED }));
                let (rect, _) = ui.allocate_exact_size(egui::vec2(8., 8.), egui::Sense::hover());
                if color == RED {
                    ui.painter().rect_filled(rect, 2., RED);
                } else if self.collecting {
                    ui.painter()
                        .circle_stroke(rect.center(), 3.5, egui::Stroke::new(1.5, color));
                } else {
                    ui.painter().circle_filled(rect.center(), 4., color);
                }
            });
        });
    }

    pub(super) fn sidebar(&mut self, ui: &mut Ui) {
        let available = (ui.available_height() - 75.).max(80.);
        egui::ScrollArea::vertical()
            .id_salt("sidebar_sections")
            .max_height(available)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 2.;
                for (view, label) in [
                    (View::Records, "기록"),
                    (View::Search, "검색"),
                    (View::Connections, "연결"),
                ] {
                    let selected = self.view == view;
                    let text = if selected {
                        semibold(label, 13.)
                    } else {
                        RichText::new(label)
                    };
                    if nav_row(ui, text, selected, 32.).clicked() {
                        self.change_view(view);
                        self.focus_search = view == View::Search;
                    }
                }
                ui.add_space(20.);
                frame(SIDE, 10, 3).show(ui, |ui| ui.label(caption("도구")));
                for p in [None, Some(Provider::Claude), Some(Provider::Codex)] {
                    let selected = self.filter.provider == p && p.is_some();
                    if nav_row(
                        ui,
                        RichText::new(p.map_or("모든 도구", provider)),
                        selected,
                        30.,
                    )
                    .clicked()
                    {
                        self.filter.provider = p;
                        if self.view == View::Connections {
                            self.change_view(View::Records);
                        }
                        self.filters_changed();
                    }
                }
                ui.add_space(20.);
                frame(SIDE, 10, 3).show(ui, |ui| ui.label(caption("프로젝트 경로")));
                let projects: BTreeSet<_> = self
                    .catalog
                    .iter()
                    .filter_map(|s| s.project.as_deref())
                    .collect();
                let mut choice = None;
                for path in std::iter::once(None).chain(projects.into_iter().map(Some)) {
                    let label = path.unwrap_or("모든 프로젝트");
                    let text = path.map_or_else(|| RichText::new(label), mono);
                    if nav_row(
                        ui,
                        text,
                        path.is_some() && self.filter.project.as_deref() == path,
                        30.,
                    )
                    .on_hover_text(label)
                    .clicked()
                    {
                        choice = Some(path.map(str::to_owned));
                    }
                }
                if let Some(path) = choice {
                    self.filter.project = path;
                    if self.view == View::Connections {
                        self.change_view(View::Records);
                    }
                    self.filters_changed();
                }
            });
        ui.add_space((ui.available_height() - 60.).max(0.));
        card(CANVAS, 10, 9).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 3.;
            let count = self.snapshot.as_ref().map(|s| s.sources.len());
            let text =
                count.map_or_else(|| "보관소 여는 중".into(), |n| format!("소스 {n}곳 연결됨"));
            ui.label(semibold(text, 12.));
            ui.label(small("창을 닫으면 수집이 종료됩니다."));
        });
    }
}
