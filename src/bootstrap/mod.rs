mod config;
mod files;

use anyhow::{Context, Result, ensure};
use rustix::fs::{self, Access, AtFlags, CWD};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    ffi::{OsStr, OsString},
    fmt,
    fs::File,
    path::{Path, PathBuf},
};

use crate::sources::{Discovery, Identity, check_path, physical_path};
use config::{Merge, Ownership};
use files::{Contents, Directory, PRIVATE, Target};

pub use config::{SERVER_NAMES, ServerEntry, read_only_json};

pub const MCP_BINARY: &str = "my-memory-mcp";
pub const SKILL_NAME: &str = "my-memory-setup";
pub const SKILL_CONTENT: &str = include_str!("../../resources/skills/my-memory-setup/SKILL.md");
pub const AI_REQUEST: &str = "My Memory 설정 도구를 사용해 내 대화 기록을 찾아 연결을 준비해 줘. 허용된 폴더 안에서 확인된 기록만 제안하고, My Memory 앱에서 내가 확인해야 한다고 알려 줘.";

#[derive(Clone, Copy, Eq, PartialEq)]
pub enum Client {
    Claude,
    Codex,
}

impl Client {
    pub fn label(self) -> &'static str {
        match self {
            Self::Claude => "Claude Code",
            Self::Codex => "Codex",
        }
    }

    pub fn settings(
        self,
        home: &Path,
        claude_home: &Path,
        codex_home: &Path,
    ) -> (PathBuf, PathBuf) {
        match self {
            Self::Claude => (home.join(".claude.json"), claude_home.join("skills")),
            Self::Codex => (codex_home.join("config.toml"), home.join(".agents/skills")),
        }
    }

    pub fn executable(self, search_path: &OsStr) -> Option<PathBuf> {
        let command = match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
        };
        std::env::split_paths(search_path)
            .filter(|dir| dir.is_absolute())
            .map(|dir| dir.join(command))
            .find(|path| {
                path.is_file() && fs::accessat(CWD, path, Access::EXEC_OK, AtFlags::EACCESS).is_ok()
            })
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub enum RootStatus {
    Available,
    Missing,
    Unavailable,
}

pub fn default_roots(claude_home: &Path, codex_home: &Path) -> [PathBuf; 3] {
    [
        claude_home.join("projects"),
        codex_home.join("sessions"),
        codex_home.join("archived_sessions"),
    ]
}

pub fn root_status(path: &Path, archive: &Path, home: Option<&Path>) -> RootStatus {
    if Discovery::new(&[path.into()], archive, home).is_err() {
        return RootStatus::Unavailable;
    }
    match Directory::inspect(path) {
        Ok(dir) if dir.exists() => RootStatus::Available,
        Ok(_) => RootStatus::Missing,
        Err(_) => RootStatus::Unavailable,
    }
}

pub fn sibling_mcp(executable: &Path) -> Option<PathBuf> {
    Some(executable.parent()?.join(MCP_BINARY))
}

fn file_path(path: &Path) -> Result<OsString> {
    check_path(path).context("절대 경로를 입력하세요.")?;
    Ok(path
        .file_name()
        .context("파일 경로를 입력하세요.")?
        .to_owned())
}

fn executable_id(path: &Path) -> Result<Identity> {
    let name = file_path(path)?;
    let parent = crate::ingest::open_root(path.parent().expect("absolute file"))?;
    let fd = fs::openat(
        &parent,
        &name,
        fs::OFlags::RDONLY | fs::OFlags::NOFOLLOW | fs::OFlags::NONBLOCK | fs::OFlags::CLOEXEC,
        fs::Mode::empty(),
    )?;
    let file = File::from(fd);
    ensure!(file.metadata()?.is_file(), "MCP 실행 파일이 필요합니다.");
    fs::accessat(&parent, name, Access::EXEC_OK, AtFlags::EACCESS)?;
    Identity::of(&file)
}

pub fn read_only_entry(command: &Path, archive: &Path) -> Result<ServerEntry> {
    executable_id(command).context("앱과 같은 폴더의 MCP 실행 파일을 확인하세요.")?;
    check_path(archive).context("보관소의 절대 경로가 필요합니다.")?;
    Ok(ServerEntry {
        command: command
            .to_str()
            .context("MCP 경로를 UTF-8로 입력하세요.")?
            .to_owned(),
        args: vec![
            "--data-dir".into(),
            archive
                .to_str()
                .context("보관소 경로를 UTF-8로 입력하세요.")?
                .to_owned(),
        ],
    })
}

pub struct InstallSpec {
    pub client: Client,
    pub home: PathBuf,
    pub config: PathBuf,
    pub skills: PathBuf,
    pub mcp_executable: PathBuf,
    pub archive: PathBuf,
    pub roots: Vec<PathBuf>,
}

pub struct InstallPreview {
    spec: InstallSpec,
    entries: [ServerEntry; 2],
    merge: Merge,
    config: Target,
    skill: Target,
    skill_parent: Directory,
    ownership: Target,
    committed: Ownership,
    executable: Identity,
    archive: Identity,
    roots: Vec<Directory>,
}

impl InstallPreview {
    pub fn config(&self) -> &Path {
        &self.config.path
    }
    pub fn skill(&self) -> &Path {
        &self.skill.path
    }
    pub fn roots(&self) -> &[PathBuf] {
        &self.spec.roots
    }
    pub fn entries(&self) -> &[ServerEntry; 2] {
        &self.entries
    }
    pub fn entry_changes(&self) -> [bool; 2] {
        self.merge.changes
    }
    pub fn will_back_up(&self) -> bool {
        self.config.before.is_some() && self.merge.bytes.is_some()
    }
    pub fn will_install_skill(&self) -> bool {
        self.skill.before.is_none()
    }
}

#[derive(Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct OwnershipRecord {
    committed: Ownership,
    pending: Option<PendingOwnership>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct PendingOwnership {
    digest: String,
    entries: Ownership,
}

fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn inspect_skill(skills: &Path) -> Result<Target> {
    check_path(skills).context("스킬 상위 폴더의 절대 경로를 입력하세요.")?;
    let target = Target::inspect(skills.join(SKILL_NAME).join("SKILL.md"))
        .context("스킬 설치 경로를 읽을 수 없습니다.")?;
    if target.parent.exists() {
        let dir = target
            .parent
            .open(false)?
            .context("스킬 폴더가 사라졌습니다.")?;
        let files_are_owned = fs::Dir::read_from(&dir)?.take(4).all(|entry| {
            entry.is_ok_and(|entry| {
                matches!(entry.file_name().to_bytes(), b"." | b".." | b"SKILL.md")
            })
        });
        ensure!(
            files_are_owned
                && target
                    .before
                    .as_ref()
                    .is_some_and(|file| file.bytes == SKILL_CONTENT.as_bytes()),
            "같은 이름의 기존 스킬 폴더가 My Memory 설치 내용과 달라 변경할 수 없습니다."
        );
    }
    Ok(target)
}

pub fn preview(mut spec: InstallSpec) -> Result<InstallPreview> {
    for path in [&spec.home, &spec.config, &spec.skills, &spec.archive] {
        check_path(path).context("설치 대상은 절대 경로로 입력하세요.")?;
    }
    spec.config = spec.config.components().collect();
    spec.skills = spec.skills.components().collect();
    let archive_dir =
        crate::ingest::open_root(&spec.archive).context("보관소 폴더를 확인하세요.")?;
    spec.archive = physical_path(&archive_dir, &spec.archive)?;
    ensure!(
        !spec.config.starts_with(&spec.archive)
            && !spec.skills.starts_with(&spec.archive)
            && !spec.config.starts_with(spec.skills.join(SKILL_NAME))
            && !spec.skills.starts_with(&spec.config),
        "설정과 스킬은 보관소 바깥의 서로 겹치지 않는 경로에 설치하세요."
    );
    file_path(&spec.config)?;
    let executable = executable_id(&spec.mcp_executable)
        .context("앱과 같은 폴더의 MCP 실행 파일을 확인하세요.")?;
    let archive = Identity::of(&archive_dir)?;
    let read_only = read_only_entry(&spec.mcp_executable, &spec.archive)?;
    Discovery::new(&spec.roots, &spec.archive, Some(&spec.home))
        .context("보관소와 홈 전체를 제외한 탐색 폴더를 1곳 이상 지정하세요.")?;
    let mut derived_roots = Vec::new();
    let mut roots = Vec::new();
    for path in &spec.roots {
        let dir = Directory::inspect(path).context("링크가 없는 탐색 폴더 경로를 확인하세요.")?;
        let opened = dir.open(false)?.context("탐색 폴더가 없습니다.")?;
        let physical = physical_path(&opened, path)?;
        if !derived_roots.contains(&physical) {
            roots.push(Directory::inspect(&physical)?);
            derived_roots.push(physical);
        }
    }
    spec.roots = derived_roots;
    Discovery::new(&spec.roots, &spec.archive, Some(&spec.home))
        .context("탐색 폴더의 범위를 확인하세요.")?;
    let mut setup = read_only.clone();
    setup.args.push("--setup".into());
    for root in &spec.roots {
        setup.args.push("--allow-root".into());
        setup.args.push(
            root.to_str()
                .context("탐색 폴더는 UTF-8 경로가 필요합니다.")?
                .to_owned(),
        );
    }
    let entries = [read_only, setup];
    let config =
        Target::inspect(spec.config.clone()).context("클라이언트 설정 경로를 읽을 수 없습니다.")?;
    let skill = inspect_skill(&spec.skills)?;
    let skill_parent = Directory::inspect(&spec.skills)?;
    ensure!(
        !config.parent.contains(archive) && !skill.parent.contains(archive),
        "설정과 스킬은 보관소 바깥에 설치하세요."
    );
    let ownership = Target::inspect(spec.archive.join("client-setup").join(format!(
        "{}.json",
        digest(spec.config.as_os_str().as_encoded_bytes())
    )))
    .context("보관소의 설치 정보를 읽을 수 없습니다.")?;
    let recorded: OwnershipRecord = ownership
        .before
        .as_ref()
        .map(|file| serde_json::from_slice(&file.bytes))
        .transpose()
        .map_err(|_| anyhow::anyhow!("보관소의 설치 기록이 손상되었습니다."))?
        .unwrap_or_default();
    let current = config.before.as_ref().map(|file| file.bytes.as_slice());
    let committed = match (recorded.pending, current) {
        (Some(pending), Some(current)) if digest(current) == pending.digest => pending.entries,
        _ => recorded.committed,
    };
    let merge = config::merge(spec.client, current, &committed, &entries)?;
    Ok(InstallPreview {
        spec,
        entries,
        merge,
        config,
        skill,
        skill_parent,
        ownership,
        committed,
        executable,
        archive,
        roots,
    })
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Applied {
    Pending,
    AlreadyCurrent,
    Written,
}

#[derive(Debug)]
pub struct InstallReport {
    pub config: Applied,
    pub skill: Applied,
    pub backup: Option<PathBuf>,
}

#[derive(Debug)]
pub struct InstallFailure {
    pub report: InstallReport,
    pub message: String,
}

impl fmt::Display for InstallFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for InstallFailure {}

pub fn apply(preview: &InstallPreview) -> std::result::Result<InstallReport, InstallFailure> {
    let mut report = InstallReport {
        config: Applied::Pending,
        skill: Applied::Pending,
        backup: None,
    };
    match apply_inner(preview, &mut report) {
        Ok(()) => Ok(report),
        Err(error) => Err(InstallFailure {
            report,
            message: error.to_string(),
        }),
    }
}

fn apply_inner(plan: &InstallPreview, report: &mut InstallReport) -> Result<()> {
    let archive =
        crate::ingest::open_root(&plan.spec.archive).context("보관소 폴더를 확인하세요.")?;
    archive.lock().context("다른 설치가 진행 중입니다.")?;
    ensure!(
        Identity::of(&archive)? == plan.archive
            && executable_id(&plan.spec.mcp_executable).context("MCP 실행 파일을 확인하세요.")?
                == plan.executable,
        "미리보기 이후 보관소 또는 MCP 실행 파일이 변경되었습니다."
    );
    for root in &plan.roots {
        root.verify()
            .context("미리보기 이후 탐색 폴더가 변경되었습니다.")?;
    }
    plan.config
        .verify()
        .context("미리보기 이후 클라이언트 설정이 변경되었거나 읽을 수 없습니다.")?;
    plan.skill
        .verify()
        .context("미리보기 이후 스킬 설치 경로가 변경되었거나 읽을 수 없습니다.")?;
    plan.ownership
        .verify()
        .context("미리보기 이후 설치 기록이 변경되었습니다.")?;

    if let Some(bytes) = &plan.merge.bytes {
        let config_dir = plan
            .config
            .parent
            .open(true)
            .context("클라이언트 설정 폴더를 만들 수 없습니다.")?
            .context("클라이언트 설정 폴더가 없습니다.")?;
        plan.config.verify_at(&config_dir)?;
        if let Some(before) = &plan.config.before {
            let name = files::random_name("my-memory-backup-")?;
            files::create(&config_dir, OsStr::new(&name), &before.bytes, PRIVATE)
                .context("클라이언트 설정을 백업할 수 없습니다.")?;
            report.backup = Some(plan.config.path.with_file_name(name));
            config_dir
                .sync_all()
                .context("설정 백업을 디스크에 저장할 수 없습니다.")?;
        }
        let record = OwnershipRecord {
            committed: plan.committed.clone(),
            pending: Some(PendingOwnership {
                digest: digest(bytes),
                entries: plan.merge.owned.clone(),
            }),
        };
        write_ownership(&plan.ownership, &record)?;
        let mode = plan.config.before.as_ref().map_or(PRIVATE, Contents::mode);
        files::write_atomic(&config_dir, &plan.config, bytes, mode).context(
            "클라이언트 설정이 변경되었거나 안전하게 저장할 수 없습니다. 새 미리보기를 확인하세요.",
        )?;
        report.config = Applied::Written;
        config_dir
            .sync_all()
            .context("클라이언트 설정 기록을 디스크에 확정할 수 없습니다.")?;
        let current = Target::inspect(plan.ownership.path.clone())
            .context("설치 기록을 확인할 수 없습니다.")?;
        ensure!(
            current.before.as_ref().is_some_and(
                |file| serde_json::to_vec(&record).is_ok_and(|bytes| bytes == file.bytes)
            ),
            "설치 기록이 변경되었습니다. 새 미리보기를 확인하세요."
        );
        write_ownership(
            &current,
            &OwnershipRecord {
                committed: plan.merge.owned.clone(),
                pending: None,
            },
        )?;
    } else {
        report.config = Applied::AlreadyCurrent;
    }

    if plan.skill.before.is_some() {
        inspect_skill(&plan.spec.skills)?;
        report.skill = Applied::AlreadyCurrent;
    } else {
        install_skill(plan, report)?;
    }
    Ok(())
}

fn write_ownership(target: &Target, record: &OwnershipRecord) -> Result<()> {
    let dir = target
        .parent
        .open(true)
        .context("보관소에 설치 기록 폴더를 만들 수 없습니다.")?
        .context("보관소의 설치 기록 폴더가 없습니다.")?;
    files::write_atomic(&dir, target, &serde_json::to_vec(record)?, PRIVATE)
        .context("보관소에 설치 기록을 저장할 수 없습니다.")?;
    dir.sync_all()
        .context("보관소의 설치 기록을 디스크에 확정할 수 없습니다.")?;
    Ok(())
}

fn install_skill(plan: &InstallPreview, report: &mut InstallReport) -> Result<()> {
    let parent = plan
        .skill_parent
        .open(true)?
        .context("스킬 상위 폴더가 없습니다.")?;
    let tmp = files::random_name(".my-memory-skill-")?;
    let tmp = OsStr::new(&tmp);
    let dir = files::make_directory(&parent, tmp)
        .context("스킬을 준비할 임시 폴더를 만들 수 없습니다.")?;
    let result: Result<()> = (|| {
        files::create(
            &dir,
            OsStr::new("SKILL.md"),
            SKILL_CONTENT.as_bytes(),
            PRIVATE,
        )?;
        dir.sync_all()?;
        plan.skill_parent.verify_open(&parent)?;
        files::rename_new(&parent, tmp, OsStr::new(SKILL_NAME))?;
        report.skill = Applied::Written;
        parent.sync_all()?;
        Ok(())
    })();
    if report.skill != Applied::Written {
        let _ = fs::unlinkat(&dir, "SKILL.md", AtFlags::empty());
        let _ = fs::unlinkat(&parent, tmp, AtFlags::REMOVEDIR);
    }
    result.context("설정 스킬을 안전하게 설치할 수 없습니다. 새 미리보기를 확인하세요.")
}
