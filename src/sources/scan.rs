use super::{ADAPTERS, Probe, ProbeStatus};
use crate::{Provider, adapters};
use anyhow::{Result, ensure};
use rustix::fs::{self, AtFlags, Dir, FileType, Mode, OFlags};
use serde::Serialize;
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::Read;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

const MAX_ENTRIES: usize = 10_000;
const MAX_FILES: usize = 256;
const MAX_BYTES: usize = 2 * 1024 * 1024;
const MAX_DEPTH: usize = 8;

#[derive(Clone, Copy, Debug, Serialize)]
pub struct ValidationWork {
    pub entries: usize,
    pub files: usize,
    pub bytes: usize,
}

pub(super) struct Budget {
    remaining: ValidationWork,
    initial: ValidationWork,
}

impl Default for Budget {
    fn default() -> Self {
        Self::new(MAX_ENTRIES, MAX_FILES, MAX_FILES * MAX_BYTES)
    }
}

impl Budget {
    pub(super) fn new(entries: usize, files: usize, bytes: usize) -> Self {
        let initial = ValidationWork {
            entries: entries.min(MAX_ENTRIES),
            files: files.min(MAX_FILES),
            bytes: bytes.min(MAX_FILES * MAX_BYTES),
        };
        Self {
            remaining: initial,
            initial,
        }
    }

    pub(super) fn used(&self) -> ValidationWork {
        ValidationWork {
            entries: self.initial.entries - self.remaining.entries,
            files: self.initial.files - self.remaining.files,
            bytes: self.initial.bytes - self.remaining.bytes,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Selection {
    Full,
    Explicit,
    Records,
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
        drilldown_truncated: false,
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
    inspect_selected(dir, path, budget, Selection::Full)
}

pub(super) fn inspect_selected(
    dir: &File,
    path: &Path,
    budget: &mut Budget,
    selection: Selection,
) -> Probe {
    let mut probe = unreadable(path);
    let mut evidence = Evidence::default();
    let res = walk(dir, path, 0, budget, selection, &mut evidence, &mut probe);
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
        probe.drilldown_truncated = false;
    }
    probe
}

pub(super) fn entries(
    dir: &File,
    remaining: &mut usize,
) -> Result<Option<Vec<(OsString, FileType)>>> {
    let mut entries = Vec::new();
    for entry in Dir::read_from(dir)? {
        let entry = entry?;
        let name = OsStr::from_bytes(entry.file_name().to_bytes());
        if name == "." || name == ".." {
            continue;
        }
        if *remaining == 0 {
            return Ok(None);
        }
        *remaining -= 1;
        let kind = match entry.file_type() {
            FileType::Unknown => {
                FileType::from_raw_mode(fs::statat(dir, name, AtFlags::SYMLINK_NOFOLLOW)?.st_mode)
            }
            known => known,
        };
        entries.push((name.to_owned(), kind));
    }
    entries.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    Ok(Some(entries))
}

fn walk(
    dir: &File,
    path: &Path,
    depth: usize,
    budget: &mut Budget,
    selection: Selection,
    evidence: &mut Evidence,
    probe: &mut Probe,
) -> Result<()> {
    let Some(entries) = entries(dir, &mut budget.remaining.entries)? else {
        evidence.limited = true;
        return Ok(());
    };
    let mut directories = Vec::new();
    for (name, kind) in entries {
        match kind {
            FileType::Directory => {
                if selection != Selection::Full && super::search::excluded_directory(&name) {
                    evidence.unknown = true;
                    continue;
                }
                let child = path.join(&name);
                if depth == 0 {
                    if probe.child_directories.len() < 24 && super::check_path(&child).is_ok() {
                        probe.child_directories.push(child);
                    } else {
                        probe.drilldown_truncated = true;
                    }
                }
                if depth == MAX_DEPTH {
                    evidence.limited = true;
                } else {
                    directories.push(name);
                }
            }
            FileType::RegularFile if Path::new(&name).extension() == Some(OsStr::new("jsonl")) => {
                probe.files_seen += 1;
                if (selection != Selection::Full && super::search::excluded_file(&name))
                    || (selection == Selection::Records && !super::search::record_filename(&name))
                {
                    evidence.unknown = true;
                    continue;
                }
                if budget.remaining.files == 0 || budget.remaining.bytes == 0 {
                    evidence.limited = true;
                    continue;
                }
                budget.remaining.files -= 1;
                let file: File = fs::openat(
                    dir,
                    &name,
                    OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK,
                    Mode::empty(),
                )?
                .into();
                ensure!(file.metadata()?.is_file(), "file changed during discovery");
                sample(file, evidence, probe, &mut budget.remaining.bytes)?;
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
        walk(
            &child,
            &path.join(name),
            depth + 1,
            budget,
            selection,
            evidence,
            probe,
        )?;
    }
    Ok(())
}

fn identified(provider: Provider, bytes: &[u8]) -> bool {
    adapters::parse(provider, bytes).is_ok_and(|transcript| transcript.native_id.is_some())
}

fn sample(
    file: File,
    evidence: &mut Evidence,
    probe: &mut Probe,
    budget: &mut usize,
) -> Result<()> {
    let size = file.metadata()?.len();
    let mut bytes = Vec::new();
    let limit = MAX_BYTES.min(*budget);
    let result = file.take(limit as u64).read_to_end(&mut bytes);
    *budget -= bytes.len();
    result?;
    if limit < MAX_BYTES && bytes.len() == limit && size > limit as u64 {
        evidence.limited = true;
    }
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
