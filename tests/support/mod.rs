use anyhow::Result;
use my_memory::{Archive, Provider};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

pub struct Fixture {
    pub _temp: TempDir,
    pub data: PathBuf,
    pub root: PathBuf,
    pub archive: Archive,
    pub id: i64,
}

impl Fixture {
    pub fn new(provider: Provider) -> Result<Self> {
        let temp = tempfile::tempdir()?;
        let data = temp.path().join("data");
        let root = temp.path().join("source");
        fs::create_dir(&root)?;
        let mut archive = Archive::open(&data)?;
        let id = archive.add_source(provider, &root)?;
        Ok(Self {
            _temp: temp,
            data,
            root,
            archive,
            id,
        })
    }

    pub fn file(&self) -> PathBuf {
        self.root.join("session.jsonl")
    }
}

pub fn claude(role: &str, text: &str) -> Value {
    json!({"type":role,"sessionId":"same-id","cwd":"/synthetic/project",
        "message":{"role":role,"content":[{"type":"text","text":text}]}})
}

pub fn codex(role: &str, text: &str) -> Value {
    json!({"type":"response_item","payload":{"type":"message","role":role,"content":[
        {"type":if role=="user" {"input_text"} else {"output_text"}, "text":text}]}})
}

pub fn write(path: &Path, records: &[Value]) -> Result<()> {
    let mut out = Vec::new();
    for record in records {
        serde_json::to_writer(&mut out, record)?;
        out.push(b'\n');
    }
    Ok(fs::write(path, out)?)
}
