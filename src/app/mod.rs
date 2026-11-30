mod connections;
mod evidence;
mod mcp_connection;
mod records;
mod search;
mod semantic_search;
mod setup;
mod shell;
mod theme;

use anyhow::Result;
use eframe::egui::{self, CentralPanel, Context, Panel, Ui};
use my_memory::runtime::{
    Answer, Command, Event, Query, QueryKind, Runtime, SearchMatch, Snapshot,
};
use my_memory::{Message, Session, SessionFilter};
use semantic_search::SearchUi;
use std::{
    collections::BTreeMap,
    ops::Range,
    path::{Path, PathBuf},
};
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
    setup: setup::SetupUi,
    data_dir: PathBuf,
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
            setup: setup::SetupUi::new(data_dir),
            data_dir: data_dir.to_owned(),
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
                Event::RegistrationFinished(result) => self.registration.finish(result),
                Event::Error(msg) => {
                    self.collecting = false;
                    self.error = Some(msg);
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
}

impl eframe::App for MemoryApp {
    fn ui(&mut self, ui: &mut Ui, _: &mut eframe::Frame) {
        self.shell(ui);
    }
}

impl MemoryApp {
    fn shell(&mut self, ui: &mut Ui) {
        self.listen();
        let width = ui.available_width();
        let compact = width < 940.;
        Panel::top("toolbar")
            .exact_size(52.)
            .frame(frame(SIDE, 16, 0))
            .show(ui, |ui| self.bar(ui, compact));
        if let Some(msg) = self.error.clone() {
            Panel::top("error")
                .resizable(false)
                .frame(frame(ERROR_BG, 12, 6))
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
                .exact_size(224.)
                .resizable(false)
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
                    .frame(frame(CANVAS, if compact { 16 } else { 32 }, 20))
                    .show(ui, |ui| self.connections(ui))
                    .inner
            }
        }
        self.tick_search(ui.ctx());
    }
}

#[cfg(test)]
mod tests;
