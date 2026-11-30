use super::{ADAPTERS, Probe, ProbeStatus};
use crate::{Provider, adapters};
use anyhow::{Result, ensure};
use rustix::fs::{self, AtFlags, Dir, FileType, Mode, OFlags};
use std::ffi::OsStr;
use std::fs::File;
use std::io::Read;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

const MAX_ENTRIES: usize = 10_000;
const MAX_FILES: usize = 256;
const MAX_BYTES: usize = 2 * 1024 * 1024;
const MAX_DEPTH: usize = 8;

#[derive(Default)]
pub(super) struct Budget {
    entries: usize,
    files: usize,
}

pub(super) fn unreadable(path: &Path) -> Probe {
    Probe {
        path: path.into(),
        status: ProbeStatus::Unreadable,
        provider: None,
        sampled_files: 0,
        files_seen: 0,
        partial_content: false,
        child_directories: Vec::new(),
    }
}

#[derive(Default)]
struct Evidence {
    claude: bool,
    codex: bool,
    unknown: bool,
    limited: bool,
}

impl Evidence {
    fn observe(&mut self, provider: Provider) {
        match provider {
            Provider::Claude => self.claude = true,
            Provider::Codex => self.codex = true,
        }
    }
}

pub(super) fn inspect(dir: &File, path: &Path, budget: &mut Budget) -> Probe {
    let mut probe = unreadable(path);
    let mut evidence = Evidence::default();
    let res = walk(dir, path, 0, budget, &mut evidence, &mut probe);
    probe.status = if res.is_err() {
        ProbeStatus::Unreadable
    } else if evidence.limited {
        ProbeStatus::LimitReached
    } else if evidence.claude && evidence.codex {
        ProbeStatus::Ambiguous
    } else if evidence.unknown {
        ProbeStatus::Unknown
    } else if evidence.claude || evidence.codex {
        probe.provider = Some(if evidence.claude {
            Provider::Claude
        } else {
            Provider::Codex
        });
        ProbeStatus::Verified
    } else {
        ProbeStatus::Empty
    };
    if matches!(
        probe.status,
        ProbeStatus::LimitReached | ProbeStatus::Unknown | ProbeStatus::Ambiguous
    ) {
        probe.child_directories.sort();
    } else {
        probe.child_directories.clear();
    }
    probe
}

fn walk(
    dir: &File,
    path: &Path,
    depth: usize,
    budget: &mut Budget,
    evidence: &mut Evidence,
    probe: &mut Probe,
) -> Result<()> {
    let mut directories = Vec::new();
    for entry in Dir::read_from(dir)? {
        let entry = entry?;
        let name = OsStr::from_bytes(entry.file_name().to_bytes());
        if name == "." || name == ".." {
            continue;
        }
        if budget.entries == MAX_ENTRIES {
            evidence.limited = true;
            break;
        }
        budget.entries += 1;
        let kind = match entry.file_type() {
            FileType::Unknown => {
                FileType::from_raw_mode(fs::statat(dir, name, AtFlags::SYMLINK_NOFOLLOW)?.st_mode)
            }
            known => known,
        };
        match kind {
            FileType::Directory => {
                let child = path.join(name);
                if depth == 0 && probe.child_directories.len() < 24 && child.to_str().is_some() {
                    probe.child_directories.push(child);
                }
                if depth == MAX_DEPTH {
                    evidence.limited = true;
                } else {
                    directories.push(name.to_owned());
                }
            }
            FileType::RegularFile if Path::new(name).extension() == Some(OsStr::new("jsonl")) => {
                probe.files_seen += 1;
                if budget.files == MAX_FILES {
                    evidence.limited = true;
                    continue;
                }
                budget.files += 1;
                let file: File = fs::openat(
                    dir,
                    name,
                    OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK,
                    Mode::empty(),
                )?
                .into();
                ensure!(file.metadata()?.is_file(), "file changed during discovery");
                sample(file, evidence, probe)?;
                probe.sampled_files += 1;
            }
            _ => (),
        }
    }
    for name in directories {
        if evidence.limited {
            break;
        }
        let child = fs::openat(
            dir,
            &name,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::DIRECTORY,
            Mode::empty(),
        )?
        .into();
        walk(&child, &path.join(name), depth + 1, budget, evidence, probe)?;
    }
    Ok(())
}

fn identified(provider: Provider, bytes: &[u8]) -> bool {
    adapters::parse(provider, bytes).is_ok_and(|transcript| transcript.native_id.is_some())
}

fn sample(file: File, evidence: &mut Evidence, probe: &mut Probe) -> Result<()> {
    let size = file.metadata()?.len();
    let mut bytes = Vec::new();
    file.take(MAX_BYTES as u64).read_to_end(&mut bytes)?;
    let end = bytes.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
    probe.partial_content |= size > end as u64;
    if end == 0 || bytes[..end].iter().all(u8::is_ascii_whitespace) {
        evidence.limited |= size > MAX_BYTES as u64;
        return Ok(());
    }
    let complete = &bytes[..end];
    if let Some(adapter) = ADAPTERS.iter().find(|a| identified(a.provider, complete)) {
        evidence.observe(adapter.provider);
    } else {
        evidence.unknown = true;
        // Distinguish a file combining identifiable native formats from arbitrary JSONL.
        for line in complete.split_inclusive(|b| *b == b'\n') {
            if line.iter().all(u8::is_ascii_whitespace) {
                continue;
            }
            for adapter in ADAPTERS {
                if identified(adapter.provider, line) {
                    evidence.observe(adapter.provider);
                }
            }
            if evidence.claude && evidence.codex {
                break;
            }
        }
    }
    Ok(())
}
