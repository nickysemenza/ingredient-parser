//! Native host pieces: the reqwest transport with gateway credentials from
//! the environment, a file cache, request dumping and offline replay, and
//! the flat run store. Nothing here is reachable from wasm.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::cache::{CachedCall, ChunkCache};
use crate::error::{Error, Result};
use crate::report::Extraction;
use crate::transport::{CancelToken, HttpRequest, HttpResponse, Transport, TransportError};

pub const BASE_URL_VAR: &str = "CLOUDFLARE_AI_GATEWAY_BASE_URL";
pub const API_KEY_VAR: &str = "AI_GATEWAY_API_KEY";
const API_KEY_FALLBACK_VAR: &str = "CF_AIG_TOKEN";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(180);

/// Where the desktop app keeps gateway credentials when launched outside a
/// shell: `<config dir>/ingredient-parser/gateway.env`.
pub fn gateway_config_path() -> Option<PathBuf> {
    directories::BaseDirs::new()
        .map(|b| b.config_dir().join("ingredient-parser").join("gateway.env"))
}

fn parse_env_value(text: &str, name: &str) -> Option<String> {
    text.lines().find_map(|line| {
        let (k, v) = line.split_once('=')?;
        (k.trim() == name)
            .then(|| v.trim().trim_matches(['"', '\'']).to_string())
            .filter(|v| !v.is_empty())
    })
}

/// A variable from the process environment, else from `gateway.env`.
fn config_value(name: &str) -> Option<String> {
    if let Ok(v) = std::env::var(name)
        && !v.trim().is_empty()
    {
        return Some(v.trim().to_string());
    }
    let path = gateway_config_path()?;
    let text = std::fs::read_to_string(path).ok()?;
    parse_env_value(&text, name)
}

/// Sends gateway requests with reqwest, adding the base URL and the
/// `cf-aig-authorization` bearer.
pub struct ReqwestTransport {
    client: reqwest::Client,
    base: String,
    token: String,
}

impl ReqwestTransport {
    pub fn new(base: impl Into<String>, token: impl Into<String>) -> Result<Self> {
        let client = reqwest::Client::builder()
            .timeout(REQUEST_TIMEOUT)
            .build()
            .map_err(|e| Error::Config(e.to_string()))?;
        Ok(Self {
            client,
            base: base.into().trim_end_matches('/').to_string(),
            token: token.into(),
        })
    }

    /// Reads `CLOUDFLARE_AI_GATEWAY_BASE_URL` and `AI_GATEWAY_API_KEY` (or
    /// `CF_AIG_TOKEN`) from the environment, `.env` (if the host loaded it),
    /// or `gateway.env`.
    pub fn from_env() -> Result<Self> {
        let base = config_value(BASE_URL_VAR).ok_or_else(|| {
            Error::Config(format!("{BASE_URL_VAR} is not set (the gateway root, e.g. https://gateway.ai.cloudflare.com/v1/<account>/<gateway>)"))
        })?;
        let token = config_value(API_KEY_VAR)
            .or_else(|| config_value(API_KEY_FALLBACK_VAR))
            .ok_or_else(|| Error::Config(format!("{API_KEY_VAR} is not set")))?;
        Self::new(base, token)
    }

    pub fn base(&self) -> &str {
        &self.base
    }
}

impl Transport for ReqwestTransport {
    async fn send(
        &self,
        request: HttpRequest,
        cancel: &CancelToken,
    ) -> Result<HttpResponse, TransportError> {
        let mut req = self
            .client
            .post(format!("{}{}", self.base, request.path))
            .header("cf-aig-authorization", format!("Bearer {}", self.token));
        for (name, value) in &request.headers {
            req = req.header(name.as_str(), value.as_str());
        }
        let send = req.json(&request.body).send();
        let response = tokio::select! {
            _ = cancel.cancelled() => return Err(TransportError::Cancelled),
            r = send => r.map_err(map_error)?,
        };
        let status = response.status().as_u16();
        let headers = response
            .headers()
            .iter()
            .filter_map(|(k, v)| {
                v.to_str()
                    .ok()
                    .map(|v| (k.as_str().to_string(), v.to_string()))
            })
            .collect();
        let body = tokio::select! {
            _ = cancel.cancelled() => return Err(TransportError::Cancelled),
            b = response.text() => b.map_err(map_error)?,
        };
        Ok(HttpResponse {
            status,
            headers,
            body,
        })
    }

    async fn sleep(&self, ms: u64) {
        tokio::time::sleep(Duration::from_millis(ms)).await;
    }
}

fn map_error(e: reqwest::Error) -> TransportError {
    if e.is_timeout() {
        TransportError::Timeout
    } else if e.is_connect() {
        TransportError::Connect
    } else {
        TransportError::Other(e.without_url().to_string())
    }
}

/// One file per cached call under `<cache dir>/ingredient-parser/cookbook/`.
pub struct FsChunkCache {
    dir: PathBuf,
}

impl FsChunkCache {
    pub fn default_dir() -> Option<PathBuf> {
        directories::BaseDirs::new()
            .map(|b| b.cache_dir().join("ingredient-parser").join("cookbook"))
    }

    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    pub fn open_default() -> Result<Self> {
        Self::default_dir()
            .map(Self::new)
            .ok_or_else(|| Error::Config("no cache directory for this platform".into()))
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn path(&self, key: &str) -> PathBuf {
        self.dir
            .join(&key[..2.min(key.len())])
            .join(format!("{key}.json"))
    }
}

impl ChunkCache for FsChunkCache {
    fn get(&self, key: &str) -> Option<CachedCall> {
        let text = std::fs::read_to_string(self.path(key)).ok()?;
        serde_json::from_str(&text).ok()
    }

    fn put(&self, key: &str, call: &CachedCall) {
        let path = self.path(key);
        let Some(parent) = path.parent() else {
            return;
        };
        if std::fs::create_dir_all(parent).is_err() {
            return;
        }
        if let Ok(text) = serde_json::to_string(call)
            && let Ok(mut tmp) = tempfile::NamedTempFile::new_in(parent)
            && std::io::Write::write_all(tmp.as_file_mut(), text.as_bytes()).is_ok()
        {
            let _ = tmp.persist(&path);
        }
    }
}

/// One recorded call, as written to a dump directory.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DumpedCall {
    pub seq: usize,
    pub request: HttpRequest,
    pub response: Option<HttpResponse>,
    pub error: Option<String>,
    pub started_ms: u64,
    pub latency_ms: u64,
}

fn slug(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect()
}

/// Answers from a dump directory, keyed by request body, so a pipeline can be
/// re-run with no credentials. A request that was not recorded is an error.
pub struct ReplayTransport {
    by_body: HashMap<String, HttpResponse>,
    pub misses: Mutex<Vec<HttpRequest>>,
}

impl ReplayTransport {
    pub fn load(dir: impl AsRef<Path>) -> Result<Self> {
        let mut by_body = HashMap::new();
        for entry in std::fs::read_dir(dir.as_ref().join("calls"))? {
            let entry = entry?;
            let text = std::fs::read_to_string(entry.path())?;
            let call: DumpedCall = serde_json::from_str(&text)?;
            if let Some(response) = call.response {
                by_body.insert(body_key(&call.request), response);
            }
        }
        Ok(Self {
            by_body,
            misses: Mutex::new(Vec::new()),
        })
    }

    pub fn len(&self) -> usize {
        self.by_body.len()
    }

    pub fn is_empty(&self) -> bool {
        self.by_body.is_empty()
    }
}

fn body_key(request: &HttpRequest) -> String {
    crate::cache::cache_key("replay", &request.path, "", &request.body)
}

impl Transport for ReplayTransport {
    async fn send(
        &self,
        request: HttpRequest,
        _cancel: &CancelToken,
    ) -> Result<HttpResponse, TransportError> {
        match self.by_body.get(&body_key(&request)) {
            Some(response) => Ok(response.clone()),
            None => {
                self.misses
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push(request);
                Err(TransportError::Other("not recorded in the dump".into()))
            }
        }
    }
}

/// The flat run store: one `Extraction` JSON per run.
pub mod runs {
    use super::*;

    pub const RUNS_DIR_VAR: &str = "COOKBOOK_RUNS_DIR";

    /// Where hand-authored answer keys live:
    /// `<data dir>/ingredient-parser/cookbook/expectations/<slug>.json`.
    pub fn expectations_dir() -> Option<PathBuf> {
        directories::BaseDirs::new().map(|b| {
            b.data_dir()
                .join("ingredient-parser")
                .join("cookbook")
                .join("expectations")
        })
    }

    pub fn root() -> Option<PathBuf> {
        if let Ok(dir) = std::env::var(RUNS_DIR_VAR)
            && !dir.trim().is_empty()
        {
            return Some(PathBuf::from(dir));
        }
        directories::BaseDirs::new().map(|b| {
            b.data_dir()
                .join("ingredient-parser")
                .join("cookbook")
                .join("runs")
        })
    }

    pub use crate::report::RunSummary;

    pub fn summarize(path: &Path, extraction: &Extraction) -> RunSummary {
        RunSummary::of(path.to_string_lossy().into_owned(), extraction)
    }

    /// Write a run to `<root>/<title-slug>--<run_id>.json` (or `out`). A run
    /// saved into the store is added to its index.
    pub fn save(extraction: &Extraction, out: Option<&Path>) -> Result<PathBuf> {
        let (path, index_root) = match out {
            Some(p) => (p.to_path_buf(), None),
            None => {
                let root = root()
                    .ok_or_else(|| Error::Config("no data directory for this platform".into()))?;
                std::fs::create_dir_all(&root)?;
                let title = slug(&extraction.cookbook.source.title);
                let title = if title.trim_matches('-').is_empty() {
                    "book".to_string()
                } else {
                    title
                };
                (
                    root.join(format!("{title}--{}.json", extraction.report.run_id)),
                    Some(root),
                )
            }
        };
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&path, serde_json::to_string_pretty(extraction)?)?;
        if let Some(root) = index_root {
            let _lock = lock_index(&root)?;
            let mut index = read_index(&root).unwrap_or_default();
            let summary = summarize(&path, extraction);
            index.entries.retain(|e| e.path != summary.path);
            index.entries.push(summary);
            index.version = INDEX_VERSION;
            write_index(&root, &index)?;
        }
        Ok(path)
    }

    pub fn load(path: &Path) -> Result<Extraction> {
        Ok(serde_json::from_str(&std::fs::read_to_string(path)?)?)
    }

    /// `<root>/index.json`: one `RunSummary` per run file, so listing the
    /// store does not parse every run (a Zuni run is 3 MB).
    const INDEX_FILE: &str = "index.json";
    const INDEX_LOCK_FILE: &str = ".index.lock";
    const INDEX_VERSION: u32 = 1;

    /// Cross-process (and cross-thread, via per-open-file-description OS locks)
    /// exclusive lock for reading and updating `index.json`.
    pub(super) fn lock_index(root: &Path) -> Result<std::fs::File> {
        std::fs::create_dir_all(root)?;
        let file = std::fs::File::options()
            .create(true)
            .write(true)
            .truncate(false)
            .open(root.join(INDEX_LOCK_FILE))?;
        file.lock()?;
        Ok(file)
    }

    #[derive(Debug, Default, Serialize, Deserialize)]
    struct Index {
        version: u32,
        entries: Vec<RunSummary>,
    }

    fn read_index(root: &Path) -> Option<Index> {
        let text = std::fs::read_to_string(root.join(INDEX_FILE)).ok()?;
        let index: Index = serde_json::from_str(&text).ok()?;
        (index.version == INDEX_VERSION).then_some(index)
    }

    fn write_index(root: &Path, index: &Index) -> Result<()> {
        let target = root.join(INDEX_FILE);
        let tmp = root.join(format!("{INDEX_FILE}.{}.tmp", std::process::id()));
        std::fs::write(&tmp, serde_json::to_string(index)?)?;
        std::fs::rename(&tmp, &target)?;
        Ok(())
    }

    /// Every run in the store, newest first. The index is reconciled with
    /// the directory on every call: runs whose file is gone are dropped,
    /// files the index does not know are summarized and added, and an
    /// unreadable index is rebuilt.
    pub fn list() -> Result<Vec<RunSummary>> {
        let Some(root) = root() else {
            return Ok(Vec::new());
        };
        if !root.is_dir() {
            return Ok(Vec::new());
        }
        let _lock = lock_index(&root)?;
        let Ok(entries) = std::fs::read_dir(&root) else {
            return Ok(Vec::new());
        };
        let on_disk: std::collections::BTreeSet<String> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|e| e == "json"))
            .filter(|p| p.file_name().is_some_and(|n| n != INDEX_FILE))
            .map(|p| p.to_string_lossy().into_owned())
            .collect();
        let mut index = read_index(&root).unwrap_or_default();
        let before = index.entries.len();
        index.entries.retain(|e| on_disk.contains(&e.path));
        let mut changed = index.entries.len() != before || index.version != INDEX_VERSION;
        let known: std::collections::HashSet<String> =
            index.entries.iter().map(|e| e.path.clone()).collect();
        for path in on_disk.iter().filter(|p| !known.contains(*p)) {
            let path = Path::new(path);
            if let Ok(extraction) = load(path) {
                index.entries.push(summarize(path, &extraction));
                changed = true;
            }
        }
        if changed {
            index.version = INDEX_VERSION;
            write_index(&root, &index)?;
        }
        let mut out = index.entries;
        out.sort_by(|a, b| b.started_at.cmp(&a.started_at));
        Ok(out)
    }

    /// Runs of one exact file (by sha256), newest first.
    pub fn for_sha(sha256: &str) -> Result<Vec<RunSummary>> {
        Ok(list()?.into_iter().filter(|r| r.sha256 == sha256).collect())
    }

    /// The newest run of one exact file.
    pub fn latest_for_sha(sha256: &str) -> Result<Option<RunSummary>> {
        Ok(for_sha(sha256)?.into_iter().next())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cost::Usage;

    #[test]
    fn fs_cache_round_trips_and_shards_by_prefix() {
        let dir = tempfile::tempdir().unwrap();
        let cache = FsChunkCache::new(dir.path());
        let call = CachedCall {
            key: "abcdef".into(),
            model: "m".into(),
            contract: "v1".into(),
            response: HttpResponse {
                status: 200,
                headers: vec![],
                body: "{}".into(),
            }
            .into(),
            usage: Usage::default(),
            recorded_at: "now".into(),
        };
        assert!(cache.get("abcdef").is_none());
        cache.put("abcdef", &call);
        assert!(dir.path().join("ab").join("abcdef.json").exists());
        assert_eq!(cache.get("abcdef"), Some(call));
    }

    #[test]
    fn fs_cache_handles_concurrent_writes_to_same_key() {
        let dir = tempfile::tempdir().unwrap();
        let cache = std::sync::Arc::new(FsChunkCache::new(dir.path()));
        let handles: Vec<_> = (0..8)
            .map(|i| {
                let cache = std::sync::Arc::clone(&cache);
                std::thread::spawn(move || {
                    for j in 0..10 {
                        let call = CachedCall {
                            key: "samekey".into(),
                            model: format!("m-{i}-{j}"),
                            contract: "v1".into(),
                            response: HttpResponse {
                                status: 200,
                                headers: vec![],
                                body: format!("{{\"i\":{i},\"j\":{j}}}"),
                            }
                            .into(),
                            usage: Usage::default(),
                            recorded_at: "now".into(),
                        };
                        cache.put("samekey", &call);
                    }
                })
            })
            .collect();
        for h in handles {
            h.join().unwrap();
        }
        let got = cache.get("samekey").expect("valid cached entry after race");
        assert_eq!(got.key, "samekey");
    }

    #[tokio::test]
    async fn replay_answers_recorded_requests() {
        let dir = tempfile::tempdir().unwrap();
        let calls_dir = dir.path().join("calls");
        std::fs::create_dir_all(&calls_dir).unwrap();
        let req = |n: u32| HttpRequest {
            path: "/x".into(),
            headers: vec![],
            body: serde_json::json!({"n": n}),
        };
        for (seq, n) in [(0, 1u32), (1, 2u32)] {
            let record = DumpedCall {
                seq,
                request: req(n),
                response: Some(HttpResponse {
                    status: 200,
                    headers: vec![],
                    body: n.to_string(),
                }),
                error: None,
                started_ms: 0,
                latency_ms: 1,
            };
            std::fs::write(
                calls_dir.join(format!("{seq:04}.json")),
                serde_json::to_string(&record).unwrap(),
            )
            .unwrap();
        }
        let cancel = CancelToken::new();
        let replay = ReplayTransport::load(dir.path()).unwrap();
        assert_eq!(replay.len(), 2);
        assert_eq!(replay.send(req(2), &cancel).await.unwrap().body, "2");
        assert!(replay.send(req(3), &cancel).await.is_err());
        assert_eq!(replay.misses.lock().unwrap().len(), 1);
    }

    #[test]
    fn parse_env_value_and_reqwest_base_stripping() {
        let text = "# comment\nEMPTY=\"\"\nAI_GATEWAY_API_KEY = \"secret\"\nCLOUDFLARE_AI_GATEWAY_BASE_URL=https://g/v1/a/b/\n";
        assert_eq!(parse_env_value(text, "EMPTY"), None);
        assert_eq!(
            parse_env_value(text, "AI_GATEWAY_API_KEY").as_deref(),
            Some("secret")
        );
        let t = ReqwestTransport::new(
            parse_env_value(text, "CLOUDFLARE_AI_GATEWAY_BASE_URL").unwrap(),
            "k",
        )
        .unwrap();
        assert_eq!(t.base(), "https://g/v1/a/b");
    }

    #[test]
    fn index_lockfile_serializes_concurrent_openers() {
        let dir = tempfile::tempdir().unwrap();
        let nested = dir.path().join("runs");
        let first = runs::lock_index(&nested).unwrap();
        assert!(nested.join(".index.lock").is_file());
        let second = std::fs::File::options()
            .create(true)
            .write(true)
            .truncate(false)
            .open(nested.join(".index.lock"))
            .unwrap();
        assert!(
            second.try_lock().is_err(),
            "second handle should block while first holds exclusive lock"
        );
        drop(first);
        second.try_lock().unwrap();
    }
}
