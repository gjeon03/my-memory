use anyhow::{Context, Result, ensure};
use rustix::fs::{self, Mode, OFlags, RenameFlags};
use rustix::io::Errno;
use serde::{Deserialize, Serialize};
use std::{
    ffi::OsStr,
    fs::File,
    io::{Read, Write},
    os::unix::fs::MetadataExt,
    path::{Component, Path, PathBuf},
};

use crate::sources::{Identity, check_path};

pub(super) const DIRECTORY: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);
const SAFE_FILE: OFlags = OFlags::NOFOLLOW
    .union(OFlags::CLOEXEC)
    .union(OFlags::NONBLOCK);
const CONFIG_LIMIT: u64 = 16 * 1024 * 1024;
pub(super) const PRIVATE: Mode = Mode::RUSR.union(Mode::WUSR);
const PRIVATE_DIR: Mode = PRIVATE.union(Mode::XUSR);

#[derive(Eq, PartialEq)]
pub(super) struct Directory {
    ancestors: Vec<Identity>,
    path: PathBuf,
}

impl Directory {
    pub(super) fn inspect(path: &Path) -> Result<Self> {
        check_path(path)?;
        let mut dir = File::open("/")?;
        let mut ancestors = vec![Identity::of(&dir)?];
        for part in path.iter().skip(1) {
            match fs::openat(&dir, part, DIRECTORY, Mode::empty()) {
                Ok(fd) => {
                    dir = fd.into();
                    ancestors.push(Identity::of(&dir)?);
                }
                Err(Errno::NOENT) => break,
                Err(e) => return Err(e.into()),
            }
        }
        Ok(Self {
            ancestors,
            path: path.to_owned(),
        })
    }

    pub(super) fn contains(&self, identity: Identity) -> bool {
        self.ancestors.contains(&identity)
    }

    pub(super) fn exists(&self) -> bool {
        self.ancestors.len() == self.path.components().count()
    }

    pub(super) fn verify(&self) -> Result<()> {
        ensure!(
            Self::inspect(&self.path)? == *self,
            "미리보기 이후 설정 폴더가 변경되었습니다."
        );
        Ok(())
    }

    pub(super) fn open(&self, create: bool) -> Result<Option<File>> {
        let mut dir = File::open("/")?;
        for (i, part) in self.path.components().enumerate() {
            if let Component::Normal(part) = part {
                dir = match fs::openat(&dir, part, DIRECTORY, Mode::empty()) {
                    Ok(fd) => fd.into(),
                    Err(Errno::NOENT) if create && i >= self.ancestors.len() => {
                        fs::mkdirat(&dir, part, PRIVATE_DIR)?;
                        dir.sync_all()?;
                        fs::openat(&dir, part, DIRECTORY, Mode::empty())?.into()
                    }
                    Err(Errno::NOENT) if i >= self.ancestors.len() => return Ok(None),
                    Err(e) => return Err(e.into()),
                };
            }
            if let Some(expected) = self.ancestors.get(i) {
                ensure!(
                    Identity::of(&dir)? == *expected,
                    "미리보기 이후 설정 폴더가 변경되었습니다."
                );
            }
        }
        Ok(Some(dir))
    }

    pub(super) fn verify_open(&self, opened: &File) -> Result<()> {
        let current = self
            .open(false)?
            .ok_or_else(|| anyhow::anyhow!("설정 폴더가 사라졌습니다."))?;
        ensure!(
            Identity::of(&current)? == Identity::of(opened)?,
            "미리보기 이후 설정 폴더가 변경되었습니다."
        );
        Ok(())
    }
}

#[derive(Eq, PartialEq)]
pub(super) struct Contents {
    id: Identity,
    mode: u32,
    pub(super) bytes: Vec<u8>,
}

impl Contents {
    pub(super) fn read(dir: &File, name: &OsStr) -> Result<Option<Self>> {
        let fd = match fs::openat(dir, name, SAFE_FILE | OFlags::RDONLY, Mode::empty()) {
            Ok(fd) => fd,
            Err(Errno::NOENT) => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        let file = File::from(fd);
        let meta = file.metadata()?;
        ensure!(
            meta.is_file()
                && meta.uid() == rustix::process::geteuid().as_raw()
                && meta.nlink() == 1,
            "현재 사용자 소유의 일반 설정 파일이 필요합니다."
        );
        ensure!(meta.len() <= CONFIG_LIMIT, "설정 파일이 너무 큽니다.");
        let id = Identity::of(&file)?;
        let mut bytes = Vec::new();
        (&file).take(CONFIG_LIMIT + 1).read_to_end(&mut bytes)?;
        let after = file.metadata()?;
        ensure!(
            bytes.len() as u64 == meta.len()
                && after.mtime() == meta.mtime()
                && after.mtime_nsec() == meta.mtime_nsec()
                && after.ctime() == meta.ctime()
                && after.ctime_nsec() == meta.ctime_nsec(),
            "설정 파일을 읽는 동안 변경되었습니다."
        );
        Ok(Some(Self {
            id,
            mode: meta.mode() & 0o777,
            bytes,
        }))
    }

    pub(super) fn mode(&self) -> Mode {
        Mode::from_bits_truncate(self.mode as _)
    }
}

pub(super) struct Target {
    pub(super) path: PathBuf,
    pub(super) parent: Directory,
    pub(super) before: Option<Contents>,
}

impl Target {
    pub(super) fn inspect(path: PathBuf) -> Result<Self> {
        let parent = Directory::inspect(
            path.parent()
                .ok_or_else(|| anyhow::anyhow!("파일 경로가 필요합니다."))?,
        )?;
        let before = match parent.open(false)? {
            Some(dir) => {
                Contents::read(&dir, path.file_name().expect("checked absolute file path"))?
            }
            None => None,
        };
        Ok(Self {
            path,
            parent,
            before,
        })
    }

    pub(super) fn name(&self) -> &OsStr {
        self.path.file_name().expect("checked absolute file path")
    }

    pub(super) fn verify(&self) -> Result<()> {
        self.parent.verify()?;
        let current = self.parent.open(false)?;
        let contents = current
            .as_ref()
            .map(|dir| Contents::read(dir, self.name()))
            .transpose()?
            .flatten();
        ensure!(
            contents == self.before,
            "미리보기 이후 설정 파일이 변경되었습니다."
        );
        Ok(())
    }

    pub(super) fn verify_at(&self, dir: &File) -> Result<()> {
        self.parent.verify_open(dir)?;
        ensure!(
            Contents::read(dir, self.name())? == self.before,
            "미리보기 이후 설정 파일이 변경되었습니다."
        );
        Ok(())
    }
}

pub(super) fn random_name(prefix: &str) -> Result<String> {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes)
        .map_err(|_| anyhow::anyhow!("임시 파일 이름을 만들 수 없습니다."))?;
    Ok(format!("{prefix}{:032x}", u128::from_be_bytes(bytes)))
}

pub(super) fn create(dir: &File, name: &OsStr, bytes: &[u8], mode: Mode) -> Result<File> {
    let mut file: File = fs::openat(
        dir,
        name,
        SAFE_FILE | OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL,
        PRIVATE,
    )?
    .into();
    let result = (|| {
        fs::fchmod(&file, mode)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::unlinkat(dir, name, fs::AtFlags::empty());
    }
    result.map(|()| file)
}

pub(super) fn rename_new(dir: &File, tmp: &OsStr, name: &OsStr) -> Result<()> {
    fs::renameat_with(dir, tmp, dir, name, RenameFlags::NOREPLACE)?;
    Ok(())
}

pub(super) fn write_atomic(dir: &File, target: &Target, bytes: &[u8], mode: Mode) -> Result<()> {
    let tmp = random_name(".my-memory-tmp-")?;
    let tmp = OsStr::new(&tmp);
    create(dir, tmp, bytes, mode)?;
    let result = (|| {
        target.verify_at(dir)?;
        if target.before.is_some() {
            fs::renameat(dir, tmp, dir, target.name())?;
        } else {
            rename_new(dir, tmp, target.name())?;
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::unlinkat(dir, tmp, fs::AtFlags::empty());
    }
    result
}

pub(super) fn make_directory(dir: &File, name: &OsStr) -> Result<File> {
    fs::mkdirat(dir, name, PRIVATE_DIR)?;
    Ok(fs::openat(dir, name, DIRECTORY, Mode::empty())?.into())
}

const STAGE_PREFIX: &str = ".my-memory-setup-";
const STAGED_FILE: &str = "configuration";

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Signature {
    identity: Identity,
    mode: u32,
    digest: String,
}

impl Signature {
    fn new(contents: &Contents) -> Self {
        Self {
            identity: contents.id,
            mode: contents.mode,
            digest: super::digest(&contents.bytes),
        }
    }

    fn matches(&self, contents: &Contents) -> bool {
        self.identity == contents.id
            && self.mode == contents.mode
            && self.digest == super::digest(&contents.bytes)
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Receipt {
    name: String,
    directory: Identity,
    prepared: Identity,
    before: Option<Signature>,
}

#[derive(Eq, PartialEq)]
pub(super) enum Publication {
    Unpublished,
    Published,
    Displaced(Option<Contents>),
}

impl Receipt {
    fn open(&self, parent: &File) -> Result<File> {
        ensure!(
            self.name
                .strip_prefix(STAGE_PREFIX)
                .is_some_and(|id| { id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()) }),
            "설치 복구 폴더 이름이 올바르지 않습니다."
        );
        let dir: File = fs::openat(parent, self.name.as_str(), DIRECTORY, Mode::empty())?.into();
        let meta = dir.metadata()?;
        ensure!(
            Identity::of(&dir)? == self.directory
                && meta.uid() == rustix::process::geteuid().as_raw()
                && meta.mode() & 0o777 == 0o700,
            "설치 복구 폴더를 확인할 수 없습니다."
        );
        Ok(dir)
    }

    pub(super) fn inspect(&self, config: &Target) -> Result<Publication> {
        let parent = config
            .parent
            .open(false)?
            .context("설치 복구 폴더의 상위 경로가 없습니다.")?;
        Ok(self.state(&self.open(&parent)?))
    }

    pub(super) fn is_live(&self, config: &Target) -> bool {
        config
            .before
            .as_ref()
            .is_some_and(|file| file.id == self.prepared)
    }

    pub(super) fn path(&self, config: &Target) -> PathBuf {
        config.path.with_file_name(&self.name).join(STAGED_FILE)
    }

    fn state(&self, stage: &File) -> Publication {
        match (
            self.before.as_ref(),
            Contents::read(stage, OsStr::new(STAGED_FILE)),
        ) {
            (_, Ok(Some(file))) if file.id == self.prepared => Publication::Unpublished,
            (Some(before), Ok(Some(file))) if before.matches(&file) => Publication::Published,
            (None, Ok(None)) => Publication::Published,
            (Some(_), Ok(Some(displaced))) => Publication::Displaced(Some(displaced)),
            _ => Publication::Displaced(None),
        }
    }

    pub(super) fn clean(&self, parent: &File, expected: &Publication) -> Result<()> {
        if matches!(expected, Publication::Displaced(_)) {
            return Ok(());
        }
        let stage = self.open(parent)?;
        ensure!(
            self.state(&stage) == *expected,
            "설치 복구 폴더가 변경되었습니다."
        );
        match fs::unlinkat(&stage, STAGED_FILE, fs::AtFlags::empty()) {
            Ok(()) | Err(Errno::NOENT) => (),
            Err(e) => return Err(e.into()),
        }
        fs::unlinkat(parent, self.name.as_str(), fs::AtFlags::REMOVEDIR)?;
        parent.sync_all()?;
        Ok(())
    }
}

pub(super) struct PreparedConfig {
    pub(super) receipt: Receipt,
    stage: File,
}

impl PreparedConfig {
    pub(super) fn new(parent: &File, target: &Target, bytes: &[u8], mode: Mode) -> Result<Self> {
        let name = random_name(STAGE_PREFIX)?;
        let stage = make_directory(parent, OsStr::new(&name))?;
        let prepared = (|| {
            let file = create(&stage, OsStr::new(STAGED_FILE), bytes, mode)?;
            let prepared = Identity::of(&file)?;
            stage.sync_all()?;
            parent.sync_all()?;
            Ok(Receipt {
                directory: Identity::of(&stage)?,
                name: name.clone(),
                prepared,
                before: target.before.as_ref().map(Signature::new),
            })
        })();
        match prepared {
            Ok(receipt) => Ok(Self { receipt, stage }),
            Err(error) => {
                let _ = fs::unlinkat(&stage, STAGED_FILE, fs::AtFlags::empty());
                let _ = fs::unlinkat(parent, name.as_str(), fs::AtFlags::REMOVEDIR);
                Err(error)
            }
        }
    }

    pub(super) fn replace(&self, parent: &File, target: &Target) -> Result<()> {
        target.verify_at(parent)?;
        #[cfg(test)]
        super::tests::trigger(super::tests::Point::BeforeSwap, &target.path)?;
        let flags = if self.receipt.before.is_some() {
            RenameFlags::EXCHANGE
        } else {
            RenameFlags::NOREPLACE
        };
        fs::renameat_with(&self.stage, STAGED_FILE, parent, target.name(), flags)?;
        Ok(())
    }

    pub(super) fn state(&self) -> Publication {
        self.receipt.state(&self.stage)
    }

    pub(super) fn sync(&self, parent: &File) -> Result<()> {
        self.stage.sync_all()?;
        parent.sync_all()?;
        Ok(())
    }
}
