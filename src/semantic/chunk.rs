use std::ops::Range;

use sha2::{Digest, Sha256};

pub const MAX_CHUNK_CHARS: usize = 1200;
/// Leave room for the document prompt and special tokens in the model context.
pub const MAX_CHUNK_BYTES: usize = 3500;
pub const CHUNK_OVERLAP_CHARS: usize = 120;

pub(super) fn chunker_fingerprint() -> String {
    format!("unicode-scalar-v1:{MAX_CHUNK_CHARS}:{MAX_CHUNK_BYTES}:{CHUNK_OVERLAP_CHARS}")
}

pub(super) fn content_hash(text: &str) -> [u8; 32] {
    Sha256::digest(text.as_bytes()).into()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SemanticChunk<'a> {
    pub byte_range: Range<usize>,
    pub text: &'a str,
    pub fingerprint: [u8; 32],
}

/// Yield consecutive overlapping slices in original byte order. Empty text has no chunks.
pub fn chunks(body: &str) -> impl Iterator<Item = SemanticChunk<'_>> {
    let mut start = 0;
    std::iter::from_fn(move || {
        if start == body.len() {
            return None;
        }
        let mut end = start;
        for (offset, character) in body[start..].char_indices().take(MAX_CHUNK_CHARS) {
            let bytes = offset + character.len_utf8();
            if bytes > MAX_CHUNK_BYTES {
                break;
            }
            end = start + bytes;
        }
        let byte_range = start..end;
        let text = &body[byte_range.clone()];
        start = if end == body.len() {
            end
        } else {
            let (overlap_start, _) = text
                .char_indices()
                .rev()
                .nth(CHUNK_OVERLAP_CHARS - 1)
                .expect("a nonfinal chunk must contain more than the overlap");
            start + overlap_start
        };
        Some(SemanticChunk {
            byte_range,
            text,
            fingerprint: content_hash(text),
        })
    })
}
