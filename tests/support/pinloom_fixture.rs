use anyhow::Result;
use serde_json::{Value, json};
use std::{fs, path::Path};

pub const DATE: &str = "2026-11-30T09:00:00Z";

pub fn write_export(path: &Path, prefix: &str, sessions: usize, body: &str) -> Result<()> {
    let records = (0..sessions)
        .map(|index| {
            json!({
                "id": format!("{prefix}-{index}"), "projectId": "project",
                "agent": "claude", "agentSessionId": null, "title": format!("Synthetic {prefix}"),
                "createdAt": DATE, "updatedAt": DATE,
                "messages": [{
                    "id": format!("{prefix}-message-{index}"), "role": "user",
                    "content": body, "createdAt": DATE, "pinned": false
                }]
            })
        })
        .collect::<Vec<Value>>();
    let export = json!({
        "kind": "pinloom-db-export", "schemaVersion": 2, "exportedAt": DATE,
        "counts": {"projects": 1, "sessions": sessions, "messages": sessions},
        "projects": [{
            "id": "project", "name": "Synthetic project", "cwd": "/synthetic/project",
            "createdAt": DATE, "updatedAt": DATE, "sessions": records
        }]
    });
    fs::write(path, serde_json::to_vec(&export)?)?;
    Ok(())
}
