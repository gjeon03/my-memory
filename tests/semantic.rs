mod support;

use std::fs::{self, File};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt, symlink};

use anyhow::Result;
use my_memory::semantic::{
    CHUNK_OVERLAP_CHARS, EMBEDDING_DIMENSIONS, MAX_CHUNK_BYTES, MAX_CHUNK_CHARS, MODEL_SHA256,
    SemanticCancelled, SemanticDocument, SemanticIndex, SemanticStatus, chunks,
};
use my_memory::{Archive, Provider, SessionFilter};
use rusqlite::{Connection, params};
use serde_json::json;
use sha2::{Digest, Sha256};
use support::{Fixture, claude, codex, write};

fn vector(x: f32, y: f32) -> Vec<f32> {
    let mut output = vec![0.0; EMBEDDING_DIMENSIONS];
    output[..2].copy_from_slice(&[x, y]);
    output
}

fn collect_claude(bodies: &[&str]) -> Result<Fixture> {
    let mut fixture = Fixture::new(Provider::Claude)?;
    let records: Vec<_> = bodies.iter().map(|body| claude("user", body)).collect();
    write(&fixture.file(), &records)?;
    let report = fixture.archive.collect(fixture.id, false)?;
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert_eq!(report.messages_added, bodies.len());
    Ok(fixture)
}

fn documents(archive: &Archive) -> Result<Vec<SemanticDocument>> {
    Ok(archive
        .semantic_batch(&SessionFilter::default(), None, 100)?
        .documents)
}

#[test]
fn chunks_cover_original_korean_emoji_and_code_bytes() {
    for body in [
        format!("{}한글 끝\n", "    고양이\n".repeat(900)),
        format!("{}emoji tail", "😀".repeat(900)),
        format!(
            "{}last_line();",
            "fn main() { eprintln!(\"{}\"); }\r\n".repeat(300)
        ),
        format!("{}e\u{301}\0 😀", " ".repeat(MAX_CHUNK_CHARS - 1)),
    ] {
        let mut end = 0;
        let mut reconstructed = String::new();
        let saved: Vec<_> = chunks(&body).collect();
        assert!(saved.len() > 1);
        assert_eq!(chunks(&body).collect::<Vec<_>>(), saved);
        for chunk in saved {
            let range = chunk.byte_range;
            assert!(range.start <= end && range.end > end);
            let overlap = &body[range.start..end];
            assert_eq!(
                overlap.chars().count(),
                if end == 0 { 0 } else { CHUNK_OVERLAP_CHARS }
            );
            assert_eq!(chunk.text, &body[range.clone()]);
            assert!(chunk.text.len() <= MAX_CHUNK_BYTES);
            assert!(chunk.text.chars().count() <= MAX_CHUNK_CHARS);
            assert_eq!(
                chunk.fingerprint,
                <[u8; 32]>::from(Sha256::digest(chunk.text.as_bytes()))
            );
            reconstructed.push_str(&body[end..range.end]);
            end = range.end;
        }
        assert_eq!(end, body.len());
        assert_eq!(reconstructed, body);
    }
    assert_eq!(chunks("").count(), 0);
    assert_eq!(chunks(&"x".repeat(MAX_CHUNK_CHARS)).count(), 1);
    assert_eq!(chunks(&"😀".repeat(MAX_CHUNK_BYTES / 4)).count(), 1);
}

#[test]
fn keyset_batches_resume_without_repeating_prior_messages() -> Result<()> {
    let mut fixture = collect_claude(&["first", "second", "third"])?;
    let filter = SessionFilter::default();
    let first = fixture.archive.semantic_batch(&filter, None, 2)?;
    assert_eq!(first.documents.len(), 2);
    assert_eq!(first.documents[0].message.body, "first");
    assert_eq!(first.documents[1].message.body, "second");
    let records = ["first", "second", "third", "fourth"].map(|body| claude("user", body));
    write(&fixture.file(), &records)?;
    assert_eq!(
        fixture.archive.collect(fixture.id, false)?.messages_added,
        1
    );
    let second = fixture
        .archive
        .semantic_batch(&filter, first.next_cursor, 3)?;
    let bodies: Vec<_> = second
        .documents
        .iter()
        .map(|doc| doc.message.body.as_str())
        .collect();
    assert_eq!(bodies, ["third", "fourth"]);
    let end = fixture
        .archive
        .semantic_batch(&filter, second.next_cursor, 1)?;
    assert!(end.documents.is_empty() && end.next_cursor.is_none());
    assert_eq!(fixture.archive.semantic_message_count(&filter)?, 4);
    Ok(())
}

#[test]
fn durable_skip_exact_cosine_and_best_tail_source() -> Result<()> {
    let body = format!("{}\n마지막 함수() 👋", "한국어 대화와 코드\n".repeat(330));
    let fixture = collect_claude(&["other result", &body, "another distinct result"])?;
    let filter = SessionFilter::default();
    let docs = documents(&fixture.archive)?;
    let tail_chunks: Vec<_> = chunks(&body).collect();
    let mut tail_vectors = vec![vector(3.0, 4.0); tail_chunks.len()];
    *tail_vectors.last_mut().unwrap() = vector(8.0, 0.0);
    let mut index = SemanticIndex::open(&fixture.data)?;
    assert_eq!(
        index
            .status(&fixture.archive, &filter, || false)?
            .pending_messages(),
        3
    );
    assert!(index.replace_message(&docs[0], &[vector(3.0, 4.0)], || false)?);
    assert!(index.replace_message(&docs[1], &tail_vectors, || false)?);
    assert!(index.replace_message(&docs[2], &[vector(-1.0, 0.0)], || false)?);
    assert_eq!(
        index.status(&fixture.archive, &filter, || false)?,
        SemanticStatus {
            total_messages: 3,
            indexed_messages: 3,
            indexed_chunks: tail_chunks.len() + 2,
        }
    );
    drop(index);
    fs::remove_file(fixture.file())?;
    let archive = Archive::open_read_only(&fixture.data)?;
    let mut index = SemanticIndex::open(&fixture.data)?;
    for doc in &docs {
        assert!(index.is_current(doc)?);
        assert!(!index.replace_message(doc, &[], || false)?);
    }
    let results = index.search(&archive, &filter, &vector(5.0, 0.0), 3, || false)?;
    assert_eq!(results.len(), 3);
    assert_eq!(
        results
            .iter()
            .map(|hit| hit.message_id.as_str())
            .collect::<Vec<_>>(),
        [
            &docs[1].message.id,
            &docs[0].message.id,
            &docs[2].message.id
        ]
    );
    assert_eq!(results[0].score, 1.0);
    assert!((results[1].score - 0.6).abs() < 1e-7);
    assert_eq!(results[2].score, -1.0);
    let hit = &results[0];
    assert_eq!(hit.session, docs[1].session);
    assert_eq!(hit.sequence, docs[1].message.sequence);
    let original = archive
        .messages(&hit.session.id, hit.sequence, 1)?
        .remove(0);
    assert_eq!(hit.message_id, original.id);
    assert_eq!(hit.byte_range, tail_chunks.last().unwrap().byte_range);
    assert_eq!(hit.excerpt, original.body[hit.byte_range.clone()]);
    assert!(hit.excerpt.ends_with("마지막 함수() 👋"));
    let first_two = index.search(&archive, &filter, &vector(1.0, 0.0), 2, || false)?;
    assert_eq!(first_two, results[..2]);
    Ok(())
}

#[test]
fn changing_body_hides_old_results_and_replacement_rolls_back() -> Result<()> {
    let fixture = collect_claude(&["old single chunk"])?;
    let archive_db = Connection::open(fixture.data.join("archive.sqlite3"))?;
    let mut index = SemanticIndex::open(&fixture.data)?;
    let filter = SessionFilter::default();
    let original = documents(&fixture.archive)?.remove(0);
    assert!(index.replace_message(&original, &[vector(1.0, 0.0)], || false)?);

    let changed_body = format!("{}\n새 끝", "new content ".repeat(300));
    archive_db.execute(
        "UPDATE message SET body=?1 WHERE id=?2",
        params![changed_body, original.message.id],
    )?;
    let changed = documents(&fixture.archive)?.remove(0);
    assert!(!index.is_current(&changed)?);
    assert_eq!(
        index
            .status(&fixture.archive, &filter, || false)?
            .pending_messages(),
        1
    );
    assert!(
        index
            .search(&fixture.archive, &filter, &vector(1.0, 0.0), 3, || false)?
            .is_empty()
    );

    let chunk_count = chunks(&changed_body).count();
    let new_vectors = vec![vector(0.0, 2.0); chunk_count];
    for invalid in [
        vec![1.0],
        vector(f32::NAN, 0.0),
        vector(f32::INFINITY, 1.0),
        vector(0.0, 0.0),
    ] {
        let mut vectors = new_vectors.clone();
        vectors[1] = invalid.clone();
        assert!(index.replace_message(&changed, &vectors, || false).is_err());
        assert!(
            index
                .search(&fixture.archive, &filter, &invalid, 1, || false)
                .is_err()
        );
        assert!(index.is_current(&original)?);
        assert!(!index.is_current(&changed)?);
    }
    assert!(
        index
            .replace_message(&changed, &new_vectors[..chunk_count - 1], || false)
            .is_err()
    );
    let mut extra = new_vectors.clone();
    extra.push(vector(0.0, 2.0));
    assert!(index.replace_message(&changed, &extra, || false).is_err());
    let mut checks = 0;
    let failure = index
        .replace_message(&changed, &new_vectors, || {
            checks += 1;
            checks == 3
        })
        .unwrap_err();
    assert!(failure.is::<SemanticCancelled>());
    assert!(index.is_current(&original)?);
    assert!(!index.is_current(&changed)?);

    assert!(index.replace_message(&changed, &new_vectors, || false)?);
    assert!(index.is_current(&changed)?);
    assert!(!index.is_current(&original)?);
    assert_eq!(
        index
            .status(&fixture.archive, &filter, || false)?
            .indexed_chunks,
        chunk_count
    );
    let raw_index = Connection::open(fixture.data.join("semantic.sqlite3"))?;
    assert_eq!(
        raw_index.query_row("SELECT count(*) FROM chunk", [], |row| row.get::<_, i64>(0))?,
        i64::try_from(chunk_count)?
    );
    let hit = index
        .search(&fixture.archive, &filter, &vector(0.0, 2.0), 1, || false)?
        .remove(0);
    assert_eq!(hit.excerpt, chunks(&changed_body).next().unwrap().text);
    drop(index);
    assert!(SemanticIndex::open(&fixture.data)?.is_current(&changed)?);
    Ok(())
}

#[test]
fn filters_apply_before_limit_and_search_is_cancellable_during_scan() -> Result<()> {
    let mut fixture = collect_claude(&["High scoring Claude title", "also high"])?;
    let codex_root = fixture._temp.path().join("codex");
    fs::create_dir(&codex_root)?;
    write(
        &codex_root.join("session.jsonl"),
        &[
            json!({"type":"session_meta","payload":{"id":"codex-filter","cwd":"/synthetic/codex"}}),
            codex("user", "Lower scoring Codex title"),
        ],
    )?;
    let source_id = fixture.archive.add_source(Provider::Codex, &codex_root)?;
    assert_eq!(fixture.archive.collect(source_id, false)?.messages_added, 1);
    let docs = documents(&fixture.archive)?;
    let mut index = SemanticIndex::open(&fixture.data)?;
    for doc in &docs {
        let embedding = if doc.session.provider == Provider::Claude {
            vector(1.0, 0.0)
        } else {
            vector(0.0, 1.0)
        };
        index.replace_message(doc, &[embedding], || false)?;
    }
    let all = SessionFilter::default();
    let unfiltered = index.search(&fixture.archive, &all, &vector(1.0, 0.0), 3, || false)?;
    assert_eq!(unfiltered[0].session.provider, Provider::Claude);
    assert!(unfiltered[0].message_id < unfiltered[1].message_id);
    for filter in [
        SessionFilter {
            provider: Some(Provider::Codex),
            ..Default::default()
        },
        SessionFilter {
            project: Some("/synthetic/codex".into()),
            ..Default::default()
        },
        SessionFilter {
            title: Some("CODEX TITLE".into()),
            ..Default::default()
        },
    ] {
        let filtered = index.search(&fixture.archive, &filter, &vector(1.0, 0.0), 1, || false)?;
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].session.provider, Provider::Codex);
        assert_eq!(fixture.archive.semantic_message_count(&filter)?, 1);
        assert_eq!(
            fixture
                .archive
                .semantic_batch(&filter, None, 2)?
                .documents
                .len(),
            1
        );
        assert_eq!(
            index.status(&fixture.archive, &filter, || false)?,
            SemanticStatus {
                total_messages: 1,
                indexed_messages: 1,
                indexed_chunks: 1,
            }
        );
    }
    let mut checks = 0;
    let failure = index
        .search(&fixture.archive, &all, &vector(1.0, 0.0), 3, || {
            checks += 1;
            checks == 4
        })
        .unwrap_err();
    assert!(failure.is::<SemanticCancelled>());
    assert!(
        index
            .status(&fixture.archive, &all, || true)
            .unwrap_err()
            .is::<SemanticCancelled>()
    );
    assert_eq!(
        index.search(&fixture.archive, &all, &vector(1.0, 0.0), 3, || false)?,
        unfiltered
    );
    Ok(())
}

#[test]
fn inactive_model_and_chunker_profiles_are_preserved_and_ignored() -> Result<()> {
    let fixture = collect_claude(&["index profile test"])?;
    let mut index = SemanticIndex::open(&fixture.data)?;
    let doc = documents(&fixture.archive)?.remove(0);
    let filter = SessionFilter::default();
    let raw = Connection::open(fixture.data.join("semantic.sqlite3"))?;
    let embedding = vector(2.0, 0.0);
    index.replace_message(&doc, std::slice::from_ref(&embedding), || false)?;
    raw.pragma_update(None, "foreign_keys", false)?;
    raw.execute_batch(
        "UPDATE indexed_message SET model_fingerprint='old model';
                       UPDATE chunk SET model_fingerprint='old model';",
    )?;
    assert!(!index.is_current(&doc)?);
    assert!(
        index
            .search(&fixture.archive, &filter, &embedding, 1, || false)?
            .is_empty()
    );
    assert!(index.replace_message(&doc, std::slice::from_ref(&embedding), || false)?);
    raw.execute(
        "UPDATE indexed_message SET chunker_fingerprint='old chunker' WHERE model_fingerprint=?1",
        [MODEL_SHA256],
    )?;
    raw.execute(
        "UPDATE chunk SET chunker_fingerprint='old chunker' WHERE model_fingerprint=?1",
        [MODEL_SHA256],
    )?;
    assert!(!index.is_current(&doc)?);
    assert_eq!(
        index
            .status(&fixture.archive, &filter, || false)?
            .pending_messages(),
        1
    );
    assert!(
        index
            .search(&fixture.archive, &filter, &embedding, 1, || false)?
            .is_empty()
    );
    assert!(index.replace_message(&doc, std::slice::from_ref(&embedding), || false)?);
    assert_eq!(
        raw.query_row("SELECT count(*) FROM indexed_message", [], |row| row
            .get::<_, i64>(0))?,
        3
    );
    assert_eq!(
        index
            .search(&fixture.archive, &filter, &embedding, 1, || false)?
            .len(),
        1
    );
    Ok(())
}

#[test]
fn refuses_unknown_or_newer_databases_and_uses_private_files() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let data = temp.path().join("private");
    let index = SemanticIndex::open(&data)?;
    assert_eq!(fs::metadata(&data)?.permissions().mode() & 0o777, 0o700);
    for file in fs::read_dir(&data)? {
        assert_eq!(file?.metadata()?.permissions().mode() & 0o777, 0o600);
    }
    drop(index);
    let index_path = data.join("semantic.sqlite3");
    let db = Connection::open(&index_path)?;
    db.pragma_update(None, "user_version", 2)?;
    drop(db);
    let before = fs::read(&index_path)?;
    assert!(SemanticIndex::open(&data).is_err());
    assert_eq!(fs::read(index_path)?, before);

    let other = temp.path().join("unknown");
    fs::create_dir(&other)?;
    let path = other.join("semantic.sqlite3");
    File::options()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)?;
    let db = Connection::open(&path)?;
    db.execute_batch("CREATE TABLE unknown(value TEXT); INSERT INTO unknown VALUES ('keep');")?;
    drop(db);
    let before = fs::read(&path)?;
    assert!(SemanticIndex::open(&other).is_err());
    assert_eq!(fs::read(&path)?, before);
    Ok(())
}

#[test]
fn first_write_creates_private_sidecars_and_reopen_rejects_public_ones() -> Result<()> {
    let fixture = collect_claude(&["first synthetic message", "second synthetic message"])?;
    fs::set_permissions(&fixture.data, fs::Permissions::from_mode(0o755))?;
    let docs = documents(&fixture.archive)?;
    let mut index = SemanticIndex::open(&fixture.data)?;
    assert!(index.replace_message(&docs[0], &[vector(1.0, 0.0)], || false)?);

    for name in ["semantic.sqlite3-wal", "semantic.sqlite3-shm"] {
        let sidecar = fixture.data.join(name);
        assert_eq!(fs::metadata(&sidecar)?.permissions().mode() & 0o777, 0o600);
        // Keep the first connection open so SQLite leaves the live sidecars in place.
        fs::set_permissions(&sidecar, fs::Permissions::from_mode(0o644))?;
        assert!(
            SemanticIndex::open(&fixture.data).is_err(),
            "accepted public {name}"
        );
        assert_eq!(fs::metadata(&sidecar)?.permissions().mode() & 0o777, 0o644);
        fs::set_permissions(&sidecar, fs::Permissions::from_mode(0o600))?;
    }

    let mut reopened = SemanticIndex::open(&fixture.data)?;
    assert!(reopened.is_current(&docs[0])?);
    assert!(reopened.replace_message(&docs[1], &[vector(0.0, 1.0)], || false)?);
    Ok(())
}

#[test]
fn refuses_nonregular_and_symlinked_sidecars_before_opening_sqlite() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let data = temp.path();
    drop(SemanticIndex::open(data)?);
    let journal = data.join("semantic.sqlite3-journal");
    fs::create_dir(&journal)?;
    assert!(SemanticIndex::open(data).is_err());
    assert!(journal.is_dir());
    fs::remove_dir(&journal)?;
    symlink(data.join("missing-target"), &journal)?;
    assert!(SemanticIndex::open(data).is_err());
    assert!(journal.symlink_metadata()?.is_symlink());
    Ok(())
}
