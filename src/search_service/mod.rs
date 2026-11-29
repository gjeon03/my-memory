mod evidence;
mod http;
mod model;
mod worker;

use std::{
    collections::VecDeque,
    fmt,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, Sender, TryRecvError},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

use tokio::sync::Notify;

use crate::{
    SessionFilter,
    semantic::{SemanticHit, SemanticStatus},
};

pub use evidence::{
    EvidenceCandidate, EvidenceJudgment, EvidenceKind, EvidenceModel, EvidenceRequest,
    EvidenceResult, MAX_EVIDENCE_CANDIDATES, MAX_EVIDENCE_EXCERPT_CHARS,
};

pub const MODEL_IDLE_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Clone, Debug)]
pub struct SearchConfig {
    pub data_dir: PathBuf,
    pub runtime_path: Option<PathBuf>,
    pub model_path: Option<PathBuf>,
    /// Explicit fallback for evidence requests without a selected credential file.
    pub credential_file: Option<PathBuf>,
}

impl SearchConfig {
    pub fn new(data_dir: PathBuf) -> Self {
        Self {
            data_dir,
            runtime_path: std::env::var_os("MY_MEMORY_LLAMA_SERVER").map(PathBuf::from),
            model_path: std::env::var_os("MY_MEMORY_EMBEDDING_MODEL").map(PathBuf::from),
            credential_file: std::env::var_os("MY_MEMORY_ENV_FILE").map(PathBuf::from),
        }
    }
}

pub enum Command {
    Prepare,
    Index,
    Status {
        filter: SessionFilter,
    },
    Search {
        query: String,
        filter: SessionFilter,
        limit: usize,
    },
    Evidence(EvidenceRequest),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JobKind {
    Prepare,
    Index,
    Status,
    Search,
    Evidence,
}

impl Command {
    pub fn kind(&self) -> JobKind {
        match self {
            Self::Prepare => JobKind::Prepare,
            Self::Index => JobKind::Index,
            Self::Status { .. } => JobKind::Status,
            Self::Search { .. } => JobKind::Search,
            Self::Evidence(_) => JobKind::Evidence,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ModelState {
    /// The model file exists. Its integrity is checked before loading it.
    pub available: bool,
    /// The app-owned process is ready to embed when a PID is present.
    pub process_id: Option<u32>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Progress {
    VerifyingModel { bytes: u64, total: u64 },
    DownloadingModel { bytes: u64, total: u64 },
    LoadingModel,
    Indexing { processed: usize, total: usize },
}

#[derive(Debug)]
pub enum Answer {
    Prepared,
    Indexed {
        added: usize,
        status: SemanticStatus,
    },
    Status(SemanticStatus),
    Search {
        hits: Vec<SemanticHit>,
        status: SemanticStatus,
    },
    Evidence(EvidenceResult),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SearchError {
    Cancelled,
    Archive,
    Index,
    InvalidQuery,
    RuntimeUnavailable,
    ModelMissing,
    ModelFile,
    ModelIntegrity,
    ModelDownload,
    ModelStartup,
    Embedding,
    EvidenceInput,
    CredentialFile,
    CredentialMissing,
    CloudTransport,
    CloudHttp(u16),
    CloudResponse,
}

impl fmt::Display for SearchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let message = match self {
            Self::Cancelled => "Search operation cancelled",
            Self::Archive => "Unable to read the conversation archive",
            Self::Index => "Unable to read or update the semantic index",
            Self::InvalidQuery => "The semantic query is empty or exceeds the input limit",
            Self::RuntimeUnavailable => "The llama.cpp runtime could not be started",
            Self::ModelMissing => "The embedding model must be prepared first",
            Self::ModelFile => "Unable to access the embedding model file",
            Self::ModelIntegrity => "The embedding model does not match the pinned artifact",
            Self::ModelDownload => "The embedding model download failed",
            Self::ModelStartup => "The embedding process did not become ready",
            Self::Embedding => "The embedding process returned an invalid or incomplete result",
            Self::EvidenceInput => "The evidence request has invalid query or candidate data",
            Self::CredentialFile => "Unable to read the selected Gemini credential file",
            Self::CredentialMissing => "No valid Gemini API key was found",
            Self::CloudTransport => "Unable to reach the Google evidence service",
            Self::CloudHttp(code) => {
                return write!(f, "Google evidence request failed (HTTP {code})");
            }
            Self::CloudResponse => "Google returned an invalid or incomplete evidence response",
        };
        f.write_str(message)
    }
}

impl std::error::Error for SearchError {}

pub enum Event {
    Model(ModelState),
    Progress {
        generation: u64,
        kind: JobKind,
        progress: Progress,
    },
    Finished {
        generation: u64,
        kind: JobKind,
        result: Result<Answer, SearchError>,
    },
}

#[derive(Default)]
struct Cancellation {
    cancelled: AtomicBool,
    wake: Notify,
}

impl Cancellation {
    fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
        self.wake.notify_one();
    }

    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }

    fn check(&self) -> Result<(), SearchError> {
        if self.is_cancelled() {
            return Err(SearchError::Cancelled);
        }
        Ok(())
    }

    async fn notified(&self) {
        if !self.is_cancelled() {
            self.wake.notified().await;
        }
    }
}

#[derive(Clone)]
struct Ticket {
    kind: JobKind,
    generation: u64,
    cancel: Arc<Cancellation>,
}

struct Job {
    ticket: Ticket,
    command: Command,
}

#[derive(Default)]
struct Queue {
    pending: VecDeque<Job>,
    active: Option<Ticket>,
    latest: [Option<Arc<Cancellation>>; 5],
    stopped: bool,
}

#[derive(Default)]
struct Mailbox {
    jobs: Mutex<Queue>,
    wake: Notify,
}

impl Mailbox {
    fn next(&self) -> Option<Job> {
        let mut jobs = self.jobs.lock().unwrap();
        let job = jobs.pending.pop_front()?;
        jobs.active = Some(job.ticket.clone());
        Some(job)
    }

    fn finish(&self) {
        self.jobs.lock().unwrap().active = None;
    }
}

struct Notification {
    ticket: Option<Ticket>,
    event: Event,
}

struct Events {
    sender: Sender<Notification>,
    repaint: Box<dyn Fn() + Send + 'static>,
}

impl Events {
    fn emit(&self, ticket: Option<&Ticket>, event: Event) {
        if self
            .sender
            .send(Notification {
                ticket: ticket.cloned(),
                event,
            })
            .is_ok()
        {
            (self.repaint)();
        }
    }
}

pub struct SearchService {
    mailbox: Arc<Mailbox>,
    processes: model::Processes,
    events: Receiver<Notification>,
    worker: Option<JoinHandle<()>>,
    stopped: Receiver<()>,
}

impl SearchService {
    pub fn start(
        config: SearchConfig,
        repaint: impl Fn() + Send + 'static,
    ) -> std::io::Result<Self> {
        Self::start_worker(config, repaint, MODEL_IDLE_TIMEOUT)
    }

    fn start_worker(
        config: SearchConfig,
        repaint: impl Fn() + Send + 'static,
        idle_timeout: Duration,
    ) -> std::io::Result<Self> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let mailbox = Arc::new(Mailbox::default());
        let processes = model::Processes::default();
        let (sender, events) = mpsc::channel();
        let (stop_sender, stopped) = mpsc::sync_channel(1);
        let events_sender = Events {
            sender,
            repaint: Box::new(repaint),
        };
        let control = mailbox.clone();
        let child_owner = processes.clone();
        let worker = thread::Builder::new()
            .name("semantic-search".to_owned())
            .spawn(move || {
                runtime.block_on(worker::run(
                    config,
                    control,
                    child_owner,
                    events_sender,
                    idle_timeout,
                ));
                runtime.shutdown_background();
                let _ = stop_sender.send(());
            })?;
        Ok(Self {
            mailbox,
            processes,
            events,
            worker: Some(worker),
            stopped,
        })
    }

    /// Search and status requests replace earlier requests of the same kind.
    /// Other commands reject duplicates until the active or pending request is cancelled.
    pub fn submit(&self, generation: u64, command: Command) -> bool {
        let kind = command.kind();
        let mut jobs = self.mailbox.jobs.lock().unwrap();
        if jobs.stopped {
            return false;
        }
        let current = jobs
            .active
            .iter()
            .chain(jobs.pending.iter().map(|job| &job.ticket))
            .find(|ticket| ticket.kind == kind && !ticket.cancel.is_cancelled());
        if let Some(ticket) = current {
            if !matches!(kind, JobKind::Search | JobKind::Status) {
                return false;
            }
            ticket.cancel.cancel();
        }
        let cancel = Arc::new(Cancellation::default());
        jobs.latest[kind as usize] = Some(cancel.clone());
        jobs.pending.retain(|job| job.ticket.kind != kind);
        jobs.pending.push_back(Job {
            ticket: Ticket {
                kind,
                generation,
                cancel,
            },
            command,
        });
        self.mailbox.wake.notify_one();
        true
    }

    pub fn cancel(&self, kind: JobKind) {
        if let Some(token) = &self.mailbox.jobs.lock().unwrap().latest[kind as usize] {
            token.cancel();
        }
    }

    pub fn try_recv(&self) -> Result<Event, TryRecvError> {
        loop {
            let notification = self.events.try_recv()?;
            let Some(ticket) = &notification.ticket else {
                return Ok(notification.event);
            };
            let jobs = self.mailbox.jobs.lock().unwrap();
            let current = jobs.latest[ticket.kind as usize]
                .as_ref()
                .is_some_and(|latest| Arc::ptr_eq(latest, &ticket.cancel));
            if !current || jobs.stopped {
                continue;
            }
            if !ticket.cancel.is_cancelled() {
                return Ok(notification.event);
            }
            if let Event::Finished {
                generation, kind, ..
            } = notification.event
            {
                return Ok(Event::Finished {
                    generation,
                    kind,
                    result: Err(SearchError::Cancelled),
                });
            }
        }
    }

    pub fn shutdown(&mut self) {
        let Some(worker) = self.worker.take() else {
            return;
        };
        {
            let mut jobs = self.mailbox.jobs.lock().unwrap();
            jobs.stopped = true;
            jobs.pending.clear();
            if let Some(ticket) = &jobs.active {
                ticket.cancel.cancel();
            }
        }
        self.mailbox.wake.notify_one();
        self.processes.stop();
        if self
            .stopped
            .recv_timeout(Duration::from_millis(300))
            .is_ok()
        {
            let _ = worker.join();
        }
    }
}

impl Drop for SearchService {
    fn drop(&mut self) {
        self.shutdown();
    }
}
