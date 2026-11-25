use anyhow::{Context, Result, bail, ensure};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::Provider;

pub(crate) const MAX_LINE: usize = 16 * 1024 * 1024;

#[derive(Default)]
pub(crate) struct Transcript {
    pub native_id: Option<String>,
    pub title: Option<String>,
    pub project: Option<String>,
    pub start: Option<String>,
    pub messages: Vec<Entry>,
}

pub(crate) struct Entry {
    pub role: String,
    pub body: String,
    pub timestamp: Option<String>,
    pub model: Option<String>,
    pub native_id: Option<String>,
    pub line: usize,
    pub digest: Vec<u8>,
}

impl Entry {
    fn new(role: &str, body: String, row: &Value, line: usize) -> Self {
        let mut hash = Sha256::new();
        hash.update(role);
        hash.update([0]);
        hash.update(body.as_bytes());
        Self {
            role: role.into(),
            body,
            timestamp: field(row, "timestamp"),
            model: None,
            native_id: None,
            line,
            digest: hash.finalize().to_vec(),
        }
    }
}

fn field(row: &Value, name: &str) -> Option<String> {
    row.get(name)?.as_str().map(str::to_owned)
}

fn kind(row: &Value) -> Result<&str> {
    row["type"].as_str().context("record type missing")
}

fn injected_user_block(role: &str, text: &str) -> bool {
    if role != "user" {
        return false;
    }
    let text = text.trim();
    (text.starts_with("<environment_context>") && text.ends_with("</environment_context>"))
        || (text.starts_with("<permissions instructions>")
            && text.ends_with("</permissions instructions>"))
        || (text.starts_with("<task-notification>") && text.ends_with("</task-notification>"))
        || (text.starts_with("# AGENTS.md instructions")
            && text.contains("<INSTRUCTIONS>")
            && text.ends_with("</INSTRUCTIONS>"))
}

fn conversation_text(role: &str, content: &Value) -> Result<Option<String>> {
    if let Some(body) = content.as_str() {
        return Ok((!injected_user_block(role, body)).then(|| body.into()));
    }
    let mut blocks = Vec::new();
    for block in content.as_array().context("unsupported message content")? {
        match kind(block)? {
            "text" | "input_text" | "output_text" => {
                let text = block["text"].as_str().context("missing text block body")?;
                if !injected_user_block(role, text) {
                    blocks.push(text);
                }
            }
            "tool_use"
            | "tool_result"
            | "thinking"
            | "redacted_thinking"
            | "image"
            | "input_image"
            | "output_image"
            | "document"
            | "server_tool_use"
            | "web_search_tool_result"
            | "tool_reference" => (),
            other => bail!("unsupported conversation block {other}"),
        }
    }
    Ok((!blocks.is_empty()).then(|| blocks.join("\n")))
}

fn claude(parsed: &mut Transcript, row: &Value, line: usize) -> Result<()> {
    match kind(row)? {
        "custom-title" => {
            parsed.title = field(row, "customTitle").or(parsed.title.take());
        }
        "ai-title" => {
            parsed.title = parsed.title.take().or_else(|| field(row, "aiTitle"));
        }
        "user" | "assistant" => {
            if row["isMeta"] == true {
                return Ok(());
            }
            let role = kind(row)?;
            let native = row["sessionId"]
                .as_str()
                .filter(|s| !s.is_empty())
                .context("sessionId missing")?;
            ensure!(
                parsed.native_id.as_deref().is_none_or(|id| id == native),
                "multiple Claude session IDs in one file"
            );
            parsed.native_id.get_or_insert_with(|| native.into());
            parsed.project = parsed.project.take().or_else(|| field(row, "cwd"));
            let msg = &row["message"];
            ensure!(
                msg["role"].as_str().is_none_or(|r| r == role),
                "conflicting Claude message role"
            );
            if let Some(body) = conversation_text(role, &msg["content"])? {
                let mut entry = Entry::new(role, body, row, line);
                entry.native_id = field(row, "uuid");
                entry.model = field(msg, "model");
                parsed.messages.push(entry);
            }
        }
        "system"
        | "progress"
        | "attachment"
        | "summary"
        | "file-history-snapshot"
        | "queue-operation"
        | "last-prompt"
        | "agent-name"
        | "agent-color"
        | "agent-setting"
        | "mode"
        | "permission-mode"
        | "pr-link"
        | "worktree-state"
        | "file-history-delta"
        | "frame-link"
        | "atis-latch"
        | "bridge-session"
        | "cost-state"
        | "api-request"
        | "api-request-blob"
        | "api-request-shape"
        | "relocated"
        | "tag"
        | "session-link"
        | "custom-title-suggestion"
        | "bridge-status" => (),
        other => bail!("unsupported Claude record {other}"),
    }
    Ok(())
}

#[derive(Default)]
struct CodexState {
    legacy: bool,
    model: Option<String>,
    events: Vec<Entry>,
}

impl CodexState {
    fn record(&mut self, parsed: &mut Transcript, row: &Value, line: usize) -> Result<()> {
        if line == 1
            && row.get("type").is_none()
            && row["timestamp"].is_string()
            && row["id"].is_string()
        {
            self.legacy = true;
            parsed.native_id = field(row, "id");
            parsed.start = field(row, "timestamp");
            parsed.project = field(row, "cwd");
            return Ok(());
        }
        if self.legacy && row["record_type"] == "state" {
            return Ok(());
        }
        let (record, payload) = if self.legacy {
            ("response_item", row)
        } else {
            (kind(row)?, &row["payload"])
        };
        match record {
            "session_meta" => {
                if parsed.native_id.is_none() {
                    parsed.native_id = Some(
                        payload["id"]
                            .as_str()
                            .filter(|s| !s.is_empty())
                            .context("session_meta id missing")?
                            .into(),
                    );
                    parsed.project = field(payload, "cwd");
                    parsed.start = field(payload, "timestamp").or_else(|| field(row, "timestamp"));
                }
            }
            "turn_context" => {
                self.model = field(payload, "model").or(self.model.take());
                parsed.project = parsed.project.take().or_else(|| field(payload, "cwd"));
            }
            "response_item" => match kind(payload)? {
                "message" => {
                    let role = payload["role"].as_str().context("message role missing")?;
                    match role {
                        "user" | "assistant" => (),
                        "system" | "developer" | "tool" => return Ok(()),
                        _ => bail!("unsupported message role {role}"),
                    }
                    if let Some(body) = conversation_text(role, &payload["content"])? {
                        let mut entry = Entry::new(role, body, row, line);
                        entry.model = field(payload, "model").or_else(|| self.model.clone());
                        entry.native_id = field(payload, "id");
                        parsed.messages.push(entry);
                    }
                }
                "reasoning"
                | "function_call"
                | "function_call_output"
                | "custom_tool_call"
                | "custom_tool_call_output"
                | "web_search_call"
                | "local_shell_call"
                | "image_generation_call"
                | "compaction"
                | "context_compaction" => (),
                other => bail!("unsupported Codex response item {other}"),
            },
            "event_msg" => match kind(payload)? {
                kind @ ("user_message" | "agent_message") => {
                    let role = if kind == "user_message" {
                        "user"
                    } else {
                        "assistant"
                    };
                    let body = payload["message"]
                        .as_str()
                        .context("event message body missing")?;
                    if injected_user_block(role, body) {
                        return Ok(());
                    }
                    let mut entry = Entry::new(role, body.into(), row, line);
                    entry.model = self.model.clone();
                    self.events.push(entry);
                }
                "token_count"
                | "task_started"
                | "task_complete"
                | "turn_started"
                | "turn_complete"
                | "turn_aborted"
                | "agent_reasoning"
                | "agent_reasoning_raw_content"
                | "item_started"
                | "item_completed"
                | "exec_command_begin"
                | "exec_command_end"
                | "exec_command_output_delta"
                | "patch_apply_begin"
                | "patch_apply_end"
                | "web_search_begin"
                | "web_search_end"
                | "mcp_tool_call_begin"
                | "mcp_tool_call_end"
                | "collab_agent_spawn_begin"
                | "collab_agent_spawn_end"
                | "collab_agent_interaction_begin"
                | "collab_agent_interaction_end"
                | "collab_waiting_begin"
                | "collab_waiting_end"
                | "collab_close_begin"
                | "collab_close_end"
                | "entered_review_mode"
                | "exited_review_mode"
                | "plan_update"
                | "context_compacted"
                | "warning"
                | "error"
                | "deprecation_notice"
                | "thread_rolled_back" => (),
                other => bail!("unsupported Codex event {other}"),
            },
            "compacted"
            | "world_state"
            | "inter_agent_communication_metadata"
            | "token_usage_record" => (),
            "realtime_item"
                if matches!(
                    kind(payload)?,
                    "realtime_session_started" | "realtime_session_closed"
                ) => {}
            other => bail!("unsupported Codex record {other}"),
        }
        Ok(())
    }
}

pub(crate) fn parse(provider: Provider, complete: &[u8]) -> Result<Transcript> {
    let mut parsed = Transcript::default();
    let mut codex = CodexState::default();
    for (offset, bytes) in complete.split_inclusive(|b| *b == b'\n').enumerate() {
        let line = offset + 1;
        ensure!(bytes.len() <= MAX_LINE, "line {line} exceeds 16 MiB");
        if bytes.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        let row: Value = serde_json::from_slice(bytes)
            .with_context(|| format!("invalid JSON at line {line}"))?;
        match provider {
            Provider::Claude => claude(&mut parsed, &row, line),
            Provider::Codex => codex.record(&mut parsed, &row, line),
        }
        .with_context(|| format!("line {line}"))?;
    }
    if provider == Provider::Codex && parsed.messages.is_empty() {
        parsed.messages = codex.events;
    }
    ensure!(
        parsed.messages.is_empty() || parsed.native_id.is_some(),
        "missing native session identifier"
    );
    Ok(parsed)
}
