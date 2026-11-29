use std::{fs, sync::mpsc};

use serde_json::json;

use crate::{Provider, semantic::EMBEDDING_DIMENSIONS};

use super::*;

fn append_fixture(path: &Path, bodies: &[&str]) {
    let mut text = String::new();
    for body in bodies {
        let line = json!({
            "type": "user",
            "sessionId": "synthetic",
            "cwd": "/synthetic/index-resume",
            "message": {
                "role": "user",
                "content": [{ "type": "text", "text": body }],
            }
        });
        text.push_str(&line.to_string());
        text.push('\n');
    }
    fs::write(path, text).unwrap();
}

struct FakeEmbedder {
    calls: usize,
    cancel_at: Option<usize>,
    on_first: Option<Box<dyn FnOnce()>>,
}

impl Embedder for FakeEmbedder {
    async fn vector(
        &mut self,
        prefix: &str,
        text: &str,
        cancellation: &Cancellation,
        _: &mut JobEvents<'_>,
    ) -> Result<Vec<f32>, SearchError> {
        assert_eq!(prefix, DOCUMENT_PREFIX);
        assert!(text.len() <= MAX_CHUNK_BYTES);
        self.calls += 1;
        if let Some(append) = self.on_first.take() {
            append();
        }
        if self.cancel_at == Some(self.calls) {
            cancellation.cancel();
        }
        Ok(vec![1.0; EMBEDDING_DIMENSIONS])
    }
}

async fn index(
    archive: &Archive,
    data_dir: &Path,
    embedder: &mut FakeEmbedder,
) -> Result<Answer, SearchError> {
    let mut index = SemanticIndex::open(data_dir).unwrap();
    let (sender, _) = mpsc::channel();
    let events = Events {
        sender,
        repaint: Box::new(|| {}),
    };
    let ticket = Ticket {
        generation: 1,
        kind: super::super::JobKind::Index,
        cancel: Arc::new(Cancellation::default()),
    };
    let mut state = ModelState {
        available: false,
        process_id: None,
    };
    let mut reporter = JobEvents {
        events: &events,
        ticket: &ticket,
        state: &mut state,
        last_progress: None,
    };
    index_messages(archive, &mut index, embedder, &ticket.cancel, &mut reporter).await
}

#[tokio::test]
async fn cancellation_commits_prior_messages_and_restart_skips_them() {
    let fixture = tempfile::tempdir().unwrap();
    let data = fixture.path().join("data");
    let sources = fixture.path().join("sources");
    fs::create_dir(&sources).unwrap();
    let path = sources.join("synthetic.jsonl");
    let long = "다시 시작할 두 번째 메시지 ".repeat(150);
    append_fixture(&path, &["first synthetic message", &long]);
    let mut archive = Archive::open(&data).unwrap();
    let source = archive.add_source(Provider::Claude, &sources).unwrap();
    assert_eq!(archive.collect(source, false).unwrap().messages_added, 2);

    let mut fake = FakeEmbedder {
        calls: 0,
        cancel_at: Some(2),
        on_first: None,
    };
    assert!(matches!(
        index(&archive, &data, &mut fake).await,
        Err(SearchError::Cancelled)
    ));
    let index_db = SemanticIndex::open(&data).unwrap();
    let status = index_db
        .status(&archive, &SessionFilter::default(), || false)
        .unwrap();
    assert_eq!(status.indexed_messages, 1);
    assert_eq!(status.indexed_chunks, 1);
    drop(index_db);

    fake.calls = 0;
    fake.cancel_at = None;
    let Answer::Indexed { added, status } = index(&archive, &data, &mut fake).await.unwrap() else {
        panic!("expected indexing result");
    };
    assert_eq!(added, 1);
    assert_eq!(status.indexed_messages, 2);
    assert_eq!(fake.calls, chunks(&long).count());

    fake.calls = 0;
    let Answer::Indexed { added: 0, .. } = index(&archive, &data, &mut fake).await.unwrap() else {
        panic!("expected no message to be indexed");
    };
    assert_eq!(fake.calls, 0);
}

#[tokio::test]
async fn new_archive_rows_wait_for_the_next_requested_index_run() {
    let fixture = tempfile::tempdir().unwrap();
    let data = fixture.path().join("data");
    let sources = fixture.path().join("sources");
    fs::create_dir(&sources).unwrap();
    let path = sources.join("synthetic.jsonl");
    append_fixture(&path, &["original"]);
    let mut archive = Archive::open(&data).unwrap();
    let source = archive.add_source(Provider::Claude, &sources).unwrap();
    assert_eq!(archive.collect(source, false).unwrap().messages_added, 1);

    let reader = Archive::open_read_only(&data).unwrap();
    let mut fake = FakeEmbedder {
        calls: 0,
        cancel_at: None,
        on_first: Some(Box::new(move || {
            append_fixture(&path, &["original", "appended during inference"]);
            assert_eq!(archive.collect(source, false).unwrap().messages_added, 1);
        })),
    };
    let Answer::Indexed { added, status } = index(&reader, &data, &mut fake).await.unwrap() else {
        panic!("expected indexing result");
    };
    assert_eq!(added, 1);
    assert_eq!(status.pending_messages(), 1);
    assert_eq!(fake.calls, 1);
}
