mod files;
mod registration;
mod server;

pub use server::serve;

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

use crate::sources::{Candidate, Discovery};
use crate::{Archive, Provider};
use files::{Files, random_id, valid_id};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RequestStatus {
    PendingConfirmation,
    Connected,
    Rejected,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SourceRequest {
    pub id: String,
    pub path: PathBuf,
    pub provider: Provider,
    pub status: RequestStatus,
    pub source_id: Option<i64>,
    pub error: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
enum State {
    Pending {},
    Approved {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        previous_request_id: Option<String>,
    },
    Connected {
        source_id: i64,
    },
    Rejected {},
    Failed {
        reason: Failure,
    },
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Failure {
    Validation,
    Registration,
}

impl Failure {
    fn message(self) -> &'static str {
        match self {
            Self::Validation => {
                "Source changed or is no longer verifiable. Discover and propose it again."
            }
            Self::Registration => {
                "Source registration failed. Check archive access and propose it again."
            }
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    version: u8,
    id: String,
    candidate: Candidate,
    state: State,
}

impl Record {
    fn view(&self) -> SourceRequest {
        let (status, source_id, error) = match self.state {
            State::Pending {} | State::Approved { .. } => {
                (RequestStatus::PendingConfirmation, None, None)
            }
            State::Rejected {} => (RequestStatus::Rejected, None, None),
            State::Connected { source_id } => (RequestStatus::Connected, Some(source_id), None),
            State::Failed { reason } => {
                (RequestStatus::Failed, None, Some(reason.message().into()))
            }
        };
        SourceRequest {
            id: self.id.clone(),
            path: self.candidate.path.clone(),
            provider: self.candidate.provider,
            status,
            source_id,
            error,
        }
    }
}

pub struct Inbox {
    files: Files,
    archive: PathBuf,
    home: Option<PathBuf>,
}

impl Inbox {
    pub fn open(archive: &Path, home: Option<&Path>) -> Result<Self> {
        Ok(Self {
            files: Files::open(archive)?,
            archive: crate::sources::physical_path(&crate::ingest::open_root(archive)?, archive)?,
            home: home.map(Path::to_owned),
        })
    }

    pub fn path(&self) -> &Path {
        &self.files.path
    }

    fn read(&self, id: &str) -> Result<Record> {
        let bytes = self.files.read(id)?;
        let record: Record = serde_json::from_slice(&bytes)
            .map_err(|_| anyhow::anyhow!("invalid source request data"))?;
        ensure!(
            record.version == 1 && record.id == id && valid_id(id),
            "invalid request version or identity"
        );
        if let State::Approved {
            previous_request_id: Some(ref previous),
        } = record.state
        {
            ensure!(
                valid_id(previous) && previous != &record.id,
                "invalid previous approval id"
            );
        }
        crate::sources::check_path(&record.candidate.root)?;
        crate::sources::check_path(&record.candidate.path)?;
        ensure!(
            record.candidate.path.starts_with(&record.candidate.root),
            "invalid request scope"
        );
        Ok(record)
    }

    fn save(&self, record: &Record) -> Result<()> {
        self.files.write(&record.id, &serde_json::to_vec(record)?)
    }

    pub fn status(&self, id: &str) -> Result<SourceRequest> {
        let _lock = self.files.lock()?;
        Ok(self.read(id)?.view())
    }

    fn active(&self) -> Result<(Vec<Record>, Vec<String>)> {
        let (ids, mut errors) = self.files.list_ids()?;
        let mut records = Vec::new();
        for id in ids {
            match self.read(&id) {
                Ok(record) => records.push(record),
                Err(_) => errors.push(format!("손상된 연결 요청 · {id}")),
            }
        }
        Ok((records, errors))
    }

    pub fn list(&self) -> Result<(Vec<SourceRequest>, Vec<String>)> {
        let _lock = self.files.lock()?;
        let (records, errors) = self.active()?;
        Ok((
            records
                .iter()
                .filter(|r| matches!(r.state, State::Pending {}))
                .map(Record::view)
                .collect(),
            errors,
        ))
    }

    pub fn propose(&self, discovery: &Discovery, path: &Path) -> Result<SourceRequest> {
        let (_, candidate) = discovery.inspect(&[path.into()])?.remove(0);
        self.propose_candidate(&candidate.context("source format could not be verified")?)
    }

    fn propose_candidate(&self, candidate: &Candidate) -> Result<SourceRequest> {
        candidate.verify(&self.archive, self.home.as_deref())?;
        let _lock = self.files.lock()?;
        let (records, errors) = self.active()?;
        let pending: Vec<_> = records
            .iter()
            .filter(|r| matches!(r.state, State::Pending {} | State::Approved { .. }))
            .collect();
        if let Some(record) = pending.iter().find(|r| {
            r.candidate.path == candidate.path
                && r.candidate.identity == candidate.identity
                && r.candidate.provider == candidate.provider
        }) {
            return Ok(record.view());
        }
        ensure!(
            pending.len() + errors.len() < 64,
            "review pending requests in the app first"
        );
        let record = Record {
            version: 1,
            id: random_id()?,
            candidate: candidate.clone(),
            state: State::Pending {},
        };
        self.save(&record)?;
        Ok(record.view())
    }

    pub fn resolve(&self, id: &str, accept: bool, archive: &mut Archive) -> Result<SourceRequest> {
        let _lock = self.files.lock()?;
        let mut record = self.read(id)?;
        let pending = matches!(record.state, State::Pending {});
        if pending {
            record.state = if !accept {
                State::Rejected {}
            } else if record
                .candidate
                .verify(&self.archive, self.home.as_deref())
                .is_ok()
            {
                State::Approved {
                    previous_request_id: archive.setup_owner(&record.candidate)?,
                }
            } else {
                State::Failed {
                    reason: Failure::Validation,
                }
            };
            self.save(&record)?;
        } else if !matches!(record.state, State::Approved { .. }) {
            return Ok(record.view());
        }
        self.complete(&mut record, archive, pending)?;
        Ok(record.view())
    }

    fn complete(
        &self,
        record: &mut Record,
        archive: &mut Archive,
        freshly_reviewed: bool,
    ) -> Result<()> {
        if let State::Approved {
            ref previous_request_id,
        } = record.state
        {
            let candidate = &record.candidate;
            // A crash after the SQLite commit leaves a durable approved request.
            // Collection may already have changed the original sampling budget.
            // Recover its source ID by the registered key after checking identity.
            let validation = if freshly_reviewed
                || archive.already_registered(
                    candidate,
                    &record.id,
                    previous_request_id.as_deref(),
                )? {
                candidate
                    .validate_scope(&self.archive, self.home.as_deref())
                    .and_then(|()| candidate.check_identity())
            } else {
                candidate.verify(&self.archive, self.home.as_deref())
            };
            record.state = if validation.is_err() {
                State::Failed {
                    reason: Failure::Validation,
                }
            } else {
                match archive.register_approved(
                    &record.id,
                    previous_request_id.as_deref(),
                    candidate,
                ) {
                    Ok(source_id) => State::Connected { source_id },
                    Err(_) => State::Failed {
                        reason: Failure::Registration,
                    },
                }
            };
            self.save(record)?;
        }
        self.files.archive(&record.id)
    }

    pub(crate) fn reconcile(
        &self,
        archive: &mut Archive,
    ) -> Result<(Vec<SourceRequest>, Vec<String>)> {
        let _lock = self.files.lock()?;
        let (records, mut errors) = self.active()?;
        let mut requests = Vec::new();
        for mut record in records {
            if matches!(record.state, State::Pending {}) {
                requests.push(record.view());
            } else if self.complete(&mut record, archive, false).is_err() {
                errors.push(format!("연결 요청 복구 필요 · {}", record.id));
            }
        }
        Ok((requests, errors))
    }
}
