use anyhow::{Result, ensure};
use schemars::JsonSchema;
use serde::{Deserialize, Deserializer, Serialize, de};

pub(super) const ID_BYTES: usize = 256;
pub(super) const METADATA_CHARS: usize = 1024;
pub(super) const PREVIEW_CHARS: i64 = 800;
const QUERY_CHARS: usize = 256;
const PROJECT_BYTES: usize = 4096;
const PAGE_LIMIT: i64 = 20;
const CONTEXT_LIMIT: i64 = 8000;

#[derive(Debug)]
pub(super) struct ToolFailure(pub &'static str);

impl std::fmt::Display for ToolFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for ToolFailure {}

#[derive(JsonSchema)]
#[schemars(transparent)]
pub(super) struct ToolArgs<T>(pub T);

impl<'de, T: de::DeserializeOwned> Deserialize<'de> for ToolArgs<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        // The SDK republishes deserialization details in tool errors. Keep those bounded and content-free.
        let value = serde_json::Value::deserialize(deserializer)?;
        serde_json::from_value(value)
            .map(Self)
            .map_err(|_| de::Error::custom("invalid tool arguments"))
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct StatusArgs {}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub(super) enum ProviderArg {
    Claude,
    Codex,
}

impl ProviderArg {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Claude => crate::Provider::Claude.as_str(),
            Self::Codex => crate::Provider::Codex.as_str(),
        }
    }
}

fn page_default() -> i64 {
    10
}

fn context_default() -> i64 {
    4000
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct SearchArgs {
    /// Literal keyword. ASCII letters match without regard to case.
    #[schemars(length(min = 1, max = QUERY_CHARS))]
    pub query: String,
    pub provider: Option<ProviderArg>,
    /// Exact project value, up to 4096 UTF-8 bytes.
    #[schemars(length(max = PROJECT_BYTES))]
    pub project: Option<String>,
    #[serde(default = "page_default")]
    #[schemars(range(min = 1, max = PAGE_LIMIT))]
    pub limit: i64,
    /// Use the prior page's next_cursor with the same query and filters.
    #[serde(default)]
    #[schemars(range(min = 0))]
    pub after_rowid: i64,
}

impl SearchArgs {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            !self.query.is_empty()
                && self.query.chars().count() <= QUERY_CHARS
                && !self.query.contains('\0'),
            ToolFailure("query must contain 1–256 Unicode characters without NUL")
        );
        ensure!(
            self.project
                .as_ref()
                .is_none_or(|project| project.len() <= PROJECT_BYTES),
            ToolFailure("project must be at most 4096 UTF-8 bytes")
        );
        bounds(self.after_rowid, self.limit, PAGE_LIMIT)
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct SessionArgs {
    /// Internal session ID returned by this archive, up to 256 UTF-8 bytes.
    #[schemars(length(min = 1, max = ID_BYTES))]
    pub session_id: String,
    /// First message sequence to include, starting from zero.
    #[serde(default)]
    #[schemars(range(min = 0))]
    pub offset: i64,
    #[serde(default = "page_default")]
    #[schemars(range(min = 1, max = PAGE_LIMIT))]
    pub limit: i64,
}

impl SessionArgs {
    pub fn validate(&self) -> Result<()> {
        validate_id(&self.session_id)?;
        bounds(self.offset, self.limit, PAGE_LIMIT)
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct ContextArgs {
    /// Internal message ID returned by this archive, up to 256 UTF-8 bytes.
    #[schemars(length(min = 1, max = ID_BYTES))]
    pub message_id: String,
    /// First Unicode scalar to include, starting from zero.
    #[serde(default)]
    #[schemars(range(min = 0))]
    pub offset: i64,
    #[serde(default = "context_default")]
    #[schemars(range(min = 1, max = CONTEXT_LIMIT))]
    pub limit: i64,
}

impl ContextArgs {
    pub fn validate(&self) -> Result<()> {
        validate_id(&self.message_id)?;
        bounds(self.offset, self.limit, CONTEXT_LIMIT)
    }
}

fn validate_id(value: &str) -> Result<()> {
    ensure!(
        (1..=ID_BYTES).contains(&value.len()) && !value.contains('\0'),
        ToolFailure("archive ID must contain 1–256 UTF-8 bytes without NUL")
    );
    Ok(())
}

fn bounds(offset: i64, limit: i64, max_limit: i64) -> Result<()> {
    ensure!(
        offset >= 0,
        ToolFailure("offset or cursor must be nonnegative")
    );
    ensure!(
        (1..=max_limit).contains(&limit),
        ToolFailure(if max_limit == CONTEXT_LIMIT {
            "limit must be 1–8000"
        } else {
            "limit must be 1–20"
        })
    );
    Ok(())
}

#[derive(Serialize)]
pub(super) struct Metadata {
    pub value: String,
    pub truncated: bool,
}

impl Metadata {
    pub fn bounded(mut value: String) -> Self {
        let end = value
            .char_indices()
            .nth(METADATA_CHARS)
            .map_or(value.len(), |(i, _)| i);
        let end = end.min(value.find('\0').unwrap_or(value.len()));
        let truncated = end < value.len();
        value.truncate(end);
        Self { value, truncated }
    }
}

#[derive(Serialize)]
pub(super) struct Status {
    pub schema_version: i64,
    pub sessions: i64,
    pub messages: i64,
    pub sources: i64,
    pub imports: i64,
    pub collection: Collection,
}

#[derive(Serialize)]
pub(super) struct Collection {
    pub last_success: Option<Metadata>,
    pub error_sources: i64,
    pub source_errors: Vec<SourceError>,
    pub errors_more: bool,
    pub pending_files: i64,
}

#[derive(Serialize)]
pub(super) struct SourceError {
    pub source_id: i64,
    pub error: Metadata,
}

#[derive(Serialize)]
pub(super) struct FolderOrigin {
    pub source_id: i64,
    pub root: Metadata,
    pub relative_path: Metadata,
    pub relative_path_lossy: bool,
}

#[derive(Serialize)]
pub(super) struct ImportOrigin {
    pub sha256: Metadata,
    pub exported_at: Metadata,
    pub imported_at: Metadata,
    pub original_project_id: Metadata,
    pub original_session_id: Metadata,
    pub project_name: Metadata,
    pub project_cwd: Metadata,
    pub agent_session_id: Option<Metadata>,
    pub original_message_id: Metadata,
    pub source_message_id: Option<Metadata>,
    pub pinned: bool,
    pub pin_title: Option<Metadata>,
    pub pinned_at: Option<Metadata>,
}

#[derive(Serialize)]
pub(super) struct Origins {
    pub folders: Vec<FolderOrigin>,
    pub folders_more: bool,
    pub imports: Vec<ImportOrigin>,
    pub imports_more: bool,
}

#[derive(Serialize)]
pub(super) struct SearchHit {
    pub message_id: String,
    pub session_id: String,
    pub sequence: i64,
    pub provider: String,
    pub project: Option<Metadata>,
    pub excerpt: String,
    pub excerpt_offset: i64,
    pub origins: Origins,
}

#[derive(Serialize)]
pub(super) struct SearchPage {
    pub hits: Vec<SearchHit>,
    pub has_more: bool,
    pub next_cursor: Option<i64>,
}

#[derive(Serialize)]
pub(super) struct SessionMetadata {
    pub id: String,
    pub provider: String,
    pub native_id: Metadata,
    pub title: Metadata,
    pub project: Option<Metadata>,
    pub started_at: Option<Metadata>,
    pub updated_at: Option<Metadata>,
    pub message_count: i64,
    pub conflict: bool,
}

#[derive(Serialize)]
pub(super) struct MessagePreview {
    pub message_id: String,
    pub sequence: i64,
    pub role: Metadata,
    pub preview: String,
    pub char_length: i64,
    pub timestamp: Option<Metadata>,
    pub model: Option<Metadata>,
}

#[derive(Serialize)]
pub(super) struct SessionPage {
    pub session: SessionMetadata,
    pub messages: Vec<MessagePreview>,
    pub next_offset: i64,
    pub has_more: bool,
}

#[derive(Serialize)]
pub(super) struct ContextPage {
    pub message_id: String,
    pub session_id: String,
    pub sequence: i64,
    pub role: Metadata,
    pub text: String,
    pub char_length: i64,
    pub next_offset: i64,
    pub has_more: bool,
    pub origins: Origins,
    pub pinned: bool,
}
