use anyhow::Result;
use my_memory::{
    Provider,
    sources::{Discovery, ProbeStatus, probe},
};
use std::{fs, os::unix::fs::symlink};

const CLAUDE: &str = "{\"type\":\"user\",\"sessionId\":\"fixture\",\"message\":{\"content\":\"synthetic private text\"}}\n";
const CODEX: &str = "{\"type\":\"session_meta\",\"payload\":{\"id\":\"fixture\"}}\n";

#[test]
fn native_content_controls_detection_and_directory_names_do_not() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let base = temp.path().canonicalize()?;
    let root = base.join("codex");
    let archive = base.join("data");
    fs::create_dir(&root)?;
    let inspect = || probe(&root, &archive, None);
    fs::write(root.join("auth.json"), CLAUDE)?;
    fs::write(root.join("config.toml"), CODEX)?;
    assert_eq!(inspect()?.status, ProbeStatus::Empty);
    let path = root.join("sessions.jsonl");
    fs::write(&path, CLAUDE.trim_end())?;
    let p = inspect()?;
    assert_eq!(p.status, ProbeStatus::Empty);
    assert!(p.partial_content);
    fs::write(&path, format!("{CLAUDE}{{\"unfinished\""))?;
    let p = inspect()?;
    assert_eq!(p.provider, Some(Provider::Claude));
    assert!(p.partial_content);
    assert_eq!(p.sampled_files, 1);
    assert!(!serde_json::to_string(&p)?.contains("synthetic private text"));
    fs::write(&path, "{\"private\":true}\n")?;
    assert_eq!(inspect()?.status, ProbeStatus::Unknown);
    fs::write(&path, format!("{CLAUDE}{CODEX}"))?;
    assert_eq!(inspect()?.status, ProbeStatus::Ambiguous);
    fs::write(&path, CODEX)?;
    assert_eq!(inspect()?.provider, Some(Provider::Codex));
    fs::write(root.join("another.jsonl"), CLAUDE)?;
    assert_eq!(inspect()?.status, ProbeStatus::Ambiguous);
    Ok(())
}

#[test]
fn budget_is_shared_across_scopes_and_large_files_allow_identifying_prefixes() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let base = temp.path().canonicalize()?;
    let root = base.join("explicit");
    let archive = base.join("archive");
    let first = root.join("first");
    let second = root.join("second");
    fs::create_dir_all(&first)?;
    fs::create_dir(&second)?;
    for i in 0..256 {
        fs::write(first.join(format!("{i}.jsonl")), CODEX)?;
    }
    fs::write(
        second.join("large.jsonl"),
        format!("{CLAUDE}{}", "x".repeat(2 * 1024 * 1024)),
    )?;
    let service = Discovery::new(std::slice::from_ref(&root), &archive, None)?;
    let all = service.discover(&[])?;
    assert_eq!(all[0].status, ProbeStatus::LimitReached);
    assert!(all[0].provider.is_none());
    assert!(all[0].child_directories.contains(&second));
    let selected = service.discover(&[first.clone(), second.clone()])?;
    assert_eq!(selected[0].provider, Some(Provider::Codex));
    assert_eq!(selected[1].status, ProbeStatus::LimitReached);
    assert_eq!(selected[1].sampled_files, 0);
    let p = service.discover(&[second])?.remove(0);
    assert_eq!(p.provider, Some(Provider::Claude));
    assert!(p.partial_content);
    assert!(service.discover(std::slice::from_ref(&base)).is_err());
    assert!(service.discover(&[root.join("../archive")]).is_err());
    let too_deep = base.join("deep");
    fs::create_dir_all(too_deep.join("1/2/3/4/5/6/7/8/9"))?;
    assert_eq!(
        probe(&too_deep, &archive, None)?.status,
        ProbeStatus::LimitReached
    );
    Ok(())
}

#[test]
fn excludes_symlinks_archive_and_home_and_rechecks_startup_root() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let base = temp.path().canonicalize()?;
    let home = base.join("home");
    let archive = base.join("archive");
    let allowed = home.join("sessions");
    fs::create_dir_all(&allowed)?;
    fs::create_dir(&archive)?;
    fs::write(archive.join("secret.jsonl"), CLAUDE)?;
    symlink(&archive, allowed.join("linked-dir"))?;
    symlink(archive.join("secret.jsonl"), allowed.join("linked.jsonl"))?;
    let scope = Discovery::new(std::slice::from_ref(&allowed), &archive, Some(&home))?;
    assert_eq!(scope.discover(&[])?.remove(0).status, ProbeStatus::Empty);
    assert_eq!(
        scope
            .discover(&[allowed.join("linked-dir")])?
            .remove(0)
            .status,
        ProbeStatus::Unreadable
    );
    for bad in [
        &home,
        &base,
        &archive,
        &archive.join("child"),
        std::path::Path::new("/"),
    ] {
        assert!(probe(bad, &archive, Some(&home)).is_err());
    }
    fs::rename(&allowed, home.join("old"))?;
    fs::create_dir(&allowed)?;
    fs::write(allowed.join("fake.jsonl"), CLAUDE)?;
    assert!(scope.discover(&[]).is_err());
    Ok(())
}

#[test]
fn entry_and_candidate_limits_and_archive_spelling_aliases() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let base = temp.path().canonicalize()?;
    let root = base.join("many");
    let archive = base.join("Archive");
    fs::create_dir(&archive)?;
    fs::create_dir(&root)?;
    let scope = Discovery::new(std::slice::from_ref(&root), &archive, None)?;
    assert!(scope.discover(&vec![root.clone(); 129]).is_err());
    assert!(Discovery::new(&vec![root.clone(); 129], &archive, None).is_err());
    // Some supported macOS volumes are case insensitive.
    let alias = base.join("archive");
    if alias.exists() {
        assert!(probe(&alias, &archive, None).is_err());
    }
    for n in 0..10_001 {
        fs::File::create(root.join(n.to_string()))?;
    }
    let result = scope.discover(&[])?.remove(0);
    assert_eq!(result.status, ProbeStatus::LimitReached);
    assert_eq!(result.sampled_files, 0);
    Ok(())
}
