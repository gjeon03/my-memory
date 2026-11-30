use super::{
    Candidate, Discovery, Probe, ProbeStatus, allowed, check_path, physical_path, protected_path,
    scan,
};
use crate::ingest::open_root;
use anyhow::{Result, ensure};
use rustix::{fs::FileType, io::Errno};
use serde::Serialize;
use std::{
    collections::BTreeSet,
    ffi::OsStr,
    path::{Path, PathBuf},
};

pub const MAX_SEARCH_ROOTS: usize = 128;
const MAX_APP_ENTRIES: usize = 4096;
const MAX_DEPTH: usize = 8;
const MAX_DIRECTORIES: usize = 1024;
const MAX_ROOT_DIRECTORIES: usize = 128;
const MAX_ENTRIES: usize = 32_768;
const MAX_ROOT_ENTRIES: usize = 4096;
const MAX_VALIDATION_ENTRIES: usize = 100_000;
const MAX_VALIDATION_FILES: usize = 2048;
const MAX_VALIDATION_BYTES: usize = 128 * 1024 * 1024;
const MAX_ROOT_VALIDATION_ENTRIES: usize = 20_000;
const MAX_ROOT_VALIDATION_FILES: usize = 384;
const MAX_ROOT_VALIDATION_BYTES: usize = 24 * 1024 * 1024;
const MAX_ROOT_CANDIDATES: usize = 8;
const MAX_CANDIDATE_BYTES: usize = 16 * 1024 * 1024;
const MAX_CANDIDATES: usize = 48;
// MCP sends both structured data and its JSON text. Leave space for both and for candidate IDs.
const MAX_REPORT_BYTES: usize = 30 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SearchRootKind {
    Default,
    Explicit,
    App,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SearchRoot {
    pub path: PathBuf,
    pub kind: SearchRootKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SearchIssueKind {
    Missing,
    Unreadable,
    RootChanged,
    RootLimit,
    DirectoryLimit,
    EntryLimit,
    DepthLimit,
    ValidationLimit,
    ResultLimit,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SearchIssue {
    pub path: PathBuf,
    pub kind: SearchIssueKind,
}

#[derive(Default)]
pub struct SearchScope {
    pub roots: Vec<SearchRoot>,
    pub issues: Vec<SearchIssue>,
    excluded: Vec<PathBuf>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum UnsupportedFormat {
    Database,
    Json,
}

#[derive(Clone, Debug, Serialize)]
pub struct SearchCandidate {
    #[serde(flatten)]
    pub probe: Probe,
    pub origin: SearchRootKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unsupported_format: Option<UnsupportedFormat>,
}

#[derive(Default, Debug, Serialize)]
pub struct SearchReport {
    pub roots: Vec<SearchRoot>,
    pub candidates: Vec<SearchCandidate>,
    pub issues: Vec<SearchIssue>,
    pub incomplete: bool,
    pub results_truncated: bool,
    pub work: SearchWork,
}

#[derive(Default, Debug, Serialize)]
pub struct SearchWork {
    pub directories: usize,
    pub entries: usize,
    pub validation_entries: usize,
    pub validation_files: usize,
    pub validation_bytes: usize,
}

pub(crate) fn app_roots(
    defaults: &[PathBuf],
    extra: &[PathBuf],
    excluded: &[PathBuf],
    archive: &Path,
    home: Option<&Path>,
    include_apps: bool,
) -> Result<SearchScope> {
    ensure!(
        defaults.len() <= MAX_SEARCH_ROOTS
            && extra.len() <= MAX_SEARCH_ROOTS
            && excluded.len() <= MAX_SEARCH_ROOTS,
        "supply at most 128 directories"
    );
    let archive = protected_path(archive)?;
    let home = home.map(protected_path).transpose()?;
    let home = home.as_deref();
    let mut scope = SearchScope {
        excluded: excluded
            .iter()
            .map(|path| protected_path(path))
            .collect::<Result<_>>()?,
        ..SearchScope::default()
    };
    let mut seen = BTreeSet::new();
    for (paths, kind) in [
        (defaults, SearchRootKind::Default),
        (extra, SearchRootKind::Explicit),
    ] {
        for path in paths.iter().collect::<BTreeSet<_>>() {
            if path_excluded(path, &scope.excluded) {
                continue;
            }
            match || -> Result<PathBuf> {
                allowed(path, &archive, home)?;
                physical_path(&open_root(path)?, path)
            }() {
                Ok(path) if allowed(&path, &archive, home).is_ok() => {
                    push_root(&mut scope, &mut seen, path, kind);
                }
                Err(error) if missing(&error) => {
                    scope.issues.push(SearchIssue {
                        path: path.clone(),
                        kind: SearchIssueKind::Missing,
                    });
                }
                _ => {
                    scope.issues.push(SearchIssue {
                        path: path.clone(),
                        kind: SearchIssueKind::Unreadable,
                    });
                }
            }
        }
    }
    if include_apps && let Some(home) = home {
        for (parent, hidden_only) in [
            (home.to_owned(), true),
            (home.join("Library/Application Support"), false),
        ] {
            let mut remaining = MAX_APP_ENTRIES;
            let entries = open_root(&parent).and_then(|dir| scan::entries(&dir, &mut remaining));
            let entries = match entries {
                Ok(Some(entries)) => entries,
                Ok(None) => {
                    scope.issues.push(SearchIssue {
                        path: parent,
                        kind: SearchIssueKind::EntryLimit,
                    });
                    continue;
                }
                Err(error) if missing(&error) && !hidden_only => continue,
                Err(_) => {
                    scope.issues.push(SearchIssue {
                        path: parent,
                        kind: SearchIssueKind::Unreadable,
                    });
                    continue;
                }
            };
            for (name, kind) in entries {
                if kind != FileType::Directory
                    || excluded_directory(&name)
                    || (hidden_only && !name.as_encoded_bytes().starts_with(b"."))
                {
                    continue;
                }
                let path = parent.join(name);
                if allowed(&path, &archive, Some(home)).is_err() {
                    continue;
                }
                match open_root(&path).and_then(|dir| physical_path(&dir, &path)) {
                    Ok(path) if allowed(&path, &archive, Some(home)).is_ok() => {
                        if !push_root(&mut scope, &mut seen, path, SearchRootKind::App) {
                            break;
                        }
                    }
                    Ok(_) => (),
                    Err(_) => scope.issues.push(SearchIssue {
                        path,
                        kind: SearchIssueKind::Unreadable,
                    }),
                }
            }
        }
    }
    Ok(scope)
}

fn missing(error: &anyhow::Error) -> bool {
    error.downcast_ref::<Errno>() == Some(&Errno::NOENT)
}

fn push_root(
    scope: &mut SearchScope,
    seen: &mut BTreeSet<PathBuf>,
    path: PathBuf,
    kind: SearchRootKind,
) -> bool {
    if seen.contains(&path) || path_excluded(&path, &scope.excluded) {
        return true;
    }
    if scope.roots.len() == MAX_SEARCH_ROOTS {
        if !scope
            .issues
            .iter()
            .any(|issue| issue.kind == SearchIssueKind::RootLimit)
        {
            scope.issues.push(SearchIssue {
                path,
                kind: SearchIssueKind::RootLimit,
            });
        }
        return false;
    }
    seen.insert(path.clone());
    scope.roots.push(SearchRoot { path, kind });
    true
}

pub fn search_sources(
    scope: &SearchScope,
    archive: &Path,
    home: Option<&Path>,
) -> Result<SearchReport> {
    let mut search = Search::default();
    if !scope.roots.is_empty() {
        let paths: Vec<_> = scope.roots.iter().map(|root| root.path.clone()).collect();
        let service = Discovery::new(&paths, archive, home)?;
        search.run(&service, &scope.roots, &scope.excluded);
    }
    for issue in &scope.issues {
        search.issue(&issue.path, issue.kind);
    }
    Ok(search.report)
}

impl Discovery {
    pub fn search(&self, paths: &[PathBuf]) -> Result<SearchReport> {
        Ok(self.search_with_candidates(paths)?.0)
    }

    pub(crate) fn search_with_candidates(
        &self,
        paths: &[PathBuf],
    ) -> Result<(SearchReport, Vec<Option<Candidate>>)> {
        ensure!(
            paths.len() <= MAX_SEARCH_ROOTS,
            "request at most 128 directories"
        );
        let roots: Vec<_> = if paths.is_empty() {
            self.roots.iter().map(|(path, _)| path).collect()
        } else {
            paths.iter().collect()
        };
        let roots: Vec<_> = roots
            .into_iter()
            .collect::<BTreeSet<_>>()
            .into_iter()
            .map(|path| {
                let (root, _) = self.authorized_root(path)?;
                ensure!(
                    !path.strip_prefix(root)?.iter().any(excluded_directory),
                    "requested path traverses a directory excluded from discovery"
                );
                Ok(SearchRoot {
                    path: path.clone(),
                    kind: SearchRootKind::Explicit,
                })
            })
            .collect::<Result<_>>()?;
        let mut search = Search::default();
        search.run(self, &roots, &[]);
        Ok((search.report, search.confirmations))
    }
}

#[derive(Default)]
struct Search {
    report: SearchReport,
    confirmations: Vec<Option<Candidate>>,
    seen_candidates: BTreeSet<PathBuf>,
    output_bytes: usize,
}

struct RootBudget {
    directories: usize,
    entries: usize,
    candidates: usize,
    validation: scan::ValidationWork,
}

struct RootSearch<'a> {
    service: &'a Discovery,
    root: &'a SearchRoot,
    excluded: &'a [PathBuf],
    budget: RootBudget,
}

fn path_excluded(path: &Path, excluded: &[PathBuf]) -> bool {
    excluded.iter().any(|excluded| path.starts_with(excluded))
}

impl Search {
    fn run(&mut self, service: &Discovery, roots: &[SearchRoot], excluded: &[PathBuf]) {
        for root in roots {
            if self.reserve_output(root) {
                self.report.roots.push(root.clone());
            }
            let budget = RootBudget {
                directories: MAX_ROOT_DIRECTORIES
                    .min(MAX_DIRECTORIES - self.report.work.directories),
                entries: MAX_ROOT_ENTRIES.min(MAX_ENTRIES - self.report.work.entries),
                candidates: MAX_ROOT_CANDIDATES,
                validation: scan::ValidationWork {
                    entries: MAX_ROOT_VALIDATION_ENTRIES,
                    files: MAX_ROOT_VALIDATION_FILES,
                    bytes: MAX_ROOT_VALIDATION_BYTES,
                },
            };
            let mut search = RootSearch {
                service,
                root,
                excluded,
                budget,
            };
            self.walk(&mut search, &root.path, 0, false);
        }
    }

    fn reserve_output(&mut self, value: &impl Serialize) -> bool {
        let size = serde_json::to_vec(value).map_or(MAX_REPORT_BYTES, |bytes| bytes.len() + 1);
        if self.output_bytes + size > MAX_REPORT_BYTES {
            self.report.incomplete = true;
            self.report.results_truncated = true;
            return false;
        }
        self.output_bytes += size;
        true
    }

    fn issue(&mut self, path: &Path, kind: SearchIssueKind) {
        self.report.incomplete |= kind != SearchIssueKind::Missing;
        let issue = SearchIssue {
            path: path.into(),
            kind,
        };
        if !self.report.issues.contains(&issue) && self.reserve_output(&issue) {
            self.report.issues.push(issue);
        }
    }

    fn walk(
        &mut self,
        search: &mut RootSearch<'_>,
        path: &Path,
        depth: usize,
        metadata_only: bool,
    ) {
        if path_excluded(path, search.excluded) {
            return;
        }
        let root = search.root;
        let budget = &mut search.budget;
        if budget.candidates == 0 || self.report.candidates.len() == MAX_CANDIDATES {
            self.report.results_truncated = true;
            self.issue(&root.path, SearchIssueKind::ResultLimit);
            return;
        }
        if budget.directories == 0 {
            self.issue(&root.path, SearchIssueKind::DirectoryLimit);
            return;
        }
        budget.directories -= 1;
        self.report.work.directories += 1;
        let directory = match search.service.open_scoped(path) {
            Ok(Some(dir)) => dir,
            Ok(None) => {
                self.issue(path, SearchIssueKind::Unreadable);
                return;
            }
            Err(_) => {
                self.issue(path, SearchIssueKind::RootChanged);
                return;
            }
        };
        if path_excluded(&directory.path, search.excluded)
            || self.seen_candidates.contains(&directory.path)
        {
            return;
        }
        // Whole-folder registration uses the same path and would also include its descendants.
        let can_validate = !metadata_only
            && !search
                .excluded
                .iter()
                .any(|path| path.starts_with(&directory.path));
        let explicit = depth == 0 && root.kind != SearchRootKind::App;
        let conventional = directory.path.file_name().is_some_and(record_directory);
        let selection = if explicit || root.kind == SearchRootKind::Default {
            scan::Selection::Explicit
        } else {
            scan::Selection::Records
        };
        let prior = budget.entries;
        let entries = scan::entries(&directory.dir, &mut budget.entries);
        self.report.work.entries += prior - budget.entries;
        let entries = match entries {
            Ok(Some(entries)) => entries,
            Ok(None) => {
                self.issue(path, SearchIssueKind::EntryLimit);
                if can_validate && conventional {
                    self.validate(root, &directory, selection, budget);
                }
                return;
            }
            Err(_) => {
                self.issue(path, SearchIssueKind::Unreadable);
                return;
            }
        };

        let plausible = entries.iter().any(|(name, kind)| {
            *kind == FileType::RegularFile
                && !excluded_file(name)
                && Path::new(name).extension() == Some(OsStr::new("jsonl"))
                && (explicit || record_filename(name))
        });
        let validate = can_validate && (plausible || conventional);
        if validate {
            self.validate(root, &directory, selection, budget);
        }

        for (name, kind) in entries {
            let path = directory.path.join(&name);
            if check_path(&path).is_err() {
                self.report.incomplete = true;
                continue;
            }
            if kind == FileType::Directory && !excluded_directory(&name) {
                if depth == MAX_DEPTH {
                    self.issue(&directory.path, SearchIssueKind::DepthLimit);
                } else {
                    self.walk(search, &path, depth + 1, metadata_only || validate);
                }
            } else if kind == FileType::RegularFile
                && !excluded_file(&name)
                && let Some(unsupported) = unsupported_format(&name)
            {
                let mut probe = scan::unreadable(&path);
                probe.status = ProbeStatus::Unknown;
                self.add_candidate(root, probe, Some(unsupported), None, &mut search.budget);
            }
        }
    }

    fn validate(
        &mut self,
        root: &SearchRoot,
        directory: &super::ScopedDirectory,
        selection: scan::Selection,
        root_budget: &mut RootBudget,
    ) {
        let work = &mut self.report.work;
        let remaining = &mut root_budget.validation;
        let mut budget = scan::Budget::new(
            remaining
                .entries
                .min(MAX_VALIDATION_ENTRIES - work.validation_entries),
            remaining
                .files
                .min(MAX_VALIDATION_FILES - work.validation_files),
            remaining
                .bytes
                .min(MAX_VALIDATION_BYTES - work.validation_bytes)
                .min(MAX_CANDIDATE_BYTES),
        );
        let result = directory.probe(&mut budget, selection);
        let used = budget.used();
        remaining.entries -= used.entries;
        remaining.files -= used.files;
        remaining.bytes -= used.bytes;
        work.validation_entries += used.entries;
        work.validation_files += used.files;
        work.validation_bytes += used.bytes;
        match result {
            Ok((probe, candidate)) => {
                match probe.status {
                    ProbeStatus::LimitReached => {
                        self.issue(&probe.path, SearchIssueKind::ValidationLimit)
                    }
                    ProbeStatus::Unreadable => self.issue(&probe.path, SearchIssueKind::Unreadable),
                    _ => (),
                }
                self.add_candidate(root, probe, None, candidate, root_budget);
            }
            Err(_) => self.issue(&directory.path, SearchIssueKind::RootChanged),
        }
    }

    fn add_candidate(
        &mut self,
        root: &SearchRoot,
        mut probe: Probe,
        unsupported_format: Option<UnsupportedFormat>,
        candidate: Option<Candidate>,
        budget: &mut RootBudget,
    ) {
        if !self.seen_candidates.insert(probe.path.clone()) {
            return;
        }
        if budget.candidates == 0 || self.report.candidates.len() == MAX_CANDIDATES {
            self.report.results_truncated = true;
            self.issue(&root.path, SearchIssueKind::ResultLimit);
            return;
        }
        budget.candidates -= 1;
        let count = probe.child_directories.len();
        let mut remaining = 2048;
        probe.child_directories.retain(|path| {
            let size = serde_json::to_vec(path).map_or(usize::MAX, |encoded| encoded.len() + 1);
            if size > remaining {
                return false;
            }
            remaining -= size;
            true
        });
        probe.drilldown_truncated |= count != probe.child_directories.len();
        let item = SearchCandidate {
            probe,
            origin: root.kind,
            unsupported_format,
        };
        if self.reserve_output(&item) {
            self.report.candidates.push(item);
            self.confirmations.push(candidate);
        }
    }
}

fn record_directory(name: &OsStr) -> bool {
    name.to_str().is_some_and(|name| {
        matches!(
            name.to_ascii_lowercase().as_str(),
            "sessions" | "archived_sessions" | "projects" | "conversations" | "transcripts"
        )
    })
}

pub(super) fn record_filename(name: &OsStr) -> bool {
    let Some(stem) = Path::new(name).file_stem().and_then(OsStr::to_str) else {
        return false;
    };
    let stem = stem.to_ascii_lowercase();
    let uuid = stem.len() == 36
        && stem.split('-').map(str::len).eq([8, 4, 4, 4, 12])
        && stem.bytes().all(|b| b == b'-' || b.is_ascii_hexdigit());
    uuid || ["rollout", "session", "conversation", "transcript"]
        .iter()
        .any(|prefix| {
            stem == *prefix
                || stem
                    .strip_prefix(prefix)
                    .is_some_and(|suffix| suffix.starts_with(['-', '_']) || suffix == "s")
        })
}

fn unsupported_format(name: &OsStr) -> Option<UnsupportedFormat> {
    match Path::new(name)
        .extension()?
        .to_str()?
        .to_ascii_lowercase()
        .as_str()
    {
        "db" | "sqlite" | "sqlite3" => Some(UnsupportedFormat::Database),
        "json" if record_filename(name) => Some(UnsupportedFormat::Json),
        _ => None,
    }
}

pub(super) fn excluded_directory(name: &OsStr) -> bool {
    name.to_str().is_none_or(|name| {
        let name = name.trim_start_matches('.').to_ascii_lowercase();
        matches!(
            name.as_str(),
            "auth"
                | "aws"
                | "blob_storage"
                | "cache"
                | "cachestorage"
                | "caches"
                | "code cache"
                | "config"
                | "credentials"
                | "git"
                | "github"
                | "gnupg"
                | "gpucache"
                | "keychains"
                | "logs"
                | "node_modules"
                | "service worker"
                | "settings"
                | "ssh"
                | "trash"
                | "venv"
                | "vendor"
                | "webstorage"
                | "__pycache__"
        )
    })
}

pub(super) fn excluded_file(name: &OsStr) -> bool {
    Path::new(name)
        .file_stem()
        .and_then(OsStr::to_str)
        .is_none_or(|stem| {
            stem.trim_start_matches('.')
                .split(['-', '_', '.'])
                .any(|part| {
                    matches!(
                        part.to_ascii_lowercase().as_str(),
                        "auth"
                            | "cache"
                            | "config"
                            | "credentials"
                            | "debug"
                            | "log"
                            | "logs"
                            | "secrets"
                            | "settings"
                            | "telemetry"
                            | "tokens"
                    )
                })
        })
}
