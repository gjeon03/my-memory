use super::*;
use std::{cell::RefCell, fs, os::unix::fs::PermissionsExt};

#[derive(Copy, Clone, PartialEq, Eq)]
pub(super) enum Point {
    BeforeSwap,
    AfterSwap,
}

type Hook = Box<dyn FnOnce(&Path) -> Result<()>>;
thread_local! {
    static FAULT: RefCell<Option<(Point, PathBuf, Hook)>> = RefCell::default();
}

fn on(point: Point, target: &Path, test: impl FnOnce(&Path) -> Result<()> + 'static) {
    FAULT.with(|fault| fault.replace(Some((point, target.into(), Box::new(test)))));
}

pub(super) fn trigger(point: Point, target: &Path) -> Result<()> {
    let hook = FAULT.with(|fault| {
        if fault
            .borrow()
            .as_ref()
            .is_some_and(|(at, path, _)| *at == point && path == target)
        {
            fault.take()
        } else {
            None
        }
    });
    if let Some((_, _, hook)) = hook {
        hook(target)?;
    }
    Ok(())
}

struct Fixture {
    _temp: tempfile::TempDir,
    base: PathBuf,
}

impl Fixture {
    fn new() -> Result<Self> {
        let temp = tempfile::tempdir()?;
        let base = temp.path().canonicalize()?;
        for name in ["archive", "initial", "another"] {
            fs::create_dir(base.join(name))?;
        }
        let mcp = base.join(MCP_BINARY);
        fs::write(&mcp, "#!/bin/sh\n")?;
        fs::set_permissions(mcp, fs::Permissions::from_mode(0o755))?;
        Ok(Self { _temp: temp, base })
    }

    fn spec(&self, more_roots: bool) -> InstallSpec {
        let mut roots = vec![self.base.join("initial")];
        if more_roots {
            roots.push(self.base.join("another"));
        }
        InstallSpec {
            client: Client::Claude,
            home: self.base.clone(),
            config: self.base.join("claude.json"),
            skills: self.base.join("skills"),
            mcp_executable: self.base.join(MCP_BINARY),
            archive: self.base.join("archive"),
            roots,
        }
    }
}

fn interrupted(plan: &InstallPreview, at: Point, state: Applied) -> Result<()> {
    on(at, plan.config(), |_| {
        Err(anyhow::anyhow!("synthetic interruption"))
    });
    let failure = apply(plan).unwrap_err();
    assert_eq!(failure.report.config, state);
    assert_eq!(failure.report.skill, Applied::Pending);
    assert!(failure.report.concurrent_save.is_none());
    let recorded: OwnershipRecord = serde_json::from_slice(&fs::read(&plan.ownership.path)?)?;
    assert!(recorded.pending.is_some());
    Ok(())
}

fn atomic_save(path: &Path, bytes: impl AsRef<[u8]>) -> Result<()> {
    let fresh = path.with_file_name("external-save");
    fs::write(&fresh, bytes)?;
    fs::rename(fresh, path)?;
    Ok(())
}

#[test]
fn retry_commits_pending_ownership_before_unrelated_edit_and_scope_change() -> Result<()> {
    let f = Fixture::new()?;
    let spec = f.spec(false);
    fs::write(
        &spec.config,
        read_only_json(&read_only_entry(&spec.mcp_executable, &spec.archive)?),
    )?;
    let plan = preview(spec)?;
    assert_eq!(plan.entry_changes(), [false, true]);
    interrupted(&plan, Point::AfterSwap, Applied::Written)?;

    let retry = preview(f.spec(false))?;
    assert_eq!(apply(&retry)?.config, Applied::AlreadyCurrent);
    let ownership: OwnershipRecord = serde_json::from_slice(&fs::read(&retry.ownership.path)?)?;
    assert!(ownership.pending.is_none());
    assert!(ownership.committed[0].is_none());
    assert!(ownership.committed[1].is_some());

    let mut unrelated: serde_json::Value = serde_json::from_slice(&fs::read(retry.config())?)?;
    unrelated["unrelated"] = serde_json::json!(true);
    atomic_save(retry.config(), serde_json::to_vec(&unrelated)?)?;
    let expanded = preview(f.spec(true))?;
    assert_eq!(expanded.entry_changes(), [false, true]);
    apply(&expanded)?;
    let installed: serde_json::Value = serde_json::from_slice(&fs::read(retry.config())?)?;
    assert_eq!(installed["unrelated"], true);
    assert_eq!(
        installed["mcpServers"]["my-memory"],
        unrelated["mcpServers"]["my-memory"]
    );
    Ok(())
}

#[test]
fn codex_unrelated_atomic_save_before_retry_keeps_confirmed_ownership() -> Result<()> {
    let f = Fixture::new()?;
    let codex = |more| {
        let mut spec = f.spec(more);
        spec.client = Client::Codex;
        spec.config = f.base.join("config.toml");
        spec
    };
    let plan = preview(codex(false))?;
    interrupted(&plan, Point::AfterSwap, Applied::Written)?;
    let with_edit = format!(
        "unrelated = 'keep' # external comment\n{}",
        fs::read_to_string(plan.config())?
    );
    atomic_save(plan.config(), with_edit)?;
    let expanded = preview(codex(true))?;
    assert_eq!(expanded.entry_changes(), [false, true]);
    apply(&expanded)?;
    assert!(
        fs::read_to_string(plan.config())?.starts_with("unrelated = 'keep' # external comment\n")
    );
    let ownership: OwnershipRecord = serde_json::from_slice(&fs::read(&expanded.ownership.path)?)?;
    assert!(ownership.pending.is_none() && ownership.committed.iter().all(Option::is_some));
    Ok(())
}

#[test]
fn changing_pending_owned_entry_rejects_automatic_scope_change() -> Result<()> {
    let f = Fixture::new()?;
    let plan = preview(f.spec(false))?;
    interrupted(&plan, Point::AfterSwap, Applied::Written)?;
    let mut edited: serde_json::Value = serde_json::from_slice(&fs::read(plan.config())?)?;
    edited["mcpServers"]["my-memory-setup"]["env"] = serde_json::json!({"CUSTOM": "keep"});
    let edited = serde_json::to_vec(&edited)?;
    atomic_save(plan.config(), &edited)?;
    let error = preview(f.spec(true)).err().expect("foreign entry conflict");
    assert!(error.to_string().contains("my-memory-setup"));
    assert_eq!(fs::read(plan.config())?, edited);
    assert!(!plan.skill().exists());
    Ok(())
}

#[test]
fn unpublished_entries_another_writer_installed_do_not_become_owned() -> Result<()> {
    let f = Fixture::new()?;
    let spec = f.spec(false);
    fs::write(&spec.config, b"{}")?;
    let plan = preview(spec)?;
    interrupted(&plan, Point::BeforeSwap, Applied::Pending)?;
    atomic_save(plan.config(), plan.merge.bytes.as_ref().unwrap())?;
    let retry = preview(f.spec(false))?;
    assert_eq!(apply(&retry)?.config, Applied::AlreadyCurrent);
    let ownership: OwnershipRecord = serde_json::from_slice(&fs::read(&plan.ownership.path)?)?;
    assert!(ownership.pending.is_none());
    assert!(ownership.committed.iter().all(Option::is_none));
    assert!(preview(f.spec(true)).is_err());
    Ok(())
}

#[test]
fn a_config_saved_after_the_last_check_is_never_silently_discarded() -> Result<()> {
    const LATE: &[u8] = b"{\"unrelated\":true}";
    let f = Fixture::new()?;
    let spec = f.spec(false);
    fs::write(&spec.config, b"{}")?;
    let plan = preview(spec)?;
    on(Point::BeforeSwap, plan.config(), |path| {
        atomic_save(path, LATE)
    });

    let failure = apply(&plan).expect_err("A late concurrent write was overwritten");
    assert_eq!(failure.report.config, Applied::Written);
    assert_eq!(failure.report.skill, Applied::Pending);
    assert_eq!(fs::read(failure.report.backup.unwrap())?, b"{}");
    let saved = failure
        .report
        .concurrent_save
        .expect("path to concurrent save");
    assert_eq!(fs::read(&saved)?, LATE);
    assert_eq!(
        fs::metadata(saved.parent().unwrap())?.permissions().mode() & 0o777,
        0o700
    );
    assert!(
        preview(f.spec(false))
            .err()
            .unwrap()
            .to_string()
            .contains(&saved.display().to_string())
    );
    assert!(!plan.skill().exists());

    atomic_save(plan.config(), fs::read(&saved)?)?;
    let retry = preview(f.spec(false))?;
    assert_eq!(apply(&retry)?.config, Applied::Written);
    let installed: serde_json::Value = serde_json::from_slice(&fs::read(plan.config())?)?;
    assert_eq!(installed["unrelated"], true);
    assert_eq!(fs::read(&saved)?, LATE);
    Ok(())
}

fn collide(plan: &InstallPreview, bytes: Vec<u8>) -> Result<PathBuf> {
    on(Point::BeforeSwap, plan.config(), move |path| {
        atomic_save(path, bytes)
    });
    let failure = apply(plan).expect_err("a concurrent save should be reported");
    failure
        .report
        .concurrent_save
        .context("missing recovery file")
}

#[test]
fn in_place_copy_of_displaced_config_allows_a_fresh_install() -> Result<()> {
    let f = Fixture::new()?;
    let spec = f.spec(false);
    fs::write(&spec.config, b"{}")?;
    let plan = preview(spec)?;
    let saved = collide(&plan, br#"{"unrelated":true}"#.to_vec())?;
    let before = fs::metadata(plan.config())?;
    fs::copy(&saved, plan.config())?;
    use std::os::unix::fs::MetadataExt;
    let after = fs::metadata(plan.config())?;
    assert_eq!((before.dev(), before.ino()), (after.dev(), after.ino()));
    assert_eq!(fs::read(plan.config())?, fs::read(&saved)?);
    let retry = preview(f.spec(false))?;
    assert_eq!(apply(&retry)?.config, Applied::Written);
    assert_eq!(fs::read(&saved)?, br#"{"unrelated":true}"#);
    let updated = preview(f.spec(true))?;
    assert_eq!(updated.entry_changes(), [false, true]);
    Ok(())
}

#[test]
fn atomic_merge_with_displaced_config_keeps_only_proven_ownership() -> Result<()> {
    let f = Fixture::new()?;
    let spec = f.spec(false);
    let manual = read_only_json(&read_only_entry(&spec.mcp_executable, &spec.archive)?);
    fs::write(&spec.config, &manual)?;
    let plan = preview(spec)?;
    let mut external: serde_json::Value = serde_json::from_str(&manual)?;
    external["external"] = serde_json::json!(true);
    let external = serde_json::to_vec(&external)?;
    let saved = collide(&plan, external.clone())?;
    let mut combined: serde_json::Value = serde_json::from_slice(&fs::read(plan.config())?)?;
    combined["external"] = serde_json::json!(true);
    atomic_save(plan.config(), serde_json::to_vec(&combined)?)?;

    let retry = preview(f.spec(false))?;
    assert_eq!(apply(&retry)?.config, Applied::AlreadyCurrent);
    let record: OwnershipRecord = serde_json::from_slice(&fs::read(&retry.ownership.path)?)?;
    assert!(record.pending.is_none());
    assert!(record.committed[0].is_none());
    assert!(record.committed[1].is_some());

    let expanded = preview(f.spec(true))?;
    assert_eq!(apply(&expanded)?.config, Applied::Written);
    let final_config: serde_json::Value = serde_json::from_slice(&fs::read(plan.config())?)?;
    assert_eq!(final_config["external"], true);
    assert_eq!(
        final_config["mcpServers"]["my-memory"],
        combined["mcpServers"]["my-memory"]
    );
    assert_eq!(fs::read(saved)?, external);
    Ok(())
}

#[test]
fn merged_collision_does_not_adopt_the_slot_written_by_the_other_program() -> Result<()> {
    let f = Fixture::new()?;
    let spec = f.spec(false);
    fs::write(&spec.config, b"{}")?;
    let plan = preview(spec)?;
    let proposed: serde_json::Value =
        serde_json::from_slice(plan.merge.bytes.as_ref().context("expected installation")?)?;
    let mut foreign = serde_json::json!({"unrelated": "kept", "mcpServers": {}});
    foreign["mcpServers"]["my-memory-setup"] = proposed["mcpServers"]["my-memory-setup"].clone();
    foreign["mcpServers"]["my-memory-setup"]["env"] = serde_json::json!({"CUSTOM": "keep"});
    let foreign_bytes = serde_json::to_vec(&foreign)?;
    let saved = collide(&plan, foreign_bytes.clone())?;

    let mut merged = proposed;
    merged["unrelated"] = foreign["unrelated"].clone();
    let mut foreign_entry_kept = merged.clone();
    foreign_entry_kept["mcpServers"]["my-memory-setup"] =
        foreign["mcpServers"]["my-memory-setup"].clone();
    let live = serde_json::to_vec(&foreign_entry_kept)?;
    atomic_save(plan.config(), &live)?;
    assert!(preview(f.spec(false)).is_err());
    assert_eq!(fs::read(plan.config())?, live);

    atomic_save(plan.config(), serde_json::to_vec(&merged)?)?;
    let retry = preview(f.spec(false))?;
    assert_eq!(apply(&retry)?.config, Applied::AlreadyCurrent);
    let record: OwnershipRecord = serde_json::from_slice(&fs::read(&retry.ownership.path)?)?;
    assert!(record.committed[0].is_some() && record.committed[1].is_none());
    assert!(preview(f.spec(true)).is_err());
    assert_eq!(fs::read(saved)?, foreign_bytes);
    Ok(())
}

#[test]
fn client_detection_uses_the_user_bin_with_a_minimal_path() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let base = temp.path().canonicalize()?;
    let local = base.join(".local/bin");
    std::fs::create_dir_all(&local)?;
    let executable = local.join("codex");
    std::fs::write(&executable, "#!/bin/sh\nexit 45\n")?;
    std::fs::set_permissions(
        &executable,
        std::os::unix::fs::PermissionsExt::from_mode(0o755),
    )?;

    assert_eq!(
        Client::Codex.executable_with_home(base.as_os_str(), Some(&base)),
        Some(executable)
    );
    Ok(())
}

#[test]
fn extended_root_selection_is_bounded_sorted_and_excludes_archive_overlap() -> Result<()> {
    use crate::sources::{MAX_SEARCH_ROOTS, SearchIssueKind, search_sources};
    let temp = tempfile::tempdir()?;
    let home = temp.path().canonicalize()?;
    let archive = home.join(".app-000/archive");
    std::fs::create_dir_all(&archive)?;
    let explicit = home.join("selected/sessions");
    std::fs::create_dir_all(&explicit)?;
    for i in (1..=140).rev() {
        std::fs::create_dir(home.join(format!(".app-{i:03}")))?;
    }

    let scope = search_roots(
        &[],
        std::slice::from_ref(&explicit),
        &[],
        &archive,
        Some(&home),
        true,
    )?;
    assert_eq!(scope.roots.len(), MAX_SEARCH_ROOTS);
    assert_eq!(scope.roots[0].path, explicit);
    assert!(
        scope
            .roots
            .windows(2)
            .skip(1)
            .all(|pair| pair[0].path < pair[1].path)
    );
    assert!(
        scope
            .roots
            .iter()
            .all(|root| root.path != home && !archive.starts_with(&root.path))
    );
    let response = search_sources(&scope, &archive, Some(&home))?;
    assert!(response.incomplete);
    assert!(
        response
            .issues
            .iter()
            .any(|issue| issue.kind == SearchIssueKind::RootLimit)
    );
    Ok(())
}

#[test]
fn preview_rejects_a_root_that_would_reintroduce_an_excluded_subtree() -> Result<()> {
    let fixture = Fixture::new()?;
    let excluded = fixture.base.join("initial/excluded");
    fs::create_dir(&excluded)?;
    let fail = preview_with_exclusions(fixture.spec(false), std::slice::from_ref(&excluded));
    assert!(fail.is_err_and(|error| error.to_string().contains("제외한 폴더")));
    let sibling = fixture.base.join("another");
    let mut spec = fixture.spec(false);
    spec.roots = vec![sibling.clone()];
    let plan = preview_with_exclusions(spec, &[excluded])?;
    assert_eq!(plan.roots(), [sibling]);
    assert!(!plan.config().exists());
    Ok(())
}
