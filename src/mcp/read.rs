use anyhow::{Result, ensure};
use rusqlite::{Connection, Row, params};

use super::model::{
    Collection, ContextArgs, ContextPage, FolderOrigin, ID_BYTES, ImportOrigin, METADATA_CHARS,
    MessagePreview, Metadata, Origins, PREVIEW_CHARS, SearchArgs, SearchHit, SearchPage,
    SessionArgs, SessionMetadata, SessionPage, SourceError, Status, ToolFailure,
};
use crate::query::session_conflict;

const ORIGIN_LIMIT: i64 = 4;
const ERROR_LIMIT: i64 = 4;
const PATH_PREVIEW_BYTES: usize = (METADATA_CHARS + 1) * 4;

pub(super) struct ReadModel<'a> {
    db: &'a Connection,
    version: i64,
}

impl<'a> ReadModel<'a> {
    pub fn new(db: &'a Connection) -> Result<Self> {
        let version = db.pragma_query_value(None, "user_version", |r| r.get(0))?;
        ensure!(
            matches!(version, 1 | 2),
            ToolFailure("unsupported archive schema")
        );
        Ok(Self { db, version })
    }

    pub fn status(&self) -> Result<Status> {
        let (sessions, messages, sources, last_success, error_sources, pending_files) =
            self.db.query_row(
                &format!(
                    "SELECT (SELECT count(*) FROM session), (SELECT count(*) FROM message),
                            count(*), {}, count(error),
                            (SELECT count(*) FROM checkpoint WHERE pending <> 0)
                     FROM source",
                    metadata("max(last_success)")
                ),
                [],
                |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        optional_metadata(r, 3)?,
                        r.get(4)?,
                        r.get(5)?,
                    ))
                },
            )?;
        let imports = if self.version == 2 {
            self.db
                .query_row("SELECT count(*) FROM import_batch", [], |r| r.get(0))?
        } else {
            0
        };
        let mut stmt = self.db.prepare_cached(&format!(
            "SELECT id, {} FROM source WHERE error IS NOT NULL ORDER BY id LIMIT ?1",
            metadata("error")
        ))?;
        let source_errors: Vec<_> = stmt
            .query_map([ERROR_LIMIT], |r| {
                Ok(SourceError {
                    source_id: r.get(0)?,
                    error: required_metadata(r, 1)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(Status {
            schema_version: self.version,
            sessions,
            messages,
            sources,
            imports,
            collection: Collection {
                last_success,
                error_sources,
                errors_more: error_sources > source_errors.len() as i64,
                source_errors,
                pending_files,
            },
        })
    }

    pub fn search(&self, args: SearchArgs) -> Result<SearchPage> {
        args.validate()?;
        let last_rowid: i64 =
            self.db
                .query_row("SELECT coalesce(max(rowid), 0) FROM message", [], |r| {
                    r.get(0)
                })?;
        ensure!(
            args.after_rowid <= last_rowid,
            ToolFailure("after_rowid is beyond the archive's last message")
        );
        let mut stmt = self.db.prepare_cached(&format!(
            "WITH matches AS MATERIALIZED (
                 SELECT m.rowid, instr(lower(m.body), lower(?1)) AS match_at
                 FROM message m JOIN session s ON s.id=m.session_id
                 WHERE m.rowid>?4 AND (?2 IS NULL OR s.provider=?2) AND (?3 IS NULL OR s.project=?3)
                       AND instr(lower(m.body), lower(?1))>0
                 ORDER BY m.rowid LIMIT ?5
             ), positions AS (
                 SELECT matches.rowid,
                        max(0, min(match_at-1-({PREVIEW_CHARS}-length(?1))/2,
                                   length(m.body)-{PREVIEW_CHARS})) AS excerpt_offset
                 FROM matches JOIN message m ON m.rowid=matches.rowid
             )
             SELECT m.rowid, {}, {}, m.sequence, {}, {}, excerpt_offset,
                    instr(m.body, char(0))>0, substr(m.body, excerpt_offset+1, {PREVIEW_CHARS})
             FROM positions JOIN message m ON m.rowid=positions.rowid
             JOIN session s ON s.id=m.session_id ORDER BY m.rowid",
            stable_id("m.id"),
            stable_id("s.id"),
            provider(),
            metadata("s.project")
        ))?;
        let mut rows = stmt.query(params![
            args.query,
            args.provider.as_ref().map(|provider| provider.as_str()),
            args.project,
            args.after_rowid,
            args.limit + 1,
        ])?;
        let mut hits = Vec::new();
        let mut cursor = None;
        while hits.len() < args.limit as usize {
            let Some(row) = rows.next()? else { break };
            validate_text(row, 7)?;
            let message_id = read_id(row, 1)?;
            let session_id = read_id(row, 2)?;
            let origins = self.origins(&session_id, &message_id)?;
            hits.push(SearchHit {
                message_id,
                session_id,
                sequence: row.get(3)?,
                provider: row.get(4)?,
                project: optional_metadata(row, 5)?,
                excerpt: row.get(8)?,
                excerpt_offset: row.get(6)?,
                origins,
            });
            cursor = Some(row.get(0)?);
        }
        let has_more = rows.next()?.is_some();
        Ok(SearchPage {
            hits,
            has_more,
            next_cursor: if has_more { cursor } else { None },
        })
    }

    pub fn session(&self, args: SessionArgs) -> Result<SessionPage> {
        args.validate()?;
        let session = self.session_metadata(&args.session_id)?;
        ensure!(
            args.offset <= session.message_count,
            ToolFailure("offset is beyond the session's message count")
        );
        let mut stmt = self.db.prepare_cached(&format!(
            "SELECT {}, sequence, {}, substr(body, 1, {PREVIEW_CHARS}), length(body),
                    {}, {}, instr(body, char(0))>0
             FROM message WHERE session_id=?1 AND sequence>=?2 ORDER BY sequence LIMIT ?3",
            stable_id("id"),
            metadata("role"),
            metadata("timestamp"),
            metadata("model")
        ))?;
        let mut rows = stmt.query(params![args.session_id, args.offset, args.limit + 1])?;
        let mut messages = Vec::new();
        while messages.len() < args.limit as usize {
            let Some(row) = rows.next()? else { break };
            validate_text(row, 7)?;
            messages.push(MessagePreview {
                message_id: read_id(row, 0)?,
                sequence: row.get(1)?,
                role: required_metadata(row, 2)?,
                preview: row.get(3)?,
                char_length: row.get(4)?,
                timestamp: optional_metadata(row, 5)?,
                model: optional_metadata(row, 6)?,
            });
        }
        let next_offset = match messages.last() {
            Some(m) => m
                .sequence
                .checked_add(1)
                .ok_or(ToolFailure("invalid message sequence in archive"))?,
            None => args.offset,
        };
        Ok(SessionPage {
            session,
            messages,
            next_offset,
            has_more: rows.next()?.is_some(),
        })
    }

    fn session_metadata(&self, id: &str) -> Result<SessionMetadata> {
        let mut stmt = self.db.prepare_cached(&format!(
            "SELECT {}, {}, {}, {}, {}, {}, {}, s.message_count, {}
             FROM session s WHERE s.id=?1",
            stable_id("s.id"),
            provider(),
            metadata("s.native_id"),
            metadata("s.title"),
            metadata("s.project"),
            metadata("s.started_at"),
            metadata("s.updated_at"),
            session_conflict()
        ))?;
        let mut rows = stmt.query([id])?;
        let row = rows.next()?.ok_or(ToolFailure("unknown session_id"))?;
        Ok(SessionMetadata {
            id: read_id(row, 0)?,
            provider: row.get(1)?,
            native_id: required_metadata(row, 2)?,
            title: required_metadata(row, 3)?,
            project: optional_metadata(row, 4)?,
            started_at: optional_metadata(row, 5)?,
            updated_at: optional_metadata(row, 6)?,
            message_count: row.get(7)?,
            conflict: row.get(8)?,
        })
    }

    pub fn context(&self, args: ContextArgs) -> Result<ContextPage> {
        args.validate()?;
        let mut stmt = self.db.prepare_cached(&format!(
            "SELECT {}, {}, sequence, {}, length(body), instr(body, char(0))>0,
                    CASE WHEN ?2<length(body) THEN substr(body, ?2+1, ?3) ELSE '' END
             FROM message WHERE id=?1",
            stable_id("id"),
            stable_id("session_id"),
            metadata("role")
        ))?;
        let mut rows = stmt.query(params![args.message_id, args.offset, args.limit])?;
        let row = rows.next()?.ok_or(ToolFailure("unknown message_id"))?;
        validate_text(row, 5)?;
        let char_length: i64 = row.get(4)?;
        ensure!(
            args.offset <= char_length,
            ToolFailure("offset is beyond the message's length")
        );
        let message_id = read_id(row, 0)?;
        let session_id = read_id(row, 1)?;
        let text: String = row.get(6)?;
        let next_offset = args.offset + (char_length - args.offset).min(args.limit);
        ensure!(
            text.chars().count() as i64 == next_offset - args.offset,
            ToolFailure("message text contains unsupported Unicode data")
        );
        let origins = self.origins(&session_id, &message_id)?;
        let pinned = self.version == 2
            && self.db.query_row(
                "SELECT EXISTS(SELECT 1 FROM import_message WHERE message_id=?1 AND pinned=1)",
                [&message_id],
                |r| r.get::<_, bool>(0),
            )?;
        Ok(ContextPage {
            message_id,
            session_id,
            sequence: row.get(2)?,
            role: required_metadata(row, 3)?,
            text,
            char_length,
            next_offset,
            has_more: next_offset < char_length,
            origins,
            pinned,
        })
    }

    fn origins(&self, session_id: &str, message_id: &str) -> Result<Origins> {
        let mut stmt = self.db.prepare_cached(&format!(
            "SELECT p.source_id, {}, substr(CAST(p.path AS BLOB), 1, {PATH_PREVIEW_BYTES}),
                    length(CAST(p.path AS BLOB)) > {PATH_PREVIEW_BYTES}
             FROM provenance p JOIN source s ON s.id=p.source_id
             WHERE p.session_id=?1 ORDER BY p.source_id, p.path LIMIT ?2",
            metadata("s.path")
        ))?;
        let mut rows = stmt.query(params![session_id, ORIGIN_LIMIT + 1])?;
        let mut folders = Vec::new();
        while folders.len() < ORIGIN_LIMIT as usize {
            let Some(row) = rows.next()? else { break };
            let bytes: Vec<u8> = row.get(2)?;
            let display = String::from_utf8_lossy(&bytes);
            let relative_path_lossy = matches!(display, std::borrow::Cow::Owned(_));
            let mut relative_path = Metadata::bounded(display.into_owned());
            relative_path.truncated |= row.get::<_, bool>(3)?;
            folders.push(FolderOrigin {
                source_id: row.get(0)?,
                root: required_metadata(row, 1)?,
                relative_path,
                relative_path_lossy,
            });
        }
        let folders_more = rows.next()?.is_some();
        let (imports, imports_more) = if self.version == 2 {
            self.import_origins(session_id, message_id)?
        } else {
            (Vec::new(), false)
        };
        Ok(Origins {
            folders,
            folders_more,
            imports,
            imports_more,
        })
    }

    fn import_origins(
        &self,
        session_id: &str,
        message_id: &str,
    ) -> Result<(Vec<ImportOrigin>, bool)> {
        let columns = [
            "b.sha256",
            "b.exported_at",
            "b.imported_at",
            "s.original_project_id",
            "s.original_session_id",
            "s.project_name",
            "s.project_cwd",
            "s.agent_session_id",
            "m.original_message_id",
            "m.source_message_id",
            "m.pin_title",
            "m.pinned_at",
        ]
        .map(metadata)
        .join(", ");
        let mut stmt = self.db.prepare_cached(&format!(
            "SELECT {columns}, m.pinned
             FROM import_message m JOIN import_session s ON m.batch_hash=s.batch_hash AND s.session_id=?1
             JOIN import_batch b ON b.sha256=m.batch_hash
             WHERE m.message_id=?2 ORDER BY m.batch_hash LIMIT ?3"
        ))?;
        let mut rows = stmt.query(params![session_id, message_id, ORIGIN_LIMIT + 1])?;
        let mut imports = Vec::new();
        while imports.len() < ORIGIN_LIMIT as usize {
            let Some(row) = rows.next()? else { break };
            imports.push(ImportOrigin {
                sha256: required_metadata(row, 0)?,
                exported_at: required_metadata(row, 1)?,
                imported_at: required_metadata(row, 2)?,
                original_project_id: required_metadata(row, 3)?,
                original_session_id: required_metadata(row, 4)?,
                project_name: required_metadata(row, 5)?,
                project_cwd: required_metadata(row, 6)?,
                agent_session_id: optional_metadata(row, 7)?,
                original_message_id: required_metadata(row, 8)?,
                source_message_id: optional_metadata(row, 9)?,
                pinned: row.get(12)?,
                pin_title: optional_metadata(row, 10)?,
                pinned_at: optional_metadata(row, 11)?,
            });
        }
        Ok((imports, rows.next()?.is_some()))
    }
}

fn provider() -> &'static str {
    "CASE WHEN s.provider IN ('claude','codex') THEN s.provider END"
}

fn stable_id(column: &str) -> String {
    format!(
        "CASE WHEN typeof({column})='text' AND length(CAST({column} AS BLOB)) BETWEEN 1 AND {ID_BYTES}
             AND instr({column}, char(0))=0 THEN {column} END"
    )
}

fn read_id(row: &Row<'_>, index: usize) -> Result<String> {
    row.get::<_, Option<String>>(index)?
        .ok_or_else(|| ToolFailure("invalid or oversized stable ID in archive").into())
}

fn metadata(column: &str) -> String {
    // SQLite substr stops at NUL in TEXT. Add an explicit marker so the response reports that loss.
    format!(
        "substr({column}, 1, {}) || CASE WHEN instr({column}, char(0))>0 THEN char(0) ELSE '' END",
        METADATA_CHARS + 1
    )
}

fn required_metadata(row: &Row<'_>, index: usize) -> rusqlite::Result<Metadata> {
    row.get(index).map(Metadata::bounded)
}

fn optional_metadata(row: &Row<'_>, index: usize) -> rusqlite::Result<Option<Metadata>> {
    row.get::<_, Option<String>>(index)
        .map(|value| value.map(Metadata::bounded))
}

fn validate_text(row: &Row<'_>, index: usize) -> Result<()> {
    ensure!(
        !row.get::<_, bool>(index)?,
        ToolFailure("message text containing NUL is unsupported")
    );
    Ok(())
}
