use std::collections::{BTreeMap, HashMap, HashSet};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher};

use crate::{
    Archive, CollectionReport, Message, SearchHit, Session, SessionFilter, Source, lock_writer,
    sources::InspectedSource,
};

const DEBOUNCE: Duration = Duration::from_millis(350);
const MAX_BURST: Duration = Duration::from_secs(2);
const FALLBACK: Duration = Duration::from_secs(300);

pub enum Command {
    Register(InspectedSource),
    ReviewSourceRequest { id: String, accept: bool },
    SetEnabled(i64, bool),
    Rescan,
}

enum Wake {
    Command(Command),
    Changed,
    InboxChanged,
    InboxWatchError,
    WatchError(String),
    Stop,
}

pub enum Query {
    Catalog,
    Search {
        text: String,
        filter: SessionFilter,
        limit: usize,
    },
    Transcript {
        session: String,
        offset: usize,
        limit: usize,
    },
}

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord, Clone, Copy)]
pub enum QueryKind {
    Catalog,
    Search,
    Transcript,
}

impl Query {
    pub fn kind(&self) -> QueryKind {
        match self {
            Self::Catalog => QueryKind::Catalog,
            Self::Search { .. } => QueryKind::Search,
            Self::Transcript { .. } => QueryKind::Transcript,
        }
    }
}

pub struct SearchMatch {
    pub session: Session,
    pub message_id: String,
    pub sequence: usize,
    pub role: String,
    pub timestamp: Option<String>,
    pub byte_range: std::ops::Range<usize>,
    pub excerpt: String,
    pub highlight: std::ops::Range<usize>,
}

impl SearchMatch {
    fn from_hit(hit: SearchHit, folded_query: &str) -> Self {
        let body = hit.message.body;
        let found = body.to_ascii_lowercase().find(folded_query);
        let at = found.unwrap_or(0);
        let start = body[..at]
            .char_indices()
            .rev()
            .nth(18)
            .map_or(0, |(i, _)| i);
        let mut excerpt = if start > 0 {
            "…".to_owned()
        } else {
            String::new()
        };
        let prefix_bytes = excerpt.len();
        let mut chars = body[start..].char_indices();
        let limit = chars.nth(160).map_or(body.len(), |(i, _)| start + i);
        excerpt.push_str(&body[start..limit]);
        if limit < body.len() {
            excerpt.push('…');
        }
        let begin = prefix_bytes + at - start;
        let end = found.map_or(begin, |_| {
            prefix_bytes + (at + folded_query.len()).min(limit) - start
        });
        Self {
            session: hit.session,
            message_id: hit.message.id,
            sequence: hit.message.sequence,
            role: hit.message.role,
            timestamp: hit.message.timestamp,
            byte_range: start..limit,
            excerpt,
            highlight: begin..end,
        }
    }

    pub fn source_excerpt(&self) -> &str {
        let prefix = usize::from(self.byte_range.start > 0) * '…'.len_utf8();
        &self.excerpt[prefix..prefix + self.byte_range.len()]
    }
}

pub enum Answer {
    Catalog(Vec<Session>),
    Search(Vec<SearchMatch>),
    Transcript(Vec<Message>),
}

#[derive(Clone, Default)]
pub struct Snapshot {
    pub sources: Vec<Source>,
    pub source_requests: Vec<crate::setup::SourceRequest>,
    pub setup_errors: Vec<String>,
    pub watching: HashSet<PathBuf>,
    pub watch_errors: BTreeMap<PathBuf, String>,
    pub reports: HashMap<i64, CollectionReport>,
}

pub enum Event {
    Collecting,
    Collected(Snapshot),
    RegistrationFinished(Result<(), String>),
    Error(String),
    Answer {
        generation: u64,
        kind: QueryKind,
        result: Result<Answer, String>,
    },
}

#[derive(Clone)]
struct Events {
    tx: mpsc::Sender<Event>,
    repaint: Arc<dyn Fn() + Send + Sync>,
}

impl Events {
    fn post(&self, event: Event) {
        if self.tx.send(event).is_ok() {
            (self.repaint)();
        }
    }
}

#[derive(Default)]
struct CollectionControl {
    stopped: AtomicBool,
    pending_pauses: AtomicUsize,
}
impl CollectionControl {
    fn interrupted(&self) -> bool {
        self.stopped.load(Ordering::Acquire) || self.pending_pauses.load(Ordering::Acquire) != 0
    }
}

pub struct Runtime {
    commands: mpsc::Sender<Wake>,
    queries: mpsc::Sender<Option<(u64, Query)>>,
    pub events: mpsc::Receiver<Event>,
    control: Arc<CollectionControl>,
    threads: Vec<JoinHandle<()>>,
}

impl Runtime {
    pub fn start(data_dir: &Path, repaint: impl Fn() + Send + Sync + 'static) -> Result<Self> {
        let owner = lock_writer(data_dir)?;
        let writer = Archive::open(data_dir)?;
        let reader = Archive::open_read_only(data_dir)?;
        let (tx, events) = mpsc::channel();
        let notify = Events {
            tx,
            repaint: Arc::new(repaint),
        };
        let control = Arc::new(CollectionControl::default());
        let (commands, cmd_rx) = mpsc::channel();
        let (queries, query_rx) = mpsc::channel();
        let mut runner = Self {
            commands: commands.clone(),
            queries,
            events,
            control: control.clone(),
            threads: Vec::new(),
        };
        let writer_events = notify.clone();
        let data_dir = data_dir.canonicalize()?;
        runner.threads.push(
            thread::Builder::new()
                .name("archive-collector".into())
                .spawn(move || {
                    let _owner = owner;
                    let mut collector =
                        Collector::new(writer, commands, writer_events, control, data_dir);
                    collector.run(cmd_rx);
                })?,
        );
        runner.threads.push(
            thread::Builder::new()
                .name("archive-reader".into())
                .spawn(move || read_loop(reader, query_rx, notify))?,
        );
        Ok(runner)
    }

    pub fn command(&self, command: Command) -> Result<()> {
        if matches!(command, Command::SetEnabled(_, false)) {
            self.control.pending_pauses.fetch_add(1, Ordering::AcqRel);
        }
        self.commands
            .send(Wake::Command(command))
            .map_err(|_| anyhow::anyhow!("collector stopped"))
    }

    pub fn query(&self, generation: u64, query: Query) -> Result<()> {
        self.queries
            .send(Some((generation, query)))
            .map_err(|_| anyhow::anyhow!("reader stopped"))
    }
}

impl Drop for Runtime {
    fn drop(&mut self) {
        self.control.stopped.store(true, Ordering::Release);
        let _ = self.commands.send(Wake::Stop);
        let _ = self.queries.send(None);
        for thread in self.threads.drain(..) {
            let _ = thread.join();
        }
    }
}

fn read_loop(reader: Archive, rx: mpsc::Receiver<Option<(u64, Query)>>, events: Events) {
    while let Ok(Some((generation, query))) = rx.recv() {
        let mut pending = BTreeMap::from([(query.kind(), (generation, query))]);
        for command in rx.try_iter() {
            let Some((generation, query)) = command else {
                return;
            };
            pending.insert(query.kind(), (generation, query));
        }
        for (kind, (generation, query)) in pending {
            let result = match query {
                Query::Catalog => reader
                    .sessions(&SessionFilter::default())
                    .map(Answer::Catalog),
                Query::Search {
                    text,
                    filter,
                    limit,
                } => reader.search(&text, &filter, limit).map(|hits| {
                    let needle = text.to_ascii_lowercase();
                    Answer::Search(
                        hits.into_iter()
                            .map(|hit| SearchMatch::from_hit(hit, &needle))
                            .collect(),
                    )
                }),
                Query::Transcript {
                    session,
                    offset,
                    limit,
                } => reader
                    .messages(&session, offset, limit)
                    .map(Answer::Transcript),
            }
            .map_err(|e| format!("{e:#}"));
            events.post(Event::Answer {
                generation,
                kind,
                result,
            });
        }
    }
}

fn relevant_event(event: &notify::Event, data_dir: &Path) -> bool {
    if matches!(event.kind, EventKind::Access(_)) {
        return false;
    }
    event.paths.is_empty()
        || event.paths.iter().any(|p| {
            let filename = p.file_name().and_then(|s| s.to_str());
            let archive_file = matches!(
                filename,
                Some(
                    "collector.lock"
                        | "archive.sqlite3"
                        | "archive.sqlite3-shm"
                        | "archive.sqlite3-wal"
                )
            );
            p.parent() != Some(data_dir) || !archive_file
        })
}

struct Collector {
    inbox: Option<crate::setup::Inbox>,
    inbox_watcher: Option<RecommendedWatcher>,
    inbox_queued: Arc<AtomicBool>,
    inbox_error: Option<String>,
    latest: Snapshot,
    home: Option<PathBuf>,
    archive: Archive,
    watcher: Option<RecommendedWatcher>,
    wake: mpsc::Sender<Wake>,
    data_dir: PathBuf,
    watched: HashMap<PathBuf, (u64, u64)>,
    queued: Arc<AtomicBool>,
    events: Events,
    control: Arc<CollectionControl>,
    reports: HashMap<i64, CollectionReport>,
}

impl Collector {
    fn new(
        archive: Archive,
        wake: mpsc::Sender<Wake>,
        events: Events,
        control: Arc<CollectionControl>,
        data_dir: PathBuf,
    ) -> Self {
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let (inbox, inbox_error) = match crate::setup::Inbox::open(&data_dir, home.as_deref()) {
            Ok(inbox) => (Some(inbox), None),
            Err(e) => (None, Some(format!("연결 요청 폴더 확인 필요 · {e}"))),
        };
        Self {
            inbox,
            inbox_error,
            home,
            inbox_watcher: None,
            inbox_queued: Default::default(),
            latest: Snapshot::default(),
            archive,
            watcher: None,
            wake,
            data_dir,
            watched: HashMap::new(),
            queued: Arc::new(AtomicBool::default()),
            events,
            control,
            reports: HashMap::new(),
        }
    }

    fn new_watcher(&self) -> notify::Result<RecommendedWatcher> {
        let flag = self.queued.clone();
        let wake = self.wake.clone();
        let data_dir = self.data_dir.clone();
        notify::recommended_watcher(move |event: notify::Result<notify::Event>| match event {
            Ok(event) if relevant_event(&event, &data_dir) => {
                if !flag.swap(true, Ordering::AcqRel) {
                    let _ = wake.send(Wake::Changed);
                }
            }
            Err(error) => {
                let _ = wake.send(Wake::WatchError(error.to_string()));
            }
            _ => {}
        })
    }

    fn update_watches(&mut self, sources: &[Source]) -> BTreeMap<PathBuf, String> {
        let mut errors = BTreeMap::new();
        let identity = |path: &Path| -> Result<(u64, u64)> {
            let metadata = crate::ingest::open_root(path)?.metadata()?;
            Ok((metadata.dev(), metadata.ino()))
        };
        let mut desired = HashMap::new();
        for source in sources.iter().filter(|s| s.enabled) {
            let path = &source.path;
            match self
                .archive
                .open_collection_root(source)
                .and_then(|dir| Ok(dir.metadata()?))
            {
                Ok(meta) => {
                    desired.insert(path.clone(), (meta.dev(), meta.ino()));
                }
                Err(e) => {
                    errors.insert(path.clone(), format!("폴더 경로 확인 필요 · {e:#}"));
                }
            }
        }
        if desired == self.watched {
            return errors;
        }
        // Dropping the stream also removes registrations whose old paths no longer resolve.
        self.watcher = None;
        self.watched.clear();
        if desired.is_empty() {
            return errors;
        }
        let mut watcher = match self.new_watcher() {
            Ok(watcher) => watcher,
            Err(e) => {
                for path in desired.keys() {
                    errors.insert(path.clone(), e.to_string());
                }
                return errors;
            }
        };
        let mut registered = HashMap::new();
        for (path, id) in &desired {
            let mut add = || -> Result<()> {
                anyhow::ensure!(
                    identity(path)? == *id,
                    "감시 등록 전 폴더가 변경되었습니다."
                );
                watcher.watch(path, RecursiveMode::Recursive)?;
                Ok(())
            };
            match add() {
                Ok(()) => {
                    registered.insert(path.clone(), *id);
                }
                Err(e) => {
                    errors.insert(path.clone(), format!("{e:#}"));
                }
            }
        }
        // notify accepts paths rather than descriptors. Recheck before keeping the new stream.
        if registered
            .iter()
            .any(|(p, id)| identity(p).ok().as_ref() != Some(id))
        {
            for path in registered.keys() {
                errors.insert(
                    path.clone(),
                    "감시 등록 중 경로가 변경되어 재확인이 필요합니다.".into(),
                );
            }
        } else {
            self.watcher = Some(watcher);
            self.watched = registered;
        }
        errors
    }

    fn watch_inbox(&mut self) -> notify::Result<()> {
        let Some(inbox) = &self.inbox else {
            return Ok(());
        };
        let queued = self.inbox_queued.clone();
        let wake = self.wake.clone();
        let mut watcher =
            notify::recommended_watcher(move |event: notify::Result<notify::Event>| match event {
                Ok(event) if !matches!(event.kind, EventKind::Access(_)) => {
                    if !queued.swap(true, Ordering::AcqRel) {
                        let _ = wake.send(Wake::InboxChanged);
                    }
                }
                Err(_) => {
                    let _ = wake.send(Wake::InboxWatchError);
                }
                _ => (),
            })?;
        watcher.watch(inbox.path(), RecursiveMode::NonRecursive)?;
        self.inbox_watcher = Some(watcher);
        Ok(())
    }

    fn read_inbox(&mut self) -> bool {
        let old_requests = std::mem::take(&mut self.latest.source_requests);
        let old_errors = std::mem::take(&mut self.latest.setup_errors);
        if let Some(inbox) = &self.inbox {
            match inbox.reconcile(&mut self.archive) {
                Ok((requests, errors)) => {
                    self.latest.source_requests = requests;
                    self.latest.setup_errors = errors;
                }
                Err(e) => self
                    .latest
                    .setup_errors
                    .push(format!("연결 요청 확인 필요 · {e}")),
            }
        }
        self.latest.setup_errors.extend(self.inbox_error.clone());
        old_requests != self.latest.source_requests || old_errors != self.latest.setup_errors
    }

    fn run(&mut self, rx: mpsc::Receiver<Wake>) {
        if self.watch_inbox().is_err() {
            self.inbox_error =
                Some("연결 요청 감시를 시작하지 못했습니다. 다시 확인을 눌러 주세요.".into());
        }
        self.read_inbox();
        self.scan(false);
        let mut fallback = Instant::now() + FALLBACK;
        let mut burst: Option<(Instant, Instant)> = None;
        while !self.control.stopped.load(Ordering::Acquire) {
            let deadline = burst.map_or(fallback, |(first, last)| {
                fallback.min(last + DEBOUNCE).min(first + MAX_BURST)
            });
            let now = Instant::now();
            if now >= deadline {
                self.scan(false);
                burst = None;
                fallback = Instant::now() + FALLBACK;
                continue;
            }
            match rx.recv_timeout(deadline - now) {
                Ok(wake @ (Wake::InboxChanged | Wake::InboxWatchError)) => {
                    if matches!(wake, Wake::InboxWatchError) {
                        self.inbox_error = Some("연결 요청 변경 감지 오류".into());
                    }
                    self.inbox_queued.store(false, Ordering::Release);
                    if self.read_inbox() {
                        self.events.post(Event::Collected(self.latest.clone()));
                    }
                }
                Ok(Wake::Changed) => {
                    self.queued.store(false, Ordering::Release);
                    let now = Instant::now();
                    burst = Some((burst.map_or(now, |(first, _)| first), now));
                }
                Ok(Wake::WatchError(e)) => {
                    self.events
                        .post(Event::Error(format!("변경 감지 오류 · {e}")));
                    burst = Some((now, now));
                }
                Ok(Wake::Command(cmd)) => {
                    let force = matches!(cmd, Command::Rescan);
                    let updated = match cmd {
                        Command::Register(candidate) => {
                            let result = candidate
                                .register(&mut self.archive, &self.data_dir, self.home.as_deref())
                                .context(
                                    "폴더를 연결하지 못했습니다. 형식 확인을 다시 눌러 주세요.",
                                )
                                .map(|_| ())
                                .map_err(|error| format!("{error:#}"));
                            self.events.post(Event::RegistrationFinished(result));
                            Ok(())
                        }
                        Command::ReviewSourceRequest { id, accept } => self
                            .inbox
                            .as_ref()
                            .ok_or_else(|| anyhow::anyhow!("연결 요청 폴더를 열 수 없습니다."))
                            .and_then(|inbox| inbox.resolve(&id, accept, &mut self.archive))
                            .and_then(|request| match request.error {
                                Some(e) => Err(anyhow::anyhow!(e)),
                                None => Ok(()),
                            }),
                        Command::SetEnabled(id, enabled) => {
                            let result = self.archive.set_source_enabled(id, enabled);
                            if !enabled {
                                self.control.pending_pauses.fetch_sub(1, Ordering::AcqRel);
                            }
                            result
                        }
                        Command::Rescan => Ok(()),
                    };
                    if let Err(e) = updated {
                        self.events.post(Event::Error(format!("{e:#}")));
                    }
                    self.read_inbox();
                    self.scan(force);
                    burst = None;
                    fallback = Instant::now() + FALLBACK;
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Ok(Wake::Stop) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
    }

    fn scan(&mut self, force: bool) {
        self.events.post(Event::Collecting);
        match self.reconcile(force) {
            Ok(snapshot) => {
                self.latest = snapshot;
                self.events.post(Event::Collected(self.latest.clone()));
            }
            Err(e) => self.events.post(Event::Error(format!("{e:#}"))),
        }
    }

    fn reconcile(&mut self, force: bool) -> Result<Snapshot> {
        let sources = self.archive.sources()?;
        let watch_errors = self.update_watches(&sources);
        let mut failures = HashMap::new();
        for source in sources.iter().filter(|s| s.enabled) {
            if self.control.interrupted() {
                break;
            }
            match self
                .archive
                .collect_interruptible(source.id, force, |_| self.control.interrupted())
            {
                Ok(report) => {
                    self.reports.insert(source.id, report);
                }
                Err(e) => {
                    self.reports.remove(&source.id);
                    failures.insert(source.id, format!("{e:#}"));
                }
            }
        }
        let mut sources = self.archive.sources()?;
        for source in &mut sources {
            if let Some(error) = failures.remove(&source.id) {
                source.error = Some(error);
            }
        }
        Ok(Snapshot {
            source_requests: self.latest.source_requests.clone(),
            setup_errors: self.latest.setup_errors.clone(),
            sources,
            watching: self.watched.keys().cloned().collect(),
            watch_errors,
            reports: self.reports.clone(),
        })
    }
}
