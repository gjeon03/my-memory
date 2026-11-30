use std::fs::{self, File};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::Path;
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

use crate::Provider;

pub struct Archive {
    pub(crate) db: Connection,
}

pub(crate) fn create_data_dir(data_dir: &Path) -> Result<()> {
    ensure!(
        !data_dir.as_os_str().is_empty(),
        "explicit data directory required"
    );
    Ok(fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(data_dir)?)
}

pub fn lock_writer(data_dir: &Path) -> Result<File> {
    create_data_dir(data_dir)?;
    let lock = File::options()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .mode(0o600)
        .open(data_dir.join("collector.lock"))?;
    lock.try_lock()
        .context("archive collector lock unavailable")?;
    Ok(lock)
}

impl Archive {
    pub fn open_read_only(data_dir: &Path) -> Result<Self> {
        Self::read_only(data_dir, false)
    }

    pub(crate) fn read_only(data_dir: &Path, nofollow: bool) -> Result<Self> {
        ensure!(
            !data_dir.as_os_str().is_empty(),
            "explicit data directory required"
        );
        let path = data_dir.join("archive.sqlite3");
        let mut flags = rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY;
        if nofollow {
            flags.insert(rusqlite::OpenFlags::SQLITE_OPEN_NOFOLLOW);
        }
        let db = Connection::open_with_flags(&path, flags)
            .with_context(|| format!("cannot read archive {}", path.display()))?;
        db.busy_timeout(Duration::from_secs(5))?;
        let version: i64 = db.pragma_query_value(None, "user_version", |r| r.get(0))?;
        ensure!(
            matches!(version, 1 | 2),
            "unsupported archive schema version {version}"
        );
        Ok(Self { db })
    }
    pub fn open(data_dir: &Path) -> Result<Self> {
        create_data_dir(data_dir)?;
        let path = data_dir.join("archive.sqlite3");
        File::options()
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(&path)?;
        let mut db = Connection::open(path)?;
        db.busy_timeout(Duration::from_secs(5))?;
        let version: i64 = db.pragma_query_value(None, "user_version", |r| r.get(0))?;
        ensure!(
            (0..=2).contains(&version),
            "unsupported archive schema version {version}"
        );
        db.pragma_update(None, "foreign_keys", true)?;
        db.pragma_update(None, "journal_mode", "WAL")?;
        db.pragma_update(None, "synchronous", "FULL")?;
        if version < 2 {
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let current: i64 = tx.pragma_query_value(None, "user_version", |r| r.get(0))?;
            match current {
                0 => {
                    let empty =
                        tx.query_row("SELECT NOT EXISTS (SELECT 1 FROM sqlite_schema)", [], |r| {
                            r.get::<_, bool>(0)
                        })?;
                    ensure!(
                        empty,
                        "refusing to initialize an unrecognized nonempty database"
                    );
                    tx.execute_batch(include_str!("schema.sql"))?;
                }
                1 | 2 => (),
                _ => anyhow::bail!("unsupported archive schema version {current}"),
            }
            if current < 2 {
                tx.execute_batch(include_str!("schema-v2.sql"))?;
            }
            tx.commit()?;
        }
        Ok(Self { db })
    }

    pub fn add_source(&mut self, provider: Provider, path: &Path) -> Result<i64> {
        ensure!(path.is_dir(), "source must be an existing directory");
        ensure!(
            !fs::symlink_metadata(path)?.is_symlink(),
            "source must not be a symlink"
        );
        let path = path.canonicalize()?;
        self.add_source_at_path(provider, &path)
    }

    // Verified discovery paths already have descriptor-checked components. Resolving
    // them again here would follow a symlink introduced after validation.
    pub(crate) fn add_source_at_path(&mut self, provider: Provider, path: &Path) -> Result<i64> {
        let path = path.to_str().context("source path must be valid UTF-8")?;
        let id = self.db.query_row(
            "INSERT INTO source(provider,path) VALUES(?1,?2)
             ON CONFLICT(provider,path) DO UPDATE SET path=excluded.path RETURNING id",
            params![provider.as_str(), path],
            |r| r.get(0),
        )?;
        Ok(id)
    }

    pub(crate) fn source_id_at(&self, provider: Provider, path: &Path) -> Result<Option<i64>> {
        let path = path.to_str().context("invalid source path")?;
        Ok(self
            .db
            .query_row(
                "SELECT id FROM source WHERE provider=? AND path=?",
                params![provider.as_str(), path],
                |row| row.get(0),
            )
            .optional()?)
    }

    pub fn set_source_enabled(&mut self, id: i64, enabled: bool) -> Result<()> {
        ensure!(
            self.db
                .execute("UPDATE source SET enabled=? WHERE id=?", (enabled, id))?
                == 1,
            "unknown source {id}"
        );
        Ok(())
    }
}
