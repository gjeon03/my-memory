use anyhow::{Result, anyhow, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use toml_edit::{Array, DocumentMut, Item, Table, TableLike};

use super::Client;

pub const SERVER_NAMES: [&str; 2] = ["my-memory", "my-memory-setup"];

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ServerEntry {
    pub command: String,
    pub args: Vec<String>,
}

pub(super) type Ownership = [Option<ServerEntry>; 2];

pub(super) struct Merge {
    pub(super) bytes: Option<Vec<u8>>,
    pub(super) owned: Ownership,
    pub(super) changes: [bool; 2],
}

fn merge_entries(
    owned: &Ownership,
    desired: &[ServerEntry; 2],
    mut read: impl FnMut(usize, &ServerEntry) -> Result<bool>,
) -> Result<([bool; 2], Ownership)> {
    let mut changes = [false; 2];
    let mut next = owned.clone();
    for (i, entry) in desired.iter().enumerate() {
        if read(i, entry)? {
            changes[i] = true;
            next[i] = Some(entry.clone());
        }
    }
    Ok((changes, next))
}

pub(super) fn merge(
    client: Client,
    current: Option<&[u8]>,
    owned: &Ownership,
    desired: &[ServerEntry; 2],
) -> Result<Merge> {
    match client {
        Client::Claude => merge_json(current, owned, desired),
        Client::Codex => merge_toml(current, owned, desired),
    }
}

fn merge_json(
    current: Option<&[u8]>,
    owned: &Ownership,
    desired: &[ServerEntry; 2],
) -> Result<Merge> {
    let mut value: Value = serde_json::from_slice(current.unwrap_or(b"{}")).map_err(|e| {
        anyhow!(
            "Claude Code JSON 형식을 확인하세요. ({}행 {}열)",
            e.line(),
            e.column()
        )
    })?;
    let root = value
        .as_object_mut()
        .ok_or_else(|| anyhow!("Claude Code 설정은 JSON 객체여야 합니다."))?;
    let servers = root.entry("mcpServers").or_insert_with(|| json!({}));
    let servers = servers
        .as_object_mut()
        .ok_or_else(|| anyhow!("Claude Code mcpServers 설정은 JSON 객체여야 합니다."))?;
    let (changes, owned) = merge_entries(owned, desired, |i, entry| {
        let name = SERVER_NAMES[i];
        let mut desired = json!({"type": "stdio", "command": entry.command, "args": entry.args});
        if let Some(existing) = servers.get(name) {
            let mut fields = existing.clone();
            if let Some(fields) = fields.as_object_mut() {
                fields.entry("type").or_insert(json!("stdio"));
            }
            if fields == desired {
                return Ok(false);
            }
            ensure!(
                owned[i].as_ref().is_some_and(|old| fields
                    == json!({"type": "stdio", "command": old.command, "args": old.args})),
                "기존 {name} 항목이 My Memory 설치 내용과 달라 변경할 수 없습니다."
            );
            if existing.get("type").is_none() {
                desired
                    .as_object_mut()
                    .expect("server object")
                    .remove("type");
            }
        }
        servers.insert(name.into(), desired);
        Ok(true)
    })?;
    let bytes = if changes.contains(&true) {
        let mut bytes = serde_json::to_vec_pretty(&value)?;
        bytes.push(b'\n');
        Some(bytes)
    } else {
        None
    };
    Ok(Merge {
        bytes,
        owned,
        changes,
    })
}

fn toml_matches(current: &Item, entry: &ServerEntry) -> bool {
    let Some(table) = current.as_table_like() else {
        return false;
    };
    if table.len() != 2 || table.get("command").and_then(Item::as_str) != Some(&entry.command) {
        return false;
    }
    table
        .get("args")
        .and_then(Item::as_array)
        .is_some_and(|args| {
            args.len() == entry.args.len()
                && args
                    .iter()
                    .map(toml_edit::Value::as_str)
                    .eq(entry.args.iter().map(|s| Some(s.as_str())))
        })
}

fn update_toml_entry(table: &mut dyn TableLike, entry: &ServerEntry) {
    if let Some(command) = table.get_mut("command").and_then(Item::as_value_mut) {
        if command.as_str() != Some(&entry.command) {
            let mut next = toml_edit::Value::from(entry.command.as_str());
            *next.decor_mut() = command.decor().clone();
            *command = next;
        }
    } else {
        table.insert("command", toml_edit::value(entry.command.as_str()));
    }
    if let Some(args) = table.get_mut("args").and_then(Item::as_array_mut) {
        for (i, value) in entry.args.iter().enumerate() {
            match args.get(i) {
                Some(previous) if previous.as_str() != Some(value) => {
                    args.replace(i, value.as_str());
                }
                None => args.push(value.as_str()),
                _ => (),
            }
        }
        while args.len() > entry.args.len() {
            args.remove(args.len() - 1);
        }
    } else {
        let args: Array = entry.args.iter().map(String::as_str).collect();
        table.insert("args", toml_edit::value(args));
    }
}

fn merge_toml(
    current: Option<&[u8]>,
    owned: &Ownership,
    desired: &[ServerEntry; 2],
) -> Result<Merge> {
    let contents = std::str::from_utf8(current.unwrap_or_default())
        .map_err(|_| anyhow!("Codex 설정에는 UTF-8 텍스트가 필요합니다."))?;
    let mut doc: DocumentMut = contents
        .parse()
        .map_err(|_| anyhow!("Codex TOML 형식을 확인하세요."))?;
    let servers = doc.entry("mcp_servers").or_insert_with(|| {
        let mut table = Table::new();
        table.set_implicit(true);
        Item::Table(table)
    });
    let servers = servers
        .as_table_like_mut()
        .ok_or_else(|| anyhow!("Codex mcp_servers 설정은 TOML 테이블이어야 합니다."))?;
    let (changes, owned) = merge_entries(owned, desired, |i, entry| {
        let name = SERVER_NAMES[i];
        if let Some(existing) = servers.get_mut(name) {
            if toml_matches(existing, entry) {
                return Ok(false);
            }
            ensure!(
                owned[i]
                    .as_ref()
                    .is_some_and(|old| toml_matches(existing, old)),
                "기존 {name} 항목이 My Memory 설치 내용과 달라 변경할 수 없습니다."
            );
            update_toml_entry(
                existing.as_table_like_mut().expect("checked entry table"),
                entry,
            );
        } else {
            let mut table = Table::new();
            update_toml_entry(&mut table, entry);
            servers.insert(name, Item::Table(table));
        }
        Ok(true)
    })?;
    let bytes = changes
        .contains(&true)
        .then(|| doc.to_string().into_bytes());
    Ok(Merge {
        bytes,
        owned,
        changes,
    })
}

pub fn read_only_json(entry: &ServerEntry) -> String {
    serde_json::to_string_pretty(&json!({
        "mcpServers": {
            "my-memory": {"command": entry.command, "args": entry.args}
        }
    }))
    .expect("server entry consists of strings")
}
