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
