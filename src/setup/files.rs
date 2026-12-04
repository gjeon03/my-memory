use crate::{
    ingest::open_root,
    sources::{Identity, check_path},
};
use anyhow::{Context, Result, ensure};
use rustix::fs::{self, Dir, Mode, OFlags};
use std::fs::File;
use std::io::{Read, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

const DIR: OFlags = OFlags::RDONLY
    .union(OFlags::NOFOLLOW)
    .union(OFlags::DIRECTORY)
    .union(OFlags::CLOEXEC);
const FILE: OFlags = OFlags::NOFOLLOW
    .union(OFlags::CLOEXEC)
    .union(OFlags::NONBLOCK);
const MAX_BYTES: u64 = 16 * 1024;
const INBOX: &str = "source-requests";

pub(crate) fn random_id() -> Result<String> {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).map_err(|_| anyhow::anyhow!("secure random unavailable"))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

pub(super) fn valid_id(id: &str) -> bool {
    id.len() == 32
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn subdir(parent: &File, name: &str, owner: u32) -> Result<File> {
    match fs::mkdirat(parent, name, Mode::from_bits_truncate(0o700)) {
        Ok(()) => parent.sync_all()?,
        Err(rustix::io::Errno::EXIST) => (),
        Err(e) => return Err(e.into()),
    }
    let dir: File = fs::openat(parent, name, DIR, Mode::empty())?.into();
    let m = dir.metadata()?;
    ensure!(
        m.uid() == owner && m.mode() & 0o7777 == 0o700,
        "inbox directories must be private and archive-owned"
    );
    Ok(dir)
}

pub(super) struct Files {
    pub path: PathBuf,
    pub active: File,
    pub finished: File,
    owner: u32,
}

impl Files {
    pub fn open(archive: &Path) -> Result<Self> {
        check_path(archive)?;
        let dir = open_root(archive)?;
        let owner = rustix::process::geteuid().as_raw();
        ensure!(
            dir.metadata()?.uid() == owner,
            "archive must be owned by the current user"
        );
        let db: File = fs::openat(
            &dir,
            "archive.sqlite3",
            FILE | OFlags::RDONLY,
            Mode::empty(),
        )?
        .into();
        ensure!(db.metadata()?.is_file(), "existing archive required");
        crate::Archive::read_only(archive, true)
            .context("could not open the existing archive read-only")?;
        let active = subdir(&dir, INBOX, owner)?;
        let finished = subdir(&active, "finished", owner)?;
        Ok(Self {
            path: archive.join(INBOX),
            active,
            finished,
            owner,
        })
    }

    pub fn lock(&self) -> Result<File> {
        let dir = open_root(&self.path)?;
        // Use a fresh open file description for each lock, shared across processes.
        dir.lock()?;
        let finished: File = fs::openat(&dir, "finished", DIR, Mode::empty())?.into();
        for (current, expected) in [(&dir, &self.active), (&finished, &self.finished)] {
            let m = current.metadata()?;
            ensure!(
                Identity::of(current)? == Identity::of(expected)?
                    && m.uid() == self.owner
                    && m.mode() & 0o7777 == 0o700,
                "setup inbox was replaced or is no longer private"
            );
        }
        Ok(dir)
    }

    pub fn list_ids(&self) -> Result<(Vec<String>, Vec<String>)> {
        let mut ids = Vec::new();
        let mut errors = Vec::new();
        for (i, entry) in Dir::read_from(&self.active)?.enumerate() {
            ensure!(i < 256, "too many inbox entries; inspect local inbox");
            let entry = entry?;
            let name = entry.file_name().to_bytes();
            if matches!(name, b"." | b".." | b"finished") || name.starts_with(b".tmp-") {
                continue;
            }
            if let Some(id) = std::str::from_utf8(name)
                .ok()
                .and_then(|s| s.strip_suffix(".json"))
                .filter(|s| valid_id(s))
            {
                ids.push(id.to_owned());
            } else {
                errors.push("Unexpected file in source request inbox".into());
            }
        }
        ids.sort();
        Ok((ids, errors))
    }

    fn read_at(&self, parent: &File, name: &str) -> Result<Option<Vec<u8>>> {
        let fd = match fs::openat(parent, name, FILE | OFlags::RDONLY, Mode::empty()) {
            Ok(fd) => fd,
            Err(rustix::io::Errno::NOENT) => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        let file = File::from(fd);
        let m = file.metadata()?;
        ensure!(
            m.uid() == self.owner
                && m.is_file()
                && m.nlink() == 1
                && m.mode() & 0o7777 == 0o600
                && m.len() <= MAX_BYTES,
            "invalid request file"
        );
        let mut bytes = Vec::new();
        file.take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
        ensure!(bytes.len() as u64 <= MAX_BYTES, "oversized request");
        Ok(Some(bytes))
    }

    pub fn read(&self, id: &str) -> Result<Vec<u8>> {
        ensure!(valid_id(id), "invalid request id");
        let name = format!("{id}.json");
        match self.read_at(&self.active, &name)? {
            Some(bytes) => Ok(bytes),
            None => self
                .read_at(&self.finished, &name)?
                .context("unknown request id"),
        }
    }

    pub fn write(&self, id: &str, bytes: &[u8]) -> Result<()> {
        ensure!(
            valid_id(id) && bytes.len() as u64 <= MAX_BYTES,
            "invalid request size or id"
        );
        let tmp = format!(".tmp-{}", random_id()?);
        let name = format!("{id}.json");
        let mut file: File = fs::openat(
            &self.active,
            tmp.as_str(),
            FILE | OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL,
            Mode::from_bits_truncate(0o600),
        )?
        .into();
        let result = (|| -> Result<()> {
            file.write_all(bytes)?;
            file.sync_all()?;
            fs::renameat(&self.active, tmp.as_str(), &self.active, name.as_str())?;
            self.active.sync_all()?;
            Ok(())
        })();
        if result.is_err() {
            let _ = fs::unlinkat(&self.active, tmp.as_str(), fs::AtFlags::empty());
        }
        result
    }

    pub fn archive(&self, id: &str) -> Result<()> {
        let name = format!("{id}.json");
        fs::renameat(&self.active, name.as_str(), &self.finished, name.as_str())?;
        self.finished.sync_all()?;
        self.active.sync_all()?;
        Ok(())
    }
}
