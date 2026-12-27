//! OpenAI-compatible embeddings client (D1 decision). Talks to any endpoint
//! exposing `POST {base_url}/embeddings` with the OpenAI request/response
//! shape — OpenAI, vLLM, Ollama, Xinference, 智谱, etc.
//!
//! The default configuration (`local://embedding`) runs a bundled
//! fastembed model in-process; see [`ensure_local_model_cache`] for why the
//! model files are fetched into the HuggingFace cache layout by this crate
//! instead of letting fastembed download them.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use futures_util::StreamExt;
use serde::{Deserialize, Serialize};

use crate::error::DevopsError;

/// Runtime embedding configuration (one_rag_config row).
#[derive(Debug, Clone)]
pub struct EmbeddingConfig {
    pub base_url: String,
    pub api_key: String,
    pub model: String,
}

impl EmbeddingConfig {
    fn validated(&self) -> Result<(), DevopsError> {
        if self.base_url.trim().is_empty() || self.model.trim().is_empty() {
            return Err(DevopsError::BadRequest(
                "RAG embedding endpoint not configured (base_url + model required)".into(),
            ));
        }
        Ok(())
    }

    /// `{base_url}/embeddings`, tolerating a trailing slash.
    fn endpoint(&self) -> String {
        format!("{}/embeddings", self.base_url.trim().trim_end_matches('/'))
    }
}

/// Environment variables that supply the *bundled* embedding endpoint (P3-2).
/// A deployment shipping an embedding container (see `dream-en/deploy`) sets
/// these on the backend so RAG / knowledge bases work with zero admin
/// configuration; an admin who later fills in `one_rag_config` overrides them.
/// The API key is optional — a co-located text-embeddings-inference container
/// needs none.
pub const ENV_EMBEDDING_BASE_URL: &str = "DREAM_EMBEDDING_BASE_URL";
pub const ENV_EMBEDDING_MODEL: &str = "DREAM_EMBEDDING_MODEL";
pub const ENV_EMBEDDING_API_KEY: &str = "DREAM_EMBEDDING_API_KEY";

/// Read the three bundled-embedding env vars (`None` for absent / non-UTF-8).
pub fn env_embedding_config() -> (Option<String>, Option<String>, Option<String>) {
    (
        std::env::var(ENV_EMBEDDING_BASE_URL).ok(),
        std::env::var(ENV_EMBEDDING_MODEL).ok(),
        std::env::var(ENV_EMBEDDING_API_KEY).ok(),
    )
}

// -- Bundled local model cache ---------------------------------------------
//
// fastembed resolves `EmbeddingModel::ParaphraseMLMiniLML12V2Q` to this repo
// and pulls its files through hf-hub. On Windows hosts whose security policy
// makes `CreateSymbolicLinkW` a silent no-op (observed: the call returns
// `Ok` but no link is created), hf-hub 0.5.0's `symlink_or_rename` neither
// links nor falls back to rename, and its `assert!(pointer_path.exists())`
// then **panics** inside the download worker — a fresh install cannot
// initialize the model at all. A pre-seeded cache short-circuits that path:
// `ApiRepo::get` returns the snapshot file without downloading, so no
// symlink is ever attempted.
//
// The layout mirrors hf-hub's exactly:
//   <cache>/models--Qdrant--paraphrase-multilingual-MiniLM-L12-v2-onnx-Q/
//     refs/main                      → commit sha (written last)
//     snapshots/<sha>/<file>         → real file, not a symlink
//
// `refs/main` is written only after every file has landed, so an interrupted
// seed is never mistaken for a complete one.

/// fastembed's repo id for `EmbeddingModel::ParaphraseMLMiniLML12V2Q`.
const LOCAL_MODEL_REPO: &str = "Qdrant/paraphrase-multilingual-MiniLM-L12-v2-onnx-Q";

/// Files fastembed loads for this model.
const LOCAL_MODEL_FILES: &[&str] = &[
    "config.json",
    "model_optimized.onnx",
    "special_tokens_map.json",
    "tokenizer.json",
    "tokenizer_config.json",
];

/// The data dir the bundled model lives under, before fastembed's own
/// `HF_HOME` override. Kept identical to fastembed's resolution order.
fn local_model_data_root() -> PathBuf {
    std::env::var_os("ONE_DATA_DIR")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("LOCALAPPDATA").map(|p| PathBuf::from(p).join("OneWork")))
        .or_else(|| std::env::var_os("HOME").map(|p| PathBuf::from(p).join(".cache/onework")))
        .unwrap_or_else(|| std::env::temp_dir().join("onework"))
}

/// The HuggingFace cache directory fastembed will actually read: `HF_HOME`
/// wins over the bundled default, exactly as `pull_from_hf` resolves it.
fn hf_cache_dir() -> PathBuf {
    std::env::var_os("HF_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| local_model_data_root().join("models/embedding"))
}

/// The HuggingFace endpoint fastembed will use (`HF_ENDPOINT` override).
fn hf_endpoint() -> String {
    std::env::var("HF_ENDPOINT").unwrap_or_else(|_| "https://huggingface.co".to_string())
}

fn local_model_repo_dir(cache_dir: &Path) -> PathBuf {
    cache_dir.join(format!("models--{}", LOCAL_MODEL_REPO.replace('/', "--")))
}

/// Whether the bundled local model is already on disk. Warm-up must never trigger the (network) download.
pub fn local_model_ready() -> bool {
    seeded_snapshot(&local_model_repo_dir(&hf_cache_dir())).is_some()
}

/// The snapshot dir of an already-seeded model, if the cache is complete.
fn seeded_snapshot(repo_dir: &Path) -> Option<PathBuf> {
    let commit = std::fs::read_to_string(repo_dir.join("refs/main")).ok()?;
    let commit = commit.trim();
    if commit.is_empty() {
        return None;
    }
    let snapshot = repo_dir.join("snapshots").join(commit);
    LOCAL_MODEL_FILES
        .iter()
        .all(|file| snapshot.join(file).is_file())
        .then_some(snapshot)
}

#[derive(Deserialize)]
struct ModelApiResponse {
    sha: String,
    #[serde(default)]
    siblings: Vec<ModelApiSibling>,
}

#[derive(Deserialize)]
struct ModelApiSibling {
    rfilename: String,
    #[serde(default)]
    size: Option<u64>,
}

/// Resolve the model's current commit sha and the expected size of each file
/// we need, from the HuggingFace model API.
async fn resolve_model_metadata(client: &reqwest::Client) -> Result<(String, Vec<(String, Option<u64>)>), DevopsError> {
    let url = format!("{}/api/models/{}?blobs=true", hf_endpoint(), LOCAL_MODEL_REPO);
    let response = client
        .get(&url)
        .send()
        .await
        .map_err(|e| DevopsError::Internal(format!("model metadata request failed: {e}")))?;
    if !response.status().is_success() {
        let status = response.status();
        let body = response.text().await.unwrap_or_default();
        return Err(DevopsError::Internal(format!(
            "model metadata endpoint {status}: {body}"
        )));
    }
    let parsed: ModelApiResponse = response
        .json()
        .await
        .map_err(|e| DevopsError::Internal(format!("model metadata parse failed: {e}")))?;
    let sha = parsed.sha.trim().to_string();
    if sha.is_empty() {
        return Err(DevopsError::Internal("model metadata returned an empty commit".into()));
    }
    let sizes: Vec<(String, Option<u64>)> = LOCAL_MODEL_FILES
        .iter()
        .map(|file| {
            let size = parsed
                .siblings
                .iter()
                .find(|s| &s.rfilename == file)
                .and_then(|s| s.size);
            ((*file).to_string(), size)
        })
        .collect();
    Ok((sha, sizes))
}

/// Download one file into `dir` under a pid-unique temp name, verify its size
/// against the API metadata, then atomically rename it into place. A
/// truncated or partial download never lands as a real snapshot file.
async fn download_model_file(
    client: &reqwest::Client,
    sha: &str,
    file: &str,
    expected_size: Option<u64>,
    dir: &Path,
) -> Result<(), DevopsError> {
    let url = format!("{}/{}/resolve/{}/{}", hf_endpoint(), LOCAL_MODEL_REPO, sha, file);
    let response = client
        .get(&url)
        .send()
        .await
        .map_err(|e| DevopsError::Internal(format!("model file {file} request failed: {e}")))?;
    if !response.status().is_success() {
        let status = response.status();
        let body = response.text().await.unwrap_or_default();
        return Err(DevopsError::Internal(format!(
            "model file {file} endpoint {status}: {body}"
        )));
    }
    let temp = dir.join(format!(
        "{file}.{}-{}.tmp",
        std::process::id(),
        UNIQUE_TMP.fetch_add(1, Ordering::Relaxed)
    ));
    let result = async {
        let mut stream = response.bytes_stream();
        let mut file_handle = tokio::fs::File::create(&temp)
            .await
            .map_err(|e| DevopsError::Internal(format!("model file {file} create failed: {e}")))?;
        let mut written: u64 = 0;
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|e| DevopsError::Internal(format!("model file {file} stream failed: {e}")))?;
            written += chunk.len() as u64;
            tokio::io::AsyncWriteExt::write_all(&mut file_handle, &chunk)
                .await
                .map_err(|e| DevopsError::Internal(format!("model file {file} write failed: {e}")))?;
        }
        tokio::io::AsyncWriteExt::flush(&mut file_handle)
            .await
            .map_err(|e| DevopsError::Internal(format!("model file {file} flush failed: {e}")))?;
        if let Some(expected) = expected_size
            && written != expected
        {
            return Err(DevopsError::Internal(format!(
                "model file {file} size mismatch: got {written}, expected {expected}"
            )));
        }
        Ok(written)
    }
    .await;
    match result {
        Ok(_) => {
            tokio::fs::rename(&temp, dir.join(file))
                .await
                .map_err(|e| DevopsError::Internal(format!("model file {file} rename failed: {e}")))?;
            Ok(())
        }
        Err(e) => {
            let _ = tokio::fs::remove_file(&temp).await;
            Err(e)
        }
    }
}

/// Process-unique counter for temp file names.
static UNIQUE_TMP: AtomicUsize = AtomicUsize::new(0);

/// Ensure the bundled local model is present in the HuggingFace cache
/// layout fastembed reads, downloading it ourselves when it is not.
///
/// Called before every local-model initialization; a complete cache costs
/// one `refs/main` read and a handful of `is_file` checks. Seeding is
/// concurrency-safe: every writer lands its file atomically, and `refs/main`
/// — the completeness marker — is written only after all files are present.
async fn ensure_local_model_cache() -> Result<PathBuf, DevopsError> {
    let cache_dir = hf_cache_dir();
    let repo_dir = local_model_repo_dir(&cache_dir);
    if let Some(snapshot) = seeded_snapshot(&repo_dir) {
        return Ok(snapshot);
    }

    let client = reqwest::Client::new();
    let (sha, sizes) = resolve_model_metadata(&client).await?;
    let snapshot = repo_dir.join("snapshots").join(&sha);
    tokio::fs::create_dir_all(&snapshot)
        .await
        .map_err(|e| DevopsError::Internal(format!("model cache create failed: {e}")))?;

    let mut missing: Vec<(&str, Option<u64>)> = Vec::new();
    for (file, size) in &sizes {
        if snapshot.join(file).is_file() {
            continue;
        }
        missing.push((file.as_str(), *size));
    }
    if !missing.is_empty() {
        tracing::info!(
            model = LOCAL_MODEL_REPO,
            commit = %sha,
            files = missing.len(),
            "downloading bundled knowledge embedding model"
        );
        for (file, size) in missing {
            download_model_file(&client, &sha, file, size, &snapshot).await?;
        }
    }

    // Written last: a seed interrupted before this point stays invisible.
    let refs = repo_dir.join("refs");
    tokio::fs::create_dir_all(&refs)
        .await
        .map_err(|e| DevopsError::Internal(format!("model cache refs create failed: {e}")))?;
    let temp = refs.join(format!("main.{}.tmp", std::process::id()));
    tokio::fs::write(&temp, sha.as_bytes())
        .await
        .map_err(|e| DevopsError::Internal(format!("model cache ref write failed: {e}")))?;
    tokio::fs::rename(&temp, refs.join("main"))
        .await
        .map_err(|e| DevopsError::Internal(format!("model cache ref rename failed: {e}")))?;
    Ok(snapshot)
}

/// Resolve the effective embedding config with a clear precedence:
///
/// 1. an explicitly stored `one_rag_config` row (both `base_url` and `model`
///    non-blank) — the admin's own choice always wins;
/// 2. otherwise the deployment default from `env_*` — the bundled container;
/// 3. otherwise the built-in local multilingual embedding model.
///
/// A blank stored row (an admin who cleared the form) must NOT shadow the
/// bundled default, hence the non-blank guard rather than a plain `is_some`.
pub fn resolve_embedding_config(
    stored: Option<(String, String, String)>,
    env_base_url: Option<String>,
    env_model: Option<String>,
    env_api_key: Option<String>,
) -> Option<EmbeddingConfig> {
    if let Some((base_url, api_key, model)) = stored
        && !base_url.trim().is_empty()
        && !model.trim().is_empty()
    {
        return Some(EmbeddingConfig {
            base_url,
            api_key,
            model,
        });
    }
    let Some(base_url) = env_base_url else {
        return Some(EmbeddingConfig {
            base_url: "local://embedding".into(),
            api_key: String::new(),
            model: "paraphrase-multilingual-MiniLM-L12-v2".into(),
        });
    };
    let model = env_model?;
    if base_url.trim().is_empty() || model.trim().is_empty() {
        return None;
    }
    Some(EmbeddingConfig {
        base_url,
        api_key: env_api_key.unwrap_or_default(),
        model,
    })
}

#[derive(Serialize)]
struct EmbeddingRequest<'a> {
    model: &'a str,
    input: &'a [String],
}

#[derive(Deserialize)]
struct EmbeddingResponse {
    data: Vec<EmbeddingDatum>,
}

#[derive(Deserialize)]
struct EmbeddingDatum {
    embedding: Vec<f32>,
}

/// Embed a batch of texts. Returns one vector per input, in order.
pub async fn embed(config: &EmbeddingConfig, inputs: &[String]) -> Result<Vec<Vec<f32>>, DevopsError> {
    config.validated()?;
    if inputs.is_empty() {
        return Ok(vec![]);
    }

    if config.base_url == "local://embedding" {
        // Pre-seed the HuggingFace cache layout ourselves. fastembed's own
        // download path panics on Windows hosts whose security policy turns
        // `CreateSymbolicLinkW` into a silent no-op (see module docs), so a
        // fresh install would otherwise never initialize the model.
        let snapshot = ensure_local_model_cache().await?;
        return embed_local(&snapshot, inputs).await;
    }
    embed_remote(config, inputs).await
}

/// Only use the installed model. Personal memory recall must never follow
/// knowledge-base endpoint settings or initiate a model download.
pub async fn cached_local_similarity(query: &str, notes: &[String]) -> Option<Vec<f32>> {
    let snapshot = seeded_snapshot(&local_model_repo_dir(&hf_cache_dir()))?;
    let inputs: Vec<_> = std::iter::once(query.to_owned()).chain(notes.iter().cloned()).collect();
    let vectors = embed_local(&snapshot, &inputs).await.ok()?;
    let (query, notes) = vectors.split_first()?;
    Some(notes.iter().map(|note| cosine_similarity(query, note)).collect())
}

async fn embed_local(snapshot: &Path, inputs: &[String]) -> Result<Vec<Vec<f32>>, DevopsError> {
    // One engine, one lock. Indexing a large document used to hold it for the whole document (tens of
    // seconds), so every search in the meantime waited out its budget and fell back to keywords. A few chunks
    // per hold lets a search's single query slip in between.
    let mut vectors = Vec::with_capacity(inputs.len());
    for slice in inputs.chunks(LOCAL_LOCK_BATCH) {
        let texts = slice.to_vec();
        let snapshot = snapshot.to_owned();
        let batch = tokio::task::spawn_blocking(move || {
            with_local_engine(&snapshot, |engine| {
                engine
                    .embed(texts, Some(LOCAL_LOCK_BATCH))
                    .map_err(|e| DevopsError::Internal(format!("local embedding inference failed: {e}")))
            })
        })
        .await
        .map_err(|e| DevopsError::Internal(format!("local embedding worker failed: {e}")))??;
        vectors.extend(batch);
    }
    Ok(vectors)
}

/// Chunks embedded per hold of the local engine's lock (see `embed`).
const LOCAL_LOCK_BATCH: usize = 4;

/// Inference threads for the bundled model: `DREAM_LOCAL_EMBEDDING_THREADS`, else a quarter of the cores, between
/// 2 and 4. Indexing runs in the background of a desktop app; it should be quick without making the machine sluggish.
fn local_embedding_threads() -> usize {
    std::env::var("DREAM_LOCAL_EMBEDDING_THREADS")
        .ok()
        .and_then(|value| value.trim().parse::<usize>().ok())
        .filter(|threads| (1..=64).contains(threads))
        .unwrap_or_else(|| {
            std::thread::available_parallelism()
                .map(|n| n.get() / 4)
                .unwrap_or(2)
                .clamp(2, 4)
        })
}

/// Run `work` against the process-wide local engine, initializing it on first use.
fn with_local_engine<R>(
    snapshot: &Path,
    work: impl FnOnce(&mut fastembed::TextEmbedding) -> Result<R, DevopsError>,
) -> Result<R, DevopsError> {
    static ENGINE: std::sync::LazyLock<std::sync::Mutex<Option<fastembed::TextEmbedding>>> =
        std::sync::LazyLock::new(|| std::sync::Mutex::new(None));
    let mut engine = ENGINE
        .lock()
        .map_err(|_| DevopsError::Internal("local embedding engine lock failed".into()))?;
    if engine.is_none() {
        // The ONNX Runtime library is loaded, not linked: a missing or
        // unsupported one must surface as a normal error here (it is
        // recorded on the document), never as a panic inside `ort`.
        crate::onnxruntime::ensure_loaded().map_err(DevopsError::Internal)?;
        let root = local_model_data_root();
        let threads = local_embedding_threads();
        tracing::info!(threads, "initializing local knowledge embedding model");
        // A panic inside fastembed (e.g. a partially seeded cache)
        // must surface as a normal error so the caller records it on
        // the document instead of the worker task dying.
        let init = std::panic::catch_unwind(|| {
            fastembed::TextEmbedding::try_new(
                fastembed::TextInitOptions::new(fastembed::EmbeddingModel::ParaphraseMLMiniLML12V2Q)
                    .with_cache_dir(root.join("models/embedding"))
                    .with_show_download_progress(false)
                    .with_intra_threads(threads),
            )
        });
        *engine = Some(match init {
            Ok(Ok(engine)) => engine,
            Ok(Err(e)) => {
                return Err(DevopsError::Internal(format!(
                    "local embedding model initialization failed: {e} (cache: {})",
                    snapshot.display()
                )));
            }
            Err(_) => {
                return Err(DevopsError::Internal(format!(
                    "local embedding model initialization panicked; the model cache at {} may be \
                     incomplete or corrupted — delete it and retry with network access",
                    snapshot.display()
                )));
            }
        });
    }
    work(engine.as_mut().expect("initialized above"))
}

/// Inputs per request. Providers cap a batch by count (some at 10-25, OpenAI at 2048) or by body size; a large
/// document used to send every chunk in one request and fail outright.
const REMOTE_BATCH: usize = 32;
/// Batches in flight at once for one call.
const REMOTE_CONCURRENCY: usize = 4;

async fn embed_remote(config: &EmbeddingConfig, inputs: &[String]) -> Result<Vec<Vec<f32>>, DevopsError> {
    if inputs.len() <= REMOTE_BATCH {
        return embed_remote_adaptive(config, inputs).await;
    }
    let mut vectors = Vec::with_capacity(inputs.len());
    for group in inputs.chunks(REMOTE_BATCH * REMOTE_CONCURRENCY) {
        let requests: Vec<_> = group
            .chunks(REMOTE_BATCH)
            .map(|batch| embed_remote_adaptive(config, batch))
            .collect();
        for batch in futures_util::future::join_all(requests).await {
            vectors.extend(batch?);
        }
    }
    Ok(vectors)
}

type EmbedFuture<'a> =
    std::pin::Pin<Box<dyn std::future::Future<Output = Result<Vec<Vec<f32>>, DevopsError>> + Send + 'a>>;

/// One request; if the endpoint says the batch is too big, halve it and try again.
fn embed_remote_adaptive<'a>(config: &'a EmbeddingConfig, inputs: &'a [String]) -> EmbedFuture<'a> {
    Box::pin(async move {
        match embed_remote_once(config, inputs).await {
            Ok(vectors) => Ok(vectors),
            Err(RemoteFailure::TooLarge(_)) if inputs.len() > 1 => {
                let (left, right) = inputs.split_at(inputs.len() / 2);
                let mut vectors = embed_remote_adaptive(config, left).await?;
                vectors.extend(embed_remote_adaptive(config, right).await?);
                Ok(vectors)
            }
            Err(RemoteFailure::TooLarge(error) | RemoteFailure::Other(error)) => Err(error),
        }
    })
}

enum RemoteFailure {
    /// The request was refused for its size or batch length; a smaller batch may succeed.
    TooLarge(DevopsError),
    Other(DevopsError),
}

/// How long one request may take. A fixed 30 seconds gave up on the bundled CPU embedding server long before it
/// finished an ordinary batch: it needs about a second and a half per chunk when it has the machine to itself, so
/// 32 chunks take around a minute, and several of them in flight at once each take several times that. Timing
/// out does not cancel the work on the server, so every give-up also left that work running and made the next
/// attempt slower. The allowance therefore grows with the batch; a server that is down is still caught by the
/// 5 second connect timeout.
fn request_timeout(inputs: usize) -> std::time::Duration {
    std::time::Duration::from_secs(60 + 20 * inputs as u64)
}

/// Requests in flight to the embedding server across the whole process. Each document brings `REMOTE_CONCURRENCY`
/// batches and two documents index at once, so without a shared cap eight requests sat at the server together. A
/// CPU-only server does not get faster for it: measured with four 32-chunk requests at once, they finished after
/// 317-478 s, against 52 s for one alone. Waiting here instead keeps that time out of the request, so the timeout
/// measures the server, not the queue.
const EMBED_IN_FLIGHT: usize = 2;
static EMBED_SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(EMBED_IN_FLIGHT);

async fn embed_remote_once(config: &EmbeddingConfig, inputs: &[String]) -> Result<Vec<Vec<f32>>, RemoteFailure> {
    let _slot = EMBED_SLOTS
        .acquire()
        .await
        .expect("the embedding semaphore is never closed");
    static CLIENT: std::sync::LazyLock<reqwest::Client> = std::sync::LazyLock::new(|| {
        reqwest::Client::builder()
            .connect_timeout(std::time::Duration::from_secs(5))
            .build()
            .expect("embedding HTTP client configuration is valid")
    });
    let client = &*CLIENT;
    let mut req = client.post(config.endpoint()).json(&EmbeddingRequest {
        model: config.model.trim(),
        input: inputs,
    });
    let key = config.api_key.trim();
    if !key.is_empty() {
        req = req.bearer_auth(key);
    }
    req = req.timeout(request_timeout(inputs.len()));

    let resp = match req.send().await {
        Ok(resp) => resp,
        Err(e) => {
            // reqwest's own message stops at "error sending request"; the cause (timed out, connection reset,
            // refused) is what an administrator needs, and is recorded on the document.
            let mut reason = e.to_string();
            let mut source = std::error::Error::source(&e);
            while let Some(cause) = source {
                reason.push_str(": ");
                reason.push_str(&cause.to_string());
                source = cause.source();
            }
            let error = DevopsError::Internal(format!("embedding request failed: {reason}"));
            // A server that cuts the connection while we are still sending the body is refusing its size;
            // an unreachable or slow server is not helped by smaller batches.
            return Err(if e.is_connect() || e.is_timeout() {
                RemoteFailure::Other(error)
            } else {
                RemoteFailure::TooLarge(error)
            });
        }
    };
    if !resp.status().is_success() {
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        let error = DevopsError::Internal(format!("embedding endpoint {status}: {body}"));
        return Err(match status.as_u16() {
            400 | 413 | 422 => RemoteFailure::TooLarge(error),
            _ => RemoteFailure::Other(error),
        });
    }

    let parsed: EmbeddingResponse = resp
        .json()
        .await
        .map_err(|e| RemoteFailure::Other(DevopsError::Internal(format!("embedding response parse failed: {e}"))))?;
    if parsed.data.len() != inputs.len() {
        return Err(RemoteFailure::Other(DevopsError::Internal(format!(
            "embedding count mismatch: got {}, expected {}",
            parsed.data.len(),
            inputs.len()
        ))));
    }
    Ok(parsed.data.into_iter().map(|d| d.embedding).collect())
}

/// Pack an f32 vector into a little-endian BLOB for SQLite storage.
pub fn pack_embedding(vec: &[f32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(vec.len() * 4);
    for &v in vec {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out
}

/// Unpack a little-endian BLOB back into an f32 vector.
pub fn unpack_embedding(blob: &[u8]) -> Vec<f32> {
    blob.chunks_exact(4)
        .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
        .collect()
}

/// Cosine similarity; returns 0.0 for zero-magnitude or length-mismatched vectors.
pub fn cosine_similarity(a: &[f32], b: &[f32]) -> f32 {
    if a.len() != b.len() || a.is_empty() {
        return 0.0;
    }
    let mut dot = 0.0f32;
    let mut na = 0.0f32;
    let mut nb = 0.0f32;
    for i in 0..a.len() {
        dot += a[i] * b[i];
        na += a[i] * a[i];
        nb += b[i] * b[i];
    }
    if na == 0.0 || nb == 0.0 {
        return 0.0;
    }
    dot / (na.sqrt() * nb.sqrt())
}

/// Sentence terminators for both Latin and CJK punctuation. A knowledge base
/// holds Chinese and English side by side, so splitting on `.` alone would
/// leave Chinese documents with no sentence boundaries at all.
const SENTENCE_ENDINGS: [char; 8] = ['.', '!', '?', '。', '！', '？', '；', ';'];

/// Split text into overlapping chunks, preferring structural boundaries.
///
/// The previous implementation cut purely on character count, which routinely
/// sliced sentences — and CJK words — in half. A chunk that begins mid-sentence
/// embeds poorly (the vector describes a fragment, not an idea) and reads badly
/// when shown as a citation.
///
/// Strategy, cheapest boundary first:
/// 1. split on blank lines (paragraphs), which are the author's own structure;
/// 2. any paragraph still over `chunk_size` is split on sentence endings;
/// 3. anything still oversized — a minified blob, a long CJK run with no
///    punctuation — falls back to the old fixed-width cut so a pathological
///    input can never produce an unbounded chunk.
///
/// `overlap` characters of the previous chunk are prepended to each subsequent
/// chunk so an answer that straddles a boundary is still retrievable.
/// Chunk size and overlap (characters) for indexing with this embedding endpoint.
///
/// The bundled local model (MiniLM, trained on short sentences) ranks far better on smaller chunks: on a real
/// 130 000-character Chinese corpus with 48 hand-written questions, 350/60 scored hit@5 88% / MRR 0.68 against
/// 77% / 0.60 for 800/100 (hybrid search), with indexing time unchanged. Remote models are left at 800/100 — that
/// evaluation did not cover them, and they are built for long passages.
pub fn chunk_params(config: &EmbeddingConfig) -> (usize, usize) {
    if config.base_url == "local://embedding" {
        (350, 60)
    } else {
        (800, 100)
    }
}

pub fn chunk_text(text: &str, chunk_size: usize, overlap: usize) -> Vec<String> {
    let size = chunk_size.max(1);
    if text.trim().is_empty() {
        return vec![];
    }

    // 1 + 2: build units that are each within `size` where the text allows it.
    let mut units: Vec<String> = Vec::new();
    for paragraph in text.split("\n\n") {
        let paragraph = paragraph.trim();
        if paragraph.is_empty() {
            continue;
        }
        if char_len(paragraph) <= size {
            units.push(paragraph.to_owned());
            continue;
        }
        for sentence in split_sentences(paragraph) {
            if char_len(&sentence) <= size {
                units.push(sentence);
            } else {
                // 3: no usable boundary inside this run.
                units.extend(split_fixed(&sentence, size));
            }
        }
    }

    // Pack units back up to `size` so we do not emit a chunk per short line.
    let mut packed: Vec<String> = Vec::new();
    for unit in units {
        match packed.last_mut() {
            Some(last) if char_len(last) + 1 + char_len(&unit) <= size => {
                last.push('\n');
                last.push_str(&unit);
            }
            _ => packed.push(unit),
        }
    }

    if overlap == 0 || packed.len() < 2 {
        return packed;
    }

    // Prepend the tail of the previous chunk to each chunk after the first.
    let mut out = Vec::with_capacity(packed.len());
    for (i, chunk) in packed.iter().enumerate() {
        if i == 0 {
            out.push(chunk.clone());
            continue;
        }
        let prev: Vec<char> = packed[i - 1].chars().collect();
        let take = overlap.min(prev.len());
        let tail: String = prev[prev.len() - take..].iter().collect();
        out.push(format!("{tail}{chunk}"));
    }
    out
}

fn char_len(s: &str) -> usize {
    s.chars().count()
}

/// Split on sentence terminators, keeping the terminator with its sentence.
fn split_sentences(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    for ch in text.chars() {
        current.push(ch);
        if SENTENCE_ENDINGS.contains(&ch) {
            let trimmed = current.trim();
            if !trimmed.is_empty() {
                out.push(trimmed.to_owned());
            }
            current.clear();
        }
    }
    let trimmed = current.trim();
    if !trimmed.is_empty() {
        out.push(trimmed.to_owned());
    }
    out
}

/// Last-resort fixed-width split for a run with no internal boundary.
fn split_fixed(text: &str, size: usize) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    let mut start = 0;
    while start < chars.len() {
        let end = (start + size).min(chars.len());
        let piece: String = chars[start..end].iter().collect();
        let trimmed = piece.trim();
        if !trimmed.is_empty() {
            out.push(trimmed.to_owned());
        }
        start = end;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    #[test]
    fn the_request_allowance_grows_with_the_batch() {
        assert_eq!(request_timeout(1).as_secs(), 80);
        // A full batch sharing a CPU-only server with another one (measured: 52 s alone, ~200 s with three
        // others in flight) must still fit.
        assert!(request_timeout(REMOTE_BATCH).as_secs() >= 600);
    }

    #[test]
    fn pack_unpack_roundtrip() {
        let v = vec![0.5f32, -1.25, 3.0, 0.0];
        assert_eq!(unpack_embedding(&pack_embedding(&v)), v);
    }

    #[test]
    fn embedding_config_prefers_a_stored_row_over_the_bundled_default() {
        let cfg = resolve_embedding_config(
            Some((
                "https://api.openai.com/v1".to_owned(),
                "sk-x".to_owned(),
                "text-embedding-3-small".to_owned(),
            )),
            Some("http://embedding:80/v1".to_owned()),
            Some("Qwen/Qwen3-Embedding-0.6B".to_owned()),
            None,
        )
        .expect("stored row is usable");
        assert_eq!(cfg.base_url, "https://api.openai.com/v1");
        assert_eq!(cfg.model, "text-embedding-3-small");
        assert_eq!(cfg.api_key, "sk-x");
    }

    #[test]
    fn embedding_config_falls_back_to_the_bundled_default() {
        let cfg = resolve_embedding_config(
            None,
            Some("http://embedding:80/v1".to_owned()),
            Some("Qwen/Qwen3-Embedding-0.6B".to_owned()),
            None,
        )
        .expect("env default is usable");
        assert_eq!(cfg.base_url, "http://embedding:80/v1");
        assert_eq!(cfg.model, "Qwen/Qwen3-Embedding-0.6B");
        assert_eq!(cfg.api_key, "");
    }

    #[test]
    fn embedding_config_ignores_a_blank_stored_row() {
        let cfg = resolve_embedding_config(
            Some(("  ".to_owned(), String::new(), String::new())),
            Some("http://embedding:80/v1".to_owned()),
            Some("m".to_owned()),
            None,
        )
        .expect("blank row must not shadow the default");
        assert_eq!(cfg.base_url, "http://embedding:80/v1");
    }

    #[test]
    fn embedding_config_defaults_to_local_and_rejects_incomplete_overrides() {
        assert_eq!(
            resolve_embedding_config(None, None, None, None).unwrap().base_url,
            "local://embedding"
        );
        // base url present but model missing → still unusable.
        assert!(resolve_embedding_config(None, Some("http://embedding:80/v1".to_owned()), None, None).is_none());
        // blank env values are treated as absent.
        assert!(resolve_embedding_config(None, Some("  ".to_owned()), Some("m".to_owned()), None).is_none());
    }

    #[tokio::test]
    async fn fake_openai_provider_returns_and_validates_dimensions() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind fake embedding provider");
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept embedding request");
            // Read the whole request — head *and* declared body — before
            // responding. reqwest may deliver them in separate segments;
            // answering after the head alone closes the connection while the
            // body is still in flight, which surfaces as a flaky
            // "error sending request" instead of a dimension check.
            let mut request = Vec::new();
            let mut buffer = [0_u8; 4096];
            loop {
                let size = stream.read(&mut buffer).expect("read request");
                if size == 0 {
                    break;
                }
                request.extend_from_slice(&buffer[..size]);
                let Some(head_end) = request.windows(4).position(|w| w == b"\r\n\r\n").map(|p| p + 4) else {
                    continue;
                };
                let content_length: usize = String::from_utf8_lossy(&request[..head_end])
                    .lines()
                    .find_map(|line| {
                        let (name, value) = line.split_once(':')?;
                        name.trim()
                            .eq_ignore_ascii_case("content-length")
                            .then(|| value.trim().parse().ok())
                            .flatten()
                    })
                    .unwrap_or(0);
                if request.len() >= head_end + content_length {
                    break;
                }
            }
            assert!(String::from_utf8_lossy(&request).contains("/v1/embeddings"));
            let body = r#"{"data":[{"embedding":[0.1,0.2,0.3]}]}"#;
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            )
            .expect("write fake response");
        });
        let config = EmbeddingConfig {
            base_url: format!("http://{address}/v1"),
            api_key: String::new(),
            model: "fake-embedding".into(),
        };
        let vectors = embed(&config, &[String::from("hello")]).await.unwrap();
        assert_eq!(vectors, vec![vec![0.1, 0.2, 0.3]]);
        server.join().unwrap();
    }

    #[test]
    fn cosine_basics() {
        assert!((cosine_similarity(&[1.0, 0.0], &[1.0, 0.0]) - 1.0).abs() < 1e-6);
        assert!(cosine_similarity(&[1.0, 0.0], &[0.0, 1.0]).abs() < 1e-6);
        assert_eq!(cosine_similarity(&[1.0], &[1.0, 2.0]), 0.0);
        assert_eq!(cosine_similarity(&[0.0, 0.0], &[1.0, 1.0]), 0.0);
    }

    #[test]
    fn chunking_falls_back_to_fixed_width_without_boundaries() {
        // No paragraph or sentence structure to exploit, so the fixed-width
        // path runs and each chunk after the first carries 1 char of overlap.
        assert_eq!(chunk_text("abcdefghij", 4, 1), vec!["abcd", "defgh", "hij"]);
        assert!(chunk_text("   ", 4, 1).is_empty());
        assert!(chunk_text("", 4, 1).is_empty());
    }

    #[test]
    fn chunking_never_exceeds_the_limit_before_overlap() {
        // A pathological run with no punctuation at all must still be bounded.
        let text = "x".repeat(1000);
        for chunk in chunk_text(&text, 100, 0) {
            assert!(chunk.chars().count() <= 100, "chunk overflowed the size limit");
        }
    }

    #[test]
    fn chunking_prefers_paragraph_boundaries() {
        // Two short paragraphs fit in one chunk together; a third pushes over.
        let text = "alpha\n\nbeta\n\ngamma";
        let chunks = chunk_text(text, 12, 0);
        assert_eq!(chunks, vec!["alpha\nbeta", "gamma"]);
    }

    #[test]
    fn chunking_splits_long_paragraphs_on_sentences() {
        let text = "First sentence. Second sentence. Third sentence.";
        let chunks = chunk_text(text, 20, 0);
        // Each chunk ends at a sentence terminator rather than mid-word.
        for chunk in &chunks {
            assert!(
                chunk.trim_end().ends_with('.'),
                "chunk should end on a sentence boundary, got {chunk:?}"
            );
        }
    }

    #[test]
    fn chunking_handles_cjk_sentence_endings() {
        // Splitting on '.' alone would give Chinese text no boundaries at all,
        // which is exactly the corpus this knowledge base is built for.
        let text = "第一句话很长很长。第二句话也不短。第三句话结束。";
        let chunks = chunk_text(text, 12, 0);
        assert!(chunks.len() > 1, "CJK text must split on 。");
        for chunk in &chunks {
            assert!(
                chunk.contains('。'),
                "each chunk should carry its terminator: {chunk:?}"
            );
        }
    }

    #[test]
    fn chunking_overlap_links_adjacent_chunks() {
        let chunks = chunk_text("alpha\n\nbeta\n\ngamma", 12, 3);
        assert_eq!(chunks.len(), 2);
        // The second chunk starts with the tail of the first, so an answer
        // straddling the boundary is still retrievable from either side.
        assert!(
            chunks[1].starts_with("eta"),
            "expected overlap prefix, got {:?}",
            chunks[1]
        );
    }
}

// -- Bundled local model cache seeding --------------------------------------

#[cfg(test)]
mod cache_tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::Arc;
    use tokio::sync::Mutex;

    /// Serializes the tests that mutate `HF_ENDPOINT` / `HF_HOME`, which are
    /// process-global and read by the seeder.
    static ENV_LOCK: Mutex<()> = Mutex::const_new(());

    /// Sets the two HF env vars for the seeder and restores the previous
    /// values on drop, so the process-global state never leaks between tests.
    struct HubEnvGuard {
        endpoint: Option<String>,
        home: Option<std::ffi::OsString>,
    }

    impl HubEnvGuard {
        fn new(endpoint: &str, home: &Path) -> Self {
            let guard = Self {
                endpoint: std::env::var("HF_ENDPOINT").ok(),
                home: std::env::var_os("HF_HOME"),
            };
            // SAFETY: ENV_LOCK serializes every test in this module, and no
            // other test in the binary reads these two variables.
            unsafe {
                std::env::set_var("HF_ENDPOINT", endpoint);
                std::env::set_var("HF_HOME", home);
            }
            guard
        }
    }

    impl Drop for HubEnvGuard {
        fn drop(&mut self) {
            // SAFETY: see `new`.
            unsafe {
                match &self.endpoint {
                    Some(value) => std::env::set_var("HF_ENDPOINT", value),
                    None => std::env::remove_var("HF_ENDPOINT"),
                }
                match &self.home {
                    Some(value) => std::env::set_var("HF_HOME", value),
                    None => std::env::remove_var("HF_HOME"),
                }
            }
        }
    }

    /// Minimal sequential HTTP server standing in for the HuggingFace hub.
    /// The server thread exits after `max_requests` connections, so a test
    /// never has to force-close a listening socket.
    struct FakeHub {
        endpoint: String,
        requests: Arc<AtomicUsize>,
        handle: Option<std::thread::JoinHandle<()>>,
    }

    impl FakeHub {
        /// `files` are served for both the metadata API and the resolve
        /// endpoint; `truncate_to` makes oversized files return fewer bytes
        /// than the metadata claims.
        fn spawn(sha: &str, files: &[(String, Vec<u8>)], truncate_to: Option<usize>, max_requests: usize) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").expect("bind fake hub");
            let address = listener.local_addr().unwrap();
            let requests = Arc::new(AtomicUsize::new(0));
            let counter = Arc::clone(&requests);
            let sha = sha.to_string();
            let files = files.to_vec();
            let handle = std::thread::spawn(move || {
                for (served, stream) in listener.incoming().enumerate() {
                    if served >= max_requests {
                        break;
                    }
                    let Ok(mut stream) = stream else { break };
                    counter.fetch_add(1, Ordering::Relaxed);
                    let mut request = [0_u8; 8192];
                    let size = match stream.read(&mut request) {
                        Ok(size) => size,
                        Err(_) => continue,
                    };
                    let line = String::from_utf8_lossy(&request[..size]);
                    let path = line.split_whitespace().nth(1).unwrap_or("").to_string();
                    let (status, body, content_type) = if path.starts_with("/api/models/") {
                        let siblings: Vec<String> = files
                            .iter()
                            .map(|(name, content)| {
                                format!(
                                    r#"{{"rfilename":{},"size":{}}}"#,
                                    serde_json::to_string(name).unwrap(),
                                    content.len()
                                )
                            })
                            .collect();
                        let json = format!(
                            r#"{{"sha":{},"siblings":[{}]}}"#,
                            serde_json::to_string(&sha).unwrap(),
                            siblings.join(",")
                        );
                        ("200 OK", json.into_bytes(), "application/json")
                    } else if path.contains("/resolve/") {
                        let name = path.rsplit('/').next().unwrap_or("").to_string();
                        match files.iter().find(|(n, _)| *n == name) {
                            Some((_, content)) => {
                                let body = match truncate_to {
                                    Some(limit) if content.len() > limit => content[..limit].to_vec(),
                                    _ => content.clone(),
                                };
                                ("200 OK", body, "application/octet-stream")
                            }
                            None => ("404 Not Found", b"not found".to_vec(), "text/plain"),
                        }
                    } else {
                        ("404 Not Found", b"not found".to_vec(), "text/plain")
                    };
                    let response = format!(
                        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = stream.write_all(response.as_bytes());
                    let _ = stream.write_all(&body);
                }
            });
            Self {
                endpoint: format!("http://{address}"),
                requests,
                handle: Some(handle),
            }
        }

        fn request_count(&self) -> usize {
            self.requests.load(Ordering::Relaxed)
        }

        /// Detaches the server thread; it exits on its own after its request
        /// budget, and process teardown reclaims it either way.
        fn shutdown(&mut self) {
            self.handle.take();
        }
    }

    fn fake_files() -> Vec<(String, Vec<u8>)> {
        LOCAL_MODEL_FILES
            .iter()
            .map(|name| {
                let content = if *name == "model_optimized.onnx" {
                    b"not-a-real-onnx-model".to_vec()
                } else {
                    format!("{name} body").into_bytes()
                };
                ((*name).to_string(), content)
            })
            .collect()
    }

    #[tokio::test]
    async fn seeds_the_model_cache_from_the_hub_and_reuses_it_without_network() {
        let _guard = ENV_LOCK.lock().await;
        let sha = "faf4aa4225822f3bc6376869cb1164e8e3feedd0";
        let files = fake_files();
        let mut hub = FakeHub::spawn(sha, &files, None, 8);
        let home = tempfile::tempdir().unwrap();
        let _env = HubEnvGuard::new(&hub.endpoint, home.path());

        let snapshot = ensure_local_model_cache().await.expect("seed must succeed");
        let repo_dir = local_model_repo_dir(home.path());
        assert_eq!(snapshot, repo_dir.join("snapshots").join(sha));
        assert_eq!(
            std::fs::read_to_string(repo_dir.join("refs/main")).unwrap(),
            sha,
            "refs/main records the seeded commit"
        );
        for (name, content) in &files {
            assert_eq!(
                std::fs::read(snapshot.join(name)).unwrap(),
                *content,
                "{name} must be a real file in the snapshot"
            );
        }
        let after_seed = hub.request_count();

        // A complete cache is reused without any further network traffic.
        let reused = ensure_local_model_cache().await.expect("reuse must succeed");
        assert_eq!(reused, snapshot);
        assert_eq!(
            hub.request_count(),
            after_seed,
            "a seeded cache must not hit the hub again"
        );

        hub.shutdown();
    }

    #[tokio::test]
    async fn a_truncated_download_is_rejected_and_leaves_no_complete_cache() {
        let _guard = ENV_LOCK.lock().await;
        let sha = "0123456789abcdef0123456789abcdef01234567";
        let files = fake_files();
        // Claim 19 bytes for the "onnx" file but serve only 5.
        let mut hub = FakeHub::spawn(sha, &files, Some(5), 8);
        let home = tempfile::tempdir().unwrap();
        let _env = HubEnvGuard::new(&hub.endpoint, home.path());

        let error = ensure_local_model_cache().await.expect_err("truncation must fail");
        assert!(
            error.to_string().contains("size mismatch"),
            "the failure must name the size mismatch, got: {error}"
        );
        let repo_dir = local_model_repo_dir(home.path());
        assert!(
            !repo_dir.join("refs/main").exists(),
            "refs/main must not be written when a file is missing"
        );
        assert!(
            !repo_dir
                .join("snapshots")
                .join(sha)
                .join("model_optimized.onnx")
                .is_file(),
            "a truncated file must never land as a snapshot file"
        );

        hub.shutdown();
    }
}
