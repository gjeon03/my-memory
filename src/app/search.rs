use super::{
    MemoryApp, PAGE, View, search_input_id,
    semantic_search::{RESULT_LIMIT, SearchMode},
    theme::*,
};
use eframe::egui::{self, Align, ComboBox, Key, Label, ScrollArea, Sense, Ui};
use my_memory::{
    Provider, Session,
    runtime::{Query, QueryKind, SearchMatch},
    search_service::{EvidenceCandidate, JobKind, MAX_EVIDENCE_CANDIDATES},
    semantic::SemanticHit,
};
use std::ops::Range;

pub(super) enum ResultRow<'a> {
    Original(&'a SearchMatch),
    Semantic(&'a SemanticHit),
}

impl ResultRow<'_> {
    pub(super) fn message_id(&self) -> &str {
        match self {
            Self::Original(hit) => &hit.message_id,
            Self::Semantic(hit) => &hit.message_id,
        }
    }

    pub(super) fn candidate(self) -> EvidenceCandidate {
        match self {
            Self::Original(hit) => hit.into(),
            Self::Semantic(hit) => hit.into(),
        }
    }

    fn excerpt(&self) -> &str {
        match self {
            Self::Original(hit) => &hit.excerpt,
            Self::Semantic(hit) => &hit.excerpt,
        }
    }

    fn render(&self, ui: &mut Ui) {
        let (session, speaker, time) = match self {
            Self::Original(hit) => {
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
                line.append(&hit.excerpt[..hit.highlight.start], 0., normal.clone());
                line.append(&hit.excerpt[hit.highlight.clone()], 0., mark);
                line.append(&hit.excerpt[hit.highlight.end..], 0., normal);
                ui.add(Label::new(line).wrap());
                (&hit.session, hit.role.as_str(), hit.timestamp.as_deref())
            }
            Self::Semantic(hit) => {
                ui.add(Label::new(egui::RichText::new(&hit.excerpt).size(16.)).wrap());
                (&hit.session, hit.role.as_str(), hit.timestamp.as_deref())
            }
        };
        ui.add(
            Label::new(small(format!(
                "{} · {} · {} · {} · {}",
                role(speaker, session.provider),
                shortened(&session.title, 36),
                provider(session.provider),
                session.project.as_deref().unwrap_or("프로젝트 미기록"),
                date(time)
            )))
            .wrap(),
        );
    }
}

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

    pub(super) fn result_rows(&self) -> impl Iterator<Item = ResultRow<'_>> {
        let (original, semantic) = match self.search.mode {
            SearchMode::Original => (self.hits.as_slice(), &[][..]),
            SearchMode::Semantic => (&[][..], self.search.hits.as_slice()),
        };
        original
            .iter()
            .map(ResultRow::Original)
            .chain(semantic.iter().map(ResultRow::Semantic))
            .take(self.hit_limit)
    }

    pub(super) fn open_hit(&mut self, index: usize) {
        let Some(row) = self.result_rows().nth(index) else {
            return;
        };
        let (session, sequence, matched_range) = match row {
            ResultRow::Original(hit) => (hit.session.clone(), hit.sequence, None),
            ResultRow::Semantic(hit) => (
                hit.session.clone(),
                hit.sequence,
                Some((hit.message_id.clone(), hit.byte_range.clone())),
            ),
        };
        self.hit_index = index;
        self.open_source(session, sequence, matched_range);
    }

    pub(super) fn open_source(
        &mut self,
        session: Session,
        sequence: usize,
        matched_range: Option<(String, Range<usize>)>,
    ) {
        let id = session.id.clone();
        if let Some(old) = self.catalog.iter_mut().find(|s| s.id == id) {
            if old.message_count <= session.message_count {
                *old = session;
            }
        } else {
            self.catalog.push(session);
        }
        // Replace any catalog request issued before this committed search hit was visible.
        self.request(Query::Catalog);
        self.from_search = true;
        self.change_view(View::Records);
        self.select(id, Some(sequence));
        self.target_range = matched_range;
        self.sync_selection(true);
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
        self.change_view(View::Records);
        if self.filter != Default::default() {
            self.filter = Default::default();
            self.filters_changed();
        }
        self.from_search = true;
        self.select(id, seq);
        self.sync_selection(true);
        true
    }

    pub(super) fn search_view(&mut self, ui: &mut Ui) {
        let mut bounds = ui.available_rect_before_wrap();
        let width = bounds.width().min(780.);
        bounds.set_left(bounds.center().x - width * 0.5);
        bounds.set_width(width);
        let layout = egui::UiBuilder::new()
            .max_rect(bounds)
            .layout(egui::Layout::top_down(Align::Min));
        ui.scope_builder(layout, |ui| {
            frame(PAPER, 16, 15)
                .stroke(egui::Stroke::new(1., BORDER))
                .corner_radius(5.)
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.label(title("검색"));
                        for (mode, label) in [
                            (SearchMode::Original, "원문"),
                            (SearchMode::Semantic, "의미"),
                        ] {
                            if ui
                                .selectable_label(self.search.mode == mode, label)
                                .clicked()
                            {
                                self.change_search_mode(mode);
                            }
                        }
                        ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                            if ui.small_button("기록으로").clicked() {
                                self.change_view(View::Records);
                            }
                        });
                    });
                    self.filter_controls(ui);
                    ui.separator();
                    ScrollArea::vertical()
                        .id_salt(("search_results", &self.text, self.search.mode as u8))
                        .max_height(ui.available_height())
                        .show(ui, |ui| self.search_content(ui));
                });
        });
    }

    fn search_content(&mut self, ui: &mut Ui) {
        let semantic = self.search.mode == SearchMode::Semantic;
        if semantic {
            self.semantic_controls(ui);
            ui.separator();
        }
        if self.text.trim().is_empty() {
            ui.label(small("검색어 또는 앱 내부 참조를 입력하세요."));
            return;
        }
        let keyboard = ui.memory(|mem| mem.focused().is_none_or(|id| id == search_input_id()));
        if self.text.starts_with("my-memory://session/") {
            if (primary(ui, "참조 열기").clicked()
                || (keyboard && ui.input(|i| i.key_pressed(Key::Enter))))
                && !self.open_reference()
            {
                self.error = Some("이 보관소에서 참조한 원문을 찾을 수 없습니다.".into());
            }
            return;
        }
        if semantic {
            if !self.semantic_results_ready(ui) {
                return;
            }
        } else {
            if self.search_busy {
                ui.label(small("원문 검색 중"));
                return;
            }
            if self.query_failure(ui, QueryKind::Search) {
                return;
            }
        }
        let count = if semantic {
            self.search.hits.len()
        } else {
            self.hits.len()
        };
        let shown = count.min(self.hit_limit);
        let more = count > shown;
        ui.label(small(if semantic && shown == RESULT_LIMIT {
            format!("의미 검색 · 상위 {shown}개 표시")
        } else if more {
            format!("검색 결과 · {shown}개 표시")
        } else {
            format!("검색 결과 {shown}개")
        }));
        if shown == 0 {
            ui.label("일치하는 발언이 없습니다.");
            return;
        }

        let mut selected = self
            .search
            .evidence
            .selection(self.result_rows().map(|row| row.message_id().to_owned()));
        let view = self.view;
        self.evidence_controls(ui, &selected);
        if self.view != view {
            return;
        }
        if self.search.evidence.expanded {
            ui.label(small(
                "아래 결과에서 근거 확인에 보낼 발언을 선택할 수 있습니다.",
            ));
        }
        let mut keyboard_move = false;
        if keyboard && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::ArrowDown)) {
            self.hit_index = (self.hit_index + 1).min(shown - 1);
            keyboard_move = true;
        }
        if keyboard && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::ArrowUp)) {
            self.hit_index = self.hit_index.saturating_sub(1);
            keyboard_move = true;
        }
        let mut open =
            (keyboard && ui.input(|i| i.key_pressed(Key::Enter))).then_some(self.hit_index);
        let mut changed = false;
        let busy = self.search.active(JobKind::Evidence);
        for (index, result) in self.result_rows().enumerate() {
            let current = self.hit_index == index;
            ui.push_id(index, |ui| {
                if self.search.evidence.expanded {
                    let mut include = selected.contains(result.message_id());
                    let can_select = include || selected.len() < MAX_EVIDENCE_CANDIDATES;
                    let response = ui.add_enabled(
                        can_select && !busy,
                        egui::Checkbox::new(&mut include, format!("결과 {} 근거 후보", index + 1)),
                    );
                    if response.changed() {
                        if include {
                            selected.insert(result.message_id().to_owned());
                        } else {
                            selected.remove(result.message_id());
                        }
                        changed = true;
                    }
                }
                let row = frame(if current { PEACH } else { PAPER }, 9, 8)
                    .corner_radius(4.)
                    .show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        result.render(ui);
                    })
                    .response
                    .interact(Sense::click())
                    .on_hover_cursor(egui::CursorIcon::PointingHand);
                row.widget_info(|| {
                    egui::WidgetInfo::labeled(
                        egui::Role::Button,
                        true,
                        shortened(result.excerpt(), 80),
                    )
                });
                if row.clicked() {
                    open = Some(index);
                }
                if current && keyboard_move {
                    row.scroll_to_me(None);
                }
            });
        }
        if changed {
            self.search.evidence.set_selection(selected);
            self.search.invalidate_evidence();
        }
        if more && ui.button("결과 더 보기").clicked() {
            self.hit_limit += PAGE;
            if semantic {
                self.hit_limit = self.hit_limit.min(RESULT_LIMIT);
                self.refresh_semantic_search();
            } else {
                self.refresh_search();
            }
        }
        if let Some(index) = open {
            self.open_hit(index);
        }
    }
}
