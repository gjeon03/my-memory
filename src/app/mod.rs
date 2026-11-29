mod connections;
mod evidence;
mod mcp_connection;
mod pinloom_import;
mod records;
mod search;
mod semantic_search;
mod theme;

use anyhow::Result;
use eframe::egui::{self, CentralPanel, Context, Key, Panel, RichText, TextEdit, Ui};
use my_memory::runtime::{
    Answer, Command, Event, Query, QueryKind, Runtime, SearchMatch, Snapshot,
};
use my_memory::{Message, Provider, Session, SessionFilter};
use semantic_search::SearchUi;
use std::{collections::BTreeMap, ops::Range, path::Path};
use theme::*;

const PAGE: usize = 25;

fn search_input_id() -> egui::Id {
    egui::Id::unique("search_input")
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum View {
    Records,
    Search,
    Connections,
}

pub struct MemoryApp {
    // Reap the model before joining the archive threads on shutdown.
    search: SearchUi,
    runtime: Runtime,
    generations: BTreeMap<QueryKind, u64>,
    query_errors: BTreeMap<QueryKind, (u64, String)>,
    catalog_ready: bool,
    snapshot: Option<Snapshot>,
    collecting: bool,
    error: Option<String>,
    catalog: Vec<Session>,
    filter: SessionFilter,
    view: View,
    list_page: usize,
    session: Option<String>,
    offset: usize,
    messages: Vec<Message>,
    target: Option<usize>,
    target_range: Option<(String, Range<usize>)>,
    scroll_target: bool,
    text: String,
    hits: Vec<SearchMatch>,
    search_busy: bool,
    hit_index: usize,
    hit_limit: usize,
    from_search: bool,
    focus_search: bool,
    registration: connections::Registration,
    pinloom_import: pinloom_import::ImportUi,
    mcp_connection: mcp_connection::McpConnection,
}

impl MemoryApp {
    pub fn new(ctx: &Context, data_dir: &Path) -> Result<Self> {
        theme::install(ctx);
        let ctx = ctx.clone();
        let repaint = ctx.clone();
        let runtime = Runtime::start(data_dir, move || repaint.request_repaint())?;
        let mut app = Self {
            search: SearchUi::new(&ctx, data_dir),
            runtime,
            generations: BTreeMap::new(),
            query_errors: BTreeMap::new(),
            catalog_ready: false,
            snapshot: None,
            collecting: false,
            error: None,
            catalog: Vec::new(),
            filter: SessionFilter::default(),
            view: View::Records,
            list_page: 0,
            session: None,
            offset: 0,
            messages: vec![],
            target: None,
            target_range: None,
            scroll_target: false,
            text: String::new(),
            hits: vec![],
            search_busy: false,
            hit_index: 0,
            hit_limit: PAGE,
            from_search: false,
            focus_search: false,
            registration: Default::default(),
            pinloom_import: Default::default(),
            mcp_connection: mcp_connection::McpConnection::new(data_dir),
        };
        app.request(Query::Catalog);
        Ok(app)
    }
    fn request(&mut self, query: Query) {
        let kind = query.kind();
        let generation = self.generations.entry(kind).or_default();
        *generation += 1;
        if let Err(e) = self.runtime.query(*generation, query) {
            self.query_errors.insert(kind, (*generation, e.to_string()));
            if kind == QueryKind::Search {
                self.search_busy = false;
            }
        }
    }
    fn retry_query(&mut self, kind: QueryKind) {
        match kind {
            QueryKind::Catalog => self.request(Query::Catalog),
            QueryKind::Search => self.refresh_search(),
            QueryKind::Transcript => self.refresh_transcript(),
        }
    }

    fn query_failure(&mut self, ui: &mut Ui, kind: QueryKind) -> bool {
        let Some((generation, message)) = self.query_errors.get(&kind) else {
            return false;
        };
        if self.generations.get(&kind) != Some(generation) {
            ui.label(small("다시 조회하는 중"));
            return true;
        }
        let title = match kind {
            QueryKind::Catalog => "세션 목록을 읽지 못했습니다.",
            QueryKind::Search => "원문 검색에 실패했습니다.",
            QueryKind::Transcript => "이 페이지의 원문을 읽지 못했습니다.",
        };
        ui.colored_label(RED, title);
        ui.label(small(message));
        if ui.button("다시 시도").clicked() {
            self.retry_query(kind);
        }
        true
    }

    fn command(&mut self, cmd: Command) {
        if let Err(e) = self.runtime.command(cmd) {
            self.error = Some(e.to_string());
        }
    }
    fn refresh_transcript(&mut self) {
        if let Some(session) = &self.session {
            self.request(Query::Transcript {
                session: session.clone(),
                offset: self.offset,
                limit: PAGE,
            });
        }
    }
    fn refresh_search(&mut self) {
        self.search_busy = true;
        self.request(Query::Search {
            text: self.text.clone(),
            filter: self.filter.clone(),
            limit: self.hit_limit + 1,
        });
    }
    fn select(&mut self, id: String, target: Option<usize>) {
        self.session = Some(id);
        self.offset = target.unwrap_or_default() / PAGE * PAGE;
        self.target = target;
        self.target_range = None;
        self.scroll_target = target.is_some();
        self.messages.clear();
        self.refresh_transcript();
    }
    fn sync_selection(&mut self, reveal_selected: bool) {
        let visible: Vec<_> = self.filtered().map(|s| s.id.clone()).collect();
        if let Some(index) = visible
            .iter()
            .position(|s| Some(s) == self.session.as_ref())
        {
            self.list_page = if reveal_selected {
                index / PAGE
            } else {
                self.list_page.min(visible.len().saturating_sub(1) / PAGE)
            };
        } else if let Some(first) = visible.first() {
            self.list_page = 0;
            self.select(first.clone(), None);
        } else {
            self.list_page = 0;
            self.session = None;
            self.messages.clear();
            *self.generations.entry(QueryKind::Transcript).or_default() += 1;
        }
    }
    fn filtered(&self) -> impl Iterator<Item = &Session> {
        self.catalog.iter().filter(|s| {
            self.filter.provider.is_none_or(|p| s.provider == p)
                && self
                    .filter
                    .project
                    .as_ref()
                    .is_none_or(|p| s.project.as_ref() == Some(p))
        })
    }
    fn filters_changed(&mut self) {
        self.list_page = 0;
        self.sync_selection(true);
        self.search.coverage = None;
        self.request_coverage();
        self.search_scope_changed();
    }
    fn refresh_archive_queries(&mut self) {
        self.request(Query::Catalog);
        self.refresh_transcript();
        self.refresh_after_collection();
    }

    fn listen(&mut self) {
        while let Ok(event) = self.runtime.events.try_recv() {
            match event {
                Event::Collecting => self.collecting = true,
                Event::Collected(snapshot) => {
                    self.collecting = false;
                    self.snapshot = Some(snapshot);
                    self.refresh_archive_queries();
                }
                Event::Error(msg) => {
                    self.collecting = false;
                    self.error = Some(msg);
                }
                Event::PinloomInspected { token, result } => {
                    self.pinloom_import.inspected(token, result);
                }
                Event::PinloomCancelled { token } => {
                    self.pinloom_import.cancelled(token);
                }
                Event::PinloomProgress { token, report } => {
                    self.pinloom_import.progress(token, report);
                }
                Event::PinloomFinished {
                    token,
                    report,
                    imports,
                } => {
                    let changed = report.sessions_completed != 0;
                    if self.pinloom_import.finished(token, report) && changed {
                        if let (Some(snapshot), Some(imports)) = (&mut self.snapshot, imports) {
                            snapshot.pinloom_imports = imports;
                        }
                        self.search.invalidate_evidence();
                        self.refresh_archive_queries();
                    }
                }
                Event::Answer {
                    generation,
                    kind,
                    result,
                } if self.generations.get(&kind) == Some(&generation) => {
                    if kind == QueryKind::Search {
                        self.search_busy = false;
                    }
                    if result.is_ok() {
                        self.query_errors.remove(&kind);
                    }
                    match result {
                        Ok(Answer::Catalog(rows)) => {
                            self.catalog_ready = true;
                            self.catalog = rows;
                            self.sync_selection(false);
                        }
                        Ok(Answer::Search(rows)) => {
                            if let Some(selected) = self.hits.get(self.hit_index)
                                && let Some(position) = rows.iter().position(|r| {
                                    r.session.id == selected.session.id
                                        && r.sequence == selected.sequence
                                })
                            {
                                self.hit_index = position;
                            }
                            self.hits = rows;
                            self.reconcile_evidence_candidates();
                            self.hit_index = self
                                .hit_index
                                .min(self.hits.len().min(self.hit_limit).saturating_sub(1));
                        }
                        Ok(Answer::Transcript(rows)) => self.messages = rows,
                        Err(e) => {
                            self.query_errors.insert(kind, (generation, e));
                        }
                    }
                }
                Event::Answer { .. } => {}
            }
        }
        self.listen_search();
    }
    fn status(&self) -> (&'static str, egui::Color32) {
        let Some(s) = &self.snapshot else {
            return ("보관소 여는 중", MUTED);
        };
        if self.collecting {
            ("수집 중", BLUE)
        } else if s.sources.iter().any(|s| s.enabled && s.error.is_some())
            || !s.watch_errors.is_empty()
        {
            ("연결 확인 필요", RED)
        } else if s.sources.is_empty() {
            ("연결된 폴더 없음", MUTED)
        } else if s.watching.is_empty() {
            ("수집 일시정지", MUTED)
        } else {
            ("새 기록 대기 중", GREEN)
        }
    }
    fn bar(&mut self, ui: &mut Ui, compact: bool) {
        let cmd_f = ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, Key::F));
        if cmd_f {
            self.change_view(View::Search);
            self.focus_search = true;
        }
        ui.horizontal_centered(|ui| {
            ui.strong("My Memory");
            ui.add_space(8.);
            let edit = ui.add(
                TextEdit::singleline(&mut self.text)
                    .id(search_input_id())
                    .hint_text("기록에서 검색     ⌘F")
                    .desired_width(if compact { 170. } else { 285. })
                    .margin(egui::vec2(9., 6.)),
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
                if ui
                    .selectable_label(self.view == View::Records, "기록")
                    .clicked()
                {
                    self.change_view(View::Records);
                }
                if ui
                    .selectable_label(self.view == View::Connections, "연결")
                    .clicked()
                {
                    self.change_view(View::Connections);
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let (status, color) = self.status();
                ui.label(RichText::new(format!("●  {status}")).color(color).size(13.));
            });
        });
    }
    fn sidebar(&mut self, ui: &mut Ui) {
        if ui
            .selectable_label(self.view == View::Records, "기록")
            .clicked()
        {
            self.change_view(View::Records);
        }
        if ui
            .selectable_label(self.view == View::Connections, "연결")
            .clicked()
        {
            self.change_view(View::Connections);
        }
        ui.add_space(17.);
        ui.label(small("도구"));
        for p in [None, Some(Provider::Claude), Some(Provider::Codex)] {
            if ui
                .selectable_label(self.filter.provider == p, p.map_or("모든 도구", provider))
                .clicked()
            {
                self.filter.provider = p;
                if self.view == View::Connections {
                    self.change_view(View::Records);
                }
                self.filters_changed();
            }
        }
        ui.add_space(17.);
        ui.label(small("프로젝트 경로"));
        if ui
            .selectable_label(self.filter.project.is_none(), "모든 프로젝트")
            .clicked()
        {
            self.filter.project = None;
            self.filters_changed();
        }
        let projects: std::collections::BTreeSet<_> = self
            .catalog
            .iter()
            .filter_map(|s| s.project.as_deref())
            .collect();
        let mut project = None;
        egui::ScrollArea::vertical()
            .id_salt("sidebar_projects")
            .max_height((ui.available_height() - 90.).max(60.))
            .show(ui, |ui| {
                for p in projects {
                    if ui
                        .add(
                            egui::Button::selectable(self.filter.project.as_deref() == Some(p), p)
                                .truncate(),
                        )
                        .on_hover_text(p)
                        .clicked()
                    {
                        project = Some(p.to_owned());
                    }
                }
            });
        if let Some(p) = project {
            self.filter.project = Some(p);
            self.filters_changed();
        }
        ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
            ui.label(small("창을 닫으면 수집이 종료됩니다."));
            let n = self.snapshot.as_ref().map_or(0, |s| s.sources.len());
            ui.strong(format!("소스 {n}곳 연결됨"));
        });
    }
}

impl eframe::App for MemoryApp {
    fn ui(&mut self, ui: &mut Ui, _: &mut eframe::Frame) {
        self.listen();
        let width = ui.available_width();
        let compact = width < 940.;
        Panel::top("toolbar")
            .exact_size(48.)
            .frame(frame(SIDE, 14, 6))
            .show(ui, |ui| self.bar(ui, compact));
        if let Some(msg) = self.error.clone() {
            Panel::top("error")
                .resizable(false)
                .frame(frame(PEACH, 12, 6))
                .show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.colored_label(RED, msg);
                        if ui.small_button("닫기").clicked() {
                            self.error = None;
                        }
                    });
                });
        }
        if !compact {
            Panel::left("sidebar")
                .default_size(166.)
                .size_range(145.0..=200.)
                .resizable(true)
                .frame(frame(SIDE, 12, 16))
                .show(ui, |ui| self.sidebar(ui));
        }
        match self.view {
            View::Records => self.records(ui, width),
            View::Search => {
                CentralPanel::default()
                    .frame(frame(CANVAS, 20, 18))
                    .show(ui, |ui| self.search_view(ui))
                    .inner
            }
            View::Connections => {
                CentralPanel::default()
                    .frame(frame(PAPER, 22, 20))
                    .show(ui, |ui| self.connections(ui))
                    .inner
            }
        }
        self.tick_search(ui.ctx());
    }
}

#[cfg(test)]
mod tests;
