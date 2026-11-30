mod scan;
mod search;

pub(crate) use search::app_roots;
pub use search::{
    MAX_SEARCH_ROOTS, SearchCandidate, SearchIssue, SearchIssueKind, SearchReport, SearchRoot,
    SearchRootKind, SearchScope, SearchWork, UnsupportedFormat, search_sources,
};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};

use crate::{
    Archive, Provider,
    ingest::{open_components, open_root},
};

#[derive(Clone, Copy, Debug, Serialize)]
pub struct Adapter {
    pub provider: Provider,
    pub display_name: &'static str,
}

pub const ADAPTERS: [Adapter; 2] = [
    Adapter {
        provider: Provider::Claude,
        display_name: "Claude Code",
    },
    Adapter {
        provider: Provider::Codex,
        display_name: "Codex",
    },
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProbeStatus {
    Verified,
    Empty,
    Unknown,
    Ambiguous,
    Unreadable,
    LimitReached,
}

impl ProbeStatus {
    pub fn guidance(self) -> &'static str {
        match self {
            Self::Verified => "A supported format was found in complete sampled records.",
            Self::Empty => {
                "No complete identifying records yet. Start a session or select another directory."
            }
            Self::Unknown => {
                "The sample includes unrecognized JSONL. Select a directory containing supported session records."
            }
            Self::Ambiguous => {
                "Multiple record formats found. Select separate directories for each format."
            }
            Self::Unreadable => {
                "Select an existing directory with readable files and no symlink ancestors."
            }
            Self::LimitReached => "Discovery limit reached. Request narrower child directories.",
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct Probe {
    pub path: PathBuf,
    pub status: ProbeStatus,
    pub provider: Option<Provider>,
    pub sampled_files: usize,
    pub files_seen: usize,
    pub partial_content: bool,
    pub child_directories: Vec<PathBuf>,
    pub drilldown_truncated: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Identity {
    device: u64,
    inode: u64,
}

impl Identity {
    pub(crate) fn of(file: &File) -> Result<Self> {
        let m = file.metadata()?;
        Ok(Self {
            device: m.dev(),
            inode: m.ino(),
        })
    }
}

pub(crate) fn check_path(path: &Path) -> Result<()> {
    ensure!(
        path.is_absolute()
            && path.to_str().is_some()
            && path.as_os_str().len() <= 4096
            && path
                .components()
                .all(|c| matches!(c, Component::RootDir | Component::Normal(_))),
        "expected a bounded absolute path without parent traversal"
    );
    Ok(())
}

// Case-insensitive filesystems can expose the same directory under multiple
// spellings. Obtain the on-disk spelling from the open descriptor on macOS.
pub(crate) fn physical_path(file: &File, path: &Path) -> Result<PathBuf> {
    #[cfg(target_os = "macos")]
    let resolved = {
        use std::os::unix::ffi::OsStrExt;
        PathBuf::from(std::ffi::OsStr::from_bytes(
            rustix::fs::getpath(file)?.to_bytes(),
        ))
    };
    #[cfg(not(target_os = "macos"))]
    let resolved = path.canonicalize()?;
    ensure!(
        Identity::of(file)? == Identity::of(&open_root(&resolved)?)?,
        "directory moved during verification"
    );
    check_path(path)?;
    Ok(resolved)
}

pub(crate) fn protected_path(path: &Path) -> Result<PathBuf> {
    check_path(path)?;
    match open_root(path) {
        Ok(dir) => physical_path(&dir, path),
        Err(_) => Ok(path.components().collect()),
    }
}

fn allowed(path: &Path, archive: &Path, home: Option<&Path>) -> Result<()> {
    check_path(path)?;
    check_path(archive)?;
    ensure!(
        path.parent().is_some()
            && home.is_none_or(|home| !home.starts_with(path))
            && !archive.starts_with(path)
            && !path.starts_with(archive),
        "choose a narrower source outside the archive and below the user home or another approved directory"
    );
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Candidate {
    pub root: PathBuf,
    pub root_identity: Identity,
    pub path: PathBuf,
    pub identity: Identity,
    pub provider: Provider,
}

impl Candidate {
    pub(crate) fn open(&self) -> Result<File> {
        ensure!(
            self.path.starts_with(&self.root),
            "candidate is outside the approved root"
        );
        let root = open_root(&self.root)?;
        ensure!(
            Identity::of(&root)? == self.root_identity
                && physical_path(&root, &self.root)? == self.root,
            "approved root was replaced"
        );
        let dir = open_components(root, self.path.strip_prefix(&self.root)?)?;
        ensure!(
            Identity::of(&dir)? == self.identity && physical_path(&dir, &self.path)? == self.path,
            "candidate directory was replaced"
        );
        Ok(dir)
    }

    pub(crate) fn validate_scope(&self, archive: &Path, home: Option<&Path>) -> Result<()> {
        allowed(&self.root, archive, home)?;
        allowed(&self.path, archive, home)
    }

    pub(crate) fn verify(&self, archive: &Path, home: Option<&Path>) -> Result<()> {
        self.validate_scope(archive, home)?;
        let dir = self.open()?;
        let probe = scan::inspect(&dir, &self.path, &mut scan::Budget::default());
        ensure!(
            probe.status == ProbeStatus::Verified,
            "{}",
            probe.status.guidance()
        );
        ensure!(
            probe.provider == Some(self.provider),
            "source format changed since inspection"
        );
        self.check_identity()
    }

    pub(crate) fn check_identity(&self) -> Result<()> {
        self.open()?;
        Ok(())
    }
}

pub struct Discovery {
    roots: Vec<(PathBuf, Option<Identity>)>,
    archive: PathBuf,
    home: Option<PathBuf>,
}

impl Discovery {
    pub fn new(roots: &[PathBuf], archive: &Path, home: Option<&Path>) -> Result<Self> {
        ensure!(
            !roots.is_empty() && roots.len() <= MAX_SEARCH_ROOTS,
            "supply 1–128 explicit allowed roots"
        );
        let archive = protected_path(archive)?;
        let home = home.map(protected_path).transpose()?;
        let mut scoped = Vec::new();
        for path in roots {
            allowed(path, &archive, home.as_deref())?;
            let (location, identity) = match open_root(path) {
                Ok(dir) => (physical_path(&dir, path)?, Some(Identity::of(&dir)?)),
                Err(_) => (path.components().collect(), None),
            };
            allowed(&location, &archive, home.as_deref())?;
            scoped.push((location, identity));
        }
        Ok(Self {
            roots: scoped,
            archive,
            home,
        })
    }

    pub fn discover(&self, paths: &[PathBuf]) -> Result<Vec<Probe>> {
        Ok(self
            .inspect(paths)?
            .into_iter()
            .map(|(probe, _)| probe)
            .collect())
    }

    pub(crate) fn inspect(&self, paths: &[PathBuf]) -> Result<Vec<(Probe, Option<Candidate>)>> {
        ensure!(
            paths.len() <= MAX_SEARCH_ROOTS,
            "request at most 128 directories"
        );
        let default: Vec<_> = self.roots.iter().map(|(p, _)| p.clone()).collect();
        let paths = if paths.is_empty() { &default } else { paths };
        let mut budget = scan::Budget::default();
        paths
            .iter()
            .map(|path| {
                let Some(scoped) = self.open_scoped(path)? else {
                    return Ok((scan::unreadable(path), None));
                };
                scoped.probe(&mut budget, scan::Selection::Full)
            })
            .collect()
    }

    fn authorized_root(&self, path: &Path) -> Result<&(PathBuf, Option<Identity>)> {
        allowed(path, &self.archive, self.home.as_deref())?;
        self.roots
            .iter()
            .filter(|(root, _)| path.starts_with(root))
            .max_by_key(|(root, _)| root.components().count())
            .context("directory outside startup allow-roots")
    }

    fn open_scoped(&self, path: &Path) -> Result<Option<ScopedDirectory>> {
        let (root, expected) = self.authorized_root(path)?;
        let anchor = open_root(root).ok();
        let current = anchor.as_ref().map(Identity::of).transpose()?;
        ensure!(
            current == *expected,
            "startup root changed; restart setup and discover again"
        );
        let Some(anchor) = anchor else {
            return Ok(None);
        };
        let root_location = physical_path(&anchor, root)?;
        let Ok(dir) = open_components(anchor, path.strip_prefix(root)?) else {
            return Ok(None);
        };
        let location = physical_path(&dir, path)?;
        allowed(&root_location, &self.archive, self.home.as_deref())?;
        allowed(&location, &self.archive, self.home.as_deref())?;
        ensure!(
            location.starts_with(&root_location),
            "source moved outside startup root"
        );
        Ok(Some(ScopedDirectory {
            dir,
            path: location,
            root: root_location,
            root_identity: expected.context("startup root unavailable; restart setup")?,
        }))
    }
}

struct ScopedDirectory {
    dir: File,
    path: PathBuf,
    root: PathBuf,
    root_identity: Identity,
}

impl ScopedDirectory {
    fn probe(
        &self,
        budget: &mut scan::Budget,
        selection: scan::Selection,
    ) -> Result<(Probe, Option<Candidate>)> {
        let identity = Identity::of(&self.dir)?;
        let probe = scan::inspect_selected(&self.dir, &self.path, budget, selection);
        let candidate = probe.provider.map(|provider| Candidate {
            root: self.root.clone(),
            root_identity: self.root_identity,
            path: self.path.clone(),
            identity,
            provider,
        });
        if let Some(candidate) = &candidate {
            candidate.check_identity()?;
        }
        Ok((probe, candidate))
    }
}

#[derive(Clone, Debug)]
pub struct InspectedSource(Candidate);

impl InspectedSource {
    pub(crate) fn register(
        &self,
        db: &mut Archive,
        archive: &Path,
        home: Option<&Path>,
    ) -> Result<i64> {
        let home = home.map(protected_path).transpose()?;
        self.0.verify(archive, home.as_deref())?;
        db.register_manual(&self.0)
    }
}

pub struct FolderInspection {
    pub report: Probe,
    pub candidate: Option<InspectedSource>,
}

pub fn inspect_folder(
    path: &Path,
    archive: &Path,
    home: Option<&Path>,
) -> Result<FolderInspection> {
    let scope = Discovery::new(&[path.into()], archive, home)?;
    let (report, candidate) = scope.inspect(&[])?.remove(0);
    Ok(FolderInspection {
        report,
        candidate: candidate.map(InspectedSource),
    })
}

pub fn probe(path: &Path, archive: &Path, home: Option<&Path>) -> Result<Probe> {
    Ok(inspect_folder(path, archive, home)?.report)
}
