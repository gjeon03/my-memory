use std::collections::HashSet;
use std::fs::File;
use std::io::Read;
use std::path::Path;

use anyhow::{Context, Result, anyhow, ensure};
use rustix::fs::{self, Mode, OFlags};
use serde::Deserialize;
use sha2::{Digest, Sha256};

use super::{ImportPreview, PinloomImport};
use crate::Provider;

const MAX_BYTES: u64 = 256 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Export {
    kind: String,
    schema_version: u64,
    exported_at: String,
    counts: Counts,
    projects: Vec<Project>,
}

#[derive(Deserialize)]
struct Counts {
    projects: usize,
    sessions: usize,
    messages: usize,
}

#[derive(Deserialize)]
pub(super) struct Project {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) cwd: String,
    pub(super) sessions: Vec<Session>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Session {
    pub(super) id: String,
    project_id: String,
    agent: String,
    pub(super) agent_session_id: Option<String>,
    pub(super) title: Option<String>,
    pub(super) created_at: String,
    pub(super) messages: Vec<Message>,
}

impl Session {
    pub(super) fn provider(&self) -> Option<Provider> {
        match self.agent.as_str() {
            "claude" => Some(Provider::Claude),
            "codex" => Some(Provider::Codex),
            _ => None,
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Message {
    pub(super) id: String,
    pub(super) role: String,
    pub(super) content: String,
    pub(super) created_at: String,
    pub(super) model: Option<String>,
    pub(super) source_message_id: Option<String>,
    pub(super) pinned: bool,
    pub(super) pin_title: Option<String>,
    pub(super) pinned_at: Option<String>,
}

impl Export {
    fn validate(&self) -> Result<()> {
        ensure!(
            self.kind == "pinloom-db-export",
            "invalid Pinloom export kind"
        );
        ensure!(
            matches!(self.schema_version, 1 | 2),
            "unsupported Pinloom export schema version"
        );
        let mut projects = HashSet::new();
        let mut sessions = HashSet::new();
        let mut messages = HashSet::new();
        for project in &self.projects {
            ensure!(
                !project.id.trim().is_empty() && projects.insert(project.id.as_str()),
                "empty or duplicate Pinloom project ID"
            );
            for session in &project.sessions {
                ensure!(
                    !session.id.trim().is_empty() && sessions.insert(session.id.as_str()),
                    "empty or duplicate Pinloom session ID"
                );
                ensure!(
                    session.project_id == project.id,
                    "Pinloom session projectId does not match its parent project"
                );
                for message in &session.messages {
                    ensure!(
                        !message.id.trim().is_empty() && messages.insert(message.id.as_str()),
                        "empty or duplicate Pinloom message ID"
                    );
                }
            }
        }
        ensure!(
            self.counts.projects == projects.len()
                && self.counts.sessions == sessions.len()
                && self.counts.messages == messages.len(),
            "Pinloom export counts do not match its contents"
        );
        Ok(())
    }
}

impl PinloomImport {
    pub fn read(path: &Path) -> Result<Self> {
        let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK;
        let file: File = fs::open(path, flags, Mode::empty())
            .context("cannot open Pinloom export")?
            .into();
        let metadata = file.metadata().context("cannot inspect Pinloom export")?;
        ensure!(metadata.is_file(), "Pinloom export must be a regular file");
        ensure!(
            metadata.len() <= MAX_BYTES,
            "Pinloom export exceeds 256 MiB"
        );
        let mut bytes = Vec::new();
        file.take(MAX_BYTES + 1)
            .read_to_end(&mut bytes)
            .context("cannot read Pinloom export")?;
        ensure!(
            bytes.len() as u64 <= MAX_BYTES,
            "Pinloom export exceeds 256 MiB"
        );

        let mut export: Export = serde_json::from_slice(&bytes).map_err(|error| {
            anyhow!(
                "invalid Pinloom export JSON at line {}, column {}",
                error.line(),
                error.column()
            )
        })?;
        let sha256 = format!("{:x}", Sha256::digest(&bytes));
        drop(bytes);
        export.validate()?;

        let mut preview = ImportPreview {
            sha256,
            exported_at: export.exported_at,
            projects: export.counts.projects,
            sessions: export.counts.sessions,
            messages: export.counts.messages,
            import_sessions: 0,
            import_messages: 0,
            pins: 0,
            mirrored_messages: 0,
            unsupported_sessions: 0,
            excluded_role_messages: 0,
            empty_messages: 0,
        };
        export.projects.retain_mut(|project| {
            project.sessions.retain_mut(|session| {
                if session.provider().is_none() {
                    preview.unsupported_sessions += 1;
                    return false;
                }
                session.messages.retain(|message| {
                    if !matches!(message.role.as_str(), "user" | "assistant") {
                        preview.excluded_role_messages += 1;
                        return false;
                    }
                    if message.content.trim().is_empty() {
                        preview.empty_messages += 1;
                        return false;
                    }
                    preview.pins += usize::from(message.pinned);
                    preview.mirrored_messages += usize::from(message.source_message_id.is_some());
                    true
                });
                preview.import_messages += session.messages.len();
                preview.import_sessions += usize::from(!session.messages.is_empty());
                !session.messages.is_empty()
            });
            !project.sessions.is_empty()
        });
        Ok(Self {
            preview,
            projects: export.projects,
        })
    }

    pub fn preview(&self) -> &ImportPreview {
        &self.preview
    }
}
