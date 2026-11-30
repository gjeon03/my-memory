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

fn parse_json(current: Option<&[u8]>) -> Result<Value> {
    serde_json::from_slice(current.unwrap_or(b"{}")).map_err(|e| {
        anyhow!(
            "Claude Code JSON 형식을 확인하세요. ({}행 {}열)",
            e.line(),
            e.column()
        )
    })
}

fn json_matches(value: &Value, entry: &ServerEntry) -> bool {
    let Some(obj) = value.as_object() else {
        return false;
    };
    let kind = obj.get("type");
    obj.len() == if kind.is_some() { 3 } else { 2 }
        && kind.is_none_or(|kind| kind.as_str() == Some("stdio"))
        && obj.get("command").and_then(Value::as_str) == Some(&entry.command)
        && obj
            .get("args")
            .and_then(Value::as_array)
            .is_some_and(|args| {
                args.iter()
                    .map(Value::as_str)
                    .eq(entry.args.iter().map(|s| Some(s.as_str())))
            })
}

fn merge_json(
    current: Option<&[u8]>,
    owned: &Ownership,
    desired: &[ServerEntry; 2],
) -> Result<Merge> {
    let mut value = parse_json(current)?;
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
            if json_matches(existing, entry) {
                return Ok(false);
            }
            ensure!(
                owned[i]
                    .as_ref()
                    .is_some_and(|old| json_matches(existing, old)),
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

fn parse_toml(current: Option<&[u8]>) -> Result<DocumentMut> {
    let contents = std::str::from_utf8(current.unwrap_or_default())
        .map_err(|_| anyhow!("Codex 설정에는 UTF-8 텍스트가 필요합니다."))?;
    contents
        .parse()
        .map_err(|_| anyhow!("Codex TOML 형식을 확인하세요."))
}

fn merge_toml(
    current: Option<&[u8]>,
    owned: &Ownership,
    desired: &[ServerEntry; 2],
) -> Result<Merge> {
    let mut doc = parse_toml(current)?;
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

#[derive(Clone, Copy, Eq, PartialEq)]
enum EntryStatus {
    Missing,
    Matching,
    Different,
}

fn classify_entries<T>(
    expected: &Ownership,
    get: impl Fn(&str) -> Option<T>,
    matches: impl Fn(T, &ServerEntry) -> bool,
) -> [EntryStatus; 2] {
    std::array::from_fn(|i| match get(SERVER_NAMES[i]) {
        None => EntryStatus::Missing,
        Some(item) => {
            if expected[i]
                .as_ref()
                .is_some_and(|entry| matches(item, entry))
            {
                EntryStatus::Matching
            } else {
                EntryStatus::Different
            }
        }
    })
}

fn entry_status(
    client: Client,
    current: Option<&[u8]>,
    expected: &Ownership,
) -> Result<[EntryStatus; 2]> {
    match client {
        Client::Claude => {
            let config = parse_json(current)?;
            let root = config
                .as_object()
                .ok_or_else(|| anyhow!("Claude Code 설정은 JSON 객체여야 합니다."))?;
            let servers = root
                .get("mcpServers")
                .map(|item| {
                    item.as_object().ok_or_else(|| {
                        anyhow!("Claude Code mcpServers 설정은 JSON 객체여야 합니다.")
                    })
                })
                .transpose()?;
            Ok(classify_entries(
                expected,
                |name| servers.and_then(|items| items.get(name)),
                json_matches,
            ))
        }
        Client::Codex => {
            let config = parse_toml(current)?;
            let servers = config
                .get("mcp_servers")
                .map(|item| {
                    item.as_table_like().ok_or_else(|| {
                        anyhow!("Codex mcp_servers 설정은 TOML 테이블이어야 합니다.")
                    })
                })
                .transpose()?;
            Ok(classify_entries(
                expected,
                |name| servers.and_then(|items| items.get(name)),
                toml_matches,
            ))
        }
    }
}

pub(super) fn retain_owned(
    client: Client,
    current: Option<&[u8]>,
    mut expected: Ownership,
) -> Result<Ownership> {
    let statuses = entry_status(client, current, &expected)?;
    for (entry, status) in expected.iter_mut().zip(statuses) {
        if status != EntryStatus::Matching {
            *entry = None;
        }
    }
    Ok(expected)
}

pub(super) fn recover_displaced(
    client: Client,
    current: Option<&[u8]>,
    saved: Option<&[u8]>,
    committed: Ownership,
    proposed: Ownership,
) -> Result<Ownership> {
    let saved_status = match saved {
        Some(bytes) if saved != current => {
            entry_status(client, Some(bytes), &committed).unwrap_or([EntryStatus::Different; 2])
        }
        _ => [EntryStatus::Different; 2],
    };
    let mut matching = retain_owned(client, current, committed)?;
    let proposed = retain_owned(client, current, proposed)?;
    for ((known, proposal), saved) in matching.iter_mut().zip(proposed).zip(saved_status) {
        if proposal.is_some() && saved != EntryStatus::Different {
            *known = proposal;
        }
    }
    Ok(matching)
}

pub fn read_only_json(entry: &ServerEntry) -> String {
    serde_json::to_string_pretty(&json!({
        "mcpServers": {
            "my-memory": {"command": entry.command, "args": entry.args}
        }
    }))
    .expect("server entry consists of strings")
}
