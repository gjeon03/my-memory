mod chunk;
mod store;
mod vector;

use std::ops::Range;

use crate::{Message, Session};

pub use chunk::{CHUNK_OVERLAP_CHARS, MAX_CHUNK_BYTES, MAX_CHUNK_CHARS, SemanticChunk, chunks};
pub use store::{SemanticCancelled, SemanticIndex, SemanticStatus};

pub const MODEL_IDENTITY: &str = "embeddinggemma-2-Q8_0";
pub const MODEL_SHA256: &str = "2188ac1deca4b77dffefd603c2776a9d76d9d74ec01841392982ebb840b09135";
pub const EMBEDDING_DIMENSIONS: usize = 768;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SemanticDocument {
    pub session: Session,
    pub message: Message,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SemanticCursor(pub(crate) i64);

#[derive(Debug, Default)]
pub struct SemanticBatch {
    pub documents: Vec<SemanticDocument>,
    /// Pass this to the next batch call. An empty batch returns `None`.
    pub next_cursor: Option<SemanticCursor>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SemanticHit {
    pub session: Session,
    pub message_id: String,
    pub sequence: usize,
    pub role: String,
    pub timestamp: Option<String>,
    pub byte_range: Range<usize>,
    pub excerpt: String,
    pub score: f64,
}
