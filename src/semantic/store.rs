use std::cmp::{Ordering, Reverse};
use std::collections::BinaryHeap;
use std::fs::{self, File, Metadata};
use std::io::ErrorKind;
use std::ops::Range;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior, params};
use rustix::fs::OFlags;

use crate::archive::create_data_dir;
use crate::query::count;
use crate::{Archive, SessionFilter};

use super::chunk::{chunker_fingerprint, content_hash};
use super::vector::{cosine, encode, normalize};
use super::{MODEL_SHA256, SemanticDocument, SemanticHit, chunks};

const APPLICATION_ID: i64 = i32::from_be_bytes(*b"MMSE") as i64;
const SCHEMA_VERSION: i64 = 1;
const DATABASE_NAME: &str = "semantic.sqlite3";

#[derive(Debug)]
pub struct SemanticCancelled;

impl std::fmt::Display for SemanticCancelled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("semantic operation cancelled")
    }
}

impl std::error::Error for SemanticCancelled {}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SemanticStatus {
    pub total_messages: usize,
    pub indexed_messages: usize,
    pub indexed_chunks: usize,
}

impl SemanticStatus {
    pub fn pending_messages(&self) -> usize {
        self.total_messages - self.indexed_messages
    }
}

pub struct SemanticIndex {
    db: Connection,
    chunker_fingerprint: String,
}

impl SemanticIndex {
    pub fn open(data_dir: &Path) -> Result<Self> {
        create_data_dir(data_dir)?;
        let data_dir = data_dir.canonicalize()?;
        check_private_sidecars(&data_dir)?;
        let path = data_dir.join(DATABASE_NAME);
        let file = File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(OFlags::NOFOLLOW.bits() as i32)
            .open(&path)
            .context("cannot open semantic index file")?;
        check_private_file(&file.metadata()?, DATABASE_NAME)?;
        drop(file);

        let mut db = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )?;
        db.busy_timeout(Duration::from_secs(5))?;
        initialize(&mut db)?;
        db.pragma_update(None, "foreign_keys", true)?;
        db.pragma_update(None, "journal_mode", "WAL")?;
        db.pragma_update(None, "synchronous", "FULL")?;
        Ok(Self {
            db,
            chunker_fingerprint: chunker_fingerprint(),
        })
    }

    pub fn is_current(&self, document: &SemanticDocument) -> Result<bool> {
        contains_body(
            &self.db,
            &self.chunker_fingerprint,
            &document.message.id,
            &content_hash(&document.message.body),
        )
    }

    /// Store exactly one embedding per `chunks` item, in source order. Returns whether it wrote.
    pub fn replace_message(
        &mut self,
        document: &SemanticDocument,
        embeddings: &[Vec<f32>],
        mut cancelled: impl FnMut() -> bool,
    ) -> Result<bool> {
        check_cancelled(&mut cancelled)?;
        let message = &document.message;
        let hash = content_hash(&message.body);
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let profile = &self.chunker_fingerprint;
        if contains_body(&tx, profile, &message.id, &hash)? {
            return Ok(false);
        }
        tx.execute(
            "DELETE FROM indexed_message
             WHERE model_fingerprint=?1 AND chunker_fingerprint=?2 AND message_id=?3",
            params![MODEL_SHA256, profile, message.id],
        )?;
        tx.execute(
            "INSERT INTO indexed_message VALUES (?1,?2,?3,?4,?5)",
            params![
                MODEL_SHA256,
                profile,
                message.id,
                hash,
                i64::try_from(embeddings.len())?
            ],
        )?;
        {
            let mut stmt = tx.prepare_cached("INSERT INTO chunk VALUES (?1,?2,?3,?4,?5,?6,?7)")?;
            let mut embeddings = embeddings.iter();
            for chunk in chunks(&message.body) {
                check_cancelled(&mut cancelled)?;
                let embedding = embeddings.next().context("missing chunk embedding")?;
                let embedding = encode(&normalize(embedding)?);
                stmt.execute(params![
                    MODEL_SHA256,
                    profile,
                    message.id,
                    i64::try_from(chunk.byte_range.start)?,
                    i64::try_from(chunk.byte_range.end)?,
                    chunk.fingerprint,
                    embedding,
                ])?;
            }
            ensure!(embeddings.next().is_none(), "too many chunk embeddings");
        }
        check_cancelled(&mut cancelled)?;
        tx.commit()?;
        Ok(true)
    }

    /// Count messages and chunks whose current archive bodies match the stored profile.
    pub fn status(
        &self,
        archive: &Archive,
        filter: &SessionFilter,
        mut cancelled: impl FnMut() -> bool,
    ) -> Result<SemanticStatus> {
        check_cancelled(&mut cancelled)?;
        let _snapshot = archive.db.unchecked_transaction()?;
        let mut status = SemanticStatus {
            total_messages: archive.semantic_message_count(filter)?,
            ..Default::default()
        };
        self.for_each_current(archive, filter, &mut cancelled, |_, chunk_count, _| {
            status.indexed_messages += 1;
            status.indexed_chunks += chunk_count;
            Ok(())
        })?;
        Ok(status)
    }

    /// Stream current vectors and retain the top `limit` distinct messages by cosine similarity.
    pub fn search(
        &self,
        archive: &Archive,
        filter: &SessionFilter,
        embedding: &[f32],
        limit: usize,
        mut cancelled: impl FnMut() -> bool,
    ) -> Result<Vec<SemanticHit>> {
        check_cancelled(&mut cancelled)?;
        if limit == 0 {
            return Ok(Vec::new());
        }
        let embedding = normalize(embedding)?;
        let _snapshot = archive.db.unchecked_transaction()?;
        let mut top = BinaryHeap::<Reverse<RankedHit>>::new();
        let mut stmt = self.db.prepare_cached(
            "SELECT byte_start,byte_end,fingerprint,embedding FROM chunk
             WHERE model_fingerprint=?1 AND chunker_fingerprint=?2 AND message_id=?3
             ORDER BY byte_start",
        )?;
        self.for_each_current(
            archive,
            filter,
            &mut cancelled,
            |doc, chunk_count, cancelled| {
                let mut rows = stmt.query(params![
                    MODEL_SHA256,
                    self.chunker_fingerprint,
                    doc.message.id
                ])?;
                let mut best = None::<(f64, Range<usize>)>;
                let mut seen = 0;
                while let Some(row) = rows.next()? {
                    check_cancelled(cancelled)?;
                    let score = cosine(&embedding, row.get_ref(3)?.as_blob()?)?;
                    let byte_range = count(row, 0)?..count(row, 1)?;
                    let excerpt = doc
                        .message
                        .body
                        .get(byte_range.clone())
                        .context("invalid stored chunk range")?;
                    ensure!(
                        row.get_ref(2)?.as_blob()? == content_hash(excerpt),
                        "stored chunk fingerprint does not match archive body"
                    );
                    if best.as_ref().is_none_or(|(highest, _)| score > *highest) {
                        best = Some((score, byte_range));
                    }
                    seen += 1;
                }
                ensure!(seen == chunk_count, "incomplete stored message embeddings");
                if let Some((score, byte_range)) = best {
                    let hit = RankedHit(SemanticHit {
                        session: doc.session,
                        message_id: doc.message.id,
                        sequence: doc.message.sequence,
                        role: doc.message.role,
                        timestamp: doc.message.timestamp,
                        excerpt: doc.message.body[byte_range.clone()].to_owned(),
                        byte_range,
                        score,
                    });
                    if top.len() < limit {
                        top.push(Reverse(hit));
                    } else if let Some(mut worst) = top.peek_mut()
                        && hit > worst.0
                    {
                        *worst = Reverse(hit);
                    }
                }
                Ok(())
            },
        )?;
        Ok(top
            .into_sorted_vec()
            .into_iter()
            .map(|Reverse(RankedHit(hit))| hit)
            .collect())
    }

    fn for_each_current<C: FnMut() -> bool>(
        &self,
        archive: &Archive,
        filter: &SessionFilter,
        cancelled: &mut C,
        mut visit: impl FnMut(SemanticDocument, usize, &mut C) -> Result<()>,
    ) -> Result<()> {
        let mut stmt = self.db.prepare_cached(
            "SELECT message_id,body_hash,chunk_count FROM indexed_message
             WHERE model_fingerprint=?1 AND chunker_fingerprint=?2",
        )?;
        let mut rows = stmt.query(params![MODEL_SHA256, self.chunker_fingerprint])?;
        while let Some(row) = rows.next()? {
            check_cancelled(cancelled)?;
            let message_id = row.get_ref(0)?.as_str()?;
            if let Some(doc) = archive.semantic_document(filter, message_id)?
                && row.get_ref(1)?.as_blob()? == content_hash(&doc.message.body)
            {
                visit(doc, count(row, 2)?, cancelled)?;
            }
        }
        check_cancelled(cancelled)
    }
}

fn check_private_sidecars(data_dir: &Path) -> Result<()> {
    // SQLite inherits the main file's permissions for new sidecars and reuses existing ones.
    for suffix in ["wal", "shm", "journal"] {
        let name = format!("{DATABASE_NAME}-{suffix}");
        match fs::symlink_metadata(data_dir.join(&name)) {
            Ok(metadata) => check_private_file(&metadata, &name)?,
            Err(error) if error.kind() == ErrorKind::NotFound => (),
            Err(error) => return Err(error).with_context(|| format!("cannot inspect {name}")),
        }
    }
    Ok(())
}

fn check_private_file(metadata: &Metadata, name: &str) -> Result<()> {
    ensure!(metadata.is_file(), "{name} must be a regular file");
    ensure!(
        metadata.permissions().mode() & 0o077 == 0,
        "{name} must be private to its owner"
    );
    Ok(())
}

fn check_cancelled(cancelled: &mut impl FnMut() -> bool) -> Result<()> {
    if cancelled() {
        return Err(SemanticCancelled.into());
    }
    Ok(())
}

fn initialize(db: &mut Connection) -> Result<()> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let application_id: i64 = tx.pragma_query_value(None, "application_id", |row| row.get(0))?;
    let version: i64 = tx.pragma_query_value(None, "user_version", |row| row.get(0))?;
    match (application_id, version) {
        (APPLICATION_ID, SCHEMA_VERSION) => (),
        (0, 0) => {
            let empty: bool = tx.query_row(
                "SELECT NOT EXISTS (SELECT 1 FROM sqlite_schema)",
                [],
                |row| row.get(0),
            )?;
            ensure!(empty, "unrecognized nonempty semantic database");
            tx.execute_batch(include_str!("schema.sql"))?;
            tx.pragma_update(None, "application_id", APPLICATION_ID)?;
            tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        }
        _ => anyhow::bail!("unsupported semantic database identity or schema version"),
    }
    tx.commit()?;
    Ok(())
}

fn contains_body(
    db: &Connection,
    chunker: &str,
    message_id: &str,
    body_hash: &[u8; 32],
) -> Result<bool> {
    let mut stmt = db.prepare_cached(
        "SELECT 1 FROM indexed_message
         WHERE model_fingerprint=?1 AND chunker_fingerprint=?2 AND message_id=?3 AND body_hash=?4",
    )?;
    Ok(stmt
        .query_row(
            params![MODEL_SHA256, chunker, message_id, body_hash],
            |_| Ok(()),
        )
        .optional()?
        .is_some())
}

struct RankedHit(SemanticHit);

impl Ord for RankedHit {
    fn cmp(&self, other: &Self) -> Ordering {
        self.0
            .score
            .total_cmp(&other.0.score)
            .then_with(|| other.0.message_id.cmp(&self.0.message_id))
    }
}

impl PartialOrd for RankedHit {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl PartialEq for RankedHit {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other).is_eq()
    }
}

impl Eq for RankedHit {}
