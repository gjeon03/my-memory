use anyhow::{Context, Result, ensure};
use rusqlite::{Transaction, TransactionBehavior, params};

use super::format::{Project, Session};
use super::{ImportPreview, ImportRecord, ImportReport, PinloomImport};
use crate::Archive;
use crate::adapters::{Entry, Transcript};
use crate::ingest::{SessionOrigin, message_id, persist_session};
use crate::query::count;

impl Archive {
    pub fn import_pinloom(
        &mut self,
        input: &PinloomImport,
        mut progress: impl FnMut(&ImportReport) -> bool,
    ) -> Result<ImportReport> {
        let version: i64 = self
            .db
            .pragma_query_value(None, "user_version", |r| r.get(0))?;
        ensure!(
            version == 2,
            "Pinloom import requires archive schema version 2"
        );

        let mut report = ImportReport::default();
        for project in &input.projects {
            for session in &project.sessions {
                if !progress(&report) {
                    report.interrupted = true;
                    return Ok(report);
                }
                let result = (|| -> Result<usize> {
                    let tx = self
                        .db
                        .transaction_with_behavior(TransactionBehavior::Immediate)?;
                    let added = store_session(&tx, &input.preview, project, session)?;
                    tx.commit()?;
                    Ok(added)
                })();
                let Ok(added) = result else {
                    report.error = Some(format!(
                        "could not save Pinloom session {} of {}",
                        report.sessions_completed + 1,
                        input.preview.import_sessions
                    ));
                    return Ok(report);
                };
                report.sessions_completed += 1;
                report.messages_added += added;
                if !progress(&report) {
                    report.interrupted = true;
                    return Ok(report);
                }
            }
        }
        Ok(report)
    }

    pub fn pinloom_imports(&self) -> Result<Vec<ImportRecord>> {
        let version: i64 = self
            .db
            .pragma_query_value(None, "user_version", |r| r.get(0))?;
        if version == 1 {
            return Ok(Vec::new());
        }
        ensure!(version == 2, "unsupported archive schema version {version}");
        let mut stmt = self.db.prepare(
            "SELECT sha256, exported_at, imported_at,
                (SELECT count(*) FROM import_session WHERE batch_hash = batch.sha256),
                (SELECT count(*) FROM import_message WHERE batch_hash = batch.sha256)
             FROM import_batch AS batch ORDER BY imported_at DESC, sha256",
        )?;
        let records = stmt.query_map([], |row| {
            Ok(ImportRecord {
                sha256: row.get(0)?,
                exported_at: row.get(1)?,
                imported_at: row.get(2)?,
                sessions: count(row, 3)?,
                messages: count(row, 4)?,
            })
        })?;
        Ok(records.collect::<rusqlite::Result<Vec<_>>>()?)
    }
}

fn store_session(
    tx: &Transaction<'_>,
    preview: &ImportPreview,
    project: &Project,
    session: &Session,
) -> Result<usize> {
    let already_imported = tx.query_row(
        "SELECT EXISTS (SELECT 1 FROM import_session WHERE batch_hash=?1 AND original_session_id=?2)",
        params![preview.sha256, session.id],
        |r| r.get::<_, bool>(0),
    )?;
    if already_imported {
        return Ok(0);
    }
    let provider = session
        .provider()
        .context("missing validated Pinloom provider")?;
    let parsed = Transcript {
        native_id: Some(format!("pinloom:{}", session.id)),
        title: session.title.clone(),
        project: Some(project.cwd.clone()),
        start: Some(session.created_at.clone()),
        messages: session
            .messages
            .iter()
            .enumerate()
            .map(|(sequence, message)| {
                let mut entry = Entry::from_text(
                    &message.role,
                    message.content.clone(),
                    Some(message.created_at.clone()),
                    sequence + 1,
                );
                entry.model.clone_from(&message.model);
                entry.native_id = Some(message.id.clone());
                entry
            })
            .collect(),
    };
    let (session_id, added) = persist_session(tx, provider, SessionOrigin::Pinloom, &parsed, None)?;
    let session_id = session_id.context("missing archived Pinloom session ID")?;
    tx.execute(
        "INSERT INTO import_batch(sha256,exported_at,imported_at)
         VALUES(?1,?2,strftime('%Y-%m-%dT%H:%M:%fZ','now'))
         ON CONFLICT(sha256) DO NOTHING",
        params![preview.sha256, preview.exported_at],
    )?;
    tx.execute(
        "INSERT INTO import_session(batch_hash,session_id,original_project_id,original_session_id,project_name,project_cwd,agent_session_id)
         VALUES(?1,?2,?3,?4,?5,?6,?7)",
        params![
            preview.sha256,
            session_id,
            project.id,
            session.id,
            project.name,
            project.cwd,
            session.agent_session_id
        ],
    )?;
    let mut insert = tx.prepare_cached(
        "INSERT INTO import_message(batch_hash,message_id,original_message_id,source_message_id,pinned,pin_title,pinned_at)
         VALUES(?1,?2,?3,?4,?5,?6,?7)",
    )?;
    for (sequence, message) in session.messages.iter().enumerate() {
        insert.execute(params![
            preview.sha256,
            message_id(&session_id, sequence),
            message.id,
            message.source_message_id,
            message.pinned,
            message.pin_title,
            message.pinned_at
        ])?;
    }
    Ok(added)
}
