// An optional receipt for sources first created by setup. Its transaction also
// creates the source row, so even an interrupted inbox update retains consent.
use crate::{Archive, Provider, Source, ingest::open_root, sources::Candidate};
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use std::fs::File;
use std::path::Path;

struct Receipt {
    request_id: String,
    candidate: Candidate,
}

fn receipt(db: &Connection, provider: Provider, path: &Path) -> Result<Option<Receipt>> {
    // Existing v1/v2 archives and independently registered sources need no receipt.
    let exists: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='setup_source')",
        [],
        |row| row.get(0),
    )?;
    if !exists {
        return Ok(None);
    }
    let path_string = path.to_str().context("invalid source path")?;
    let row: Option<(String, String)> = db
        .query_row(
            "SELECT r.request_id,r.candidate FROM setup_source r JOIN source s ON s.id=r.source_id
         WHERE s.provider=? AND s.path=?",
            params![provider.as_str(), path_string],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    let Some((request_id, json)) = row else {
        return Ok(None);
    };
    let candidate: Candidate =
        serde_json::from_str(&json).context("invalid source registration receipt")?;
    ensure!(
        candidate.path == path && candidate.provider == provider,
        "source registration receipt mismatch"
    );
    Ok(Some(Receipt {
        request_id,
        candidate,
    }))
}

fn registered_id(db: &Connection, candidate: &Candidate) -> Result<Option<i64>> {
    let path = candidate.path.to_str().context("invalid source path")?;
    Ok(db
        .query_row(
            "SELECT id FROM source WHERE provider=? AND path=?",
            params![candidate.provider.as_str(), path],
            |row| row.get(0),
        )
        .optional()?)
}

fn renew_receipt(
    db: &Connection,
    source_id: i64,
    approval: &str,
    candidate: &Candidate,
) -> Result<()> {
    ensure!(
        db.execute(
            "UPDATE setup_source SET request_id=?,candidate=? WHERE source_id=?",
            params![approval, serde_json::to_string(candidate)?, source_id]
        )? == 1,
        "source approval is missing"
    );
    Ok(())
}

impl Archive {
    pub(super) fn setup_owner(&self, candidate: &Candidate) -> Result<Option<String>> {
        Ok(receipt(&self.db, candidate.provider, &candidate.path)?.map(|r| r.request_id))
    }

    pub(super) fn already_registered(
        &self,
        candidate: &Candidate,
        request: &str,
        previous: Option<&str>,
    ) -> Result<bool> {
        match receipt(&self.db, candidate.provider, &candidate.path)? {
            Some(r) => Ok(r.request_id == request),
            None => Ok(previous.is_none() && registered_id(&self.db, candidate)?.is_some()),
        }
    }

    pub(crate) fn register_manual(&mut self, candidate: &Candidate) -> Result<i64> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        candidate.check_identity()?;
        let id = Self::add_source_at_path(&tx, candidate.provider, &candidate.path)?;
        if receipt(&tx, candidate.provider, &candidate.path)?.is_some() {
            // A direct confirmation supersedes any earlier approval of this owned
            // source. Independent sources continue using their path-based behavior.
            renew_receipt(&tx, id, &super::files::random_id()?, candidate)?;
        }
        tx.commit()?;
        Ok(id)
    }

    pub(crate) fn open_collection_root(&self, source: &Source) -> Result<File> {
        match receipt(&self.db, source.provider, &source.path)? {
            Some(receipt) => receipt.candidate.open(),
            None => open_root(&source.path),
        }
    }

    pub(super) fn register_approved(
        &mut self,
        request: &str,
        previous: Option<&str>,
        candidate: &Candidate,
    ) -> Result<i64> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        candidate.check_identity()?;
        let path = candidate.path.to_str().context("invalid source path")?;
        let id = if let Some(id) = registered_id(&tx, candidate)? {
            if let Some(current) = receipt(&tx, candidate.provider, &candidate.path)? {
                if current.request_id == request {
                    ensure!(
                        current.candidate == *candidate,
                        "approval does not match its registered source"
                    );
                } else {
                    ensure!(
                        Some(current.request_id.as_str()) == previous,
                        "source has a newer approval"
                    );
                    renew_receipt(&tx, id, request, candidate)?;
                }
            } else {
                ensure!(previous.is_none(), "setup registration receipt is missing");
            }
            // Independent registrations retain their path-based behavior. Both
            // new consent and retries preserve an existing source's pause setting.
            id
        } else {
            ensure!(
                previous.is_none(),
                "previous source registration is missing"
            );
            tx.execute_batch("CREATE TABLE IF NOT EXISTS setup_source (
                source_id INTEGER PRIMARY KEY REFERENCES source(id),request_id TEXT NOT NULL UNIQUE,candidate TEXT NOT NULL
            )")?;
            let id: i64 = tx.query_row(
                "INSERT INTO source(provider,path) VALUES(?,?) RETURNING id",
                params![candidate.provider.as_str(), path],
                |r| r.get(0),
            )?;
            tx.execute(
                "INSERT INTO setup_source(source_id,request_id,candidate) VALUES(?,?,?)",
                params![id, request, serde_json::to_string(candidate)?],
            )?;
            id
        };
        tx.commit()?;
        Ok(id)
    }
}
