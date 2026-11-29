use std::{os::unix::fs::PermissionsExt, process::Stdio};

use tokio::{io::AsyncReadExt, net::UnixListener};

use super::*;

#[tokio::test]
async fn unrelated_socket_listener_receives_neither_health_request_nor_embedding() {
    let socket_dir = socket_directory().unwrap();
    assert_eq!(
        socket_dir.path().metadata().unwrap().permissions().mode() & 0o777,
        0o700
    );
    let listener = UnixListener::bind(socket_dir.path().join(SOCKET_NAME)).unwrap();
    let private_path = socket_dir.path().to_owned();
    let owner = Processes::default();
    let process = owner
        .spawn(
            Command::new("/bin/sleep").arg("30"),
            &Cancellation::default(),
        )
        .unwrap();
    let instance = Instance {
        process,
        socket_dir,
        key: "synthetic-secret".to_owned(),
    };
    let health = request_builder()
        .uri("/health")
        .body(Full::new(Bytes::new()))
        .unwrap();

    tokio::time::timeout(Duration::from_secs(2), async {
        let check_listener = async {
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut first_byte = [0];
                assert_eq!(stream.read(&mut first_byte).await.unwrap(), 0);
            }
        };
        let check_model = async {
            assert!(instance.exchange(health, 1024).await.is_none());
            assert_eq!(
                instance.embed("synthetic private content".to_owned()).await,
                Err(SearchError::Embedding),
            );
        };
        tokio::join!(check_listener, check_model);
    })
    .await
    .unwrap();
    drop(instance);
    assert!(!private_path.exists());
}

#[tokio::test]
async fn unhealthy_runtime_is_reaped_after_startup_deadline() {
    let directory = tempfile::tempdir().unwrap();
    let script = directory.path().join("fake-runtime");
    let model = directory.path().join("fake-model");
    fs::write(&model, "").unwrap();
    fs::write(&script, "#!/bin/sh\nexec /bin/sleep 30\n").unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
    let owner = Processes::default();
    let cancel = Cancellation::default();
    let deadline = Duration::from_millis(150);
    let started = tokio::time::Instant::now();
    let (result, pid) = tokio::join!(
        Instance::launch(&script, &model, &owner, &cancel, deadline,),
        async { owner.0.lock().unwrap().as_ref().unwrap().id() }
    );
    assert!(matches!(result, Err(SearchError::ModelStartup)));
    assert!(started.elapsed() >= deadline);
    assert!(owner.0.lock().unwrap().is_none());
    assert!(
        !Command::new("/bin/ps")
            .args(["-p", &pid.to_string(), "-o", "pid="])
            .stdout(Stdio::null())
            .status()
            .unwrap()
            .success()
    );
}

#[test]
fn product_model_constants_match_the_pinned_research_artifact() {
    let lock: serde_json::Value = serde_json::from_str(include_str!(
        "../../../docs/research/search-model-lock.json"
    ))
    .unwrap();
    let artifact = &lock["models"][0];
    assert_eq!(artifact["file"], MODEL_FILENAME);
    assert_eq!(artifact["bytes"], MODEL_BYTES);
    assert_eq!(artifact["sha256"], MODEL_SHA256);
    assert_eq!(artifact["artifact_url"], MODEL_URL);
    assert_eq!(
        RUNTIME_DIR,
        format!("llama-{}", lock["runtime"]["tag"].as_str().unwrap())
    );
}
