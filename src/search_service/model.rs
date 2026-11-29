use std::{
    fs::{self, File, Metadata},
    io::{self, Read, Write},
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

use http_body_util::{BodyExt, Full, Limited};
use hyper::{Method, Request, body::Bytes, header};
use hyper_util::rt::TokioIo;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use tempfile::{NamedTempFile, TempDir};
use tokio::net::UnixStream;

use crate::semantic::{EMBEDDING_DIMENSIONS, MODEL_IDENTITY, MODEL_SHA256};

use super::{Cancellation, ModelState, Progress, SearchConfig, SearchError, http};

#[cfg(test)]
mod tests;

const MODEL_URL: &str = "https://huggingface.co/ggml-org/embeddinggemma-2-GGUF/resolve/6ea3e3a309d12a4779cfda98b8c19800d2d5da71/embeddinggemma-2-Q8_0.gguf";
const MODEL_BYTES: u64 = 309_855_456;
const MODEL_FILENAME: &str = "embeddinggemma-2-Q8_0.gguf";
const RUNTIME_DIR: &str = "llama-b12774";
const SOCKET_NAME: &str = "llama.sock";
const STARTUP_TIMEOUT: Duration = Duration::from_secs(25);
const EMBEDDING_TIMEOUT: Duration = Duration::from_secs(20);
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(600);

#[derive(Clone, Default)]
pub(super) struct Processes(Arc<Mutex<Option<Child>>>);

impl Processes {
    fn spawn(
        &self,
        command: &mut Command,
        cancellation: &Cancellation,
    ) -> Result<Process, SearchError> {
        cancellation.check()?;
        let child = command
            .spawn()
            .map_err(|_| SearchError::RuntimeUnavailable)?;
        let mut slot = self.0.lock().unwrap();
        if cancellation.is_cancelled() {
            drop(slot);
            terminate(child);
            return Err(SearchError::Cancelled);
        }
        let id = child.id();
        debug_assert!(slot.is_none());
        *slot = Some(child);
        Ok(Process {
            owner: self.clone(),
            id,
        })
    }

    pub(super) fn stop(&self) {
        let child = self.0.lock().unwrap().take();
        if let Some(child) = child {
            terminate(child);
        }
    }
}

struct Process {
    owner: Processes,
    id: u32,
}

impl Process {
    fn is_running(&self) -> bool {
        self.owner
            .0
            .lock()
            .unwrap()
            .as_mut()
            .is_some_and(|child| child.id() == self.id && matches!(child.try_wait(), Ok(None)))
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        let child = {
            let mut slot = self.owner.0.lock().unwrap();
            if slot.as_ref().is_some_and(|child| child.id() == self.id) {
                slot.take()
            } else {
                None
            }
        };
        if let Some(child) = child {
            terminate(child);
        }
    }
}

fn terminate(mut child: Child) {
    if matches!(child.try_wait(), Ok(Some(_))) {
        return;
    }
    let _ = child.kill();
    let deadline = Instant::now() + Duration::from_millis(100);
    while Instant::now() < deadline {
        if matches!(child.try_wait(), Ok(Some(_))) {
            return;
        }
        thread::sleep(Duration::from_millis(5));
    }
    let _ = thread::Builder::new()
        .name("embedding-reaper".to_owned())
        .spawn(move || {
            let _ = child.wait();
        });
}

fn bundled_runtime() -> Option<PathBuf> {
    Some(
        std::env::current_exe()
            .ok()?
            .parent()?
            .parent()?
            .join("Resources")
            .join(RUNTIME_DIR)
            .join("llama-server"),
    )
}

struct Instance {
    process: Process,
    socket_dir: TempDir,
    key: String,
}

impl Instance {
    async fn launch(
        path: &Path,
        model_path: &Path,
        processes: &Processes,
        cancellation: &Cancellation,
        deadline: Duration,
    ) -> Result<Self, SearchError> {
        let runtime = fs::canonicalize(path).map_err(|_| SearchError::RuntimeUnavailable)?;
        let model = fs::canonicalize(model_path).map_err(|_| SearchError::ModelFile)?;
        let mut random = [0u8; 32];
        getrandom::fill(&mut random).map_err(|_| SearchError::ModelStartup)?;
        let key: String = random
            .into_iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        let socket_dir = socket_directory().map_err(|_| SearchError::ModelStartup)?;
        let mut command = Command::new(runtime);
        command
            .env_clear()
            .env("LLAMA_API_KEY", &key)
            .arg("-m")
            .arg(model)
            .arg("--host")
            .arg(socket_dir.path().join(SOCKET_NAME))
            .args([
                "--embedding",
                "--no-webui",
                "--log-disable",
                "-np",
                "1",
                "-c",
                "4096",
                "-b",
                "4096",
                "-ub",
                "4096",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let process = processes.spawn(&mut command, cancellation)?;
        let instance = Self {
            process,
            socket_dir,
            key,
        };
        tokio::time::timeout(deadline, instance.await_health())
            .await
            .map_err(|_| SearchError::ModelStartup)??;
        Ok(instance)
    }

    async fn await_health(&self) -> Result<(), SearchError> {
        #[derive(Deserialize)]
        struct Health {
            status: String,
        }
        loop {
            if !self.process.is_running() {
                return Err(SearchError::ModelStartup);
            }
            let request = request_builder()
                .uri("/health")
                .body(Full::new(Bytes::new()))
                .map_err(|_| SearchError::ModelStartup)?;
            let response =
                tokio::time::timeout(Duration::from_millis(400), self.exchange(request, 1024))
                    .await;
            if let Ok(Some(body)) = response
                && serde_json::from_slice::<Health>(&body).is_ok_and(|health| health.status == "ok")
                && self.process.is_running()
            {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(75)).await;
        }
    }

    async fn exchange(&self, request: Request<Full<Bytes>>, limit: usize) -> Option<Bytes> {
        let stream = UnixStream::connect(self.socket_dir.path().join(SOCKET_NAME))
            .await
            .ok()?;
        let peer_pid = u32::try_from(stream.peer_cred().ok()?.pid()?).ok()?;
        if peer_pid != self.process.id || !self.process.is_running() {
            return None;
        }
        let (mut sender, connection) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
            .await
            .ok()?;
        let read = async {
            let response = sender.send_request(request).await.ok()?;
            if !response.status().is_success() {
                return None;
            }
            let limited = Limited::new(response.into_body(), limit);
            Some(limited.collect().await.ok()?.to_bytes())
        };
        tokio::pin!(connection, read);
        tokio::select! {
            result = &mut read => result,
            result = &mut connection => {
                result.ok()?;
                read.await
            }
        }
    }

    async fn embed(&self, text: String) -> Result<Vec<f32>, SearchError> {
        #[derive(Deserialize)]
        struct Row {
            index: usize,
            embedding: Vec<f32>,
        }

        #[derive(Deserialize)]
        struct Embeddings {
            data: [Row; 1],
            #[serde(default)]
            truncated: bool,
            error: Option<serde_json::Value>,
        }

        let payload = serde_json::json!({
            "model": MODEL_IDENTITY,
            "input": [text],
            "encoding_format": "float"
        })
        .to_string();
        let mut auth = header::HeaderValue::from_str(&format!("Bearer {}", self.key))
            .map_err(|_| SearchError::Embedding)?;
        auth.set_sensitive(true);
        let request = request_builder()
            .method(Method::POST)
            .uri("/v1/embeddings")
            .header(header::AUTHORIZATION, auth)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Full::new(Bytes::from(payload)))
            .map_err(|_| SearchError::Embedding)?;
        let body = tokio::time::timeout(EMBEDDING_TIMEOUT, self.exchange(request, 65_536))
            .await
            .map_err(|_| SearchError::Embedding)?
            .ok_or(SearchError::Embedding)?;
        let Embeddings {
            data: [row],
            truncated,
            error,
        } = serde_json::from_slice(&body).map_err(|_| SearchError::Embedding)?;
        let valid = !truncated
            && error.is_none()
            && row.index == 0
            && row.embedding.len() == EMBEDDING_DIMENSIONS
            && row.embedding.iter().all(|value| value.is_finite())
            && row.embedding.iter().any(|&value| value != 0.0);
        if !valid {
            return Err(SearchError::Embedding);
        }
        Ok(row.embedding)
    }
}

fn request_builder() -> hyper::http::request::Builder {
    Request::builder()
        .header(header::HOST, "localhost")
        .header(header::CONNECTION, "close")
}

fn socket_directory() -> io::Result<TempDir> {
    tempfile::Builder::new()
        .prefix("my-memory-")
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir_in("/tmp")
}

#[derive(Clone, PartialEq, Eq)]
struct FileStamp {
    device: u64,
    inode: u64,
    size: u64,
    modified: (i64, i64),
    changed: (i64, i64),
}

impl FileStamp {
    fn from_metadata(metadata: Metadata) -> Result<Self, SearchError> {
        if !metadata.is_file() {
            return Err(SearchError::ModelFile);
        }
        if metadata.len() != MODEL_BYTES {
            return Err(SearchError::ModelIntegrity);
        }
        Ok(Self {
            device: metadata.dev(),
            inode: metadata.ino(),
            size: metadata.len(),
            modified: (metadata.mtime(), metadata.mtime_nsec()),
            changed: (metadata.ctime(), metadata.ctime_nsec()),
        })
    }

    fn at_path(path: &Path) -> Result<Self, SearchError> {
        let metadata = fs::metadata(path).map_err(|error| {
            if error.kind() == io::ErrorKind::NotFound {
                SearchError::ModelMissing
            } else {
                SearchError::ModelFile
            }
        })?;
        Self::from_metadata(metadata)
    }
}

fn hash_matches(hash: Sha256) -> bool {
    format!("{:x}", hash.finalize()) == MODEL_SHA256
}

pub(super) struct Engine {
    runtime_path: Option<PathBuf>,
    model_path: PathBuf,
    explicit_model: bool,
    stamp: Option<FileStamp>,
    processes: Processes,
    instance: Option<Instance>,
    last_activity: Option<tokio::time::Instant>,
    embedding_in_flight: bool,
}

impl Engine {
    pub(super) fn new(config: &SearchConfig, processes: Processes) -> Self {
        Self {
            runtime_path: config.runtime_path.clone().or_else(bundled_runtime),
            model_path: config
                .model_path
                .clone()
                .unwrap_or_else(|| config.data_dir.join("models").join(MODEL_FILENAME)),
            explicit_model: config.model_path.is_some(),
            stamp: None,
            processes,
            instance: None,
            last_activity: None,
            embedding_in_flight: false,
        }
    }

    pub(super) fn state(&self) -> ModelState {
        ModelState {
            available: self.model_path.is_file(),
            process_id: self.instance.as_ref().map(|instance| instance.process.id),
        }
    }

    pub(super) fn idle_deadline(&self, timeout: Duration) -> Option<tokio::time::Instant> {
        self.last_activity.map(|last| last + timeout)
    }

    pub(super) fn unload(&mut self) {
        self.instance = None;
        self.last_activity = None;
        self.embedding_in_flight = false;
    }

    pub(super) fn clear_interrupted_embedding(&mut self) {
        if self.embedding_in_flight {
            self.unload();
        }
    }

    fn verify(
        &mut self,
        cancellation: &Cancellation,
        progress: &mut impl FnMut(Progress),
    ) -> Result<(), SearchError> {
        cancellation.check()?;
        let expected = FileStamp::at_path(&self.model_path)?;
        if self.stamp.as_ref() == Some(&expected) {
            return Ok(());
        }

        self.unload();
        self.stamp = None;
        let fd = rustix::fs::open(
            &self.model_path,
            rustix::fs::OFlags::RDONLY | rustix::fs::OFlags::NONBLOCK | rustix::fs::OFlags::CLOEXEC,
            rustix::fs::Mode::empty(),
        )
        .map_err(|_| SearchError::ModelFile)?;
        let mut file = File::from(fd);
        if FileStamp::from_metadata(file.metadata().map_err(|_| SearchError::ModelFile)?)?
            != expected
        {
            return Err(SearchError::ModelIntegrity);
        }
        let mut buffer = vec![0; 256 * 1024];
        let mut bytes = 0u64;
        let mut hash = Sha256::new();
        progress(Progress::VerifyingModel {
            bytes,
            total: MODEL_BYTES,
        });
        loop {
            cancellation.check()?;
            let read = file.read(&mut buffer).map_err(|_| SearchError::ModelFile)?;
            if read == 0 {
                break;
            }
            bytes += read as u64;
            if bytes > MODEL_BYTES {
                return Err(SearchError::ModelIntegrity);
            }
            hash.update(&buffer[..read]);
            progress(Progress::VerifyingModel {
                bytes,
                total: MODEL_BYTES,
            });
        }
        if bytes != MODEL_BYTES
            || !hash_matches(hash)
            || FileStamp::at_path(&self.model_path)? != expected
        {
            return Err(SearchError::ModelIntegrity);
        }
        cancellation.check()?;
        self.stamp = Some(expected);
        Ok(())
    }

    pub(super) async fn prepare(
        &mut self,
        cancellation: &Cancellation,
        mut progress: impl FnMut(Progress),
    ) -> Result<(), SearchError> {
        match self.verify(cancellation, &mut progress) {
            Err(SearchError::ModelMissing) if !self.explicit_model => {}
            result => return result,
        }
        self.download(cancellation, &mut progress).await?;
        Ok(())
    }

    async fn download(
        &mut self,
        cancellation: &Cancellation,
        progress: &mut impl FnMut(Progress),
    ) -> Result<(), SearchError> {
        let directory = self.model_path.parent().ok_or(SearchError::ModelFile)?;
        fs::create_dir_all(directory).map_err(|_| SearchError::ModelFile)?;
        let mut temp = NamedTempFile::new_in(directory).map_err(|_| SearchError::ModelFile)?;
        let client = http::client(DOWNLOAD_TIMEOUT)
            .https_only(true)
            .redirect(reqwest::redirect::Policy::custom(|attempt| {
                let url = attempt.url();
                if attempt.previous().len() < 5
                    && url.scheme() == "https"
                    && url.port_or_known_default() == Some(443)
                    && url.username().is_empty()
                    && url.password().is_none()
                    && url.host_str().is_some_and(|host| {
                        host == "huggingface.co"
                            || host.ends_with(".cdn.hf.co")
                            || host == "cas-bridge.xethub.hf.co"
                    })
                {
                    attempt.follow()
                } else {
                    attempt.stop()
                }
            }))
            .build()
            .map_err(|_| SearchError::ModelDownload)?;
        progress(Progress::DownloadingModel {
            bytes: 0,
            total: MODEL_BYTES,
        });
        let mut response = client
            .get(MODEL_URL)
            .send()
            .await
            .map_err(|_| SearchError::ModelDownload)?;
        if response.status() != reqwest::StatusCode::OK {
            return Err(SearchError::ModelDownload);
        }
        if response
            .content_length()
            .is_some_and(|length| length != MODEL_BYTES)
        {
            return Err(SearchError::ModelIntegrity);
        }
        let mut bytes = 0;
        let mut hash = Sha256::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| SearchError::ModelDownload)?
        {
            cancellation.check()?;
            bytes += chunk.len() as u64;
            if bytes > MODEL_BYTES {
                return Err(SearchError::ModelIntegrity);
            }
            hash.update(&chunk);
            temp.write_all(&chunk).map_err(|_| SearchError::ModelFile)?;
            progress(Progress::DownloadingModel {
                bytes,
                total: MODEL_BYTES,
            });
        }
        if bytes != MODEL_BYTES || !hash_matches(hash) {
            return Err(SearchError::ModelIntegrity);
        }
        temp.as_file()
            .sync_all()
            .map_err(|_| SearchError::ModelFile)?;
        cancellation.check()?;
        match temp.persist_noclobber(&self.model_path) {
            Ok(file) => {
                let stamp =
                    FileStamp::from_metadata(file.metadata().map_err(|_| SearchError::ModelFile)?)?;
                if FileStamp::at_path(&self.model_path)? != stamp {
                    return Err(SearchError::ModelIntegrity);
                }
                self.stamp = Some(stamp);
                Ok(())
            }
            Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => {
                self.verify(cancellation, progress)
            }
            Err(_) => Err(SearchError::ModelFile),
        }
    }

    pub(super) async fn ensure_running(
        &mut self,
        cancellation: &Cancellation,
        mut progress: impl FnMut(Progress),
    ) -> Result<(), SearchError> {
        self.verify(cancellation, &mut progress)?;
        if self
            .instance
            .as_ref()
            .is_some_and(|instance| instance.process.is_running())
        {
            return Ok(());
        }
        self.unload();
        let runtime_path = self
            .runtime_path
            .as_ref()
            .ok_or(SearchError::RuntimeUnavailable)?;
        progress(Progress::LoadingModel);
        self.instance = Some(
            Instance::launch(
                runtime_path,
                &self.model_path,
                &self.processes,
                cancellation,
                STARTUP_TIMEOUT,
            )
            .await?,
        );
        self.last_activity = Some(tokio::time::Instant::now());
        Ok(())
    }

    pub(super) async fn embed(
        &mut self,
        prefix: &str,
        text: &str,
    ) -> Result<Vec<f32>, SearchError> {
        let instance = self.instance.as_ref().ok_or(SearchError::ModelStartup)?;
        self.embedding_in_flight = true;
        let result = instance.embed(format!("{prefix}{text}")).await;
        self.embedding_in_flight = false;
        if result.is_ok() {
            self.last_activity = Some(tokio::time::Instant::now());
        } else {
            self.unload();
        }
        result
    }
}
