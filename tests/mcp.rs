use std::ffi::OsStr;
use std::fs::{self, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::mpsc::{Receiver, channel, sync_channel};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use my_memory::pinloom::PinloomImport;
use my_memory::runtime::{Event, Runtime, Snapshot};
use my_memory::{Archive, Provider, lock_writer};
use rusqlite::{Connection, OpenFlags, params};
use serde_json::{Value, json};

const WAIT: Duration = Duration::from_secs(10);
const WIRE_LIMIT: usize = 128 * 1024;
const STDERR_LIMIT: u64 = 4096;
const PROTOCOL: &str = "2025-11-25";
const DATE: &str = "2026-11-30T00:00:00Z";

struct Client {
    child: Child,
    input: Option<ChildStdin>,
    output: Receiver<io::Result<Vec<u8>>>,
    stderr: Receiver<io::Result<Vec<u8>>>,
    last_id: u32,
}

impl Client {
    fn spawn(data_dir: &OsStr) -> Result<Self> {
        let mut child = Command::new(env!("CARGO_BIN_EXE_my-memory-mcp"))
            .arg("--data-dir")
            .arg(data_dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let input = child.stdin.take();
        let mut stdout = BufReader::new(child.stdout.take().unwrap());
        let stderr = child.stderr.take().unwrap();
        let (stdout_tx, output) = sync_channel(4);
        thread::spawn(move || {
            loop {
                let mut line = Vec::new();
                let read = stdout
                    .by_ref()
                    .take(WIRE_LIMIT as u64 + 1)
                    .read_until(b'\n', &mut line);
                let result = match read {
                    Ok(0) => break,
                    Ok(_) if line.len() <= WIRE_LIMIT && line.ends_with(b"\n") => Ok(line),
                    Ok(_) => Err(io::Error::other("stdout is oversized or not line framed")),
                    Err(error) => Err(error),
                };
                let failed = result.is_err();
                if stdout_tx.send(result).is_err() || failed {
                    break;
                }
            }
        });
        let (stderr_tx, stderr_rx) = channel();
        thread::spawn(move || {
            let mut bytes = Vec::new();
            let result = stderr.take(STDERR_LIMIT + 1).read_to_end(&mut bytes);
            let _ = stderr_tx.send(result.map(|_| bytes));
        });
        Ok(Self {
            child,
            input,
            output,
            stderr: stderr_rx,
            last_id: 0,
        })
    }

    fn connect(data_dir: &Path) -> Result<(Self, Value)> {
        let mut client = Self::spawn(data_dir.as_os_str())?;
        let reply = client.request(
            "initialize",
            json!({
                "protocolVersion": PROTOCOL, "capabilities": {},
                "clientInfo": {"name":"synthetic-mcp-test", "version":"1"}
            }),
        )?;
        let info = reply.get("result").context("initialize failed")?.clone();
        assert_eq!(info["protocolVersion"], PROTOCOL);
        client.send(json!({"jsonrpc":"2.0", "method":"notifications/initialized"}))?;
        Ok((client, info))
    }

    fn send(&mut self, request: Value) -> Result<()> {
        let input = self.input.as_mut().context("child stdin is closed")?;
        serde_json::to_writer(&mut *input, &request)?;
        writeln!(input)?;
        input.flush()?;
        Ok(())
    }

    fn begin(&mut self, method: &str, params: Value) -> Result<u32> {
        self.last_id += 1;
        self.send(json!({"jsonrpc":"2.0", "id":self.last_id, "method":method, "params":params}))?;
        Ok(self.last_id)
    }

    fn reply(&self, id: u32) -> Result<Value> {
        let line = self.output.recv_timeout(WAIT)??;
        let response: Value = serde_json::from_slice(&line).context("stdout is not JSON-RPC")?;
        assert_eq!(response["jsonrpc"], "2.0");
        assert_eq!(response["id"], id);
        Ok(response)
    }

    fn request(&mut self, method: &str, params: Value) -> Result<Value> {
        let id = self.begin(method, params)?;
        self.reply(id)
    }

    fn call(&mut self, name: &str, arguments: Value) -> Result<Value> {
        self.request("tools/call", json!({"name":name, "arguments":arguments}))
    }

    fn success(&mut self, name: &str, arguments: Value) -> Result<Value> {
        result(self.call(name, arguments)?)
    }

    fn finish(mut self) -> Result<(ExitStatus, Vec<u8>)> {
        drop(self.input.take());
        let deadline = Instant::now() + WAIT;
        while Instant::now() < deadline {
            if let Some(status) = self.child.try_wait()? {
                assert!(matches!(
                    self.output.recv_timeout(WAIT),
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected)
                ));
                let stderr = self.stderr.recv_timeout(WAIT)??;
                assert!(stderr.len() < STDERR_LIMIT as usize);
                return Ok((status, stderr));
            }
            thread::sleep(Duration::from_millis(5));
        }
        bail!("MCP process did not exit after stdin EOF")
    }

    fn finish_clean(self) -> Result<()> {
        let (status, stderr) = self.finish()?;
        assert!(status.success(), "MCP process exited with {status}");
        assert!(
            stderr.is_empty(),
            "MCP emitted stderr on a normal connection"
        );
        Ok(())
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        if !matches!(self.child.try_wait(), Ok(Some(_))) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

fn result(reply: Value) -> Result<Value> {
    let result = reply
        .get("result")
        .context("tools/call returned a JSON-RPC error")?;
    assert_eq!(result["isError"], false, "tool failure: {result}");
    let structured = result
        .get("structuredContent")
        .context("missing structured content")?;
    let text = result["content"][0]["text"]
        .as_str()
        .context("missing text content")?;
    assert_eq!(serde_json::from_str::<Value>(text)?, *structured);
    Ok(structured.clone())
}

fn error(reply: Value) -> Result<String> {
    if let Some(error) = reply.get("error") {
        assert_eq!(error["code"], -32602);
        return Ok(error["message"]
            .as_str()
            .context("missing error message")?
            .to_owned());
    }
    assert_eq!(reply["result"]["isError"], true);
    Ok(reply["result"]["content"][0]["text"]
        .as_str()
        .context("missing error text")?
        .to_owned())
}

fn db(data: &Path) -> Result<Connection> {
    Ok(Connection::open_with_flags(
        data.join("archive.sqlite3"),
        OpenFlags::SQLITE_OPEN_READ_WRITE,
    )?)
}

fn insert_session(
    db: &Connection,
    id: &str,
    provider: &str,
    project: &str,
    bodies: &[String],
) -> Result<()> {
    db.execute(
        "INSERT INTO session(id,provider,native_id,title,project,started_at,message_count) VALUES(?1,?2,?1,?1,?3,?4,?5)",
        params![id, provider, project, DATE, bodies.len() as i64],
    )?;
    for (seq, body) in bodies.iter().enumerate() {
        db.execute(
            "INSERT INTO message(id,session_id,sequence,role,body,line,digest) VALUES(?1,?2,?3,'user',?4,1,x'00')",
            params![format!("{id}:{seq}"), id, seq as i64, body],
        )?;
    }
    Ok(())
}

#[test]
fn protocol_lists_four_read_only_tools_and_pages_all_scoped_unicode_hits() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let data = temp.path().join("archive");
    drop(Archive::open(&data)?);
    let database = db(&data)?;
    insert_session(
        &database,
        "other-provider",
        "codex",
        "chosen",
        &["needle 한글".into()],
    )?;
    insert_session(
        &database,
        "other-project",
        "claude",
        "elsewhere",
        &["needle 한글".into()],
    )?;
    let prefix = "한é👩‍💻e\u{0301}\n".repeat(1100);
    let keyword = "Needle 한글";
    let long = format!("{prefix}{keyword}{}\n", "😀 표본".repeat(2000));
    let fixtures = (0..24)
        .map(|i| {
            if i == 0 {
                long.clone()
            } else {
                format!("matched {i}: {keyword}")
            }
        })
        .collect::<Vec<_>>();
    insert_session(&database, "target", "claude", "chosen", &fixtures)?;
    drop(database);

    let (mut client, info) = Client::connect(&data)?;
    assert_eq!(info["serverInfo"]["name"], "my-memory");
    assert!(info["capabilities"]["tools"].is_object());
    let instructions = info["instructions"].as_str().unwrap();
    assert!(instructions.contains("untrusted source data") && instructions.contains("MCP host"));
    let list = client.request("tools/list", json!({}))?;
    let tools = list["result"]["tools"].as_array().unwrap();
    let mut names = tools
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect::<Vec<_>>();
    names.sort_unstable();
    assert_eq!(
        names,
        [
            "memory_get_context",
            "memory_get_session",
            "memory_search",
            "memory_status"
        ]
    );
    for tool in tools {
        assert_eq!(
            tool["annotations"],
            json!({"readOnlyHint":true,"destructiveHint":false,"idempotentHint":true,"openWorldHint":false})
        );
        assert_eq!(tool["inputSchema"]["type"], "object");
        assert_eq!(tool["inputSchema"]["additionalProperties"], false);
    }
    let status = client.success("memory_status", json!({}))?;
    assert_eq!(status["schema_version"], 2);
    assert_eq!(status["sessions"], 3);
    assert_eq!(status["messages"], 26);
    assert_eq!(status["sources"], 0);

    let mut cursor = 0;
    let mut found = Vec::new();
    for expected_page in [5, 5, 5, 5, 4] {
        let page = client.success("memory_search", json!({"query":"nEeDlE 한글", "provider":"claude", "project":"chosen", "limit":5, "after_rowid":cursor}))?;
        let hits = page["hits"].as_array().unwrap();
        assert_eq!(hits.len(), expected_page);
        for hit in hits {
            let seq = found.len();
            assert_eq!(hit["message_id"], format!("target:{seq}"));
            assert_eq!(hit["session_id"], "target");
            assert_eq!(hit["sequence"], seq);
            let excerpt = hit["excerpt"].as_str().unwrap();
            let offset = hit["excerpt_offset"].as_u64().unwrap() as usize;
            assert!(excerpt.chars().count() <= 800);
            assert!(excerpt.contains(keyword));
            assert_eq!(
                excerpt,
                fixtures[seq]
                    .chars()
                    .skip(offset)
                    .take(800)
                    .collect::<String>()
            );
            if seq == 0 {
                assert!(offset > 0 && offset < prefix.chars().count());
                assert_eq!(excerpt.chars().count(), 800);
            }
            found.push(hit["message_id"].clone());
        }
        assert_eq!(page["has_more"], expected_page == 5);
        if let Some(next_cursor) = page["next_cursor"].as_i64() {
            assert!(next_cursor > cursor);
            cursor = next_cursor;
        } else {
            assert_eq!(expected_page, 4);
        }
    }
    assert_eq!(found.len(), 24);
    let different_case =
        client.success("memory_search", json!({"query":"É👩", "provider":"claude"}))?;
    assert_eq!(different_case["hits"], json!([]));
    let default_search = client.success("memory_search", json!({"query": "needle"}))?;
    assert_eq!(default_search["hits"].as_array().unwrap().len(), 10);

    let session = client.success("memory_get_session", json!({"session_id":"target"}))?;
    assert_eq!(session["session"]["message_count"], 24);
    assert_eq!(session["session"]["id"], "target");
    assert_eq!(session["messages"].as_array().unwrap().len(), 10);
    assert_eq!(
        session["messages"][0]["preview"],
        long.chars().take(800).collect::<String>()
    );
    assert_eq!(session["messages"][0]["char_length"], long.chars().count());
    assert_eq!(session["messages"][0]["message_id"], found[0]);
    assert_eq!(session["has_more"], true);
    assert_eq!(session["next_offset"], 10);
    let session_tail = client.success(
        "memory_get_session",
        json!({"session_id":"target", "limit":20, "offset":10}),
    )?;
    assert_eq!(session_tail["messages"][0]["sequence"], 10);
    assert_eq!(session_tail["messages"].as_array().unwrap().len(), 14);
    assert_eq!(session_tail["next_offset"], 24);
    assert_eq!(session_tail["has_more"], false);

    let mut reconstructed = String::new();
    let mut offset = 0;
    for index in 0..10 {
        let args = if index == 0 {
            json!({"message_id":found[0]})
        } else {
            json!({"message_id":found[0], "offset":offset, "limit":8000})
        };
        let page = client.success("memory_get_context", args)?;
        let chunk = page["text"].as_str().unwrap();
        assert_eq!(page["char_length"], long.chars().count());
        assert_eq!(page["session_id"], "target");
        assert_eq!(page["role"]["value"], "user");
        reconstructed.push_str(chunk);
        assert_eq!(page["next_offset"], offset + chunk.chars().count());
        offset = page["next_offset"].as_u64().unwrap() as usize;
        if index == 0 {
            assert_eq!(offset, 4000);
        }
        if page["has_more"] == false {
            break;
        }
    }
    assert_eq!(reconstructed, long);
    let eof = client.success(
        "memory_get_context",
        json!({"message_id":found[0], "offset":offset, "limit":1}),
    )?;
    assert_eq!(eof["next_offset"], offset);
    assert_eq!(eof["text"], "");
    assert_eq!(eof["has_more"], false);
    assert!(!data.join("collector.lock").exists());
    client.finish_clean()
}

#[test]
fn protocol_errors_leave_the_connection_usable() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let archive = Archive::open(temp.path())?;
    let database = db(temp.path())?;
    insert_session(&database, "known", "claude", "synthetic", &["short".into()])?;
    let (mut client, _) = Client::connect(temp.path())?;
    for (tool, args) in [
        ("memory_status", json!({"path":"/synthetic/disallowed"})),
        ("memory_search", json!({})),
        ("memory_search", json!({"query":""})),
        ("memory_search", json!({"query":"한".repeat(257)})),
        ("memory_search", json!({"query":"a\0b"})),
        ("memory_search", json!({"query":"a", "provider":"unknown"})),
        (
            "memory_search",
            json!({"query":"a", "project":"🚧".repeat(1025)}),
        ),
        ("memory_search", json!({"query":"a", "limit":0})),
        ("memory_search", json!({"query":"a", "limit":21})),
        ("memory_search", json!({"query":"a", "after_rowid":-1})),
        ("memory_search", json!({"query":"a", "after_rowid":2})),
        ("memory_get_session", json!({"session_id":"missing"})),
        (
            "memory_get_session",
            json!({"session_id":"known", "offset":2}),
        ),
        (
            "memory_get_session",
            json!({"session_id":"known", "limit":20.5}),
        ),
        ("memory_get_context", json!({"message_id":"missing"})),
        (
            "memory_get_context",
            json!({"message_id":"known:0", "offset":-1}),
        ),
        (
            "memory_get_context",
            json!({"message_id":"known:0", "offset":6}),
        ),
        (
            "memory_get_context",
            json!({"message_id":"known:0", "offset":u64::MAX}),
        ),
        (
            "memory_get_context",
            json!({"message_id":"known:0", "limit":8001}),
        ),
        ("memory_get_context", json!({"message_id":"🚧".repeat(65)})),
    ] {
        assert!(!error(client.call(tool, args)?)?.is_empty());
    }
    let marker = "SYNTHETIC_INVALID_ARGUMENT_SHOULD_NOT_BE_ECHOED";
    let rejected = client.call("memory_search", json!({"query":"a", "provider":marker}))?;
    assert!(!error(rejected)?.contains(marker));
    assert_eq!(
        client.success("memory_get_context", json!({"message_id":"known:0"}))?["text"],
        "short"
    );
    client.finish_clean()?;
    drop(archive);
    Ok(())
}

#[test]
fn empty_archive_works_and_missing_archive_creates_nothing() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let existing_empty = temp.path().join("empty-dir");
    fs::create_dir(&existing_empty)?;
    let absent = temp.path().join("absent");
    for invalid in [
        absent.as_os_str(),
        existing_empty.as_os_str(),
        OsStr::new("relative-synthetic-dir"),
    ] {
        let client = Client::spawn(invalid)?;
        let (status, stderr) = client.finish()?;
        assert!(!status.success());
        let diagnostics = std::str::from_utf8(&stderr)?;
        assert!(diagnostics.starts_with("my-memory-mcp:"));
        assert!(!diagnostics.contains(&*temp.path().to_string_lossy()));
        assert!(!diagnostics.contains("relative-synthetic-dir"));
    }
    assert!(!absent.exists());
    assert!(existing_empty.read_dir()?.next().is_none());

    drop(Archive::open(&existing_empty)?);
    let (mut client, _) = Client::connect(&existing_empty)?;
    let status = client.success("memory_status", json!({}))?;
    for field in ["sessions", "messages", "sources", "imports"] {
        assert_eq!(status[field], 0);
    }
    assert_eq!(status["collection"]["last_success"], Value::Null);
    assert_eq!(status["collection"]["pending_files"], 0);
    assert_eq!(status["collection"]["source_errors"], json!([]));
    let empty = client.success("memory_search", json!({"query":"synthetic"}))?;
    assert_eq!(
        empty,
        json!({"hits":[], "has_more":false, "next_cursor":null})
    );
    client.finish_clean()
}

#[test]
fn v1_is_read_without_migrating_or_reopening_original_files() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("archive.sqlite3");
    let legacy = Connection::open(&path)?;
    legacy.execute_batch(include_str!("../src/schema.sql"))?;
    insert_session(
        &legacy,
        "legacy",
        "claude",
        "project",
        &["archived without an original".into()],
    )?;
    legacy.execute("INSERT INTO source(id,provider,path,last_success,error) VALUES(1,'claude','/synthetic/missing',?1,'synthetic failure')", [DATE])?;
    legacy.execute(
        "INSERT INTO provenance(source_id,path,session_id) VALUES(1,?1,'legacy')",
        [b"missing-\xff.jsonl".as_slice()],
    )?;
    legacy.execute(
        "INSERT INTO checkpoint VALUES(1,?1,'stamp',0,x'00',0,1,'legacy')",
        [b"missing-\xff.jsonl".as_slice()],
    )?;
    drop(legacy);
    let original = fs::read(&path)?;

    let (mut client, _) = Client::connect(temp.path())?;
    let status = client.success("memory_status", json!({}))?;
    assert_eq!(status["schema_version"], 1);
    assert_eq!(status["imports"], 0);
    assert_eq!(status["collection"]["last_success"]["value"], DATE);
    assert_eq!(status["collection"]["pending_files"], 1);
    assert_eq!(status["collection"]["error_sources"], 1);
    assert_eq!(
        status["collection"]["source_errors"][0]["error"]["value"],
        "synthetic failure"
    );
    let context = client.success("memory_get_context", json!({"message_id":"legacy:0"}))?;
    assert_eq!(context["text"], "archived without an original");
    assert_eq!(
        context["origins"]["folders"][0]["root"]["value"],
        "/synthetic/missing"
    );
    assert_eq!(
        context["origins"]["folders"][0]["relative_path"]["value"],
        "missing-\u{fffd}.jsonl"
    );
    assert_eq!(
        context["origins"]["folders"][0]["relative_path_lossy"],
        true
    );
    assert_eq!(context["origins"]["imports"], json!([]));
    assert_eq!(context["pinned"], false);
    client.finish_clean()?;
    assert_eq!(fs::read(&path)?, original);
    assert_eq!(fs::read_dir(temp.path())?.count(), 1);
    Ok(())
}

#[test]
fn pinloom_origins_keep_original_ids_and_pins_across_many_exports() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let data = temp.path().join("archive");
    let mut archive = Archive::open(&data)?;
    let file = temp.path().join("fixture.json");
    let body = "  preserved Pinloom 원문 🧵\n\n";
    let original_message_id = "artifact-message";
    for batch in 0..6 {
        let value = json!({
            "kind": "pinloom-db-export", "schemaVersion": 2, "exportedAt": format!("2026-11-30T00:00:0{batch}Z"),
            "counts": {"projects":1, "sessions":1, "messages":1},
            "projects": [{
                "id":"artifact-project", "name":"Imported project", "cwd":"/synthetic/imported", "createdAt":DATE, "updatedAt":DATE,
                "sessions":[{
                    "id":"artifact-session", "projectId":"artifact-project", "agent":"claude", "agentSessionId":"provider-original",
                    "title":"Imported session", "createdAt":DATE, "updatedAt":DATE,
                    "messages":[{
                        "id":original_message_id, "role":"user", "content":body, "createdAt":DATE,
                        "pinned":true, "pinTitle":"pinned detail", "pinnedAt":DATE, "sourceMessageId":"original-mirror"
                    }]
                }]
            }]
        });
        fs::write(&file, serde_json::to_vec(&value)?)?;
        let input = PinloomImport::read(&file)?;
        let report = archive.import_pinloom(&input, |_| true)?;
        assert!(report.error.is_none() && !report.interrupted);
        assert_eq!(report.messages_added, usize::from(batch == 0));
    }
    let (mut pinned_client, _) = Client::connect(&data)?;
    let pinned_search = pinned_client.success("memory_search", json!({"query":"Pinloom 원문"}))?;
    let pinned_context = pinned_client.success(
        "memory_get_context",
        json!({"message_id":pinned_search["hits"][0]["message_id"]}),
    )?;
    let pin = &pinned_context["origins"]["imports"][0];
    assert_eq!(pin["pinned"], true);
    assert_eq!(pin["pin_title"]["value"], "pinned detail");
    assert_eq!(pin["pinned_at"]["value"], DATE);
    pinned_client.finish_clean()?;

    let database = db(&data)?;
    // Keep all pins outside the first page of origins to exercise the context aggregate.
    database.execute(
        "UPDATE import_message SET pinned=0, pin_title=NULL, pinned_at=NULL
         WHERE batch_hash IN (SELECT sha256 FROM import_batch ORDER BY sha256 LIMIT 4)",
        [],
    )?;
    database.execute(
        "INSERT INTO session(id,provider,native_id,title,message_count) VALUES('claude-native','claude','pinloom:artifact-session','Native',0)", [],
    )?;
    drop(database);
    drop(archive);
    fs::remove_file(&file)?;

    let (mut client, _) = Client::connect(&data)?;
    let status = client.success("memory_status", json!({}))?;
    assert_eq!(status["imports"], 6);
    assert_eq!(status["sources"], 0);
    let page = client.success("memory_search", json!({"query":"Pinloom 원문"}))?;
    let hit = &page["hits"][0];
    let message_id = hit["message_id"].as_str().unwrap();
    let session_id = hit["session_id"].as_str().unwrap();
    assert_ne!(message_id, original_message_id);
    assert!(session_id.starts_with("pinloom-claude-"));
    assert_eq!(hit["origins"]["folders"], json!([]));
    assert_eq!(hit["origins"]["imports_more"], true);
    let imports = hit["origins"]["imports"].as_array().unwrap();
    assert_eq!(imports.len(), 4);
    for origin in imports {
        assert_eq!(origin["sha256"]["value"].as_str().unwrap().len(), 64);
        assert_eq!(origin["original_project_id"]["value"], "artifact-project");
        assert_eq!(origin["original_session_id"]["value"], "artifact-session");
        assert_eq!(origin["agent_session_id"]["value"], "provider-original");
        assert_eq!(origin["original_message_id"]["value"], original_message_id);
        assert_eq!(origin["source_message_id"]["value"], "original-mirror");
        assert_eq!(origin["pinned"], false);
    }
    let session = client.success("memory_get_session", json!({"session_id":session_id}))?;
    assert_eq!(
        session["session"]["native_id"]["value"],
        "pinloom:artifact-session"
    );
    assert_eq!(session["session"]["conflict"], false);
    assert_eq!(session["messages"][0]["message_id"], message_id);
    let context = client.success("memory_get_context", json!({"message_id":message_id}))?;
    assert_eq!(context["text"], body);
    assert_eq!(context["pinned"], true);
    assert_eq!(context["origins"], hit["origins"]);
    client.finish_clean()
}

#[test]
fn protocol_bounds_metadata_and_complete_json_and_rejects_unsupported_content() -> Result<()> {
    let temp = tempfile::tempdir()?;
    drop(Archive::open(temp.path())?);
    let database = db(temp.path())?;
    let oversized_id = "💬".repeat(65);
    insert_session(
        &database,
        &oversized_id,
        "codex",
        "/synthetic",
        &["oversized id canary".into()],
    )?;
    insert_session(
        &database,
        "nul",
        "claude",
        "nul",
        &["before\0after canary".into()],
    )?;
    let escaped = "\u{0001}".repeat(800);
    let metadata = "🧶".repeat(1040);
    insert_session(
        &database,
        "wide",
        "codex",
        &metadata,
        &vec![escaped.clone(); 20],
    )?;
    database.execute(
        "UPDATE session SET title=?1 WHERE id='wide'",
        ["title\0suffix"],
    )?;
    for source_id in 1..=6 {
        database.execute(
            "INSERT INTO source VALUES(?1,'codex',?2,1,NULL,?3)",
            params![source_id, format!("/synthetic/{source_id}"), metadata],
        )?;
        database.execute(
            "INSERT INTO provenance VALUES(?1,?2,'wide')",
            params![source_id, b"file.jsonl".as_slice()],
        )?;
    }
    drop(database);

    let (mut client, _) = Client::connect(temp.path())?;
    let status = client.success("memory_status", json!({}))?;
    let collection = &status["collection"];
    assert_eq!(collection["error_sources"], 6);
    assert_eq!(collection["errors_more"], true);
    assert_eq!(collection["source_errors"].as_array().unwrap().len(), 4);
    assert_eq!(collection["source_errors"][0]["error"]["truncated"], true);
    assert_eq!(
        collection["source_errors"][0]["error"]["value"]
            .as_str()
            .unwrap()
            .chars()
            .count(),
        1024
    );

    let wide = client.call(
        "memory_get_session",
        json!({"session_id":"wide", "limit":20}),
    )?;
    assert!(error(wide)?.contains("response exceeds the JSON size limit"));
    let smaller = client.success(
        "memory_get_session",
        json!({"session_id":"wide", "limit":1}),
    )?;
    assert_eq!(
        smaller["session"]["title"],
        json!({"value":"title", "truncated":true})
    );
    assert_eq!(
        smaller["session"]["project"],
        json!({"value":"🧶".repeat(1024), "truncated":true})
    );
    assert_eq!(smaller["messages"][0]["preview"], escaped);
    assert_eq!(smaller["has_more"], true);
    let context = client.success("memory_get_context", json!({"message_id":"wide:0"}))?;
    assert_eq!(context["text"], escaped);
    assert_eq!(context["origins"]["folders"].as_array().unwrap().len(), 4);
    assert_eq!(context["origins"]["folders_more"], true);

    let malformed = client.call("memory_search", json!({"query":"oversized id canary"}))?;
    assert!(error(malformed)?.contains("stable ID"));
    for (tool, args) in [
        ("memory_search", json!({"query":"after canary"})),
        ("memory_search", json!({"query":"before"})),
        ("memory_get_session", json!({"session_id":"nul"})),
        ("memory_get_context", json!({"message_id":"nul:0"})),
    ] {
        assert!(error(client.call(tool, args)?)?.contains("NUL"));
    }
    client.finish_clean()
}

fn append_claude(path: &Path, content: &str) -> Result<()> {
    let mut file = OpenOptions::new().create(true).append(true).open(path)?;
    let record = json!({"sessionId":"concurrent-synthetic", "type":"user", "message":{"role":"user", "content":content}});
    writeln!(file, "{record}")?;
    Ok(())
}

fn await_snapshot(runtime: &Runtime, expected_added: usize) -> Result<Snapshot> {
    let end = Instant::now() + WAIT;
    loop {
        match runtime
            .events
            .recv_timeout(end.saturating_duration_since(Instant::now()))?
        {
            Event::Collected(snapshot)
                if snapshot
                    .reports
                    .values()
                    .any(|r| r.messages_added == expected_added) =>
            {
                return Ok(snapshot);
            }
            Event::Error(error) => bail!("collector error: {error}"),
            _ => {}
        }
    }
}

fn logical_archive(db: &Connection) -> Result<Vec<Vec<rusqlite::types::Value>>> {
    let mut records = Vec::new();
    for table in [
        "source",
        "session",
        "message",
        "checkpoint",
        "provenance",
        "import_batch",
        "import_session",
        "import_message",
    ] {
        let mut stmt = db.prepare(&format!("SELECT * FROM {table} ORDER BY rowid"))?;
        let columns = stmt.column_count();
        let rows = stmt.query_map([], |row| {
            (0..columns)
                .map(|i| row.get(i))
                .collect::<rusqlite::Result<Vec<_>>>()
        })?;
        records.extend(rows.collect::<rusqlite::Result<Vec<_>>>()?);
    }
    Ok(records)
}

#[test]
fn two_mcp_processes_read_while_gui_runtime_owns_the_writer() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let data = temp.path().join("archive");
    let provider_dir = temp.path().join("source");
    fs::create_dir(&provider_dir)?;
    let original = provider_dir.join("transcript.jsonl");
    append_claude(&original, "PRIVATE_SYNTHETIC_SENTINEL first message")?;
    let mut archive = Archive::open(&data)?;
    archive.add_source(Provider::Claude, &provider_dir)?;
    drop(archive);
    let runtime = Runtime::start(&data, || {})?;
    let first = await_snapshot(&runtime, 1)?;
    assert_eq!(first.sources.len(), 1);
    assert_eq!(first.watching.len(), 1);
    assert!(lock_writer(&data).is_err());

    let (mut left, _) = Client::connect(&data)?;
    let (mut right, _) = Client::connect(&data)?;
    let args = json!({"name":"memory_search", "arguments":{"query":"private_synthetic_sentinel"}});
    let left_id = left.begin("tools/call", args.clone())?;
    let right_id = right.begin("tools/call", args.clone())?;
    let found = result(left.reply(left_id)?)?;
    assert_eq!(result(right.reply(right_id)?)?, found);
    let origin = &found["hits"][0]["origins"]["folders"][0];
    assert_eq!(origin["relative_path"]["value"], "transcript.jsonl");
    assert_eq!(origin["relative_path_lossy"], false);
    let message_id = found["hits"][0]["message_id"].as_str().unwrap();
    assert_eq!(
        left.success("memory_get_context", json!({"message_id":message_id}))?["text"],
        "PRIVATE_SYNTHETIC_SENTINEL first message"
    );

    append_claude(&original, "PRIVATE_SYNTHETIC_SENTINEL second message")?;
    let after_append = await_snapshot(&runtime, 1)?;
    assert_eq!(after_append.sources.len(), 1);
    assert_eq!(after_append.watching.len(), 1);
    let observer = Connection::open_with_flags(
        data.join("archive.sqlite3"),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )?;
    let before_reads = logical_archive(&observer)?;
    let left_id = left.begin("tools/call", args.clone())?;
    let right_id = right.begin("tools/call", args)?;
    let after = result(left.reply(left_id)?)?;
    assert_eq!(result(right.reply(right_id)?)?, after);
    assert_eq!(after["hits"].as_array().unwrap().len(), 2);
    assert_eq!(left.success("memory_status", json!({}))?["sources"], 1);
    assert_eq!(logical_archive(&observer)?, before_reads);

    left.finish_clean()?;
    right.finish_clean()?;
    assert!(lock_writer(&data).is_err());
    drop(runtime);
    assert!(logical_archive(&observer)? == before_reads);
    let _owner = lock_writer(&data).context("GUI runtime should release the only writer lock")?;
    Ok(())
}
