use std::{os::unix::fs::PermissionsExt, process::Stdio};

use super::*;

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
