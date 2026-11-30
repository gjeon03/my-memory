use anyhow::Result;
use rusqlite::{OptionalExtension, Row, params};
use std::{io, path::PathBuf};

use crate::ingest::LEGACY_IMPORT_SESSION_ID_PREFIX;
use crate::semantic::{SemanticBatch, SemanticCursor, SemanticDocument};
use crate::{Archive, Message, Provider, SearchHit, Session, SessionFilter, Source};

pub(crate) fn count(row: &Row<'_>, index: usize) -> rusqlite::Result<usize> {
    let n: i64 = row.get(index)?;
    usize::try_from(n).map_err(|_| rusqlite::Error::IntegralValueOutOfRange(index, n))
}

fn provider(row: &Row<'_>, i: usize) -> rusqlite::Result<Provider> {
    let value: String = row.get(i)?;
    value.parse().map_err(|e: anyhow::Error| {
        rusqlite::Error::FromSqlConversionFailure(
            i,
            rusqlite::types::Type::Text,
            Box::new(io::Error::new(io::ErrorKind::InvalidData, e)),
        )
    })
}

pub(crate) fn session_conflict() -> String {
    format!(
        "EXISTS(SELECT 1 FROM session sibling
                WHERE sibling.provider=s.provider AND sibling.native_id=s.native_id AND sibling.id<>s.id
                AND (instr(sibling.id,'{LEGACY_IMPORT_SESSION_ID_PREFIX}')=1)=(instr(s.id,'{LEGACY_IMPORT_SESSION_ID_PREFIX}')=1))"
    )
}

fn session_columns() -> String {
    format!(
        "s.id,s.provider,s.native_id,s.title,s.project,s.started_at,s.updated_at,s.message_count,{}",
        session_conflict()
    )
}
const FILTER: &str = "(?1 IS NULL OR s.provider=?1) AND (?2 IS NULL OR s.project=?2)
    AND (?3 IS NULL OR instr(lower(s.title),lower(?3))>0)";
const MESSAGE_COLUMNS: &str = "m.id,m.session_id,m.sequence,m.role,m.body,m.timestamp,m.model";

fn session(row: &Row<'_>) -> rusqlite::Result<Session> {
    Ok(Session {
        id: row.get(0)?,
        provider: provider(row, 1)?,
        native_id: row.get(2)?,
        title: row.get(3)?,
        project: row.get(4)?,
        started_at: row.get(5)?,
        updated_at: row.get(6)?,
        message_count: count(row, 7)?,
        conflict: row.get(8)?,
    })
}

fn message(row: &Row<'_>, i: usize) -> rusqlite::Result<Message> {
    Ok(Message {
        id: row.get(i)?,
        session_id: row.get(i + 1)?,
        sequence: count(row, i + 2)?,
        role: row.get(i + 3)?,
        body: row.get(i + 4)?,
        timestamp: row.get(i + 5)?,
        model: row.get(i + 6)?,
    })
}

impl Archive {
    /// Page through append-only archive messages in row insertion order.
    /// A cursor belongs to the same archive and filter for the current scan.
    pub fn semantic_batch(
        &self,
        filter: &SessionFilter,
        after: Option<SemanticCursor>,
        limit: usize,
    ) -> Result<SemanticBatch> {
        let mut stmt = self.db.prepare_cached(&format!(
            "SELECT {},{MESSAGE_COLUMNS},m.rowid
             FROM message m JOIN session s ON s.id=m.session_id
             WHERE {FILTER} AND m.rowid>?4 ORDER BY m.rowid LIMIT ?5",
            session_columns()
        ))?;
        let mut rows = stmt.query(params![
            filter.provider.map(Provider::as_str),
            filter.project,
            filter.title,
            after.map_or(0, |cursor| cursor.0),
            i64::try_from(limit)?,
        ])?;
        let mut batch = SemanticBatch::default();
        while let Some(row) = rows.next()? {
            batch.documents.push(semantic_document(row)?);
            batch.next_cursor = Some(SemanticCursor(row.get(16)?));
        }
        Ok(batch)
    }

    pub fn semantic_message_count(&self, filter: &SessionFilter) -> Result<usize> {
        let mut stmt = self.db.prepare_cached(&format!(
            "SELECT COUNT(*) FROM message m JOIN session s ON s.id=m.session_id WHERE {FILTER}"
        ))?;
        Ok(stmt.query_row(
            params![
                filter.provider.map(Provider::as_str),
                filter.project,
                filter.title
            ],
            |row| count(row, 0),
        )?)
    }

    pub(crate) fn semantic_document(
        &self,
        filter: &SessionFilter,
        message_id: &str,
    ) -> Result<Option<SemanticDocument>> {
        let mut stmt = self.db.prepare_cached(&format!(
            "SELECT {},{MESSAGE_COLUMNS}
             FROM message m JOIN session s ON s.id=m.session_id WHERE {FILTER} AND m.id=?4",
            session_columns()
        ))?;
        Ok(stmt
            .query_row(
                params![
                    filter.provider.map(Provider::as_str),
                    filter.project,
                    filter.title,
                    message_id
                ],
                semantic_document,
            )
            .optional()?)
    }

    pub fn sources(&self) -> Result<Vec<Source>> {
        let mut stmt = self.db.prepare(
            "SELECT s.id,s.provider,s.path,s.enabled,s.last_success,s.error,
            (SELECT COUNT(DISTINCT session_id) FROM provenance p WHERE p.source_id=s.id)
            FROM source s ORDER BY s.id",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(Source {
                id: r.get(0)?,
                provider: provider(r, 1)?,
                path: PathBuf::from(r.get::<_, String>(2)?),
                enabled: r.get(3)?,
                last_success: r.get(4)?,
                error: r.get(5)?,
                session_count: count(r, 6)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn sessions(&self, filter: &SessionFilter) -> Result<Vec<Session>> {
        let mut stmt = self.db.prepare(&format!(
            "SELECT {} FROM session s
            WHERE {FILTER} ORDER BY s.updated_at DESC,s.id",
            session_columns()
        ))?;
        let rows = stmt.query_map(
            params![
                filter.provider.map(Provider::as_str),
                filter.project,
                filter.title
            ],
            session,
        )?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn messages(&self, session_id: &str, offset: usize, limit: usize) -> Result<Vec<Message>> {
        let mut stmt = self.db.prepare(&format!(
            "SELECT {MESSAGE_COLUMNS} FROM message m
            WHERE session_id=?1 AND sequence>=?2 ORDER BY sequence LIMIT ?3"
        ))?;
        let rows = stmt.query_map(
            params![session_id, i64::try_from(offset)?, i64::try_from(limit)?],
            |r| message(r, 0),
        )?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn search(
        &self,
        query: &str,
        filter: &SessionFilter,
        limit: usize,
    ) -> Result<Vec<SearchHit>> {
        if query.is_empty() || limit == 0 {
            return Ok(Vec::new());
        }
        let indexed = query.chars().count() >= 3 && !query.contains('\0');
        let predicate = if indexed {
            "m.rowid IN (SELECT rowid FROM message_fts WHERE message_fts MATCH ?6)"
        } else {
            "?6 IS NULL"
        };
        let phrase = indexed.then(|| format!("\"{}\"", query.replace('"', "\"\"")));
        let mut stmt = self.db.prepare(&format!(
            "SELECT {},{MESSAGE_COLUMNS}
            FROM message m JOIN session s ON s.id=m.session_id WHERE {FILTER}
            AND {predicate} AND instr(lower(m.body),lower(?4))>0
            ORDER BY s.updated_at DESC,s.id,m.sequence LIMIT ?5",
            session_columns()
        ))?;
        let rows = stmt.query_map(
            params![
                filter.provider.map(Provider::as_str),
                filter.project,
                filter.title,
                query,
                i64::try_from(limit)?,
                phrase
            ],
            |r| {
                Ok(SearchHit {
                    session: session(r)?,
                    message: message(r, 9)?,
                })
            },
        )?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
}

fn semantic_document(row: &Row<'_>) -> rusqlite::Result<SemanticDocument> {
    Ok(SemanticDocument {
        session: session(row)?,
        message: message(row, 9)?,
    })
}
