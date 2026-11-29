use std::ffi::OsString;
use std::fs;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};

use crate::pinloom::PinloomImport;
use crate::{Archive, Provider, SessionFilter, lock_writer};

const USAGE: &str = "my-memory-cli --data-dir PATH demo | add-source --provider claude|codex PATH | collect | sessions | search TEXT | inspect-pinloom FILE | import-pinloom FILE --apply";

fn write_records(path: &Path, records: &[Value]) -> Result<()> {
    let mut writer = BufWriter::new(fs::File::create_new(path)?);
    for record in records {
        serde_json::to_writer(&mut writer, record)?;
        writeln!(writer)?;
    }
    Ok(writer.flush()?)
}

fn codex_demo(root: &Path, id: &str, hour: &str, dialogue: &[(&str, &str)]) -> Result<()> {
    let mut records = vec![json!({"type":"session_meta","payload":{
        "id":id, "cwd":"/demo/archive", "timestamp":format!("{hour}:00:00Z")
    }})];
    for (i, &(role, body)) in dialogue.iter().enumerate() {
        let kind = if role == "user" {
            "input_text"
        } else {
            "output_text"
        };
        records.push(json!({
            "type":"response_item","timestamp":format!("{hour}:{i:02}:00Z"),
            "payload":{"type":"message","role":role,"content":[{"type":kind,"text":body}]}
        }));
    }
    write_records(&root.join(format!("{id}.jsonl")), &records)
}

fn demo(data: &Path) -> Result<()> {
    crate::archive::create_data_dir(data)?;
    ensure!(
        fs::read_dir(data)?.next().is_none(),
        "demo requires an empty destination"
    );
    let _owner = lock_writer(data)?;
    let roots = data.join("synthetic-sources");
    let claude = roots.join("claude");
    let codex = roots.join("codex");
    fs::create_dir_all(&claude)?;
    fs::create_dir_all(&codex)?;
    let records = [
        ("user", "로그인 오류가 발생하는 조건을 확인해 줘."),
        (
            "assistant",
            "세션이 만료된 뒤 요청을 다시 보내면 인증 오류가 발생합니다.",
        ),
        ("user", "재시도 흐름을 코드로 남겨 줘."),
        (
            "assistant",
            "```rust\nfn retry_request() {\n    refresh_session();\n}\n```",
        ),
    ]
    .into_iter()
    .enumerate()
    .map(|(i, (role, body))| {
        json!({
            "type":role,"sessionId":"demo-auth","uuid":format!("demo-auth-{i}"),
            "timestamp":format!("2026-11-24T09:0{i}:00Z"),"cwd":"/demo/workspace",
            "message":{"role":role,"content":body}
        })
    })
    .collect::<Vec<_>>();
    write_records(&claude.join("demo-auth.jsonl"), &records)?;
    codex_demo(
        &codex,
        "demo-search",
        "2026-11-25T10",
        &[
            ("user", "보관된 대화에서 프로젝트 이름을 검색하고 싶어."),
            (
                "assistant",
                "검색 결과에 프로젝트 경로와 원문 위치를 표시할 수 있습니다.",
            ),
            ("user", "짧은 한국어 검색어도 지원해 줘."),
            (
                "assistant",
                "한 글자와 두 글자 검색은 원문에서 일치하는 문자열을 찾습니다.",
            ),
        ],
    )?;
    codex_demo(
        &codex,
        "demo-storage",
        "2026-11-26T11",
        &[
            ("user", "대화 보관소에 SQLite를 쓰기로 한 이유를 정리하자."),
            (
                "assistant",
                "로컬 파일 하나에 대화와 수집 위치를 함께 기록할 수 있습니다. 검색 인덱스도 같은 트랜잭션에서 갱신할 수 있습니다.",
            ),
            (
                "user",
                "그럼 원문 보관에는 SQLite를 쓰자. 대화를 순서대로 조회하는 예제도 보여 줘.",
            ),
            (
                "assistant",
                "세션 ID로 범위를 좁힌 뒤 발언 순서로 정렬합니다.\n\n```sql\nSELECT role, body\nFROM message\nWHERE session_id = ?\nORDER BY sequence;\n```",
            ),
        ],
    )?;
    let mut archive = Archive::open(data)?;
    for (provider, root) in [(Provider::Claude, claude), (Provider::Codex, codex)] {
        let id = archive.add_source(provider, &root)?;
        let report = archive.collect(id, true)?;
        ensure!(report.errors.is_empty(), "{}", report.errors.join("\n"));
    }
    println!("Created three synthetic sessions in {}", data.display());
    Ok(())
}

pub fn run(args: impl IntoIterator<Item = OsString>) -> Result<()> {
    let args: Vec<_> = args.into_iter().collect();
    if args.as_slice() == ["--help"] || args.as_slice() == ["-h"] {
        println!("{USAGE}");
        return Ok(());
    }
    let [flag, data, command, tail @ ..] = &args[..] else {
        bail!("{USAGE}");
    };
    ensure!(flag == "--data-dir" && !data.is_empty(), "{USAGE}");
    let data = PathBuf::from(data);
    match (command.to_str(), tail) {
        (Some("demo"), []) => demo(&data),
        (Some("add-source"), [flag, provider, path]) if flag == "--provider" => {
            let provider = provider.to_str().context("invalid provider")?.parse()?;
            let _owner = lock_writer(&data)?;
            let mut archive = Archive::open(&data)?;
            println!("{}", archive.add_source(provider, Path::new(path))?);
            Ok(())
        }
        (Some("collect"), []) => {
            let _owner = lock_writer(&data)?;
            let mut archive = Archive::open(&data)?;
            let mut failures = 0;
            for source in archive.sources()?.into_iter().filter(|s| s.enabled) {
                let report = archive.collect(source.id, true)?;
                failures += report.errors.len();
                println!(
                    "{}",
                    serde_json::to_string(&json!({"source_id":source.id,"report":report}))?
                );
            }
            ensure!(failures == 0, "collection had {failures} errors");
            Ok(())
        }
        (Some("sessions"), []) => {
            println!(
                "{}",
                serde_json::to_string_pretty(
                    &Archive::open_read_only(&data)?.sessions(&SessionFilter::default())?
                )?
            );
            Ok(())
        }
        (Some("search"), [text]) => {
            let query = text.to_str().context("search text must be UTF-8")?;
            println!(
                "{}",
                serde_json::to_string_pretty(&Archive::open_read_only(&data)?.search(
                    query,
                    &SessionFilter::default(),
                    100
                )?)?
            );
            Ok(())
        }
        (Some("inspect-pinloom"), [path]) => {
            let input = PinloomImport::read(Path::new(path))?;
            println!("{}", serde_json::to_string_pretty(input.preview())?);
            Ok(())
        }
        (Some("import-pinloom"), [path, apply]) if apply == "--apply" => {
            let input = PinloomImport::read(Path::new(path))?;
            let _owner = lock_writer(&data)?;
            let report = Archive::open(&data)?.import_pinloom(&input, |_| true)?;
            println!("{}", serde_json::to_string_pretty(&report)?);
            ensure!(report.error.is_none(), "Pinloom import did not complete");
            Ok(())
        }
        _ => bail!("{USAGE}"),
    }
}
