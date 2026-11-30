use anyhow::Result;
use my_memory::bootstrap::{
    Applied, Client, InstallSpec, RootStatus, SKILL_CONTENT, SKILL_NAME, apply, default_roots,
    preview, read_only_entry, read_only_json, root_status,
};
use serde_json::{Value, json};
use std::{
    fs,
    io::ErrorKind,
    os::unix::fs::{PermissionsExt, symlink},
    path::{Path, PathBuf},
};

struct Fixture {
    _temp: tempfile::TempDir,
    root: PathBuf,
    home: PathBuf,
    archive: PathBuf,
    records: PathBuf,
    mcp: PathBuf,
}

impl Fixture {
    fn new() -> Result<Self> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().canonicalize()?;
        let home = root.join("home");
        let archive = root.join("대화 \"보관\" \\ archive");
        let records = home.join("Claude \"기록\" \\ projects");
        let mcp = root.join("My Memory.app/Contents/MacOS/my-memory-mcp");
        for dir in [&archive, &records, mcp.parent().unwrap()] {
            fs::create_dir_all(dir)?;
        }
        fs::write(&mcp, "#!/bin/sh\n")?;
        fs::set_permissions(&mcp, fs::Permissions::from_mode(0o755))?;
        Ok(Self {
            _temp: temp,
            root,
            home,
            archive,
            records,
            mcp,
        })
    }

    fn spec(&self, client: Client) -> InstallSpec {
        let claude = self.home.join(".claude");
        let codex = self.home.join("custom codex");
        let (config, skills) = client.settings(&self.home, &claude, &codex);
        InstallSpec {
            client,
            config,
            skills,
            home: self.home.clone(),
            archive: self.archive.clone(),
            mcp_executable: self.mcp.clone(),
            roots: vec![self.records.clone()],
        }
    }
}

#[test]
fn claude_preserves_unrelated_settings_and_backs_up_exact_bytes() -> Result<()> {
    let fixture = Fixture::new()?;
    let spec = fixture.spec(Client::Claude);
    let before = br#"{"unrelated":{"credential":"keep","feature":[true,null,123]},"mcpServers":{"their-service":{"url":"https://example.test","headers":{"auth":"keep"}}}}"#;
    fs::write(&spec.config, before)?;
    fs::set_permissions(&spec.config, fs::Permissions::from_mode(0o640))?;
    let install = preview(spec)?;
    assert_eq!(install.entry_changes(), [true, true]);
    assert!(install.will_back_up() && install.will_install_skill());
    assert_eq!(install.roots(), std::slice::from_ref(&fixture.records));
    assert_eq!(fs::read(install.config())?, before);
    assert!(!install.skill().exists());
    assert!(!fixture.archive.join("client-setup").exists());
    let report = apply(&install)?;
    assert_eq!(report.config, Applied::Written);
    assert_eq!(report.skill, Applied::Written);
    let backup = report.backup.expect("config backup");
    assert_eq!(backup.parent(), install.config().parent());
    assert_eq!(fs::read(&backup)?, before);
    assert_eq!(fs::metadata(&backup)?.permissions().mode() & 0o777, 0o600);
    assert_eq!(
        fs::metadata(install.config())?.permissions().mode() & 0o777,
        0o640
    );
    let after: Value = serde_json::from_slice(&fs::read(install.config())?)?;
    let before: Value = serde_json::from_slice(before)?;
    assert_eq!(after["unrelated"], before["unrelated"]);
    assert_eq!(
        after["mcpServers"]["their-service"],
        before["mcpServers"]["their-service"]
    );
    assert_eq!(
        after["mcpServers"]["my-memory"],
        json!({
            "type": "stdio", "command": fixture.mcp, "args": ["--data-dir", fixture.archive]
        })
    );
    assert_eq!(
        after["mcpServers"]["my-memory-setup"]["args"],
        json!([
            "--data-dir",
            fixture.archive,
            "--setup",
            "--allow-root",
            fixture.records
        ])
    );
    assert_eq!(fs::read_to_string(install.skill())?, SKILL_CONTENT);

    let repeat = preview(fixture.spec(Client::Claude))?;
    assert_eq!(repeat.entry_changes(), [false, false]);
    assert!(!repeat.will_back_up() && !repeat.will_install_skill());
    let report = apply(&repeat)?;
    assert_eq!(report.config, Applied::AlreadyCurrent);
    assert_eq!(report.skill, Applied::AlreadyCurrent);
    assert!(report.backup.is_none());
    Ok(())
}

#[test]
fn codex_preserves_toml_comments_and_updates_only_owned_entries() -> Result<()> {
    let fixture = Fixture::new()?;
    let config = fixture.spec(Client::Codex).config;
    fs::create_dir_all(config.parent().unwrap())?;
    let before = "# profile comment\nmodel = 'example' # model comment\n\n[mcp_servers] # table comment\n\n[mcp_servers.already]\ncommand = 'another-client' # server comment\nargs = ['keep']\n\n[profiles.example]\nvalue = 'keep' # field comment\n";
    fs::write(&config, before)?;
    let install = preview(fixture.spec(Client::Codex))?;
    assert_eq!(
        install.skill(),
        fixture
            .home
            .join(".agents/skills")
            .join(SKILL_NAME)
            .join("SKILL.md")
    );
    apply(&install)?;
    let after = fs::read_to_string(&config)?;
    for line in before.lines().filter(|line| !line.is_empty()) {
        assert!(after.contains(line), "missing TOML line {line}");
    }
    let doc: toml_edit::DocumentMut = after.parse()?;
    let servers = &doc["mcp_servers"];
    assert_eq!(
        servers["my-memory"]["command"].as_str(),
        fixture.mcp.to_str()
    );
    assert_eq!(
        servers["my-memory-setup"]["args"]
            .as_array()
            .unwrap()
            .get(4)
            .unwrap()
            .as_str(),
        fixture.records.to_str()
    );
    assert_eq!(
        servers["already"]["command"].as_str(),
        Some("another-client")
    );

    let second = fixture.home.join("archived/test");
    fs::create_dir_all(&second)?;
    let mut updated = fixture.spec(Client::Codex);
    updated.roots.push(second.clone());
    let install = preview(updated)?;
    assert_eq!(install.entry_changes(), [false, true]);
    let report = apply(&install)?;
    assert_eq!(report.config, Applied::Written);
    assert_eq!(report.skill, Applied::AlreadyCurrent);
    assert_eq!(fs::read_to_string(report.backup.unwrap())?, after);
    let updated = fs::read_to_string(&config)?;
    assert!(updated.contains("# field comment") && updated.contains("# server comment"));
    let doc: toml_edit::DocumentMut = updated.parse()?;
    let args = doc["mcp_servers"]["my-memory-setup"]["args"]
        .as_array()
        .unwrap();
    assert_eq!(args.get(6).unwrap().as_str(), second.to_str());
    Ok(())
}

#[test]
fn matching_manual_entries_are_reused_and_conflicts_refuse_edits() -> Result<()> {
    let f = Fixture::new()?;
    let spec = f.spec(Client::Claude);
    let matching = read_only_entry(&f.mcp, &f.archive)?;
    fs::write(&spec.config, read_only_json(&matching))?;
    let plan = preview(spec)?;
    assert_eq!(plan.entry_changes(), [false, true]);
    apply(&plan)?;

    let mut moved = f.spec(Client::Claude);
    moved.mcp_executable = f.mcp.with_file_name("moved");
    fs::copy(&f.mcp, &moved.mcp_executable)?;
    assert!(preview(moved).is_err());

    let spec = f.spec(Client::Claude);
    let mut config: Value = serde_json::from_slice(&fs::read(&spec.config)?)?;
    config["mcpServers"]["my-memory-setup"]["env"] = json!({"CUSTOM": "keep"});
    fs::write(&spec.config, serde_json::to_vec(&config)?)?;
    assert!(preview(spec).is_err());

    let spec = f.spec(Client::Codex);
    fs::create_dir_all(spec.config.parent().unwrap())?;
    fs::write(
        &spec.config,
        "[mcp_servers.my-memory]\nurl = 'https://example.test'\n",
    )?;
    assert!(preview(spec).is_err());
    Ok(())
}

#[test]
fn preview_checks_stale_config_skill_ancestors_and_roots_before_writes() -> Result<()> {
    let f = Fixture::new()?;
    let spec = f.spec(Client::Claude);
    fs::write(&spec.config, b"{}")?;
    let plan = preview(spec)?;
    fs::write(plan.config(), b"{\"other\":true}")?;
    let error = apply(&plan).unwrap_err();
    assert_eq!(error.report.config, Applied::Pending);
    assert_eq!(error.report.skill, Applied::Pending);
    assert!(error.report.backup.is_none());
    assert!(!plan.skill().exists());

    let spec = f.spec(Client::Claude);
    fs::create_dir_all(&spec.skills)?;
    let plan = preview(spec)?;
    let parent = plan.skill().parent().unwrap().parent().unwrap();
    fs::rename(parent, parent.with_file_name("moved-skills"))?;
    fs::create_dir_all(parent)?;
    assert!(apply(&plan).is_err());

    let plan = preview(f.spec(Client::Claude))?;
    fs::rename(&f.records, f.home.join("moved-records"))?;
    fs::create_dir(&f.records)?;
    assert!(apply(&plan).is_err());
    assert_eq!(fs::read(plan.config())?, b"{\"other\":true}");
    Ok(())
}

#[test]
fn symlinks_hard_links_and_foreign_skill_directories_are_refused() -> Result<()> {
    let f = Fixture::new()?;
    let protected = f.home.join("protected");
    fs::create_dir(&protected)?;
    fs::write(protected.join("settings.json"), b"{}")?;
    let spec = f.spec(Client::Claude);
    symlink(protected.join("settings.json"), &spec.config)?;
    assert!(preview(spec).is_err());
    let spec = f.spec(Client::Claude);
    fs::remove_file(&spec.config)?;
    fs::hard_link(protected.join("settings.json"), &spec.config)?;
    assert!(preview(spec).is_err());
    let mut spec = f.spec(Client::Claude);
    fs::remove_file(&spec.config)?;
    let alias = f.home.join("alias");
    symlink(&protected, &alias)?;
    spec.config = alias.join("new.json");
    assert!(preview(spec).is_err());
    let mut spec = f.spec(Client::Claude);
    spec.skills = alias.join("skills");
    assert!(preview(spec).is_err());

    let spec = f.spec(Client::Claude);
    let skill = spec.skills.join(SKILL_NAME);
    fs::create_dir_all(&skill)?;
    assert!(preview(spec).is_err());
    fs::write(skill.join("SKILL.md"), "unrelated skill")?;
    assert!(preview(f.spec(Client::Claude)).is_err());
    fs::write(skill.join("SKILL.md"), SKILL_CONTENT)?;
    fs::write(skill.join("other.txt"), "unrelated file")?;
    assert!(preview(f.spec(Client::Claude)).is_err());
    assert_eq!(fs::read(protected.join("settings.json"))?, b"{}");
    Ok(())
}

#[test]
fn broken_config_errors_omit_unrelated_configuration_lines() -> Result<()> {
    let f = Fixture::new()?;
    for (client, bad) in [
        (Client::Claude, r#"{"bad":"hide-this", ]}"#),
        (Client::Codex, "value 'hide-this'"),
    ] {
        let spec = f.spec(client);
        fs::create_dir_all(spec.config.parent().unwrap())?;
        fs::write(&spec.config, bad)?;
        let error = preview(spec).err().expect("invalid configuration");
        assert!(error.to_string().contains("형식"));
        assert!(!format!("{error:#?}").contains("hide-this"));
    }
    Ok(())
}

#[test]
fn partial_install_reports_the_write_and_retries_only_the_skill() -> Result<()> {
    let f = Fixture::new()?;
    let mut spec = f.spec(Client::Claude);
    // The first missing ancestor masks the invalid component until mkdir.
    spec.skills = f.root.join("new-skill-parent").join("x".repeat(300));
    fs::write(&spec.config, b"{}")?;
    let install = preview(spec)?;
    let failure = apply(&install).unwrap_err();
    assert_eq!(failure.report.config, Applied::Written);
    assert_eq!(failure.report.skill, Applied::Pending);
    assert_eq!(fs::read(failure.report.backup.as_ref().unwrap())?, b"{}");
    assert!(matches!(
        fs::metadata(install.skill()).unwrap_err().kind(),
        ErrorKind::InvalidFilename | ErrorKind::Other | ErrorKind::NotFound
    ));
    assert!(!format!("{failure:?}").contains("설정 준비 완료"));

    let config = fs::read(install.config())?;
    let retry = preview(f.spec(Client::Claude))?;
    let report = apply(&retry)?;
    assert_eq!(report.config, Applied::AlreadyCurrent);
    assert_eq!(report.skill, Applied::Written);
    assert!(report.backup.is_none());
    assert_eq!(fs::read(retry.config())?, config);
    Ok(())
}

#[test]
fn folders_default_under_explicit_profile_homes_and_never_claim_records() -> Result<()> {
    let f = Fixture::new()?;
    let claude = f.home.join("custom claude");
    let codex = f.home.join("custom codex");
    let [projects, sessions, archived] = default_roots(&claude, &codex);
    assert_eq!(projects, claude.join("projects"));
    assert_eq!(sessions, codex.join("sessions"));
    assert_eq!(archived, codex.join("archived_sessions"));
    assert!(root_status(&sessions, &f.archive, Some(&f.home)) == RootStatus::Missing);
    fs::create_dir_all(&archived)?;
    assert!(root_status(&archived, &f.archive, Some(&f.home)) == RootStatus::Available);
    for path in [f.home.as_path(), f.archive.as_path(), Path::new("/")] {
        assert!(root_status(path, &f.archive, Some(&f.home)) == RootStatus::Unavailable);
    }
    let mut spec = f.spec(Client::Claude);
    spec.roots.clear();
    assert!(preview(spec).is_err());
    assert!(Client::Claude.executable(f.root.as_os_str()).is_none());
    let name = f.root.join("claude");
    symlink(&f.mcp, &name)?;
    assert_eq!(Client::Claude.executable(f.root.as_os_str()), Some(name));
    Ok(())
}

#[test]
fn read_only_manual_json_needs_a_real_executable_and_keeps_path_quoting() -> Result<()> {
    let f = Fixture::new()?;
    let entry = read_only_entry(&f.mcp, &f.archive)?;
    let json: Value = serde_json::from_str(&read_only_json(&entry))?;
    let server = &json["mcpServers"]["my-memory"];
    assert_eq!(server["command"], f.mcp.to_str().unwrap());
    assert_eq!(server["args"], json!(["--data-dir", f.archive]));
    fs::set_permissions(&f.mcp, fs::Permissions::from_mode(0o644))?;
    assert!(read_only_entry(&f.mcp, &f.archive).is_err());
    let alias = f.mcp.with_file_name("alias");
    symlink(&f.mcp, &alias)?;
    fs::set_permissions(&f.mcp, fs::Permissions::from_mode(0o755))?;
    assert!(read_only_entry(&alias, &f.archive).is_err());
    Ok(())
}
