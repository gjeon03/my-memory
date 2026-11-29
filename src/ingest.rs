use anyhow::{Context, Result, ensure};
use rusqlite::{OptionalExtension, Transaction, TransactionBehavior, params};
use rustix::fs::{self, AtFlags, Dir, FileType, Mode, OFlags};
use sha2::{Digest, Sha256};
use std::ffi::OsStr;
use std::fs::{File, Metadata};
use std::io::Read;
use std::os::unix::{ffi::OsStrExt, fs::MetadataExt};
use std::path::{Component, Path};

use crate::adapters::{self, Transcript};
use crate::{Archive, CollectionReport, Provider, Source};

const MAX_FILE: u64 = 256 * 1024 * 1024;
const DIR: OFlags = OFlags::RDONLY
    .union(OFlags::CLOEXEC)
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW);

pub(crate) fn open_root(path: &Path) -> Result<File> {
    ensure!(path.is_absolute(), "expected a registered absolute path");
    let mut dir = File::open("/")?;
    for component in path.components() {
        if let Component::Normal(name) = component {
            dir = fs::openat(&dir, name, DIR, Mode::empty())?.into();
        }
    }
    Ok(dir)
}

fn open_file(parent: &File, name: &OsStr) -> Result<File> {
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK;
    Ok(fs::openat(parent, name, flags, Mode::empty())?.into())
}

fn stamp(meta: &Metadata) -> String {
    format!(
        "{}:{}:{}:{}:{}:{}:{}",
        meta.dev(),
        meta.ino(),
        meta.len(),
        meta.mtime(),
        meta.mtime_nsec(),
        meta.ctime(),
        meta.ctime_nsec()
    )
}

struct Checkpoint {
    stamp: String,
    complete_bytes: usize,
    hash: Vec<u8>,
    generation: i64,
    pending: bool,
    session_id: Option<String>,
}

impl Archive {
    pub fn collect(&mut self, source_id: i64, force: bool) -> Result<CollectionReport> {
        self.collect_interruptible(source_id, force, |_| false)
    }

    pub fn collect_interruptible(
        &mut self,
        source_id: i64,
        force: bool,
        mut interrupt: impl FnMut(&CollectionReport) -> bool,
    ) -> Result<CollectionReport> {
        let source = self
            .sources()?
            .into_iter()
            .find(|s| s.id == source_id)
            .with_context(|| format!("unknown source {source_id}"))?;
        let mut report = CollectionReport::default();
        if !source.enabled {
            return Ok(report);
        }
        if interrupt(&report) {
            report.interrupted = true;
            return Ok(report);
        }
        let scanned = open_root(&source.path).and_then(|dir| {
            self.scan_dir(
                &dir,
                Path::new(""),
                &source,
                force,
                &mut report,
                &mut interrupt,
            )
        });
        if let Err(error) = scanned {
            report
                .errors
                .push(format!("{}: {error:#}", source.path.display()));
        }
        if report.errors.is_empty() && !report.interrupted {
            self.db.execute("UPDATE source SET error=NULL,last_success=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE id=?", [source_id])?;
        } else if !report.errors.is_empty() {
            self.db.execute(
                "UPDATE source SET error=? WHERE id=?",
                (report.errors.join("\n"), source_id),
            )?;
        }
        Ok(report)
    }

    fn scan_dir(
        &mut self,
        parent: &File,
        relative: &Path,
        source: &Source,
        force: bool,
        report: &mut CollectionReport,
        interrupt: &mut impl FnMut(&CollectionReport) -> bool,
    ) -> Result<()> {
        ensure!(
            relative.components().count() < 128,
            "source exceeds 128 directory levels"
        );
        for entry in Dir::read_from(parent)? {
            if report.interrupted || interrupt(report) {
                report.interrupted = true;
                break;
            }
            let entry = entry?;
            let name = OsStr::from_bytes(entry.file_name().to_bytes());
            if name == "." || name == ".." {
                continue;
            }
            let path = relative.join(name);
            let result = (|| -> Result<()> {
                let kind = match entry.file_type() {
                    FileType::Unknown => FileType::from_raw_mode(
                        fs::statat(parent, name, AtFlags::SYMLINK_NOFOLLOW)?.st_mode,
                    ),
                    known => known,
                };
                match kind {
                    FileType::Directory => {
                        let child = fs::openat(parent, name, DIR, Mode::empty())?.into();
                        self.scan_dir(&child, &path, source, force, report, interrupt)?;
                    }
                    FileType::RegularFile if path.extension() == Some(OsStr::new("jsonl")) => {
                        report.files_seen += 1;
                        self.import(parent, &path, source, force, report)?;
                    }
                    _ => (),
                }
                Ok(())
            })();
            if let Err(error) = result {
                report
                    .errors
                    .push(format!("{}: {error:#}", source.path.join(path).display()));
            }
        }
        Ok(())
    }

    fn import(
        &mut self,
        parent: &File,
        path: &Path,
        source: &Source,
        force: bool,
        report: &mut CollectionReport,
    ) -> Result<()> {
        let name = path.file_name().context("missing file name")?;
        let file = open_file(parent, name)?;
        let metadata = file.metadata()?;
        ensure!(
            metadata.is_file(),
            "source entry is no longer a regular file"
        );
        let current = stamp(&metadata);
        let key = path.as_os_str().as_bytes();
        let prior = self
            .db
            .query_row(
                "SELECT stamp,complete_bytes,prefix_hash,generation,pending,session_id
            FROM checkpoint WHERE source_id=? AND path=?",
                (source.id, key),
                |r| {
                    Ok(Checkpoint {
                        stamp: r.get(0)?,
                        complete_bytes: crate::query::count(r, 1)?,
                        hash: r.get(2)?,
                        generation: r.get(3)?,
                        pending: r.get(4)?,
                        session_id: r.get(5)?,
                    })
                },
            )
            .optional()?;
        if let Some(prev) = &prior
            && !force
            && if prev.pending {
                prev.stamp.strip_suffix(":partial") == Some(current.as_str())
            } else {
                prev.stamp == current
            }
        {
            report.files_unchanged += 1;
            report.pending_files += usize::from(prev.pending);
            return Ok(());
        }
        ensure!(metadata.len() <= MAX_FILE, "file exceeds 256 MiB");
        let mut bytes = Vec::with_capacity(metadata.len() as usize);
        (&file).take(MAX_FILE + 1).read_to_end(&mut bytes)?;
        ensure!(
            bytes.len() as u64 == metadata.len(),
            "file changed during snapshot"
        );
        let end = bytes.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
        ensure!(
            bytes.len() - end <= adapters::MAX_LINE,
            "incomplete line exceeds 16 MiB"
        );
        let tail = &bytes[end..];
        // EOF inside a JSON token or object can be completed by the producer's next append.
        // Other invalid records go to the adapter for the usual line-numbered error.
        let pending = !tail.iter().all(u8::is_ascii_whitespace)
            && serde_json::from_slice::<serde_json::Value>(tail).is_err_and(|e| e.is_eof());
        let end = if pending { end } else { bytes.len() };
        let complete = &bytes[..end];
        let parsed = adapters::parse(source.provider, complete)?;
        let hash = Sha256::digest(complete);
        let generation = prior.as_ref().map_or(1, |prev| {
            let same_object = prev.stamp.split(':').take(2).eq(current.split(':').take(2));
            let extends = complete.get(..prev.complete_bytes).is_some_and(|prefix| {
                if prefix.len() == end {
                    hash.as_slice() == prev.hash
                } else {
                    Sha256::digest(prefix).as_slice() == prev.hash
                }
            });
            prev.generation + i64::from(!same_object || !extends)
        });
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let attached = prior.as_ref().and_then(|p| p.session_id.as_deref());
        let (session, added) = persist_session(
            &tx,
            source.provider,
            SessionOrigin::Native,
            &parsed,
            attached,
        )?;
        if let Some(session) = &session {
            tx.execute(
                "INSERT OR IGNORE INTO provenance(source_id,path,session_id) VALUES(?,?,?)",
                params![source.id, key, session],
            )?;
        }
        // Recheck checkpoints written by versions that deferred every non-LF tail.
        let checkpoint_stamp = if pending {
            format!("{current}:partial")
        } else {
            current.clone()
        };
        tx.execute("INSERT INTO checkpoint(source_id,path,stamp,complete_bytes,prefix_hash,generation,pending,session_id)
            VALUES(?1,?2,?3,?4,?5,?6,?7,?8) ON CONFLICT(source_id,path) DO UPDATE SET
            stamp=excluded.stamp,complete_bytes=excluded.complete_bytes,prefix_hash=excluded.prefix_hash,
            generation=excluded.generation,pending=excluded.pending,session_id=excluded.session_id",
            params![source.id,key,checkpoint_stamp,end as i64,hash.as_slice(),generation,pending,session])?;
        ensure!(
            current == stamp(&file.metadata()?)
                && current == stamp(&open_file(parent, name)?.metadata()?),
            "file changed before checkpoint; retry collection"
        );
        tx.commit()?;
        report.files_parsed += 1;
        report.messages_added += added;
        report.pending_files += usize::from(pending);
        Ok(())
    }
}

fn compatible(tx: &Transaction<'_>, id: &str, parsed: &Transcript) -> Result<bool> {
    let mut stmt = tx.prepare_cached(
        "SELECT digest FROM message WHERE session_id=? ORDER BY sequence LIMIT ?",
    )?;
    let mut rows = stmt.query(params![id, parsed.messages.len() as i64])?;
    for entry in &parsed.messages {
        let Some(row) = rows.next()? else {
            break;
        };
        if row.get_ref(0)?.as_blob()? != entry.digest {
            return Ok(false);
        }
    }
    Ok(true)
}

pub(crate) const PINLOOM_SESSION_ID_PREFIX: &str = "pinloom-";

pub(crate) enum SessionOrigin {
    Native,
    Pinloom,
}

pub(crate) fn message_id(session_id: &str, sequence: usize) -> String {
    format!("{session_id}:{sequence}")
}

pub(crate) fn persist_session(
    tx: &Transaction<'_>,
    provider: Provider,
    origin: SessionOrigin,
    parsed: &Transcript,
    attached: Option<&str>,
) -> Result<(Option<String>, usize)> {
    let Some(native) = &parsed.native_id else {
        return Ok((None, 0));
    };
    let pinloom = matches!(origin, SessionOrigin::Pinloom);
    let mut candidates = tx.prepare_cached(
        "SELECT id,message_count FROM session WHERE provider=?1 AND native_id=?2
        AND (instr(id,?4)=1)=?5
        ORDER BY (id IS ?3) DESC,message_count DESC,id",
    )?;
    let rows = candidates.query_map(
        params![
            provider.as_str(),
            native,
            attached,
            PINLOOM_SESSION_ID_PREFIX,
            pinloom
        ],
        |r| Ok((r.get::<_, String>(0)?, crate::query::count(r, 1)?)),
    )?;
    let mut existing = None;
    let mut conflict = false;
    for row in rows {
        let (id, count) = row?;
        if compatible(tx, &id, parsed)? {
            existing = Some((id, count));
            break;
        }
        conflict = true;
    }
    let (id, count) = match existing {
        Some(matched) => matched,
        None => {
            let mut hash = Sha256::new();
            hash.update(native.as_bytes());
            if conflict {
                hash.update([0]);
                for entry in &parsed.messages {
                    hash.update(&entry.digest);
                }
            }
            let prefix = if pinloom {
                PINLOOM_SESSION_ID_PREFIX
            } else {
                ""
            };
            let id = format!("{prefix}{provider}-{:x}", hash.finalize());
            tx.execute(
                "INSERT INTO session(id,provider,native_id,title) VALUES(?,?,?,?)",
                params![id, provider.as_str(), native, native],
            )?;
            (id, 0)
        }
    };
    let mut insert = tx.prepare_cached("INSERT INTO message(id,session_id,sequence,role,body,timestamp,model,native_id,line,digest)
        VALUES(?,?,?,?,?,?,?,?,?,?)")?;
    for (sequence, msg) in parsed.messages.iter().enumerate().skip(count) {
        insert.execute(params![
            message_id(&id, sequence),
            id,
            sequence as i64,
            msg.role,
            msg.body,
            msg.timestamp,
            msg.model,
            msg.native_id,
            msg.line as i64,
            msg.digest
        ])?;
    }
    let title = parsed.title.clone().or_else(|| {
        parsed
            .messages
            .iter()
            .find(|m| m.role == "user")
            .and_then(|m| m.body.lines().find(|s| !s.trim().is_empty()))
            .map(|s| s.trim().chars().take(96).collect::<String>())
    });
    let dates = || parsed.messages.iter().filter_map(|m| m.timestamp.as_ref());
    let start = parsed.start.as_ref().or_else(|| dates().next());
    let updated = dates().next_back().or(start);
    if parsed.messages.len() >= count {
        tx.execute("UPDATE session SET message_count=?,title=COALESCE(?,title),project=COALESCE(?,project),
            started_at=COALESCE(?,started_at),updated_at=COALESCE(?,updated_at) WHERE id=?",
            params![parsed.messages.len() as i64,title,parsed.project,start,updated,id])?;
    }
    Ok((Some(id), parsed.messages.len().saturating_sub(count)))
}
