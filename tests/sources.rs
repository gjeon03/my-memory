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

#[test]
fn extended_search_finds_generic_profiles_and_only_reads_record_files() -> Result<()> {
    use my_memory::{
        bootstrap::search_roots,
        sources::{SearchIssueKind, SearchRootKind, UnsupportedFormat, search_sources},
    };

    let temp = tempfile::tempdir()?;
    let base = temp.path().canonicalize()?;
    let home = base.join("home");
    let archive_parent = home.join(".archive-owner");
    let archive = archive_parent.join("data");
    let native = home.join(".claude/projects");
    let application = home.join(".sample-workbench");
    let profile = application.join("profiles/a/sessions");
    let support_profile = home.join("Library/Application Support/Second Workbench/transcripts");
    let mixed_profile = application.join("profiles/mixed/sessions");
    let unrelated = application.join("random-logs");
    let outside = base.join("outside/sessions");
    let visible = home.join("Documents/sessions");

    for path in [
        &archive,
        &native,
        &profile.join("2026/11/30"),
        &support_profile,
        &mixed_profile,
        &unrelated,
        &outside,
        &visible,
        &application.join("node_modules/sessions"),
    ] {
        fs::create_dir_all(path)?;
    }
    for path in [
        profile.join("2026/11/30/rollout.jsonl"),
        support_profile.join("rollout-001.jsonl"),
        mixed_profile.join("rollout.jsonl"),
        outside.join("rollout.jsonl"),
        visible.join("rollout.jsonl"),
        archive_parent.join("rollout.jsonl"),
        archive.join("rollout.jsonl"),
        unrelated.join("diagnostics.jsonl"),
        application.join("node_modules/sessions/rollout.jsonl"),
        application.join("credentials.jsonl"),
    ] {
        fs::write(path, CODEX)?;
    }
    fs::write(mixed_profile.join("session-claude.jsonl"), CLAUDE)?;
    fs::write(native.join("project-record.jsonl"), CLAUDE)?;
    let database = application.join("history.sqlite");
    let json_export = application.join("conversations.json");
    fs::write(&database, "synthetic private database content")?;
    fs::write(&json_export, "synthetic private JSON export")?;
    fs::write(application.join("settings.json"), CODEX)?;
    symlink(&outside, application.join("linked"))?;
    symlink(outside.join("rollout.jsonl"), profile.join("linked.jsonl"))?;

    let run = |extended| -> Result<_> {
        let scope = search_roots(
            &[native.clone(), home.join(".codex/sessions")],
            &[],
            &[],
            &archive,
            Some(&home),
            extended,
        )?;
        search_sources(&scope, &archive, Some(&home))
    };
    let basic = run(false)?;
    assert_eq!(basic.candidates.len(), 1);
    assert_eq!(basic.candidates[0].probe.path, native);
    assert!(
        basic
            .issues
            .iter()
            .any(|issue| issue.kind == SearchIssueKind::Missing)
    );
    assert!(!basic.incomplete);

    let extended = run(true)?;
    assert_eq!(extended.work.validation_files, 5);
    let candidate = |path: &std::path::Path| {
        extended
            .candidates
            .iter()
            .find(|item| item.probe.path == path)
            .unwrap()
    };
    assert_eq!(candidate(&profile).probe.provider, Some(Provider::Codex));
    assert_eq!(candidate(&profile).origin, SearchRootKind::App);
    assert_eq!(
        candidate(&support_profile).probe.status,
        ProbeStatus::Verified
    );
    assert_eq!(
        candidate(&mixed_profile).probe.status,
        ProbeStatus::Ambiguous
    );
    assert_eq!(
        candidate(&database).unsupported_format,
        Some(UnsupportedFormat::Database)
    );
    assert_eq!(
        candidate(&json_export).unsupported_format,
        Some(UnsupportedFormat::Json)
    );
    assert!(
        extended
            .roots
            .iter()
            .all(|root| !root.path.starts_with(&archive_parent) && root.path != home)
    );
    let metadata = serde_json::to_string(&extended)?;
    for forbidden in [
        "synthetic private",
        "diagnostics.jsonl",
        "credentials.jsonl",
        "settings.json",
        "linked",
        "node_modules",
        "Documents/sessions",
    ] {
        assert!(
            !metadata.contains(forbidden),
            "unexpected metadata {forbidden}"
        );
    }

    let new_profile = application.join("profiles/new/sessions");
    fs::create_dir_all(&new_profile)?;
    fs::write(new_profile.join("rollout.jsonl"), CODEX)?;
    assert!(
        run(true)?
            .candidates
            .iter()
            .any(|item| item.probe.path == new_profile)
    );
    Ok(())
}

#[test]
fn broad_default_roots_leave_capacity_for_small_app_profiles() -> Result<()> {
    use my_memory::{
        bootstrap::search_roots,
        sources::{SearchIssueKind, search_sources},
    };

    let temp = tempfile::tempdir()?;
    let base = temp.path().canonicalize()?;
    let home = base.join("home");
    let archive = base.join("archive");
    let huge = home.join(".claude/projects");
    let large = home.join(".codex/sessions");
    let drilldown = large.join("2026/11/30");
    let app_profile = home.join(".sample-workbench/profiles/a/sessions");
    fs::create_dir_all(&huge)?;
    fs::create_dir_all(&drilldown)?;
    fs::create_dir_all(&app_profile)?;
    for n in (0..10_001).rev() {
        fs::create_dir(huge.join(format!("project-{n:05}")))?;
    }
    for n in (0..300).rev() {
        fs::write(drilldown.join(format!("rollout-{n:04}.jsonl")), CODEX)?;
    }
    fs::write(app_profile.join("rollout.jsonl"), CODEX)?;

    let scope = search_roots(
        &[huge.clone(), large.clone()],
        &[],
        &[],
        &archive,
        Some(&home),
        true,
    )?;
    let run = || search_sources(&scope, &archive, Some(&home));
    let report = run()?;
    assert!(report.incomplete);
    assert!(
        report
            .issues
            .iter()
            .any(|issue| issue.path == huge && issue.kind == SearchIssueKind::EntryLimit)
    );
    assert!(
        report
            .issues
            .iter()
            .any(|issue| issue.path == large && issue.kind == SearchIssueKind::ValidationLimit)
    );
    let large_candidate = report
        .candidates
        .iter()
        .find(|item| item.probe.path == large)
        .unwrap();
    assert_eq!(large_candidate.probe.status, ProbeStatus::LimitReached);
    assert_eq!(large_candidate.probe.sampled_files, 256);
    assert!(
        large_candidate
            .probe
            .child_directories
            .contains(&large.join("2026"))
    );
    assert!(
        report.candidates.iter().any(
            |item| item.probe.path == app_profile && item.probe.status == ProbeStatus::Verified
        )
    );
    assert_eq!(report.work.validation_files, 257);
    assert_eq!(
        serde_json::to_value(&report)?,
        serde_json::to_value(run()?)?
    );
    Ok(())
}

#[test]
fn search_budget_caps_one_candidates_bytes_and_retains_other_roots() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let base = temp.path().canonicalize()?;
    let archive = base.join("archive");
    let fat = base.join("a-large");
    let small = base.join("b-small");
    fs::create_dir(&fat)?;
    fs::create_dir(&small)?;
    for n in 0..10 {
        let mut bytes = CODEX.as_bytes().to_vec();
        bytes.resize(2 * 1024 * 1024, b' ');
        fs::write(fat.join(format!("rollout-{n:02}.jsonl")), bytes)?;
    }
    fs::write(small.join("rollout.jsonl"), CODEX)?;
    let scope = Discovery::new(&[fat.clone(), small.clone()], &archive, None)?;
    let report = scope.search(&[])?;
    assert!(report.incomplete);
    assert_eq!(report.candidates[0].probe.status, ProbeStatus::LimitReached);
    assert_eq!(report.candidates[0].probe.sampled_files, 8);
    assert_eq!(report.candidates[1].probe.status, ProbeStatus::Verified);
    assert_eq!(report.work.validation_bytes, 16 * 1024 * 1024 + CODEX.len());
    Ok(())
}

#[test]
fn extended_search_respects_excluded_default_subtrees_and_finds_json_under_tmp() -> Result<()> {
    use my_memory::{
        bootstrap::search_roots,
        sources::{UnsupportedFormat, search_sources},
    };

    let temp = tempfile::tempdir()?;
    let base = temp.path().canonicalize()?;
    let home = base.join("home");
    let archive = base.join("archive");
    let app = home.join(".example");
    let excluded = app.join("sessions");
    let profile = app.join("profiles/active/sessions");
    let json = app.join("tmp/sample-project/chats/session-01.json");
    for path in [&profile, &excluded.join("nested"), json.parent().unwrap()] {
        fs::create_dir_all(path)?;
    }
    fs::write(excluded.join("nested/rollout.jsonl"), CLAUDE)?;
    fs::write(app.join("rollout.jsonl"), CLAUDE)?;
    fs::write(profile.join("rollout.jsonl"), CODEX)?;
    fs::write(&json, "synthetic private JSON content")?;
    let scope = search_roots(
        std::slice::from_ref(&excluded),
        &[excluded.join("nested")],
        std::slice::from_ref(&excluded),
        &archive,
        Some(&home),
        true,
    )?;
    assert_eq!(scope.roots.len(), 1);
    assert_eq!(scope.roots[0].path, app);
    let output = search_sources(&scope, &archive, Some(&home))?;
    assert_eq!(output.work.validation_files, 1);
    assert_eq!(output.candidates.len(), 2);
    assert!(
        output
            .candidates
            .iter()
            .any(|candidate| candidate.probe.path == profile
                && candidate.probe.status == ProbeStatus::Verified)
    );
    assert!(
        output
            .candidates
            .iter()
            .any(|candidate| candidate.probe.path == json
                && candidate.unsupported_format == Some(UnsupportedFormat::Json))
    );
    assert!(!serde_json::to_string(&output)?.contains("synthetic private"));
    Ok(())
}

#[test]
fn partial_search_reports_child_count_truncation_even_with_short_paths() -> Result<()> {
    let temp = tempfile::tempdir_in(std::path::Path::new("/tmp").canonicalize()?)?;
    let base = temp.path().canonicalize()?;
    let root = base.join("sessions");
    let archive = base.join("archive");
    fs::create_dir(&root)?;
    for i in (0..25).rev() {
        fs::create_dir(root.join(format!("{i:02}")))?;
    }
    fs::write(root.join("session-codex.jsonl"), CODEX)?;
    fs::write(root.join("session-claude.jsonl"), CLAUDE)?;
    let discovery = Discovery::new(std::slice::from_ref(&root), &archive, None)?;
    let report = discovery.search(&[])?;
    let candidate = &report.candidates[0];
    assert_eq!(candidate.probe.status, ProbeStatus::Ambiguous);
    assert_eq!(candidate.probe.child_directories.len(), 24);
    assert!(candidate.probe.child_directories.contains(&root.join("23")));
    assert!(candidate.probe.drilldown_truncated);
    Ok(())
}
