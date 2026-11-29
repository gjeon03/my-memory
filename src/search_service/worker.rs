use std::{path::Path, sync::Arc, time::Duration};

use tokio::time::Instant;

use crate::{
    Archive, SessionFilter,
    semantic::{MAX_CHUNK_BYTES, SemanticCancelled, SemanticIndex, chunks},
};

use super::{
    Answer, Cancellation, Command, Event, Events, Mailbox, ModelState, Progress, SearchConfig,
    SearchError, Ticket, evidence,
    model::{Engine, Processes},
};

const INDEX_BATCH: usize = 16;
const QUERY_PREFIX: &str = "task: search result | query: ";
const DOCUMENT_PREFIX: &str = "title: none | text: ";
const PROGRESS_INTERVAL: Duration = Duration::from_millis(50);
const MAX_SEARCH_RESULTS: usize = 200;

#[cfg(test)]
mod tests;

pub(super) async fn run(
    config: SearchConfig,
    mailbox: Arc<Mailbox>,
    processes: Processes,
    events: Events,
    idle_timeout: Duration,
) {
    let mut engine = Engine::new(&config, processes);
    let mut state = engine.state();
    events.emit(None, Event::Model(state));
    let credential = config
        .credential_file
        .unwrap_or_else(|| config.data_dir.join(".env"));

    loop {
        if engine
            .idle_deadline(idle_timeout)
            .is_some_and(|deadline| deadline <= Instant::now())
        {
            engine.unload();
            report_model(&events, &mut state, &engine);
        }
        let Some(job) = mailbox.next() else {
            if mailbox.jobs.lock().unwrap().stopped {
                break;
            }
            tokio::select! {
                _ = mailbox.wake.notified() => {},
                _ = idle(engine.idle_deadline(idle_timeout)) => {},
            }
            continue;
        };

        let ticket = job.ticket;
        let mut reporter = JobEvents {
            events: &events,
            ticket: &ticket,
            state: &mut state,
            last_progress: None,
        };
        let result = tokio::select! {
            biased;
            _ = ticket.cancel.notified() => Err(SearchError::Cancelled),
            result = execute(job.command, &config.data_dir, &credential, &mut engine, idle_timeout, &ticket.cancel, &mut reporter) => result,
        };
        engine.clear_interrupted_embedding();
        reporter.model(&engine);
        mailbox.finish();
        events.emit(
            Some(&ticket),
            Event::Finished {
                generation: ticket.generation,
                kind: ticket.kind,
                result,
            },
        );
    }
}

async fn idle(deadline: Option<Instant>) {
    if let Some(deadline) = deadline {
        tokio::time::sleep_until(deadline).await;
    } else {
        std::future::pending::<()>().await;
    }
}

fn report_model(events: &Events, current: &mut ModelState, engine: &Engine) {
    let state = engine.state();
    if *current != state {
        *current = state;
        events.emit(None, Event::Model(state));
    }
}

struct JobEvents<'a> {
    events: &'a Events,
    ticket: &'a Ticket,
    state: &'a mut ModelState,
    last_progress: Option<(std::mem::Discriminant<Progress>, Instant)>,
}

impl JobEvents<'_> {
    fn model(&mut self, engine: &Engine) {
        report_model(self.events, self.state, engine);
    }

    fn progress(&mut self, progress: Progress) {
        let phase = std::mem::discriminant(&progress);
        let now = Instant::now();
        if self
            .last_progress
            .is_some_and(|(previous, sent)| previous == phase && now - sent < PROGRESS_INTERVAL)
        {
            return;
        }
        self.last_progress = Some((phase, now));
        self.events.emit(
            Some(self.ticket),
            Event::Progress {
                generation: self.ticket.generation,
                kind: self.ticket.kind,
                progress,
            },
        );
    }
}

async fn execute(
    command: Command,
    data_dir: &Path,
    credential: &Path,
    engine: &mut Engine,
    idle_timeout: Duration,
    cancellation: &Cancellation,
    reporter: &mut JobEvents<'_>,
) -> Result<Answer, SearchError> {
    cancellation.check()?;
    match command {
        Command::Prepare => {
            engine
                .prepare(cancellation, |progress| reporter.progress(progress))
                .await?;
            Ok(Answer::Prepared)
        }
        Command::Evidence(request) => {
            let request = evidence::check(request, credential);
            tokio::pin!(request);
            tokio::select! {
                result = &mut request => return result.map(Answer::Evidence),
                _ = idle(engine.idle_deadline(idle_timeout)) => {
                    engine.unload();
                    reporter.model(engine);
                }
            }
            request.await.map(Answer::Evidence)
        }
        command => archive_job(command, data_dir, engine, cancellation, reporter).await,
    }
}

fn index_error(error: anyhow::Error) -> SearchError {
    if error.is::<SemanticCancelled>() {
        SearchError::Cancelled
    } else {
        SearchError::Index
    }
}

async fn archive_job(
    command: Command,
    data_dir: &Path,
    engine: &mut Engine,
    cancellation: &Cancellation,
    reporter: &mut JobEvents<'_>,
) -> Result<Answer, SearchError> {
    let archive = Archive::open_read_only(data_dir).map_err(|_| SearchError::Archive)?;
    let mut index = SemanticIndex::open(data_dir).map_err(index_error)?;
    let cancelled = || cancellation.is_cancelled();

    match command {
        Command::Status { filter } => index
            .status(&archive, &filter, cancelled)
            .map(Answer::Status)
            .map_err(index_error),
        Command::Index => {
            index_messages(&archive, &mut index, engine, cancellation, reporter).await
        }
        Command::Search {
            query,
            filter,
            limit,
        } => {
            let query = query.trim();
            if query.is_empty() || query.len() > MAX_CHUNK_BYTES {
                return Err(SearchError::InvalidQuery);
            }
            let status = index
                .status(&archive, &filter, cancelled)
                .map_err(index_error)?;
            let hits = if status.indexed_chunks > 0 && limit > 0 {
                let embedding = engine
                    .vector(QUERY_PREFIX, query, cancellation, reporter)
                    .await?;
                index
                    .search(
                        &archive,
                        &filter,
                        &embedding,
                        limit.min(MAX_SEARCH_RESULTS),
                        cancelled,
                    )
                    .map_err(index_error)?
            } else {
                Vec::new()
            };
            Ok(Answer::Search { hits, status })
        }
        Command::Prepare | Command::Evidence(_) => {
            unreachable!("handled before opening the archive")
        }
    }
}

trait Embedder {
    async fn vector(
        &mut self,
        prefix: &str,
        text: &str,
        cancellation: &Cancellation,
        reporter: &mut JobEvents<'_>,
    ) -> Result<Vec<f32>, SearchError>;
}

impl Embedder for Engine {
    async fn vector(
        &mut self,
        prefix: &str,
        text: &str,
        cancellation: &Cancellation,
        reporter: &mut JobEvents<'_>,
    ) -> Result<Vec<f32>, SearchError> {
        self.ensure_running(cancellation, |progress| reporter.progress(progress))
            .await?;
        reporter.model(self);
        self.embed(prefix, text).await
    }
}

async fn index_messages(
    archive: &Archive,
    index: &mut SemanticIndex,
    embedder: &mut impl Embedder,
    cancellation: &Cancellation,
    reporter: &mut JobEvents<'_>,
) -> Result<Answer, SearchError> {
    let filter = SessionFilter::default();
    let total = archive
        .semantic_message_count(&filter)
        .map_err(|_| SearchError::Archive)?;
    let mut processed = 0;
    let mut added = 0;
    let mut cursor = None;
    reporter.progress(Progress::Indexing { processed, total });

    while processed < total {
        cancellation.check()?;
        let batch = archive
            .semantic_batch(&filter, cursor, INDEX_BATCH.min(total - processed))
            .map_err(|_| SearchError::Archive)?;
        if batch.documents.is_empty() {
            break;
        }
        cursor = batch.next_cursor;
        for doc in batch.documents {
            cancellation.check()?;
            if !index.is_current(&doc).map_err(index_error)? {
                let mut embeddings = Vec::new();
                for chunk in chunks(&doc.message.body) {
                    cancellation.check()?;
                    embeddings.push(
                        embedder
                            .vector(DOCUMENT_PREFIX, chunk.text, cancellation, reporter)
                            .await?,
                    );
                }
                let wrote = index
                    .replace_message(&doc, &embeddings, || cancellation.is_cancelled())
                    .map_err(index_error)?;
                added += usize::from(wrote);
            }
            processed += 1;
            reporter.progress(Progress::Indexing { processed, total });
        }
    }

    let status = index
        .status(archive, &filter, || cancellation.is_cancelled())
        .map_err(index_error)?;
    Ok(Answer::Indexed { added, status })
}
