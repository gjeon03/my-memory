mod format;
mod store;

use serde::Serialize;

pub struct PinloomImport {
    preview: ImportPreview,
    projects: Vec<format::Project>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ImportPreview {
    pub sha256: String,
    pub exported_at: String,
    pub projects: usize,
    pub sessions: usize,
    pub messages: usize,
    pub import_sessions: usize,
    pub import_messages: usize,
    pub pins: usize,
    pub mirrored_messages: usize,
    pub unsupported_sessions: usize,
    pub excluded_role_messages: usize,
    pub empty_messages: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct ImportReport {
    pub sessions_completed: usize,
    pub messages_added: usize,
    pub interrupted: bool,
    pub error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ImportRecord {
    pub sha256: String,
    pub exported_at: String,
    pub imported_at: String,
    pub sessions: usize,
    pub messages: usize,
}
