use std::{
    io::{BufRead, BufReader, Write},
    net::{Ipv4Addr, TcpListener},
    thread::{self, JoinHandle},
};

use crate::{Provider, semantic::SemanticHit};

use super::*;

fn request(model: EvidenceModel) -> EvidenceRequest {
    let session = Session {
        id: "local-synthetic-session".into(),
        provider: Provider::Claude,
        native_id: "synthetic".into(),
        title: "private local title".into(),
        project: Some("/synthetic/checkout".into()),
        started_at: None,
        updated_at: None,
        message_count: 2,
        conflict: false,
    };
    let candidates = (0..2)
        .map(|sequence| {
            let excerpt = "😀".repeat(1400);
            EvidenceCandidate::from(&SemanticHit {
                session: session.clone(),
                message_id: format!("synthetic-message-{sequence}"),
                sequence,
                role: "assistant".into(),
                timestamp: Some("2026-11-30".into()),
                byte_range: 500..500 + excerpt.len(),
                excerpt,
                score: 1.0,
            })
        })
        .collect();
    EvidenceRequest {
        model,
        query: "What was chosen?".into(),
        candidates,
        credential_file: None,
    }
}

#[test]
fn transmitted_candidate_comparison_uses_encoded_fields_and_limits() {
    let mut original = request(EvidenceModel::Decision).candidates.remove(0);
    original.session.project = Some(format!("{}a", "한".repeat(512)));
    let mut changed = original.clone();
    changed.session.title = "Extended session metadata".into();
    changed.session.message_count += 1;
    changed.session.project = Some(format!("{}b", "한".repeat(512)));
    assert!(original.has_same_transmitted_content(&changed));
    changed.session.project = Some(format!("{}b", "한".repeat(511)));
    assert!(!original.has_same_transmitted_content(&changed));
    changed.session.project = original.session.project.clone();
    changed.excerpt.push('a');
    assert!(!original.has_same_transmitted_content(&changed));
}

fn decisions() -> Value {
    json!({ "answers": {
        "answerable": { "type": "noul", "confidence": 0.82, "noul": 0.1 },
        "query_kind": { "type": "choice", "confidence": 0.8, "choice": "unresolved" },
        "score_0": { "type": "score", "confidence": 0.9, "score": 1.7 },
        "kind_0": { "type": "choice", "confidence": 0.9, "choice": "proposal" },
        "score_1": { "type": "score", "confidence": 0.9, "score": 2.7 },
        "kind_1": { "type": "choice", "confidence": 0.9, "choice": "superseded" },
    }})
}

fn flash(rows: Value, reason: &str) -> Value {
    let text = json!({ "answerable": true, "kind": "decision", "candidates": rows }).to_string();
    let (left, right) = text.split_at(15);
    json!({"candidates": [{
        "finishReason": reason,
        "content": {"parts": [
            {"thought": true, "text": "ignored internal response"},
            {"text": left},
            {"text": right},
        ]}
    }]})
}

fn mock(status: &str, headers: &str, response: String) -> (String, JoinHandle<Value>) {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let reply = format!(
        "HTTP/1.1 {status}\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n{response}",
        response.len()
    );
    let server = thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        socket
            .set_write_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let mut reader = BufReader::new(&mut socket);
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        assert_eq!(line, "POST / HTTP/1.1\r\n");
        let mut length = None;
        let mut credentials = 0;
        loop {
            line.clear();
            reader.read_line(&mut line).unwrap();
            if line.trim().is_empty() {
                break;
            }
            let (name, value) = line.split_once(':').unwrap();
            if name.eq_ignore_ascii_case("content-length") {
                length = Some(value.trim().parse::<usize>().unwrap());
            } else if name.eq_ignore_ascii_case("x-goog-api-key") {
                assert_eq!(value.trim(), "synthetic-test-key");
                credentials += 1;
            }
        }
        assert_eq!(credentials, 1);
        let mut body = vec![0; length.unwrap()];
        reader.read_exact(&mut body).unwrap();
        socket.write_all(reply.as_bytes()).unwrap();
        serde_json::from_slice(&body).unwrap()
    });
    (endpoint, server)
}

#[tokio::test]
async fn both_models_send_the_verified_contract_over_one_post() {
    let client = http::client(Duration::from_secs(3)).build().unwrap();
    for model in [EvidenceModel::Decision, EvidenceModel::FlashLite] {
        let request = request(model);
        let ids = validate_input(&request).unwrap();
        let reply = match model {
            EvidenceModel::Decision => decisions(),
            EvidenceModel::FlashLite => flash(
                json!([
                    {"id": ids[1], "score": 2, "kind": "irrelevant"},
                    {"id": ids[0], "score": 3, "kind": "decision"},
                ]),
                "STOP",
            ),
        };
        let (endpoint, server) = mock("200 OK", "", reply.to_string());
        let response = send(
            &client,
            &endpoint,
            key_header("synthetic-test-key").unwrap(),
            &request_payload(&request, &ids),
        )
        .await
        .unwrap();
        let received = server.join().unwrap();
        let judgment = parse_response(model, &response, &ids).unwrap();
        assert_eq!(
            judgment
                .candidates
                .iter()
                .map(|row| row.id.as_str())
                .collect::<Vec<_>>(),
            ids
        );

        let data = match model {
            EvidenceModel::Decision => {
                assert!(!judgment.answerable);
                assert_eq!(judgment.kind, EvidenceKind::Unresolved);
                assert_eq!(received["model"], "gemini-decision-1");
                assert_eq!(received["questions"].as_object().unwrap().len(), 6);
                assert_eq!(received["questions"]["score_1"]["type"], "score");
                assert!(
                    received["questions"]["kind_0"]["instructions"]
                        .as_str()
                        .unwrap()
                        .contains(ids[0])
                );
                &received["input"]
            }
            EvidenceModel::FlashLite => {
                assert!(judgment.answerable);
                assert_eq!(judgment.candidates[0].score, 3.0);
                assert_eq!(
                    received["generationConfig"]["responseMimeType"],
                    "application/json"
                );
                assert_eq!(
                    received["generationConfig"]["responseJsonSchema"]["additionalProperties"],
                    false
                );
                &received["contents"][0]["parts"][0]["text"]
            }
        };
        let input: Value = serde_json::from_str(data.as_str().unwrap()).unwrap();
        assert_eq!(input["query"], "What was chosen?");
        for (index, doc) in input["documents"].as_array().unwrap().iter().enumerate() {
            assert_eq!(doc["id"], ids[index]);
            assert_eq!(doc["date"], "2026-11-30");
            assert_eq!(doc["provider"], "claude");
            assert_eq!(doc["project"], "/synthetic/checkout");
            assert_eq!(doc["role"], "assistant");
            let text = doc["text"].as_str().unwrap();
            assert_eq!(text.chars().count(), 1200);
            assert_eq!(request.candidates[index].byte_range, 500..500 + text.len());
            assert_eq!(doc.as_object().unwrap().len(), 6);
        }
    }
}

#[test]
fn decision_rejects_duplicate_missing_foreign_and_malformed_keyed_answers() {
    let raw = decisions().to_string();
    let mut cases = vec![raw.replacen(
        "\"answers\":{",
        "\"answers\":{\"kind_0\":{\"type\":\"choice\",\"confidence\":0.5,\"choice\":\"decision\"},",
        1,
    )];
    let mut missing = decisions();
    missing["answers"].as_object_mut().unwrap().remove("kind_0");
    cases.push(missing.to_string());
    cases.push(raw.replace("kind_0", "foreign"));
    cases.push(raw.replace("\"type\":\"score\"", "\"type\":\"choice\""));
    cases.push(raw.replace("\"noul\":0.1", "\"noul\":-0.1"));
    cases.push(raw.replace("\"score\":1.7", "\"score\":3.1"));
    cases.push(raw.replace("\"confidence\":0.9", "\"confidence\":1.1"));
    for invalid in cases {
        assert!(matches!(
            parse_response(EvidenceModel::Decision, invalid.as_bytes(), &["one", "two"]),
            Err(SearchError::CloudResponse)
        ));
    }
}

#[test]
fn flash_rejects_duplicate_missing_foreign_and_malformed_candidate_judgments() {
    let row = json!({"id": "one", "score": 3, "kind": "decision"});
    let second = json!({"id": "two", "score": 0, "kind": "irrelevant"});
    let cases = [
        flash(json!([row]), "STOP"),
        flash(json!([row, row]), "STOP"),
        flash(
            json!([row, {"id": "foreign", "score": 3, "kind": "decision"}]),
            "STOP",
        ),
        flash(
            json!([row, {"id": "two", "score": "3", "kind": "decision"}]),
            "STOP",
        ),
        flash(
            json!([row, {"id": "two", "score": -0.5, "kind": "decision"}]),
            "STOP",
        ),
        flash(
            json!([row, {"id": "two", "score": 3, "kind": "unseen"}]),
            "STOP",
        ),
        flash(json!([row, second]), "MAX_TOKENS"),
    ];
    for invalid in cases {
        assert!(matches!(
            parse_response(
                EvidenceModel::FlashLite,
                invalid.to_string().as_bytes(),
                &["one", "two"]
            ),
            Err(SearchError::CloudResponse)
        ));
    }
}

#[tokio::test]
async fn errors_exclude_responses_keys_and_redirect_targets() {
    let client = http::client(Duration::from_secs(3)).build().unwrap();
    for (status, headers, body, expected) in [
        (
            "401 Unauthorized",
            "",
            "synthetic-test-key and private passage".to_owned(),
            SearchError::CloudHttp(401),
        ),
        (
            "307 Temporary Redirect",
            "Location: http://127.0.0.1:9/synthetic-test-key\r\n",
            "private passage".to_owned(),
            SearchError::CloudHttp(307),
        ),
        (
            "200 OK",
            "",
            "x".repeat(RESPONSE_LIMIT + 1),
            SearchError::CloudResponse,
        ),
    ] {
        let (endpoint, server) = mock(status, headers, body);
        let error = send(
            &client,
            &endpoint,
            key_header("synthetic-test-key").unwrap(),
            &json!({}),
        )
        .await
        .unwrap_err();
        assert_eq!(error, expected);
        let message = format!("{error:?}: {error}");
        assert!(!message.contains("synthetic-test-key"));
        assert!(!message.contains("private passage"));
        assert!(!message.contains(&endpoint));
        server.join().unwrap();
    }
}

#[test]
fn dotenv_reads_only_the_literal_allowlisted_assignment() {
    assert_eq!(
        parse_dotenv("OTHER_KEY='ignore'\n export\tGEMINI_API_KEY = 'fake-key_1' # comment")
            .unwrap(),
        Some("fake-key_1")
    );
    assert_eq!(
        parse_dotenv("\u{feff}GEMINI_API_KEY = \"fake-key-2\"\r\n").unwrap(),
        Some("fake-key-2")
    );
    assert_eq!(
        parse_dotenv("GEMINI_API_KEY = fake-key-3 # comment").unwrap(),
        Some("fake-key-3")
    );
    assert_eq!(
        parse_dotenv("# GEMINI_API_KEY=ignored\nGOOGLE_API_KEY=ignored").unwrap(),
        None
    );
    assert_eq!(
        parse_dotenv("GEMINI_API_KEY=first\nGEMINI_API_KEY=second"),
        Err(SearchError::CredentialFile)
    );
    assert_eq!(
        parse_dotenv("GEMINI_API_KEY=\"unterminated"),
        Err(SearchError::CredentialFile)
    );
    assert_eq!(
        parse_dotenv("GEMINI_API_KEY=\"first\" + tail"),
        Err(SearchError::CredentialFile)
    );
    let shell = parse_dotenv("GEMINI_API_KEY=$(printf malicious)")
        .unwrap()
        .unwrap();
    assert_eq!(
        key_header(shell).unwrap_err(),
        SearchError::CredentialMissing
    );
    let opaque = key_header("fake.opaque-key_1").unwrap();
    assert!(opaque.is_sensitive());
    assert_eq!(
        key_header("fake\r\nheader:injected").unwrap_err(),
        SearchError::CredentialMissing
    );
}
