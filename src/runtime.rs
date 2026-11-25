use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::Result;
use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher};

use crate::{
    Archive, CollectionReport, Message, Provider, SearchHit, Session, SessionFilter, Source,
    lock_writer,
};

const DEBOUNCE: Duration = Duration::from_millis(350);
const MAX_BURST: Duration = Duration::from_secs(2);
const FALLBACK: Duration = Duration::from_secs(300);

pub enum Command {
    Register(Provider, PathBuf),
    SetEnabled(i64, bool),
    Rescan,
}

enum Wake {
    Command(Command),
    Changed,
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
    pub sequence: usize,
    pub role: String,
    pub timestamp: Option<String>,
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
            sequence: hit.message.sequence,
            role: hit.message.role,
            timestamp: hit.message.timestamp,
            excerpt,
            highlight: begin..end,
        }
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
    pub watching: HashSet<PathBuf>,
    pub watch_errors: BTreeMap<PathBuf, String>,
    pub reports: HashMap<i64, CollectionReport>,
}

pub enum Event {
    Collecting,
    Collected(Snapshot),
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

pub struct Runtime {
    commands: mpsc::Sender<Wake>,
    queries: mpsc::Sender<Option<(u64, Query)>>,
    pub events: mpsc::Receiver<Event>,
    stopped: Arc<AtomicBool>,
    threads: Vec<JoinHandle<()>>,
}

impl Runtime {
    pub fn start(data_dir: &Path, repaint: impl Fn() + Send + Sync + 'static) -> Result<Self> {
        let owner = lock_writer(data_dir)?;
        let writer = Archive::open(data_dir)?;
        let reader = Archive::open(data_dir)?;
        let (tx, events) = mpsc::channel();
        let notify = Events {
            tx,
            repaint: Arc::new(repaint),
        };
        let stopped = Arc::new(AtomicBool::default());
        let (commands, cmd_rx) = mpsc::channel();
        let (queries, query_rx) = mpsc::channel();
        let mut runner = Self {
            commands: commands.clone(),
            queries,
            events,
            stopped: stopped.clone(),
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
                        Collector::new(writer, commands, writer_events, stopped, data_dir);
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
        self.stopped.store(true, Ordering::Release);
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
    archive: Archive,
    watcher: Result<RecommendedWatcher, String>,
    watched: HashMap<PathBuf, (u64, u64)>,
    queued: Arc<AtomicBool>,
    events: Events,
    stopped: Arc<AtomicBool>,
    reports: HashMap<i64, CollectionReport>,
}

impl Collector {
    fn new(
        archive: Archive,
        wake: mpsc::Sender<Wake>,
        events: Events,
        stopped: Arc<AtomicBool>,
        data_dir: PathBuf,
    ) -> Self {
        let queued = Arc::new(AtomicBool::default());
        let flag = queued.clone();
        let watcher =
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
            .map_err(|e| e.to_string());
        Self {
            archive,
            watcher,
            watched: HashMap::new(),
            queued,
            events,
            stopped,
            reports: HashMap::new(),
        }
    }

    fn run(&mut self, rx: mpsc::Receiver<Wake>) {
        self.scan(false);
        let mut fallback = Instant::now() + FALLBACK;
        let mut burst: Option<(Instant, Instant)> = None;
        while !self.stopped.load(Ordering::Acquire) {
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
                        Command::Register(provider, path) => {
                            self.archive.add_source(provider, &path).map(|_| ())
                        }
                        Command::SetEnabled(id, enabled) => {
                            self.archive.set_source_enabled(id, enabled)
                        }
                        Command::Rescan => Ok(()),
                    };
                    if let Err(e) = updated {
                        self.events.post(Event::Error(format!("{e:#}")));
                    }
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
            Ok(snapshot) => self.events.post(Event::Collected(snapshot)),
            Err(e) => self.events.post(Event::Error(format!("{e:#}"))),
        }
    }

    fn reconcile(&mut self, force: bool) -> Result<Snapshot> {
        let sources = self.archive.sources()?;
        let active: HashSet<_> = sources
            .iter()
            .filter(|s| s.enabled)
            .map(|s| s.path.clone())
            .collect();
        let mut watch_errors = BTreeMap::new();
        let identities: HashMap<_, _> = active
            .iter()
            .filter_map(|path| {
                let m = fs::symlink_metadata(path).ok()?;
                m.is_dir().then(|| (path.clone(), (m.dev(), m.ino())))
            })
            .collect();
        for path in active.iter().filter(|p| !identities.contains_key(*p)) {
            watch_errors.insert(path.clone(), "폴더 경로를 확인해 주세요.".into());
        }
        match &mut self.watcher {
            Ok(watcher) => {
                self.watched.retain(|path, id| {
                    if identities.get(path) == Some(id) {
                        return true;
                    }
                    let _ = watcher.unwatch(path);
                    false
                });
                for (path, identity) in identities {
                    if self.watched.contains_key(&path) {
                        continue;
                    }
                    match watcher.watch(&path, RecursiveMode::Recursive) {
                        Ok(()) => {
                            self.watched.insert(path, identity);
                        }
                        Err(e) => {
                            watch_errors.insert(path, e.to_string());
                        }
                    }
                }
            }
            Err(e) => {
                for path in active {
                    watch_errors.insert(path, e.clone());
                }
            }
        }
        let mut failures = HashMap::new();
        for source in sources.iter().filter(|s| s.enabled) {
            if self.stopped.load(Ordering::Acquire) {
                break;
            }
            match self.archive.collect(source.id, force) {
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
            sources,
            watching: self.watched.keys().cloned().collect(),
            watch_errors,
            reports: self.reports.clone(),
        })
    }
}
