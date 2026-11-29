use anyhow::{Result, ensure};

use super::EMBEDDING_DIMENSIONS;

const VECTOR_BYTES: usize = EMBEDDING_DIMENSIONS * size_of::<f32>();

pub(super) fn normalize(vector: &[f32]) -> Result<[f64; EMBEDDING_DIMENSIONS]> {
    ensure!(
        vector.len() == EMBEDDING_DIMENSIONS,
        "embedding must have {EMBEDDING_DIMENSIONS} dimensions"
    );
    let squared_norm: f64 = vector.iter().map(|&value| f64::from(value).powi(2)).sum();
    ensure!(
        squared_norm.is_finite() && squared_norm > 0.0,
        "embedding must be finite and nonzero"
    );
    let norm = squared_norm.sqrt();
    let mut normalized = [0.0; EMBEDDING_DIMENSIONS];
    for (output, &value) in normalized.iter_mut().zip(vector) {
        *output = f64::from(value) / norm;
    }
    Ok(normalized)
}

pub(super) fn encode(vector: &[f64; EMBEDDING_DIMENSIONS]) -> [u8; VECTOR_BYTES] {
    let mut blob = [0; VECTOR_BYTES];
    for (bytes, &value) in blob.as_chunks_mut::<4>().0.iter_mut().zip(vector) {
        *bytes = (value as f32).to_le_bytes();
    }
    blob
}

pub(super) fn cosine(query: &[f64; EMBEDDING_DIMENSIONS], blob: &[u8]) -> Result<f64> {
    ensure!(blob.len() == VECTOR_BYTES, "invalid stored embedding size");
    let mut dot = 0.0;
    let mut squared_norm = 0.0;
    for (&needle, bytes) in query.iter().zip(blob.as_chunks::<4>().0) {
        let value = f64::from(f32::from_le_bytes(*bytes));
        squared_norm += value * value;
        dot += needle * value;
    }
    ensure!(
        (squared_norm - 1.0).abs() <= 1e-6,
        "invalid stored embedding norm"
    );
    Ok((dot / squared_norm.sqrt()).clamp(-1.0, 1.0))
}
